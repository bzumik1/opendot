import argparse
import asyncio
import importlib.util
import pathlib
import struct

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
    (best, text), (other, _) = scores
    say(f"best candidate {text} score={best:.3f} other={other:.3f} samples={len(audio) // 2}")
    return text if best >= 0.8 and best - other > 0.15 else None


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    agent = core.Agent(binary, port, str(key_file))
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
        lamp, remote, private = (core.Satellite(hass, f"light.{name}") for name in LAMPS)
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
        for number, text in enumerate((None, *commands), 2):
            await wired.until_open(agent)
            await asyncio.sleep(2)
            mark, runs = agent.mark(), core.pipeline_runs(hass)
            previous = len(calls)
            await agent.command(f"say {number}")
            [first] = await wired.logged(agent, mark, r"input: speaking from frame (\d+)")
            await agent.wait_for(mark, 'wake: heard "Okay Nabu"')
            [started] = await wired.logged(agent, mark, r"input: started at frame (\d+)")
            await agent.wait_for(mark, " event run-end")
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
                continue
            check([name for name in core.event_names(fresh[0]) if name not in core.OPTIONAL_STAGES] == core.STAGES,
                  "complete pipeline from speech to response")
            check(data["stt-end"]["stt_output"]["text"] == text, "transcript matches the command")
            answer = data["intent-end"]["intent_output"]["response"]
            say("intent", answer["response_type"])
            check(answer["response_type"] == "action_done", "Home Assistant accepts the intent")
            state = text.split()[-1]
            await core.until(lambda: hass.states.is_state(LAMP, state), f"test lamp turns {state}")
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
    args = parser.parse_args()
    word = (args.recordings / "word.pcm").read_bytes()
    commands = {f"lights {name}": (args.recordings / f"{name}.pcm").read_bytes() for name in ("on", "off")}
    core.Agent.source = args.source
    core.Agent.options = ["--wake-word", args.model]
    on = commands["lights on"]
    unknown = np.frombuffer(on, dtype="<i2")[::-1].tobytes()
    clips = [on, *(word + bytes(2 * PAUSE) + audio for audio in (unknown, *commands.values()))]
    for i, audio in enumerate(clips):
        path = pathlib.Path(f"/tmp/light-{i}.pcm")
        path.write_bytes(audio)
        core.Agent.options += ["--simulated-speech", str(path)]
    core.CONFIGURATION += configuration()
    core.run(args.agent, scenario)
