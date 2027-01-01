import argparse
import asyncio
import base64
import importlib.util
import os
import pathlib
import sys
import tempfile
import time

from aioesphomeapi import MediaPlayerCommand as Command
from aioesphomeapi import MediaPlayerEntityFeature as Feature
from aioesphomeapi import MediaPlayerFormatPurpose, MediaPlayerState


def load(name):
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[name] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[name])
    return sys.modules[name]


base = load("announce-check")
flow = load("player_flow")
audio = base.audio
check, say, until, options = base.check, base.say, base.until, base.options
IDLE, PLAYING, PAUSED = MediaPlayerState.IDLE, MediaPlayerState.PLAYING, MediaPlayerState.PAUSED
FEATURES = (
    Feature.PAUSE
    | Feature.VOLUME_SET
    | Feature.VOLUME_MUTE
    | Feature.PLAY_MEDIA
    | Feature.VOLUME_STEP
    | Feature.STOP
    | Feature.CLEAR_PLAYLIST
    | Feature.PLAY
    | Feature.BROWSE_MEDIA
    | Feature.REPEAT_SET
    | Feature.MEDIA_ANNOUNCE
    | Feature.MEDIA_ENQUEUE
)
CEILING = 923
UNUSED = "http://127.0.0.1:9/unused/"
RSS_GROWTH_KIB = 4096
PAUSE_STOP_S = 0.2


class Bench:
    def __init__(self, agent, client, source, capture, fmt):
        self.agent, self.client, self.source, self.capture, self.fmt = agent, client, source, capture, fmt
        self.timeline = flow.Timeline(capture)

    def play(self, name, **extra):
        self.client.command(media_url=self.source.url(name), **extra)

    async def go(self, name, label, **extra):
        seen = len(self.client.states)
        mark = self.agent.mark
        self.play(name, **extra)
        await self.client.state(seen, state=PLAYING)
        await self.agent.line("media: first block", mark)
        return mark

    async def settle(self, label):
        seen = len(self.client.states)
        if self.client.states[-1].state != IDLE:
            self.client.command(command=Command.STOP)
            await self.client.state(seen, state=IDLE)
        await until(lambda: not self.source.open, f"{label}: the source sees every connection closed", 5)

    def segments(self, mark=0):
        return audio.segments(self.agent.lines[mark:])

    async def grows(self, seconds, label):
        size = self.capture.size
        await until(lambda: self.capture.size >= size + int(seconds * self.fmt.rate * self.fmt.channels * 2), label, seconds + 5)


async def entity(bench):
    player = bench.client.player
    check(player.supports_pause is True, "the player supports pause")
    check(player.feature_flags == FEATURES, f"the feature flags are exactly {int(FEATURES):#x}")
    formats = [(f.format, f.sample_rate, f.num_channels, f.purpose, f.sample_bytes) for f in player.supported_formats]
    check(
        formats
        == [
            ("wav", 48000, 1, MediaPlayerFormatPurpose.DEFAULT, 2),
            ("wav", 48000, 1, MediaPlayerFormatPurpose.ANNOUNCEMENT, 2),
        ],
        f"the formats are WAV 48 kHz mono for purposes 0 and 1 {formats}",
    )
    await bench.client.state(state=IDLE)
    check(len(bench.client.states) == 1, "the first state is idle")


async def pause_resume(bench, name, label):
    client, capture, fmt, timeline = bench.client, bench.capture, bench.fmt, bench.timeline
    mark = await bench.go(name, label)
    await bench.grows(1.5, f"{label}: samples reach the output")
    check(len(bench.source.open) == 1, f"{label}: one connection is open")
    seen, asked = len(client.states), time.monotonic()
    client.command(command=Command.PAUSE)
    await client.state(seen, state=PAUSED)
    shown = time.monotonic() - asked
    await asyncio.sleep(0.5)
    size = capture.size
    stopped = timeline.size_at(asked + PAUSE_STOP_S)
    check(
        capture.size == stopped,
        f"{label}: no sample reaches the output more than {int(PAUSE_STOP_S * 1000)} ms after pause (paused after {shown * 1000:.0f} ms)",
    )
    await asyncio.sleep(1.5)
    check(capture.size == size, f"{label}: the output stays silent while paused")
    check(len(bench.source.open) == 1 and bench.agent.count("media: ended", mark) == 0, f"{label}: the connection stays open and nothing ends")
    check(client.states[-1].state == PAUSED, f"{label}: the state stays paused")
    segments = bench.segments(mark)
    before = flow.decode(capture, fmt, segments[0][0], size)
    ok = flow.last_slot(before)
    check(ok is not None, f"{label}: the tone before the pause decodes")
    seen, resumed = len(client.states), time.monotonic()
    client.command(command=Command.PLAY)
    await client.state(seen, state=PLAYING)
    await bench.grows(1.0, f"{label}: samples follow play")
    segments = bench.segments(mark)
    check(len(segments) == 2, f"{label}: the resume starts a second capture segment ({len(segments)})")
    after = flow.decode(capture, fmt, segments[1][0], segments[1][0] + int(1.2 * fmt.rate * fmt.channels * 2))
    first = flow.first_slot(after)
    check(first is not None, f"{label}: the tone after the resume decodes")
    step = flow.delta(ok[1], first[1])
    say(f"   {label}: slot {ok[1]} before the pause, {first[1]} after the resume ({step:+d} slots, {first[0] * 1000:.0f} ms into the segment)")
    check(-1 <= step <= 6, f"{label}: the stream continues where it stopped ({step:+d} slots)")
    count, bad = flow.sequential(after)
    check(bad == [] and count >= 8, f"{label}: the slots follow each other after the resume ({count} runs, bad {bad[:3]})")
    steps = flow.ramp(capture, fmt, segments[1][0], segments[1][0] + int(0.5 * fmt.rate * fmt.channels * 2))
    full = max(steps)
    quiet = max(steps[:2])
    check(quiet <= full * 0.5, f"{label}: the first 20 ms are faded in ({quiet} of {full})")
    check(steps[len(steps) // 2 :][0] >= full * 0.9, f"{label}: full level after the fade")
    seen = len(client.states)
    client.command(command=Command.TOGGLE)
    await client.state(seen, state=PAUSED)
    await asyncio.sleep(0.4)
    size = capture.size
    await asyncio.sleep(0.4)
    check(capture.size == size, f"{label}: toggle pauses")
    seen = len(client.states)
    client.command(command=Command.TOGGLE)
    await client.state(seen, state=PLAYING)
    await bench.grows(0.5, f"{label}: toggle plays")
    return mark


async def volume(bench):
    client, capture, fmt = bench.client, bench.capture, bench.fmt
    await client.level(100, False)
    mark = await bench.go("mono", "volume")
    await bench.grows(1.0, "volume: playing")

    async def level(label, wait=0.6):
        await asyncio.sleep(wait)
        size = capture.size
        await asyncio.sleep(0.5)
        return flow.peak(flow.left(capture.read(size, capture.size), fmt.channels))

    full = await level("full")
    await client.level(50, None)
    half = await level("half")
    check(half < full * 0.6 and half > full * 0.4, f"volume 50 %: the output peak {half} against {full} at 100 %")
    await client.level(None, True)
    muted = await level("muted")
    check(muted == 0, f"mute: silence ({muted})")
    check(client.states[-1].state == PLAYING, "mute: the state stays playing")
    await client.level(None, False)
    back = await level("unmuted")
    check(abs(back - half) <= half * 0.1 + 2, f"unmute: the level is back ({back})")
    seen = len(client.states)
    client.command(command=Command.VOLUME_UP)
    await until(lambda: any(round(s.volume * 100) == 55 for s in client.states[seen:]), "volume up: 55 %")
    seen = len(client.states)
    client.command(command=Command.VOLUME_DOWN)
    client.command(command=Command.VOLUME_DOWN)
    await until(lambda: any(round(s.volume * 100) == 45 for s in client.states[seen:]), "volume down twice: 45 %")
    await client.level(100, False)
    await bench.settle("volume")


async def stop_and_replace(bench):
    client = bench.client
    mark = await bench.go("mono", "stop")
    await bench.grows(1.0, "stop: playing")
    seen, asked = len(client.states), time.monotonic()
    client.command(command=Command.STOP)
    await client.state(seen, state=IDLE)
    check(time.monotonic() - asked < 0.5, f"stop: idle after {(time.monotonic() - asked) * 1000:.0f} ms")
    await bench.agent.line(r"media: ended \(stopped\)", mark)
    await until(lambda: not bench.source.open, "stop: the source sees the connection close", 5)
    size = bench.capture.size
    await asyncio.sleep(0.4)
    check(bench.capture.size == size, "stop: no sample follows")
    first = await bench.go("mono", "replace")
    await bench.grows(0.5, "replace: playing")
    before = len(bench.source.connections)
    second = bench.agent.mark
    bench.play("stereo")
    await bench.agent.line(r"media: ended \(stopped\)", second)
    await bench.agent.line("media: first block", second)
    check(len(bench.source.connections) == before + 1, "replace: one new request")
    await until(lambda: len(bench.source.open) == 1, "replace: only the new connection is open", 5)
    await bench.grows(0.5, "replace: the stereo stream plays")
    check(bench.client.states[-1].state == PLAYING, "replace: the state stays playing")
    await bench.settle("replace")


async def ceiling(bench):
    await bench.client.level(100, False)
    mark = await bench.go("loud", "ceiling")
    await bench.grows(2.0, "ceiling: playing")
    segments = bench.segments(mark)
    check(segments[-1][1:] == (96000, 2), f"ceiling: the output is 96 kHz stereo {segments[-1][1:]}")
    samples = bench.capture.read(segments[0][0])
    high = flow.peak(samples)
    check(high <= CEILING, f"ceiling: no captured sample above {CEILING} ({high})")
    check(high >= CEILING - 25, f"ceiling: the full-scale source reaches the ceiling ({high})")
    check(not bench.agent.count("ceiling:", mark), "ceiling: the agent latched no failure")
    await bench.settle("ceiling")


async def queue(bench, private):
    client = bench.client
    mark = await bench.go("finite-2", "queue")
    client.command(media_url=bench.source.url("finite-2"), command=Command.ENQUEUE)
    await until(lambda: bench.agent.count("media: ended (finished)", mark) == 2, "queue: both items end", 25)
    await until(lambda: client.states[-1].state == IDLE, "queue: idle after both", 5)
    check(bench.agent.count("media: first block", mark) == 2, "queue: two items played one after the other")
    check(len(bench.source.seen("finite-2")) == 2, "queue: the second item was fetched once")
    mark = await bench.go("finite-3", "clear")
    client.command(media_url=bench.source.url("finite-1"), command=Command.ENQUEUE)
    client.command(media_url=bench.source.url("finite-1"), command=Command.ENQUEUE)
    await asyncio.sleep(0.3)
    client.command(command=Command.CLEAR_PLAYLIST)
    await until(lambda: bench.agent.count("media: ended (finished)", mark) == 1, "clear: the running item ends", 15)
    await asyncio.sleep(2.0)
    check(bench.agent.count("media: first block", mark) == 1, "clear: the pending items are dropped")
    check(client.states[-1].state == IDLE, "clear: idle after the running item")
    client.command(command=Command.REPEAT_ONE)
    if private:
        mark, requests = bench.agent.mark, len(bench.source.requests)
        bench.play("finite-1.5")
        await bench.agent.line(r"media: ended \(finished\)", mark, 10)
        await asyncio.sleep(2.5)
        check(bench.source.requests[requests:] == ["finite-1.5"], "repeat one: an item from a private source plays once")
        client.command(command=Command.REPEAT_OFF)
        return
    mark = await bench.go("finite-1", "repeat")
    seen = len(client.states)
    await until(lambda: bench.agent.count("media: ended (finished)", mark) >= 3, "repeat one: the item plays again and again", 25)
    check(all(state.state == PLAYING for state in client.states[seen:]), "repeat one: the state stays playing between the items")
    client.command(command=Command.REPEAT_OFF)
    await until(lambda: client.states[-1].state == IDLE, "repeat off: the item ends and the player is idle", 10)
    count = bench.agent.count("media: ended (finished)", mark)
    await asyncio.sleep(2.5)
    check(bench.agent.count("media: ended (finished)", mark) == count, "repeat off: nothing plays again")
    check(len(bench.source.seen("finite-1")) >= 3, "repeat one: the source was asked again each time")


async def failures(bench, private):
    client = bench.client
    for name, text in (
        ("missing", "failed: HTTP status 404"),
        ("redirect", "failed"),
        ("cut", "failed"),
        ("mp3", "failed"),
    ):
        mark, requests = bench.agent.mark, len(bench.source.requests)
        bench.play(name)
        await bench.agent.line(rf"media: ended \({text}", mark, 20)
        await until(lambda: client.states[-1].state == IDLE, f"{name}: idle", 10)
        check(bench.source.requests[requests:] == [name], f"{name}: one request")
        check(bench.agent.process.process.poll() is None, f"{name}: the agent is alive")
        mark = await bench.go("finite-1", f"after {name}")
        await bench.agent.line(r"media: ended \(finished\)", mark, 10)
    await until(lambda: client.states[-1].state == IDLE, "before stall: idle", 10)
    seen, mark, began = len(client.states), bench.agent.mark, time.monotonic()
    bench.play("stall-3")
    if private:
        await bench.agent.line(r"media: ended \(failed", mark, 40)
        say(f"   stall: failed {time.monotonic() - began:.1f} s after the command")
    else:
        await bench.agent.line("media: the source went silent, asking again", mark, 40)
        say(f"   stall: asked again {time.monotonic() - began:.1f} s after the command")
        await bench.agent.line(r"media: ended \(finished\) after 2\.00 s", mark, 10)
    asked = len(bench.source.seen("stall-3"))
    check(asked == (1 if private else 5), f"stall: {asked} requests")
    await until(lambda: client.states[-1].state == IDLE, "stall: idle", 10)
    states = [state.state for state in client.states[seen:]]
    check(len(states) > 1 and set(states[:-1]) == {PLAYING}, f"stall: the state stays playing until the end ({states})")
    mark = await bench.go("finite-1", "after stall")
    await bench.agent.line(r"media: ended \(finished\)", mark, 10)


async def unapproved(bench, other):
    client = bench.client
    requests = len(other.requests)
    mark = bench.agent.mark
    client.command(media_url=other.url("mono"))
    await bench.agent.line("output: refused, source not approved", mark)
    await asyncio.sleep(0.5)
    check(len(other.requests) == requests and not other.connections, "an unapproved source: nobody fetched it")
    check(client.states[-1].state == IDLE, "an unapproved source: idle")


async def media_only(bench):
    requests, mark, size = len(bench.source.requests), bench.agent.mark, bench.capture.size
    bench.play("mono", announcement=True)
    await bench.agent.line("output: refused, source not approved", mark)
    await asyncio.sleep(0.5)
    check(
        len(bench.source.requests) == requests and bench.capture.size == size,
        "an announcement from the private media source: refused and not fetched",
    )


async def suite(binary, port, directory, private):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = directory / "key"
    key_file.touch(0o600)
    key_file.write_text(f"{base.MAC} {key}\n")
    host = private or "127.0.0.1"
    source = await flow.Flow(host=host).start()
    other = await flow.Flow(host=host).start()
    capture = audio.Capture(directory / "capture")
    agent = base.Agent(
        binary,
        options(
            port, str(key_file), "--output", "simulated-speaker", "--voice", "synthetic",
            *(("--media-source", source.base, "--announce-source", UNUSED) if private else ("--announce-source", source.base)),
            "--announce-capture", str(capture.path),
        ),
    )
    await agent.line("serving", 0)
    client = await base.Client(port, key).connect()
    bench = Bench(agent, client, source, capture, flow.Format(96000, 2))
    bench.timeline.start()
    await entity(bench)
    before = flow.proc_status(agent.process.process.pid)
    await client.level(100, False)
    await pause_resume(bench, "mono", "mono stream")
    await bench.settle("mono stream")
    await pause_resume(bench, "stereo", "stereo stream")
    await bench.settle("stereo stream")
    await volume(bench)
    await stop_and_replace(bench)
    await ceiling(bench)
    await queue(bench, private)
    await failures(bench, private)
    await unapproved(bench, other)
    if private:
        await media_only(bench)
    mark = await bench.go("mono", "endless")
    await asyncio.sleep(20)
    await bench.settle("endless")
    after = flow.proc_status(agent.process.process.pid)
    say(f"   agent before: {before}, after: {after}")
    check(after["VmHWM"] - before["VmHWM"] < RSS_GROWTH_KIB, f"the peak memory grew by {after['VmHWM'] - before['VmHWM']} KiB")
    check(after["Threads"] <= before["Threads"] + 3, f"threads {before['Threads']} to {after['Threads']}")
    await bench.timeline.stop()
    await client.api.disconnect()
    await asyncio.to_thread(agent.process.stop)
    await source.stop()
    await other.stop()
    log = "\n".join(agent.lines)
    secrets = ("http:", "https:", "/flow", f":{source.port}", f":{other.port}", str(directory), key, *([private] if private else []))
    check(not any(text in log for text in secrets), "no URL, path or key in the agent's log")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16073)
    parser.add_argument("--media-address")
    arguments = parser.parse_args()

    async def guarded():
        with tempfile.TemporaryDirectory() as directory:
            await suite(arguments.binary, arguments.port, pathlib.Path(directory), arguments.media_address)

    base.check_run.run(guarded)


if __name__ == "__main__":
    main()
