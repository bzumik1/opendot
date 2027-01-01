import argparse
import asyncio
import importlib.util
import pathlib
import re
import sys
import tempfile
import time

from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


announcer = load("ha-core-announce-check")
answer = load("ha-core-answer-check")
media = load("ha-core-media-check")
flow = load("player_flow")
core = announcer.core
audio = announcer.audio
check = core.check
until = core.until
say = core.say

FORMAT = flow.Format(96_000, 2)
BYTES_PER_SECOND = FORMAT.rate * FORMAT.channels * 2
CEILING = 923
RSS_GROWTH_KIB = 4096
PAUSE_STOP_S = 0.2
RESUME_QUIET_S = 0.5
CUE_S = 0.16
ENDLESS_S = 20
MAX_STEP = 6


class Agent(core.Agent):
    def __init__(self, *arguments):
        self.times = []
        super().__init__(*arguments)

    def heard(self, line):
        self.times.append(time.monotonic())
        super().heard(line)

    def at(self, mark, text):
        return next((at for line, at in zip(self.lines[mark:], self.times[mark:]) if text in line), None)

    def count(self, mark, text):
        return len(self.since(mark, text))


class Rig:
    def __init__(self, hass, agent, satellite, player, source, other, timeline):
        self.hass, self.agent, self.satellite, self.player = hass, agent, satellite, player
        self.source, self.other, self.timeline = source, other, timeline
        self.place = answer.Place(hass, agent, satellite, player)

    @property
    def capture(self):
        return self.player.capture

    async def ma(self, name, **more):
        data = {"enqueue": "replace", "extra": {"bypass_proxy": True}, **more}
        await self.player.call("play_media", media_content_id=self.source.url(name), media_content_type="music", **data)

    async def begin(self, name, label, **more):
        mark = self.agent.mark()
        await self.ma(name, **more)
        await self.agent.wait_for(mark, "media: first block", 20)
        await until(lambda: self.player.state == "playing", f"{label}: Home Assistant shows playing")
        self.player.states = []
        await self.grows(1.0, f"{label}: samples reach the output")
        return mark

    async def grows(self, seconds, label):
        size = self.capture.size
        await until(lambda: self.capture.size >= size + int(seconds * BYTES_PER_SECOND), label, seconds + 8)

    async def silent(self, seconds, label):
        await asyncio.sleep(0.3)
        size = self.capture.size
        await asyncio.sleep(seconds)
        check(self.capture.size == size, f"{label}: no sample reaches the output for {seconds} s")

    async def stop(self, label):
        if self.player.state != "idle":
            await self.player.call("media_stop")
            await until(lambda: self.player.state == "idle", f"{label}: idle after media_stop")
        await until(lambda: not self.source.open, f"{label}: the source sees every connection closed", 6)

    def segments(self, mark):
        return audio.segments(self.agent.lines[mark:])

    def tone_of(self, begin, end=None):
        return flow.dominant(self.capture.read(begin, end), FORMAT.channels, FORMAT.rate)

    def stayed_playing(self, label):
        check(
            self.player.state == "playing" and set(self.player.states) <= {"playing"},
            f"{label}: the state stayed playing ({self.player.states})",
        )

    def untouched(self, connections, label):
        check(
            len(self.source.connections) == connections and len(self.source.open) == 1,
            f"{label}: no new request to the server",
        )

    def resumed_at(self, size):
        return next((at for at, grown in self.timeline.marks if grown > size), None)

    def continues(self, mark, label, paused, index=0):
        segments = self.segments(mark)
        check(len(segments) >= index + 2, f"{label}: the resume starts a new capture segment ({len(segments)})")
        found = flow.continuity(self.capture, FORMAT, segments[index][0], paused, segments[index + 1][0])
        check(found["before"] and found["after"], f"{label}: the tone decodes before and after")
        say(f"   {label}: slot {found['before'][1]} before, {found['after'][1]} after ({found['step']:+d} slots)")
        check(-1 <= found["step"] <= MAX_STEP, f"{label}: the stream continues where it stopped ({found['step']:+d} slots)")
        count, bad = found["runs"]
        check(not bad and count >= 8, f"{label}: the slots follow each other after the resume ({count} runs, bad {bad[:3]})")
        check(found["quiet"] <= found["full"] * 0.5, f"{label}: faded in ({found['quiet']} of {found['full']})")
        check(found["settled"] >= found["full"] * 0.9, f"{label}: full level after the fade")


def registration(rig):
    player = rig.player
    check(player.state == "idle", "the player is idle at the start")
    features = player.attributes["supported_features"]
    check(features == announcer.FEATURES == 0x36760D, f"the supported features are exactly {announcer.FEATURES:#x} ({features:#x})")
    for name, flag in (
        ("pause", 1), ("volume set", 4), ("volume mute", 8), ("play media", 0x200), ("volume step", 0x400), ("stop", 0x1000),
        ("clear playlist", 0x2000), ("play", 0x4000), ("browse", 0x20000), ("repeat", 0x40000), ("announce", 0x100000),
        ("enqueue", 0x200000),
    ):
        check(features & flag == flag, f"the player supports {name}")


async def music_flow(rig):
    player, timeline = rig.player, rig.timeline
    await player.level(100, False)
    for name in ("mono", "stereo"):
        label = f"Music Assistant flow, {name}"
        mark = await rig.begin(name, label)
        check(len(rig.source.open) == 1 and len(rig.source.seen(name)) >= 1, f"{label}: one open connection")
        asked = time.monotonic()
        await player.call("media_pause")
        await until(lambda: player.state == "paused", f"{label}: paused")
        await asyncio.sleep(0.6)
        size = rig.capture.size
        check(size == timeline.size_at(asked + PAUSE_STOP_S), f"{label}: the capture stops within {int(PAUSE_STOP_S * 1000)} ms of pause")
        await rig.silent(1.5, f"{label}, paused")
        check(len(rig.source.open) == 1 and rig.agent.count(mark, "media: ended") == 0, f"{label}: the connection stays open")
        check(player.state == "paused", f"{label}: still paused")
        await player.call("media_play")
        await until(lambda: player.state == "playing", f"{label}: playing again")
        await rig.grows(1.0, f"{label}: samples follow")
        rig.continues(mark, label, size)
        check(len(rig.source.seen(name)) == 1, f"{label}: the server saw one request")
        await rig.stop(label)
        check(player.states[-1] == "idle", f"{label}: idle at the end")
        check(rig.agent.count(mark, "media: ended (failed") == 0, f"{label}: nothing failed")

    label = "Music Assistant flow, levels"
    await rig.begin("mono", label)

    async def level():
        await asyncio.sleep(0.7)
        begin = rig.capture.size
        await asyncio.sleep(0.5)
        return flow.peak(flow.left(rig.capture.read(begin, rig.capture.size), FORMAT.channels))

    full = await level()
    await player.level(50, False)
    half = await level()
    check(0.4 * full < half < 0.6 * full, f"{label}: 50 % gives {half} against {full}")
    await player.level(50, True)
    muted = await level()
    check(muted == 0 and player.state == "playing", f"{label}: mute is silent and the state stays playing ({muted})")
    await player.level(50, False)
    back = await level()
    check(abs(back - half) <= half * 0.1 + 2, f"{label}: unmute is back at {back}")
    await player.call("volume_up")
    await until(lambda: round(player.attributes["volume_level"] * 100) == 55, f"{label}: volume up gives 55 %")
    await player.call("volume_down")
    await player.call("volume_down")
    await until(lambda: round(player.attributes["volume_level"] * 100) == 45, f"{label}: volume down twice gives 45 %")
    await player.level(100, False)

    label = "Music Assistant flow, replace and stop"
    before = len(rig.source.connections)
    mark = rig.agent.mark()
    await rig.ma("stereo")
    await rig.agent.wait_for(mark, "media: first block", 20)
    check(len(rig.source.connections) == before + 1, f"{label}: replace opens one new connection")
    await until(lambda: len(rig.source.open) == 1, f"{label}: the old connection is closed", 6)
    check(player.state == "playing", f"{label}: still playing")
    asked = time.monotonic()
    await player.call("media_stop")
    await until(lambda: player.state == "idle", f"{label}: idle")
    say(f"   {label}: idle after {(time.monotonic() - asked) * 1000:.0f} ms")
    await until(lambda: not rig.source.open, f"{label}: the server sees the connection close", 6)
    await rig.silent(0.5, f"{label}, stopped")


async def ceiling(rig):
    label = "output ceiling"
    await rig.player.level(100, False)
    mark = await rig.begin("loudstereo", label)
    await rig.grows(2.0, f"{label}: playing")
    segment = rig.segments(mark)[-1]
    check(segment[1:] == (96_000, 2), f"{label}: the output is 96 kHz stereo {segment[1:]}")
    high = flow.peak(rig.capture.read(segment[0]))
    check(high <= CEILING, f"{label}: no captured sample above {CEILING} ({high})")
    check(high >= CEILING - 25, f"{label}: the full-scale source reaches the ceiling ({high})")
    await rig.stop(label)


async def assist(rig):
    hass, agent, player, timeline, place = rig.hass, rig.agent, rig.player, rig.timeline, rig.place

    async def listening(label):
        call = await core.streaming(hass, agent, label)
        first = call.arrivals[0][0]
        await asyncio.sleep(0.3)
        size = rig.capture.size
        await asyncio.sleep(0.6)
        check(rig.capture.size == size, f"{label}: no media sample reaches the output while the run listens")
        last = timeline.last_growth()
        check(last is not None and last < first, f"{label}: the output stopped {(first - last) * 1000:.0f} ms before the first microphone audio")
        rig.stayed_playing(label)
        return size

    async def finished(label, mark):
        await until(lambda: rig.satellite.state == "idle", f"{label}: the satellite is idle")
        ended = agent.at(mark, "idle, ")
        check(ended is not None, f"{label}: the run ends in the agent's log")
        return ended

    label = "Assist run stopped by the owner"
    mark = await rig.begin("mono", label)
    connections = len(rig.source.connections)
    held = await listening(label)
    run = agent.mark()
    await agent.command("stop")
    ended = await finished(label, run)
    await until(lambda: rig.resumed_at(held) is not None, f"{label}: the media resumes", 12)
    gap = rig.resumed_at(held) - ended
    say(f"   {label}: the media resumes {gap:.2f} s after the run ends")
    check(gap >= RESUME_QUIET_S - 0.05, f"{label}: after at least {RESUME_QUIET_S} s of quiet ({gap:.2f} s)")
    await rig.grows(0.5, f"{label}: samples follow")
    rig.untouched(connections, label)
    rig.stayed_playing(label)
    await rig.stop(label)

    label = "Assist run with an answer"
    mark = await rig.begin("mono", label)
    connections = len(rig.source.connections)
    await place.say("tone 550 1")
    place.begin()
    run = agent.mark()
    await place.run()
    await place.reported(True, label)
    await until(lambda: len(rig.segments(mark)) >= 3, f"{label}: media, the answer and the media again", 12)
    spoken = rig.segments(mark)
    tone = rig.tone_of(spoken[1][0], spoken[2][0])
    check(tone is not None and abs(tone - 550) < 8, f"{label}: the answer is the 550 Hz speech ({tone})")
    await rig.grows(0.5, f"{label}: the media resumes after the answer")
    rig.stayed_playing(label)
    rig.untouched(connections, label)
    gap = rig.resumed_at(spoken[2][0]) - agent.at(run, "idle, ")
    say(f"   {label}: the media resumes {gap:.2f} s after the run ends")
    check(gap >= RESUME_QUIET_S - 0.05, f"{label}: after at least {RESUME_QUIET_S} s of quiet ({gap:.2f} s)")
    await rig.stop(label)

    label = "Assist run aborted by an error"
    mark = await rig.begin("mono", label)
    connections = len(rig.source.connections)
    await place.say("broken")
    place.begin()
    await place.run()
    await place.reported(False, label)
    await until(lambda: len(rig.segments(mark)) >= 2, f"{label}: the media resumes after the failed run", 12)
    await rig.grows(0.5, f"{label}: samples follow")
    rig.stayed_playing(label)
    rig.untouched(connections, label)
    await rig.stop(label)

    label = "media_pause during an Assist run"
    mark = await rig.begin("mono", label)
    connections = len(rig.source.connections)
    await listening(label)
    await player.call("media_pause")
    await until(lambda: player.state == "paused", f"{label}: paused")
    run = agent.mark()
    await agent.command("stop")
    await finished(label, run)
    await rig.silent(RESUME_QUIET_S + 1.5, f"{label}, after the run")
    check(player.state == "paused" and len(rig.source.open) == 1, f"{label}: it stays paused with its connection")
    await player.call("media_play")
    await until(lambda: player.state == "playing", f"{label}: play after the run")
    await rig.grows(0.5, f"{label}: samples follow play")
    check(len(rig.source.connections) == connections, f"{label}: no new request")
    await rig.stop(label)

    label = "media_stop during an Assist run"
    await rig.begin("mono", label)
    await listening(label)
    await player.call("media_stop")
    await until(lambda: player.state == "idle", f"{label}: idle")
    run = agent.mark()
    await agent.command("stop")
    await finished(label, run)
    await until(lambda: not rig.source.open, f"{label}: the connection is closed", 6)
    await rig.silent(RESUME_QUIET_S + 1.5, f"{label}, after the run")
    check(player.state == "idle", f"{label}: idle after the run")
    await core.quiet(hass, agent, f"{label}, after the run")


async def announcements(rig):
    player, place = rig.player, rig.place
    await player.level(100, False)
    cases = (
        ("assist_satellite.announce", 440, lambda: answer.announce(place, message="tone 440 1", preannounce=False)),
        ("play_media with announce", 660, lambda: player.play(announcer.speech("tone 660 1"), announce=True)),
    )
    for name, frequency, send in cases:
        satellite = name.startswith("assist")
        cues = 0 if satellite else 1
        order = "media, announcement, media" if satellite else "media, cue, announcement, media"
        label = f"{name} over media"
        mark = await rig.begin("mono", label)
        connections = len(rig.source.connections)
        place.begin()
        await send()
        if satellite:
            await place.reported(True, label)
        await until(lambda: len(rig.segments(mark)) >= 3 + cues, f"{label}: {order}", 15)
        spoken = rig.segments(mark)
        if cues:
            seconds = (spoken[2][0] - spoken[1][0]) / BYTES_PER_SECOND
            check(abs(seconds - CUE_S) < 0.005, f"{label}: the cue takes {CUE_S} s ({seconds:.3f})")
        tone = rig.tone_of(spoken[1 + cues][0], spoken[2 + cues][0])
        check(tone is not None and abs(tone - frequency) < 8, f"{label}: the announcement is the {frequency} Hz speech ({tone})")
        await rig.grows(0.5, f"{label}: the media resumes")
        rig.stayed_playing(label)
        rig.untouched(connections, label)
        await rig.stop(label)

        label = f"{name} over paused media"
        mark = await rig.begin("mono", label)
        await player.call("media_pause")
        await until(lambda: player.state == "paused", f"{label}: paused")
        await asyncio.sleep(0.5)
        player.states = []
        place.begin()
        await send()
        if satellite:
            await place.reported(True, label)
        await until(lambda: len(rig.segments(mark)) >= 2 + cues, f"{label}: the announcement is played", 15)
        await asyncio.sleep(1.2)
        spoken = rig.segments(mark)
        check(len(spoken) == 2 + cues, f"{label}: nothing else is played ({len(spoken)} segments)")
        tone = rig.tone_of(spoken[-1][0])
        check(tone is not None and abs(tone - frequency) < 8, f"{label}: the announcement is the {frequency} Hz speech ({tone})")
        check(player.state == "paused" and set(player.states) <= {"paused"}, f"{label}: the media stays paused ({player.states})")
        await rig.silent(RESUME_QUIET_S + 1.5, f"{label}, after the announcement")
        check(player.state == "paused" and len(rig.source.open) == 1, f"{label}: paused, with its connection open")
        await rig.stop(label)


async def queue(rig):
    player, agent = rig.player, rig.agent
    await player.level(100, False)

    async def proxied(message, enqueue):
        await player.call(
            "play_media", media_content_id=announcer.speech(message), media_content_type="music", enqueue=enqueue
        )

    label = "two proxied files with enqueue add"
    mark = agent.mark()
    await proxied("tone 440 2", "replace")
    await agent.wait_for(mark, "media: first block", 20)
    await proxied("tone 660 2", "add")
    await until(lambda: agent.count(mark, "media: first block") == 2, f"{label}: the second plays after the first", 30)
    await until(lambda: player.state == "idle", f"{label}: idle after both", 20)
    spoken = rig.segments(mark)
    check(len(spoken) == 2, f"{label}: two sounds ({len(spoken)})")
    first, second = rig.tone_of(spoken[0][0], spoken[1][0]), rig.tone_of(spoken[1][0])
    check(first and second and abs(first - 440) < 8 and abs(second - 660) < 8, f"{label}: 440 Hz, then 660 Hz ({first}, {second})")
    check(agent.count(mark, "media: ended (finished)") == 2, f"{label}: both ended as finished")
    check(player.states[-1] == "idle", f"{label}: the state ends idle ({player.states})")

    label = "clear_playlist"
    mark = agent.mark()
    await proxied("tone 440 4", "replace")
    await agent.wait_for(mark, "media: first block", 20)
    await proxied("tone 660 2", "add")
    await asyncio.sleep(0.3)
    check(len(media.conversions(rig.hass)) <= 2, f"{label}: Home Assistant keeps at most two conversions")
    await player.call("clear_playlist")
    await until(lambda: player.state == "idle", f"{label}: idle after the running item", 25)
    await asyncio.sleep(2.0)
    check(agent.count(mark, "media: first block") == 1, f"{label}: the pending item is dropped")
    check(len(rig.segments(mark)) == 1, f"{label}: one sound only")

    label = "repeat one"
    mark = agent.mark()
    await rig.ma("finite-1")
    await player.call("repeat_set", repeat="one")
    await until(lambda: agent.count(mark, "media: ended (finished)") >= 3, f"{label}: the item plays again and again", 30)
    check(len(rig.source.seen("finite-1")) >= 3, f"{label}: the origin is asked again each time")
    check(player.attributes.get("repeat") == "one", f"{label}: Home Assistant shows repeat one")
    await player.call("repeat_set", repeat="off")
    await until(lambda: player.state == "idle", f"{label}: repeat off lets it end", 10)
    count = agent.count(mark, "media: ended (finished)")
    await asyncio.sleep(2.5)
    check(agent.count(mark, "media: ended (finished)") == count, f"{label}: nothing plays again after repeat off")
    check(player.attributes.get("repeat") == "off", f"{label}: Home Assistant shows repeat off")


async def failures(rig):
    player, agent = rig.player, rig.agent
    for name in ("missing", "redirect", "cut", "mp3"):
        mark = agent.mark()
        await rig.ma(name)
        await agent.wait_for(mark, "media: ended (failed", 20)
        await until(lambda: player.state == "idle", f"{name}: idle", 10)
        check(agent.process.process.poll() is None, f"{name}: the agent is alive")
        mark = await rig.begin("finite-2", f"after {name}")
        line = await agent.wait_for(mark, "media: ended (finished)", 10)
        check(line.endswith("after 2.00 s"), f"after {name}: the next item plays whole ({line})")
        await until(lambda: player.state == "idle", f"after {name}: idle", 10)
    mark, began = agent.mark(), time.monotonic()
    player.states = []
    await rig.ma("stall-3")
    await agent.wait_for(mark, "media: the source went silent, asking again", 40)
    say(f"   stall: asked again {time.monotonic() - began:.1f} s after the command")
    line = await agent.wait_for(mark, "media: ended (finished)", 15)
    check(line.endswith("after 2.00 s"), f"stall: the item goes on where the source went silent ({line})")
    check(len(rig.source.seen("stall-3")) == 5, "stall: the source was asked until it was back, after three closed connections")
    await until(lambda: player.state == "idle", "stall: idle", 10)
    check(len(player.states) > 1 and set(player.states[:-1]) == {"playing"}, f"stall: the state stays playing until the end ({player.states})")
    check(agent.process.process.poll() is None, "stall: the agent is alive")
    await rig.begin("finite-2", "after stall")
    await until(lambda: player.state == "idle", "after stall: idle", 10)

    label = "an unapproved URL with bypass_proxy"
    mark, size = agent.mark(), rig.capture.size
    await player.call(
        "play_media", media_content_id=rig.other.url("mono"), media_content_type="music", extra={"bypass_proxy": True}
    )
    await agent.wait_for(mark, "output: refused, source not approved", 10)
    await asyncio.sleep(0.5)
    check(not rig.other.requests and not rig.other.connections, f"{label}: nobody fetched it")
    check(player.state == "idle" and rig.capture.size == size, f"{label}: idle and nothing played")
    check(agent.count(mark, "media: first block") == 0, f"{label}: no stream starts")


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agent = source = other = timeline = None
    try:
        answer.watch_reports()
        source = await flow.Flow().start()
        other = await flow.Flow().start()
        await core.add_speech(hass)
        capture = audio.Capture(directory / "capture")
        core.Agent.options = (
            "--output", "simulated-speaker", "--announce-capture", str(capture.path),
            "--announce-source", announcer.PROXY, "--announce-source", answer.SPEECH, "--announce-source", source.base,
        )
        agent = Agent(binary, port, str(key_file))
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        core.Satellite = answer.Satellite
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = satellite.player = media.Player(hass, entity_id, capture)
        await core.quiet_start(hass, agent)
        await agent.command("mute off")
        timeline = flow.Timeline(capture)
        timeline.start()
        rig = Rig(hass, agent, satellite, player, source, other, timeline)
        registration(rig)
        pid = agent.process.process.pid
        before = flow.proc_status(pid)
        await music_flow(rig)
        await ceiling(rig)
        await assist(rig)
        await announcements(rig)
        await queue(rig)
        await failures(rig)
        await rig.begin("mono", "the endless stream")
        await asyncio.sleep(ENDLESS_S)
        await rig.stop("the endless stream")
        after = flow.proc_status(pid)
        say(f"   agent before: {before}, after: {after}")
        growth = after["VmHWM"] - before["VmHWM"]
        check(growth < RSS_GROWTH_KIB, f"the peak memory grew by {growth} KiB")
        check(after["Threads"] <= before["Threads"] + 3, f"threads {before['Threads']} to {after['Threads']}")
        check(agent.count(0, "voice: mute on") == 0, "no pause, hold or announcement muted the voice input")
        check(agent.count(0, "voice: refused") == 0, "the voice input refused no run")
        ports = (source.port, other.port)
    finally:
        if timeline:
            await timeline.stop()
        if agent:
            await agent.kill()
        for server in (source, other):
            if server:
                await server.stop()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    private = (*answer.SECRETS, "/flow", str(directory), *(f":{value}" for value in ports))
    check(not any(text in log for text in private), "no URL, path or address in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    core.run(parser.parse_args().agent, scenario)
