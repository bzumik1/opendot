import argparse
import asyncio
import concurrent.futures
import importlib.util
import pathlib
import re
import statistics
import sys
import tempfile
import time

from aioesphomeapi import VoiceAssistantFeature
from homeassistant.components import assist_pipeline
from homeassistant.components.assist_pipeline.pipeline import async_update_pipeline
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


early = load("ha-core-early-answer-check")
output = load("ha-core-output-check")
answers, announcer, core, audio = early.answers, early.announcer, early.core, early.audio
say, until = core.say, core.until

QUESTION = "Which lamp should I switch on?"
HELD_QUESTION = "Which lamp should stay on?"
OPENING = "The window is still open. Shall I remind you later?"
REPLY = "It is switched on."
EARLY_REPLY = ((0.1, early.TEXT), (1.5, "It is dry."))
EARLY_QUESTION = ((0.1, early.TEXT), (2.5, "Shall I water it now?"))
WORDS = ("garden", "lamp", "window", "remind", "switched", "tts_proxy", "http:")
LIMIT = 5
HELD = "voice: refused, the input is not open"
NO_SPEECH_S, UNREPORTED_S, NO_SPEECH_SLACK_S = 8, 14, 0.5
OPENS_WITHIN_S = 0.5
CLOCKS_DIFFER_MS = 20
OPENINGS = 10
QUIET_S = 2
AFTER_ANSWER_S = (0.1, 0.4, 0.7, 1.0, 1.5)
WORD_S = 2.0
SPOKEN_BYTES = 3 * 16000
STARTED = re.compile(rf"voice: run (\d+) started as follow-up (\d+) of {LIMIT}")


class Agent(core.Agent):
    def __init__(self, *arguments):
        self.times = []
        super().__init__(*arguments)

    def heard(self, line):
        self.times.append(time.monotonic())
        super().heard(line)

    def seen_at(self, mark, text):
        return next(at for at, line in zip(self.times[mark:], self.lines[mark:]) if text in line)


def turn(text, seconds):
    parts = ((0.1, text),) if isinstance(text, str) else text
    return early.Turn(early.Plan(script=tuple(("say", *part) for part in parts), seconds=seconds, first=0.1))


class Bench:
    def __init__(self, hass, binary, key_file, port, options):
        self.hass, self.binary, self.key_file, self.port, self.options = hass, binary, key_file, port, options
        self.directory = pathlib.Path(tempfile.mkdtemp())
        self.agents, self.watch, self.failures = [], early.Watch(), []
        self.queue, self.asked, self.table = [], [], []
        self.agent = self.capture = self.satellite = self.entry = self.speech = None
        self.size = 0

    def script(self, model, speech):
        original, self.speech = model._async_handle_message, speech

        async def handle(user_input, chat_log):
            model.turn = speech.turn = turn(*(self.queue.pop(0) if self.queue else (REPLY, 0.5)))
            said = [content.content for content in chat_log.content if content.role == "assistant"]
            self.asked.append((chat_log.conversation_id, said))
            return await original(user_input, chat_log)

        model._async_handle_message = handle

    def make_agent(self, follow_up=True):
        self.capture = audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = [
            *self.options, "--announce-capture", str(self.capture.path), *(["--follow-up"] if follow_up else []),
        ]
        self.agent = Agent(self.binary, self.port, str(self.key_file))
        self.agents.append(self.agent)
        self.watch.follow(self.capture.path, self.agent.process.process.pid)
        return self.agent

    async def restart(self, follow_up=True):
        await self.agent.kill()
        await until(lambda: self.satellite.state == "unavailable", "the satellite is unavailable")
        self.make_agent(follow_up)
        await self.agent.wait_for(0, "voice: client subscribed", 90)
        mark = self.agent.mark()
        await self.hass.config_entries.async_reload(self.entry.entry_id)
        await self.agent.wait_for(mark, "voice: client subscribed", 90)
        await self.idle()

    def expect(self, condition, message):
        if condition:
            core.check(True, message)
        else:
            say(f"FAILED: {message}")
            self.failures.append(message)

    def calls(self):
        return self.hass.data["opendot_test"]

    def features(self):
        return self.entry.runtime_data.device_info.voice_assistant_feature_flags

    def follow_ups(self, mark):
        return len(self.agent.since(mark, "started as follow-up"))

    async def idle(self):
        await until(lambda: self.satellite.state == "idle", "the satellite is idle", 30)
        async with asyncio.timeout(10):
            while " idle, " not in await self.agent.command("status"):
                await asyncio.sleep(0.05)
        await output.ready(self.agent)

    async def prepare(self, *queue):
        await self.idle()
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        self.queue[:] = queue
        self.asked.clear()
        self.satellite.states = []
        self.size = self.capture.size
        return self.agent.mark()

    async def ask(self, *queue):
        mark = await self.prepare(*queue)
        async with asyncio.timeout(10):
            while (answer := await self.agent.command("start 20")) == HELD:
                await asyncio.sleep(0.05)
        core.check(answer.startswith("voice: mute off"), "a run starts")
        return mark

    async def listening(self, mark, number):
        line = await self.agent.wait_for(mark, f"started as follow-up {number} of {LIMIT}", 30)
        run = STARTED.search(line)[1]
        await self.agent.wait_for(mark, f"voice: run {run} streaming")
        return run

    async def reply(self, count):
        await self.agent.command("say 1")
        await until(lambda: len(self.asked) == count, "Home Assistant's agent gets the reply", 30)

    async def playing(self, mark):
        await self.agent.wait_for(mark, "event run-end")
        await until(lambda: any(self.capture.read(self.size)), "the answer is heard")

    async def playing_early(self, mark):
        await self.agent.wait_for(mark, "answer playing early")
        await until(lambda: any(self.capture.read(self.size)), "the answer is heard")
        self.expect(not self.agent.since(mark, "event intent-end"), "the answer is heard before the text is complete")

    async def tap(self):
        mark = self.agent.mark()
        self.agent.process.send("panel tap action")
        return await self.agent.wait_for(mark, "panel: action ")

    async def switch(self, on):
        mark = self.agent.mark()
        self.agent.process.send(f"panel switch {int(on)}")
        await self.agent.wait_for(mark, f"panel: switch {int(on)}, mute {'on' if on else 'off'}")

    async def silent(self, message):
        await asyncio.sleep(0.2)
        size = self.capture.size
        await asyncio.sleep(0.5)
        self.expect(not any(await self.capture.aread(size)), message)

    async def nothing_follows(self, mark, follow_ups=0):
        calls = len(self.calls())
        await asyncio.sleep(QUIET_S)
        self.expect(
            (self.follow_ups(mark), len(self.calls())) == (follow_ups, calls),
            f"no further follow-up and no audio for {QUIET_S} s",
        )


async def asks(bench):
    mark = await bench.ask((QUESTION, 0.6), (REPLY, 0.6))
    run = await bench.listening(mark, 1)
    await bench.agent.wait_for(mark, f"voice: run {run} blue written")
    bench.expect((await output.panel(bench.agent))["lit"], "the ring is lit while the follow-up listens")
    await bench.reply(2)
    await bench.idle()
    first, second = bench.asked
    bench.expect(second[0] == first[0], "the reply arrives in the same conversation")
    bench.expect(QUESTION in second[1], "the conversation holds the question")
    names = core.event_names(core.pipeline_runs(bench.hass)[-1])
    bench.expect(
        "stt-vad-start" in names and "stt-vad-end" in names and "error" not in names,
        "Home Assistant hears the start and the end of the reply",
    )
    say(f"  satellite states: {bench.satellite.states}")
    bench.expect(
        bench.satellite.states == ["listening", "processing", "responding", "idle"] * 2,
        "the satellite listens again after the answer without a wake word",
    )
    await bench.nothing_follows(mark, 1)


async def silence(bench):
    waits = {NO_SPEECH_S: [], UNREPORTED_S: []}
    for limit in (NO_SPEECH_S, NO_SPEECH_S, UNREPORTED_S):
        number = 2 if limit == NO_SPEECH_S else 1
        mark = await bench.ask(*[(QUESTION, 0.6)] * number)
        run = await bench.listening(mark, 1)
        if number == 2:
            await bench.reply(2)
            run = await bench.listening(mark, 2)
        size = bench.capture.size
        await bench.agent.wait_for(mark, "follow-up ended, nobody spoke", limit + 4)
        waited = bench.agent.seen_at(mark, "follow-up ended") - bench.agent.seen_at(mark, f"voice: run {run} streaming")
        waits[limit].append(waited)
        bench.expect(
            abs(waited - limit) <= NO_SPEECH_SLACK_S,
            f"F2: the follow-up ends {waited:.2f} s after the microphone opened, the limit is {limit} s",
        )
        await bench.idle()
        bench.expect(len(bench.asked) == number, "nothing is taken for a reply")
        bench.expect(not any(await bench.capture.aread(size)), "no sound at the end")
        bench.expect(not (await output.panel(bench.agent))["lit"], "the ring is dark")
        await bench.nothing_follows(mark, number)
    for limit, values in waits.items():
        bench.table.append(row(f"F2 microphone open to the end, limit {limit} s, s", values, 2))
    mark = await bench.prepare()
    await bench.agent.command("say 2")
    await bench.agent.wait_for(mark, "input: started at frame", 10)
    await bench.agent.wait_for(mark, "streaming", 10)
    bench.expect(not bench.follow_ups(mark), "the wake word starts a run again")
    await bench.tap()
    await bench.idle()


async def wake_after(bench):
    for name, answer in (("a whole", ((REPLY, 2.0),)), ("an early", ((EARLY_REPLY, 4.0),))):
        heard = []
        for pause in AFTER_ANSWER_S:
            mark = await bench.ask(*answer)
            await bench.agent.wait_for(mark, "answer reported as played", 12)
            early_start = bool(bench.agent.since(mark, "answer playing early"))
            core.check(early_start == (name == "an early"), f"{name} answer is played")
            await asyncio.sleep(pause)
            spoken = bench.agent.mark()
            await bench.agent.command("say 2")
            await asyncio.sleep(WORD_S)
            heard.append(bool(bench.agent.since(spoken, "input: started at frame")))
            if heard[-1]:
                await bench.agent.wait_for(spoken, "streaming", 10)
                await bench.tap()
            bench.expect(not bench.follow_ups(mark), "no follow-up is started")
        bench.expect(heard[-1], f"the wake word is heard {AFTER_ANSWER_S[-1]} s after {name} answer")
        result = ", ".join(f"{pause} s {'heard' if ok else 'missed'}" for pause, ok in zip(AFTER_ANSWER_S, heard))
        bench.table.append(f"wake word this long after {name} answer: {result}")
    await bench.idle()


async def mute_early(bench):
    for event in ("intent-progress", "intent-end"):
        mark = await bench.ask((EARLY_QUESTION, 5.0))
        await bench.playing_early(mark)
        await bench.agent.wait_for(mark, f"event {event}")
        await bench.switch(True)
        await bench.switch(False)
        bench.expect(
            bool(bench.agent.since(mark, "event intent-end")) == (event == "intent-end"),
            f"Mute is switched on and off after {event}",
        )
        await bench.agent.wait_for(mark, "answer reported as played", 12)
        bench.expect(bench.agent.since(mark, "ended (finished) after 5.00 s"), "Mute lets the early answer finish")
        await bench.nothing_follows(mark)
    mark = await bench.ask((EARLY_QUESTION, 5.0))
    await bench.playing_early(mark)
    await bench.listening(mark, 1)
    bench.expect(True, "without Mute the same early answer is followed")
    await bench.tap()
    await bench.idle()


async def mute_answer(bench):
    mark = await bench.ask((QUESTION, 4.0))
    await bench.playing(mark)
    await bench.switch(True)
    await bench.agent.wait_for(mark, "answer reported as played", 12)
    bench.expect(bench.agent.since(mark, "follow-up dropped, muted"), "Mute takes the follow-up away")
    bench.expect(bench.agent.since(mark, "ended (finished) after 4.00 s"), "Mute lets the answer finish")
    await bench.nothing_follows(mark)
    await bench.switch(False)
    await bench.nothing_follows(mark)


async def mute_listening(bench):
    count = len(bench.calls())
    mark = await bench.ask((QUESTION, 0.6))
    await bench.listening(mark, 1)
    await until(lambda: len(bench.calls()) == count + 2 and bench.calls()[-1].audio, "audio reaches the STT")
    call = bench.calls()[-1]
    await bench.switch(True)
    await bench.agent.wait_for(mark, "aborting, muted")
    await until(lambda: call.outcome != "listening", "the STT call ends")
    await bench.nothing_follows(mark, 1)
    await bench.switch(False)
    await bench.nothing_follows(mark, 1)
    bench.expect(len(bench.asked) == 1, "nothing is taken for a reply")


async def button_answer(bench):
    mark = await bench.ask((QUESTION, 4.0))
    await bench.playing(mark)
    pressed = bench.agent.mark()
    line = await bench.tap()
    say(f"  the button during the answer: {line}")
    if "starts" in line:
        await bench.agent.wait_for(pressed, "streaming")
        await bench.tap()
    await bench.silent("the button cuts the answer")
    bench.expect(bench.agent.since(mark, "follow-up dropped"), "the button takes the follow-up away")
    await bench.nothing_follows(mark)


async def button_held(bench):
    mark = await bench.ask((HELD_QUESTION, 1.6))
    await bench.playing(mark)
    await asyncio.sleep(1.0)
    bench.agent.process.send("panel press action")
    bench.expect(not bench.follow_ups(mark), "the button is pressed before the end of the answer")
    await bench.listening(mark, 1)
    released = bench.agent.mark()
    bench.agent.process.send("panel release action")
    line = await bench.agent.wait_for(released, "panel: action ")
    bench.expect("it ended the follow-up" in line, "a button held over the end of the answer ends the follow-up")
    await bench.idle()
    await bench.nothing_follows(mark, 1)
    bench.expect(len(bench.asked) == 1, "nothing is taken for a reply")


async def button_listening(bench):
    mark = await bench.ask((QUESTION, 0.6))
    await bench.listening(mark, 1)
    bench.expect("stops" in await bench.tap(), "the button stops the follow-up")
    await bench.idle()
    await bench.nothing_follows(mark, 1)
    bench.expect(len(bench.asked) == 1, "nothing is taken for a reply")


async def limit(bench):
    mark = await bench.ask(*[(QUESTION, 0.4)] * (LIMIT + 1))
    for number in range(1, LIMIT + 1):
        await bench.listening(mark, number)
        await bench.reply(number + 1)
    await bench.agent.wait_for(mark, f"follow-up limit of {LIMIT} reached", 30)
    await bench.idle()
    await bench.nothing_follows(mark, LIMIT)
    bench.expect(len({conversation for conversation, _ in bench.asked}) == 1, "all of it is one conversation")
    mark = await bench.ask((QUESTION, 0.4))
    await bench.listening(mark, 1)
    bench.expect(True, "a new start counts from one again")
    await bench.tap()
    await bench.idle()


async def start_conversation(bench):
    mark = await bench.prepare((REPLY, 0.6))
    bench.speech.turn = turn(OPENING, 0.6)
    service = asyncio.create_task(bench.hass.services.async_call(
        "assist_satellite", "start_conversation",
        {"entity_id": bench.satellite.entity_id, "start_message": OPENING, "preannounce": False}, blocking=True,
    ))
    await bench.listening(mark, 1)
    async with asyncio.timeout(10):
        await service
    await bench.reply(1)
    await bench.idle()
    bench.expect(OPENING in bench.asked[0][1], "the reply arrives in the conversation Home Assistant started")
    await bench.nothing_follows(mark, 1)


def row(name, values, digits=0):
    cells = (statistics.median(values), min(values), max(values))
    return f"{name:<55} {len(values):>3} " + " ".join(f"{value:>8.{digits}f}" for value in cells)


async def opening(bench):
    logged, received = [], []
    for _ in range(OPENINGS):
        count = len(bench.calls())
        mark = await bench.ask((QUESTION, 0.4))
        run = await bench.listening(mark, 1)
        await until(lambda: len(bench.calls()) == count + 2 and bench.calls()[-1].arrivals, "audio reaches the STT")
        begin = audio.segments(bench.agent.lines[mark:])[0][0]
        samples = await bench.capture.aread(begin)
        ending = next(index for index in range(len(samples) - 1, -1, -1) if samples[index])
        last = bench.watch.written_at(begin + 2 * ending)
        logged.append(1000 * (bench.agent.seen_at(mark, f"voice: run {run} streaming") - last))
        received.append(1000 * (bench.calls()[-1].arrivals[0][0] - last))
        await bench.tap()
        await bench.idle()
    bench.table.append(row("F1 last sample to the agent reporting the stream, ms", logged))
    bench.table.append(row("F1 last sample to the first audio at the STT, ms", received))
    bench.expect(min(logged) >= -CLOCKS_DIFFER_MS, f"F1: the microphone opens {min(logged):.0f} ms after the last sample")
    bench.expect(max(received) <= 1000 * OPENS_WITHIN_S, f"F1: audio at the STT within {max(received):.0f} ms")


async def option_off(bench):
    await bench.restart(follow_up=False)
    try:
        bench.expect(
            not bench.features() & VoiceAssistantFeature.START_CONVERSATION,
            "without the option no conversation is offered",
        )
        mark = await bench.ask((QUESTION, 0.6))
        await until(lambda: len(bench.asked) == 1, "Home Assistant's agent gets the sentence", 30)
        await bench.idle()
        await bench.nothing_follows(mark)
        try:
            await bench.hass.services.async_call(
                "assist_satellite", "start_conversation",
                {"entity_id": bench.satellite.entity_id, "start_message": OPENING, "preannounce": False},
                blocking=True,
            )
        except HomeAssistantError:
            refused = True
        else:
            refused = False
        bench.expect(refused, "Home Assistant cannot start a conversation")
        bench.expect(not bench.agent.since(0, "follow-up"), "the log never names a follow-up")
    finally:
        await bench.restart()


CASES = {
    "asks": asks,
    "silence": silence,
    "wake-after": wake_after,
    "mute-early": mute_early,
    "mute-answer": mute_answer,
    "mute-listening": mute_listening,
    "button-answer": button_answer,
    "button-held": button_held,
    "button-listening": button_listening,
    "limit": limit,
    "start-conversation": start_conversation,
    "opening": opening,
    "option-off": option_off,
}


async def scenario(options, only, hass, binary, key_file, key, wrong_key):
    began = time.monotonic()
    model, speech, _ = await early.add_engines(hass)
    await async_update_pipeline(
        hass, assist_pipeline.async_get_pipeline(hass), conversation_engine=model.entity_id,
        conversation_language="en", tts_engine=speech.entity_id, tts_language="en", tts_voice=None,
        prefer_local_intents=False,
    )
    bench = Bench(hass, binary, key_file, core.free_port(), options)
    bench.script(model, speech)
    results = {}
    try:
        await bench.make_agent().wait_for(0, "serving")
        await bench.agent.wait_for(0, "follow-up: on")
        bench.entry = await core.add_device(hass, bench.port, key, wrong_key)
        registry = entity_registry.async_get(hass)

        def satellites():
            items = entity_registry.async_entries_for_config_entry(registry, bench.entry.entry_id)
            return [item.entity_id for item in items if item.domain == "assist_satellite"]

        await until(satellites, "Home Assistant creates an Assist satellite entity")
        await hass.async_block_till_done()
        bench.satellite = core.Satellite(hass, satellites()[0])
        await bench.agent.wait_for(0, "voice: client subscribed")
        await output.ready(bench.agent)
        await core.quiet_start(hass, bench.agent)
        bench.expect(
            bench.features() & VoiceAssistantFeature.START_CONVERSATION,
            "with the option a conversation is offered",
        )
        for name in only:
            say(f"== {name}")
            bench.failures, started = [], time.monotonic()
            try:
                await CASES[name](bench)
            except SystemExit as error:
                bench.failures.append(str(error).removeprefix("FAIL: "))
            except Exception as error:
                bench.failures.append(f"{type(error).__name__}: {error}")
            results[name] = bench.failures
            say(f"== {name} took {time.monotonic() - started:.0f} s")
            if bench.failures:
                await bench.restart()
    finally:
        for agent in bench.agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    core.check(key not in log and wrong_key not in log, "no key in the agent's log")
    core.check(not any(word in log for word in WORDS), "no address or spoken text in the agent's log")
    if bench.table:
        say(f"{'simulated measurement':<55} {'n':>3} {'median':>8} {'min':>8} {'max':>8}", *bench.table, sep="\n")
    say("case results, simulated:")
    for name, failures in results.items():
        say(f"  {'FAIL' if failures else 'pass'} {name}{': ' if failures else ''}{'; '.join(failures)}")
    say(f"the whole run took {time.monotonic() - began:.0f} s")
    failed = [name for name, failures in results.items() if failures]
    if failed:
        raise SystemExit(f"FAIL: {len(failed)} of {len(results)}: {', '.join(failed)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path, help="rendered before by wake-word-recordings.py")
    parser.add_argument("--only", help=f"comma separated: {', '.join(CASES)}")
    arguments = parser.parse_args()
    only = arguments.only.split(",") if arguments.only else list(CASES)
    if unknown := [name for name in only if name not in CASES]:
        parser.error(f"unknown: {', '.join(unknown)}; known: {', '.join(CASES)}")
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    spoken = pathlib.Path(tempfile.mkdtemp())
    (spoken / "reply.pcm").write_bytes((arguments.recordings / "sentences.pcm").read_bytes()[:SPOKEN_BYTES])
    core.Agent.source = "simulated-ul9"
    options = [
        "--wake-word", arguments.model,
        "--simulated-speech", str(spoken / "reply.pcm"),
        "--simulated-speech", str(arguments.recordings / "word.pcm"),
        "--peripherals", "simulated-lp5036:20:set-is-muted", "--ring-history", history.name,
        "--output", "simulated", "--announce-source", answers.SPEECH,
    ]

    async def run(*home):
        await scenario(options, only, *home)

    try:
        core.run(arguments.agent, run)
    finally:
        with concurrent.futures.ThreadPoolExecutor(1) as worker:
            worker.submit(history.cleanup).result()
