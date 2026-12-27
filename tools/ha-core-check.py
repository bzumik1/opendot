import argparse
import asyncio
import base64
import importlib.util
import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile

from aioesphomeapi import APIClient
from homeassistant import bootstrap, runner
from homeassistant.components import assist_pipeline
from homeassistant.components.assist_pipeline.pipeline import (
    KEY_ASSIST_PIPELINE,
    async_create_default_pipeline,
)
from homeassistant.config_entries import ConfigEntryDisabler, ConfigEntryState
from homeassistant.const import __version__
from homeassistant.core import callback
from homeassistant.helpers import entity_registry
from homeassistant.helpers.event import async_track_state_change_event

spec = importlib.util.spec_from_file_location("frame_pace", pathlib.Path(__file__).with_name("frame_pace.py"))
pace = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pace)
if "check_run" not in sys.modules:
    run_spec = importlib.util.spec_from_file_location("check_run", pathlib.Path(__file__).with_name("check_run.py"))
    sys.modules["check_run"] = importlib.util.module_from_spec(run_spec)
    run_spec.loader.exec_module(sys.modules["check_run"])
check_run = sys.modules["check_run"]
say = check_run.say

MAC = "02:00:00:00:00:01"
TRANSCRIPT = "what time is it"
FRAME_BYTES = 1024
CHUNK_BYTES = 320
QUIET_SECONDS = 2
FRAMES = 95
LONG = 900
STAGES = ["run-start", "stt-start", "stt-end", "intent-start", "intent-end", "tts-start", "tts-end", "run-end"]
OPTIONAL_STAGES = ("stt-vad-start", "stt-vad-end", "intent-progress")
NOTICE = "0/text_sensor/Voice notice"
CANCELLED = "The last request was cancelled, check its result"
ENTITIES = {
    NOTICE,
    "0/sensor/Uptime",
    "assist_satellite",
    "pipeline",
    "pipeline_2",
    "vad_sensitivity",
    "wake_word",
    "wake_word_2",
}
WAKE_WORD_STATES = {"wake_word": "unavailable", "wake_word_2": "unavailable"}
PLAYER_ENTITIES = {
    "0/media_player/Announcer",
    "0/binary_sensor/Output problem",
    "0/text_sensor/Announcement notice",
}
CONFIGURATION = """\
homeassistant:
  name: OpenDot test
  time_zone: UTC
  unit_system: metric
  country: CZ
  language: en
  internal_url: http://127.0.0.1:8123
http:
  server_host: 127.0.0.1
assist_pipeline:
logger:
  default: warning
  logs:
    homeassistant.components.esphome: debug
    homeassistant.components.assist_pipeline: debug
"""

checks = 0


def check(condition, message):
    global checks
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    checks += 1
    say(f"ok: {message}")


def synthetic(frames):
    state = 1
    samples = []
    for _ in range(frames * FRAME_BYTES // 2):
        state = (state * 1664525 + 1013904223) % 2**32
        samples.append((state - 2**32 if state >= 2**31 else state) >> 19)
    return struct.pack(f"<{len(samples)}h", *samples)


async def until(condition, message, seconds=20):
    try:
        async with asyncio.timeout(seconds):
            while not condition():
                await asyncio.sleep(0.01)
    except TimeoutError:
        raise SystemExit(f"FAIL: timeout: {message}") from None
    check(True, message)


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Agent:
    log = []
    source = "synthetic"
    options = ()

    def __init__(self, binary, port, key_file):
        self.lines = []
        self.process = check_run.Process(
            [binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC,
             "--encryption-key-file", key_file, "--voice", self.source, *self.options],
            self.heard,
            stdin=subprocess.PIPE,
        )

    def heard(self, line):
        self.log.append(line)
        self.lines.append(line.strip())

    def mark(self):
        return len(self.lines)

    def since(self, mark, text):
        return [line for line in self.lines[mark:] if text in line]

    async def wait_for(self, mark, text, seconds=20):
        await until(lambda: self.since(mark, text), f"agent reports '{text}'", seconds)
        return self.since(mark, text)[0]

    async def command(self, line):
        mark = self.mark()
        self.process.send(line)
        async with asyncio.timeout(10):
            while True:
                for answer in self.lines[mark:]:
                    if answer.startswith(("voice: mute ", "voice: refused")):
                        return answer
                await asyncio.sleep(0.005)

    async def kill(self):
        await asyncio.to_thread(self.process.stop)


class Satellite:
    def __init__(self, hass, entity_id):
        self.hass = hass
        self.entity_id = entity_id
        self.states = []
        async_track_state_change_event(hass, entity_id, self.changed)

    @callback
    def changed(self, event):
        new = event.data["new_state"]
        if new and (not self.states or self.states[-1] != new.state):
            self.states.append(new.state)

    @property
    def state(self):
        return self.hass.states.get(self.entity_id).state


def pipeline_runs(hass):
    debug = hass.data[KEY_ASSIST_PIPELINE].pipeline_debug
    return [run for runs in debug.values() for run in runs.values()]


def new_runs(hass, known):
    return [run for run in pipeline_runs(hass) if not any(run is old for old in known)]


def event_names(run):
    return [str(event.type) for event in run.events]


async def add_speech(hass):
    result = await hass.config_entries.flow.async_init("opendot_test", context={"source": "user"})
    check(result["type"] == "create_entry", "the test STT and TTS engines are set up")
    await hass.async_block_till_done()
    pipeline = await async_create_default_pipeline(
        hass, "stt.opendot_test_stt", "tts.opendot_test_tts", "OpenDot test"
    )
    check(pipeline is not None, "Home Assistant creates an Assist pipeline with them")
    hass.data[KEY_ASSIST_PIPELINE].pipeline_store.async_set_preferred_item(pipeline.id)
    check(
        assist_pipeline.async_get_pipeline(hass).conversation_engine == "conversation.home_assistant",
        "the pipeline uses Home Assistant's own conversation agent",
    )


async def add_device(hass, port, key, wrong_key):
    flow = hass.config_entries.flow
    result = await flow.async_init(
        "esphome", context={"source": "user"}, data={"host": "127.0.0.1", "port": port}
    )
    check(result.get("step_id") == "encryption_key", "the ESPHome config flow asks for the encryption key")
    result = await flow.async_configure(result["flow_id"], {"noise_psk": wrong_key})
    check(
        result.get("step_id") == "encryption_key" and result["errors"] == {"base": "invalid_psk"},
        "the config flow refuses a wrong key",
    )
    check(not hass.config_entries.async_entries("esphome"), "a wrong key adds no device")
    result = await flow.async_configure(result["flow_id"], {"noise_psk": key})
    check(result["type"] == "create_entry", "the right key adds the device")
    entry = result["result"]
    await until(lambda: entry.state is ConfigEntryState.LOADED, "the ESPHome entry is loaded")
    return entry


async def notice(hass, expected, label):
    entity = hass.data["opendot_test_notice"]
    await until(lambda: hass.states.is_state(entity, expected), f"{label}: Voice notice is {expected}")


def wake_word_select(hass, entry):
    items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
    [entity_id] = [item.entity_id for item in items if item.unique_id.endswith("-wake_word")]
    return entity_id


async def check_entities(hass, entry):
    registry = entity_registry.async_get(hass)

    def entities():
        return {
            item.entity_id: item
            for item in entity_registry.async_entries_for_config_entry(registry, entry.entry_id)
        }

    def ready():
        return any(item.domain == "assist_satellite" for item in entities().values())

    await until(ready, "Home Assistant creates an Assist satellite entity")
    await hass.async_block_till_done()
    found = entities()
    for entity_id, item in sorted(found.items()):
        state = hass.states.get(entity_id)
        say(f"  entity: {entity_id} = {state.state if state else item.disabled_by} ({item.unique_id})")
    kinds = {item.unique_id.removeprefix(MAC).strip("-/"): entity_id for entity_id, item in found.items()}
    check(kinds.keys() == ENTITIES, f"the entities are exactly {', '.join(sorted(ENTITIES))}")
    await until(
        lambda: all(hass.states.is_state(kinds[name], state) for name, state in WAKE_WORD_STATES.items()),
        f"the wake word selects are {', '.join(WAKE_WORD_STATES.values())}",
    )
    check(found[kinds[NOTICE]].entity_category == "diagnostic", "Voice notice is a diagnostic")
    hass.data["opendot_test_notice"] = kinds[NOTICE]
    await notice(hass, "none", "first subscription")
    uptime = kinds["0/sensor/Uptime"]
    await until(lambda: hass.states.get(uptime).state.replace(".", "").isdigit(), "the uptime sensor has a value")
    return Satellite(hass, kinds["assist_satellite"]), uptime


async def check_synthetic(agent, mark, audio, frames, label):
    sent = synthetic(frames)
    whole = len(sent) - len(sent) % CHUNK_BYTES
    check(audio == sent[:whole], f"{label}: the STT gets the agent's PCM byte for byte ({whole} bytes)")


async def full_run(hass, agent, satellite, frames, label, check_audio=check_synthetic):
    calls = hass.data["opendot_test"]
    count, runs, mark = len(calls), pipeline_runs(hass), agent.mark()
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is idle before the start")
    satellite.states = []
    check((await agent.command(f"start {frames}")).startswith("voice: mute off"), f"{label}: the run starts")
    async with pace.Receiver() as receiver:
        await agent.wait_for(mark, "idle, ended by the client")
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is idle again")
    check(len(calls) == count + 1, f"{label}: the test STT is called once")
    call = calls[-1]
    check(call.outcome == "finished", f"{label}: the audio stream ends normally")
    await check_audio(agent, mark, bytes(call.audio), frames, label)
    times = [next(at for at, size in call.arrivals if size > index * FRAME_BYTES) for index in range(frames)]
    fault = pace.pace_fault(times, receiver.stalled)
    span = f"{times[-1] - times[0]:.2f} s, receiver stood still {receiver.stalled:.2f} s"
    check(not fault, f"{label}: the frames reach the STT at their pace ({fault or span})")
    meta = call.metadata
    check(
        (meta.format, meta.codec, meta.bit_rate, meta.sample_rate, meta.channel) == ("wav", "pcm", 16, 16000, 1),
        f"{label}: the STT is told 16 kHz, 16 bit, mono PCM",
    )
    check(len(new_runs(hass, runs)) == 1, f"{label}: Home Assistant ran one pipeline")
    run = pipeline_runs(hass)[-1]
    names = event_names(run)
    check(
        [name for name in names if name not in OPTIONAL_STAGES] == STAGES,
        f"{label}: the pipeline runs from run-start to run-end without an error",
    )
    data = {str(event.type): event.data for event in run.events}
    check(data["stt-end"]["stt_output"]["text"] == TRANSCRIPT, f"{label}: the pipeline takes the test transcript")
    answer = data["intent-end"]["intent_output"]["response"]
    check(answer["response_type"] == "action_done", f"{label}: the conversation agent handles the sentence")
    seen = [line.split(" event ")[1] for line in agent.since(mark, " event ")]
    check([name for name in seen if name not in OPTIONAL_STAGES] == STAGES, f"{label}: the agent sees the same events")
    say(f"  satellite states: {satellite.states}")
    check(
        satellite.states == ["listening", "processing", "responding", "idle"],
        f"{label}: the satellite goes through listening, processing and responding to idle",
    )


async def streaming(hass, agent, label):
    calls = hass.data["opendot_test"]
    count = len(calls)
    await agent.command(f"start {LONG}")
    await until(
        lambda: len(calls) == count + 1 and len(calls[-1].audio) > 10 * FRAME_BYTES,
        f"{label}: audio reaches the test STT",
    )
    return calls[-1]


async def quiet(hass, agent, label):
    calls, runs, mark = hass.data["opendot_test"], pipeline_runs(hass), agent.mark()
    count, size = len(calls), len(calls[-1].audio)
    await asyncio.sleep(QUIET_SECONDS)
    check(
        (len(calls), len(calls[-1].audio), len(new_runs(hass, runs))) == (count, size, 0)
        and not agent.since(mark, "requested"),
        f"{label}: no audio, STT call or pipeline run for {QUIET_SECONDS} s",
    )


def check_cut(call, line, label):
    sent = int(line.split(" frames sent")[0].split(", ")[-1])
    check(call.outcome != "finished", f"{label}: the STT gives no transcript ({call.outcome})")
    check(
        0 < len(call.audio) <= sent * FRAME_BYTES < LONG * FRAME_BYTES
        and synthetic(LONG).startswith(bytes(call.audio)),
        f"{label}: the STT has only frames sent before the cut ({len(call.audio)} of {sent * FRAME_BYTES} bytes)",
    )


def note_lost_run(hass, call, label):
    run = event_names(pipeline_runs(hass)[-1])
    say(f"note: {label}: Home Assistant ended the STT call as '{call.outcome}', its pipeline reached {run[-1]}")


async def mute_run(hass, agent, satellite, state):
    label = f"mute {state}"
    call = await streaming(hass, agent, label)
    mark = agent.mark()
    check((await agent.command(label)).startswith(f"voice: {label}"), f"{label}: accepted during the run")
    line = await agent.wait_for(mark, "aborting, muted")
    await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    check_cut(call, line, label)
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is idle")
    check("stt-end" not in event_names(pipeline_runs(hass)[-1]), f"{label}: the pipeline stops before a transcript")
    check((await agent.command("start")).startswith("voice: refused"), f"{label}: a start is refused")
    await quiet(hass, agent, label)
    check((await agent.command("mute off")).startswith("voice: mute off"), f"{label}: the owner unmutes")
    await quiet(hass, agent, f"after {label} and mute off")
    await notice(hass, CANCELLED, f"{label} after unmuting")


async def second_client(hass, agent, satellite, port, key):
    label = "second client"
    call = await streaming(hass, agent, label)
    taken = []

    async def take(*arguments):
        taken.append(arguments)

    mark = agent.mark()
    client = APIClient("127.0.0.1", port, None, noise_psk=key)
    await client.connect(login=True)
    client.subscribe_voice_assistant(handle_start=take, handle_stop=take, handle_audio=take)
    await agent.wait_for(mark, "subscription refused")
    size = len(call.audio)
    await until(lambda: len(call.audio) > size + 10 * FRAME_BYTES, f"{label}: Home Assistant still gets the audio")
    await client.disconnect()
    size = len(call.audio)
    await until(lambda: len(call.audio) > size + 10 * FRAME_BYTES, f"{label}: also after the other client left")
    check(not taken, f"{label}: the other client gets no request and no audio")
    mark = agent.mark()
    await agent.command("stop")
    line = await agent.wait_for(mark, "aborting, stopped")
    await until(lambda: call.outcome != "listening", f"{label}: the STT call ends after stop")
    check_cut(call, line, label)
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is idle")


async def drop_by_home_assistant(hass, agent, satellite, entry):
    label = "entry disabled"
    call = await streaming(hass, agent, label)
    mark = agent.mark()
    await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    line = await agent.wait_for(mark, "voice: run")
    await agent.wait_for(mark, "voice: client gone")
    await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    check(" idle, " in await agent.command("status"), f"{label}: the agent drops the run")
    check(len(call.audio) < LONG * FRAME_BYTES, f"{label}: the audio is cut ({line.split(', ')[-1]})")
    note_lost_run(hass, call, label)
    check((await agent.command("start")).endswith("no Assist client is subscribed"), f"{label}: a start is refused")
    mark = agent.mark()
    await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await agent.wait_for(mark, "voice: client subscribed")
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is back after enabling")
    await quiet(hass, agent, "entry enabled again")
    check(" idle, " in await agent.command("status"), "entry enabled again: the agent has no run")
    await notice(hass, CANCELLED, "entry enabled again after a refused start")


async def restart_agent(hass, agent, satellite, uptime, make_agent):
    label = "agent killed"
    call = await streaming(hass, agent, label)
    await agent.kill()
    await until(lambda: satellite.state == "unavailable", f"{label}: the satellite is unavailable")
    await until(lambda: hass.states.get(uptime).state == "unavailable", f"{label}: the uptime sensor is unavailable")
    await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    check(synthetic(LONG).startswith(bytes(call.audio)), f"{label}: the STT has only the agent's frames")
    note_lost_run(hass, call, label)
    agent = make_agent()
    await agent.wait_for(0, "voice: client subscribed", 90)
    await until(lambda: satellite.state == "idle", "agent restarted: Home Assistant reconnects by itself")
    await quiet(hass, agent, "agent restarted")
    check((await agent.command("status")).startswith("voice: mute unknown"), "agent restarted: the mute state is unknown")
    check((await agent.command("start")).startswith("voice: refused"), "agent restarted: a start is refused")
    check((await agent.command("mute off")).startswith("voice: mute off"), "agent restarted: the owner unmutes")
    await quiet(hass, agent, "agent restarted and unmuted")
    return agent


async def scenario(hass, binary, key_file, key, wrong_key):
    port = free_port()
    agents = []

    def make_agent():
        agents.append(Agent(binary, port, str(key_file)))
        return agents[-1]

    try:
        users = await hass.auth.async_get_users()
        check(all(user.system_generated for user in users), "Home Assistant has no human user")
        await add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await add_device(hass, port, key, wrong_key)
        satellite, uptime = await check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        check((await agent.command("start")).startswith("voice: refused"), "a start before the first unmute is refused")
        await quiet_start(hass, agent)
        await agent.command("mute off")
        await full_run(hass, agent, satellite, FRAMES, "first run")
        await full_run(hass, agent, satellite, 94, "run with a partial chunk")
        await mute_run(hass, agent, satellite, "on")
        await mute_run(hass, agent, satellite, "unknown")
        await full_run(hass, agent, satellite, FRAMES, "run after mute")
        await notice(hass, "none", "new request after mute")
        await second_client(hass, agent, satellite, port, key)
        await full_run(hass, agent, satellite, FRAMES, "run after the second client")
        await drop_by_home_assistant(hass, agent, satellite, entry)
        await full_run(hass, agent, satellite, FRAMES, "run after enabling")
        agent = await restart_agent(hass, agent, satellite, uptime, make_agent)
        await full_run(hass, agent, satellite, FRAMES, "run after the restart")
    finally:
        for agent in agents:
            await agent.kill()
    log = "".join(Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(TRANSCRIPT not in log and "http://" not in log, "no transcript or URL in the agent's log")


async def quiet_start(hass, agent):
    await asyncio.sleep(QUIET_SECONDS)
    check(
        not hass.data["opendot_test"] and not pipeline_runs(hass) and not agent.since(0, "requested"),
        f"subscribing starts nothing for {QUIET_SECONDS} s",
    )


def check_isolation():
    routes = [line.split() for line in pathlib.Path("/proc/net/route").read_text().splitlines()[1:]]
    check(all(route[1] != "00000000" and route[2] == "00000000" for route in routes), "no route leaves the test network")
    try:
        socket.getaddrinfo("home-assistant.io", 443)
    except OSError:
        check(True, "no name is resolved")
    else:
        raise SystemExit("FAIL: names are resolved")


def prepare():
    directory = pathlib.Path(tempfile.mkdtemp())
    config = directory / "config"
    shutil.copytree(pathlib.Path(__file__).with_name("ha-core-check") / "custom_components", config / "custom_components")
    (config / "configuration.yaml").write_text(CONFIGURATION)
    if {name for _, name in socket.if_nameindex()} == {"lo"}:
        storage = config / ".storage"
        storage.mkdir()
        (storage / "core.network").write_text(json.dumps({
            "version": 1,
            "minor_version": 1,
            "key": "core.network",
            "data": {"configured_adapters": ["lo"]},
        }))
    key, wrong_key = (base64.b64encode(os.urandom(32)).decode() for _ in range(2))
    key_file = directory / "key"
    key_file.touch(0o600)
    key_file.write_text(f"{MAC} {key}\n")
    return config, key_file, key, wrong_key


async def main(binary, config, key_file, key, wrong_key, scenario=scenario):
    hass = await bootstrap.async_setup_hass(runner.RuntimeConfig(config_dir=str(config), skip_pip=True))
    check(hass is not None and not hass.config.recovery_mode, f"Home Assistant {__version__} starts")
    try:
        await hass.async_start()
        await scenario(hass, binary, key_file, key, wrong_key)
    finally:
        await hass.async_stop()


def run(binary, scenario=scenario):
    check_isolation()
    prepared = prepare()
    loop = runner.create_event_loop()
    asyncio.set_event_loop(loop)
    try:
        with check_run.plain_exit():
            loop.run_until_complete(main(binary, *prepared, scenario))
    finally:
        check_run.stop_all()
    check_run.finish(f"PASS: {checks} checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    run(arguments.agent)
