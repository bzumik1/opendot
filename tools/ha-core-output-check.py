import argparse
import asyncio
import concurrent.futures
import importlib.util
import math
import pathlib
import re
import tempfile

import probatio
from aioesphomeapi import APIClient, MediaPlayerInfo
from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.core import callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry
from homeassistant.helpers.event import async_track_state_change_event

spec = importlib.util.spec_from_file_location("ha_core_check", pathlib.Path(__file__).with_name("ha-core-check.py"))
core = importlib.util.module_from_spec(spec)
spec.loader.exec_module(core)
check = core.check
say = core.say

CHIPS = ("lp5036", "is31fl3246")
PLAYER = "0/media_player/Announcer"
PROBLEM = "0/binary_sensor/Ring problem"
CONTROL = "0/text_sensor/Voice control"
NOTICE = "0/text_sensor/Voice notice"
DIAGNOSTICS = (PROBLEM, CONTROL, NOTICE)
CHECK_THE_RESULT = "The last request was cancelled, check its result"
FEATURES = 4 | 8 | 1024
MEDIA = "http://media.invalid/answer.wav?token=not-for-any-log"
STATUS = re.compile(r"panel: (lit|released), volume (\d+) %, mute (on|off), switch \S+, voice mute (\S+) (.+), control (\S+), ring problem (yes|no|unknown), ")


class Player:
    def __init__(self, hass, entity_id):
        self.hass = hass
        self.entity_id = entity_id
        self.seen = []
        async_track_state_change_event(hass, entity_id, self.changed)

    @callback
    def changed(self, event):
        self.seen.append(self.level(event.data["new_state"]))

    def level(self, state=None):
        state = state or self.hass.states.get(self.entity_id)
        if state is None or state.state == "unavailable":
            return None
        return round(state.attributes["volume_level"] * 100), state.attributes["is_volume_muted"]

    async def call(self, service, **data):
        await self.hass.services.async_call(
            "media_player", service, {"entity_id": self.entity_id, **data}, blocking=True
        )


async def panel(agent, *commands):
    mark = agent.mark()
    for command in (*commands, "status"):
        agent.process.send(f"panel {command}")
    async with asyncio.timeout(10):
        while True:
            for line in agent.lines[mark:]:
                if match := STATUS.match(line):
                    return {
                        "lit": match[1] == "lit",
                        "level": (int(match[2]), match[3] == "on"),
                        "mute": match[4],
                        "phase": match[5],
                        "control": match[6],
                        "faulty": match[7] == "yes",
                    }
            await asyncio.sleep(0.005)


async def agreed(agent, player, percent, muted, message):
    await core.until(lambda: player.level() == (percent, muted), f"{message}: Home Assistant shows {percent} %, muted {muted}")
    status = await panel(agent)
    check(status["level"] == (percent, muted), f"{message}: so does the panel")
    return status


class Diagnostics:
    def __init__(self, hass, items):
        self.hass = hass
        self.ids = [next(item.entity_id for item in items if item.unique_id.endswith(name)) for name in DIAGNOSTICS]
        check(all(item.entity_category == "diagnostic" for item in items if item.entity_id in self.ids), "the three states of the ring are diagnostics")
        state = hass.states.get(self.ids[0])
        check(state.attributes["device_class"] == "problem", "the ring problem is a problem sensor")

    def now(self):
        return tuple(self.hass.states.get(entity_id).state for entity_id in self.ids)

    async def told(self, problem, control, notice, message):
        expected = (problem, control, notice)
        await core.until(lambda: self.now() == expected, f"{message}: Home Assistant shows {', '.join(expected)}")


async def ready(agent):
    async with asyncio.timeout(15):
        while (await panel(agent))["control"] != "ready":
            await asyncio.sleep(0.02)


async def microphone(agent, mute):
    async with asyncio.timeout(10):
        while (await panel(agent))["mute"] != mute:
            await asyncio.sleep(0.01)


async def both_ways(hass, agent, player):
    say("-- both ways")
    check(player.level() == (50, False), "the first state in Home Assistant is the agent's")
    await player.call("volume_set", volume_level=0.3)
    status = await agreed(agent, player, 30, False, "volume_set")
    check(status["lit"], "volume_set: the ring shows it")
    await player.call("volume_up")
    await agreed(agent, player, 35, False, "volume_up")
    await player.call("volume_down")
    await agreed(agent, player, 30, False, "volume_down")
    await player.call("volume_mute", is_volume_muted=True)
    await agreed(agent, player, 30, True, "volume_mute")
    player.seen.clear()
    await panel(agent, "tap volume-up", "tap volume-up", "tap volume-down")
    await agreed(agent, player, 35, True, "buttons")
    check(player.seen and player.seen[-1] == (35, True) and all(muted for _, muted in player.seen), "a button does not unmute")
    await panel(agent, "output-mute off")
    await agreed(agent, player, 35, False, "unmuted at the panel")
    await panel(agent, "output-mute toggle")
    await agreed(agent, player, 35, True, "muted at the panel")
    await player.call("volume_mute", is_volume_muted=False)
    await agreed(agent, player, 35, False, "unmuted in Home Assistant")
    for value, percent in ((0.0, 0), (1.0, 100), (0.29, 29), (0.57, 57)):
        await player.call("volume_set", volume_level=value)
        await agreed(agent, player, percent, False, f"volume_set {value}")


async def refused(hass, agent, player, port, key):
    say("-- refused")
    await player.call("volume_set", volume_level=0.4)
    await agreed(agent, player, 40, False, "a known state")
    mark = agent.mark()
    for value in (-0.1, 1.1, "loud", math.inf, math.nan):
        try:
            await player.call("volume_set", volume_level=value)
        except (probatio.Invalid, HomeAssistantError) as error:
            check(True, f"volume_set {value}: Home Assistant refuses it ({type(error).__name__})")
        else:
            await agent.wait_for(mark, "output: refused, ")
            check(True, f"volume_set {value}: Home Assistant passes it on, the agent refuses it")
    for service, data in (
        ("play_media", {"media_content_id": MEDIA, "media_content_type": "music"}),
        ("media_play", {}),
        ("media_pause", {}),
        ("media_stop", {}),
        ("turn_off", {}),
    ):
        try:
            await player.call(service, **data)
        except HomeAssistantError as error:
            check(True, f"{service}: Home Assistant refuses it ({type(error).__name__})")
        else:
            raise SystemExit(f"FAIL: {service} is accepted")
    client = APIClient("127.0.0.1", port, None, noise_psk=key)
    await client.connect(login=True)
    entities, _ = await client.list_entities_services()
    number = next(entity.key for entity in entities if isinstance(entity, MediaPlayerInfo))
    player.seen.clear()
    for values in (
        {"volume": math.nan}, {"volume": math.inf}, {"volume": -0.5}, {"volume": 40.0}, {"media_url": MEDIA, "volume": 0.9},
    ):
        mark = agent.mark()
        client.media_player_command(number, **values)
        await agent.wait_for(mark, "output: refused, ")
    await client.device_info()
    await agreed(agent, player, 40, False, "another client's invalid commands")
    check(all(level == (40, False) for level in player.seen), "Home Assistant never saw another state")
    client.media_player_command(number, volume=0.65)
    await agreed(agent, player, 65, False, "another client's valid command")
    await client.disconnect()


async def privacy(hass, agent, satellite, player, told):
    say("-- the microphone")
    for command, mute, control in (("switch 1", "on", "muted"), ("drop", "unknown", "mute_unknown")):
        await ready(agent)
        runs = core.pipeline_runs(hass)
        call = await core.streaming(hass, agent, command)
        mark = agent.mark()
        if command == "switch 1":
            pending = await panel(agent, "press mute")
            await agent.wait_for(mark, "aborting, muted")
            check(pending["mute"] == "unknown" and not pending["lit"],
                  "Mute alone cuts speech and releases the ring before the switch changes")
            await core.until(lambda: call.outcome == "CancelledError", "Mute alone cancels recognition")
            status = await panel(agent, command, "repeat mute", "release mute")
        else:
            status = await panel(agent, command)
        line = await agent.wait_for(mark, "aborting, muted")
        check(status["mute"] == mute and not status["lit"], f"{command}: the microphone is {mute} and the ring released")
        await core.until(lambda: call.outcome != "listening", f"{command}: the STT call ends")
        await agent.wait_for(mark, "idle, ended by the client")
        await core.until(lambda: satellite.state == "idle", f"{command}: the satellite is idle")
        core.check_cut(call, line, command)
        check(call.outcome == "CancelledError", f"{command}: Core cancelled recognition")
        await told.told("off", control, CHECK_THE_RESULT, command)
        await player.call("volume_mute", is_volume_muted=True)
        await agreed(agent, player, 65, True, f"{command}, output muted")
        await player.call("volume_mute", is_volume_muted=False)
        status = await agreed(agent, player, 65, False, f"{command}, output unmuted")
        check(status["mute"] == mute and not status["lit"], f"{command}: the microphone's mute is still {mute}, the ring dark")
        check((await agent.command("start")).startswith("voice: refused"), f"{command}: a start is refused")
        status = await panel(agent, "wake")
        check(status["mute"] == mute and agent.since(mark, "wake word ignored, the wake is off"),
              f"{command}: wake stays disabled")
        await core.quiet(hass, agent, command)
        if command == "switch 1":
            await panel(agent, "tap action")
            check(agent.since(mark, "action refused, muted"), "Action is refused while muted")
            await panel(agent, "press mute", "switch 0", "repeat mute", "repeat mute", "release mute")
        else:
            await panel(agent, "tap action")
        await microphone(agent, "off")
        await ready(agent)
        await told.told("off", "ready", CHECK_THE_RESULT, f"{command} recovered")
        await core.quiet(hass, agent, f"{command} recovered")
        fresh = core.new_runs(hass, runs)
        check(len(fresh) == 1, f"{command}: no new pipeline before a fresh request")
        stages = core.event_names(fresh[0])
        check("stt-start" in stages and "stt-end" not in stages and "intent-start" not in stages,
              f"{command}: no transcript or intent from the interrupted request")
        check(not agent.since(mark, "requested"), f"{command}: Action and recovery start nothing")
        check(not agent.since(mark, "client gone"), f"{command}: the original connection stays open")
        await core.full_run(hass, agent, satellite, core.FRAMES, f"fresh request after {command}")
        await told.told("off", "ready", "none", f"fresh request after {command}")
    label = "output changed during a run"
    call = await core.streaming(hass, agent, label)
    await player.call("volume_mute", is_volume_muted=True)
    await player.call("volume_set", volume_level=0.2)
    status = await agreed(agent, player, 20, True, label)
    check(status["mute"] == "off" and satellite.state == "listening", f"{label}: the satellite listens on")
    size = len(call.audio)
    await core.until(lambda: len(call.audio) > size + 10 * core.FRAME_BYTES, f"{label}: the STT still gets audio")
    await player.call("volume_mute", is_volume_muted=False)
    await agreed(agent, player, 20, False, label)
    await agent.command("stop")
    await core.until(lambda: call.outcome != "listening" and satellite.state == "idle", f"{label}: stopped")


async def broken_ring(hass, agent, satellite, player, told):
    label = "fault of the ring during a run"
    say(f"-- {label}")
    call = await core.streaming(hass, agent, label)
    mark = agent.mark()
    await panel(agent, "take 5")
    line = await agent.wait_for(mark, "aborting, the signalling failed")
    status = await panel(agent)
    check(status["faulty"] and status["mute"] == "off", f"{label}: found without any change of the scene, and it is not a mute")
    await told.told("on", "blocked", CHECK_THE_RESULT, label)
    await core.until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    core.check_cut(call, line, label)
    await core.until(lambda: satellite.state == "idle", f"{label}: the satellite is idle")
    await panel(agent, "tap volume-up")
    await agreed(agent, player, 25, False, f"{label}: the output is still controlled")
    check((await agent.command("start")).startswith("voice: refused"), f"{label}: a start is refused")
    mark = agent.mark()
    await panel(agent, "give 5")
    await agent.wait_for(mark, "panel: signalling verified")
    await told.told("off", "ready", CHECK_THE_RESULT, "after the repair")
    await core.quiet(hass, agent, f"after the {label}")
    await core.full_run(hass, agent, satellite, core.FRAMES, "new request after the repair")
    await told.told("off", "ready", "none", "after the new request")


async def outages(hass, agent, satellite, player, told, entry, make_agent):
    say("-- outages")
    await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    await panel(agent, "tap volume-up", "output-mute on")
    mark = agent.mark()
    await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await agent.wait_for(mark, "voice: client subscribed")
    await agreed(agent, player, 30, True, "changed while Home Assistant was away")
    await agent.kill()
    await core.until(lambda: player.level() is None, "agent killed: the player is unavailable")
    check(told.now() == ("unavailable",) * 3, "agent killed: so are the diagnostics")
    await player.call("volume_set", volume_level=0.9)
    check(player.level() is None, "agent killed: a volume set meanwhile shows no invented state")
    agent = make_agent()
    await agent.wait_for(0, "voice: client subscribed", 90)
    status = await agreed(agent, player, 50, False, "agent restarted")
    check(status["phase"] == "idle", "agent restarted: no run by itself")
    await told.told("unknown", "mute_unknown", "none", "agent restarted")
    await agent.command("mute off")
    await told.told("off", "ready", "none", "agent restarted, both verified again")
    await player.call("volume_set", volume_level=0.7)
    await agreed(agent, player, 70, False, "after the restart")
    return agent


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    agents = []

    def make_agent():
        agents.append(core.Agent(binary, port, str(key_file)))
        return agents[-1]

    try:
        await core.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        satellite, _ = await core.check_entities(hass, entry)
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        player = Player(hass, next(item.entity_id for item in items if item.domain == "media_player"))
        state = hass.states.get(player.entity_id)
        check(state.state == "idle", "the player is idle")
        check(state.attributes["supported_features"] == FEATURES, "Home Assistant offers volume, mute and steps only")
        await agent.wait_for(0, "voice: client subscribed")
        told = Diagnostics(hass, items)
        await told.told("unknown", "mute_unknown", "none", "at first")
        await agent.command("mute off")
        await ready(agent)
        await told.told("off", "ready", "none", "verified")
        await both_ways(hass, agent, player)
        await refused(hass, agent, player, port, key)
        await privacy(hass, agent, satellite, player, told)
        await broken_ring(hass, agent, satellite, player, told)
        agent = await outages(hass, agent, satellite, player, told, entry, make_agent)
    finally:
        for agent in agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(core.TRANSCRIPT not in log and "http://" not in log and "token" not in log, "no transcript, URL or token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--source", choices=[f"simulated-{chip}" for chip in CHIPS], required=True)
    arguments = parser.parse_args()
    core.ENTITIES.update((PLAYER, *DIAGNOSTICS))
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    try:
        core.Agent.options = (
            "--output", "simulated", "--playback-disabled", "--peripherals", f"{arguments.source}:20:set-is-muted", "--ring-history", history.name
        )
        core.run(arguments.agent, scenario)
    finally:
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as worker:
            worker.submit(history.cleanup).result()
        if pathlib.Path(history.name).exists():
            raise SystemExit("FAIL: the history directory was not removed")
