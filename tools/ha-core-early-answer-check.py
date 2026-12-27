import argparse
import array
import asyncio
import bisect
import importlib.util
import math
import pathlib
import random
import re
import statistics
import struct
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, replace

from homeassistant.components import assist_pipeline, conversation, tts
from homeassistant.components.assist_pipeline.pipeline import async_update_pipeline
from homeassistant.components.http import config as http_config
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry, llm
from homeassistant.helpers.aiohttp_client import async_get_clientsession


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


answers = load("ha-core-answer-check")
announcer, core, audio = answers.announcer, answers.core, answers.audio
say, until = core.say, core.until

HOME = "http://127.0.0.1:8123"
FADE = audio.RATE // 100
TOOL = "opendot_lamp"
TONES = (400, 600, 800, 1000, 1200, 1400, 1600, 1800)
BLOCK_S = 0.05
PHASE = math.pi / 882
TEXT = "The garden needs water in the morning and again in the evening today. "
MORE = "Water the garden slowly. "
LONG = (("say", 0.2, TEXT), *(("say", 0.5, MORE) for _ in range(10)))
MEDIUM = (("say", 0.2, TEXT), ("say", 1.0, MORE))
SHORT = (("say", 0.2, "The garden is fine."),)
TOOLED = (("say", 0.2, "I look at the garden lamp now."), ("tool", 3.0), ("say", 0.2, TEXT), ("say", 0.8, MORE))
FAILING = (("say", 0.2, TEXT), ("say", 1.0, MORE), ("fail", 2.0))
CRASHING = (*FAILING[:2], ("crash", 2.0))
TEXT_TIMEOUT_S = 30


@dataclass(frozen=True)
class Plan:
    script: tuple = LONG
    rate: int = audio.RATE
    first: float = 0.3
    seconds: float = 8.0
    pace: float = 1.0
    piece: float = 0.02
    pauses: tuple = ()
    fails_after: float | None = None
    streaming: bool = True


NEXT = Plan(script=SHORT, seconds=0.5)


class Turn:
    number = 0

    def __init__(self, plan):
        Turn.number += 1
        self.plan = plan
        self.script_chars = sum(len(step[2]) for step in plan.script if step[0] == "say")
        self.model_start = self.model_end = self.first_audio = None
        self.samples = array.array("h")
        self.yields = []
        rate, noise = plan.rate, random.Random(Turn.number)
        block = round(rate * BLOCK_S)
        self.all = array.array("h", (
            round(audio.AMPLITUDE * math.sin(2 * math.pi * TONES[index // block % len(TONES)] * index / rate + PHASE))
            + noise.randrange(-64, 64)
            for index in range(round(rate * plan.seconds))
        ))

    def deliver(self, start, end):
        data = self.all[start:end]
        now = time.monotonic()
        self.first_audio = self.first_audio or now
        self.samples.extend(data)
        self.yields.append((now, len(self.samples)))
        head = audio.wav_header(self.plan.rate, 1) if start == 0 else b""
        return head + data.tobytes()

    def delivered_at(self, sample):
        index = bisect.bisect_right([count for _, count in self.yields], sample)
        return self.yields[index][0] if index < len(self.yields) else math.inf

    async def write(self):
        self.model_start = time.monotonic()
        yield {"role": "assistant"}
        try:
            for index, (kind, wait, *text) in enumerate(self.plan.script):
                if kind == "say":
                    await asyncio.sleep(wait)
                    yield {"content": text[0]}
                elif kind == "tool":
                    call = llm.ToolInput(tool_name=TOOL, tool_args={}, external=True, id=f"call-{index}")
                    yield {"tool_calls": [call]}
                    await asyncio.sleep(wait)
                    yield {"role": "tool_result", "tool_call_id": call.id, "tool_name": TOOL,
                           "result": llm.ToolResult(data={})}
                    yield {"role": "assistant"}
                else:
                    await asyncio.sleep(wait)
                    raise (HomeAssistantError if kind == "fail" else RuntimeError)("the test model fails")
        finally:
            self.model_end = time.monotonic()

    async def speak(self, message):
        plan = self.plan
        chars, done, grown = 0, False, asyncio.Event()

        async def read():
            nonlocal chars, done
            async for part in message:
                chars += len(part)
                grown.set()
            done = True
            grown.set()

        reader = asyncio.create_task(read())
        try:
            total = len(self.all)
            while not chars and not done:
                await grown.wait()
                grown.clear()
            await asyncio.sleep(plan.first)
            due, position = time.monotonic(), 0
            pauses = [(round(at * plan.rate), seconds) for at, seconds in plan.pauses]
            fails = None if plan.fails_after is None else round(plan.fails_after * plan.rate)
            while position < total:
                if fails is not None and position >= fails:
                    raise HomeAssistantError("the test speech engine fails")
                if pauses and position >= pauses[0][0]:
                    due = max(due, time.monotonic()) + pauses.pop(0)[1]
                end = min(total, position + round(plan.piece * plan.rate))
                while not done and end > total * chars / self.script_chars:
                    async with asyncio.timeout(TEXT_TIMEOUT_S):
                        await grown.wait()
                    grown.clear()
                    due = max(due, time.monotonic())
                await asyncio.sleep(max(0, due - time.monotonic()))
                yield self.deliver(position, end)
                due += (end - position) / plan.rate / plan.pace
                position = end
        finally:
            reader.cancel()


class Model(conversation.ConversationEntity):
    _attr_name = "OpenDot streaming model"
    _attr_unique_id = "opendot_streaming_model"
    _attr_supports_streaming = True
    supported_languages = "*"
    turn = None

    async def _async_handle_message(self, user_input, chat_log):
        async for _ in chat_log.async_add_delta_content_stream(self.entity_id, self.turn.write()):
            pass
        return conversation.async_get_result_from_chat_log(user_input, chat_log)


class Speech(tts.TextToSpeechEntity):
    _attr_name = "OpenDot streaming speech"
    _attr_unique_id = "opendot_streaming_speech"
    _attr_supported_languages = ["en"]
    _attr_default_language = "en"
    turn = None

    async def async_stream_tts_audio(self, request):
        turn = self.turn
        return tts.TTSAudioResponse("wav", turn.speak(request.message_gen))


class Whole(tts.TextToSpeechEntity):
    _attr_name = "OpenDot whole speech"
    _attr_unique_id = "opendot_whole_speech"
    _attr_supported_languages = ["en"]
    _attr_default_language = "en"
    turn = None

    async def async_get_tts_audio(self, message, language, options):
        turn = self.turn
        await asyncio.sleep(turn.plan.first)
        return "wav", turn.deliver(0, len(turn.all))


async def add_engines(hass):
    store = hass.data[http_config.DATA_STORE]
    if store.pending is not None:
        await store.async_promote_pending()
    core.check(store.pending is None and store.revert_deadline is None, "Home Assistant will not restart itself")
    await core.add_speech(hass)
    model, speech, whole = Model(), Speech(), Whole()
    await hass.data[conversation.const.DATA_COMPONENT].async_add_entities([model])
    await hass.data[tts.DATA_COMPONENT].async_add_entities([speech, whole])
    await hass.async_block_till_done()
    return model, speech, whole


class Watch(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.path = self.pid = None
        self.marks, self.memory = [], []
        self.start()

    def follow(self, path, pid):
        self.marks, self.memory = [], []
        self.path, self.pid = path, pid

    def run(self):
        sampled = 0
        while True:
            time.sleep(0.001)
            if not self.path:
                continue
            marks, memory = self.marks, self.memory
            try:
                size = self.path.stat().st_size
                now = time.monotonic()
                if not marks or marks[-1][1] != size:
                    marks.append((now, size))
                if now - sampled >= 0.05:
                    sampled = now
                    status = pathlib.Path(f"/proc/{self.pid}/status").read_text()
                    memory.append((now, int(re.search(r"VmRSS:\s+(\d+)", status)[1])))
            except (OSError, TypeError):
                pass

    def written_at(self, offset):
        marks = self.marks[:]
        index = bisect.bisect_right([size for _, size in marks], offset)
        return marks[index][0] if index < len(marks) else math.inf

    def starved(self, begin, end, rate):
        dry, gaps, previous = None, [], begin
        for at, size in self.marks[:]:
            if size <= previous:
                continue
            if dry is not None and at - dry > 0.03:
                gaps.append(at - dry)
            dry = max(at, dry or at) + (min(size, end) - previous) / 2 / rate
            previous = size
            if size >= end:
                break
        return gaps


def common(a, i, b, j):
    limit, length, step = min(len(a) - i, len(b) - j), 0, 4096
    while step:
        while length + step <= limit and a[i + length : i + length + step] == b[j + length : j + length + step]:
            length += step
        step //= 4
    return length


def resync(heard, i, raw, j, rate):
    k, window, misses = i, 32, 0
    while k + window <= len(heard) and misses < 8 * FADE:
        piece = heard[k : k + window]
        if 0 in piece:
            k += window - piece[::-1].index(0)
            continue
        needle = piece.tobytes()
        low, high = max(0, j - rate) * 2, (j + 30 * rate) * 2
        at = raw.find(needle, low, high)
        while at >= 0 and at % 2:
            at = raw.find(needle, at + 1, high)
        if at >= 0:
            return k, at // 2
        k, misses = k + 1, misses + 1
    return None


@dataclass
class Heard:
    lost: float = 0
    tail: float = 0
    doubled: float = 0
    changed: int = 0
    wrong: int = 0
    gaps: tuple = ()


def compare_exact(heard, wanted, rate):
    raw, result, gaps = wanted.tobytes(), Heard(), []
    i = j = 0
    while True:
        length = common(heard, i, wanted, j)
        i, j = i + length, j + length
        if i >= len(heard):
            break
        found = resync(heard, i, raw, j, rate)
        if not found:
            rest = heard[i:]
            sound = len(rest) - rest.count(0)
            if sound > FADE:
                result.doubled += sound / rate
            else:
                result.changed = max(result.changed, sound)
                j = min(len(wanted), j + sound)
            break
        k, at = found
        zeros = heard[i:k].count(0)
        copied, original = k - i, at - j
        if original < 0:
            result.doubled += -original / rate
            original = 0
        result.lost += max(0, original - copied) / rate
        result.doubled += max(0, copied - original - zeros) / rate
        result.changed = max(result.changed, min(copied, original))
        if zeros >= rate // 1000:
            gaps.append((j, i, max(0, copied - original) / rate))
        i, j = k, at
    result.tail = (len(wanted) - j) / rate
    result.gaps = tuple(gaps)
    return result


def compare_tones(heard, out_rate, wanted, rate):
    sound, gaps, zeros = array.array("h"), [], 0
    for index, sample in enumerate(heard):
        if sample == 0:
            zeros += 1
            continue
        if zeros >= out_rate // 1000 and sound:
            gaps.append((round(len(sound) * rate / out_rate), index - zeros, zeros / out_rate))
        elif zeros == 1:
            sound.append(0)
        zeros = 0
        sound.append(sample)
    seconds, expected = len(sound) / out_rate, len(wanted) / rate
    block = round(out_rate * BLOCK_S)
    wrong = 0
    for number in range(min(len(sound), round(expected * out_rate)) // block):
        piece = sound[number * block : (number + 1) * block]
        crossings = sum((a < 0) != (b < 0) for a, b in zip(piece, piece[1:]))
        frequency = crossings / 2 / BLOCK_S
        wrong += min(TONES, key=lambda tone: abs(tone - frequency)) != TONES[number % len(TONES)]
    result = Heard(wrong=wrong, gaps=tuple(gaps))
    result.tail = max(0, expected - seconds - 0.02)
    result.doubled = max(0, seconds - expected - 0.02)
    return result


@dataclass
class Result:
    turn: Turn
    heard: Heard
    reports: list
    segments: int
    first_sound: float
    last_sound: float
    starved: list
    state: str


class Bench:
    def __init__(self, hass, binary, key_file, port, model, speech, whole):
        self.hass, self.binary, self.key_file, self.port = hass, binary, key_file, port
        self.model, self.speech, self.whole = model, speech, whole
        self.directory = pathlib.Path(tempfile.mkdtemp())
        self.agents, self.watch, self.failures = [], Watch(), []
        self.agent = self.satellite = self.player = self.problem = None

    def make_agent(self):
        capture = audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-capture", str(capture.path), "--announce-source", answers.SPEECH,
        )
        self.agent = core.Agent(self.binary, self.port, str(self.key_file))
        self.agents.append(self.agent)
        self.watch.follow(capture.path, self.agent.process.process.pid)
        if self.player:
            self.player.capture = capture
        return self.agent

    async def restart(self):
        await self.agent.kill()
        await until(lambda: self.satellite.state == "unavailable", "the satellite is unavailable")
        self.make_agent()
        await self.agent.wait_for(0, "voice: client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle after the restart")
        await self.agent.command("mute off")
        await self.player.level(100)

    def expect(self, condition, message):
        if condition:
            core.check(True, message)
        else:
            say(f"FAILED: {message}")
            self.failures.append(message)

    async def engine(self, streaming):
        wanted = (self.speech if streaming else self.whole).entity_id
        pipeline = assist_pipeline.async_get_pipeline(self.hass)
        if (pipeline.tts_engine, pipeline.conversation_engine) != (wanted, self.model.entity_id):
            await async_update_pipeline(
                self.hass, pipeline, conversation_engine=self.model.entity_id, conversation_language="en",
                tts_engine=wanted, tts_language="en", tts_voice=None, prefer_local_intents=False,
            )

    async def run(self, plan, during=None):
        await self.engine(plan.streaming)
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        turn = self.model.turn = self.speech.turn = self.whole.turn = Turn(plan)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle before the run", 5)
        mark, count, size = self.agent.mark(), len(answers.reports), self.player.capture.size
        core.check((await self.agent.command("start 20")).startswith("voice: mute off"), "a run starts")
        if during:
            await during(turn, size)
        longest = plan.seconds / min(1, plan.pace) + sum(seconds for _, seconds in plan.pauses) + plan.first
        try:
            await until(lambda: len(answers.reports) > count, "Home Assistant gets a finished message", longest + 20)
        except SystemExit as error:
            say(str(error))
        await until(lambda: self.satellite.state == "idle", "the satellite is idle after the run", 15)
        await asyncio.sleep(0.7)
        segments = audio.segments(self.agent.lines[mark:])
        heard, first, last, starved = Heard(tail=len(turn.samples) / plan.rate), None, None, []
        if segments:
            begin, rate, channels = segments[0]
            samples = await self.player.capture.aread(begin)
            if (rate, channels) == (plan.rate, 1):
                heard = compare_exact(samples, turn.samples, rate)
            else:
                heard = compare_tones(samples[::channels], rate, turn.samples, plan.rate)
            sounding = next((index for index, sample in enumerate(samples) if sample), None)
            if sounding is not None:
                ending = next(index for index in range(len(samples) - 1, -1, -1) if samples[index])
                first = self.watch.written_at(begin + 2 * sounding)
                last = self.watch.written_at(begin + 2 * ending)
                starved = self.watch.starved(begin, begin + 2 * ending, rate * channels)
                heard.gaps = tuple(
                    (position, self.watch.written_at(begin + 2 * index), seconds)
                    for position, index, seconds in heard.gaps
                )
        return Result(turn, heard, answers.reports[count:], len(segments), first, last, starved, self.satellite.state)

    def early(self, result, expected=True):
        turn = result.turn
        before = result.first_sound is not None and result.first_sound < turn.model_end
        if expected:
            self.expect(before, "sound starts while the model still writes")
        else:
            self.expect(not before, "no sound starts before the model has written everything")

    def common(self, result, success=True, whole=True):
        heard, turn = result.heard, result.turn
        rate = turn.plan.rate
        self.expect(result.segments == 1, f"one sound ({result.segments})")
        self.expect(heard.lost < 0.001 and not heard.wrong, f"all in order ({heard.lost * 1000:.0f} ms lost, {heard.wrong} wrong blocks)")
        self.expect(heard.doubled < 0.001, f"nothing doubled ({heard.doubled * 1000:.0f} ms)")
        if whole:
            self.expect(heard.tail < 0.001, f"complete to its end ({heard.tail:.3f} s missing)")
        self.expect(heard.changed <= 2 * FADE, f"only fades differ ({heard.changed} samples)")
        early = [
            seconds for position, written, seconds in heard.gaps
            if turn.delivered_at(min(position + FADE, len(turn.samples) - 1)) < written - 0.1
        ]
        silence = sum(seconds for _, _, seconds in heard.gaps)
        self.expect(not early, f"silence only where the engine had nothing ({silence:.2f} s, {len(early)} other gaps)")
        self.expect(not result.starved, f"the output never runs dry ({sum(result.starved):.2f} s dry at {rate} Hz)")
        self.done(result, success)

    def done(self, result, success):
        self.expect(
            len(result.reports) == 1 and (success is None or result.reports == [success]),
            f"exactly one finished message{'' if success is None else f', success {success}'.lower()} ({result.reports})",
        )
        self.expect(result.state == "idle", "the satellite ends idle")

    async def next_run(self):
        result = await self.run(NEXT)
        heard = result.heard
        self.expect(
            result.segments == 1 and result.reports == [True] and not heard.lost + heard.tail + heard.doubled,
            "the next run works",
        )

    def healthy(self):
        failed = any("output failed" in line for line in self.agent.lines)
        self.expect(not failed and self.hass.states.is_state(self.problem, "off"), "no output failure")

    async def sounding(self, size, seconds):
        await until(
            lambda: self.player.capture.size > size + round(2 * audio.RATE * seconds), f"{seconds} s are heard", 30
        )

    async def quiet_output(self, size, seconds=0.3):
        async with asyncio.timeout(30):
            while True:
                before = self.player.capture.size
                await asyncio.sleep(seconds)
                if not any(await self.player.capture.aread(before)):
                    return

    async def stopped(self, plan, pause):
        stopped = None

        async def during(turn, size):
            nonlocal stopped
            await self.sounding(size, 0.8)
            if pause:
                await self.quiet_output(size)
            stopped = time.monotonic()
            await self.agent.command("stop")

        result = await self.run(plan, during)
        return result, stopped


STOP_ANSWER = Plan()
STOP_PAUSE = Plan(pauses=((1.0, 8.0),))


async def long(bench):
    result = await bench.run(Plan())
    bench.early(result)
    bench.common(result)


async def short(bench):
    result = await bench.run(Plan(script=SHORT, seconds=2))
    bench.early(result, False)
    bench.common(result)


async def slow_first(bench):
    result = await bench.run(Plan(script=(("say", 0.2, TEXT),), first=12, seconds=3))
    bench.common(result)


def pausing(seconds):
    async def case(bench):
        result = await bench.run(Plan(pauses=((3.0, seconds),)))
        bench.early(result)
        bench.common(result)

    return case


async def tool(bench):
    result = await bench.run(Plan(script=TOOLED, seconds=6))
    bench.early(result)
    bench.common(result)


async def model_fails(bench):
    result = await bench.run(Plan(script=CRASHING))
    bench.early(result)
    if result.first_sound is None:
        return
    bench.common(result, success=None, whole=False)
    late = result.last_sound - result.turn.model_end
    bench.expect(late <= 0.1, f"silent within 100 ms of the failure ({late * 1000:.0f} ms)")


async def model_fails_handled(bench):
    result = await bench.run(Plan(script=FAILING))
    bench.early(result)
    bench.common(result)


async def engine_fails_before(bench):
    result = await bench.run(Plan(script=MEDIUM, fails_after=0))
    bench.expect(result.first_sound is None, "nothing is heard")
    bench.done(result, False)


async def engine_fails_after(bench):
    result = await bench.run(Plan(fails_after=2.0))
    bench.early(result)
    bench.common(result, success=None)


async def engine_slow(bench):
    result = await bench.run(Plan(seconds=6, pace=0.7))
    bench.early(result)
    bench.common(result)


def stopping(plan, pause):
    async def case(bench):
        result, stopped = await bench.stopped(plan, pause)
        bench.early(result)
        bench.common(result, success=False, whole=False)
        late = result.last_sound - stopped
        bench.expect(late <= 0.1, f"silent within 100 ms of the stop ({late * 1000:.0f} ms)")
        whole = plan.seconds + sum(seconds for _, seconds in plan.pauses)
        size = bench.player.capture.size
        await asyncio.sleep(max(0, whole - (time.monotonic() - result.turn.first_audio)) + 1)
        bench.expect(not any(await bench.player.capture.aread(size)), "the rest of the answer is not played")

    return case


async def non_streaming(bench):
    result = await bench.run(Plan(seconds=3, streaming=False))
    bench.early(result, False)
    bench.common(result)


async def twice(bench):
    for _ in range(2):
        result = await bench.run(Plan(seconds=3))
        bench.early(result)
        bench.common(result)


def at_rate(rate):
    async def case(bench):
        result = await bench.run(Plan(rate=rate, seconds=4))
        bench.early(result)
        bench.common(result)

    return case


CASES = {
    "long": long,
    "short": short,
    "slow-first": slow_first,
    "pause-50ms": pausing(0.05),
    "pause-300ms": pausing(0.3),
    "pause-1s": pausing(1),
    "pause-6s": pausing(6),
    "pause-10s": pausing(10),
    "tool": tool,
    "model-fails": model_fails,
    "model-fails-handled": model_fails_handled,
    "engine-fails-before": engine_fails_before,
    "engine-fails-after": engine_fails_after,
    "engine-slow": engine_slow,
    "stop-answer": stopping(STOP_ANSWER, False),
    "stop-pause": stopping(STOP_PAUSE, True),
    "non-streaming": non_streaming,
    "twice": twice,
    "rate-16000": at_rate(16000),
    "rate-22050": at_rate(22050),
    "rate-24000": at_rate(24000),
}


def row(name, values):
    if not values:
        return f"{name:<52} {0:>3} {'-':>9} {'-':>9} {'-':>9}"
    cells = (statistics.median(values), min(values), max(values))
    return f"{name:<52} {len(values):>3} " + " ".join(f"{value:>9.1f}" for value in cells)


async def first_sound(bench, repeat):
    engine, lead, start = [], [], []
    for _ in range(repeat):
        result = await bench.run(Plan(seconds=1))
        if result.first_sound is None:
            continue
        engine.append(1000 * (result.first_sound - result.turn.first_audio))
        lead.append(1000 * (result.turn.model_end - result.first_sound))
        start.append(1000 * (result.first_sound - result.turn.model_start))
    return [
        row("E1 engine's first audio to first sound, ms", engine),
        row("E3 first sound before the model's end, ms", lead),
        row("E3 model's start to first sound, ms", start),
    ]


async def stop_times(bench, repeat):
    rows = []
    for name, plan, pause in (("answer", STOP_ANSWER, False), ("pause", STOP_PAUSE, True)):
        times = []
        for _ in range(repeat):
            result, stopped = await bench.stopped(plan, pause)
            if result.last_sound is not None:
                times.append(1000 * (result.last_sound - stopped))
        rows.append(row(f"stop in the {name} to the last sound handed out, ms", times))
    return rows


async def memory(bench, repeat):
    before, during, after = [], [], []

    async def sample(turn, size):
        nonlocal started
        started = time.monotonic()

    for _ in range(repeat):
        await bench.restart()
        await bench.run(NEXT)
        await asyncio.sleep(1)
        before.append(bench.watch.memory[-1][1] / 1024)
        started = None
        result = await bench.run(Plan(seconds=60, pace=4), sample)
        ended = time.monotonic()
        during.append(max(kib for at, kib in bench.watch.memory if started <= at <= ended) / 1024)
        bench.common(result)
        await asyncio.sleep(3)
        after.append(bench.watch.memory[-1][1] / 1024)
    return [
        row("agent RSS before a 60 s answer, MiB", before),
        row("agent RSS peak during it, MiB", during),
        row("agent RSS after it, MiB", after),
    ]


MEASURES = {
    "first-sound": (first_sound, 20),
    "stop-time": (stop_times, 5),
    "memory": (memory, 1),
}


async def early_answers(hass, binary, key_file, key, wrong_key, only):
    model, speech, whole = await add_engines(hass)
    answers.watch_reports()
    bench = Bench(hass, binary, key_file, core.free_port(), model, speech, whole)
    table, results = [], {}
    try:
        await bench.make_agent().wait_for(0, "serving")
        entry = await core.add_device(hass, bench.port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        bench.satellite, _ = await core.check_entities(hass, entry)
        await bench.agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [player] = [item.entity_id for item in items if item.domain == "media_player"]
        [bench.problem] = [item.entity_id for item in items if item.unique_id.endswith("Output problem")]
        bench.player = announcer.Announcer(hass, player, audio.Capture(bench.directory / "capture-0"))
        await core.quiet_start(hass, bench.agent)
        await bench.agent.command("mute off")
        await bench.player.level(100)
        for name in only:
            say(f"== {name}")
            bench.failures, broken = [], True
            try:
                if name in CASES:
                    await CASES[name](bench)
                    await bench.next_run()
                else:
                    measure, repeat = MEASURES[name]
                    table += await measure(bench, repeat)
                bench.healthy()
                broken = False
            except SystemExit as error:
                bench.failures.append(str(error).removeprefix("FAIL: "))
            except Exception as error:
                bench.failures.append(f"{type(error).__name__}: {error}")
            results[name] = bench.failures
            if broken:
                await bench.restart()
    finally:
        for agent in bench.agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    core.check(key not in log and wrong_key not in log, "no key in the agent's log")
    words = (*answers.SECRETS, "garden", "Water", TOOL, "test model", "test speech")
    core.check(not any(text in log for text in words), "no address, path, answer or tool in the agent's log")
    core.check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")
    if table:
        say(f"{'simulated measurement':<52} {'n':>3} {'median':>9} {'min':>9} {'max':>9}", *table, sep="\n")
    say("case results, simulated:")
    for name, failures in results.items():
        say(f"  {'FAIL' if failures else 'pass'} {name}{': ' if failures else ''}{'; '.join(failures)}")
    failed = [name for name, failures in results.items() if failures]
    if failed:
        raise SystemExit(f"FAIL: {len(failed)} of {len(results)}: {', '.join(failed)}")


async def fetch(hass, speech, rate, requested, piece):
    turn = speech.turn = Turn(Plan(script=(("say", 0, "x"),), rate=rate, first=0.2, seconds=1, piece=piece))
    options = {"preferred_format": "wav", "preferred_sample_channels": 1, "preferred_sample_bytes": 2}
    if requested:
        options["preferred_sample_rate"] = requested
    stream = tts.async_create_stream(hass, speech.entity_id, "en", options)

    async def text():
        yield "x"

    stream.async_set_message_stream(text())
    data, sizes, start, first = bytearray(), [], None, None
    async with async_get_clientsession(hass).get(HOME + stream.url) as response:
        response.raise_for_status()
        async for chunk in response.content.iter_any():
            now = time.monotonic()
            before = len(data)
            data += chunk
            if start is None and (found := data.find(b"data")) >= 0 and len(data) >= found + 8:
                start = found + 8
            if start is not None and len(data) > start:
                first = first or now
                sizes.append(len(data) - max(before, start))
    out_rate = struct.unpack_from("<I", data, 24)[0]
    core_bytes = len(data) - start
    return 1000 * (first - turn.first_audio), sizes, out_rate, start, core_bytes / 2 / out_rate


async def conversion(hass, repeat):
    _, speech, _ = await add_engines(hass)
    lines = [
        f"{'engine Hz':>9} {'asked':>6} {'piece':>6} {'n':>3} {'median ms':>10} {'min ms':>8} {'max ms':>8}"
        f"  {'first pieces, bytes (median)':<30} {'out Hz':>6} {'header':>6} {'audio s':>8}"
    ]
    for rate in (16000, 22050, 24000, 48000):
        for requested in (audio.RATE, None):
            for piece in (0.02, 0.1):
                runs = [await fetch(hass, speech, rate, requested, piece) for _ in range(repeat)]
                delays = [run[0] for run in runs]
                pieces = [
                    round(statistics.median(run[1][index] for run in runs if len(run[1]) > index))
                    for index in range(3) if any(len(run[1]) > index for run in runs)
                ]
                seconds = [run[4] for run in runs]
                lines.append(
                    f"{rate:>9} {requested or 'none':>6} {round(piece * 1000):>4}ms {repeat:>3}"
                    f" {statistics.median(delays):>10.1f} {min(delays):>8.1f} {max(delays):>8.1f}"
                    f"  {', '.join(map(str, pieces)):<30} {runs[0][2]:>6} {runs[0][3]:>6}"
                    f" {min(seconds):>8.3f}"
                )
                say(lines[-1])
    say("E2, simulated: engine's first audio to the client's first audio byte", *lines, sep="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--only", help=f"comma separated: {', '.join((*CASES, *MEASURES))}")
    parser.add_argument("--conversion", action="store_true", help="measure what Home Assistant's conversion adds")
    parser.add_argument("--repeat", type=int, default=20)
    args = parser.parse_args()
    only = args.only.split(",") if args.only else [*CASES, *MEASURES]
    if unknown := [name for name in only if name not in CASES and name not in MEASURES]:
        parser.error(f"unknown: {', '.join(unknown)}; known: {', '.join((*CASES, *MEASURES))}")

    async def scenario(hass, binary, key_file, key, wrong_key):
        if args.conversion:
            await conversion(hass, args.repeat)
        else:
            await early_answers(hass, binary, key_file, key, wrong_key, only)

    core.run(args.agent, scenario)
