import argparse
import asyncio
import collections
import importlib.util
import pathlib
import statistics
import struct
import time

spec = importlib.util.spec_from_file_location("wired", pathlib.Path(__file__).with_name("ha-core-input-check.py"))
wired = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wired)
core, chain, check, say = wired.core, wired.chain, wired.check, wired.say

RATE = 16000
PAUSE = 0.5
PAUSE_SAMPLES = int(PAUSE * RATE)
SILENCE = {"joined": 0, "paused": PAUSE_SAMPLES}
COMMAND = 1.5
WARM = 1.6
MISSES = 30
COMPARED = 12 * core.FRAME_BYTES
CLOCK_ERROR = 480
ROUNDING = {"stepped": 16, "real": 1920}


def command_offsets(word_end, silence, first_retained):
    command = word_end + silence * chain.FACTOR
    skipped = max(0, first_retained - command)
    kept = max(0, command - max(first_retained, word_end))
    return chain.milliseconds(skipped), chain.milliseconds(kept)


class Agent(core.Agent):
    def __init__(self, *arguments):
        self.times = []
        super().__init__(*arguments)

    def heard(self, line):
        self.times.append(time.monotonic())
        super().heard(line)

    def at(self, mark, text):
        return next(at for line, at in zip(self.lines[mark:], self.times[mark:]) if text in line)


class Bench:
    def __init__(self, hass, agent, satellite, recordings):
        self.hass, self.agent, self.satellite = hass, agent, satellite
        self.numbers = {name: i + 1 for i, name in enumerate(recordings)}
        self.samples = {name: struct.unpack(f"<{len(data) // 2}h", data) for name, data in recordings.items()}
        self.content = wired.Content()
        self.calls = hass.data["opendot_test"]
        self.missed = 0
        self.attempts, self.misses = collections.Counter(), collections.Counter()

    async def spoken(self, name, condition):
        loop = asyncio.get_running_loop()
        while True:
            await wired.until_open(self.agent)
            await core.until(lambda: self.satellite.state == "idle", "the satellite is idle")
            await asyncio.sleep(WARM)
            count, runs, mark = len(self.calls), core.pipeline_runs(self.hass), self.agent.mark()
            await self.agent.command(f"say {self.numbers[name]}")
            [first] = await wired.logged(self.agent, mark, r"input: speaking from frame (\d+)")
            self.content.microphones.say(first, self.samples[name])
            self.attempts[condition] += 1
            end = loop.time() + len(self.samples[name]) / RATE
            while loop.time() < end:
                if self.agent.since(mark, "wake: heard"):
                    [started] = await wired.logged(self.agent, mark, r"input: started at frame (\d+)")
                    return count, runs, mark, first + len(self.samples["word"]) * chain.FACTOR, started
                await asyncio.sleep(0.002)
            self.missed += 1
            self.misses[condition] += 1
            check(self.missed <= MISSES, f"the detector missed {name!r}, {self.missed} so far")

    async def stopped(self, count, runs, mark, label):
        await self.agent.wait_for(mark, "idle, ")
        await core.until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        await core.until(lambda: all(call.outcome != "listening" for call in self.calls), f"{label}: the STT call ends")
        check(
            len(self.calls) <= count + 1 and len(core.new_runs(self.hass, runs)) == 1,
            f"{label}: Home Assistant ran one pipeline",
        )
        check(
            [len(self.agent.since(mark, f"wake: {line}")) for line in ("not listening", "run ")] == [1, 1],
            f"{label}: the log says that the detector stopped and started the run",
        )

    async def handed_over(self, name):
        label = f"the wake word, {name}"
        count, runs, mark, word_end, started = await self.spoken(name, name)
        await core.until(
            lambda: len(self.calls) == count + 1 and len(self.calls[-1].audio) >= COMPARED,
            f"{label}: audio reaches the test STT",
        )
        call = self.calls[-1]
        _, newest = await self.content.locate(bytes(call.audio[:COMPARED]), started, label)
        missing = newest[0] - chain.TAPS + 1 - started
        check(
            CLOCK_ERROR <= missing < CLOCK_ERROR + ROUNDING[wired.CLOCKS[self.agent.source]],
            f"{label}: {missing} frames after the start are missing",
        )
        skipped, kept = command_offsets(word_end, SILENCE[name], started + missing)
        heard = self.agent.at(mark, "wake: heard")
        await self.agent.command("stop")
        await self.stopped(count, runs, mark, label)
        return {
            "word end to decision": chain.milliseconds(started - word_end),
            "decision to ready to speak": (self.agent.at(mark, " ready to speak") - heard) * 1000,
            "decision to the accepted run": (self.agent.at(mark, " streaming") - heard) * 1000,
            "decision to the first PCM at the STT": (call.arrivals[0][0] - heard) * 1000,
            "lost after the word": chain.milliseconds(started + missing - word_end),
            "command clip skipped": skipped,
            "leading silence kept": kept,
        }

    async def muted(self):
        label = "a press right after the wake word"
        count, runs, mark, _, _ = await self.spoken("paused", "muted")
        await self.agent.command("press 0")
        pressed, _ = await wired.logged(self.agent, mark, r"pressed at frame (\d+), reported at frame (\d+)")
        await self.stopped(count, runs, mark, label)
        await asyncio.sleep(len(self.samples["paused"]) / RATE)
        check(not any(call.audio for call in self.calls[count:]), f"{label}: the STT gets no audio")
        mark = self.agent.mark()
        await self.agent.command("release")
        [released] = await wired.logged(self.agent, mark, r"released at frame (\d+)")
        self.content.microphones.presses.append((pressed, released))
        [opened] = await wired.logged(self.agent, mark, r"input: open at frame (\d+)")
        self.content.not_before = opened
        await wired.run(self.hass, self.agent, self.satellite, self.content, "the next run")


def record(directory):
    word, sentences = ((directory / f"{name}.pcm").read_bytes() for name in ("word", "sentences"))
    command = sentences[: int(COMMAND * RATE) * 2]
    return {"word": word, "joined": word + command, "paused": word + bytes(PAUSE_SAMPLES * 2) + command}


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    agent = Agent(binary, port, str(key_file))
    try:
        await core.add_speech(hass)
        await agent.wait_for(0, "serving")
        await wired.check_profile(agent, agent.source)
        entry = await core.add_device(hass, port, key, wrong_key)
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await wired.until_open(agent)
        await core.quiet_start(hass, agent)
        bench = Bench(hass, agent, satellite, arguments.spoken)
        tables = {name: [await bench.handed_over(name) for _ in range(arguments.repeat)] for name in ("joined", "paused")}
        await bench.muted()
        say(f"== the detector missed {bench.missed} words")
        say("== missed of all attempts, per condition")
        for name in tables:
            say(f"   {name}: {bench.misses[name]} of {bench.attempts[name]}")
        say(f"== the final press case: missed {bench.misses['muted']} of {bench.attempts['muted']} attempts")
        for name, rows in tables.items():
            say(f"== {name}, {arguments.repeat} runs, median (least-most) ms")
            for title in rows[0]:
                values = [row[title] for row in rows]
                say(f"   {title}: {statistics.median(values):.0f} ({min(values):.0f}-{max(values):.0f})")
    finally:
        await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--source", choices=wired.CLOCKS, default="simulated-ul9")
    parser.add_argument("--repeat", type=int, default=5)
    arguments = parser.parse_args()
    arguments.spoken = record(arguments.recordings)
    paths = []
    for name, data in arguments.spoken.items():
        path = pathlib.Path(f"/tmp/wake-{name}.pcm")
        path.write_bytes(data)
        paths += ["--simulated-speech", str(path)]
    core.Agent.source = arguments.source
    core.Agent.options = ["--wake-word", arguments.model, *paths]
    core.run(arguments.agent, scenario)
