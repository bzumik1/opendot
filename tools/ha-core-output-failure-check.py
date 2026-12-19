import argparse
import asyncio
import importlib.util
import pathlib
import signal
import tempfile

from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.helpers import entity_registry


spec = importlib.util.spec_from_file_location(
    "announcer", pathlib.Path(__file__).with_name("ha-core-announce-check.py")
)
announcer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(announcer)
core = announcer.core
check = core.check
until = core.until


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    agents = []

    def start():
        capture = announcer.audio.Capture(directory / f"capture-{len(agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-source", announcer.PROXY,
            "--announce-capture", str(capture.path),
            "--peripherals", "simulated-lp5036:20:set-is-muted", "--ring-history", history.name,
        )
        agent = core.Agent(binary, port, str(key_file))
        agents.append(agent)
        return agent, capture

    try:
        await core.add_speech(hass)
        agent, capture = start()
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES.update(core.PLAYER_ENTITIES)
        core.ENTITIES.update(("0/binary_sensor/Ring problem", "0/text_sensor/Voice control", "0/text_sensor/Voice notice"))
        await core.check_entities(hass, entry)
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [media] = [item.entity_id for item in items if item.domain == "media_player"]
        [control] = [item.entity_id for item in items if item.unique_id.endswith("0/text_sensor/Voice control")]
        [ring] = [item.entity_id for item in items if item.unique_id.endswith("0/binary_sensor/Ring problem")]

        def panel(value):
            return hass.states.get(control).state == value and hass.states.get(ring).state == "off"

        player = announcer.Announcer(hass, media, capture)
        state = player.problem = announcer.Problem(hass, entry, player)
        await until(lambda: state.state == "off", "the new player starts healthy")
        state.verify("before the fault")
        identity = state.identity()
        await agent.wait_for(0, "voice: client subscribed")
        await agent.command("mute off")
        await until(lambda: panel("ready"), "the panel starts ready with a healthy ring")
        state.states.clear()
        mark = agent.mark()
        await player.speak("tone 440 8")
        await announcer.stream_start(agent, mark, "stop during speech")
        await until(lambda: player.state == "playing", "Home Assistant sees playback")
        await player.call("media_stop")
        await agent.wait_for(mark, "output failed permanently", 5)
        await until(lambda: player.state == "idle" and state.state == "on", "idle with a failed output", 5)
        check(hass.states.get(state.entity_id).attributes["device_class"] == "problem", "problem device class")
        await until(lambda: panel("blocked"), "voice is blocked while the ring stays healthy", 5)
        await player.level(75)
        check(state.state == "on", "changing volume leaves the failure visible")
        mark = agent.mark()
        await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
        await agent.wait_for(mark, ": closed")
        await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
        await agent.wait_for(mark, "voice: client subscribed")
        await until(lambda: state.state == "on" and panel("blocked"), "the new subscription sees the failure")
        check(state.identity() == identity, "the diagnostic keeps its registry identity")
        check("off" not in state.states, "the diagnostic never cleared while reconnecting")
        mark = agent.mark()
        await player.speak("tone 440 1")
        await agent.wait_for(mark, "output: refused, the output failed")
        check("the output failed" in await agent.command("start"), "voice input is refused")
        check(not core.pipeline_runs(hass) and not announcer.streams(agent, mark), "no new run or stream")
        check(len(agent.since(0, "output failed permanently")) == 1, "one permanent failure logged")
        code, elapsed = await asyncio.to_thread(agent.process.end, [signal.SIGTERM], 4)
        check(code == 1 and elapsed < 4, "failed output gives a bounded nonzero shutdown")
        await until(lambda: state.state == "unavailable", "the disconnected diagnostic is unavailable")
        agent, player.capture = start()
        await agent.wait_for(0, "voice: client subscribed", 90)
        await until(lambda: state.state == "off", "a fresh player clears the failure")
        check(state.identity() == identity, "the restart keeps the diagnostic identity")
        await agent.command("mute off")
        await until(lambda: panel("ready"), "the new agent verifies the panel again")
        await player.level(100)
        await announcer.whole(agent, player, lambda: player.speak("tone 440 1"), 100, False, "after restart")
        check(state.state == "off", "successful playback keeps the output healthy")
    finally:
        for agent in agents:
            await agent.kill()
        await asyncio.to_thread(history.cleanup)
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent log")
    check(not any(text in log for text in announcer.SECRETS), "no source or message in the agent log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    core.run(parser.parse_args().agent, scenario)
