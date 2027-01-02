import argparse
import asyncio
import base64
import functools
import importlib.util
import os
import pathlib
import re
import shutil
import statistics
import struct
import tempfile
import time
from importlib.metadata import version

spec = importlib.util.spec_from_file_location("ha_wake_word_check", pathlib.Path(__file__).with_name("ha-wake-word-check.py"))
wake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wake)
chain, voice, api, check, say, LOG = wake.chain, wake.voice, wake.api, wake.check, wake.say, wake.LOG
release_spec = importlib.util.spec_from_file_location("ring_release", pathlib.Path(__file__).with_name("ring_release.py"))
ring_release = importlib.util.module_from_spec(release_spec)
release_spec.loader.exec_module(ring_release)
aborts_spec = importlib.util.spec_from_file_location("abort_line", pathlib.Path(__file__).with_name("abort_line.py"))
aborts = importlib.util.module_from_spec(aborts_spec)
aborts_spec.loader.exec_module(aborts)

PAUSE = 0.5
COMMAND = 1.5
DELAYS = (0, 0.3, 0.8)
TOO_LATE = 2
CLOCK_ERROR = 480
ROUNDING = {"simulated-ul9:stepped": 16, "simulated-ul9": 1920}
LATE_BLOCK = 1920
VERIFIED = "panel: signalling verified"
CHIPS = ("lp5036", "is31fl3246")
MOMENTS = (0, 0.15, 0.6)
CAUSES = ("stop", "press 0", "pulse 20", "xrun", "gap", "clock", "events", "unplug", None)
RING = ("panel fail 5 1", "panel take 5")
SIGNALLING = "the signalling failed"
READY = "panel: ring ready 12 modules 255 x [0 0 20]"
FRAMES = 12
AGAIN = 3
RELEASE_WAIT = 5
MISSES = 60


class Agent(chain.Agent):
    def __init__(self, *arguments):
        self.heard_at = []
        super().__init__(*arguments)

    def heard(self, line):
        self.heard_at.append(time.monotonic())
        super().heard(line)

    async def at(self, pattern, since):
        await self.logged(pattern, since)
        for line, at in zip(LOG[since:], self.heard_at[since:]):
            if re.search(pattern, line):
                return at


class Assist(voice.Assist):
    def __init__(self, client):
        self.answer = asyncio.Event()
        self.answer.set()
        super().__init__(client)

    async def start(self, *arguments):
        self.started_at = time.monotonic()
        port = await super().start(*arguments)
        await self.answer.wait()
        return port


class Link:
    def __init__(self, port):
        self.port = port
        self.answers = asyncio.Event()
        self.answers.set()

    async def __aenter__(self):
        self.server = await asyncio.start_server(self.joined, "127.0.0.1", 0)
        return self.server.sockets[0].getsockname()[1]

    async def __aexit__(self, *_):
        self.server.close()

    async def joined(self, reader, writer):
        from_agent, to_agent = await asyncio.open_connection("127.0.0.1", self.port)
        await asyncio.gather(self.copy(reader, to_agent, self.answers), self.copy(from_agent, writer, None))

    async def copy(self, reader, writer, gate):
        try:
            while data := await reader.read(4096):
                if gate:
                    await gate.wait()
                writer.write(data)
                await writer.drain()
        except ConnectionError:
            pass
        finally:
            writer.close()


class Bench(wake.Bench):
    def __init__(self, agent, port, key, recordings, microphones, samples, rounding):
        super().__init__(agent, port, key, recordings)
        self.microphones = microphones
        self.samples = samples
        self.rounding = rounding
        self.panel = False
        self.ring = ring_release.Ring(None)
        self.missed = 0

    async def connect(self):
        if self.assist:
            self.assist.answer.set()
        self.assist = Assist(await voice.connect(self.port, self.key))
        await self.assist.client.device_info()

    async def say(self, name):
        first, last, seconds = await super().say(name)
        self.microphones.say(first, self.samples[name])
        return first, last, seconds

    async def command(self, name, delay=0):
        await self.ready()
        self.assist.delay = delay
        since = len(LOG)
        first, _, seconds = await self.say(name)
        word_end = first + len(self.samples["word"]) * chain.FACTOR
        await asyncio.sleep(seconds)
        if not any(line.startswith("wake: heard") for line in LOG[since:]):
            self.missed += 1
            check(self.missed <= MISSES, f"the detector missed {name!r}, {self.missed} so far")
            return await self.command(name, delay)
        heard = await self.agent.at("wake: heard .* started", since)
        [started] = await self.agent.logged(r"input: started at frame (\d+)", since)
        return since, word_end, started, heard

    async def exact(self, started):
        await self.assist.received(FRAMES)
        _, newest = self.microphones.locate(self.assist.frames[:FRAMES], started)
        after = newest[0] - chain.TAPS + 1 - started
        if not self.panel:
            check(CLOCK_ERROR <= after < CLOCK_ERROR + self.rounding, f"the run holds nothing older than its start and misses {after} frames after it")
            return started + after
        lines = LOG[LOG.index(f"input: started at frame {started}\n"):]
        blue = next(int(found[1]) for found in (re.match(r"voice: run \d+ blue written after (\d+) ms", line) for line in lines) if found)
        lit = blue * chain.RATE // 1000
        least = max(CLOCK_ERROR, CLOCK_ERROR + lit - LATE_BLOCK)
        most = CLOCK_ERROR + lit + chain.RATE // 1000 + LATE_BLOCK + self.rounding
        check(least <= after < most, f"the run holds nothing from before the blue, {blue} ms after its start, and misses {after} frames")
        return started + after


def record(directory):
    recordings = {name: (directory / f"{name}.pcm").read_bytes() for name in ("word", "sentences")}
    command = recordings["sentences"][: int(COMMAND * wake.RATE) * 2]
    recordings["joined"] = recordings["word"] + command
    recordings["paused"] = recordings["word"] + bytes(int(PAUSE * wake.RATE) * 2) + command
    paths = []
    for name, data in recordings.items():
        path = directory / f"latency-{name}.pcm"
        path.write_bytes(data)
        paths += ["--simulated-speech", str(path)]
    numbers = {name: (i + 1, len(data) / 2 / wake.RATE) for i, (name, data) in enumerate(recordings.items())}
    return paths, numbers, {name: struct.unpack(f"<{len(data) // 2}h", data) for name, data in recordings.items()}


def spread(values):
    return f"{statistics.median(values):.0f} ({min(values):.0f}-{max(values):.0f})"


async def once(bench, name, delay):
    since, word_end, started, heard = await bench.command(name, delay)
    oldest = await bench.exact(started)
    ready = await bench.agent.at(r"voice: run \d+ ready to speak", since)
    streaming = await bench.agent.at(r"voice: run \d+ streaming", since)
    row = {
        "word end to decision": chain.milliseconds(started - word_end),
        "decision to the request at the client": (bench.assist.started_at - heard) * 1000,
        "decision to ready to speak": (ready - heard) * 1000,
        "decision to the accepted run": (streaming - heard) * 1000,
        "decision to the first PCM at the client": (bench.assist.times[0] - heard) * 1000,
        "lost after the word": chain.milliseconds(oldest - word_end),
        "of it after the decision": chain.milliseconds(oldest - started),
    }
    say("   " + ", ".join(f"{key} {value:.1f}" for key, value in row.items()))
    await bench.finish()
    return row


async def measure(bench, repeat):
    tables = []
    for name in ("joined", "paused"):
        for delay in DELAYS:
            say(f"-- {name}, the client answers after {delay} s")
            rows = [await once(bench, name, delay) for _ in range(repeat)]
            tables.append((name, delay, rows))
    say(f"== the detector missed {bench.missed} of {bench.missed + 2 * len(DELAYS) * repeat} words")
    for name, delay, rows in tables:
        say(f"== {name}, the client answers after {delay} s, {repeat} runs, median (least-most) ms")
        for key in rows[0]:
            say(f"   {key}: {spread([row[key] for row in rows])}")


async def settled(bench, since):
    try:
        async with asyncio.timeout(RELEASE_WAIT):
            while bench.ring.state(LOG, since) == "lit":
                await asyncio.sleep(0.005)
    except TimeoutError:
        pass
    return bench.ring.state(LOG, since)


async def released(bench, since):
    try:
        async with asyncio.timeout(RELEASE_WAIT):
            while bench.ring.verdict(LOG, since, READY) == "waiting":
                await asyncio.sleep(0.005)
    except TimeoutError:
        pass
    check(bench.ring.verdict(LOG, since, READY) == "released", "the ring is released after the run")


async def accepted(bench, name, delay):
    say(f"-- {name}, the client answers after {delay} s")
    since, _, started, _ = await bench.command(name, delay)
    await bench.agent.logged(re.escape(READY), since)
    await bench.exact(started)
    lines = LOG[since:]
    at = [next(i for i, line in enumerate(lines) if text in line) for text in ("input: started at", " ready to speak", " streaming")]
    check(at[0] < at[1] and (not delay or at[1] < at[2]), "ready to speak comes after the start of the capture and does not wait for the client")
    await bench.finish()
    await released(bench, since)


async def nothing_left(bench):
    await bench.ready()
    since = len(LOG)
    await bench.agent.command("start 900")
    [started] = await bench.agent.logged(r"input: started at frame (\d+)", since)
    await bench.exact(started)
    await bench.finish()


async def abandoned(bench, run, since=None):
    assist = bench.assist
    await asyncio.wait_for(assist.ended.wait(), 5)
    check(assist.stops[0] is True and not assist.frames, "the run is aborted, the client got no audio")
    assist.answer.set()
    await assist.client.device_info()
    await asyncio.sleep(0.3)
    check(not assist.frames, "the late answer of the client brings no audio")
    if since is not None:
        check(await settled(bench, since) != "lit", "the ring is not left lit")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await bench.agent.idle()
    check(await bench.runs() == run, "no other run started")


async def never_asked(bench, run, since):
    assist = bench.assist
    spared = lambda: assist.request is None and not assist.stops and not assist.frames
    ended = lambda: aborts.ended_unasked(LOG, since, run, SIGNALLING)
    check(ended(), "without a request the signalling ended the run at once")
    check(spared(), "the client got no request and no audio")
    assist.answer.set()
    await assist.client.device_info()
    await asyncio.sleep(0.3)
    check(spared(), "the client gets no request and no audio afterwards")
    check(not bench.ring.scenes(LOG, since), "the ring is not lit")
    await bench.agent.idle()
    check(await bench.runs() == run and ended(), "no other run started")


async def unsignalled(bench, run, since):
    if aborts.requested(LOG, since, run):
        await abandoned(bench, run)
    else:
        await never_asked(bench, run, since)


async def cancelled(bench, cause, moment):
    say(f"-- {cause or 'lost client'}, {moment} s after the decision, the client has not answered")
    bench.assist.answer.clear()
    since, _, _, _ = await bench.command("paused")
    run = await bench.runs()
    await asyncio.sleep(moment)
    if cause:
        await bench.agent.command(cause)
        await abandoned(bench, run, since)
    else:
        await bench.assist.client.disconnect(force=True)
        await bench.agent.logged("voice: client gone", since)
        check(not bench.assist.frames, "the client got no audio")
        await bench.connect()
        check(await settled(bench, since) != "lit", "the ring is not left lit")
    if cause == "press 0":
        await bench.agent.command("release")
    await nothing_left(bench)


async def dark(bench, cause):
    say(f"-- {cause}, the ring cannot show that it is ready")
    bench.assist.answer.clear()
    begin = len(LOG)
    bench.ring.act(cause)
    bench.agent.send(cause)
    since, _, _, _ = await bench.command("paused")
    await bench.agent.logged(SIGNALLING, since)
    await unsignalled(bench, await bench.runs(), since)
    failure = bench.ring.failure(LOG, begin)
    check(failure is not None, "the ring says that it cannot be written or verified")
    after = failure + 1
    if cause == "panel take 5":
        after = len(LOG)
        bench.ring.act("panel give 5")
        bench.agent.send("panel give 5")
    await bench.agent.logged(VERIFIED, after)
    verified = next(i for i in range(after, len(LOG)) if VERIFIED in LOG[i])
    check(not bench.ring.scenes(LOG, begin), "the ring never said that it was lit")
    check(bench.ring.recovered(LOG, begin, after, verified), "the ring is released at its baseline between the failure and the first verified signalling")
    await nothing_left(bench)


async def too_late(bench):
    say(f"-- the client answers after {TOO_LATE} s")
    bench.assist.answer.clear()
    since, _, _, _ = await bench.command("paused")
    run = await bench.runs()
    await bench.agent.logged(r"input: closed at frame (\d+), (overflow)", since)
    await abandoned(bench, run, since)
    await nothing_left(bench)


async def again(bench):
    say("-- the word again after an abort, the client never answered the run")
    bench.assist.answer.clear()
    begin = len(LOG)
    await bench.command("paused")
    run, since = await bench.runs(), len(LOG)
    await bench.agent.command("stop")
    await chain.until_open(bench.agent)
    check(await settled(bench, begin) != "lit", "the abort leaves the ring dark")
    ring_since = len(LOG)
    await bench.say("word")
    await bench.agent.logged(r"closed \(no response to the voice request\)", since)
    await bench.connect()
    await asyncio.sleep(wake.QUIET)
    check(bench.assist.request is None, "the word starts nothing, also after the connection was closed and replaced")
    await untouched(bench, run, since, ring_since)
    await nothing_left(bench)

    say("-- the word again after an abort, the client answers nothing any more")
    direct, link = bench.port, Link(bench.port)
    await bench.assist.client.disconnect()
    async with link as bench.port:
        await bench.connect()
        begin = len(LOG)
        await bench.command("paused")
        await bench.assist.received(FRAMES)
        run = await bench.runs()
        link.answers.clear()
        await bench.agent.command("stop")
        await asyncio.wait_for(bench.assist.ended.wait(), 5)
        await asyncio.sleep(0.1)
        check(await settled(bench, begin) != "lit", "the abort leaves the ring dark")
        frames, since = len(bench.assist.frames), len(LOG)
        bench.assist.started.clear()
        quiet = lambda: not bench.assist.started.is_set() and len(bench.assist.frames) == frames
        await chain.until_open(bench.agent)
        for _ in range(AGAIN):
            await asyncio.sleep(wake.WARM)
            _, _, seconds = await bench.say("word")
            await asyncio.sleep(seconds + 1)
            check(" draining," in await bench.agent.command("status"), "the aborted run is still open")
        check(quiet(), f"the word starts nothing, {AGAIN} times")
        await untouched(bench, run, since, since)
        bench.assist.event("VOICE_ASSISTANT_RUN_END")
        link.answers.set()
        await bench.agent.idle()
        await asyncio.sleep(wake.QUIET)
        check(quiet(), "and nothing once it has ended")
        await untouched(bench, run, since, since)
        await nothing_left(bench)
        await bench.assist.client.disconnect()
    bench.port = direct
    await bench.connect()


async def untouched(bench, run, since, ring_since):
    check(await bench.runs() == run, "no other run started")
    check(not any(text in line for line in LOG[since:] for text in ("wake: heard", "input: started", "ready to speak")), "nothing is captured")
    check(bench.ring.state(LOG, ring_since) == "dark", "the ring stays dark and is not lit even for a moment")


async def boundaries(bench, chip, only):
    wanted = lambda part: not only or part in only
    bench.panel = True
    bench.ring = ring_release.Ring(chip)
    await bench.agent.logged(VERIFIED, 0)
    if wanted("accepted"):
        for name in ("joined", "paused"):
            for delay in DELAYS:
                await accepted(bench, name, delay)
    if wanted("cancelled"):
        for i, cause in enumerate(CAUSES):
            for moment in MOMENTS if chip == CHIPS[0] else MOMENTS[i % 3 :][:1]:
                await cancelled(bench, cause, moment)
    if wanted("dark"):
        for cause in RING:
            await dark(bench, cause)
    if wanted("late"):
        await too_late(bench)
    if wanted("again"):
        await again(bench)
    say(f"== {chip}: the detector missed {bench.missed} words")


async def on_the_clock_of_the_host(bench, repeat):
    await measure(bench, repeat)
    for moment in MOMENTS:
        await cancelled(bench, "stall", moment)


async def with_agent(binary, port, key, key_file, source, options, numbers, samples, run):
    LOG.clear()
    agent = Agent([binary], port, key_file, source, *options)
    try:
        await agent.wait_for("commands on stdin")
        bench = Bench(agent, port, key, numbers, chain.Microphones(), samples, ROUNDING[source])
        await bench.connect()
        await run(bench)
        await bench.assist.client.disconnect()
    finally:
        agent.stop()
    check(key not in "".join(LOG) and voice.SECRET not in "".join(LOG), "neither the key nor event texts are in the agent log")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("model", type=pathlib.Path)
    parser.add_argument("--port", type=int, default=16057)
    parser.add_argument("--recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--flite-voice", default="slt")
    parser.add_argument("--repeat", type=int, default=2, help="measured runs per case, 0 for none")
    parser.add_argument("--chip", choices=CHIPS, action="append")
    parser.add_argument("--only", choices=("accepted", "cancelled", "dark", "late", "again"), action="append")
    args = parser.parse_args()
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = pathlib.Path(tempfile.mkdtemp(prefix="opendot-wake-latency-"))
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(str(directory), "api.key", api.MAC, key)
    try:
        if args.recordings:
            shutil.copytree(args.recordings, directory, dirs_exist_ok=True)
        else:
            wake.speech.render(directory, args.flite_voice)
        paths, numbers, samples = record(directory)
        options = [*paths, "--wake-word", str(args.model)]
        start = functools.partial(with_agent, args.binary, args.port, key, key_file)
        if args.repeat:
            await start("simulated-ul9", options, numbers, samples, lambda bench: on_the_clock_of_the_host(bench, args.repeat))
        for chip in args.chip or CHIPS:
            say(f"== boundaries, {chip}")
            with tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm") as history:
                panel = ["--peripherals", f"simulated-{chip}:20:set-is-muted", "--ring-history", history]
                await start("simulated-ul9:stepped", [*options, *panel], numbers, samples, lambda bench: boundaries(bench, chip, args.only))
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    chain.check_run.run(main)
