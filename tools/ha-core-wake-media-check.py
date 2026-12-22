import argparse
import asyncio
import functools
import importlib.util
import pathlib
import re
import struct
import sys
import tempfile

from homeassistant.helpers import entity_registry

HERE = pathlib.Path(__file__)
spec = importlib.util.spec_from_file_location("ha_core_wake_check", HERE.with_name("ha-core-wake-check.py"))
wake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wake)
sys.modules["ha_core_check"] = wake.core


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, HERE.with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


announcer = load("ha-core-announce-check")
media = load("ha-core-media-check")
core, wired, chain, aborts = wake.core, wake.wired, wake.chain, wake.wired.aborts
if not (announcer.core is media.core is wired.core is core):
    raise SystemExit("FAIL: the checks share one copy of the core module and its state")
check, say, until = core.check, core.say, core.until

MEDIA_SECONDS = 30
TAIL = int(0.15 * chain.RATE)
HOLD = 3
SCAN = 5
STRIDE = chain.SEARCH - chain.TAPS - chain.FACTOR * 20
HEARD = re.compile(r'wake: heard "Okay Nabu", probability (\d+) of 255, started$')
FRAME = re.compile(r"input: \d+ blocks of .* at frame (\d+)$")
REQUESTED = re.compile(r"voice: run (\d+) requested")
WAITS = re.compile(r"voice: run (\d+) waits for the playback to release the output")


async def long_source(hass, directory):
    short = media.SECONDS
    media.SECONDS = MEDIA_SECONDS
    try:
        return await media.make_source(hass, directory)
    finally:
        media.SECONDS = short


async def frame_now(agent):
    mark = agent.mark()
    await agent.command("status")
    async with asyncio.timeout(10):
        while True:
            for line in agent.lines[mark:]:
                if match := FRAME.search(line):
                    return int(match[1])
            await asyncio.sleep(0.005)


async def reach(agent, target):
    while (now := await frame_now(agent)) < target:
        await asyncio.sleep(min(max((target - now) / chain.RATE, 0.02), 0.5))
    return now


class Stage:
    def __init__(self, hass, agent, satellite, bench, player, source):
        self.hass, self.agent, self.satellite, self.bench = hass, agent, satellite, bench
        self.player, self.source, self.calls = player, source, bench.calls
        self.ids = set()

    def remember(self):
        self.ids.update(media.conversions(self.hass))

    async def play(self, label):
        agent, player = self.agent, self.player
        mark, size = agent.mark(), player.capture.size
        player.states = []
        await player.play(self.source.url, announce=None)
        line = await agent.wait_for(mark, "media: first block")
        check("(cue " not in line and not agent.since(mark, "announce: first block"), f"{label}: the log has no cue time")
        await until(lambda: player.state == "playing", f"{label}: Home Assistant shows playing")
        await until(lambda: player.capture.size > size, f"{label}: the output gets the media")
        self.remember()
        return mark

    async def untouched(self, label, mark, count, runs, seconds):
        await asyncio.sleep(seconds)
        seen = [
            line for line in self.agent.lines[mark:]
            if line.startswith(("wake: heard", "input: started")) or REQUESTED.search(line)
        ]
        check(not seen, f"{label}: no wake decision, no input start and no run request {seen[:2]}")
        check(
            len(self.calls) == count and not core.new_runs(self.hass, runs),
            f"{label}: no STT call and no pipeline run",
        )
        check(self.satellite.state == "idle", f"{label}: the satellite stays idle")

    async def positive(self, label):
        agent, bench = self.agent, self.bench
        mark = agent.mark()
        table = await bench.handed_over("joined")
        heard = [match for line in agent.lines[mark:] if (match := HEARD.search(line))]
        check(len(heard) == 1, f"{label}: the agent logs one recognised word ({len(heard)})")
        check(
            not [line for line in agent.since(mark, "wake: heard") if "refused" in line],
            f"{label}: the word is not refused",
        )
        say(f"   {label}: probability {heard[0][1]} of 255, missed words so far {bench.missed}")
        return table

    async def word_during_media(self):
        label = "the word during plain media"
        agent, bench, player = self.agent, self.bench, self.player
        count, runs = len(self.calls), core.pipeline_runs(self.hass)
        mark = await self.play(label)
        await asyncio.sleep(wake.WARM)
        word = bench.samples["word"]
        said = agent.mark()
        await agent.command(f"say {bench.numbers['word']}")
        [first] = await wired.logged(agent, said, r"input: speaking from frame (\d+)")
        bench.content.microphones.say(first, word)
        await reach(agent, first + len(word) * chain.FACTOR + TAIL)
        check(player.state == "playing", f"{label}: the media still plays when the word has ended")
        await self.untouched(f"{label}, while it plays", mark, count, runs, 0)
        await player.call("media_stop")
        await announcer.ended(agent, mark, "stopped", label, plain=True)
        await until(lambda: player.state == "idle", f"{label}: the player is idle after media_stop")
        await self.untouched(f"{label}, {HOLD} s after media_stop", mark, count, runs, HOLD)

    async def first_tap(self, audio, started, label):
        samples = struct.unpack(f"<{len(audio) // 2}h", audio)
        microphones = self.bench.content.microphones
        first = max(started - 2 * STRIDE, 0)
        for _ in range(2 + SCAN * chain.RATE // STRIDE):
            found = await asyncio.to_thread(microphones.align, samples, first)
            if found:
                break
            first += STRIDE
        else:
            raise SystemExit(f"FAIL: {label}: the STT audio matches no microphone frame within {SCAN} s of the start")
        check(len(found) == 1, f"{label}: the STT audio matches microphone 0 at exactly one frame")
        [oldest] = found
        check(
            oldest >= started,
            f"{label}: the STT has nothing captured before the start ({chain.milliseconds(oldest - started):.1f} ms after it)",
        )
        await asyncio.to_thread(microphones.locate, [audio], oldest)
        return oldest

    async def run_during_media(self):
        label = "the manual run during plain media"
        agent, player = self.agent, self.player
        await self.play(label)
        await asyncio.sleep(1)
        before = agent.mark()
        call = await core.streaming(self.hass, agent, label)
        await agent.wait_for(before, "requested")
        lines = agent.lines[before:]
        asked = [(i, int(match[1])) for i, line in enumerate(lines) if (match := REQUESTED.search(line))]
        check(len(asked) == 1, f"{label}: one run is requested")
        [(requested, number)] = asked
        check(
            not agent.since(before, "media: ended") and not agent.since(before, "announce: ended"),
            f"{label}: the media is held, nothing ends",
        )
        await asyncio.sleep(0.3)
        held = player.capture.size
        await asyncio.sleep(0.5)
        check(player.capture.size == held, f"{label}: no media sample reaches the output while the run is open")
        check(player.state == "playing", f"{label}: Home Assistant still shows playing")
        waits = [(i, int(match[1])) for i, line in enumerate(lines) if (match := WAITS.search(line))]
        check(
            all(i < requested and found == number for i, found in waits),
            f"{label}: the wait for the output, if logged ({len(waits)}), is for run {number} and before its request",
        )
        [started] = await wired.logged(agent, before, r"input: started at frame (\d+)")
        await until(lambda: len(call.audio) >= wake.COMPARED, f"{label}: enough audio reaches the test STT")
        oldest = await self.first_tap(bytes(call.audio[: wake.COMPARED]), started, label)
        say(f"   {label}: the first frame at the STT is {chain.milliseconds(oldest - started):.1f} ms after the start")
        mark, size, received = agent.mark(), player.capture.size, len(call.audio)
        player.states = []
        await player.play(self.source.url, announce=None)
        self.remember()
        await until(
            lambda: len(call.audio) > received + 10 * core.FRAME_BYTES, f"{label}: the STT still gets audio after the new media"
        )
        check(not agent.since(mark, "output: refused"), f"{label}: the new media is accepted and held, not refused")
        check(
            not agent.since(mark, "media: first block") and player.capture.size == size and player.state == "playing",
            f"{label}: the new media is not played while the run is open",
        )
        mark = agent.mark()
        await agent.command("stop")
        await core.until(
            lambda: aborts.abort_line(agent.lines, mark, number, ("stopped",)), f"agent reports 'run {number} aborting, stopped'"
        )
        await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle")
        stopped = mark
        await agent.wait_for(stopped, "media: first block", 20)
        await until(lambda: player.capture.size > size, f"{label}: the held media plays after the run")
        check(player.state == "playing", f"{label}: Home Assistant shows playing again")
        await core.quiet(self.hass, agent, f"{label}, after stop")
        await player.call("media_stop")
        await announcer.ended(agent, stopped, "stopped", label, plain=True)
        await until(lambda: player.state == "idle", f"{label}: the player is idle after media_stop")


async def scenario(arguments, spoken, hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agent = source = None
    stage = None
    try:
        source = await long_source(hass, directory)
        await core.add_speech(hass)
        capture = announcer.audio.Capture(directory / "capture")
        paths = []
        for name, data in spoken.items():
            path = directory / f"{name}.pcm"
            await asyncio.to_thread(path.write_bytes, data)
            paths += ["--simulated-speech", str(path)]
        core.Agent.source = arguments.source
        core.Agent.options = [
            "--wake-word", arguments.model, *paths,
            "--output", media.OUTPUT, "--announce-capture", str(capture.path), "--announce-source", announcer.PROXY,
        ]
        agent = wake.Agent(binary, port, str(key_file))
        await agent.wait_for(0, "serving")
        await wired.check_profile(agent, agent.source)
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await wired.until_open(agent)
        await core.quiet_start(hass, agent)
        check(bool(agent.since(0, "wake: on")), "the agent listens for the wake word")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = media.Player(hass, entity_id, capture)
        check(player.state == "idle", "the announcer is idle")
        await player.level(70)
        bench = wake.Bench(hass, agent, satellite, spoken)
        stage = Stage(hass, agent, satellite, bench, player, source)
        await stage.positive("the word without media")
        await stage.word_during_media()
        await stage.positive("the next whole word")
        await stage.run_during_media()
        say(f"== the detector missed {bench.missed} words")
    finally:
        if agent:
            await agent.kill()
        if source:
            await source.stop()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    private = (*announcer.SECRETS, "mp3", source.name, f":{source.port}", *stage.ids)
    check(not any(text in log for text in private), "no address, path, name or conversion in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--source", choices=wired.CLOCKS, default="simulated-ul9")
    arguments = parser.parse_args()
    core.run(arguments.agent, functools.partial(scenario, arguments, wake.record(arguments.recordings)))
