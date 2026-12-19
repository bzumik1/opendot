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
from homeassistant.const import STATE_ON, STATE_OFF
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


def recognize(audio):
    scores = sorted(((score(audio, clip), text) for text, clip in commands.items()), reverse=True)
    (best, text), (other, _) = scores[:2]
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
    target = end + wired.chain.retained(wired.chain.ASSUMED_LATENCY_MS)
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
    args = parser.parse_args()
    args.answers = args.answers or args.feedback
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
    core.run(args.agent, scenario)
