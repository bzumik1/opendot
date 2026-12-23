import argparse
import asyncio
import base64
import contextlib
import importlib.util
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from importlib.metadata import version

from aioesphomeapi import APIConnectionError


def load(name):
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[name] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[name])
    return sys.modules[name]


check_run = load("check_run")
audio = load("announce_audio")
announce = load("announce-check")
panels = load("ha-peripherals-check")
sensors = load("ha-sensors-check")
voice, api, LOG = panels.voice, panels.api, panels.LOG
check, say = check_run.check, check_run.say

CHIP = "lp5036"
SERVICE_SECONDS = 5
PROMPT = 1.5
QUIET_SECONDS = 2
HEARTBEAT = 3
STOPPING = "output: refused, the agent is stopping\n"
REPOSITORY = pathlib.Path(__file__).resolve().parent.parent
BOARD = REPOSITORY / "buildroot/board/cannoli"
GATED = {
    "--voice": "simulated-ul9:stepped",
    "--wake-word": "/nonexistent/model.tflite",
    "--simulated-speech": "/nonexistent/speech.pcm",
    "--peripherals": f"simulated-{CHIP}:20",
    "--ring-history": "/nonexistent/history",
    "--output": "simulated",
    "--announce-source": "http://127.0.0.1:1/announce/",
    "--announce-capture": "/nonexistent/capture",
    "--announce-ca": "/nonexistent/ca.pem",
    "--announce-address": "ha.example=127.0.0.1",
}
SERVICE_OPTIONS = {"--interface", "--listen", "--encryption-key-file", "--mdns", "--name-file"}


class Agent(panels.Agent):
    def __init__(self, bench, source):
        self.since = len(LOG)
        self.source = source
        bench.captures += 1
        self.capture = audio.Capture(bench.directory / f"capture-{bench.captures}")
        options = [
            "--peripherals", f"simulated-{CHIP}:{panels.CEILING}:{panels.POLARITY}",
            "--ring-history", bench.history.name,
            "--output", "simulated",
            "--announce-source", bench.media.approved,
            "--announce-capture", str(self.capture.path),
            "--sensors", str(bench.sysfs.root),
            "--mdns", api.loopback_interface(),
            "--mdns-listen", f"127.0.0.1:{bench.port + 1}",
        ]
        voice.Agent.__init__(self, bench.binary, bench.port, bench.key_file, panels.SOURCES[source], *options)


class Bench:
    def __init__(self, binary, port, key, key_file, directory, media):
        self.binary, self.port, self.key, self.key_file = binary, port, key, key_file
        self.directory = directory
        self.media = media
        self.sysfs = sensors.Sysfs(directory)
        self.history = panels.ring_history()
        self.captures = 0

    async def session(self, source):
        session = Session(self, source)
        await session.open()
        return session


class Session:
    def __init__(self, bench, source):
        self.bench, self.media = bench, bench.media
        self.requests = len(bench.media.requests)
        self.agent = Agent(bench, source)

    async def open(self):
        bench = self.bench
        await self.agent.logged("panel: input open", self.agent.since)
        self.assist = voice.Assist(await voice.connect(bench.port, bench.key))
        self.speaker = await panels.Speaker(self.assist.client).subscribe()
        self.reader = await voice.connect(bench.port, bench.key)
        self.watch = sensors.Watch()
        await self.watch.attach(self.reader)

    async def ready(self):
        await self.agent.open_gate()

    @property
    def playing(self):
        return self.speaker.states[-1][2] == "PLAYING"

    def play(self, name):
        self.speaker.order(media_url=self.media.url(name), announcement=True)

    def play_if_connected(self, name):
        with contextlib.suppress(APIConnectionError):
            self.play(name)

    async def until(self, condition, label, seconds=15):
        await announce.until(condition, label, seconds)

    async def play_endless(self, label):
        since, size = len(LOG), self.agent.capture.size
        self.play("endless")
        await self.until(lambda: self.playing and self.agent.capture.size > size + audio.RATE, f"{label}: samples reach the software output")
        check(any("announce: first block" in line for line in LOG[since:]), f"{label}: the announcement plays")

    async def close(self):
        for client in (self.assist.client, self.reader):
            await client.disconnect(force=True)

    async def end(self, *numbers):
        return await asyncio.to_thread(self.agent.process.end, numbers, SERVICE_SECONDS, 0.05)

    def ended(self, label, result, mark):
        code, elapsed = result
        check(code == 0, f"{label}: the agent ends with status 0 ({code})")
        check(elapsed < PROMPT, f"{label}: it takes {elapsed:.2f} s, less than {PROMPT} s")
        check(LOG[mark:].count("stopped\n") == 1, f"{label}: it stops once")


async def quiet(session, label):
    agent, assist = session.agent, session.assist
    await asyncio.sleep(QUIET_SECONDS)
    await assist.client.device_info()
    status = await agent.panel()
    check(status.phase == "idle" and not assist.started.is_set() and not assist.frames, f"{label}: no run and no audio from the microphone side")
    check(not status.lit and not panels.rings(agent.since), f"{label}: the ring is untouched")
    check(not session.playing and agent.capture.size == 0, f"{label}: the output plays nothing")
    check(len(session.media.requests) == session.requests, f"{label}: nothing is fetched")
    check((status.volume, status.output_muted) == (50, False), f"{label}: the volume is the first one")


async def together(session):
    agent, assist, bench = session.agent, session.assist, session.bench
    await session.watch.until({sensors.CPU: 33.12} | sensors.light(0), sensors.SLACK, "the sensors report")
    panels.no_hardware(agent)
    _, answers = await asyncio.to_thread(api.mdns_query, bench.port + 1, "_esphomelib._tcp.local", 12)
    check(any(getattr(answer, "port", None) == bench.port for answer in answers), "mDNS names the port of the API")

    say("-- an announcement with volume, buttons and sensors")
    await session.play_endless("with everything on")
    bench.sysfs.put(f"{sensors.ZONE}/temp", "41250")
    status = await agent.panel("tap volume-up")
    check(status.volume == 55 and status.lit, "a button changes the volume during the announcement and the ring shows it")
    start = audio.segments(LOG[agent.since:])[-1][0]
    peak = max(audio.scaled(announce.SECOND, 55))
    await session.until(lambda: max(agent.capture.read(max(start, agent.capture.size - 9600)), default=0) == peak, "the output follows the button")
    check(True, f"the output follows the button, its peak is {peak}")
    await session.watch.until({sensors.CPU: 41.25}, sensors.SAMPLE_SECONDS + sensors.SLACK, "a sensor changes during the announcement")
    check(session.playing and not assist.frames, "the announcement goes on and no run starts")

    say("-- a run takes over from the announcement")
    since = len(LOG)
    await agent.until(lambda status: not status.lit)
    await panels.begin(agent, assist)
    await agent.logged("announce: ended (interrupted by the voice input)", since)
    await session.until(lambda: not session.playing, "the clients see the output idle")
    size, requests = agent.capture.size, len(session.media.requests)
    session.play("short")
    await agent.logged("output: refused, the voice input is open", since)
    bench.sysfs.put(f"{sensors.IIO}/in_intensity0_raw", "77")
    await assist.received(len(assist.frames) + HEARTBEAT)
    check(agent.capture.size == size and len(session.media.requests) == requests, "no announcement plays or is fetched while the microphone side is open")
    await agent.panel("switch 1")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "the mute switch aborts the run, once")
    await panels.silent(agent, assist, "mute switch")
    await panels.finish(agent, assist)
    await session.watch.until({sensors.CHANNEL_0: 77}, sensors.SAMPLE_SECONDS + sensors.SLACK, "the light changed meanwhile")

    say("-- an announcement while the switch mutes")
    since, count = len(LOG), len(assist.frames)
    session.play("short")
    await agent.logged("announce: ended (finished)", since)
    status = await agent.panel("tap action")
    check(status.mute == "on" and status.phase == "idle" and len(assist.frames) == count, "it plays to its end and opens no microphone")
    await agent.panel("switch 0")
    await agent.until(lambda status: status.mute == "off")
    await asyncio.sleep(0.5)
    check((await agent.panel()).phase == "idle" and len(assist.frames) == count and not session.playing, "unmuted: nothing starts by itself")
    bench.sysfs.put(f"{sensors.ZONE}/temp", "33120")
    bench.sysfs.put(f"{sensors.IIO}/in_intensity0_raw", "0")
    panels.mute_wins(agent.since)


async def stop_in_announcement(session, numbers):
    label = f"{signal.Signals(numbers[0]).name} during an announcement"
    say(f"-- {label}")
    await session.play_endless(label)
    mark, requests = len(LOG), len(session.media.requests)
    ending = asyncio.create_task(session.end(*numbers))
    await session.agent.logged("stopping on ", mark)
    session.play_if_connected("short")
    result = await ending
    session.ended(label, result, mark)
    size = session.agent.capture.size
    await session.until(lambda: "endless" in session.media.closed, f"{label}: the source is let go")
    await asyncio.sleep(0.3)
    check(session.agent.capture.size == size and len(session.media.requests) == requests, f"{label}: nothing plays and nothing new is fetched")
    check(not session.assist.started.is_set() and not session.assist.frames, f"{label}: no run starts")
    await session.close()


async def stop_in_run(session):
    agent, assist, media = session.agent, session.assist, session.media
    label = "SIGTERM during a run"
    say(f"-- {label}")
    await panels.begin(agent, assist)
    mark, requests = len(LOG), len(media.requests)
    ending = asyncio.create_task(session.end(signal.SIGTERM))
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], f"{label}: the client is told to abort, once")
    size, count = agent.capture.size, len(assist.frames)
    session.play("short")
    await session.until(lambda: STOPPING in LOG[mark:], f"{label}: an announcement is refused")
    check(not ending.done(), f"{label}: refused while the agent still waits for the client")
    assist.event("VOICE_ASSISTANT_RUN_END")
    session.ended(label, await ending, mark)
    check(agent.capture.size == size and len(media.requests) == requests and not session.playing, f"{label}: no announcement plays or is fetched")
    check(len(assist.frames) == count, f"{label}: no audio after the abort")
    check(panels.ends_released(mark, CHIP), f"{label}: the ring is released")
    await session.close()


async def stop_in_both(session):
    agent, assist, media = session.agent, session.assist, session.media
    label = "SIGTERM while a run waits for its answer and an announcement plays"
    say(f"-- {label}")
    await panels.begin(agent, assist)
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    await panels.silent(agent, assist, "end of speech")
    await session.play_endless(label)
    mark, requests, count = len(LOG), len(media.requests), len(assist.frames)
    ending = asyncio.create_task(session.end(signal.SIGTERM))
    await session.until(lambda: any("announce: ended (stopped)" in line for line in LOG[mark:]) or ending.done(), f"{label}: the announcement stops")
    check(any("announce: ended (stopped)" in line for line in LOG[mark:]), f"{label}: the announcement is stopped, not finished")
    size = agent.capture.size
    session.play_if_connected("short")
    with contextlib.suppress(APIConnectionError):
        assist.event("VOICE_ASSISTANT_RUN_END")
    session.ended(label, await ending, mark)
    check(agent.capture.size == size and len(media.requests) == requests, f"{label}: nothing plays and nothing new is fetched")
    check(len(assist.frames) == count, f"{label}: no audio from the microphone side")
    await session.close()


async def stop_in_answer(session):
    agent, assist, media = session.agent, session.assist, session.media
    label = "SIGTERM during a spoken answer"
    say(f"-- {label}")
    await panels.begin(agent, assist)
    initial = len(media.requests)
    assist.event("VOICE_ASSISTANT_TTS_END", {"url": media.url("short")})
    await assist.client.device_info()
    await assist.received(len(assist.frames) + 5)
    check(len(media.requests) == initial and not agent.capture.size, f"{label}: an answer without TTS start leaves the microphone streaming")
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    assist.event("VOICE_ASSISTANT_TTS_END", {"url": media.url("short")})
    await panels.silent(agent, assist, "end of speech")
    check(len(media.requests) == initial and not agent.capture.size, f"{label}: an answer without TTS start after VAD fetches nothing")
    since = len(LOG)
    assist.event("VOICE_ASSISTANT_TTS_START")
    assist.event("VOICE_ASSISTANT_TTS_END", {"url": media.url("endless")})
    await session.until(lambda: session.playing and agent.capture.size > audio.RATE, f"{label}: the answer reaches the software output")
    check(any("answer playing" in line for line in LOG[since:]) and not assist.finished, f"{label}: the answer plays and is not reported yet")
    for event in ("VOICE_ASSISTANT_TTS_END", "VOICE_ASSISTANT_TTS_START", "VOICE_ASSISTANT_TTS_END"):
        assist.event(event, {"url": media.url("short")} if event.endswith("_END") else None)
    await assist.client.device_info()
    position = agent.capture.size
    await session.until(lambda: agent.capture.size > position + audio.RATE // 2, f"{label}: the original answer continues")
    check(
        media.requests[initial:] == ["endless"] and session.playing and not assist.finished,
        f"{label}: repeated speech events cannot replace or restart the answer",
    )
    mark, requests, count = len(LOG), len(media.requests), len(assist.frames)
    ending = asyncio.create_task(session.end(signal.SIGTERM))
    await session.until(lambda: any("announce: ended (stopped)" in line for line in LOG[mark:]), f"{label}: the answer is stopped, not finished")
    size = agent.capture.size
    with contextlib.suppress(APIConnectionError):
        assist.event("VOICE_ASSISTANT_TTS_END", {"url": media.url("short")})
        assist.event("VOICE_ASSISTANT_RUN_END")
    session.ended(label, await ending, mark)
    check(agent.capture.size == size and len(media.requests) == requests, f"{label}: nothing plays and nothing new is fetched")
    check(assist.finished == [False], f"{label}: the client hears once that the answer was not played")
    check(len(assist.frames) == count, f"{label}: no audio from the microphone side")
    await session.close()


async def combination(bench, source):
    say(f"== everything at once, {source}")
    session = await bench.session(source)
    await quiet(session, "started with everything")
    await session.ready()
    await quiet(session, "with an open microphone side")
    await together(session)
    result_mark = len(LOG)
    session.ended("SIGTERM when idle", await session.end(signal.SIGTERM), result_mark)
    await session.close()
    for numbers in ((signal.SIGTERM,), (signal.SIGINT, signal.SIGTERM)):
        session = await bench.session(source)
        await quiet(session, "started again")
        await session.ready()
        bench.media.closed.clear()
        await stop_in_announcement(session, numbers)
    for scenario in (stop_in_run, stop_in_both, stop_in_answer):
        session = await bench.session(source)
        await session.ready()
        await scenario(session)


def refused(binary, *options):
    result = subprocess.run(
        [*binary, "serve", "--listen", "127.0.0.1:0", "--mac", api.MAC, *options],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10,
    )
    return result.stderr if result.returncode == 1 else ""


async def surface(bench, binary, options):
    agent = voice.Agent(binary, bench.port, bench.key_file, None, *options)
    try:
        await agent.wait_for("serving")
        client = await voice.connect(bench.port, bench.key)
        info = await client.device_info()
        entities, services = await client.list_entities_services()
        files = [os.readlink(entry) for entry in pathlib.Path(f"/proc/{agent.process.process.pid}/fd").iterdir()]
        check(not any(name.startswith(panels.HARDWARE) for name in files), "no input, audio, I2C or sysfs file is open")
        found = {entity.object_id for entity in entities}, bool(voice.features(info, client)), len(services)
        await client.disconnect()
        return found
    finally:
        agent.stop()


async def defaults(bench, default_binary):
    say("== nothing turns itself on")
    for name, binary in (("default build", default_binary), ("build with every feature", bench.binary)):
        check(await surface(bench, binary, []) == ({"uptime"}, False, 0), f"{name} with the options of the service: the uptime sensor and nothing else")
    lone = {
        "--voice synthetic": ({"uptime", "voice_notice"}, True, 0),
        f"--sensors {bench.sysfs.root}": ({"uptime", *sensors.NAMES, *sensors.AMBIENT}, False, 0),
        "--output simulated": ({"uptime", panels.OBJECT_ID}, False, 0),
        f"--output simulated --announce-source {bench.media.approved}": ({"uptime", panels.OBJECT_ID, "output_problem"}, False, 0),
    }
    for options, expected in lone.items():
        label = " ".join(option for option in options.split() if not option.startswith(("/", "http")))
        check(await surface(bench, bench.binary, options.split()) == expected, f"{label}: turns on only itself")
    for option, value in GATED.items():
        answer = refused(default_binary, option, value)
        reasons = (f"unknown option {option}", "unknown voice source", "need --voice")
        check(any(reason in answer for reason in reasons), f"the default build refuses {option}")
    answer = refused(bench.binary, "--ring-history", bench.history.name)
    check("--ring-history needs --peripherals" in answer and not os.listdir(bench.history.name), "without --peripherals nothing writes a history of the ring")

    supervisor = (BOARD / "rootfs-overlay/usr/sbin/opendot-agent-supervise").read_text()
    starts = re.findall(r"set -- serve (.*)", supervisor)
    check(len(starts) == 2 and {word for line in starts for word in re.findall(r"--[a-z-]+", line)} <= SERVICE_OPTIONS, "the service passes no option of voice, sensors, output or announcements")
    script = (BOARD / "post-build.sh").read_text().replace("\\\n", " ")
    builds = [line for line in script.splitlines() if "cargo build " in line and "-p opendot-agent" in line]
    ul9 = [line for line in builds if "UL9_FEATURE" in line]
    default = [line for line in builds if line not in ul9]
    check(len(default) == 1 and "feature" not in default[0] and "AGENT_HTTPS=${OPENDOT_AGENT_HTTPS-0}" in script,
          "the image builds the default agent unless HTTPS is requested")
    options = (script.split(default[0], 1)[1] if default else "").split('env -i "$@"', 1)[0].strip().splitlines()
    check(options[:3] == ['if [ "$AGENT_HTTPS" = 1 ]; then', '\tset -- "$@" --features announce-https', 'fi']
          and not any("set --" in line for line in options[3:]),
          "only the explicit HTTPS profile adds agent features")
    guarded = [block.split("\nfi\n", 1)[0] for block in script.split('if [ -n "$UL9_PROFILE" ]; then\n')[1:]]
    check(len(ul9) == 1
          and " ".join(ul9[0].split()).endswith('--bin opendot-agent --features "$UL9_FEATURE" --message-format=json-render-diagnostics > "$UL9_LOG"')
          and 'CARGO_TARGET_DIR="$UL9_BUILD"' in ul9[0]
          and "UL9_BUILD=$BUILD_DIR/opendot-agent-ul9" in script
          and "UL9_RING=${OPENDOT_UL9_RING-0}" in script
          and "UL9_BUTTON=${OPENDOT_UL9_BUTTON-0}" in script
          and re.findall(r"^\s*(UL9_PROFILE=\S+|UL9_FEATURE=\S+)$", script, re.M)
          == ["UL9_PROFILE=ul9-ring", "UL9_FEATURE=ul9-ring", "UL9_PROFILE=ul9-button", "UL9_FEATURE=ul9-button",
              "UL9_PROFILE=satellite", "UL9_FEATURE=satellite-ring,announce-https,speaker-output"]
          and "SATELLITE=${OPENDOT_SATELLITE-0}" in script
          and any(ul9[0] in block and not re.search(r"^el(se|if)\b", block, re.M) for block in guarded),
          "a second agent is built only for OPENDOT_UL9_RING=1, OPENDOT_UL9_BUTTON=1 or OPENDOT_SATELLITE=1, each with its own features, apart from the default agent")
    manifest = (REPOSITORY / "agent/Cargo.toml").read_text()
    check(not re.search(r"^default\s*=", manifest, re.M), "no feature is on by default")
    check(re.findall(r"^((?:ul9|panel|satellite)[a-z-]*) = (\[.*\])$", manifest, re.M)
          == [("ul9-button", '["ul9-input"]'),
              ("ul9-improv", '["ul9-button", "opendot-peripherals/improv-store"]'),
              ("ul9-ring", '["ul9-improv", "panel-ring"]'),
              ("panel-ring", '["opendot-peripherals/ring-write"]'),
              ("satellite", '["ul9-button"]'),
              ("satellite-ring", '["satellite", "panel-ring"]'),
              ("ul9-input", '["dep:micprobe", "dep:voice-input", "dep:wake-word"]')],
          "the ul9 button feature and the satellite add only input, Improv adds the store and the ring adds the sysfs writer")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--default-build", required=True)
    parser.add_argument("--runner")
    parser.add_argument("--port", type=int, default=16453)
    parser.add_argument("--source", choices=panels.SOURCES, action="append")
    arguments = parser.parse_args()
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    runner = panels.agent_runner(arguments.runner)
    directory = pathlib.Path(tempfile.mkdtemp())
    media = announce.Source()
    await media.start()
    try:
        key = base64.b64encode(os.urandom(32)).decode()
        key_file = directory / "key"
        key_file.touch(0o600)
        key_file.write_text(f"{api.MAC} {key}\n")
        bench = Bench([*runner, arguments.binary], arguments.port, key, str(key_file), directory, media)
        await defaults(bench, [*runner, arguments.default_build])
        for source in arguments.source or panels.SOURCES:
            await combination(bench, source)
        check(not any(line.startswith("panel: signalling faulty") for line in LOG), "no start or stop counts as a fault of the ring")
        check(key not in "".join(LOG) and announce.TOKEN not in "".join(LOG), "neither the key nor a media address is in the agent log")
        check(not any("panicked" in line for line in LOG), "the agent never panics")
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    check_run.run(main)
