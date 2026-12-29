import argparse
import array
import asyncio
import base64
import contextlib
import importlib.util
import os
import pathlib
import re
import statistics
import struct
import subprocess
import sys
import tempfile
import time

from aioesphomeapi import (
    APIClient,
    MediaPlayerCommand,
    MediaPlayerEntityFeature,
    MediaPlayerEntityState,
    MediaPlayerFormatPurpose,
    MediaPlayerInfo,
    MediaPlayerState,
    VoiceAssistantEventType,
)


def load(name):
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[name] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[name])
    return sys.modules[name]


check_run = load("check_run")
audio = load("announce_audio")
check = check_run.check
say = check_run.say

MAC = "02:00:00:00:00:01"
TOKEN = "SYNTHETIC-TOKEN-4f1c"
RATE = audio.RATE
RAMP = int(RATE * audio.RAMP_S)
STALL_S = 5.0
NO_HTTPS = "announce: not played, there is no working HTTPS address for it"
IDLE = MediaPlayerState.IDLE
PLAYING = MediaPlayerState.PLAYING
VOLUME = (
    MediaPlayerEntityFeature.VOLUME_SET | MediaPlayerEntityFeature.VOLUME_MUTE | MediaPlayerEntityFeature.VOLUME_STEP
)
PLAYBACK = (
    MediaPlayerEntityFeature.PAUSE
    | MediaPlayerEntityFeature.PLAY_MEDIA
    | MediaPlayerEntityFeature.STOP
    | MediaPlayerEntityFeature.CLEAR_PLAYLIST
    | MediaPlayerEntityFeature.PLAY
    | MediaPlayerEntityFeature.BROWSE_MEDIA
    | MediaPlayerEntityFeature.REPEAT_SET
    | MediaPlayerEntityFeature.MEDIA_ANNOUNCE
    | MediaPlayerEntityFeature.MEDIA_ENQUEUE
)
FIRST_BLOCK = (
    r"announce: first block ([\d.]+) ms after the command \(cue ([\d.]+) ms, source response ([\d.]+) ms, "
    r"decode ([\d.]+) ms\), (\d+) Hz (\d) ch"
)
MEDIA_ENDED = r"media: ended \((.*?)\)(?: after ([\d.]+) s)?$"
ENDED = r"announce: ended \((.*)\) after ([\d.]+) s of stream audio"
SHORT = audio.tone(RATE, 0.5)
SECOND = audio.tone(RATE, 1.0)
SPEECH = audio.tone(16_000, 1.0)


class Source:
    def __init__(self):
        self.requests = []
        self.sent = {}
        self.closed = {}
        self.release = asyncio.Event()

    async def start(self):
        self.server = await asyncio.start_server(self.handle, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        self.approved = f"http://127.0.0.1:{self.port}/announce/"

    def url(self, name, port=None, host="127.0.0.1", prefix="/announce/", scheme="http"):
        return f"{scheme}://{host}:{port or self.port}{prefix}{name}?token={TOKEN}"

    async def handle(self, reader, writer):
        with contextlib.suppress(ConnectionError, asyncio.IncompleteReadError, TimeoutError):
            async with asyncio.timeout(5):
                head = await reader.readuntil(b"\r\n\r\n")
            name = head.split(b" ")[1].decode().split("?")[0].rsplit("/", 1)[-1]
            self.requests.append(name)
            self.sent[name] = 0
            try:
                await getattr(self, f"serve_{name}")(writer)
            finally:
                self.closed[name] = time.monotonic()
        writer.close()

    async def send(self, writer, name, data):
        writer.write(data)
        await writer.drain()
        self.sent[name] += len(data)

    async def chunk(self, writer, name, data):
        await self.send(writer, name, b"%x\r\n" % len(data) + data + b"\r\n")

    async def body(self, writer, name, samples):
        body = audio.wav_header(RATE, 1, len(samples) * 2) + samples.tobytes()
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: %d\r\n\r\n" % len(body))
        return body

    async def serve_short(self, writer):
        await self.send(writer, "short", await self.body(writer, "short", SHORT))

    async def serve_prepared(self, writer):
        body = await self.body(writer, "prepared", SECOND)
        await self.send(writer, "prepared", body[:8192])
        await self.release.wait()
        await self.send(writer, "prepared", body[8192:])

    async def serve_tts(self, writer):
        await asyncio.sleep(0.4)
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\nTransfer-Encoding: chunked\r\n\r\n")
        await self.chunk(writer, "tts", audio.wav_header(16_000, 1))
        speech = SPEECH.tobytes()
        for start in range(0, len(speech), 3200):
            await self.chunk(writer, "tts", speech[start : start + 3200])
            await asyncio.sleep(0.1)
        writer.write(b"0\r\n\r\n")

    async def serve_endless(self, writer):
        writer.write(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        await self.chunk(writer, "endless", audio.wav_header(RATE, 1))
        while True:
            await self.chunk(writer, "endless", SECOND.tobytes())

    async def serve_stall(self, writer):
        await self.send(writer, "stall", b"HTTP/1.1 200 OK\r\n\r\n" + audio.wav_header(RATE, 1) + SHORT.tobytes())
        await asyncio.sleep(STALL_S * 2)

    async def serve_cut(self, writer):
        body = await self.body(writer, "cut", SECOND)
        await self.send(writer, "cut", body[: len(body) // 2])

    async def serve_reset(self, writer):
        body = await self.body(writer, "reset", SECOND)
        await self.send(writer, "reset", body[:8192])
        await asyncio.sleep(0.1)
        writer.transport.abort()

    async def serve_missing(self, writer):
        writer.write(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")

    async def serve_redirect(self, writer):
        writer.write(b"HTTP/1.1 302 Found\r\nLocation: /announce/short\r\nContent-Length: 0\r\n\r\n")

    async def serve_notwav(self, writer):
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\n\r\nID3\x04" + bytes(10))

    async def serve_deep(self, writer):
        header = bytearray(audio.wav_header(RATE, 1))
        header[32:36] = struct.pack("<HH", 3, 24)
        writer.write(b"HTTP/1.1 200 OK\r\n\r\n" + bytes(header) + bytes(3000))


async def until(condition, message, seconds=10):
    try:
        async with asyncio.timeout(seconds):
            while not (result := condition()):
                await asyncio.sleep(0.002)
            return result
    except TimeoutError:
        raise SystemExit(f"FAIL: timeout: {message}") from None


def options(port, key_file, *extra):
    return ["serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC, "--encryption-key-file", key_file, *extra]


class Agent:
    def __init__(self, binary, arguments):
        self.lines = []
        self.process = check_run.Process([binary, *arguments], self.heard, stdin=subprocess.PIPE)

    def heard(self, line):
        self.lines.append(line.rstrip("\n"))

    @property
    def mark(self):
        return len(self.lines)

    async def line(self, pattern, mark, seconds=10):
        def found():
            return next((match for line in self.lines[mark:] if (match := re.search(pattern, line))), None)

        return await until(found, f"agent logs {pattern!r}", seconds)

    def count(self, text, mark=0):
        return sum(text in line for line in self.lines[mark:])

    def rss_kib(self):
        status = pathlib.Path(f"/proc/{self.process.process.pid}/status").read_text()
        return int(re.search(r"VmRSS:\s+(\d+)", status)[1])


class Client:
    def __init__(self, port, key):
        self.api = APIClient("127.0.0.1", port, None, noise_psk=key, client_info="opendot-check")
        self.states = []
        self.frames = []
        self.starts = 0
        self.stops = []

    async def connect(self):
        await self.api.connect(login=True)
        entities, _ = await self.api.list_entities_services()
        players = [entity for entity in entities if isinstance(entity, MediaPlayerInfo)]
        self.player = players[0] if len(players) == 1 else None
        self.api.subscribe_states(self.changed)
        return self

    def changed(self, state):
        if isinstance(state, MediaPlayerEntityState):
            self.states.append(state)

    async def state(self, seen=0, **wanted):
        def found():
            return next(
                (
                    index + 1
                    for index, state in enumerate(self.states)
                    if index >= seen and all(getattr(state, name) == value for name, value in wanted.items())
                ),
                None,
            )

        return await until(found, f"a state with {wanted}")

    def command(self, **arguments):
        self.api.media_player_command(self.player.key, **arguments)

    async def level(self, percent=None, muted=None):
        seen = len(self.states)
        if percent is not None:
            self.command(volume=percent / 100)
        if muted is not None:
            self.command(command=MediaPlayerCommand.MUTE if muted else MediaPlayerCommand.UNMUTE)
        await until(
            lambda: any(
                (percent is None or round(state.volume * 100) == percent) and muted in (None, state.muted)
                for state in self.states[seen:]
            ),
            f"the state shows {percent} %, muted {muted}",
        )

    def listen(self):
        async def start(*_):
            self.starts += 1
            return 0

        async def stop(abort):
            self.stops.append(abort)

        async def frame(data, *_):
            self.frames.append(data)

        self.api.subscribe_voice_assistant(handle_start=start, handle_stop=stop, handle_audio=frame)


class Bench:
    def __init__(self, agent, client, source, capture):
        self.agent = agent
        self.client = client
        self.source = source
        self.capture = capture

    async def announce(self, name, client=None, announcement=True):
        mark, seen = self.agent.mark, len((client or self.client).states)
        sent = time.monotonic()
        (client or self.client).command(media_url=self.source.url(name), announcement=announcement)
        return mark, seen, sent

    async def ended(self, mark, outcome, label, seconds=10, plain=False):
        match = await self.agent.line(MEDIA_ENDED if plain else ENDED, mark, seconds)
        check(match[1] == outcome, f"{label}: {match[1]}, {match[2]} s of stream audio")
        return float(match[2] or 0)

    async def interrupted(self, mark, label, seconds=10):
        await self.ended(mark, "interrupted by the voice input", label, seconds)
        await self.agent.line(r"voice: run \d+ requested", mark, seconds)
        lines = self.agent.lines
        order = [
            index
            for index in range(mark, len(lines))
            if lines[index].startswith("announce: ended") or re.search(r"voice: run \d+ (requested|ready to speak)", lines[index])
        ]
        check(
            lines[order[0]].startswith("announce: ended (interrupted by the voice input)")
            and not any(lines[index].startswith("announce: ended") for index in order[1:]),
            f"{label}: the announcement ends before the run is ready or requested",
        )

    def streams(self, mark):
        return audio.segments(self.agent.lines[mark:])

    def played(self, mark, cue=True):
        if not cue:
            segments = self.streams(mark)
            check(len(segments) == 1 and segments[0][1:] == (RATE, 1), "no cue comes before the stream")
            check(
                not any("(cue " in line for line in self.agent.lines[mark:]),
                "the log has no cue time",
            )
            return array.array("h"), self.capture.read(segments[0][0])
        (cue, cue_rate, _), (stream, *_) = self.streams(mark)[:2]
        check(cue_rate == RATE and stream - cue == 2 * audio.CUE_SAMPLES, "the whole cue comes before the stream")
        return self.capture.read(cue, stream), self.capture.read(stream)

    async def streaming(self, label, client=None, announcement=True):
        mark, seen, _ = await self.announce("endless", client, announcement)
        await (client or self.client).state(seen, state=PLAYING)
        await until(lambda: len(self.streams(mark)) == 1 + bool(announcement), f"{label}: the stream starts")
        start = self.streams(mark)[-1][0]
        await until(lambda: self.capture.size > start + RATE // 2, f"{label}: samples reach the output")
        return mark, start

    async def grows(self, samples, label):
        size = self.capture.size
        await until(lambda: self.capture.size >= size + samples * 2, label)


async def refused_starts(binary, default_binary, port, key_file, source, directory):
    def refusal(binary, *extra, key=key_file):
        arguments = options(port, key, *extra)
        if key is None:
            del arguments[5:7]
        result = subprocess.run([binary, *arguments], capture_output=True, text=True, timeout=10, stdin=subprocess.DEVNULL)
        check(result.returncode == 1 and TOKEN not in result.stderr, "the agent refuses to start")
        return result.stderr

    approved = ["--announce-source", source.approved]
    simulated = ["--output", "simulated"]
    if default_binary:
        check("unknown option --announce-source" in refusal(default_binary, *approved), "the default build has no announcement source")
    for bad in (
        f"https://127.0.0.1:1/{TOKEN}/",
        f"http://localhost:1/{TOKEN}/",
        f"http://192.0.2.1:1/{TOKEN}/",
        f"http://127.0.0.1:1/{TOKEN}",
    ):
        refusal(binary, *simulated, "--announce-source", bad)
    check("needs --output simulated" in refusal(binary, *approved), "a source without the output is refused")
    check("--encryption-key-file" in refusal(binary, *simulated, *approved, key=None), "a source without a key is refused")
    check("need --announce-source" in refusal(binary, *simulated, "--announce-capture", f"{directory}/none"), "a capture without a source is refused")
    taken = directory / "taken"
    taken.write_bytes(b"kept")
    refusal(binary, *simulated, *approved, "--announce-capture", str(taken))
    check(taken.read_bytes() == b"kept" and not (directory / "none").exists(), "a capture never replaces a file")


async def without_source(binary, port, key, key_file):
    agent = Agent(binary, options(port, key_file, "--output", "simulated"))
    await agent.line("serving", 0)
    client = await Client(port, key).connect()
    check(
        client.player.feature_flags == VOLUME and not client.player.supported_formats,
        "without a source the announcer has the volume and the mute only",
    )
    await client.state(state=IDLE)
    seen = len(client.states)
    for announcement in (True, None, False):
        mark = agent.mark
        client.command(media_url=f"http://127.0.0.1:1/{TOKEN}", announcement=announcement)
        await agent.line("output: refused, media and announcements are not supported", mark)
        await client.state(seen, state=IDLE)
        seen = len(client.states)
    await client.api.disconnect()
    await asyncio.to_thread(agent.process.stop)
    return client.player, agent.lines


def check_entity(player, plain):
    check(
        (player.object_id, player.key, player.name) == (plain.object_id, plain.key, plain.name)
        and player.object_id == "announcer",
        "the announcer keeps its identity",
    )
    check(player.feature_flags == VOLUME | PLAYBACK, "it adds pause, play, play media, stop, clear, browse, repeat, announce and enqueue to the volume and the mute")
    check(
        [(f.format, f.sample_rate, f.num_channels, f.purpose, f.sample_bytes) for f in player.supported_formats]
        == [("wav", RATE, 1, MediaPlayerFormatPurpose.DEFAULT, 2), ("wav", 0, 1, MediaPlayerFormatPurpose.ANNOUNCEMENT, 2)],
        "its formats are WAV, mono, 16 bit, at 48 kHz for media and any rate for speech",
    )


async def levels(bench):
    cues = {}
    for percent, muted in ((100, False), (50, False), (7, False), (0, False), (80, True)):
        label = f"{percent} %{', muted' if muted else ''}"
        await bench.client.level(percent, muted)
        mark, seen, _ = await bench.announce("short")
        seen = await bench.client.state(seen, state=PLAYING)
        await bench.client.state(seen, state=IDLE)
        await bench.ended(mark, "finished", label)
        cues[percent, muted], stream = bench.played(mark)
        check(stream == audio.scaled(SHORT, percent, muted), f"{label}: all {len(stream)} samples are the source's, scaled")
    check(max(cues[100, False]) > 8000, "the cue is heard at full volume")
    for (percent, muted), cue in cues.items():
        check(cue == audio.scaled(cues[100, False], percent, muted), f"{percent} %: the cue is scaled too")
    await bench.client.level(100, False)


async def timings(bench, runs):
    rows = {"prepared": [], "tts": []}
    for run in range(runs):
        for name, samples, rate in (("prepared", SECOND, RATE), ("tts", SPEECH, 16_000)):
            bench.source.release.clear()
            mark, seen, sent = await bench.announce(name)
            seen = await bench.client.state(seen, state=PLAYING)
            playing = time.monotonic()
            first = await bench.agent.line(FIRST_BLOCK, mark)
            if name == "prepared":
                check(bench.source.sent[name] == 8192, f"{name} {run + 1}: the first block is decoded while the source holds the rest")
                await bench.client.api.device_info()
            else:
                check(first.group(5, 6) == ("16000", "1") and float(first[3]) >= 400, f"{name} {run + 1}: the source's preparation shows as response time")
            bench.source.release.set()
            await bench.client.state(seen, state=IDLE)
            check(await bench.ended(mark, "finished", f"{name} {run + 1}") == len(samples) / rate, f"{name} {run + 1}: the whole stream is played")
            check(bench.played(mark)[1] == samples, f"{name} {run + 1}: the samples are the source's")
            rows[name].append([*map(float, first.group(2, 3, 4, 1)), (playing - sent) * 1000, (time.monotonic() - playing) * 1000])
    for name, values in rows.items():
        fields = zip(("cue", "response", "decode", "first block", "PLAYING at the client", "PLAYING to IDLE"), zip(*values))
        say(f"  {name}, ms: " + ", ".join(f"{field} {statistics.median(v):.1f} [{min(v):.1f}-{max(v):.1f}]" for field, v in fields))


async def live_changes(bench, announcement=True):
    mark, start = await bench.streaming("live changes", announcement=announcement)
    position, level = 0, (100, False)
    for percent, muted in ((40, False), (40, True), (40, False), (90, False)):
        label = f"{level[0]} %{' muted' * level[1]} to {percent} %{' muted' * muted} while it plays"
        before = (bench.capture.size - start) // 2
        await bench.client.level(percent, muted)
        await bench.grows(RATE // 2, label)
        captured = bench.capture.read(start)[position:]
        original = array.array("h", (SECOND[(position + i) % RATE] for i in range(len(captured))))
        found = audio.change(captured, audio.scaled(original, *level), audio.scaled(original, percent, muted))
        check(found, f"{label}: the output changes")
        first, settled = found
        check(position + first >= before, f"{label}: no sample changes before the command")
        check(position + first <= before + RATE // 4, f"{label}: it changes {(position + first - before) / RATE * 1000:.0f} ms of audio later")
        check(settled - first <= RAMP, f"{label}: exact before, exact again after {max(settled - first, 0) / RATE * 1000:.1f} ms")
        position, level = position + settled, (percent, muted)
    check(not bench.agent.count("announce: ended", mark), "the announcement played through the changes")
    bench.client.command(command=MediaPlayerCommand.STOP)
    await bench.ended(mark, "stopped", "stop after the changes", plain=not announcement)
    await bench.client.level(100, False)


async def stop_and_replace(bench):
    mark, start = await bench.streaming("stop")
    await asyncio.sleep(1)
    began, size, rss = time.monotonic(), bench.capture.size, bench.agent.rss_kib()
    await asyncio.sleep(4)
    pace = (bench.capture.size - size) / 2 / RATE / (time.monotonic() - began)
    check(0.9 < pace < 1.1, f"the output keeps real time ({pace:.3f})")
    check(bench.agent.rss_kib() - rss < 512, f"the memory is steady on an endless stream ({bench.agent.rss_kib()} KiB)")
    ahead = bench.source.sent["endless"] - (bench.capture.size - start)
    check(ahead < 8 << 20, f"the source is held back, {ahead} bytes ahead")
    seen, asked = len(bench.client.states), time.monotonic()
    bench.client.command(command=MediaPlayerCommand.STOP)
    await bench.client.state(seen, state=IDLE)
    took = time.monotonic() - asked
    check(took < 0.5, f"stop: idle after {took * 1000:.0f} ms")
    await bench.ended(mark, "stopped", "stop")
    size = bench.capture.size
    await until(lambda: bench.source.closed.get("endless", 0) > asked, "stop closes the source's connection")
    await asyncio.sleep(0.3)
    check(bench.capture.size == size, "stop: no sample reaches the output afterwards")
    mark, _ = await bench.streaming("replace")
    second, seen, _ = await bench.announce("short")
    await bench.ended(mark, "replaced", "the first announcement")
    await bench.agent.line(r"announce: ended \(finished\)", second)
    await until(lambda: bench.client.states[-1].state == IDLE, "idle after the second announcement")
    check(bench.played(second)[1] == SHORT, "the second announcement is played whole and alone")


async def failures(bench):
    for name, outcome in (
        ("missing", "failed: HTTP status 404"),
        ("redirect", "failed: redirect refused"),
        ("notwav", "failed: not a WAV stream"),
        ("deep", "failed: unsupported WAV format"),
        ("cut", "failed: stream ended early"),
        ("reset", "failed: "),
        ("stall", "failed: stream stalled"),
    ):
        requests = len(bench.source.requests)
        mark, seen, sent = await bench.announce(name)
        match = await bench.agent.line(ENDED, mark, STALL_S + 5)
        check(match[1].startswith(outcome), f"{name}: {match[1]}")
        took = time.monotonic() - sent
        check(name != "stall" or STALL_S <= took < STALL_S + 2, f"{name}: after {took:.2f} s")
        await until(lambda: len(bench.client.states) > seen and bench.client.states[-1].state == IDLE, f"{name}: idle")
        if name in ("cut", "stall"):
            samples = bench.played(mark)[1]
            check(len(samples) > 20_000 and samples == SECOND[: len(samples)], f"{name}: what came is played, {len(samples)} samples")
        check(bench.source.requests[requests:] == [name], f"{name}: one request")
        mark, _, _ = await bench.announce("short")
        await bench.ended(mark, "finished", f"the announcement after {name}")
        check(bench.played(mark)[1] == SHORT, f"the announcement after {name}: played whole")


async def plain_media(bench):
    client = bench.client
    for percent, muted in ((100, False), (35, False), (80, True)):
        await client.level(percent, muted)
        for flag in (None, False):
            label = f"plain media, announcement {'unset' if flag is None else 'false'}, {percent} %{', muted' if muted else ''}"
            mark, seen, _ = await bench.announce("short", announcement=flag)
            seen = await client.state(seen, state=PLAYING)
            await client.state(seen, state=IDLE)
            await bench.ended(mark, "finished", label, plain=True)
            stream = bench.played(mark, cue=False)[1]
            check(stream == audio.scaled(SHORT, percent, muted), f"{label}: all {len(stream)} samples are the source's, scaled, with no cue")
    await client.level(100, False)
    mark, start = await bench.streaming("plain media", announcement=None)
    seen, asked = len(client.states), time.monotonic()
    client.command(command=MediaPlayerCommand.STOP)
    await client.state(seen, state=IDLE)
    check(time.monotonic() - asked < 0.5, "plain media: stop is idle within 0.5 s")
    await bench.ended(mark, "stopped", "plain media: stop", plain=True)
    size = bench.capture.size
    await asyncio.sleep(0.3)
    check(bench.capture.size == size, "plain media: no sample reaches the output after stop")
    mark, start = await bench.streaming("plain media", announcement=None)
    second, seen, _ = await bench.announce("short")
    await bench.agent.line(r"announce: ended \(finished\)", second)
    check(not bench.agent.count("media: ended", mark), "an announcement over plain media does not end the media")
    check(bench.played(second)[1] == SHORT, "the announcement over plain media has its cue and is played whole")
    held = bench.capture.size
    await until(lambda: bench.capture.size > held + RATE, "the plain media resumes after the announcement")
    check(client.states[-1].state == PLAYING, "the player shows playing through the announcement and after it")
    client.command(command=MediaPlayerCommand.STOP)
    await bench.ended(mark, "stopped", "plain media after the announcement", plain=True)
    await client.state(seen, state=IDLE)
    requests = bench.source.requests.count("missing")
    mark, seen, _ = await bench.announce("missing", announcement=None)
    await bench.ended(mark, "failed: HTTP status 404", "plain media from a source that answers 404", plain=True)
    await client.state(seen, state=IDLE)
    check(bench.source.requests.count("missing") == requests + 1 and not bench.streams(mark), "plain media that fails plays no cue and no sample")


async def refusals(bench):
    source, size = bench.source, bench.capture.size
    refused = [
        {"media_url": url, "announcement": flag}
        for url in (
            source.url("short", port=source.port + 1),
            source.url("short", prefix="/other/"),
            source.url("short", host="localhost"),
            source.url("short", host="192.0.2.1"),
            source.url("short", scheme="https"),
            source.url("../short"),
            f"http://user:{TOKEN}@127.0.0.1:{source.port}/announce/short",
            f"file:///{TOKEN}",
            "",
        )
        for flag in (True, None, False)
    ]
    mixed = [
        {"media_url": source.url("short"), "announcement": flag, **extra}
        for flag in (True, None, False)
        for extra in ({"volume": 0.5}, {"command": MediaPlayerCommand.MUTE})
    ]
    cases = [(arguments, "source not approved") for arguments in refused] + [
        (arguments, "media comes alone in its command") for arguments in mixed
    ]
    requests = len(source.requests)
    for number, (arguments, reason) in enumerate(cases):
        mark, seen = bench.agent.mark, len(bench.client.states)
        bench.client.command(**arguments)
        await bench.agent.line(f"output: refused, {reason}", mark)
        await bench.client.state(seen, state=IDLE)
        spoken = [line for line in bench.agent.lines[mark:] if "announce:" in line]
        plain = arguments["media_url"].startswith("http://192.0.2.1:")
        check(spoken == [NO_HTTPS] * plain, f"refused command {number + 1}: {reason}")
    await asyncio.sleep(0.2)
    check((len(source.requests), bench.capture.size) == (requests, size), "a refused command opens no connection and plays nothing")
    check(bench.client.states[-1].volume == 1.0 and not bench.client.states[-1].muted, "a refused command changes neither the volume nor the mute")


async def voice_conflict(bench, port, key):
    client, agent = bench.client, bench.agent
    client.listen()
    await agent.line("voice: client subscribed", 0)
    mark, _ = await bench.streaming("announcement before the voice")
    agent.process.send("mute off")
    await agent.line("voice: mute off", mark)
    await asyncio.sleep(0.3)
    check(not client.starts and not agent.count("announce: ended", mark), "the subscription and the unmute start nothing and stop nothing")
    seen = len(client.states)
    agent.process.send("start 900")
    await bench.interrupted(mark, "a voice run starts")
    await client.state(seen, state=IDLE)
    size = bench.capture.size
    await until(lambda: len(client.frames) > 10, "the voice client gets frames")
    other = await Client(port, key).connect()
    other.listen()
    await agent.line("voice: subscription refused", mark)
    requests = len(bench.source.requests)
    for who, sender in (("the voice client", client), ("another client", other)):
        asked, seen, _ = await bench.announce("short", sender, True)
        await agent.line("output: refused, the voice input is open", asked)
        await sender.state(seen, state=IDLE)
        check(True, f"an announcement from {who} is refused during the run")
    count = len(client.frames)
    await until(lambda: len(client.frames) > count + 10, "the frames go on")
    check((client.starts, client.stops, other.starts, other.frames) == (1, [], 0, []), "the run and its only client are untouched")
    check((bench.capture.size, len(bench.source.requests)) == (size, requests), "nothing is played or fetched while the input is open")
    agent.process.send("stop")
    await agent.line("voice: run .* stopped", mark)
    client.api.send_voice_assistant_event(VoiceAssistantEventType.VOICE_ASSISTANT_RUN_END, None)
    await asyncio.sleep(0.5)
    check(bench.capture.size == size and client.starts == 1, "after the run nothing starts by itself")
    asked, _, _ = await bench.announce("short", other)
    await bench.ended(asked, "finished", "an announcement after the run")
    check(bench.played(asked)[1] == SHORT, "it is played whole")
    mark, _ = await bench.streaming("plain media before the voice", announcement=None)
    seen, frames = len(client.states), len(client.frames)
    agent.process.send("start 900")
    await agent.line(r"voice: run \d+ requested", mark)
    await until(lambda: client.starts == 2 and len(client.frames) > frames + 10, "the second run starts and its frames reach the client")
    await asyncio.sleep(0.3)
    held = bench.capture.size
    await asyncio.sleep(0.5)
    check(bench.capture.size == held, "plain media is held while the run is open, no sample reaches the output")
    check(not agent.count("media: ended", mark) and client.states[-1].state == PLAYING, "plain media is held, not ended, and the player shows playing")
    asked, seen, _ = await bench.announce("short", client, None)
    await asyncio.sleep(0.5)
    check(not agent.count("output: refused", asked) and bench.capture.size == held, "new plain media during the run is accepted and held")
    await bench.ended(asked, "stopped", "the held plain media that the new one replaced", plain=True)
    asked = agent.mark
    agent.process.send("stop")
    await agent.line("voice: run .* stopped", mark)
    client.api.send_voice_assistant_event(VoiceAssistantEventType.VOICE_ASSISTANT_RUN_END, None)
    await bench.ended(asked, "finished", "the held plain media plays after the run", plain=True)
    check(client.starts == 2, "after the run nothing starts by itself")
    await other.api.disconnect()


async def reconnect(bench, port, key):
    await bench.client.level(30, False)
    mark, start = await bench.streaming("reconnect")
    await bench.client.api.disconnect()
    await bench.agent.line(": closed", mark)
    await bench.grows(RATE // 2, "the announcement goes on without a client")
    bench.client = client = await Client(port, key).connect()
    await client.state(state=PLAYING)
    check(round(client.states[0].volume * 100) == 30 and client.states[0].state == PLAYING, "the new connection gets the playing state and the volume first")
    samples = bench.capture.read(start)
    expected = audio.scaled(SECOND, 30)
    check(all(samples[i] == expected[i % RATE] for i in range(len(samples))), "no sample is lost or changed by the reconnection")
    seen = len(client.states)
    client.command(command=MediaPlayerCommand.STOP)
    await client.state(seen, state=IDLE)
    await bench.ended(mark, "stopped", "stop from the new connection")
    check(not bench.agent.count("requested", mark), "the reconnection starts no voice run")


async def suite(binary, default_binary, port, runs, directory):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = directory / "key"
    key_file.touch(0o600)
    key_file.write_text(f"{MAC} {key}\n")
    source = Source()
    await source.start()
    await refused_starts(binary, default_binary, port, str(key_file), source, directory)
    plain, lines = await without_source(binary, port, key, str(key_file))
    capture = audio.Capture(directory / "capture")
    agent = Agent(
        binary,
        options(
            port, str(key_file), "--output", "simulated", "--voice", "synthetic",
            "--announce-source", source.approved, "--announce-capture", str(capture.path),
        ),
    )
    await agent.line("serving", 0)
    check(agent.count("software output only") == 1, "the agent says that it plays to the software output only")
    check(capture.path.stat().st_mode & 0o777 == 0o600, "only the owner reads the capture")
    client = await Client(port, key).connect()
    check_entity(client.player, plain)
    await client.state(state=IDLE)
    bench = Bench(agent, client, source, capture)
    await levels(bench)
    await timings(bench, runs)
    await live_changes(bench)
    await live_changes(bench, None)
    await stop_and_replace(bench)
    await plain_media(bench)
    await failures(bench)
    await refusals(bench)
    check(not agent.count("requested"), "no announcement started a voice run")
    await voice_conflict(bench, port, key)
    await reconnect(bench, port, key)
    await bench.client.api.disconnect()
    await asyncio.to_thread(agent.process.stop)
    source.server.close()
    log = "\n".join(lines + agent.lines)
    check(
        not any(secret in log for secret in (TOKEN, key, "http:", "https:", "/announce", "localhost", "192.0.2.1", str(directory))),
        "no address, path, token or key in the agent's log",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--default-build")
    parser.add_argument("--port", type=int, default=16063)
    parser.add_argument("--runs", type=int, default=2)
    arguments = parser.parse_args()

    async def guarded():
        with tempfile.TemporaryDirectory() as directory:
            await suite(arguments.binary, arguments.default_build, arguments.port, arguments.runs, pathlib.Path(directory))

    check_run.run(guarded)


if __name__ == "__main__":
    main()
