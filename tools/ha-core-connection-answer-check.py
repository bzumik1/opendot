import argparse
import array
import asyncio
import contextlib
import importlib.util
import pathlib
import re
import statistics
import sys
import time
from dataclasses import dataclass

from aioesphomeapi import APIClient
from homeassistant.components import assist_pipeline
from homeassistant.components.assist_pipeline.pipeline import async_update_pipeline
from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


early = load("ha-core-early-answer-check")
answers, core, audio, announcer, judge = early.answers, early.core, early.audio, early.announcer, early.judge
say, until = core.say, core.until

RATE = 16_000
TTS_END = 8
NO_HTTPS = "Not played: Home Assistant has no working HTTPS address"
NOT_WAV = "Not played: the announcement was not WAV audio, talk to the speaker once and try again"
ELSEWHERE = "http://192.0.2.1:8123"
SPOKEN = early.Plan(script=early.SHORT, seconds=1, rate=RATE, first=0)
NEXT = early.Plan(script=early.SHORT, seconds=0.5, rate=RATE)
MEDIUM = early.Plan(script=early.MEDIUM, seconds=5, rate=RATE)
LONG = early.Plan(seconds=8, rate=RATE)
sent, microphone = [], []


def watch_connection():
    send_audio = APIClient.send_voice_assistant_audio
    send_event = APIClient.send_voice_assistant_event
    subscribe = APIClient.subscribe_voice_assistant

    def audio_sent(self, data, *rest):
        sent.append((time.monotonic(), "audio", bytes(data)))
        return send_audio(self, data, *rest)

    def event_sent(self, event_type, data):
        sent.append((time.monotonic(), "event", int(event_type)))
        return send_event(self, event_type, data)

    def watched(self, **handlers):
        taken = handlers.get("handle_audio")
        if taken:

            async def count(*arguments):
                microphone.append(time.monotonic())
                await taken(*arguments)

            handlers["handle_audio"] = count
        return subscribe(self, **handlers)

    APIClient.send_voice_assistant_audio = audio_sent
    APIClient.send_voice_assistant_event = event_sent
    APIClient.subscribe_voice_assistant = watched


class Proxy(early.Proxy):
    connections = 0

    def forward(self, client):
        self.connections += 1
        super().forward(client)


@dataclass
class Answer:
    turn: object
    reports: list
    reported: float
    count: int
    size: int
    segments: int
    played: tuple
    heard: array.array
    wanted: array.array
    before_end: int
    tts_end: float
    first_audio: float
    first_sound: float
    last_sound: float
    listened: int
    fetched: int
    state: str
    pauses: list


class Bench(early.Bench):
    notice = None
    where = ""

    def make_agent(self):
        capture = audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-capture", str(capture.path), "--answer-way", "connection",
            "--announce-source", f"{self.proxy.url}/api/tts_proxy/",
            "--announce-source", f"{self.proxy.url}/api/esphome/ffmpeg_proxy/",
        )
        self.agent = core.Agent(self.binary, self.port, str(self.key_file))
        self.agents.append(self.agent)
        self.watch.follow(capture.path, self.agent.process.process.pid)
        if self.player:
            self.player.capture = capture
        return self.agent

    async def sounding(self, size, seconds):
        await until(lambda: self.player.capture.size > size + round(2 * RATE * seconds), f"{seconds} s are heard", 30)

    async def fresh(self, plan):
        await self.engine(plan.streaming)
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        turn = self.model.turn = self.speech.turn = self.whole.turn = await asyncio.to_thread(early.Turn, plan)
        return turn

    async def run(self, plan, during=None, reports=1):
        turn = await self.fresh(plan)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle before the run", 5)
        mark, count, size = self.agent.mark(), len(answers.reports), self.player.capture.size
        first, listened, connections = len(sent), len(microphone), self.proxy.connections
        core.check((await self.agent.command("start 20")).startswith("voice: mute off"), "a run starts")
        if during:
            await during(turn, size, mark)
        longest = plan.seconds / min(1, plan.pace) + sum(seconds for _, seconds in plan.pauses) + plan.first
        try:
            await until(lambda: len(answers.reports) >= count + reports, "Home Assistant gets a finished message", longest + 25)
        except SystemExit as error:
            say(str(error))
        try:
            await until(lambda: self.satellite.state == "idle", "the satellite is idle after the run", 15)
        except SystemExit as error:
            say(str(error))
        await asyncio.sleep(0.7)
        segments = audio.segments(self.agent.lines[mark:])
        records = sent[first:]
        ends = [at for at, kind, value in records if kind == "event" and value == TTS_END]
        pieces = [(at, value) for at, kind, value in records if kind == "audio"]
        tts_end = ends[0] if ends else None
        played, heard, first_sound, last_sound = None, array.array("h"), None, None
        if segments:
            begin, rate, channels = segments[0]
            played = (rate, channels)
            heard = await self.player.capture.aread(begin)
            sounding = next((index for index, sample in enumerate(heard) if sample), None)
            if sounding is not None:
                ending = next(index for index in range(len(heard) - 1, -1, -1) if heard[index])
                first_sound = self.watch.written_at(begin + 2 * sounding)
                last_sound = self.watch.written_at(begin + 2 * ending)
        closed_until = [at for at in microphone[listened:] if tts_end and tts_end < at <= (last_sound or tts_end)]
        return Answer(
            turn, answers.reports[count:], answers.reports.times[count] if len(answers.reports) > count else None,
            count, size, len(segments), played, heard, array.array("h", b"".join(value for _, value in pieces)),
            sum(1 for at, _ in pieces if tts_end and at < tts_end), tts_end, pieces[0][0] if pieces else None,
            first_sound, last_sound, len(closed_until), self.proxy.connections - connections, self.satellite.state,
            [line for line in self.agent.lines[mark:] if "the answer paused" in line],
        )

    def common(self, result, success=True, whole=True, since=None):
        compared = judge.compare(result.heard, result.wanted, RATE)
        self.expect(result.segments == 1, f"one sound ({result.segments})")
        self.expect(result.played == (RATE, 1), f"played at 16000 Hz mono ({result.played})")
        self.expect(compared.lost < 0.001, f"all in order ({compared.lost * 1000:.0f} ms lost)")
        self.expect(compared.doubled < 0.001, f"nothing Home Assistant did not send ({compared.doubled * 1000:.0f} ms)")
        self.expect(not compared.misshapen, f"samples outside the fades are exact ({compared.misshapen} wrong places)")
        if whole:
            self.expect(compared.tail < 0.001, f"complete to its end ({compared.tail:.3f} s missing)")
        self.expect(result.listened == 0, f"the microphone is closed until the last sample ({result.listened} pieces)")
        self.expect(result.fetched == 0, f"nothing is asked of Home Assistant's web server ({result.fetched})")
        self.done(result, success, since)

    async def next_run(self):
        result = await self.run(NEXT)
        compared = judge.compare(result.heard, result.wanted, RATE)
        works = (
            result.segments == 1 and result.played == (RATE, 1) and result.reports == [True]
            and len(result.heard) > RATE // 4
            and compared.lost + compared.tail < 0.001
            and not compared.doubled + compared.misshapen
        )
        self.expect(
            works,
            "the next run works" if works else (
                f"the next run works ({result.segments} sounds at {result.played}, reports {result.reports}, "
                f"{len(result.heard)} samples, {compared}, the agent about pauses: {result.pauses or 'nothing'})"
            ),
        )

    async def notice_is(self, expected):
        with contextlib.suppress(SystemExit):
            await until(lambda: self.hass.states.is_state(self.notice, expected), f"Announcement notice is {expected}", 5)
        state = self.hass.states.get(self.notice).state
        self.expect(state == expected, f"Announcement notice is {expected!r} ({state!r})")

    async def announce(self):
        pipeline = assist_pipeline.async_get_pipeline(self.hass)
        await async_update_pipeline(
            self.hass, pipeline, tts_engine="tts.opendot_test_tts", tts_language="en", tts_voice=None
        )
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle before the announcement", 5)
        mark, count, size = self.agent.mark(), len(answers.reports), self.player.capture.size
        action = asyncio.create_task(self.hass.services.async_call(
            "assist_satellite", "announce",
            {"entity_id": self.satellite.entity_id, "message": "tone 440 1", "preannounce": False}, blocking=True,
        ))
        await until(lambda: len(answers.reports) > count, "Home Assistant gets the finished message", 20)
        await asyncio.wait_for(action, 20)
        await asyncio.sleep(0.5)
        segments = audio.segments(self.agent.lines[mark:])
        samples = await self.player.capture.aread(size) if segments else array.array("h")
        return answers.reports[count:], segments, samples


async def first_announcement(bench):
    reports, segments, samples = await bench.announce()
    bench.expect(reports == [False] and not segments, f"the first one is not WAV: not played, without sound ({reports})")
    await bench.notice_is(NOT_WAV)
    await bench.next_run()
    reports, segments, samples = await bench.announce()
    bench.expect(reports == [True], f"after a run the announcement plays ({reports})")
    bench.expect(
        len(segments) == 1 and segments[0][1:] == (RATE, 1) and abs(len(samples) / RATE - 1) < 0.1 and max(samples) > 1000,
        f"1 s at 16000 Hz mono ({segments[0][1:] if segments else None}, {len(samples) / RATE:.3f} s)",
    )
    await bench.notice_is("none")


async def plain_announcement(bench):
    await bench.hass.config.async_update(internal_url=ELSEWHERE)
    try:
        connections = bench.proxy.connections
        reports, segments, _ = await bench.announce()
        bench.expect(reports == [False] and not segments, f"not played and reported so ({reports})")
        await bench.notice_is(NO_HTTPS)
        bench.expect(bench.proxy.connections == connections, "nothing is fetched")
        result = await bench.run(MEDIUM)
        bench.common(result)
        await bench.notice_is(NO_HTTPS)
    finally:
        await bench.hass.config.async_update(internal_url=bench.proxy.url)
    reports, segments, _ = await bench.announce()
    bench.expect(reports == [True] and len(segments) == 1, f"the next announcement plays ({reports})")
    await bench.notice_is("none")


async def plain_media(bench):
    await bench.next_run()
    mark, size = bench.agent.mark(), bench.player.capture.size
    await bench.hass.config.async_update(internal_url=ELSEWHERE)
    try:
        connections = bench.proxy.connections
        try:
            await bench.player.play(f"{ELSEWHERE}/sound.wav")
        except Exception as error:
            say(f"the action fails: {type(error).__name__}")
        await bench.notice_is(NO_HTTPS)
        bench.expect(bench.proxy.connections == connections, "nothing is fetched")
        bench.expect(bench.player.capture.size == size and not audio.segments(bench.agent.lines[mark:]), "nothing is played")
    finally:
        await bench.hass.config.async_update(internal_url=bench.proxy.url)
    reports, segments, _ = await bench.announce()
    bench.expect(reports == [True] and len(segments) == 1, f"the next announcement plays ({reports})")
    await bench.notice_is("none")


def answering(plan, exact=False):
    async def case(bench):
        result = await bench.run(plan)
        say(
            f"simulated: {result.before_end} pieces sent before TTS_END, "
            f"{len(result.wanted) / RATE:.3f} s sent, {len(result.heard) / RATE:.3f} s played"
        )
        bench.common(result)
        bench.expect(
            abs(len(result.wanted) / RATE - plan.seconds) < 0.05,
            f"Home Assistant sent the whole answer ({len(result.wanted) / RATE:.3f} s of {plan.seconds} s)",
        )
        if exact:
            bench.expect(result.wanted == result.turn.samples, "what it sent is what the engine made, sample for sample")

    return case


async def engine_fails(bench, after):
    script, seconds = (early.SHORT, 6) if after else (early.MEDIUM, 8)
    plan = early.Plan(script=script, seconds=seconds, fails_after=after, rate=RATE)
    result = await bench.run(plan)
    say(
        f"simulated: engine fails after {after} s: {len(result.wanted) / RATE:.3f} s sent, "
        f"{len(result.heard) / RATE:.3f} s played, reports {result.reports}, state {result.state}"
    )
    bench.expect(len(result.reports) == 1, f"exactly one finished message ({result.reports})")
    bench.expect(result.listened == 0, "the microphone is closed until the last sample")
    bench.expect(result.fetched == 0, "nothing is asked of Home Assistant's web server")
    if after:
        compared = judge.compare(result.heard, result.wanted, RATE)
        bench.expect(
            0.5 < len(result.wanted) / RATE < seconds - 1,
            f"the failure came in the middle of the sound ({len(result.wanted) / RATE:.3f} s of {seconds} s sent)",
        )
        bench.expect(
            compared.lost + compared.doubled + compared.tail < 0.001 and not compared.misshapen,
            "what arrived is played and no more",
        )
        bench.expect(result.reports == [True], f"what was heard is reported as played ({result.reports})")
    else:
        bench.expect(not any(result.heard) and result.reports == [False], "nothing is heard and it is reported so")


async def engine_fails_before(bench):
    await engine_fails(bench, 0)


async def engine_fails_after(bench):
    await engine_fails(bench, 2.0)


def stopping(act):
    async def case(bench):
        acted, pieces = None, 0

        async def during(turn, size, mark):
            nonlocal acted, pieces
            await bench.sounding(size, 0.8)
            acted, pieces = time.monotonic(), len(sent)
            await act(bench)

        result = await bench.run(LONG, during)
        later = sum(1 for _, kind, _ in sent[pieces:] if kind == "audio")
        say(f"simulated: {later} pieces still sent after the stop")
        bench.common(result, success=False, whole=False, since=acted)
        bench.expect(*judge.judge_stop("answer", acted, result.last_sound, result.reported))
        await bench.after(result, acted)

    return case


async def mute(bench):
    async def during(turn, size, mark):
        await bench.sounding(size, 0.8)
        await bench.agent.command("mute on")

    try:
        result = await bench.run(MEDIUM, during)
        bench.common(result)
    finally:
        await bench.agent.command("mute off")


async def new_run(bench):
    heard = []

    async def during(turn, size, mark):
        await bench.sounding(size, 0.8)
        await bench.fresh(NEXT)
        count, listened, again = len(answers.reports), len(microphone), bench.agent.mark()
        await bench.agent.command("start 20")
        await until(lambda: len(microphone) > listened, "the new run is heard", 10)
        lines = bench.agent.lines[again:]
        ended = next(index for index, line in enumerate(lines) if line.startswith("announce: ended (interrupted"))
        requested = next(index for index, line in enumerate(lines) if line.endswith(" requested"))
        bench.expect(ended < requested, "the output is silent before the microphone is requested")
        bench.expect(answers.reports[count:] == [False], f"the old answer is reported first ({answers.reports[count:]})")
        heard.append(again)

    result = await bench.run(LONG, during, reports=2)
    bench.expect(result.reports == [False, True], f"one finished message each ({result.reports})")
    segments = audio.segments(bench.agent.lines[heard[0]:])
    bench.expect(len(segments) == 1, f"the new answer is one sound ({len(segments)})")
    if segments:
        samples = await bench.player.capture.aread(segments[0][0])
        compared = judge.compare(samples, bench.model.turn.samples, RATE)
        bench.expect(
            compared.lost + compared.doubled + compared.tail < 0.001 and not compared.misshapen
            and len(samples) == len(bench.model.turn.samples),
            f"nothing of the old answer in the new one ({len(samples)} samples)",
        )


async def twice(bench):
    for _ in range(2):
        bench.common(await bench.run(MEDIUM))


async def killed(bench):
    await bench.fresh(LONG)
    count, size = len(answers.reports), bench.player.capture.size
    await bench.agent.command("start 20")
    await bench.sounding(size, 0.8)
    await bench.restart()
    await asyncio.sleep(2)
    bench.expect(not audio.segments(bench.agent.lines), "the old answer does not come back")
    bench.expect(len(answers.reports) == count, "no finished message for it")


async def disabled(bench):
    await bench.fresh(LONG)
    mark, count, size = bench.agent.mark(), len(answers.reports), bench.player.capture.size
    await bench.agent.command("start 20")
    await bench.sounding(size, 0.8)
    await bench.hass.config_entries.async_set_disabled_by(bench.entry.entry_id, ConfigEntryDisabler.USER)
    await bench.agent.wait_for(mark, "voice: client gone")
    await bench.agent.wait_for(mark, "announce: ended")
    quiet = bench.player.capture.size
    await asyncio.sleep(0.5)
    bench.expect(bench.player.capture.size == quiet, "no sample follows")
    again = bench.agent.mark()
    await bench.hass.config_entries.async_set_disabled_by(bench.entry.entry_id, None)
    await bench.agent.wait_for(again, "voice: client subscribed", 60)
    await until(lambda: bench.satellite.state == "idle", "the satellite is idle after enabling")
    await asyncio.sleep(1)
    bench.expect(bench.player.capture.size == quiet, "nothing comes back after enabling")
    bench.expect(len(answers.reports) == count, "no finished message for the old answer")


CASES = {
    "first-announcement": first_announcement,
    "plain-announcement": plain_announcement,
    "plain-media": plain_media,
    "short": answering(early.Plan(script=early.SHORT, seconds=2, rate=RATE), exact=True),
    "long": answering(early.Plan(seconds=20, rate=RATE), exact=True),
    "rate-16000": answering(early.Plan(seconds=4, rate=16_000), exact=True),
    "rate-22050": answering(early.Plan(seconds=4, rate=22_050)),
    "rate-24000": answering(early.Plan(seconds=4, rate=24_000)),
    "rate-48000": answering(early.Plan(seconds=4, rate=48_000)),
    "pause-300ms": answering(early.Plan(seconds=8, rate=RATE, pauses=((3.0, 0.3),)), exact=True),
    "pause-6s": answering(early.Plan(seconds=8, rate=RATE, pauses=((3.0, 6.0),)), exact=True),
    "engine-slow": answering(early.Plan(seconds=6, rate=RATE, pace=0.7), exact=True),
    "engine-fails-before": engine_fails_before,
    "engine-fails-after": engine_fails_after,
    "stop": stopping(early.stop),
    "media-stop": stopping(early.media_stop),
    "mute": mute,
    "new-run": new_run,
    "twice": twice,
    "killed": killed,
    "disabled": disabled,
}


async def first_sound(bench, repeat):
    after_end, after_audio = [], []
    for _ in range(repeat):
        result = await bench.run(SPOKEN)
        if result.first_sound is None or result.tts_end is None:
            continue
        after_end.append(1000 * (result.first_sound - result.tts_end))
        after_audio.append(1000 * (result.first_sound - result.first_audio))
    bench.expect(len(after_end) == repeat, f"sound in {len(after_end)} runs of {repeat}")
    return [
        early.row("TTS_END sent to the first sound, ms", after_end),
        early.row("first audio sent to the first sound, ms", after_audio),
    ]


async def memory(bench, repeat):
    rows = []
    for _ in range(repeat):
        await bench.restart()
        await bench.run(NEXT)
        await asyncio.sleep(1)
        before = bench.watch.memory[-1][1] / 1024
        started = time.monotonic()
        result = await bench.run(early.Plan(seconds=early.LONGEST_S, pace=4, rate=RATE))
        ended = time.monotonic()
        samples = [(at, kib / 1024) for at, kib in bench.watch.memory if started <= at <= ended]
        bench.common(result)
        await asyncio.sleep(3)
        peak = max(value for _, value in samples)
        sounding = [] if result.first_sound is None else [
            (at, value) for at, value in samples if result.first_sound <= at <= result.last_sound
        ]
        bench.expect(*judge.judge_growth(sounding, early.LONGEST_S))
        bench.expect(peak - before <= judge.MEMORY_MIB, f"at most {judge.MEMORY_MIB} MiB more ({peak - before:+.2f} MiB)")
        rows += early.memory_rows(early.LONGEST_S, [(before, peak, bench.watch.memory[-1][1] / 1024)])
    return rows


MEASURES = {"first-sound": (first_sound, 20)}
SEPARATE = {"memory": (memory, 1)}
KNOWN = (*CASES, *MEASURES, *SEPARATE)


async def connection_answers(hass, binary, key_file, key, wrong_key, only):
    model, speech, whole = await early.add_engines(hass)
    answers.reports = early.Stamped()
    answers.watch_reports()
    watch_connection()
    bench = Bench(hass, binary, key_file, core.free_port(), model, speech, whole)
    bench.proxy = Proxy()
    await hass.config.async_update(internal_url=bench.proxy.url)
    table, results = [], {}
    try:
        await bench.make_agent().wait_for(0, "serving")
        bench.entry = entry = await core.add_device(hass, bench.port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        bench.satellite, _ = await core.check_entities(hass, entry)
        await bench.agent.wait_for(0, "voice: client subscribed")
        core.check(
            bool(bench.agent.since(0, "voice: answers come over the encrypted connection")),
            "the agent says which way answers come",
        )
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [player] = [item.entity_id for item in items if item.domain == "media_player"]
        [bench.problem] = [item.entity_id for item in items if item.unique_id.endswith("Output problem")]
        [bench.notice] = [item.entity_id for item in items if item.unique_id.endswith("Announcement notice")]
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
                    measure, repeat = {**MEASURES, **SEPARATE}[name]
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
    words = (*answers.SECRETS, "garden", "Water", "test model", "test speech", "192.0.2.1")
    core.check(not any(text in log for text in words), "no address, path or answer in the agent's log")
    core.check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")
    if table:
        say(f"{'simulated measurement':<52} {'n':>3} {'median':>9} {'min':>9} {'max':>9}", *table, sep="\n")
    say("case results, simulated:")
    for name, failures in results.items():
        say(f"  {'FAIL' if failures else 'pass'} {name}{': ' if failures else ''}{'; '.join(failures)}")
    failed = [name for name, failures in results.items() if failures]
    if failed:
        raise SystemExit(f"FAIL: {len(failed)} of {len(results)}: {', '.join(failed)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--only", help=f"comma separated: {', '.join(KNOWN)}")
    args = parser.parse_args()
    only = args.only.split(",") if args.only else [*CASES, *MEASURES]
    if unknown := [name for name in only if name not in KNOWN]:
        parser.error(f"unknown: {', '.join(unknown)}; known: {', '.join(KNOWN)}")

    async def scenario(hass, binary, key_file, key, wrong_key):
        await connection_answers(hass, binary, key_file, key, wrong_key, only)

    core.run(args.agent, scenario)
