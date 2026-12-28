import argparse
import asyncio
import contextvars
import functools
import importlib.util
import pathlib
import statistics
import struct
import tempfile
import time
import traceback

import aiohttp
from homeassistant.components.http.config import DATA_STORE
from homeassistant.components.voice_support import DOMAIN, async_verifies_wake_word
from homeassistant.components.voice_support.client import AudioRun, VoiceSupportClient
from homeassistant.helpers import entity_registry

HERE = pathlib.Path(__file__)
spec = importlib.util.spec_from_file_location("ha_core_wake_audio_check", HERE.with_name("ha-core-wake-audio-check.py"))
scripted = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scripted)
core, wired, chain, wake = scripted.core, scripted.wired, scripted.chain, scripted.wake
check, say, until = core.check, core.say, core.until

PORT = 10900
CONTROL = pathlib.Path("/control")
READY = "Second opinion and placement ready"
HISTORY_MS = scripted.HISTORY_MS
LATE_SECONDS = 3
CLOSE_MS = 100
CUT_OFF_MS = (14_000, 16_000)
DARK_MS = 200
REFRESH_SECONDS = 330
ASKED = []
CURRENT = contextvars.ContextVar("opendot_run", default=None)
ON_SENT = []
FAILED = []
CASE = ["setup"]
SUBSCRIBED = []
KNOWN_LIMITS = (
    "d2 paused before the verdict: the command ends at most 3 s late",
    "d3 paused after the verdict: app paused after its verdict: the command ends at most 3 s late",
    "e3 killed after the verdict: app killed after its verdict: the whole end of the command reaches the STT",
)
KNOWN = []
NO_LONGER = []


def expect(condition, message):
    name = f"{CASE[0]}: {message}"
    if condition:
        check(True, message)
        if name in KNOWN_LIMITS:
            NO_LONGER.append(name)
    elif name in KNOWN_LIMITS:
        KNOWN.append(name)
        say(f"KNOWN LIMIT: {message}")
    else:
        FAILED.append(name)
        say(f"FAIL: {message}")


class Run:
    def __init__(self, request):
        self.start = {"wake_word_phrase": request.wake_word_phrase, "wake_word_audio_ms": request.wake_word_audio_ms or 0}
        self.audio = bytearray()
        self.boundary = self.verdict = self.first_sent = self.answered = None
        self.events = []
        self.opened = self.closed = False
        self.asked = time.monotonic()


def watch_client():
    start = VoiceSupportClient.async_start_run
    init, send, handle, close = AudioRun.__init__, AudioRun._async_send, AudioRun._async_handle, AudioRun.async_close

    async def started(client, request, audio):
        run = Run(request)
        ASKED.append(run)
        token = CURRENT.set(run)
        try:
            result = await start(client, request, audio)
        finally:
            CURRENT.reset(token)
            run.answered = time.monotonic()
        run.opened = result is not None
        return result

    def made(self, *arguments):
        self.opendot = CURRENT.get()
        init(self, *arguments)

    async def sent(self, method, message):
        run = self.opendot
        if isinstance(message, bytes) and self.listening and not self._websocket.closed:
            if run.first_sent is None:
                run.first_sent = time.monotonic()
                while ON_SENT:
                    try:
                        await ON_SENT.pop()()
                    except (SystemExit, Exception) as error:
                        FAILED.append(f"{CASE[0]}: the step before the first audio failed, {error!r}")
                        say(f"FAIL: the step before the first audio failed, {error!r}")
            run.audio += message
        await send(self, method, message)

    def handled(self, event):
        run = self.opendot
        run.events.append((time.monotonic(), event))
        if event["type"] == "wake-word-end":
            run.boundary = event["wake_word_output"]["wake_word_audio_ms"]
        if event["type"] in ("wake-word-end", "wake-word-rejected"):
            run.verdict = (event["type"], time.monotonic(), event["wake_word_output"].get("reason"))
        handle(self, event)

    async def closed(self):
        self.opendot.closed = True
        await close(self)

    VoiceSupportClient.async_start_run = started
    AudioRun.__init__, AudioRun._async_send, AudioRun._async_handle, AudioRun.async_close = made, sent, handled, closed


def watch_subscriptions():
    satellite = scripted.EsphomeAssistSatellite
    original = satellite._async_subscribe_voice_assistant

    def recorded(entity):
        original(entity)
        task = entity._pipeline_task
        SUBSCRIBED.append((entity._wake_word_audio_subscribed, task is not None and not task.done()))

    satellite._async_subscribe_voice_assistant = recorded


class Opened:
    @property
    def runs(self):
        return [run for run in ASKED if run.opened]


class App:
    def __init__(self):
        self.number = 0
        self.state = "running"

    async def tell(self, word):
        self.number += 1
        await asyncio.to_thread(self.ask, word)
        async with asyncio.timeout(30):
            while (answer := await asyncio.to_thread(self.answer)) is None:
                await asyncio.sleep(0.01)
        check(answer == "ok", f"the app is told to {word}")
        self.state = {"pause": "paused", "unpause": "running", "kill": "dead", "start": "running"}[word]

    def ask(self, word):
        waiting = CONTROL / "request.tmp"
        waiting.write_text(f"{self.number} {word}\n")
        waiting.replace(CONTROL / "request")

    def answer(self):
        path = CONTROL / "answer"
        fields = path.read_text().split() if path.exists() else []
        return fields[1] if fields[:1] == [str(self.number)] else None

    def log(self):
        return (CONTROL / "app.log").read_text(errors="replace")

    def readies(self):
        return self.log().count(READY)

    async def answers(self):
        async with aiohttp.ClientSession() as session, asyncio.timeout(60):
            while True:
                try:
                    async with session.get(f"http://127.0.0.1:{PORT}/info", timeout=aiohttp.ClientTimeout(total=1)) as response:
                        if response.status == 200:
                            return await response.json()
                except (aiohttp.ClientError, TimeoutError):
                    pass
                await asyncio.sleep(0.02)

    async def restart(self):
        known = self.readies()
        await self.tell("start")
        await self.answers()
        await until(lambda: self.readies() > known, "the app is ready again", 120)

    async def resume(self):
        await self.tell("unpause")


def size(values):
    return f"{statistics.median(values):.0f} ({min(values):.0f}-{max(values):.0f})"


def table(title, rows):
    say(f"== {title}, {len(rows)} runs, median (least-most) ms")
    for name in rows[0]:
        values = [row[name] for row in rows if row.get(name) is not None]
        if values:
            say(f"   {name}: {size(values)}")


def show(title, stats):
    say(f"== {title}: " + ", ".join(f"{name} {value:.0f}" for name, value in stats.items() if value is not None) + " ms")


class Bench(scripted.Bench):
    def __init__(self, hass, agent, satellite, recordings, app):
        super().__init__(hass, agent, satellite, recordings, Opened())
        self.app, self.support = app, None
        self.muted_since = None

    async def command(self, label, name, count, word_end, started, mark):
        try:
            await until(
                lambda: len(self.calls) == count + 1 and len(self.calls[-1].audio) >= wake.COMPARED,
                f"{label}: audio reaches the test STT",
            )
        except SystemExit:
            got = [len(call.audio) // core.FRAME_BYTES * core.FRAME_BYTES for call in self.calls[count:]]
            answered = [run.verdict and (run.verdict[0], run.verdict[2]) for run in self.verifier.runs[-1:]]
            say(f"  {label}: STT calls got {got} bytes, the app's last answer {answered}")
            raise
        call = self.calls[-1]
        heard = self.agent.at(mark, "wake: heard")
        await until(lambda: call.outcome != "listening", f"{label}: the STT stream ends", 45)
        audio = bytes(call.audio)
        samples = struct.unpack(f"<{wake.COMPARED // 2}h", audio[: wake.COMPARED])
        first = max(started - (HISTORY_MS + scripted.REACH_MS) * chain.RATE // 1000, 0)
        while first < started + chain.RATE:
            if found := await asyncio.to_thread(self.content.microphones.align, samples, first):
                break
            first += scripted.STRIDE
        else:
            raise SystemExit(f"FAIL: {label}: the STT audio matches no microphone frame")
        _, newest = await asyncio.to_thread(self.content.microphones.locate, [audio], found[0])
        oldest, end = found[0], newest[-1]
        command = word_end + wake.SILENCE[name] * chain.FACTOR
        spoken_end = command + int(wake.COMMAND * wake.RATE) * chain.FACTOR
        lost, _ = wake.command_offsets(word_end, wake.SILENCE[name], oldest)
        return {
            "decision to the first PCM at the STT": (call.arrivals[0][0] - heard) * 1000,
            "decision to the end of the STT stream": (call.arrivals[-1][0] - heard) * 1000,
            "STT audio begins after the true end of the word": chain.milliseconds(oldest - word_end),
            "command lost at its start": lost,
            "command missing at its end": chain.milliseconds(max(0, spoken_end - end)),
        }

    async def idle(self, label, mark):
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again", 45)

    def pipeline(self, runs, label):
        return [event for event in self.events(runs, label) if event not in core.OPTIONAL_STAGES]

    async def confirmed(self, label, name="joined"):
        known = len(self.verifier.runs)
        count, runs, mark, word_end, started = await self.spoken(name, label)
        await until(lambda: len(self.verifier.runs) == known + 1, f"{label}: Home Assistant opens one run with the app")
        run = self.verifier.runs[-1]
        stats = await self.command(label, name, count, word_end, started, mark)
        await self.idle(label, mark)
        await until(lambda: run.closed, f"{label}: the run with the app ends")
        length = self.before(run, label)
        verdict = run.verdict
        expect(bool(verdict) and verdict[0] == "wake-word-end", f"{label}: the app confirms the word ({verdict and verdict[0]})")
        names = self.pipeline(runs, label)
        expect(names == [core.STAGES[0], "wake_word-end", *core.STAGES[1:]], f"{label}: the pipeline confirms and ends ({names})")
        expect(len(self.calls) == count + 1 and self.calls[-1].outcome == "finished", f"{label}: the STT is called once")
        oldest, _ = await self.contiguous(run, started, label)
        heard = self.agent.at(mark, "wake: heard")
        if run.boundary is not None:
            spoken = bytes(self.calls[-1].audio)
            at = scripted.cut(run.boundary)
            expect(spoken == run.audio[at : at + len(spoken)], f"{label}: the STT gets the app's audio from its end of the word on")
            app_end = oldest + run.boundary * chain.RATE // 1000
            stats["app's end of the word minus the true end"] = chain.milliseconds(app_end - word_end)
            stats["decision to the verdict in Home Assistant"] = (verdict[1] - heard) * 1000
        stats["audio before the decision"] = length
        ends = [event["timestamp"] for _, event in run.events if event["type"] == "stt-vad-end"]
        if ends:
            spoken_end = word_end + wake.SILENCE[name] * chain.FACTOR + int(wake.COMMAND * wake.RATE) * chain.FACTOR
            stats["app's end of the command minus the end of the recording"] = chain.milliseconds(
                oldest + ends[-1] * chain.RATE // 1000 - spoken_end
            )
        show(label, stats)
        return stats

    async def ordinary(self, label, name="joined", events=True):
        known, starts = len(ASKED), len(scripted.STARTS)
        count, runs, mark, word_end, started = await self.spoken(name, label)
        stats = await self.command(label, name, count, word_end, started, mark)
        await self.idle(label, mark)
        found = self.pipeline(runs, label)
        if events:
            expect(found == core.STAGES, f"{label}: an ordinary pipeline ({found})")
        else:
            say(f"  {label}: pipeline {found}")
        expect(len(self.calls) == count + 1 and self.calls[-1].outcome == "finished", f"{label}: the STT is called once")
        show(label, stats)
        return stats, scripted.STARTS[starts:], ASKED[known:]

    async def unasked_run(self, label):
        stats, starts, asked = await self.ordinary(label)
        expect(starts == [None] and not asked, f"{label}: no wake word audio leaves the agent, the app gets no run")
        return stats

    async def rejected(self, label, name):
        known = len(self.verifier.runs)
        count, runs, mark, _, _ = await self.spoken(name, label)
        await until(lambda: len(self.verifier.runs) == known + 1, f"{label}: Home Assistant opens one run with the app")
        run = self.verifier.runs[-1]
        await until(lambda: run.verdict, f"{label}: the app answers")
        expect(run.verdict[0] == "wake-word-rejected", f"{label}: the app rejects it ({run.verdict[0]}, {run.verdict[2]})")
        await self.idle(label, mark)
        if run.verdict[0] != "wake-word-rejected":
            return None
        await until(lambda: run.closed, f"{label}: the run with the app ends")
        self.before(run, label)
        names = self.events(runs, label)
        expect(names == ["run-start", "wake_word-rejected", "run-end"], f"{label}: the pipeline ends at once ({names})")
        expect(bool(self.agent.since(mark, scripted.REFUSED)), f"{label}: the agent says so in its log")
        expect(len(self.calls) == count, f"{label}: the STT is not called")
        expect(not self.agent.since(mark, "answer"), f"{label}: nothing is played")
        arrived = self.agent.at(mark, "event wake-word-rejected")
        closed = (self.agent.at(mark, scripted.REFUSED) - arrived) * 1000
        expect(closed <= CLOSE_MS, f"{label}: the run's capture is closed {closed:.1f} ms after the event")
        lit = self.agent.since(mark, "panel: ring ")
        dark = None
        if self.agent.since(mark, "panel: ring released"):
            dark = (self.agent.at(mark, "panel: ring released") - arrived) * 1000
        say(f"  ring: {lit}")
        expect(dark is not None and dark <= DARK_MS, f"{label}: the ring is dark {dark if dark is None else round(dark, 1)} ms after the event")
        expect(" idle, " in await self.agent.command("status"), f"{label}: the agent has no run")
        await core.notice(self.hass, "none", label)
        await core.quiet(self.hass, self.agent, label)
        stats = {
            "decision to the verdict in Home Assistant": (run.verdict[1] - self.agent.at(mark, "wake: heard")) * 1000,
            "event at the agent to its capture closed": closed,
            "event at the agent to the ring dark": dark,
            "event at the agent to run-end at the agent": (self.agent.at(mark, "event run-end") - arrived) * 1000,
        }
        show(label, stats)
        return stats

    async def muted(self, label, later):
        known = len(self.verifier.runs)
        count, _, mark, _, started = await self.spoken("joined", label)
        if later:
            await until(
                lambda: len(self.verifier.runs) > known
                and len(self.verifier.runs[-1].audio) > (HISTORY_MS + 300) * scripted.BYTES_PER_MS,
                f"{label}: the app gets live audio",
            )
        await self.agent.command("press 0")
        pressed, _ = await wired.logged(self.agent, mark, r"pressed at frame (\d+), reported at frame (\d+)")
        self.content.microphones.presses.append((pressed, chain.OPEN))
        self.muted_since = pressed
        await self.idle(label, mark)
        await asyncio.sleep(1.5)
        await until(lambda: all(call.outcome != "listening" for call in self.calls), f"{label}: the STT call ends", 45)
        sent = []
        for run in self.verifier.runs[known:]:
            await until(lambda: run.closed, f"{label}: the run with the app ends")
            if run.audio:
                _, newest = await self.contiguous(run, started, label)
                sent.append(chain.milliseconds(newest[-1] - pressed))
                expect(newest[-1] < pressed, f"{label}: the app has nothing captured after the press ({sent[-1]:.0f} ms)")
        say(f"  {label}: {len(self.verifier.runs) - known} runs with the app, newest sample before the press: {sent} ms")
        say(f"  {label}: {len(self.calls) - count} STT calls with {[len(call.audio) for call in self.calls[count:]]} bytes")
        await self.released(pressed)
        self.muted_since = None

    async def unprepared(self, label, resubscribed=True):
        known, starts, subscribed = len(ASKED), len(scripted.STARTS), len(SUBSCRIBED)
        count, runs, mark, word_end, started = await self.spoken("joined", label)
        await self.idle(label, mark)
        await until(lambda: all(call.outcome != "listening" for call in self.calls), f"{label}: the STT call ends", 45)
        found = self.pipeline(runs, label)
        calls = self.calls[count:]
        lengths = [len(call.audio) // scripted.BYTES_PER_MS for call in calls]
        say(f"  {label}: pipeline {found}, STT calls {[call.outcome for call in calls]} with {lengths} ms of audio")
        asked = ASKED[known:]
        delays = [round((run.answered - run.asked) * 1000) for run in asked]
        asks = ["with audio" if audio else "without" for audio in scripted.STARTS[starts:]]
        say(f"  {label}: Home Assistant asked the satellite {asks}; {len(asked)} calls to the app, gave up after {delays} ms")
        again = ["with audio" if audio else "without" for audio, during in SUBSCRIBED[subscribed:] if during]
        kept = len(self.agent.since(mark, "goes on, the client subscribed again"))
        say(f"  {label}: during the run Home Assistant subscribed the satellite again {again}, the agent kept its run {kept} times")
        if resubscribed:
            expect("without" in again, f"{label}: Home Assistant subscribes the satellite again without the audio during the run")
            expect(kept >= 1, f"{label}: the agent keeps its run over that")
        else:
            expect(not again and not kept, f"{label}: no subscription comes back, so the agent keeps nothing")
        stats = {}
        if len(calls) == 1 and len(calls[0].audio) >= wake.COMPARED:
            stats = await self.command(label, "joined", count, word_end, started, mark)
            show(label, stats)
        expect(
            [event for event in found if event != "wake_word-end"] == core.STAGES and len(calls) == 1
            and calls[0].outcome == "finished",
            f"{label}: the command reaches the STT and the pipeline runs to its end",
        )
        expect(bool(stats), f"{label}: the command's audio can be compared with the recording")
        if stats:
            expect(stats["command missing at its end"] == 0, f"{label}: the whole end of the command reaches the STT")
            late = stats["decision to the first PCM at the STT"]
            expect(late <= LATE_SECONDS * 1000, f"{label}: the first audio reaches the STT within {LATE_SECONDS} s")

    def uncut(self, label, mark):
        cut = self.agent.since(mark, "aborting") + self.agent.since(mark, "cancelled")
        expect(not cut, f"{label}: the agent does not end the run itself ({cut})")

    def reachable(self):
        return async_verifies_wake_word(self.hass, scripted.WAKE_WORD)

    async def reload(self):
        mark = self.agent.mark()
        await self.hass.config_entries.async_reload(self.support.entry_id)
        await self.hass.async_block_till_done()
        await until(self.reachable, "after the reload Home Assistant can verify again")
        await self.agent.wait_for(mark, "voice: client subscribed")

    async def recover(self):
        ON_SENT.clear()
        if self.app.state == "paused":
            await self.app.tell("unpause")
        if self.app.state == "dead":
            await self.app.restart()
        if self.muted_since is not None:
            await self.released(self.muted_since)
            self.muted_since = None
        await self.agent.command("stop")
        await until(lambda: self.satellite.state == "idle", "recovery: the satellite is idle", 60)
        await until(lambda: all(call.outcome != "listening" for call in self.calls), "recovery: no STT call is open", 60)
        if self.support and not self.reachable():
            await self.reload()


async def case(bench, name, body):
    CASE[0] = name
    say(f"==== case {name}")
    try:
        await body()
    except (SystemExit, Exception) as error:
        FAILED.append(f"{name}: {error!r}")
        say(f"FAIL: case {name} stopped: {error!r}")
        traceback.print_exc()
        say("\n".join(bench.agent.lines[-40:]))
    CASE[0] = f"recovery after {name}"
    await bench.recover()


async def device(hass, port, key, wrong_key, agent):
    entry = await core.add_device(hass, port, key, wrong_key)
    registry = entity_registry.async_get(hass)

    def kinds():
        return {
            item.unique_id.removeprefix(core.MAC).strip("-/"): item.entity_id
            for item in entity_registry.async_entries_for_config_entry(registry, entry.entry_id)
        }

    await until(lambda: {"assist_satellite", core.NOTICE, "wake_word"} <= kinds().keys(), "the device has its entities")
    await hass.async_block_till_done()
    hass.data["opendot_test_notice"] = kinds()[core.NOTICE]
    await until(lambda: hass.states.is_state(kinds()["wake_word"], scripted.WAKE_WORD), "the wake word is chosen")
    await agent.wait_for(0, "voice: client subscribed")
    return core.Satellite(hass, kinds()["assist_satellite"])


async def added(bench):
    await scripted.support(bench.hass, bench.agent, True)
    mark = bench.agent.mark()
    flow = bench.hass.config_entries.flow
    result = await flow.async_init(DOMAIN, context={"source": "user"})
    check(result.get("step_id") == "manual", "the Voice support flow asks for an address")
    result = await flow.async_configure(result["flow_id"], {"host": "127.0.0.1", "port": PORT})
    check(result["type"] == "create_entry", "the real app is set up")
    bench.support = result["result"]
    await bench.agent.wait_for(mark, "voice: client subscribed")


async def cases(bench, arguments):
    hass, agent, app = bench.hass, bench.agent, bench.app
    baseline = {}

    def in_time(stats, label):
        if "ordinary" not in baseline:
            expect(False, f"{label}no ordinary run to compare the end of the command with, see case c1")
            return
        expect(
            stats["decision to the end of the STT stream"]
            <= baseline["ordinary"]["decision to the end of the STT stream"] + LATE_SECONDS * 1000,
            f"{label}the command ends at most {LATE_SECONDS} s late",
        )

    def in_time_or_cut_off(stats, label):
        in_time(stats, label)
        end = stats["decision to the end of the STT stream"]
        usual = baseline.get("ordinary", {}).get("decision to the end of the STT stream", 0) + LATE_SECONDS * 1000
        expect(
            end <= usual or CUT_OFF_MS[0] <= end <= CUT_OFF_MS[1],
            f"{label}a late end is the one of Home Assistant's 15 s limit ({end:.0f} ms)",
        )

    async def never_added():
        await scripted.support(hass, agent, True)
        baseline["ordinary"] = await bench.unasked_run("preview on, no app set up")

    async def confirmed():
        await added(bench)
        rows = [await bench.confirmed(f"confirmed joined {i + 1}") for i in range(arguments.repeat)]
        table("confirmed, joined", rows)
        rows = [await bench.confirmed(f"confirmed paused {i + 1}", "paused") for i in range(2)]
        table("confirmed, paused", rows)

    async def rejected():
        rows = [await bench.rejected(f"rejected {i + 1}", "similar") for i in range(3)]
        if rows := [row for row in rows if row]:
            table("rejected", rows)
        await bench.confirmed("the next word after a rejection")

    async def preview_off():
        await scripted.support(hass, agent, False)
        try:
            await bench.unasked_run("app set up, preview off")
        finally:
            await scripted.support(hass, agent, True)
        await bench.confirmed("preview on again")

    async def mute():
        await bench.muted("mute at once after the word", later=False)
        await bench.muted("mute during the command", later=True)
        await bench.confirmed("after the mute")

    async def paused_before():
        for i in range(3):
            await app.tell("pause")
            await bench.unprepared(f"app paused before the word {i + 1}")
            await app.tell("unpause")
            known = bench.reachable()
            _, starts, _ = await bench.ordinary(f"app back, next word {i + 1}")
            say(f"  Home Assistant can verify {known}, asked with audio {[audio is not None for audio in starts]}")
            await bench.reload()
            await bench.confirmed(f"after a reload {i + 1}")

    async def paused_before_verdict():
        ON_SENT.append(functools.partial(app.tell, "pause"))
        known, mark = len(bench.verifier.runs), agent.mark()
        stats, _, _ = await bench.ordinary("app paused before its verdict", events=False)
        bench.uncut("app paused before its verdict", mark)
        check(app.state == "paused" and len(bench.verifier.runs) == known + 1, "the app was paused inside the run")
        expect(
            stats["decision to the first PCM at the STT"] <= (LATE_SECONDS * 1000),
            f"the first audio reaches the STT within {LATE_SECONDS} s",
        )
        expect(stats["command missing at its end"] == 0, "the whole end of the command reaches the STT")
        in_time_or_cut_off(stats, "")
        await app.tell("unpause")
        await bench.confirmed("after the pause, without a reload")

    async def interrupted(label, word, restore):
        known = len(bench.verifier.runs)
        count, runs, mark, word_end, started = await bench.spoken("joined", label)
        await until(lambda: len(bench.verifier.runs) == known + 1, f"{label}: Home Assistant opens one run with the app")
        run = bench.verifier.runs[-1]
        await until(lambda: run.boundary is not None, f"{label}: the app confirms the word")
        told = time.monotonic()
        await app.tell(word)
        stats = await bench.command(label, "joined", count, word_end, started, mark)
        await bench.idle(label, mark)
        show(label, stats)
        say(f"  {label}: pipeline {bench.pipeline(runs, label)}, STT {bench.calls[-1].outcome}")
        expect(bench.calls[-1].outcome == "finished", f"{label}: the STT gets its stream to the end")
        expect(stats["command missing at its end"] == 0, f"{label}: the whole end of the command reaches the STT")
        expect(bench.calls[-1].arrivals[-1][0] > told, f"{label}: the STT gets audio until after that")
        bench.uncut(label, mark)
        in_time_or_cut_off(stats, f"{label}: ")
        await restore()

    async def paused_after_verdict():
        await interrupted("app paused after its verdict", "pause", app.resume)
        await bench.confirmed("after that pause, without a reload")

    async def killed_before():
        await app.tell("kill")
        await bench.unprepared("app killed before the word")
        await bench.ordinary("the word while the app is gone")
        await app.restart()
        ready = time.monotonic()
        known = bench.reachable()
        say(f"  app ready again, Home Assistant can verify at once: {known}")
        _, starts, asked = await bench.ordinary("first word after the app is back, no reload", events=known is False)
        say(f"  asked with audio {[audio is not None for audio in starts]}, calls to the app {len(asked)}")
        if not known and arguments.refresh:
            mark = agent.mark()
            while not bench.reachable() and time.monotonic() - ready < REFRESH_SECONDS:
                await asyncio.sleep(0.2)
            waited = time.monotonic() - ready
            expect(bench.reachable(), f"Home Assistant notices the app by itself ({waited:.0f} s after it was ready)")
            await agent.wait_for(mark, "voice: client subscribed")
            await bench.confirmed("after Home Assistant noticed by itself")
        else:
            say("  the 5 minute refresh is not waited for in this run; reloading")
            await bench.reload()
            await bench.confirmed("after a reload")

    async def killed_before_verdict():
        ON_SENT.append(functools.partial(app.tell, "kill"))
        known = len(bench.verifier.runs)
        stats, _, _ = await bench.ordinary("app killed before its verdict", events=False)
        check(app.state == "dead" and len(bench.verifier.runs) == known + 1, "the app was killed inside the run")
        expect(stats["decision to the first PCM at the STT"] <= LATE_SECONDS * 1000, "the command is not late")
        expect(stats["command missing at its end"] == 0, "the whole end of the command reaches the STT")
        await app.restart()
        await bench.confirmed("after that kill and a restart, without a reload")

    async def control():
        satellite = scripted.EsphomeAssistSatellite
        original = satellite._wake_word_audio_wanted

        def held(entity):
            task = entity._pipeline_task
            if task is not None and not task.done():
                return entity._wake_word_audio_subscribed
            return original.fget(entity)

        satellite._wake_word_audio_wanted = property(held)
        try:
            await app.tell("kill")
            label = "control, resubscription held back by the check, app killed before the word"
            await bench.unprepared(label, resubscribed=False)
        finally:
            satellite._wake_word_audio_wanted = original
        await app.restart()
        await bench.reload()
        await bench.confirmed("after the control")

    async def killed_after_verdict():
        await interrupted("app killed after its verdict", "kill", app.restart)
        await bench.confirmed("after that kill and a restart, without a reload")

    async def watched(seen, known):
        await app.answers()
        seen["listening"] = time.monotonic()
        while app.readies() <= known:
            await asyncio.sleep(0.01)
        seen["ready"] = time.monotonic()

    async def booting(delay):
        known = app.readies()
        await asyncio.sleep(delay)
        await app.tell("start")
        began, seen = time.monotonic(), {}
        return began, seen, asyncio.create_task(watched(seen, known))

    async def slow_first_word():
        await app.tell("kill")
        began, seen, watcher = await booting(0)
        await asyncio.wait_for(watcher, 120)
        starting, loading = seen["listening"] - began, seen["ready"] - seen["listening"]
        say(f"  the app listens {starting:.2f} s after its start and is ready {loading:.2f} s later")
        lead, hit = 1.2, False
        warm, wake.WARM = wake.WARM, 0
        try:
            for attempt in range(1, 6):
                label = f"slow first word, try {attempt}"
                await until(lambda: bench.satellite.state == "idle", f"{label}: the satellite is idle")
                if not bench.reachable():
                    await bench.reload()
                await asyncio.sleep(warm)
                await app.tell("kill")
                offset = starting + loading / 2 - lead
                boot = asyncio.create_task(booting(max(0, -offset)))
                await asyncio.sleep(max(0, offset))
                spoke, known = time.monotonic(), len(bench.verifier.runs)
                count, runs, mark, word_end, started = await bench.spoken("joined", label)
                began, seen, watcher = await boot
                await asyncio.wait_for(watcher, 120)
                starting, loading = seen["listening"] - began, seen["ready"] - seen["listening"]
                heard = agent.at(mark, "wake: heard")
                lead = heard - spoke
                if heard < seen["listening"]:
                    say(f"  {label}: missed, Home Assistant asked before the app listened")
                    await bench.idle(label, mark)
                    await until(lambda: all(call.outcome != "listening" for call in bench.calls), f"{label}: the STT call ends", 45)
                    continue
                stats = await bench.command(label, "joined", count, word_end, started, mark)
                await bench.idle(label, mark)
                asked = bench.verifier.runs[known:]
                verdict = asked[-1].verdict if asked else None
                hit = seen["listening"] <= heard < seen["ready"]
                stats["the app listens to the decision"] = (heard - seen["listening"]) * 1000
                stats["the decision to the app ready"] = (seen["ready"] - heard) * 1000
                if verdict:
                    stats["decision to the verdict in Home Assistant"] = (verdict[1] - heard) * 1000
                show(label, stats)
                say(f"  {label}: verdict {verdict[0] if verdict else None}, pipeline {bench.pipeline(runs, label)}")
                if hit:
                    break
        finally:
            wake.WARM = warm
        expect(hit, "one decision comes while the app listens and is not ready yet")
        if hit:
            expect(
                stats["decision to the first PCM at the STT"] <= LATE_SECONDS * 1000,
                f"the first audio reaches the STT within {LATE_SECONDS} s",
            )
            expect(stats["command missing at its end"] == 0, "the whole end of the command reaches the STT")
        if not bench.reachable():
            await bench.reload()
        await bench.confirmed("the next word after the start")

    for name, body in (
        ("c1 app never set up", never_added),
        ("a confirmed", confirmed),
        ("b rejected", rejected),
        ("c2 preview off", preview_off),
        ("g mute", mute),
        ("d1 paused before the word", paused_before),
        ("d2 paused before the verdict", paused_before_verdict),
        ("d3 paused after the verdict", paused_after_verdict),
        ("e1 killed before the word", killed_before),
        ("e2 killed before the verdict", killed_before_verdict),
        ("e3 killed after the verdict", killed_after_verdict),
        ("f slow at the first word", slow_first_word),
        ("x control of e1", control),
    ):
        if not arguments.case or name.split()[0] in ["c1", *arguments.case.split(",")]:
            await case(bench, name, body)
        elif name == "a confirmed":
            await added(bench)


async def scenario(arguments, spoken, hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    agent = None
    app = App()
    try:
        scripted.watch_starts()
        watch_client()
        watch_subscriptions()
        await core.add_speech(hass)
        hass.data[DATA_STORE].async_cancel_revert()
        capture = scripted.announcer.audio.Capture(directory / "capture")
        paths = []
        for name, data in spoken.items():
            path = directory / f"{name}.pcm"
            await asyncio.to_thread(path.write_bytes, data)
            paths += ["--simulated-speech", str(path)]
        core.Agent.source = arguments.source
        core.Agent.options = [
            "--wake-word", arguments.model, "--wake-audio", str(HISTORY_MS), *paths,
            "--output", "simulated-dl2", "--announce-capture", str(capture.path),
            "--announce-source", scripted.announcer.PROXY,
            "--peripherals", "simulated-lp5036:128:set-is-muted", "--ring-history", history.name,
        ]
        agent = wake.Agent(binary, port, str(key_file))
        await agent.wait_for(0, "serving")
        await agent.wait_for(0, f"wake audio: up to {HISTORY_MS} ms before the decision on request")
        satellite = await device(hass, port, key, wrong_key, agent)
        await wired.until_open(agent)
        await core.quiet_start(hass, agent)
        bench = Bench(hass, agent, satellite, spoken, app)
        await cases(bench, arguments)
        say(f"== the detector missed {bench.missed} of {sum(bench.attempts.values())} words")
    finally:
        if agent:
            await agent.kill()
        history.cleanup()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(core.TRANSCRIPT not in log and "http://" not in log, "no transcript or URL in the agent's log")
    say(f"== {len(KNOWN)} known limits of Home Assistant 2026.12.2 seen")
    for limit in KNOWN:
        say(f"   KNOWN LIMIT {limit}")
    for limit in NO_LONGER:
        say(f"== no longer fails, remove it from the known limits: {limit}")
    say(f"== {len(FAILED)} failed expectations")
    for failure in FAILED:
        say(f"   {failure}")
    if FAILED:
        raise SystemExit("FAIL: see the failed expectations above")


def read(path):
    return path.read_text().strip() if path.exists() else ""


def record(directory):
    spoken = scripted.record(directory)
    similar = (directory / "similar.pcm").read_bytes()
    command = spoken["joined"][len(spoken["word"]) :]
    wake.SILENCE["similar"] = wake.SILENCE["joined"]
    return spoken | {"similar": similar + command}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--source", choices=wired.CLOCKS, default="simulated-ul9")
    parser.add_argument("--repeat", type=int, default=5)
    parser.add_argument("--case", default=read(CONTROL / "cases"), help="case numbers, comma separated, default all")
    parser.add_argument("--refresh", action="store_true", default=(CONTROL / "refresh").exists())
    arguments = parser.parse_args()
    core.run(arguments.agent, functools.partial(scenario, arguments, record(arguments.recordings)))
