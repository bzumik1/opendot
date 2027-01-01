import argparse
import asyncio
import importlib.util
import json
import pathlib
import re
import sys
import tempfile
import urllib.parse

from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.const import EntityCategory
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


core = load("ha-core-check")
audio = load("announce_audio")
check = core.check
until = core.until

PROXY = "http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/"
TTS = "tts.opendot_test_tts"
RATE = audio.RATE
WAV = {"preferred_format": "wav"}
RAMP = int(RATE * audio.RAMP_S)
FEATURES = 0x36760D
SECRETS = ("http:", "https:", "/api/", "ffmpeg", "192.0.2.1", "media-source", "tone")


class Announcer(core.Satellite):
    def __init__(self, hass, entity_id, capture):
        super().__init__(hass, entity_id)
        self.capture = capture

    @property
    def attributes(self):
        return self.hass.states.get(self.entity_id).attributes

    async def call(self, service, domain="media_player", **data):
        target = {} if domain == "tts" else {"entity_id": self.entity_id}
        await self.hass.services.async_call(domain, service, {**target, **data}, blocking=True)

    async def speak(self, message, options=WAV):
        await self.call(
            "speak", "tts", entity_id=TTS, media_player_entity_id=self.entity_id,
            message=message, cache=False, options=options,
        )

    async def play(self, media, announce=True):
        extra = {} if announce is None else {"announce": announce}
        await self.call("play_media", media_content_id=media, media_content_type="music", **extra)

    async def level(self, percent, muted=False):
        if round(self.attributes["volume_level"] * 100) != percent:
            await self.call("volume_set", volume_level=percent / 100)
        if self.attributes["is_volume_muted"] != muted:
            await self.call("volume_mute", is_volume_muted=muted)
        await until(
            lambda: round(self.attributes["volume_level"] * 100) == percent
            and self.attributes["is_volume_muted"] == muted,
            f"Home Assistant shows {percent} %{', muted' if muted else ''}",
        )


class Problem(core.Satellite):
    UNIQUE_ID = "0/binary_sensor/Output problem"

    def __init__(self, hass, entry, player):
        self.player = player
        items = [
            item
            for item in entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
            if item.domain == "binary_sensor" and item.unique_id.endswith(self.UNIQUE_ID)
        ]
        check(len(items) == 1, "the configured player has one output problem sensor")
        super().__init__(hass, items[0].entity_id)

    def registered(self):
        return entity_registry.async_get(self.hass).async_get(self.entity_id)

    def identity(self):
        item = self.registered()
        check(item is not None, "the output problem is in the registry")
        return (
            item.id, item.entity_id, item.unique_id, item.original_name, item.entity_category,
            item.original_device_class, item.device_id, item.disabled_by,
        )

    def verify(self, label):
        item = self.registered()
        check(item is not None and item.domain == "binary_sensor", f"{label}: the output problem is a binary sensor")
        check(item.unique_id.removeprefix(core.MAC).strip("-/") == self.UNIQUE_ID, f"{label}: its unique id is the device's output problem")
        check(item.original_name == "Output problem", f"{label}: it is named Output problem")
        check(item.entity_id.endswith("_output_problem"), f"{label}: its object id is output_problem")
        check(item.entity_category is EntityCategory.DIAGNOSTIC, f"{label}: it is a diagnostic")
        check(item.original_device_class == "problem", f"{label}: it is a problem sensor")
        check(item.disabled_by is None, f"{label}: it is enabled")
        player = entity_registry.async_get(self.hass).async_get(self.player.entity_id)
        check(item.device_id is not None and item.device_id == player.device_id, f"{label}: it belongs to the device of the announcer")
        state = self.hass.states.get(self.entity_id)
        check(state is not None and state.attributes.get("device_class") == "problem", f"{label}: Home Assistant shows the problem class")


def speech(message):
    query = urllib.parse.urlencode({"message": message, "tts_options": json.dumps(WAV)})
    return f"media-source://tts/{TTS}?{query}"


def streams(agent, mark):
    return audio.segments(agent.lines[mark:])


async def stream_start(agent, mark, label, cue=True):
    if not cue:
        line = await agent.wait_for(mark, "media: first block", 20)
        check("(cue " not in line and not agent.since(mark, "announce: first block"), f"{label}: the log has no cue time and no announcement")
        await until(lambda: streams(agent, mark), f"{label}: the stream starts")
        [(stream, rate, channels)] = streams(agent, mark)
        check((rate, channels) == (RATE, 1), f"{label}: 48 kHz mono and no cue")
        return stream
    await until(lambda: len(streams(agent, mark)) == 2, f"{label}: the stream follows the cue")
    (cue, _, _), (stream, rate, channels) = streams(agent, mark)
    check((stream - cue, rate, channels) == (2 * audio.CUE_SAMPLES, RATE, 1), f"{label}: 48 kHz mono after the whole cue")
    return stream


async def ended(agent, mark, outcome, label, seconds=20, plain=False):
    prefix = "media" if plain else "announce"
    line = await agent.wait_for(mark, f"{prefix}: ended", seconds)
    check(line.startswith(f"{prefix}: ended ({outcome})"), f"{label}: {line.removeprefix(prefix + ': ')}")
    check(not agent.since(mark, "announce: ended" if plain else "media: ended"), f"{label}: only the {prefix} line ends it")


async def interrupted(agent, mark, label, seconds=20):
    await ended(agent, mark, "interrupted by the voice input", label, seconds)
    await agent.wait_for(mark, "requested", seconds)
    lines = agent.lines[mark:]
    end = next(index for index, line in enumerate(lines) if line.startswith("announce: ended"))
    follow = [index for index, line in enumerate(lines) if re.search(r"voice: run \d+ (requested|ready to speak)", line)]
    check(follow and end < min(follow), f"{label}: the announcement ends before the run is ready or requested")


async def whole(agent, player, start, percent, muted, label, frequency=440, cue=True):
    mark = agent.mark()
    player.states = []
    await start()
    await ended(agent, mark, "finished", label, plain=not cue)
    await until(lambda: player.states == ["playing", "idle"], f"{label}: Home Assistant shows playing, then idle")
    await until(lambda: player.problem.state == "off", f"{label}: the output problem is off")
    begins = await stream_start(agent, mark, label, cue)
    samples = await player.capture.aread(begins)
    expected = audio.scaled(audio.tone(RATE, 1, frequency), percent, muted)
    check(samples == expected, f"{label}: the output gets the speech sample for sample, scaled ({len(samples)} samples)")


async def volumes(agent, player):
    for percent, muted in ((100, False), (35, False), (100, True)):
        await player.level(percent, muted)
        label = f"tts.speak at {percent} %{', muted' if muted else ''}"
        await whole(agent, player, lambda: player.speak("tone 440 1"), percent, muted, label)
    await player.level(50)
    await whole(agent, player, lambda: player.play(speech("tone 660 1")), 50, False, "play_media with announce", 660)
    for percent, muted in ((100, False), (35, False), (100, True)):
        await player.level(percent, muted)
        label = f"play_media without announce at {percent} %{', muted' if muted else ''}"
        await whole(agent, player, lambda: player.play(speech("tone 550 1"), announce=False), percent, muted, label, 550, False)
    await player.level(50)
    await whole(agent, player, lambda: player.play(speech("tone 330 1"), announce=None), 50, False, "play_media with no announce", 330, False)
    captured = []
    for percent in (100, 25):
        await player.level(percent)
        mark, label = agent.mark(), f"tts.speak in Home Assistant's default format at {percent} %"
        await player.speak("tone 440 1", {})
        await ended(agent, mark, "finished", label)
        captured.append(await player.capture.aread(await stream_start(agent, mark, label)))
    check(len(captured[0]) >= RATE and max(captured[0]) > audio.AMPLITUDE * 0.9, "the default format plays the whole speech")
    check(captured[1] == audio.scaled(captured[0], 25), "the default format: the same samples, scaled")


async def burst(agent, player):
    await player.level(100)
    for count in (3, 5):
        mark, label = agent.mark(), f"{count} times tts.speak at once"
        for index in range(count):
            await player.speak(f"tone {440 + 110 * index} 1")
        await agent.wait_for(mark, "announce: ended (finished)", 20)
        await until(lambda: player.state == "idle", f"{label}: idle at the end")
        check(not agent.since(mark, "refused"), f"{label}: none is refused")
        begins, rate, channels = streams(agent, mark)[-1]
        check((rate, channels) == (RATE, 1), f"{label}: the last stream is 48 kHz mono")
        samples = await player.capture.aread(begins)
        newest = audio.tone(RATE, 1, 440 + 110 * (count - 1))
        check(samples == newest, f"{label}: the newest is played whole ({len(samples)} samples)")


async def changes(agent, player, plain=False):
    kind = "plain media" if plain else "speech"
    await player.level(100)
    mark = agent.mark()
    if plain:
        await player.play(speech("tone 440 30"), announce=False)
    else:
        await player.speak("tone 440 30")
    start = await stream_start(agent, mark, f"long {kind}", not plain)
    original = audio.tone(RATE, 30)
    position, level = 0, (100, False)
    for percent, muted in ((20, False), (20, True), (20, False), (70, False)):
        label = f"{level[0]} %{' muted' * level[1]} to {percent} %{' muted' * muted} during the {kind}"
        before = (player.capture.size - start) // 2
        await player.level(percent, muted)
        size = player.capture.size
        await until(lambda: player.capture.size > size + RATE, f"{label}: the {kind} goes on")
        captured = (await player.capture.aread(start))[position:]
        part = original[position : position + len(captured)]
        found = audio.change(captured, audio.scaled(part, *level), audio.scaled(part, percent, muted))
        check(found and position + found[0] >= before, f"{label}: the samples change after the command")
        check(found[1] - found[0] <= RAMP, f"{label}: exact before and after a ramp of at most 20 ms")
        position, level = position + found[1], (percent, muted)
    await player.call("media_stop")
    await ended(agent, mark, "stopped", "media_stop", plain=plain)
    await until(lambda: player.state == "idle", "media_stop: Home Assistant shows idle")
    size = player.capture.size
    await asyncio.sleep(0.5)
    check(player.capture.size == size, "media_stop: no sample follows")


async def failures(agent, player):
    mark = agent.mark()
    await player.play("http://127.0.0.1:1/none.wav", announce=False)
    await ended(agent, mark, "failed: WAV header truncated", "plain media that Home Assistant cannot read", plain=True)
    await until(lambda: player.state == "idle", "plain media that Home Assistant cannot read: idle")
    check(not streams(agent, mark), "plain media that Home Assistant cannot read: no cue and no sample")
    mark = agent.mark()
    await player.play("http://127.0.0.1:1/none.wav")
    await ended(agent, mark, "failed: WAV header truncated", "media that Home Assistant cannot read")
    await until(lambda: player.state == "idle", "media that Home Assistant cannot read: idle")
    await whole(agent, player, lambda: player.speak("tone 440 1"), 70, False, "the speech after the failures")


async def conflict(hass, agent, satellite, player):
    check((await agent.command("mute off")).startswith("voice: mute off"), "the owner unmutes")
    mark = agent.mark()
    await player.speak("tone 440 30")
    await stream_start(agent, mark, "speech before the run")
    call = await core.streaming(hass, agent, "run during the speech")
    await interrupted(agent, mark, "run during the speech")
    await until(lambda: player.state == "idle", "run during the speech: the player is idle")
    mark, size = agent.mark(), player.capture.size
    await player.speak("tone 440 1")
    await agent.wait_for(mark, "output: refused, the voice input is open")
    received = len(call.audio)
    await until(lambda: len(call.audio) > received + 10 * core.FRAME_BYTES, "speech during the run: the STT still gets audio")
    check(core.synthetic(core.LONG).startswith(bytes(call.audio)), "speech during the run: the STT has the agent's frames only")
    check((player.capture.size, player.state) == (size, "idle"), "speech during the run: nothing is played")
    await agent.command("stop")
    await until(lambda: satellite.state == "idle", "stop: the satellite is idle")
    await core.quiet(hass, agent, "after the run")
    mark = agent.mark()
    await player.play(speech("tone 440 30"), announce=False)
    await stream_start(agent, mark, "plain media before the run", cue=False)
    await until(lambda: player.capture.size > 0, "plain media before the run: samples reach the output")
    await core.streaming(hass, agent, "run during plain media")
    await agent.wait_for(mark, "requested")
    await asyncio.sleep(0.5)
    size = player.capture.size
    await asyncio.sleep(0.3)
    check(player.capture.size == size, "run during plain media: no sample is played while the run is open")
    check(not agent.since(mark, "media: ended") and not agent.since(mark, "announce: ended"), "run during plain media: the media is held, not ended")
    check(player.state == "playing", "run during plain media: Home Assistant still shows playing")
    mark_held = agent.mark()
    await player.play(speech("tone 440 1"), announce=False)
    await ended(agent, mark_held, "stopped", "plain media during the run: it replaces the held media", plain=True)
    await asyncio.sleep(0.5)
    check(len(agent.since(mark_held, "media: ended")) == 1, "plain media during the run: the new media is held, not ended")
    check(not agent.since(mark_held, "output: refused"), "plain media during the run: accepted and held, not refused")
    mark_held = agent.mark()
    check(player.capture.size == size and player.state == "playing", "plain media during the run: nothing is played yet")
    await agent.command("stop")
    await until(lambda: satellite.state == "idle", "stop: the satellite is idle after plain media")
    await ended(agent, mark_held, "finished", "the held plain media plays after the run", plain=True)
    await until(lambda: player.state == "idle", "the held plain media: idle at its end")
    check(player.capture.size > size, "the held plain media: played after the run")
    await core.quiet(hass, agent, "after the run with plain media")
    mark, size = agent.mark(), player.capture.size
    await core.full_run(hass, agent, satellite, core.FRAMES, "whole Assist run")
    await core.quiet(hass, agent, "after the whole run")
    refused = agent.since(mark, "the answer is not played, source not approved")
    reported = agent.since(mark, "voice: answer reported as not played")
    check(len(refused) == len(reported) == 1, "the answer of the run is refused, its source is not approved, and reported once")
    check(player.capture.size == size, "the answer of the run is not played")
    await whole(agent, player, lambda: player.speak("tone 440 1"), 70, False, "the speech after the run")


async def reconnection(hass, agent, player, entry, identity):
    mark = agent.mark()
    await player.speak("tone 440 8")
    start = await stream_start(agent, mark, "entry disabled")
    await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    await agent.wait_for(mark, ": closed")
    player.states = []
    await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await until(lambda: player.state == "playing", "entry enabled again: the player is still playing")
    check(round(player.attributes["volume_level"] * 100) == 70, "entry enabled again: the volume is kept")
    await ended(agent, mark, "finished", "the speech over the reconnection")
    await until(lambda: player.state == "idle", "the speech over the reconnection: idle at its end")
    await until(lambda: player.problem.state == "off", "the speech over the reconnection: the output problem is off")
    player.problem.verify("after the reconnection")
    check(player.problem.identity() == identity, "after the reconnection: the same entity, with the same registry entry")
    check(player.problem.entity_id == identity[1] and "on" not in player.problem.states, "after the reconnection: the entity id is kept and the problem never turned on")
    registry = entity_registry.async_get(hass)
    check(
        [item.entity_id for item in entity_registry.async_entries_for_config_entry(registry, entry.entry_id) if item.domain == "binary_sensor"]
        == [identity[1]],
        "after the reconnection: still exactly one binary sensor",
    )
    expected = audio.scaled(audio.tone(RATE, 8), 70)
    check(await player.capture.aread(start) == expected, "the speech over the reconnection: no sample is lost")


async def restart(hass, agent, player, make_agent):
    mark = agent.mark()
    await player.speak("tone 440 30")
    await stream_start(agent, mark, "agent killed")
    await agent.kill()
    await until(lambda: player.state == "unavailable", "agent killed: the player is unavailable")
    agent = make_agent()
    await agent.wait_for(0, "voice: client subscribed", 90)
    await until(lambda: player.state == "idle", "agent restarted: the player is idle")
    await core.quiet(hass, agent, "agent restarted")
    check(not streams(agent, 0), "agent restarted: the old speech does not come back")
    await player.level(100)
    await whole(agent, player, lambda: player.speak("tone 440 1"), 100, False, "agent restarted")
    return agent


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agents = []
    player = None

    def make_agent():
        capture = audio.Capture(directory / f"capture-{len(agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-source", PROXY, "--announce-capture", str(capture.path),
        )
        agents.append(core.Agent(binary, port, str(key_file)))
        if player:
            player.capture = capture
        return agents[-1]

    try:
        await core.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = Announcer(hass, entity_id, audio.Capture(directory / "capture-0"))
        check(player.state == "idle", "the announcer is idle")
        player.problem = Problem(hass, entry, player)
        await until(lambda: player.problem.state == "off", "the output problem is off before any playback")
        player.problem.verify("before any playback")
        identity = player.problem.identity()
        check(player.attributes["supported_features"] == FEATURES, "it has exactly the features of the media player")
        await core.quiet_start(hass, agent)
        await volumes(agent, player)
        await burst(agent, player)
        await changes(agent, player)
        await changes(agent, player, plain=True)
        await failures(agent, player)
        check(not agent.since(0, "requested") and not core.pipeline_runs(hass), "no announcement starts an Assist run")
        await conflict(hass, agent, satellite, player)
        await reconnection(hass, agent, player, entry, identity)
        await restart(hass, agent, player, make_agent)
        check("on" not in player.problem.states, "the output problem never turned on")
    finally:
        for agent in agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(not any(text in log for text in SECRETS), "no address, path or message in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", re.sub(r"opendot-000001", "", log)), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    core.run(parser.parse_args().agent, scenario)
