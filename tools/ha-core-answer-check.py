import argparse
import asyncio
import importlib.util
import pathlib
import re
import sys
import tempfile

from aioesphomeapi import APIClient
from homeassistant.components.assist_satellite import AssistSatelliteEntityFeature
from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.core import callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


announcer = load("ha-core-announce-check")
core = announcer.core
audio = announcer.audio
check = core.check
until = core.until

RATE = audio.RATE
SPEECH = "http://127.0.0.1:8123/api/tts_proxy/"
MEDIA = announcer.PROXY
SECRETS = (*announcer.SECRETS, "tts_proxy", "broken", "o'clock", " AM", " PM")
WHOLE = ["listening", "processing", "responding", "idle"]
FIRST = audio.tone(RATE, 1, 550)
reports = []


def watch_reports():
    subscribe = APIClient.subscribe_voice_assistant

    def watched(self, **handlers):
        finished = handlers.get("handle_announcement_finished")
        if finished:

            async def count(message):
                reports.append(message.success)
                await finished(message)

            handlers["handle_announcement_finished"] = count
        return subscribe(self, **handlers)

    APIClient.subscribe_voice_assistant = watched


class Satellite(core.Satellite):
    player = None

    def __init__(self, hass, entity_id):
        super().__init__(hass, entity_id)
        self.sizes = []

    @callback
    def changed(self, event):
        super().changed(event)
        new = event.data["new_state"]
        if new and self.player:
            self.sizes.append((new.state, self.player.capture.size))

    def size_at_end(self):
        spoken = [index for index, (state, _) in enumerate(self.sizes) if state == "responding"]
        return next((size for state, size in self.sizes[spoken[0] :] if state == "idle"), None) if spoken else None


class Place:
    def __init__(self, hass, agent, satellite, player):
        self.hass, self.agent, self.satellite, self.player = hass, agent, satellite, player

    async def say(self, message, delay=0):
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        self.hass.data["opendot_test_answer"] = (message, delay)

    def begin(self):
        self.satellite.states, self.satellite.sizes = [], []
        self.mark, self.count, self.size = self.agent.mark(), len(reports), self.player.capture.size

    def heard(self):
        return audio.segments(self.agent.lines[self.mark :])

    async def reported(self, outcome, label, seconds=20):
        await until(lambda: len(reports) > self.count, f"{label}: Home Assistant gets the finished message", seconds)
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle", 5)
        await asyncio.sleep(0.5)
        seen = reports[self.count :]
        check(seen == [outcome], f"{label}: exactly one finished message, success {outcome}".lower())

    async def run(self, frames=20):
        check((await self.agent.command(f"start {frames}")).startswith("voice: mute off"), "a run starts")

    async def playing(self, label, samples=RATE // 4):
        await until(lambda: len(self.heard()) == 1, f"{label}: the answer reaches the output")
        begin = self.heard()[0][0]
        await until(lambda: self.player.capture.size > begin + 2 * samples, f"{label}: its samples flow")
        return begin

    async def silent(self, label, seconds=0.5):
        size = self.player.capture.size
        await asyncio.sleep(seconds)
        check(self.player.capture.size == size, f"{label}: no sample follows")

    async def exact(self, expected, label, segment=0, source=RATE):
        begin, rate, channels = self.heard()[segment]
        check((rate, channels) == (source, 1), f"{label}: {source / 1000:g} kHz mono")
        samples = await self.player.capture.aread(begin)
        check(samples == expected, f"{label}: the output gets it sample for sample ({len(samples)} samples)")
        check(
            self.satellite.size_at_end() == self.player.capture.size,
            f"{label}: the last sample is out before the satellite turns idle",
        )

    async def whole_answer(self, label, percent=70, muted=False, frames=20):
        await self.say("tone 550 1")
        self.begin()
        await self.run(frames)
        await self.reported(True, label)
        check(self.satellite.states == WHOLE, f"{label}: listening, processing, responding, idle")
        check(len(self.heard()) == 1, f"{label}: one sound and no cue")
        await self.exact(audio.scaled(FIRST, percent, muted), label)


async def answers(place):
    for percent, muted in ((100, False), (35, False), (100, True)):
        await place.player.level(percent, muted)
        await place.whole_answer(f"answer at {percent} %{', muted' * muted}", percent, muted)
    await place.player.level(100)
    await place.say("tone 550 3")
    place.begin()
    await place.run()
    begin = await place.playing("long answer")
    before = (place.player.capture.size - begin) // 2
    await place.player.level(20)
    check(place.satellite.state == "responding", "long answer: the satellite is still responding")
    run = core.event_names(core.pipeline_runs(place.hass)[-1])
    check(run[-1] == "run-end", "long answer: the pipeline ended long before")
    await place.reported(True, "long answer")
    captured, original = await place.player.capture.aread(begin), audio.tone(RATE, 3, 550)
    found = audio.change(captured, original, audio.scaled(original, 20))
    check(len(captured) == len(original), "long answer: no sample is lost")
    check(found and found[0] >= before and found[1] - found[0] <= announcer.RAMP, "long answer: the volume changes in it after a ramp")
    check(place.satellite.size_at_end() == place.player.capture.size, "long answer: idle after its last sample")
    await place.player.level(70)


async def cancelled(place):
    agent = place.agent
    await place.say("tone 550 20")
    place.begin()
    await place.run()
    await place.playing("stop in the answer")
    await agent.command("stop")
    await place.reported(False, "stop in the answer")
    await place.silent("stop in the answer")

    place.begin()
    await place.run()
    await place.playing("media_stop in the answer")
    await place.player.call("media_stop")
    await place.reported(False, "media_stop in the answer")
    await place.silent("media_stop in the answer")

    await place.say("tone 550 1", 2)
    place.begin()
    await place.run()
    await agent.wait_for(place.mark, "answer playing")
    await agent.command("stop")
    await place.reported(False, "stop before the answer is ready")
    await place.silent("stop before the answer is ready: the late answer", 3)
    check(not place.heard(), "stop before the answer is ready: nothing reached the output")
    await place.whole_answer("the answer after a stop")

    await place.say("tone 550 1")
    place.begin()
    await place.run()
    await place.playing("microphone muted in the answer", RATE // 8)
    await agent.command("mute on")
    await place.reported(True, "microphone muted in the answer")
    await place.exact(audio.scaled(FIRST, 70), "microphone muted in the answer")
    await agent.command("mute off")


async def new_run(place):
    label = "a new run in the answer"
    await place.say("tone 550 20")
    place.begin()
    await place.run()
    await place.playing(label)
    calls = place.hass.data["opendot_test"]
    count = len(calls)
    await place.say("tone 550 1")
    mark = place.agent.mark()
    await place.agent.command("start 60")
    await until(lambda: len(calls) == count + 1 and calls[-1].audio, f"{label}: the STT hears the new run")
    silent = place.player.capture.size
    check(reports[place.count :] == [False], f"{label}: the old answer is reported first, once")
    lines = place.agent.lines[mark:]
    ended = next(i for i, line in enumerate(lines) if line.startswith("announce: ended (interrupted"))
    requested = next(i for i, line in enumerate(lines) if line.endswith(" requested"))
    check(ended < requested, f"{label}: the output is silent before the microphone is requested")
    await until(lambda: calls[-1].outcome == "finished", f"{label}: the audio of the new run ends")
    place.count += 1
    await place.reported(True, f"{label}: its own answer")
    begin = place.heard()[-1][0]
    check(begin == silent, f"{label}: nothing was played while it listened")
    check(await place.player.capture.aread(begin) == audio.scaled(FIRST, 70), f"{label}: its own answer is whole")
    check(bytes(calls[-1].audio) == core.synthetic(60)[: len(calls[-1].audio)], f"{label}: the STT has the agent's frames only")


async def failing(place):
    label = "a speech engine that fails"
    await place.say("broken")
    place.begin()
    await place.run()
    await place.reported(False, label)
    check(place.player.capture.size == place.size, f"{label}: nothing is played")
    await place.whole_answer("the answer after the failure")


async def announce(place, **data):
    await place.hass.services.async_call(
        "assist_satellite", "announce", {"entity_id": place.satellite.entity_id, **data}, blocking=True
    )


async def announcements(place):
    tone = audio.scaled(audio.tone(RATE, 1), 70)
    media = announcer.speech("tone 660 1")
    for label, data, expected in (
        ("announce with a message", {"message": "tone 440 1", "preannounce": False}, [tone]),
        ("announce with a media source", {"media_id": media, "preannounce": False}, [audio.scaled(audio.tone(RATE, 1, 660), 70)]),
        ("announce with Home Assistant's sound before it", {"message": "tone 440 1"}, [None, tone]),
        ("announce with another sound before it", {"message": "tone 440 1", "preannounce_media_id": media},
         [audio.scaled(audio.tone(RATE, 1, 660), 70), tone]),
    ):
        place.begin()
        await announce(place, **data)
        size = place.player.capture.size
        await place.reported(True, label)
        check(size == place.player.capture.size, f"{label}: the action returns after the last sample")
        check(place.satellite.states == ["responding", "idle"], f"{label}: responding, then idle")
        parts = place.heard()
        check(len(parts) == len(expected), f"{label}: {len(parts)} sounds and no cue of the agent")
        ends = [begin for begin, _, _ in parts[1:]] + [size]
        for (begin, *_), end, samples in zip(parts, ends, expected):
            captured = await place.player.capture.aread(begin, end)
            if samples is None:
                check(len(captured) > RATE // 10 and max(captured) > 500, f"{label}: the first sound is audible ({len(captured)} samples)")
            else:
                check(captured == samples, f"{label}: sample for sample ({len(captured)} samples)")

    label = "an announcement that cannot be read"
    place.begin()
    await announce(place, media_id="http://127.0.0.1:1/none.wav", preannounce=False)
    await place.reported(False, label)
    check(place.player.capture.size == place.size, f"{label}: nothing is played")


async def announcement_conflicts(place):
    agent, hass = place.agent, place.hass
    calls = hass.data["opendot_test"]
    tone = audio.scaled(audio.tone(RATE, 1), 70)

    label = "announce during a run"
    call = await core.streaming(hass, agent, label)
    place.begin()
    await announce(place, message="tone 440 1", preannounce=False)
    await place.reported(True, label)
    check(call.outcome != "listening", f"{label}: the run is over ({call.outcome})")
    check(place.satellite.states[-2:] == ["responding", "idle"], f"{label}: responding, then idle")
    await place.exact(tone, label)
    size = len(call.audio)
    await core.quiet(hass, agent, f"after {label}")
    check(len(call.audio) == size, f"{label}: the microphone stays closed")

    label = "announce in the answer"
    await place.say("tone 550 20")
    place.begin()
    await place.run()
    await place.playing(label)
    await announce(place, message="tone 440 1", preannounce=False)
    await place.reported(True, label)
    check(await place.player.capture.aread(place.heard()[-1][0]) == tone, f"{label}: the announcement is whole")

    label = "two announcements at once"
    place.begin()
    first = asyncio.create_task(announce(place, message="tone 440 1", preannounce=False))
    await until(lambda: len(place.heard()) == 1, f"{label}: the first plays")
    try:
        await announce(place, message="tone 880 1", preannounce=False)
    except HomeAssistantError as error:
        check(True, f"{label}: Home Assistant refuses the second ({type(error).__name__})")
    else:
        raise SystemExit(f"FAIL: {label}: the second is accepted")
    await first
    await place.reported(True, label)
    await place.exact(tone, label)

    label = "stop in the announcement"
    place.begin()
    task = asyncio.create_task(announce(place, message="tone 440 20", preannounce=False))
    await place.playing(label)
    await agent.command("stop")
    await place.reported(False, label)
    await task
    await place.silent(label)

    label = "a run in the announcement"
    await place.say("tone 550 1")
    place.begin()
    task = asyncio.create_task(announce(place, message="tone 440 20", preannounce=False))
    await place.playing(label)
    count = len(calls)
    await place.run(40)
    await until(lambda: len(calls) == count + 1 and calls[-1].audio, f"{label}: the STT hears it")
    silent = place.player.capture.size
    await task
    check(reports[place.count :] == [False], f"{label}: the announcement is reported once, as not played")
    place.count += 1
    await place.reported(True, f"{label}: the answer")
    check(place.heard()[-1][0] == silent, f"{label}: nothing was played while it listened")
    check(await place.player.capture.aread(silent) == audio.scaled(FIRST, 70), f"{label}: the answer is whole")


async def reconnection(place, entry):
    label = "entry disabled in the answer"
    await place.say("tone 550 20")
    place.begin()
    await place.run()
    await place.playing(label)
    await place.hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    await place.agent.wait_for(place.mark, "voice: client gone")
    await place.agent.wait_for(place.mark, "announce: ended")
    await place.silent(label)
    mark = place.agent.mark()
    await place.hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await place.agent.wait_for(mark, "voice: client subscribed")
    await until(lambda: place.satellite.state == "idle", f"{label}: the satellite is idle after enabling")
    await place.silent(f"{label}, after enabling", 1)
    check(len(reports) == place.count, f"{label}: the old answer is not reported to the new connection")
    await place.whole_answer("the answer after enabling")


async def restarted(place, make_agent, sources, label):
    await place.say("tone 550 20")
    place.begin()
    await place.run()
    await place.playing(label)
    await place.agent.kill()
    await until(lambda: place.satellite.state == "unavailable", f"{label}: the satellite is unavailable")
    place.agent = make_agent(sources)
    await place.agent.wait_for(0, "voice: client subscribed", 90)
    await until(lambda: place.satellite.state == "idle", f"{label}: the satellite is idle after the restart")
    await core.quiet(place.hass, place.agent, label)
    check(not audio.segments(place.agent.lines), f"{label}: the old answer does not come back")
    check((await place.agent.command("mute off")).startswith("voice: mute off"), f"{label}: the owner unmutes")


async def unapproved(place):
    label = "an answer from a source that is not approved"
    await place.say("tone 550 1")
    place.begin()
    await place.run()
    await place.reported(False, label)
    check(place.player.capture.size == place.size, f"{label}: nothing is played")
    check(place.satellite.states == WHOLE, f"{label}: the satellite still comes to idle")


async def spoken_answer(place, path):
    import flite_answer

    speech = await asyncio.to_thread(flite_answer.samples, path)
    hass = place.hass
    hass.data["opendot_test_recognize"] = lambda audio: flite_answer.QUESTION
    hass.data["opendot_test_replies"] = {flite_answer.REPLY: speech.tobytes()}
    await place.player.level(100)
    runs = core.pipeline_runs(hass)
    place.begin()
    await place.run()
    await place.reported(True, "Flite")
    [run] = core.new_runs(hass, runs)
    stages = [name for name in core.event_names(run) if name not in core.OPTIONAL_STAGES]
    check(stages == core.STAGES, "Assist completes the speech pipeline")
    data = {str(event.type): event.data for event in run.events}
    check(data["stt-end"]["stt_output"]["text"] == flite_answer.QUESTION, "Assist receives the garden question")
    answer = data["intent-end"]["intent_output"]["response"]["speech"]["plain"]["speech"]
    check(answer == data["tts-start"]["tts_input"] == flite_answer.REPLY, "Assist sends the garden answer to TTS")
    check(place.satellite.states == WHOLE, "The satellite completes one response cycle")
    check(len(place.heard()) == 1, "The agent decodes one reply")
    await place.exact(speech, "Flite")
    check(answer not in "".join(core.Agent.log), "The agent log omits the spoken answer")


async def scenario(hass, binary, key_file, key, wrong_key, flite=None):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agents = []
    player = None

    def make_agent(sources=(SPEECH, MEDIA)):
        capture = audio.Capture(directory / f"capture-{len(agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-capture", str(capture.path),
            *(option for source in sources for option in ("--announce-source", source)),
        )
        agents.append(core.Agent(binary, port, str(key_file)))
        if player:
            player.capture = capture
        return agents[-1]

    try:
        watch_reports()
        await core.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        core.Satellite = Satellite
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        features = hass.states.get(satellite.entity_id).attributes["supported_features"]
        check(features == AssistSatelliteEntityFeature.ANNOUNCE, "the satellite can announce and cannot start a conversation")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = satellite.player = announcer.Announcer(hass, entity_id, audio.Capture(directory / "capture-0"))
        await core.quiet_start(hass, agent)
        await agent.command("mute off")
        place = Place(hass, agent, satellite, player)
        if flite:
            await spoken_answer(place, flite)
        else:
            await answers(place)
            await cancelled(place)
            await new_run(place)
            await failing(place)
            await announcements(place)
            await announcement_conflicts(place)
            await reconnection(place, entry)
            await restarted(place, make_agent, (SPEECH, MEDIA), "agent killed in the answer")
            await player.level(70)
            await place.whole_answer("the answer after the restart")
            await restarted(place, make_agent, (MEDIA,), "agent restarted without the speech source")
            await unapproved(place)
    finally:
        for agent in agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(not any(text in log for text in SECRETS), "no address, path, answer or message in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--flite", type=pathlib.Path)
    args = parser.parse_args()
    if args.flite:
        import flite_answer

        core.CONFIGURATION += f"""
conversation:
  intents:
    GardenWeather:
      - "{flite_answer.QUESTION}"
intent_script:
  GardenWeather:
    speech:
      text: "{flite_answer.REPLY}"
"""
    core.run(args.agent, lambda *params: scenario(*params, flite=args.flite))
