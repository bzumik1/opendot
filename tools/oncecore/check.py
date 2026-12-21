import asyncio
import importlib.util
import os
import pathlib
import shutil
import sys

from homeassistant.components.homeassistant.exposed_entities import async_expose_entity

Path = pathlib.Path
sys.path.insert(0, "/tools")
spec = importlib.util.spec_from_file_location("core", "/tools/ha-core-check.py")
core = importlib.util.module_from_spec(spec)
spec.loader.exec_module(core)
core.CONFIGURATION += """
intent:
input_boolean:
  lamp_power:
    initial: false
template:
  - light:
      - name: Test Lamp
        unique_id: opendot_test_lamp
        state: "{{ is_state('input_boolean.lamp_power', 'on') }}"
        turn_on:
          - action: input_boolean.turn_on
            target:
              entity_id: input_boolean.lamp_power
        turn_off:
          - action: input_boolean.turn_off
            target:
              entity_id: input_boolean.lamp_power
"""
lamp = "light.test_lamp"
command = "turn on test lamp"


def require(condition, label):
    if not condition:
        raise RuntimeError(label)
    print("verified", label, flush=True)


async def scenario(hass, binary, key_file, key, wrong_key):
    require(core.__version__ == "2026.12.2", "version")
    await core.add_speech(hass)
    from custom_components.opendot_test.tts import TestTextToSpeech

    replies = []
    original = TestTextToSpeech.async_get_tts_audio

    async def record(self, message, language, options):
        result = await original(self, message, language, options)
        if result[0] == "wav" and len(result[1]) > 44:
            replies.append(message)
        return result

    TestTextToSpeech.async_get_tts_audio = record
    async_expose_entity(hass, "conversation", lamp, True)
    calls = hass.data["opendot_test"]
    expected = core.synthetic(63)[:64000]
    hass.data["opendot_test_recognize"] = lambda audio: command if audio == expected else None
    work = key_file.parent
    key_file.rename(work / "api.key")
    shutil.copy(binary, work / "opendot-agent-ul9")
    from homeassistant.helpers import device_registry as dr
    from homeassistant.helpers import entity_registry as er

    clock = asyncio.get_running_loop().time

    def timing(label, start):
        elapsed = clock() - start
        print(f"seconds {label} {elapsed:.3f}", flush=True)
        return elapsed

    async def start_plain():
        proc = await asyncio.create_subprocess_exec(
            binary, "serve", "--listen", "127.0.0.1:1234", "--mac", core.MAC,
            "--name", "dot-5", "--encryption-key-file", "./api.key",
            cwd=work, stderr=asyncio.subprocess.PIPE)
        try:
            async with asyncio.timeout(5):
                while line := await proc.stderr.readline():
                    if b"serving the ESPHome native API as dot-5 " in line:
                        return proc
                raise RuntimeError("startup")
        except BaseException:
            await stop(proc)
            raise

    async def stop(proc):
        if proc is not None and proc.returncode is None:
            proc.terminate()
            try:
                async with asyncio.timeout(5):
                    await proc.wait()
            except TimeoutError:
                proc.kill()
                await proc.wait()
                raise

    def entities():
        return er.async_entries_for_config_entry(er.async_get(hass), entry.entry_id)

    def identity():
        entries = hass.config_entries.async_entries("esphome")
        device, = dr.async_entries_for_config_entry(dr.async_get(hass), entry.entry_id)
        rows = entities()
        require(entries == [entry] and entries[0] is entry and entry.state is core.ConfigEntryState.LOADED
                and all(row.device_id == device.id for row in rows)
                and len(rows) == len({row.unique_id for row in rows})
                and er.async_get(hass).async_get(uptime).id == uptime_id, "unique")
        return device.id

    def available():
        state = hass.states.get(uptime)
        return state and state.state.replace(".", "").isdigit()

    plain = child = None
    try:
        plain = await start_plain()
        entry = await core.add_device(hass, 1234, key, wrong_key)
        require(entry.state is core.ConfigEntryState.LOADED, "noise")
        await core.until(lambda: len(entities()) > 0, "sensor")
        await hass.async_block_till_done()
        sensor, = entities()
        uptime, uptime_id = sensor.entity_id, sensor.id
        require(sensor.unique_id.removeprefix(core.MAC).strip("-/") == "0/sensor/Uptime", "sensor")
        await core.until(available, "initial")
        device_id = identity()
        child = await asyncio.create_subprocess_exec("/fixture/check", "occupied", cwd=work)
        async with asyncio.timeout(10):
            require(await child.wait() == 0 and plain.returncode is None and available()
                    and not (work / "bound").exists(), "occupied")
        await stop(plain)
        require(plain.returncode == 0, "clean")
        await core.until(lambda: hass.states.is_state(uptime, "unavailable"), "offline")
        start = clock()
        child = await asyncio.create_subprocess_exec("/fixture/check", "normal", cwd=work)
        await core.until(lambda: (work / "bound").exists(), "bound", 5)
        timing("bind", start)
        await core.until(lambda: (work / "subscribed").exists() or child.returncode is not None,
                         "subscription", 61)
        require((work / "subscribed").exists() and timing("subscribe", start) < 60, "subscription")
        satellite, active_sensor = await core.check_entities(hass, entry)
        require(active_sensor == uptime and identity() == device_id and len(entities()) == len(core.ENTITIES),
                "expanded")
        await core.until(lambda: (work / "subscribed").exists() and satellite.state == "idle", "idle")
        satellite.states.clear()
        light = core.Satellite(hass, lamp)
        await asyncio.sleep(2)
        require(not calls and not replies and not core.pipeline_runs(hass) and not satellite.states
                and light.state == "off" and not (work / "opened").exists()
                and "Speak now." not in (work / "diag").read_text(), "quiet")
        require(timing("tap", start) < 60, "deadline")
        (work / "tap").touch()
        async with asyncio.timeout(45):
            result = await child.wait()
        require(result == 0, "supervisor")
        require((work / "diag").read_text().count("Speak now.") == 1, "cue")
        frames = int((work / "frames").read_text())
        require(len(calls) == 1 and calls[0].outcome == "finished" and calls[0].worker == "returned"
                and calls[0].audio == expected and frames >= 63, "audio")
        print("frames", frames, flush=True)
        run, = core.pipeline_runs(hass)
        require([name for name in core.event_names(run) if name not in core.OPTIONAL_STAGES] == core.STAGES, "stages")
        data = {str(event.type): event.data for event in run.events}
        answer = data["intent-end"]["intent_output"]["response"]
        require(data["stt-end"]["stt_output"]["text"] == command and answer["response_type"] == "action_done"
                and light.states == ["on"] and light.state == "on", "intent")
        require(replies == [answer["speech"]["plain"]["speech"]] and replies[0], "tts")
        require(satellite.states[:4] == ["listening", "processing", "responding", "idle"], "idle")
        timing("actionexit", start)
        await core.until(lambda: hass.states.is_state(uptime, "unavailable")
                         and hass.states.is_state(satellite.entity_id, "unavailable"), "disconnected")
        restart = clock()
        plain = await start_plain()
        await core.until(available, "restored", 90)
        timing("uptime", restart)
        await hass.async_block_till_done()
        await asyncio.sleep(2)
        rows = entities()
        print("entities restored", len(rows), flush=True)
        state = hass.states.get(satellite.entity_id)
        print("satellite", "absent" if state is None else
              "unavailable" if state.state == "unavailable" else "available", flush=True)
        require(identity() == device_id and available() and plain.returncode is None
                and state is None and len(rows) == 1 and rows[0].id == uptime_id, "restored")
        require(len(calls) == len(replies) == len(core.pipeline_runs(hass)) == 1
                and light.states == ["on"], "single")
        await stop(plain)
        require(plain.returncode == 0, "clean")
    finally:
        await stop(child)
        await stop(plain)
        (work / "api.key").unlink(missing_ok=True)
        TestTextToSpeech.async_get_tts_audio = original


if os.getcwd() != "/tmp" or os.nice(0) != 19:
    raise RuntimeError("isolation")
core.run("/fixture/agent", scenario)
print("passed", flush=True)
