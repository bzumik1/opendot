import argparse
import asyncio
import functools
import importlib.util
import pathlib
import statistics
import struct
import sys
import tempfile

from aiohttp import WSMsgType, web
from homeassistant.components.esphome.assist_satellite import EsphomeAssistSatellite
from homeassistant.components.labs import async_update_preview_feature
from homeassistant.components.voice_support import DOMAIN, PREVIEW_FEATURE_NEXT_GENERATION_VOICE

HERE = pathlib.Path(__file__)
spec = importlib.util.spec_from_file_location("ha_core_wake_check", HERE.with_name("ha-core-wake-check.py"))
wake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wake)
sys.modules["ha_core_check"] = wake.core
spec = importlib.util.spec_from_file_location("ha_core_announce_check", HERE.with_name("ha-core-announce-check.py"))
announcer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(announcer)
core, wired, chain = wake.core, wake.wired, wake.chain
check, say, until = core.check, core.say, core.until

HISTORY_MS = 1500
BYTES_PER_MS = 32
WAKE_WORD = "Okay Nabu"
NO_WAKE_WORD = "no_wake_word"
EARLIER_MS = 250
LISTEN_MS = 1200
REACH_MS = 700
STRIDE = chain.SEARCH - chain.TAPS - chain.FACTOR * 20
LATE_MS = 400
BREATH_MS = 100
BLOCK_MS = 20
CUT_MS = 10
SETTLE = 0.4
REFUSED = "the client did not confirm the wake word"
SELECTS = ("wake_word", "wake_word_2")
STARTS = []
AT_START = []
TASKS = []


def record(directory):
    spoken = wake.record(directory)
    breath = bytes(BREATH_MS * BYTES_PER_MS)
    wake.SILENCE["joined"] = len(breath) // 2
    return spoken | {"joined": spoken["word"] + breath + spoken["joined"][len(spoken["word"]) :]}


def watch_starts():
    original = EsphomeAssistSatellite.handle_pipeline_start

    async def recorded(self, conversation_id, flags, audio_settings, phrase, audio=None):
        STARTS.append(audio)
        task = None
        try:
            while AT_START:
                await AT_START.pop()()
            port = await original(self, conversation_id, flags, audio_settings, phrase, audio)
            task = self._pipeline_task
            return port
        finally:
            TASKS.append(task)

    EsphomeAssistSatellite.handle_pipeline_start = recorded


def cut(ms):
    return ms // CUT_MS * CUT_MS * BYTES_PER_MS


class Run:
    def __init__(self, start):
        self.start = start
        self.audio = bytearray()
        self.boundary = None
        self.closed = False


class Verifier:
    def __init__(self):
        self.verdict = "accept"
        self.runs = []
        self.port = core.free_port()
        application = web.Application()
        application.router.add_get("/info", self.info)
        application.router.add_get("/run", self.run)
        self.runner = web.AppRunner(application)

    async def start(self):
        await self.runner.setup()
        await web.TCPSite(self.runner, "127.0.0.1", self.port).start()

    async def info(self, request):
        return web.json_response({
            "name": "OpenDot test verifier", "version": "1", "api_version": 1,
            "wake_words": [{"id": "okay_nabu", "phrase": WAKE_WORD}],
        })

    async def run(self, request):
        socket = web.WebSocketResponse()
        await socket.prepare(request)
        run = Run(await socket.receive_json())
        self.runs.append(run)
        before = run.start["wake_word_audio_ms"]
        judged = heard = False
        async for message in socket:
            if message.type != WSMsgType.BINARY:
                continue
            run.audio += message.data
            if not judged and len(run.audio) >= before * BYTES_PER_MS:
                judged = True
                if self.verdict == "accept":
                    run.boundary = before - EARLIER_MS
                    await socket.send_json({"type": "wake-word-end", "wake_word_output": {"wake_word_audio_ms": run.boundary}})
                elif self.verdict == "reject":
                    await socket.send_json({"type": "wake-word-rejected", "wake_word_output": {"reason": "last"}})
            end = before + LISTEN_MS
            if self.verdict == "accept" and not heard and len(run.audio) >= end * BYTES_PER_MS:
                heard = True
                await socket.send_json({"type": "stt-vad-start", "timestamp": run.boundary})
                await socket.send_json({"type": "stt-vad-end", "timestamp": end})
        run.closed = True
        return socket


class Bench(wake.Bench):
    def __init__(self, hass, agent, satellite, recordings, verifier):
        super().__init__(hass, agent, satellite, recordings)
        self.verifier = verifier

    async def checked(self, label, count):
        await until(lambda: len(self.verifier.runs) == count + 1, f"{label}: the verifier gets one run")
        run = self.verifier.runs[-1]
        await until(lambda: run.closed, f"{label}: the verifier's run ends")
        return run

    async def contiguous(self, run, started, label):
        audio = bytes(run.audio)
        samples = struct.unpack(f"<{len(audio) // 2}h", audio)
        microphones = self.content.microphones
        first = max(started - (HISTORY_MS + REACH_MS) * chain.RATE // 1000, 0)
        while first < started:
            if found := await asyncio.to_thread(microphones.align, samples, first):
                break
            first += STRIDE
        else:
            raise SystemExit(f"FAIL: {label}: the verifier's audio matches no microphone frame before the start")
        check(len(found) == 1, f"{label}: the verifier's audio matches microphone 0 at exactly one frame")
        [oldest] = found
        check(oldest >= self.content.not_before, f"{label}: it has nothing captured before the gate opened")
        _, newest = await asyncio.to_thread(microphones.locate, [audio], oldest)
        return oldest, newest

    def before(self, run, label, whole=True):
        length = run.start["wake_word_audio_ms"]
        check(run.start["wake_word_phrase"] == WAKE_WORD, f"{label}: the verifier is told the phrase")
        if whole:
            check(HISTORY_MS - BLOCK_MS < length <= HISTORY_MS, f"{label}: {length} ms precede the decision")
        else:
            check(0 < length <= HISTORY_MS - BLOCK_MS, f"{label}: only {length} ms precede the decision")
        return length

    def events(self, runs, label):
        found = core.new_runs(self.hass, runs)
        check(len(found) == 1, f"{label}: Home Assistant ran one pipeline")
        return core.event_names(found[0])

    async def accepted(self, name):
        label = f"the wake word is confirmed, {name}"
        self.verifier.verdict = "accept"
        known = len(self.verifier.runs)
        count, runs, mark, word_end, started = await self.spoken(name, name)
        run = await self.checked(label, known)
        length = self.before(run, label)
        said = STARTS[-1]
        check(
            said.wake_word_id == "okay_nabu" and said.audio_bytes // BYTES_PER_MS == length
            and 0 < said.probability_cutoff <= said.probability <= 1,
            f"{label}: Home Assistant is told the word, {said.audio_bytes} bytes and {said.probability:.3f} of {said.probability_cutoff:.3f}",
        )
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        names = [event for event in self.events(runs, label) if event not in core.OPTIONAL_STAGES]
        check(
            names == [core.STAGES[0], "wake_word-end", *core.STAGES[1:]],
            f"{label}: the pipeline confirms the word and runs to its end",
        )
        check(len(self.calls) == count + 1 and self.calls[-1].outcome == "finished", f"{label}: the STT is called once")
        spoken = bytes(self.calls[-1].audio)
        at = cut(run.boundary)
        check(
            0 <= at + len(spoken) - (length + LISTEN_MS) * BYTES_PER_MS < core.FRAME_BYTES
            and spoken == run.audio[at : at + len(spoken)],
            f"{label}: the STT gets the same audio from the confirmed end of the word on ({len(spoken)} bytes)",
        )
        oldest, _ = await self.contiguous(run, started, label)
        first = oldest + at // BYTES_PER_MS * chain.RATE // 1000
        skipped, _ = wake.command_offsets(word_end, wake.SILENCE[name], first)
        check(skipped == 0, f"{label}: the STT gets the command from its first sample")
        decided = oldest + length * chain.RATE // 1000
        heard = self.agent.at(mark, "wake: heard")
        return {
            "word end to the end of the wake word audio": chain.milliseconds(decided - word_end),
            "word end to the capture position at the decision": chain.milliseconds(started - word_end),
            "decision to the first PCM at the STT": (self.calls[-1].arrivals[0][0] - heard) * 1000,
        }

    async def rejected(self):
        label = "the wake word is rejected"
        self.verifier.verdict = "reject"
        known = len(self.verifier.runs)
        count, runs, mark, _, _ = await self.spoken("joined", "rejected")
        run = await self.checked(label, known)
        self.before(run, label)
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        check(bool(self.agent.since(mark, REFUSED)), f"{label}: the agent says so in its log")
        check(self.events(runs, label) == ["run-start", "wake_word-rejected", "run-end"], f"{label}: the pipeline ends at once")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        check(len(self.calls) == count, f"{label}: the STT is not called")
        check(not self.agent.since(mark, "answer"), f"{label}: nothing is played")
        await core.notice(self.hass, "none", label)
        await core.quiet(self.hass, self.agent, label)

    async def unanswered(self):
        label = "the verifier does not answer"
        self.verifier.verdict = "silence"
        known = len(self.verifier.runs)
        count, runs, mark, word_end, started = await self.spoken("joined", "unanswered")
        await until(
            lambda: len(self.calls) == count + 1 and len(self.calls[-1].audio) >= wake.COMPARED,
            f"{label}: the STT is called all the same",
        )
        delay = self.calls[-1].arrivals[0][0] - self.agent.at(mark, "wake: heard")
        check(2.0 <= delay < 3.0, f"{label}: {delay:.2f} s after the decision")
        await self.agent.command("stop")
        await self.stopped(count, runs, mark, label)
        run = await self.checked(label, known)
        length = self.before(run, label)
        spoken = bytes(self.calls[-1].audio)
        at = cut(length)
        check(spoken == run.audio[at : at + len(spoken)], f"{label}: the STT gets what follows the decision")
        oldest, _ = await self.contiguous(run, started, label)
        lost = chain.milliseconds(oldest + length * chain.RATE // 1000 - word_end)
        check(lost < LATE_MS, f"{label}: {lost:.0f} ms after the word do not reach the STT")

    async def pressed_after_the_word(self):
        label = "a press right after the wake word"
        self.verifier.verdict = "silence"
        known = len(self.verifier.runs)
        count, runs, mark, _, started = await self.spoken("joined", "pressed after")
        await self.agent.command("press 0")
        pressed, _ = await wired.logged(self.agent, mark, r"pressed at frame (\d+), reported at frame (\d+)")
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        check(not any(call.audio for call in self.calls[count:]), f"{label}: the STT gets no audio")
        self.content.microphones.presses.append((pressed, chain.OPEN))
        await asyncio.sleep(0.5)
        for run in self.verifier.runs[known:]:
            await until(lambda: run.closed, f"{label}: the verifier's run ends")
            if run.audio:
                _, newest = await self.contiguous(run, started, label)
                check(newest[-1] < pressed, f"{label}: the verifier has nothing captured after the press")
        self.verifier.verdict = "accept"
        return await self.released(pressed)

    async def released(self, pressed):
        mark = self.agent.mark()
        await self.agent.command("release")
        [released] = await wired.logged(self.agent, mark, r"released at frame (\d+)")
        self.content.microphones.presses[-1] = (pressed, released)
        [opened] = await wired.logged(self.agent, mark, r"input: open at frame (\d+)")
        self.content.not_before = opened
        return opened

    async def word_after_the_release(self):
        label = "the wake word soon after the release"
        while True:
            self.verifier.verdict = "accept"
            await wired.until_open(self.agent)
            known, mark = len(self.verifier.runs), self.agent.mark()
            await self.agent.command("press 0")
            pressed, _ = await wired.logged(self.agent, mark, r"pressed at frame (\d+), reported at frame (\d+)")
            self.content.microphones.presses.append((pressed, chain.OPEN))
            await self.agent.command(f"say {self.numbers['joined']}")
            await asyncio.sleep(len(self.samples["joined"]) / wake.RATE)
            check(
                not self.agent.since(mark, "wake: heard") and len(self.verifier.runs) == known,
                f"{label}: the word while muted starts nothing",
            )
            await self.released(pressed)
            await asyncio.sleep(SETTLE)
            mark = self.agent.mark()
            await self.agent.command(f"say {self.numbers['joined']}")
            [first] = await wired.logged(self.agent, mark, r"input: speaking from frame (\d+)")
            self.content.microphones.say(first, self.samples["joined"])
            self.attempts["released"] += 1
            await asyncio.sleep(len(self.samples["joined"]) / wake.RATE)
            if self.agent.since(mark, "wake: heard"):
                break
            self.missed += 1
            self.misses["released"] += 1
            check(self.missed <= wake.MISSES, f"the detector missed the word after the release, {self.missed} so far")
        [started] = await wired.logged(self.agent, mark, r"input: started at frame (\d+)")
        run = await self.checked(label, known)
        self.before(run, label, whole=False)
        await self.contiguous(run, started, label)
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")

    async def switched_off(self, entity):
        label = "the wake word is switched off"
        mark, known = self.agent.mark(), len(self.verifier.runs)
        await self.choose(entity, NO_WAKE_WORD)
        await self.agent.wait_for(mark, 'voice: wake word "okay_nabu" off')
        await self.agent.wait_for(mark, "voice: client subscribed")
        count, runs = len(self.calls), core.pipeline_runs(self.hass)
        await wired.until_open(self.agent)
        await asyncio.sleep(wake.WARM)
        for _ in range(3):
            await self.agent.command(f"say {self.numbers['joined']}")
            await asyncio.sleep(len(self.samples["joined"]) / wake.RATE + 0.5)
        check(
            not self.agent.since(mark, "wake: heard") and len(self.calls) == count
            and not core.new_runs(self.hass, runs) and len(self.verifier.runs) == known,
            f"{label}: the word starts nothing, three times",
        )
        mark = self.agent.mark()
        await self.choose(entity, WAKE_WORD)
        await self.agent.wait_for(mark, 'voice: wake word "okay_nabu" on')
        await self.agent.wait_for(mark, "voice: client subscribed")

    async def lost(self, answered):
        label = "Voice support is switched off " + ("during the audio" if answered else "before the request is answered")
        self.verifier.verdict = "silence"
        known, off = len(self.verifier.runs), functools.partial(
            async_update_preview_feature, self.hass, DOMAIN, PREVIEW_FEATURE_NEXT_GENERATION_VOICE, False
        )
        if not answered:
            AT_START.append(off)
        count, runs, mark, _, started = await self.spoken("joined", "lost")
        [own] = await wired.logged(self.agent, mark, r"wake: run (\d+)$")
        if answered:
            await until(
                lambda: len(self.verifier.runs) > known and len(self.verifier.runs[-1].audio) > HISTORY_MS * BYTES_PER_MS,
                f"{label}: the verifier gets live audio",
            )
            await off()
            return await self.went_on(label, count, known, mark, started)
        await self.agent.wait_for(mark, "voice: client subscribed")
        [sent] = await wired.logged(self.agent, mark, rf"voice: run {own} idle, .*, (\d+) frames sent$")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        check(bool(self.agent.since(mark, ": closed (")), f"{label}: the connection is closed, the answer may still come")
        for run in self.verifier.runs[known:]:
            await until(lambda: run.closed, f"{label}: the verifier's run ends")
            if answered:
                await self.contiguous(run, started, label)
        await until(
            lambda: len(TASKS) == len(STARTS) and all(task is None or task.done() for task in TASKS),
            f"{label}: every pipeline that was started is over",
        )
        old = core.new_runs(self.hass, runs)
        await until(lambda: all(call.outcome != "listening" for call in self.calls), f"{label}: no STT call is open")
        late, asked = self.calls[count:], self.verifier.runs[known:]

        def silent(when):
            check(
                len(old) <= 1 and len(late) <= 1 and not any(call.audio for call in late) and not any(run.audio for run in asked),
                f"{label}: neither the STT nor the verifier has any audio {when}",
            )

        if answered:
            check(sent > 0 and not late, f"{label}: the STT is not called")
        else:
            check(sent == 0, f"{label}: the agent sent no audio in the run")
            silent("before the next word")
        await self.unasked(label)
        check(
            len(self.calls) == count + len(late) + 1 and len(core.new_runs(self.hass, runs)) == len(old) + 1,
            f"{label}: only the next word made another call",
        )
        if not answered:
            silent("after it")
        await support(self.hass, self.agent, True)

    async def went_on(self, label, count, known, mark, started):
        await wired.logged(self.agent, mark, r"voice: run (\d+) goes on, the client subscribed again")
        await wired.logged(self.agent, mark, r"voice: run (\d+) idle, ")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        check(not self.agent.since(mark, ": closed ("), f"{label}: the connection is kept")
        [run] = self.verifier.runs[known:]
        await until(lambda: run.closed, f"{label}: the verifier's run ends")
        await self.contiguous(run, started, label)
        check(len(self.calls) == count + 1 and self.calls[-1].outcome == "finished", f"{label}: the STT is called once")
        spoken = bytes(self.calls[-1].audio)
        at = cut(run.start["wake_word_audio_ms"])
        check(spoken and spoken == run.audio[at : at + len(spoken)], f"{label}: the STT gets what follows the decision")
        await self.unasked(label)
        await support(self.hass, self.agent, True)

    async def choose(self, entity, option):
        await self.hass.services.async_call("select", "select_option", {"entity_id": entity, "option": option}, blocking=True)
        await until(lambda: self.hass.states.is_state(entity, option), f"Home Assistant shows {option}")

    async def unasked(self, label):
        known, starts = len(self.verifier.runs), len(STARTS)
        await self.handed_over("joined")
        check(
            STARTS[starts:] == [None] and len(self.verifier.runs) == known,
            f"{label}: Home Assistant does not ask, no wake word audio leaves the agent",
        )


async def support(hass, agent, enabled):
    mark = agent.mark()
    await async_update_preview_feature(hass, DOMAIN, PREVIEW_FEATURE_NEXT_GENERATION_VOICE, enabled)
    if hass.config_entries.async_entries(DOMAIN):
        await agent.wait_for(mark, "voice: client subscribed")


async def add_verifier(hass, agent, verifier):
    await support(hass, agent, True)
    mark = agent.mark()
    flow = hass.config_entries.flow
    result = await flow.async_init(DOMAIN, context={"source": "user"})
    check(result.get("step_id") == "manual", "the Voice support flow asks for an address")
    result = await flow.async_configure(result["flow_id"], {"host": "127.0.0.1", "port": verifier.port})
    check(result["type"] == "create_entry", "the scripted verifier is set up")
    await agent.wait_for(mark, "voice: client subscribed")


async def scenario(arguments, spoken, hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    verifier = Verifier()
    agent = None
    try:
        watch_starts()
        await verifier.start()
        await core.add_speech(hass)
        capture = announcer.audio.Capture(directory / "capture")
        paths = []
        for name, data in spoken.items():
            path = directory / f"{name}.pcm"
            await asyncio.to_thread(path.write_bytes, data)
            paths += ["--simulated-speech", str(path)]
        core.Agent.source = arguments.source
        core.Agent.options = [
            "--wake-word", arguments.model, "--wake-audio", str(HISTORY_MS), *paths,
            "--output", "simulated-dl2", "--announce-capture", str(capture.path), "--announce-source", announcer.PROXY,
        ]
        agent = wake.Agent(binary, port, str(key_file))
        await agent.wait_for(0, "serving")
        await agent.wait_for(0, f"wake audio: up to {HISTORY_MS} ms before the decision on request")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        core.WAKE_WORD_STATES = dict(zip(SELECTS, (WAKE_WORD, NO_WAKE_WORD)))
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await wired.until_open(agent)
        await core.quiet_start(hass, agent)
        bench = Bench(hass, agent, satellite, spoken, verifier)
        await bench.unasked("without a verifier")
        await add_verifier(hass, agent, verifier)
        rows = [await bench.accepted("joined") for _ in range(arguments.repeat)]
        await bench.accepted("paused")
        await bench.rejected()
        await bench.unanswered()
        await bench.pressed_after_the_word()
        await bench.word_after_the_release()
        await bench.lost(answered=True)
        await bench.lost(answered=False)
        await bench.switched_off(core.wake_word_select(hass, entry))
        await bench.accepted("joined")
        await support(hass, agent, False)
        await bench.unasked("with Voice support switched off")
        say(f"== the detector missed {bench.missed} of {sum(bench.attempts.values())} words")
        say(f"== confirmed joined commands, {arguments.repeat} runs, median (least-most) ms")
        for title in rows[0]:
            values = [row[title] for row in rows]
            say(f"   {title}: {statistics.median(values):.0f} ({min(values):.0f}-{max(values):.0f})")
    finally:
        if agent:
            await agent.kill()
        await verifier.runner.cleanup()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(core.TRANSCRIPT not in log and "http://" not in log, "no transcript or URL in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--source", choices=wired.CLOCKS, default="simulated-ul9")
    parser.add_argument("--repeat", type=int, default=5)
    arguments = parser.parse_args()
    core.run(arguments.agent, functools.partial(scenario, arguments, record(arguments.recordings)))
