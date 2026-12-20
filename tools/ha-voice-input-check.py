import argparse
import asyncio
import base64
import importlib.util
import math
import operator
import os
import pathlib
import re
import shutil
import struct
import tempfile
import time
from importlib.metadata import version

spec = importlib.util.spec_from_file_location("ha_voice_check", pathlib.Path(__file__).with_name("ha-voice-check.py"))
voice = importlib.util.module_from_spec(spec)
spec.loader.exec_module(voice)
api = voice.api
check_run = voice.check_run
check = check_run.check
say = check_run.say

RATE = 96000
FACTOR = 6
TAPS = 241
READING_AGE_MS = 100
RATE_ERROR_PPM = 500
ASSUMED_LATENCY_MS = 250
HOLD = 24000
LONGEST_BLOCK = 1500
LONGEST_READ = voice.FRAME_SAMPLES * FACTOR
SEARCH = 12000
MASK = 2**32 - 1
OPEN = math.inf
LOG = api.AGENT_LOG


def sumprod(taps, samples):
    return math.fsum(map(operator.mul, taps, samples))


def milliseconds(frames):
    return frames * 1000 / RATE


def retained(assumed, reading_age_ms=READING_AGE_MS):
    switch = -(-assumed * RATE * (10**6 + RATE_ERROR_PPM) // 10**9)
    return -(-(reading_age_ms * RATE // 1000 + switch) // FACTOR) * FACTOR


def bessel(x):
    total = term = 1.0
    for k in range(1, 60):
        term *= x * x / 4 / (k * k)
        total += term
    return total


def low_pass():
    middle = (TAPS - 1) / 2
    cutoff = 8000 / RATE
    taps = []
    for i in range(TAPS):
        t = i - middle
        sinc = 2 * cutoff if t == 0 else math.sin(2 * math.pi * cutoff * t) / (math.pi * t)
        taps.append(sinc * bessel(7 * math.sqrt(1 - (t / middle) ** 2)) / bessel(7))
    total = math.fsum(taps)
    return [tap / total for tap in taps]


def noise(frame, channel):
    x = (frame * 0x9E3779B1 ^ (channel + 1) * 0x85EBCA6B) & MASK
    x = (x ^ x >> 15) * 0x2C1B3C6D & MASK
    x = (x ^ x >> 12) * 0x297A2D39 & MASK
    x ^= x >> 15
    return ((x >> 11) - 2**20) / 2**23


class Microphones:
    def __init__(self):
        self.taps = low_pass()
        self.presses = []
        self.speech = None

    def say(self, first, samples):
        self.speech = (first, samples)

    def spoken(self, frame):
        first, samples = self.speech
        index, part = divmod(frame - first, FACTOR)
        near, far = (samples[i] if 0 <= i < len(samples) else 0 for i in (index, index + 1))
        return (near * (FACTOR - part) + far * part) * (2**16 // FACTOR) / 2**31

    def captured(self, first, end, channel):
        offset = (0, 0, 0, 0.4, -0.75, -0.75)[channel]
        samples = [noise(frame, channel) + offset for frame in range(first, end)]
        if channel < 3:
            for pressed, released in self.presses:
                for frame in range(max(first, pressed), int(min(end, released))):
                    samples[frame - first] += 0.75
            if self.speech:
                for frame in range(max(first, self.speech[0]), end):
                    samples[frame - first] += self.spoken(frame)
        return samples

    def align(self, samples, first, channel=0):
        found = []
        captured = self.captured(first, first + SEARCH, channel)
        for start in range(SEARCH - TAPS - FACTOR * 20):
            for i in range(20):
                at = start + FACTOR * i
                if abs(sumprod(self.taps, captured[at : at + TAPS]) * 32768 - samples[i]) > 0.505:
                    break
            else:
                found.append(first + start)
        return found

    def locate(self, frames, started):
        samples = struct.unpack(f"<{sum(map(len, frames)) // 2}h", b"".join(frames))
        found = self.align(samples, started)
        check(len(found) == 1, f"the audio matches microphone 0 at exactly one frame after the start ({len(samples)} samples)")
        oldest = found[0]
        captured = self.captured(oldest, oldest + FACTOR * len(samples) + TAPS, 0)
        wrong = sum(
            abs(sumprod(self.taps, captured[FACTOR * i : FACTOR * i + TAPS]) * 32768 - sample) > 0.505
            for i, sample in enumerate(samples)
        )
        check(wrong == 0, "every sample is the filtered capture, without a gap or a repeat")
        return samples, [oldest + TAPS - 1 + FACTOR * i for i in range(len(samples))]


class Agent(voice.Agent):
    async def logged(self, pattern, since):
        async with asyncio.timeout(15):
            while True:
                for line in LOG[since:]:
                    if match := re.search(pattern, line):
                        return [int(group) if group.isdecimal() else group for group in match.groups()]
                await asyncio.sleep(0.005)


async def until_open(agent):
    async with asyncio.timeout(15):
        while True:
            states = [line for line in LOG if line.startswith("input: ") and re.search(r"input: (open|closed|rearming)", line)]
            if states and "open at" in states[-1]:
                return
            await asyncio.sleep(0.005)


async def subscribed(agent):
    async with asyncio.timeout(15):
        while ", client yes," not in await agent.command("status"):
            await asyncio.sleep(0.005)


async def begin(agent, assist, frames, received):
    await subscribed(agent)
    await until_open(agent)
    assist.reset()
    since = len(LOG)
    answer = await agent.command(f"start {frames}")
    check("starting" in answer or "requested" in answer or "streaming" in answer, "an explicit start is accepted")
    [started] = await agent.logged(r"input: started at frame (\d+)", since)
    await assist.received(received)
    return started


async def ended(agent, assist):
    await asyncio.wait_for(assist.ended.wait(), 10)
    await assist.client.device_info()
    count = len(assist.frames)
    sent = int((await agent.command("status")).rsplit(", ", 1)[1].split()[0])
    check(count == sent, f"the client holds every one of the {sent} frames the agent sent")
    await asyncio.sleep(0.3)
    await assist.client.device_info()
    check(len(assist.frames) == count, "no frame in the next 0.3 s")
    return count


async def whole_run(agent, assist, microphones, after, frames=12):
    started = await begin(agent, assist, frames, frames)
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [False] and len(assist.frames) == frames, f"the new run ends after its {frames} frames")
    samples, newest = microphones.locate(assist.frames, started)
    oldest = newest[0] - TAPS + 1
    check(oldest >= started >= after, f"the new run holds nothing captured before its start ({milliseconds(oldest - started):.1f} ms after it)")
    assist.finish()
    await agent.idle()
    return samples, started


async def reopened(agent, assist, since, not_before, count):
    [opened] = await agent.logged(r"input: open at frame (\d+)", since)
    check(opened - not_before >= HOLD, f"open again {milliseconds(opened - not_before):.0f} ms later, at least 250 ms")
    await asyncio.sleep(0.4)
    await assist.client.device_info()
    check(len(assist.frames) == count, "open again, but no audio without a new start")
    return opened


async def press(agent, assist, microphones, latency, frames, assumed=ASSUMED_LATENCY_MS):
    say(f"-- press, the switch reports after {latency} ms, the synthetic profile assumes {assumed} ms")
    started = await begin(agent, assist, 900, frames)
    before = len(assist.frames)
    since = len(LOG)
    await agent.command(f"press {latency}")
    pressed, reported, known = await agent.logged(r"pressed at frame (\d+), reported at frame (\d+), (\d+) frames", since)
    closed, reason, _ = await agent.logged(r"input: closed at frame (\d+), (\S+), (\d+)", since)
    count = await ended(agent, assist)
    microphones.presses.append((pressed, OPEN))
    check(before >= frames, f"{before} frames had reached the client before the press was issued, {known} were sent before it")
    check(reason == "muted" and assist.stops == [True], "the press closes the input and aborts the run")
    check(closed - reported < LONGEST_BLOCK, f"closed {milliseconds(closed - pressed):.1f} ms after the press, {milliseconds(closed - reported):.1f} ms after the report")
    samples, newest = microphones.locate(assist.frames, started)
    check(newest[0] - TAPS + 1 >= started, "nothing captured before the start")
    late = [frame for frame in newest if frame >= pressed]
    flight = count - known
    say(
        f"   {len(newest)} samples: {known * voice.FRAME_SAMPLES} sent before the press, {flight * voice.FRAME_SAMPLES} sent after it,"
        f" {len(late)} of them captured after it; the newest was captured {milliseconds(abs(pressed - newest[-1])):.1f} ms {'after' if late else 'before'} the press"
    )
    slack = latency * RATE // 1000 - retained(assumed)
    leaked = newest[-1] + 1 - pressed
    if latency <= assumed:
        check(not late, "no received sample holds anything captured after the press")
    elif slack < LONGEST_BLOCK + LONGEST_READ:
        check(leaked <= max(slack, 0), f"outside the bound: {len(late)} samples captured after the press, at most latency - retention")
    else:
        check(late, f"positive control: {len(late)} leaked samples are found")
        check(leaked <= slack, f"positive control: the leak of {milliseconds(leaked):.1f} ms stays below latency - retention ({milliseconds(slack):.1f} ms)")
        if slack > 2 * (LONGEST_BLOCK + LONGEST_READ):
            check(max(samples) > 20000, "positive control: the pressed level is in the audio")
    check("refused" in await agent.command("start 5"), "start refused while muted")
    since = len(LOG)
    await agent.command("release")
    [released] = await agent.logged(r"released at frame (\d+)", since)
    microphones.presses[-1] = (pressed, released)
    assist.event("VOICE_ASSISTANT_RUN_END")
    opened = await reopened(agent, assist, since, released, count)
    await whole_run(agent, assist, microphones, opened)


async def doubt(agent, assist, microphones, command, reasons):
    say(f"-- {command}")
    started = await begin(agent, assist, 900, 10)
    since = len(LOG)
    await agent.command(command)
    closed, reason, _ = await agent.logged(r"input: closed at frame (\d+), (\S+), (\d+)", since)
    check(reason in reasons, f"closed: {reason}")
    refused = "refused" in await agent.command("start 5")
    count = await ended(agent, assist)
    check(refused and assist.stops == [True], "the run is aborted and a start is refused")
    if pulse := command.startswith("pulse"):
        [pressed] = await agent.logged(r"pressed at frame (\d+)", since)
        [released] = await agent.logged(r"released at frame (\d+)", since)
        microphones.presses.append((pressed, released))
    _, newest = microphones.locate(assist.frames, started)
    check(not pulse or newest[-1] < pressed, "nothing captured after the event was sent")
    assist.event("VOICE_ASSISTANT_RUN_END")
    opened = await reopened(agent, assist, since, closed, count)
    await whole_run(agent, assist, microphones, opened)


async def slow_client(agent, assist, microphones):
    say("-- a client that answers late")
    assist.delay = 0.6
    started = await begin(agent, assist, 20, 20)
    await asyncio.wait_for(assist.ended.wait(), 10)
    microphones.locate(assist.frames, started)
    assist.finish()
    await agent.idle()
    assist.delay = 2
    since = len(LOG)
    await begin(agent, assist, 20, 0)
    _, reason, dropped = await agent.logged(r"input: closed at frame (\d+), (\S+), (\d+)", since)
    check(reason == "overflow" and dropped > 0, "more than a second unread closes the input and drops the queue")
    await asyncio.sleep(2.2)
    await assist.client.device_info()
    check(not assist.frames, "the late answer gets no audio")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await agent.idle()
    assist.delay = 0


async def heard_enough(agent, assist, microphones):
    say("-- the client heard enough")
    await begin(agent, assist, 900, 10)
    since = len(LOG)
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    [rearming] = await agent.logged(r"input: rearming at frame (\d+)", since)
    count = len(assist.frames)
    opened = await reopened(agent, assist, since, rearming - LONGEST_BLOCK, count)
    check(not assist.stops, "the run is not aborted while the client answers")
    assist.finish()
    await agent.idle()
    await whole_run(agent, assist, microphones, opened)


async def blocked_client(agent, assist, microphones):
    say("-- a client that hangs")
    started = await begin(agent, assist, 900, 10)
    since, taken = len(LOG), len(assist.frames)
    time.sleep(3)
    [rearming] = await agent.logged(r"input: rearming at frame (\d+)", since)
    count = await ended(agent, assist)
    check(any("the client does not answer" in line for line in LOG[since:]), "the agent ends the run because the client does not answer")
    allowed = int((voice.PROBE_SECONDS + 0.5) / voice.FRAME_SECONDS)
    check(count - taken <= allowed, f"{count - taken} frames were on the way, at most {allowed}")
    microphones.locate(assist.frames, started)
    assist.event("VOICE_ASSISTANT_RUN_END")
    opened = await reopened(agent, assist, since, rearming - LONGEST_BLOCK, count)
    await whole_run(agent, assist, microphones, opened)


async def drift(agent, assist, microphones):
    say("-- the sample clock drifts")
    for ppm in (400, -400):
        await agent.command(f"drift {ppm}")
        await until_open(agent)
        started = await begin(agent, assist, 100, 100)
        await asyncio.wait_for(assist.ended.wait(), 10)
        check(assist.stops == [False], f"{ppm} ppm: a run of 3.2 s is whole")
        microphones.locate(assist.frames, started)
        assist.finish()
        await agent.idle()
        await press(agent, assist, microphones, ASSUMED_LATENCY_MS - 1, 12)
    for ppm in (1000, -1000):
        started = await begin(agent, assist, 900, 10)
        since = len(LOG)
        await agent.command(f"drift {ppm}")
        _, reason, _ = await agent.logged(r"input: closed at frame (\d+), (\S+), (\d+)", since)
        check(reason == "unsynced", f"{ppm} ppm closes the input: {reason}")
        count = await ended(agent, assist)
        microphones.locate(assist.frames, started)
        assist.event("VOICE_ASSISTANT_RUN_END")
        await asyncio.sleep(1.5)
        check(not any("input: open" in line for line in LOG[since:]), f"{ppm} ppm: the input stays closed for 1.5 s")
        check("refused" in await agent.command("start 5"), f"{ppm} ppm: a start is refused")
        since = len(LOG)
        await agent.command("drift 0")
        [opened] = await agent.logged(r"input: open at frame (\d+)", since)
        check(len(assist.frames) == count, "open again without drift, but no audio without a new start")
        await whole_run(agent, assist, microphones, opened)


async def disconnection(agent, assist, microphones, port, key, force, wait):
    say(f"-- the client {'drops the connection' if force else 'disconnects'}, the next one comes {wait} s later")
    assist.report_start = not wait
    if not assist.report_start:
        say("  accepting audio without reporting run-start or stt-start")
    await begin(agent, assist, 900, 10)
    since = len(LOG)
    await assist.client.disconnect(force=force)
    [rearming] = await agent.logged(r"input: rearming at frame (\d+)", since)
    check("refused" in await agent.command("start 5"), "start refused without a client")
    await asyncio.sleep(wait)
    assist = voice.Assist(await voice.connect(port, key))
    await assist.client.device_info()
    await voice.previous_pipeline(agent, assist, deliver_end=force)
    opened = await reopened(agent, assist, since, rearming - LONGEST_BLOCK, 0)
    check(assist.request is None and not assist.stops, "the new client is not asked to go on with the old run")
    await whole_run(agent, assist, microphones, opened)
    return assist


async def profile(agent, assumed, clock):
    name, shown, retention, offset, ppm, proof = await agent.logged(
        r"input: gate profile=(\w+) latency_ms=(\d+) retention_frames=(\d+) reference_offset=(\d+) max_rate_error_ppm=(\d+) proof=(\w+)", 0
    )
    [running] = await agent.logged(r"input: clock=(\w+)", 0)
    check(running == clock, f"the input runs on the {clock} clock")
    check((name, proof) == ("synthetic", "none"), f"the profile is {name}, proof {proof}")
    check((shown, retention, ppm) == (assumed, retained(assumed), RATE_ERROR_PPM), f"the retention of {retention} frames follows the {assumed} ms profile")
    check(offset * FACTOR == retention, f"the reference offset of {offset} samples follows the retention")


async def other_profile(binary, port, key, key_file, assumed):
    LOG.clear()
    microphones = Microphones()
    agent = Agent(binary, port, key_file, f"simulated-ul9:{assumed}:stepped")
    try:
        await agent.wait_for("commands on stdin")
        await profile(agent, assumed, "stepped")
        assist = voice.Assist(await voice.connect(port, key))
        await press(agent, assist, microphones, assumed, 12, assumed)
        await assist.client.disconnect()
    finally:
        agent.stop()


async def simulated_time(binary, port, key, key_file):
    voice.refused_start(binary, ["--voice", "simulated-ul9"], "without --encryption-key-file", "refused without encryption")

    agent = Agent(binary, port, key_file, "simulated-ul9:unverified:stepped")
    try:
        await agent.wait_for("commands on stdin")
        assist = voice.Assist(await voice.connect(port, key))
        await asyncio.sleep(1.5)
        check("mute state is unknown" in await agent.command("start 5"), "an unverified polarity refuses a start")
        check(not any("input: open" in line for line in LOG), "an unverified polarity never opens")
        await assist.client.disconnect()
    finally:
        agent.stop()

    LOG.clear()
    microphones = Microphones()
    agent = Agent(binary, port, key_file, "simulated-ul9:stepped")
    try:
        await agent.wait_for("commands on stdin")
        await profile(agent, ASSUMED_LATENCY_MS, "stepped")
        check("refused" in await agent.command("start 5"), "start refused before the first hold")
        check("refused" in await agent.command("mute off"), "the console cannot unmute")
        assist = voice.Assist(await voice.connect(port, key))
        [opened] = await agent.logged(r"input: open at frame (\d+)", 0)
        check(opened >= HOLD, "the first opening takes at least 250 ms")
        samples, started = await whole_run(agent, assist, microphones, opened, 30)
        for channel in range(1, 6):
            check(not microphones.align(samples, started, channel), f"the audio is not channel {channel}")
        for latency, frames in ((100, 30), (0, 11), (105, 17), (249, 12), (250, 20), (251, 12), (300, 12)):
            await press(agent, assist, microphones, latency, frames)
        for command, reasons in (
            ("pulse 30", ["muted", "changed"]),
            ("xrun", ["xrun"]),
            ("gap", ["unsynced"]),
            ("clock", ["unsynced"]),
            ("events", ["events-lost"]),
            ("unplug", ["query-failed:Uncategorized", "open-failed:NotFound"]),
        ):
            await doubt(agent, assist, microphones, command, reasons)
        await slow_client(agent, assist, microphones)
        await heard_enough(agent, assist, microphones)
        await blocked_client(agent, assist, microphones)
        for force, wait in ((True, 0), (False, 0), (True, 0.6), (False, 0.6)):
            assist = await disconnection(agent, assist, microphones, port, key, force, wait)
        await drift(agent, assist, microphones)
        for latency in (400, 600):
            await press(agent, assist, microphones, latency, 12)

        say("-- the console closes")
        since = len(LOG)
        await agent.command("status")
        blocks, shortest, longest, latest = await agent.logged(r"(\d+) blocks of (\d+) to (\d+) frames, at most (\d+) ms late", since)
        check(shortest < 10 and longest > 1000, f"{blocks} irregular blocks of {shortest} to {longest} frames, at most {latest} ms late")
        await begin(agent, assist, 900, 5)
        agent.close_console()
        await agent.wait_for("console closed")
        await asyncio.wait_for(assist.ended.wait(), 10)
        await assist.client.device_info()
        count, since = len(assist.frames), len(LOG)
        await asyncio.sleep(1)
        await assist.client.device_info()
        check(len(assist.frames) == count, "losing the console stops the audio")
        check(not any("input: open" in line for line in LOG[since:]), "and the input stays closed")
        await assist.client.disconnect()
    finally:
        agent.stop()
    check(key not in "".join(LOG), "the key is not in the agent log")
    await other_profile(binary, port, key, key_file, 110)
    await other_profile(binary, port, key, key_file, 333)


async def real_time(binary, port, key, key_file):
    LOG.clear()
    microphones = Microphones()
    agent = Agent(binary, port, key_file, "simulated-ul9")
    try:
        await agent.wait_for("commands on stdin")
        await profile(agent, ASSUMED_LATENCY_MS, "real")
        assist = voice.Assist(await voice.connect(port, key))
        [opened] = await agent.logged(r"input: open at frame (\d+)", 0)
        await whole_run(agent, assist, microphones, opened, 30)
        for latency in (ASSUMED_LATENCY_MS, 400):
            await press(agent, assist, microphones, latency, 12)
        await doubt(agent, assist, microphones, "stall", ["unsynced", "settling", "stale"])
        assist = await disconnection(agent, assist, microphones, port, key, True, 0)
        await assist.client.disconnect()
    finally:
        agent.stop()


PARTS = {"simulated-time": simulated_time, "real-time": real_time}


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16055)
    parser.add_argument("--runner")
    parser.add_argument("--part", choices=PARTS)
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = tempfile.mkdtemp(prefix="opendot-voice-input-")
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    try:
        for part in [args.part] if args.part else PARTS:
            say(f"== {part}")
            try:
                await PARTS[part](binary, args.port, key, key_file)
            except BaseException:
                late = [line.strip() for line in LOG if "the capture ran" in line]
                say(f"FAILED in {part}; the capture ran late {len(late)} times", *late[-5:], sep="\n  ")
                raise
            say(f"PASS {part}")
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    check_run.run(main)
