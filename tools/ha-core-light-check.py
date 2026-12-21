import argparse
import array
import asyncio
import importlib.util
import pathlib
import struct
import subprocess
import sys

import numpy as np
from homeassistant.components.homeassistant.exposed_entities import async_expose_entity
from homeassistant.const import EVENT_CALL_SERVICE, STATE_ON, STATE_OFF
from homeassistant.core import callback
from homeassistant.helpers import area_registry, device_registry, entity_registry

spec = importlib.util.spec_from_file_location("wired", pathlib.Path(__file__).with_name("ha-core-input-check.py"))
wired = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wired)
core, check, say = wired.core, wired.check, wired.say

LAMP = "light.test_lamp"
LAMPS = ("test_lamp", "other_lamp", "private_lamp")
PAUSE = 12000
REMOTE = "turn on other lamp"
REPLY = "Turned on the light"
STOP_BYTES = 44800
PARTIAL_BYTES = 19200
STT_BYTES_PER_SECOND = 32000
STOP_DELAY = 5.0
SETTLE_SECONDS = 15
PRESS_MS = 100
LIGHTS_ON = "lights on"
LIGHT_ON_CALLS = [
    ("light", "turn_on", ("light.test_lamp",)),
    ("input_boolean", "turn_on", ("input_boolean.test_lamp_power",)),
]


def recordings(word, commands):
    on = commands["lights on"]
    unknown = np.frombuffer(on, dtype="<i2")[::-1].tobytes()
    return [on, *(word + bytes(2 * PAUSE) + audio for audio in (unknown, *commands.values()))]


def configuration():
    helpers = "".join(f"  {name}_power:\n    initial: false\n" for name in LAMPS)
    lights = "".join("""
      - name: NAME
        unique_id: opendot_NAME
        state: "{{ is_state('input_boolean.NAME_power', 'on') }}"
        turn_on:
          - action: input_boolean.turn_on
            target:
              entity_id: input_boolean.NAME_power
        turn_off:
          - action: input_boolean.turn_off
            target:
              entity_id: input_boolean.NAME_power
""".replace("NAME", name) for name in LAMPS)
    return f"\nintent:\ninput_boolean:\n{helpers}template:\n  - light:{lights}"


def score(audio, template):
    signal = np.frombuffer(audio, dtype="<i2").astype(float)
    ref = np.frombuffer(template, dtype="<i2").astype(float)
    size = len(ref)
    if not size or len(signal) < size:
        return 0.0
    n = 1 << (len(signal) + size - 2).bit_length()
    product = np.fft.rfft(signal, n) * np.fft.rfft(ref[::-1], n)
    matches = np.fft.irfft(product, n)[size - 1:len(signal)]
    power = np.concatenate(([0.0], np.cumsum(signal * signal)))
    scale = np.sqrt((power[size:] - power[:-size]) * np.sum(ref * ref))
    return float(np.max(matches / np.maximum(scale, 1.0)))


def recognize(audio, report=True):
    scores = sorted(((score(audio, clip), text) for text, clip in commands.items()), reverse=True)
    (best, text), (other, _) = scores[:2]
    if report:
        say(f"best candidate {text} score={best:.3f} other={other:.3f} samples={len(audio) // 2}")
    return text if best >= 0.8 and best - other > 0.15 else None


async def challenge(place):
    agent = place.agent
    begin = await place.playing("feedback", samples=2 * answers.RATE + len(word) // 2 * 3)
    start = begin + 4 * answers.RATE
    played = await place.player.capture.aread(start, start + 3 * len(word))
    check(played[::3].tobytes() == word, "feedback: captured phrase matches the microphone clip")
    await wired.until_open(agent)
    mark = agent.mark()
    await agent.command(f"say {len(clips)}")
    first, end = await wired.logged(agent, mark, r"input: speaking from frame (\d+) to frame (\d+)")
    check(end - first == len(word) // 2 * wired.chain.FACTOR, "feedback: full phrase scheduled")
    target = end + wired.retained(agent.source)
    async with asyncio.timeout(5):
        while True:
            status = agent.mark()
            await agent.command("status")
            [frame] = await wired.logged(agent, status, r"input: \d+ blocks of .* at frame (\d+)$")
            if frame >= target:
                break
            await asyncio.sleep(min((target - frame) / wired.chain.RATE, 0.5))
    check(not agent.since(mark, "input: closed") and not agent.since(mark, "input: rearming"),
          "feedback: the microphone gate stays open throughout the challenge")
    say(f"feedback frames {first}..{end}, retained through {target}, observed {frame}")
    check(place.player.capture.size < begin + len(replies[REPLY]) and place.satellite.state == "responding",
          "feedback: playback spans the word and microphone retention")
    return mark


def no_reply(place, label):
    check(not place.heard() and place.player.capture.size == place.size, f"{label}: no playback")
    check(len(answers.reports) == place.count, f"{label}: no finished message")


async def interrupt(hass, agent, satellite, lamp):
    calls = hass.data["opendot_test"]
    mark, runs, count = agent.mark(), core.pipeline_runs(hass), len(calls)
    await agent.command("say 3")
    [first] = await wired.logged(agent, mark, r"input: speaking from frame (\d+)")
    await agent.wait_for(mark, 'wake: heard "Okay Nabu"')
    [number] = await wired.logged(agent, mark, r"voice: run (\d+) requested")
    [started] = await wired.logged(agent, mark, r"input: started at frame (\d+)")
    await core.until(lambda: len(calls) == count + 1 and len(calls[-1].audio) >= 12 * core.FRAME_BYTES,
                     "wake gap: audio reaches STT before the interruption")
    call = calls[-1]
    fault = agent.mark()
    await agent.command("status")
    await agent.command("gap")
    [boundary] = await wired.logged(agent, fault, r"input: \d+ blocks of .* at frame (\d+)")
    [closed] = await wired.logged(agent, fault, r"input: closed at frame (\d+), unsynced,")
    check(started <= boundary <= closed, "wake gap: capture precedes loss of sync")
    await wired.cut(hass, agent, satellite, call, fault, number, "wake gap")
    clip = clips[2]
    content = wired.Content()
    content.microphones.say(first, struct.unpack(f"<{len(clip)//2}h", clip))
    _, newest = await content.locate(bytes(call.audio), started, "wake gap")
    speech = first + (len(word) // 2 + PAUSE) * wired.chain.FACTOR
    end = first + len(clip) // 2 * wired.chain.FACTOR
    check(speech <= newest[-1] < end, "wake gap: STT receives part of the command")
    check(newest[-1] < boundary, "wake gap: all received samples precede the interruption")
    [opened] = await wired.logged(agent, fault, r"input: open at frame (\d+)")
    check(opened - closed >= wired.chain.HOLD, "wake gap: full hold before reopening")
    await core.quiet(hass, agent, "wake gap")
    fresh = core.new_runs(hass, runs)
    check(len(fresh) == 1 and "intent-start" not in core.event_names(fresh[0]) and not lamp.states,
          "wake gap: interrupted lights on produces no intent or light change")
    check(len(calls) == count + 1 and not agent.since(fault, "wake: heard") and not agent.since(fault, " requested"),
          "wake gap: no additional wake or run on recovery")


async def enroll(hass, agent, port, key, wrong_key):
    await agent.wait_for(0, "serving")
    await wired.check_profile(agent, agent.source)
    entry = await core.add_device(hass, port, key, wrong_key)
    satellite, _ = await core.check_entities(hass, entry)
    await agent.wait_for(0, "voice: client subscribed")
    area = area_registry.async_get(hass).async_get_or_create("Test Room")
    entities = entity_registry.async_get(hass)
    device = entities.async_get(satellite.entity_id).device_id
    device_registry.async_get(hass).async_update_device(device, area_id=area.id)
    other = area_registry.async_get(hass).async_get_or_create("Other Room")
    for name in LAMPS:
        entity = f"light.{name}"
        location = other if name == "other_lamp" else area
        entities.async_update_entity(entity, area_id=location.id)
        async_expose_entity(hass, "conversation", entity, name != "private_lamp")
    await hass.async_block_till_done()
    check(all(hass.states.is_state(f"light.{name}", STATE_OFF) for name in LAMPS), "all lamps start off")
    await core.quiet_start(hass, agent)
    return entry, satellite, entities


def lamp_states(*test):
    return {"test_lamp": list(test), "other_lamp": [], "private_lamp": []}


class Lamps:
    def __init__(self, hass):
        self.hass = hass
        self.events = {name: core.Satellite(hass, f"light.{name}") for name in LAMPS}
        self.polled = {name: [] for name in LAMPS}
        self.poller = asyncio.create_task(self.poll())

    async def poll(self):
        last = {name: STATE_OFF for name in LAMPS}
        while True:
            for name in LAMPS:
                state = self.hass.states.get(f"light.{name}").state
                if state != last[name]:
                    last[name] = state
                    self.polled[name].append(state)
            await asyncio.sleep(0.01)

    async def stop(self):
        self.poller.cancel()
        await asyncio.gather(self.poller, return_exceptions=True)

    def changes(self, label):
        check(not self.poller.done(), f"{label}: the polling observer is still running")
        seen = {name: observer.states for name, observer in self.events.items()}
        check(seen == self.polled, f"{label}: the event and polling observers agree on every lamp")
        return seen


class Probe:
    def __init__(self, hass):
        self.services = []
        self.recognitions = []
        self.unsubscribe = hass.bus.async_listen(EVENT_CALL_SERVICE, self.serviced)

    @callback
    def serviced(self, event):
        domain = event.data["domain"]
        if domain in ("light", "input_boolean"):
            targets = event.data["service_data"].get("entity_id", ())
            entities = (targets,) if isinstance(targets, str) else tuple(targets)
            self.services.append((domain, event.data["service"], entities))

    def recognize(self, audio):
        text = recognize(audio)
        self.recognitions.append(text)
        return text

    def stop(self):
        self.unsubscribe()


def ended(hass, runs):
    return any("run-end" in core.event_names(run) for run in core.new_runs(hass, runs))


async def settle(hass, call, runs, probe, known, label):
    await core.until(lambda: call.outcome != "listening", f"{label}: the STT call ends", SETTLE_SECONDS)
    if call.outcome == "finished":
        await core.until(lambda: len(probe.recognitions) > known,
                         f"{label}: the recognizer returns after the STT finished", SETTLE_SECONDS)
    await core.until(lambda: ended(hass, runs), f"{label}: the pipeline run ends", SETTLE_SECONDS)


async def endpoint(call, first, started, pressed, sent, hold, lose, label):
    clip = clips[2]
    content = wired.Content()
    content.microphones.say(first, struct.unpack(f"<{len(clip) // 2}h", clip))
    content.microphones.presses.append((pressed, wired.chain.OPEN))
    _, newest = await content.locate(bytes(call.audio), started, label)
    speech = first + (len(word) // 2 + PAUSE) * wired.chain.FACTOR
    end = first + len(clip) // 2 * wired.chain.FACTOR
    last = newest[-1]
    check(hold <= len(call.audio) <= sent, f"{label}: the STT has {len(call.audio)} bytes, at most the {sent} the agent sent")
    check(last < pressed, f"{label}: the last STT sample precedes the simulated press")
    if not lose:
        return
    if hold == STOP_BYTES:
        check(last >= end, f"{label}: the last STT sample is at or beyond the end of the command clip")
    else:
        check(speech <= last < end, f"{label}: the last STT sample is at or after the command clip start and before its end")


async def start_turn(hass, agent, number):
    await wired.until_open(agent)
    await asyncio.sleep(2)
    count, runs, mark = len(hass.data["opendot_test"]), core.pipeline_runs(hass), agent.mark()
    await agent.command(f"say {number}")
    [first] = await wired.logged(agent, mark, r"input: speaking from frame (\d+)")
    await agent.wait_for(mark, 'wake: heard "Okay Nabu"')
    [run] = await wired.logged(agent, mark, r"voice: run (\d+) requested")
    [started] = await wired.logged(agent, mark, r"input: started at frame (\d+)")
    return count, runs, mark, run, first, started


async def control(hass, agent, satellite, lamps, number, text, state, expected):
    label = f"control {text}"
    calls = hass.data["opendot_test"]
    hass.data["opendot_test_delay"] = 0
    count, runs, mark, *_ = await start_turn(hass, agent, number)
    await agent.wait_for(mark, " event run-end")
    await core.until(lambda: satellite.state == "idle", f"{label}: the satellite returns to idle")
    fresh = core.new_runs(hass, runs)
    check(len(fresh) == 1 and len(calls) == count + 1 and calls[-1].outcome == "finished",
          f"{label}: one Assist run with one completed STT call")
    data = {str(event.type): event.data for event in fresh[0].events}
    check(data["stt-end"]["stt_output"]["text"] == text, f"{label}: the transcript matches")
    check(data["intent-end"]["intent_output"]["response"]["response_type"] == "action_done",
          f"{label}: Home Assistant accepts the intent")
    await core.until(lambda: hass.states.is_state(LAMP, state), f"{label}: the test lamp turns {state}")
    await core.quiet(hass, agent, label)
    check(lamps.changes(label) == expected, f"{label}: only the test lamp changed")


async def unmute(agent):
    mark = agent.mark()
    await agent.command("release")
    await wired.logged(agent, mark, r"released at frame (\d+)")
    await wired.logged(agent, mark, r"input: open at frame (\d+)")


async def interrupted(hass, agent, proxy, lamps, probe, lose, cancel, hold):
    seconds = f"{hold / STT_BYTES_PER_SECOND:.1f} s"
    label = f"lost stop {seconds}" if lose else "delivered stop"
    whole = hold == STOP_BYTES
    calls = hass.data["opendot_test"]
    hass.data["opendot_test_delay"] = STOP_DELAY
    lit = len(lamps.changes(label)["test_lamp"])
    serviced, recognized = len(probe.services), len(probe.recognitions)
    count, runs, mark, run, first, started = await start_turn(hass, agent, 3)
    await core.until(lambda: len(calls) == count + 1 and len(calls[-1].audio) >= hold,
                     f"{label}: audio reaches {seconds} at the test STT")
    call = calls[-1]
    check(recognize(bytes(call.audio[:hold]), report=False) == (LIGHTS_ON if whole else None),
          f"{label}: the test recognizer {'matches lights on' if whole else 'matches no command'} on the first {seconds} at the STT before the mute")
    action = agent.mark()
    if lose:
        proxy.flowing.clear()
    try:
        answer = await agent.command(f"press {PRESS_MS}")
        check(not answer.startswith("voice: refused"), f"{label}: the local mute is accepted")
        [pressed, _] = await wired.logged(agent, action, r"pressed at frame (\d+), reported at frame (\d+)")
        await core.until(lambda: wired.aborts.abort_line(agent.lines, action, run),
                         f"{label}: the agent aborts the run for the mute")
        if lose:
            async with asyncio.timeout(2):
                while " draining, " not in await agent.command("status"):
                    await asyncio.sleep(0.01)
            check(call.outcome == "listening", f"{label}: Core is still listening, the stop did not arrive")
            accepted, cut = proxy.accepted, agent.mark()
            proxy.cut()
    finally:
        proxy.flowing.set()
    if lose:
        await agent.wait_for(cut, "client subscribed", 90)
        check("voice: mute on" in await agent.command("status"), f"{label}: the mute survives the reconnection")
    await settle(hass, call, runs, probe, recognized, label)
    sent = wired.aborts.frames_sent(wired.aborts.abort_line(agent.lines, action, run)) * core.FRAME_BYTES
    await core.quiet(hass, agent, label)
    check("voice: mute on" in await agent.command("status"), f"{label}: the mute is kept")
    fresh = core.new_runs(hass, runs)
    check(len(fresh) == 1 and "stt-start" in core.event_names(fresh[0]),
          f"{label}: one Assist run reached speech recognition")
    names = core.event_names(fresh[0])
    starts = names.count("intent-start")
    executed = starts > 0
    check(len(calls) == count + 1, f"{label}: exactly one STT call")
    check(len(agent.since(mark, "wake: heard")) == 1 and len(agent.since(mark, " requested")) == 1,
          f"{label}: no second wake or run")
    if lose:
        seen = [line for line in agent.lines[cut:] if "client gone" in line or "client subscribed" in line]
        check(len(seen) == 2 and "client gone" in seen[0] and "client subscribed" in seen[1]
              and proxy.accepted == accepted + 1, f"{label}: one fresh subscription over one new connection")
    changed = lamps.changes(label)
    check(not changed["other_lamp"] and not changed["private_lamp"],
          f"{label}: the other room and the unexposed lamp never change")
    acted = changed["test_lamp"][lit:]
    check(acted == ([STATE_ON] if executed else []),
          f"{label}: the test lamp turns on exactly when intent processing started")
    if cancel:
        check(call.outcome == "CancelledError" and "stt-end" not in names and not executed,
              f"{label}: the STT call is cancelled without stt-end, an intent or a lamp action")
    else:
        check(call.outcome in ("CancelledError", "finished"), f"{label}: known STT call outcome")
        say(f"note: {label}: STT call={call.outcome}, intent processing started={executed}, test lamp changes={acted}")
    texts = probe.recognitions[recognized:]
    made = probe.services[serviced:]
    understood = texts == [LIGHTS_ON]
    check(texts == ([LIGHTS_ON if whole else None] if call.outcome == "finished" else []),
          f"{label}: the recognizer is not called unless the STT call finished, then once, returning {LIGHTS_ON if whole else 'no text'}")
    check(("stt-end" in names) == understood and ("error" in names) == (texts == [None]),
          f"{label}: the pipeline verdict follows the recognizer result")
    check(starts == int(understood) and made == (LIGHT_ON_CALLS if understood else []),
          f"{label}: intent starts and light service calls match the recognizer result, with no duplicate or unrelated call")
    await endpoint(call, first, started, pressed, sent, hold, lose, label)


async def lost_stop(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    proxy = wired.load("ha-core-stall-check").Proxy(port)
    agent = core.Agent(binary, port, str(key_file))
    lamps = None
    probe = None
    try:
        probe = Probe(hass)
        hass.data["opendot_test_recognize"] = probe.recognize
        await core.add_speech(hass)
        _, satellite, _ = await enroll(hass, agent, proxy.port, key, wrong_key)
        lamps = Lamps(hass)
        await control(hass, agent, satellite, lamps, 3, "lights on", STATE_ON, lamp_states(STATE_ON))
        await control(hass, agent, satellite, lamps, 4, "lights off", STATE_OFF, lamp_states(STATE_ON, STATE_OFF))
        await interrupted(hass, agent, proxy, lamps, probe, lose=False, cancel=True, hold=STOP_BYTES)
        for hold in (PARTIAL_BYTES, STOP_BYTES):
            await unmute(agent)
            await interrupted(hass, agent, proxy, lamps, probe, lose=True, cancel=args.lost_stop == "cancel", hold=hold)
    finally:
        proxy.flowing.set()
        try:
            if lamps:
                await lamps.stop()
        finally:
            try:
                if probe:
                    probe.stop()
            finally:
                await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent log")


async def scenario(hass, binary, key_file, key, wrong_key, external=None):
    port = core.free_port() if external is None else external.port
    observer = core.Satellite
    if args.answers:
        answers.watch_reports()
        hass.data["opendot_test_replies"] = replies
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        core.Satellite = answers.Satellite
    agent = core.Agent(binary, port, str(key_file)) if external is None else external
    try:
        hass.data["opendot_test_recognize"] = recognize
        await core.add_speech(hass)
        entry, satellite, entities = await enroll(hass, agent, port, key, wrong_key)
        if args.answers:
            items = entity_registry.async_entries_for_config_entry(entities, entry.entry_id)
            [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
            player = satellite.player = answers.announcer.Announcer(hass, entity_id, capture)
            await player.level(100)
            place = answers.Place(hass, agent, satellite, player)
            place.begin()
        lamp, remote, private = (observer(hass, f"light.{name}") for name in LAMPS)
        calls = hass.data["opendot_test"]
        await wired.until_open(agent)
        await asyncio.sleep(2)
        mark = agent.mark()
        await agent.command("say 1")
        await agent.wait_for(mark, "input: speaking from frame")
        await asyncio.sleep(3)
        check(not agent.since(mark, "wake: heard") and not calls and not core.pipeline_runs(hass),
              "the command without a wake phrase starts nothing")
        check(not lamp.states, "the lamp stays off without a wake phrase")
        if args.answers:
            no_reply(place, "no wake phrase")
        if external is None and args.gap:
            await interrupt(hass, agent, satellite, lamp)
        for number, text in enumerate((None, *commands), 2):
            await wired.until_open(agent)
            await asyncio.sleep(2)
            mark, runs = agent.mark(), core.pipeline_runs(hass)
            previous = len(calls)
            if args.answers:
                place.begin()
            if text == REMOTE:
                check(not remote.states, "local commands leave the other room unchanged")
            await agent.command(f"say {number}")
            [first] = await wired.logged(agent, mark, r"input: speaking from frame (\d+)")
            await agent.wait_for(mark, 'wake: heard "Okay Nabu"')
            [started] = await wired.logged(agent, mark, r"input: started at frame (\d+)")
            await agent.wait_for(mark, " event run-end")
            if args.feedback and text == REMOTE:
                overlap = await challenge(place)
            await core.until(lambda: satellite.state == "idle", "satellite returns to idle")
            fresh = core.new_runs(hass, runs)
            check(len(fresh) == 1, "one Assist run")
            data = {str(event.type): event.data for event in fresh[0].events}
            say("stages", list(data))
            check(len(calls) == previous + 1 and calls[-1].outcome == "finished", "one completed STT call")
            clip = clips[number - 1]
            content = wired.Content()
            content.microphones.say(first, struct.unpack(f"<{len(clip)//2}h", clip))
            _, newest = await content.locate(bytes(calls[-1].audio), started, "command")
            word_end = first + len(word) // 2 * wired.chain.FACTOR
            check(started >= word_end, "the wake phrase ends before capture starts")
            check(newest[0] < word_end + PAUSE * wired.chain.FACTOR and
                  newest[-1] >= first + len(clip) // 2 * wired.chain.FACTOR,
                  "the received audio spans the command")
            if text is None:
                check("error" in data and "intent-start" not in data, "unrecognized audio stops before intent")
                check(not lamp.states, "unrecognized audio leaves the lamp off")
                if args.answers:
                    no_reply(place, "unrecognized command")
                continue
            check([name for name in core.event_names(fresh[0]) if name not in core.OPTIONAL_STAGES] == core.STAGES,
                  "complete pipeline from speech to response")
            check(data["stt-end"]["stt_output"]["text"] == text, "transcript matches the command")
            answer = data["intent-end"]["intent_output"]["response"]
            say("intent", answer["response_type"])
            check(answer["response_type"] == "action_done", "Home Assistant accepts the intent")
            distant = text == REMOTE
            state = "on" if distant else text.split()[-1]
            target = "light.other_lamp" if distant else LAMP
            await core.until(lambda: hass.states.is_state(target, state), f"{target} turns {state}")
            if args.answers:
                phrase = REPLY if distant else f"Turned {state} the lights"
                say("response", answer["speech"]["plain"]["speech"])
                check(answer["speech"]["plain"]["speech"] == data["tts-start"]["tts_input"] == phrase,
                      f"{text}: Assist supplies the correct text")
                await place.reported(True, text)
                check(satellite.states == answers.WHOLE, f"{text}: one complete satellite cycle")
                check(len(place.heard()) == 1, f"{text}: one reply")
                await place.exact(array.array("h", replies[phrase] if distant else chime), text)
                if args.feedback and distant:
                    await asyncio.sleep(2)
                    check(not any(agent.since(overlap, token) for token in ("wake: heard", "input: started", " requested")),
                          "feedback: no detection, capture or request during or after the reply")
                    check(len(calls) == previous + 1 and len(core.new_runs(hass, runs)) == 1,
                          "feedback: no extra transcription or pipeline")
                    check(lamp.states == [STATE_ON] and remote.states == [STATE_ON],
                          "feedback: both exposed lamps stay on")
        if args.answers:
            check(answers.reports == [True, True, True], "only successful commands report playback")
            check(remote.states == [STATE_ON], "the remote lamp turns on once")
        else:
            check(not remote.states, "the lamp in the other room never changes")
        check(not private.states, "the unexposed lamp never changes")
        check(lamp.states == [STATE_ON, STATE_OFF], "exactly one on and one off transition")
    finally:
        await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path)
    parser.add_argument("--source", choices=wired.CLOCKS, default="simulated-ul9")
    parser.add_argument("--gap", action="store_true")
    parser.add_argument("--answers", action="store_true")
    parser.add_argument("--feedback", action="store_true")
    parser.add_argument("--lost-stop", choices=("record", "cancel"))
    args = parser.parse_args()
    args.answers = args.answers or args.feedback
    if args.lost_stop and (args.gap or args.answers):
        parser.error("--lost-stop excludes --gap, --answers and --feedback")
    word = (args.recordings / "word.pcm").read_bytes()
    commands = {f"lights {name}": (args.recordings / f"{name}.pcm").read_bytes() for name in ("on", "off")}
    core.Agent.source = args.source
    core.Agent.options = ["--wake-word", args.model]
    if args.answers:
        sys.modules["ha_core_check"] = core
        answers = wired.load("ha-core-answer-check")
        from homeassistant.components.assist_pipeline.const import ACKNOWLEDGE_PATH

        commands[REMOTE] = (args.recordings / "remote.pcm").read_bytes()
        replies = {REPLY: (args.recordings / "spoken.pcm").read_bytes()}
        chime = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", str(ACKNOWLEDGE_PATH), "-ar", "48000", "-ac", "1", "-f", "s16le", "-"
        ], timeout=10)
        if any(len(clip) % 2 or not any(clip) for clip in (chime, replies[REPLY])) or chime == replies[REPLY]:
            parser.error("expected a distinct non-silent S16_LE reply")
        if args.feedback:
            commands = {"lights on": commands["lights on"], REMOTE: commands[REMOTE], "lights off": commands["lights off"]}
            phrase = np.frombuffer(word, dtype="<i2").repeat(3).tobytes()
            replies[REPLY] = bytes(4 * answers.RATE) + phrase + bytes(4 * answers.RATE) + replies[REPLY]
        capture = answers.audio.Capture("/tmp/light-output")
        core.Agent.options += [
            "--output", "simulated", "--announce-capture", str(capture.path),
            "--announce-source", answers.SPEECH, "--announce-source", answers.MEDIA,
        ]
    clips = recordings(word, commands)
    if args.feedback:
        clips.append(word)
    for i, audio in enumerate(clips):
        path = pathlib.Path(f"/tmp/light-{i}.pcm")
        path.write_bytes(audio)
        core.Agent.options += ["--simulated-speech", str(path)]
    core.CONFIGURATION += configuration()
    core.run(args.agent, scenario if args.lost_stop is None else lost_stop)
