import argparse
import asyncio
import base64
import importlib.util
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
from importlib.metadata import version

spec = importlib.util.spec_from_file_location("ha_voice_check", pathlib.Path(__file__).with_name("ha-voice-check.py"))
voice = importlib.util.module_from_spec(spec)
spec.loader.exec_module(voice)
api = voice.api
check = api.check

LOG = api.AGENT_LOG
CEILING = 20
STEP_OF_50 = 11
STEP_OF_55 = 12
CHIPS = {"lp5036": [CEILING, 0, CEILING], "is31fl3246": [0, CEILING, CEILING]}
LISTENING = [0, 0, CEILING]
SOURCES = {"synthetic": "synthetic", "ul9": "simulated-ul9:stepped"}
POLARITY = "set-is-muted"
STATUS = re.compile(r"panel: (lit|released), volume (\d+) %, switch (\S+), voice mute (\S+) (.+), peak (\d+)$")
LIT = re.compile(r"panel: ring (listening|volume|waiting) ")
HARDWARE = ("/dev/input", "/dev/snd", "/dev/i2c", "/sys/")


class Panel:
    def __init__(self, line):
        match = STATUS.match(line)
        if not match:
            raise SystemExit(f"FAIL: not a panel status: {line}")
        self.lit = match[1] == "lit"
        self.volume = int(match[2])
        self.switch, self.mute, self.phase = match[3], match[4], match[5]
        self.peak = int(match[6])


class Agent(voice.Agent):
    def __init__(self, binary, port, key_file, chip, source, polarity=POLARITY):
        options = [chip, str(CEILING), *([polarity] if polarity else [])]
        self.since = len(LOG)
        self.source = source
        self.process = subprocess.Popen(
            [
                *binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", api.MAC, "--encryption-key-file", key_file,
                "--voice", SOURCES[source], "--peripherals", "simulated-" + ":".join(options),
            ],
            stdin=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.lines = asyncio.Queue()
        self.loop = asyncio.get_running_loop()
        self.loop.run_in_executor(None, self.drain)

    async def logged(self, text, since):
        async with asyncio.timeout(15):
            while not any(text in line for line in LOG[since:]):
                await asyncio.sleep(0.005)

    async def panel(self, *commands):
        since = len(LOG)
        self.process.stdin.write("".join(f"panel {command}\n" for command in (*commands, "status")))
        self.process.stdin.flush()
        async with asyncio.timeout(15):
            while True:
                for line in LOG[since:]:
                    if STATUS.match(line):
                        return Panel(line.strip())
                await asyncio.sleep(0.005)

    async def until(self, condition):
        async with asyncio.timeout(15):
            while not condition(status := await self.panel()):
                await asyncio.sleep(0.02)
        return status

    async def start_by_button(self):
        async with asyncio.timeout(15):
            while True:
                since = len(LOG)
                await self.panel("tap action")
                if "panel: action refused, the input is not open\n" not in LOG[since:]:
                    return
                await asyncio.sleep(0.05)

    async def open_gate(self):
        if self.source == "synthetic":
            self.process.stdin.write("mute off\n")
            self.process.stdin.flush()
        return await self.until(lambda status: status.mute == "off")


def rings(since):
    return [line.strip() for line in LOG[since:] if line.startswith("panel: ring ")]


def shows(scene, color):
    return f"panel: ring {scene} 12 modules 255 x {color}".replace(", ", " ")


def no_hardware(agent):
    files = [os.readlink(entry) for entry in pathlib.Path(f"/proc/{agent.process.pid}/fd").iterdir()]
    check(files and not any(name.startswith(HARDWARE) for name in files), f"none of the {len(files)} open files is an input, audio, I2C or sysfs file")


async def begin(agent, assist, frames=5):
    assist.reset()
    since = len(LOG)
    await agent.until(lambda status: status.phase == "idle" and status.mute == "off")
    await agent.start_by_button()
    await assist.received(frames)
    await agent.logged(shows("listening", LISTENING), since)
    check(LOG[since:].count("panel: action starts a run\n") == 1, "the action button starts a run and the ring shows that it listens")


async def silent(agent, assist, message):
    await assist.client.device_info()
    count = len(assist.frames)
    await asyncio.sleep(0.4)
    await assist.client.device_info()
    check(len(assist.frames) == count, f"{message}: no more audio")
    if agent.source == "synthetic":
        check(b"".join(assist.frames) == voice.synthetic(count), f"{message}: the {count} frames before it are complete")


async def finish(agent, assist):
    assist.event("VOICE_ASSISTANT_RUN_END")
    status = await agent.until(lambda status: status.phase == "idle")
    check(not status.lit, "the ring is released when the run is over")


async def runs(agent, assist, chip):
    print("-- runs and volume")
    status = await agent.panel("tap volume-up")
    check(status.lit and status.volume == 55, "the volume button changes the simulated volume")
    check(rings(agent.since)[-1].startswith(shows("volume", [STEP_OF_55] * 3)), "the ring shows the volume")
    status = await agent.until(lambda status: not status.lit)
    await begin(agent, assist)
    since = len(LOG)
    status = await agent.panel("tap volume-down")
    check(status.volume == 50 and not rings(since), "the volume does not hide that the microphone is in use")
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    await agent.logged(shows("volume", [STEP_OF_50] * 3), since)
    await agent.logged(shows("waiting", CHIPS[chip]), since)
    await silent(agent, assist, "end of speech")
    assist.finish()
    status = await agent.until(lambda status: status.phase == "idle")
    check(not status.lit and status.peak == CEILING, f"the ring is released, its peak was the ceiling of {CEILING}")
    await begin(agent, assist)
    await agent.panel("tap action")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "the second press of the action button stops the run")
    await silent(agent, assist, "stop button")
    await finish(agent, assist)


async def closed(agent, assist, before, after, mute):
    print(f"-- {', '.join(before)} during a stream")
    await begin(agent, assist)
    await agent.panel("tap volume-up")
    since = len(LOG)
    status = await agent.panel(*before)
    check(status.mute == mute and not status.lit, f"mute {mute}, the ring is released")
    check(len(rings(since)) == 1 and "ring released" in rings(since)[0], "the release is the only thing the ring was told")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "the run is aborted")
    await silent(agent, assist, before[0])
    since = len(LOG)
    if mute == "on":
        status = await agent.panel("tap action", "tap volume-up", "tap mute")
        check(status.mute == "on", "no button opens the microphone")
    for name in ("VOICE_ASSISTANT_STT_VAD_END", "VOICE_ASSISTANT_INTENT_START", "VOICE_ASSISTANT_TTS_START"):
        assist.event(name)
    await assist.client.device_info()
    status = await agent.panel()
    check(not status.lit and not rings(since), "late events of Home Assistant and buttons do not light the ring")
    if agent.source == "synthetic":
        agent.process.stdin.write("mute off\n")
        agent.process.stdin.flush()
        check((await agent.panel()).mute == mute, "the console cannot override the switch")
    await finish(agent, assist)
    count = len(assist.frames)
    await agent.panel(*after)
    await agent.until(lambda status: status.mute == "off")
    await asyncio.sleep(0.3)
    status = await agent.panel()
    check(status.phase == "idle" and len(assist.frames) == count and not rings(since), "open again: no audio, no light, no run by itself")


async def pulse(agent, assist):
    print("-- a short mute during a stream")
    await begin(agent, assist)
    since = len(LOG)
    await agent.panel("switch 1", "switch 0")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True] and "ring released" in rings(since)[0], "it aborts the run and releases the ring")
    await silent(agent, assist, "short mute")
    await finish(agent, assist)


async def write_errors(agent, assist):
    print("-- writes that fail while the switch mutes")
    await begin(agent, assist)
    since = len(LOG)
    await agent.panel("fail 5 4", "switch 1")
    await agent.until(lambda status: not status.lit)
    lines = rings(since)
    check("not released" in lines[0] and "ring released" in lines[-1], f"the release is repeated until it works ({len(lines) - 1} times)")
    check(not any(LIT.match(line) for line in lines), "nothing is lit meanwhile")
    await finish(agent, assist)
    await agent.panel("switch 0")


async def late_response(agent, assist):
    print("-- a client that answers late")
    for command, mute in (("switch 1", "on"), ("drop", "unknown"), ("tap action", "off")):
        await agent.until(lambda status: status.phase == "idle" and status.mute == "off")
        assist.reset()
        assist.delay = 0.8
        since = len(LOG)
        await agent.start_by_button()
        await asyncio.wait_for(assist.started.wait(), 10)
        status = await agent.panel(command)
        check(status.mute == mute and not status.lit, f"{command!r} before the answer: mute {mute}, the ring is released")
        dark = len(LOG)
        await asyncio.sleep(1.2)
        await assist.client.device_info()
        status = await agent.panel()
        check(not assist.frames and assist.stops == [True, True], "the answer that comes later gets no audio, only the abort once more")
        check(not status.lit and not rings(dark), "and does not light the ring")
        check(any("run" in line for line in LOG[since:]), "the run was requested")
        assist.delay = 0
        await finish(agent, assist)
        await agent.panel("switch 0", "report")


async def disconnection(agent, assist, port, key):
    print("-- the client disconnects")
    for force in (True, False):
        await begin(agent, assist)
        since = len(LOG)
        await assist.client.disconnect(force=force)
        status = await agent.until(lambda status: status.phase == "idle")
        check(not status.lit and "ring released" in rings(since)[-1], f"disconnected mid-stream, force={force}: the ring is released")
        since = len(LOG)
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        await asyncio.sleep(0.3)
        check(not assist.started.is_set() and not assist.frames and not rings(since), "a new client gets no run and no light")
    print("-- the client disconnects before it answers")
    assist.delay = 5
    assist.reset()
    await agent.start_by_button()
    await asyncio.wait_for(assist.started.wait(), 10)
    await assist.client.disconnect(force=True)
    status = await agent.until(lambda status: status.phase == "idle")
    check(not status.lit, "the ring is released")
    assist = voice.Assist(await voice.connect(port, key))
    await assist.client.device_info()
    await begin(agent, assist)
    await agent.panel("tap action")
    await finish(agent, assist)
    return assist


def mute_wins(since):
    reason = None
    count = 0
    for line in LOG[since:]:
        if "panel: switch 1" in line or "panel: events lost" in line or "panel: input closed" in line:
            reason = line.strip()
        elif "panel: switch 0" in line or "panel: input open" in line:
            reason = None
        elif LIT.match(line):
            count += 1
            if reason:
                raise SystemExit(f"FAIL: {line.strip()} after {reason}")
            values = [int(value) for value in re.findall(r"\d+", " ".join(re.findall(r"\[(.*?)\]", line)))]
            if not values or max(values) > CEILING:
                raise SystemExit(f"FAIL: above the ceiling: {line}")
    check(count > 0, f"none of the {count} times the ring was lit was muted, unknown or above the ceiling")


async def chain(binary, port, key, key_file, chip, source):
    print(f"== {chip}, {source}")
    started = len(LOG)
    agent = Agent(binary, port, key_file, chip, source)
    try:
        await agent.wait_for("panel: input open")
        no_hardware(agent)
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        await agent.open_gate()
        check(not rings(started), "the ring is untouched until something is to be shown")
        await runs(agent, assist, chip)
        await closed(agent, assist, ["switch 1"], ["switch 0"], "on")
        await closed(agent, assist, ["drop"], ["report"], "unknown")
        await closed(agent, assist, ["unplug"], ["plug"], "unknown")
        await pulse(agent, assist)
        await write_errors(agent, assist)
        await late_response(agent, assist)
        assist = await disconnection(agent, assist, port, key)
        mute_wins(agent.since)

        print("-- the agent is killed during a run and starts again")
        await begin(agent, assist)
        agent.stop()
        await assist.client.disconnect(force=True)
        agent = Agent(binary, port, key_file, chip, source)
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        status = await agent.panel()
        if source == "synthetic":
            check(status.mute == "unknown", "the mute state is unknown again")
        await asyncio.sleep(0.4)
        status = await agent.panel()
        check(not status.lit and status.phase == "idle" and not rings(agent.since), "no light and no run by itself")
        check(not assist.started.is_set() and not assist.frames, "no audio by itself")
        await agent.open_gate()

        print("-- the console closes during a run")
        await begin(agent, assist)
        since = len(LOG)
        agent.process.stdin.close()
        await agent.logged("console closed", since)
        await agent.logged("panel: ring released", since)
        await asyncio.wait_for(assist.ended.wait(), 10)
        await silent(agent, assist, "closed console")
        check(not any(LIT.match(line) for line in rings(since)), "and nothing lights the ring again")
        mute_wins(agent.since)
        await assist.client.disconnect()
    finally:
        agent.stop()


async def unverified(binary, port, key, key_file, chip):
    print(f"== {chip}, unverified polarity")
    agent = Agent(binary, port, key_file, chip, "synthetic", None)
    try:
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        agent.process.stdin.write("mute off\n")
        for switch in ("1", "0"):
            status = await agent.panel(f"switch {switch}", "tap action", "tap volume-up")
            check(status.mute == "unknown" and status.peak == 0, f"switch {switch}: the mute state stays unknown and the ring dark")
        check(not assist.started.is_set(), "no run starts")
        await assist.client.disconnect()
    finally:
        agent.stop()


def no_live_input(binary, key_file, build):
    for source in ("live", "ul9", "mic", "hw:0,0", "simulated-ul9:live", "/dev/snd/pcmC0D0c"):
        voice.refused_start(binary, ["--encryption-key-file", key_file, "--voice", source], "unknown voice source", f"{build}: no live input, {source} is refused")


def refusals(binary, key_file):
    encrypted = ["--encryption-key-file", key_file]
    no_live_input(binary, key_file, "simulation build")
    for profile in ("lp5036:20", "simulated-lp5036", "simulated-lp5036:0", "simulated-other:20", "/sys", "/dev/input/event0"):
        voice.refused_start(binary, [*encrypted, "--voice", "synthetic", "--peripherals", profile], "unknown peripherals", f"{profile}: refused")
    voice.refused_start(binary, [*encrypted, "--peripherals", "simulated-lp5036:20"], "needs a simulated --voice", "refused without a simulated voice")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16056)
    parser.add_argument("--runner")
    parser.add_argument("--chip", choices=CHIPS)
    parser.add_argument("--source", choices=SOURCES)
    parser.add_argument("--default-build")
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]
    print(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = tempfile.mkdtemp(prefix="opendot-peripherals-")
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    try:
        refusals(binary, key_file)
        if args.default_build:
            default = [args.runner, args.default_build] if args.runner else [args.default_build]
            no_live_input(default, key_file, "default build")
            options = ["--voice", "synthetic", "--encryption-key-file", key_file, "--peripherals", "simulated-lp5036:20"]
            voice.refused_start(default, options, "unknown option --peripherals", "the default build has no simulated peripherals")
        for chip in [args.chip] if args.chip else CHIPS:
            await unverified(binary, args.port, key, key_file, chip)
            for source in [args.source] if args.source else SOURCES:
                await chain(binary, args.port, key, key_file, chip, source)
    finally:
        shutil.rmtree(directory)
    log = "".join(LOG)
    check(key not in log and voice.SECRET not in log, "neither the key nor event texts are in the agent log")
    print("PASS")


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
