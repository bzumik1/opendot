import argparse
import asyncio
import math
import re
import statistics
import struct
import subprocess
import sys
import threading
import time

from aioesphomeapi import (
    APIClient,
    MediaPlayerCommand,
    MediaPlayerEntityFeature,
    MediaPlayerEntityState,
    MediaPlayerFormatPurpose,
    MediaPlayerInfo,
    MediaPlayerState,
    SensorInfo,
)

MAC = "02:00:00:00:00:01"
TOKEN = "SYNTHETIC-TOKEN-4f1c"
STALL_S = 5.0
FEATURES = (
    MediaPlayerEntityFeature.PLAY_MEDIA
    | MediaPlayerEntityFeature.STOP
    | MediaPlayerEntityFeature.MEDIA_ANNOUNCE
)
FIRST_BLOCK = re.compile(
    r"announce: first block ([\d.]+) ms after the command \(cue ([\d.]+) ms, source response ([\d.]+) ms, decode ([\d.]+) ms\), (\d+) Hz (\d) ch"
)
ENDED = re.compile(r"announce: ended \(([^)]*)\) after ([\d.]+) s of stream audio")


def check(condition, message):
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    print(f"ok: {message}")


def wav_header(rate, channels, data_size=None):
    size = 0xFFFFFFFF if data_size is None else data_size
    riff = 0xFFFFFFFF if data_size is None else data_size + 36
    return (
        b"RIFF"
        + struct.pack("<I", riff)
        + b"WAVEfmt "
        + struct.pack("<IHHIIHH", 16, 1, channels, rate, rate * channels * 2, channels * 2, 16)
        + b"data"
        + struct.pack("<I", size)
    )


def tone(rate, seconds, frequency=440.0):
    count = int(rate * seconds)
    return b"".join(
        struct.pack("<h", int(6000 * math.sin(2 * math.pi * frequency * i / rate))) for i in range(count)
    )


class Source:
    def __init__(self):
        self.requests = []
        self.sent = {}
        self.closed = {}
        self.release = asyncio.Event()
        self.prepared = wav_header(48_000, 1, 96_000 * 2) + tone(48_000, 2.0)

    async def start(self):
        self.server = await asyncio.start_server(self.handle, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]

    def url(self, name, port=None, host="127.0.0.1", prefix="/announce/", scheme="http"):
        return f"{scheme}://{host}:{port or self.port}{prefix}{name}?token={TOKEN}"

    async def handle(self, reader, writer):
        try:
            head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        except (asyncio.IncompleteReadError, asyncio.TimeoutError, ConnectionError):
            writer.close()
            return
        path = head.split(b" ")[1].decode().split("?")[0]
        name = path.rsplit("/", 1)[-1]
        self.requests.append(path)
        self.sent[name] = 0
        try:
            await getattr(self, "serve_" + name.split(".")[0].replace("-", "_"))(writer, name)
        except (ConnectionError, BrokenPipeError):
            pass
        finally:
            self.closed[name] = time.monotonic()
            writer.close()

    async def send(self, writer, name, data):
        writer.write(data)
        await writer.drain()
        self.sent[name] += len(data)

    async def chunk(self, writer, name, data):
        writer.write(b"%x\r\n" % len(data) + data + b"\r\n")
        await writer.drain()
        self.sent[name] += len(data)

    async def serve_prepared(self, writer, name):
        body = self.prepared
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: %d\r\n\r\n" % len(body))
        await self.send(writer, name, body[:8192])
        await self.release.wait()
        await self.send(writer, name, body[8192:])

    async def serve_quick(self, writer, name):
        body = wav_header(48_000, 1, 9600) + tone(48_000, 0.1)
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)

    async def serve_tts(self, writer, name):
        await asyncio.sleep(0.4)
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\nTransfer-Encoding: chunked\r\n\r\n")
        await self.chunk(writer, name, wav_header(16_000, 1))
        audio = tone(16_000, 1.0)
        for start in range(0, len(audio), 3200):
            await self.chunk(writer, name, audio[start : start + 3200])
            await asyncio.sleep(0.1)
        writer.write(b"0\r\n\r\n")
        await writer.drain()

    async def serve_long(self, writer, name):
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        await self.chunk(writer, name, wav_header(48_000, 1))
        block = tone(48_000, 0.1)
        while True:
            await self.chunk(writer, name, block)

    async def serve_stall(self, writer, name):
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\n\r\n" + wav_header(48_000, 1) + tone(48_000, 0.2))
        await asyncio.sleep(STALL_S * 3)

    async def serve_missing(self, writer, name):
        await self.send(writer, name, b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")

    async def serve_redirect(self, writer, name):
        await self.send(writer, name, b"HTTP/1.1 302 Found\r\nLocation: /announce/quick.wav\r\nContent-Length: 0\r\n\r\n")

    async def serve_notwav(self, writer, name):
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\n\r\nID3\x04" + bytes(10))

    async def serve_deep(self, writer, name):
        header = bytearray(wav_header(48_000, 1))
        header[34:36] = struct.pack("<H", 24)
        header[32:34] = struct.pack("<H", 3)
        await self.send(writer, name, b"HTTP/1.1 200 OK\r\n\r\n" + bytes(header) + bytes(3000))


class Agent:
    def __init__(self, command):
        self.process = subprocess.Popen(command, stderr=subprocess.PIPE, text=True)
        self.lines = []
        self.loop = asyncio.get_running_loop()
        self.changed = asyncio.Event()
        threading.Thread(target=self.drain, daemon=True).start()

    def drain(self):
        for line in self.process.stderr:
            self.lines.append((time.monotonic(), line.rstrip("\n")))
            self.loop.call_soon_threadsafe(self.changed.set)

    async def wait_line(self, pattern, since, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            for stamp, line in self.lines[since:]:
                match = re.search(pattern, line)
                if match:
                    return stamp, match
            left = deadline - time.monotonic()
            if left <= 0:
                raise SystemExit(f"FAIL: no agent line matching {pattern!r}; last lines: {self.lines[-5:]}")
            self.changed.clear()
            try:
                await asyncio.wait_for(self.changed.wait(), left)
            except asyncio.TimeoutError:
                pass

    def rss_kib(self):
        out = subprocess.run(["ps", "-o", "rss=", "-p", str(self.process.pid)], capture_output=True, text=True)
        return int(out.stdout.strip())

    def stop(self):
        self.process.kill()
        self.process.wait()


class States:
    def __init__(self):
        self.items = []
        self.changed = asyncio.Event()

    def __call__(self, state):
        if isinstance(state, MediaPlayerEntityState):
            self.items.append((time.monotonic(), state.state))
            self.changed.set()

    async def wait(self, wanted, since, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            for stamp, state in self.items[since:]:
                if state == wanted:
                    return stamp
            left = deadline - time.monotonic()
            if left <= 0:
                raise SystemExit(f"FAIL: no state {wanted!r}; seen {[s for _, s in self.items[since:]]}")
            self.changed.clear()
            try:
                await asyncio.wait_for(self.changed.wait(), left)
            except asyncio.TimeoutError:
                pass


async def default_build(binary, port, source):
    refused = subprocess.run(
        [binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC, "--announce-source", f"http://127.0.0.1:{source.port}/announce/"],
        capture_output=True,
        text=True,
    )
    check(refused.returncode == 1 and "unknown option --announce-source" in refused.stderr, "default build has no --announce-source")
    agent = Agent([binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC])
    try:
        await agent.wait_line("serving", 0)
        client = APIClient("127.0.0.1", port, None)
        await client.connect(login=True)
        entities, _ = await client.list_entities_services()
        check(not any(isinstance(e, MediaPlayerInfo) for e in entities), "default build lists no media player")
        await client.disconnect()
    finally:
        agent.stop()


async def announce(client, key, agent, states, url):
    lines, seen = len(agent.lines), len(states.items)
    sent = time.monotonic()
    client.media_player_command(key, media_url=url, announcement=True)
    return sent, lines, seen


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--default-binary")
    parser.add_argument("--port", type=int, default=16063)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()

    source = Source()
    await source.start()
    if args.default_binary:
        await default_build(args.default_binary, args.port, source)

    for bad in ["https://127.0.0.1:1/a/", "http://localhost:1/a/", "http://192.0.2.1:1/a/", "http://127.0.0.1:1/a"]:
        result = subprocess.run([args.binary, "serve", "--listen", f"127.0.0.1:{args.port}", "--mac", MAC, "--announce-source", bad], capture_output=True, text=True)
        check(result.returncode == 1 and bad not in result.stderr, f"source {bad} refused at start without echoing it")

    agent = Agent([args.binary, "serve", "--listen", f"127.0.0.1:{args.port}", "--mac", MAC, "--announce-source", f"http://127.0.0.1:{source.port}/announce/"])
    timings = []
    try:
        await agent.wait_line("serving", 0)
        check(any("software output only" in line for _, line in agent.lines), "agent says announcements go to software output only")
        client = APIClient("127.0.0.1", args.port, None)
        await client.connect(login=True)
        entities, _ = await client.list_entities_services()
        players = [e for e in entities if isinstance(e, MediaPlayerInfo)]
        check(len(players) == 1 and any(isinstance(e, SensorInfo) for e in entities), "one media player next to the uptime sensor")
        player = players[0]
        check(player.object_id == "announcer" and player.feature_flags == FEATURES, "media player announces play media, stop and announce")
        purposes = sorted(f.purpose for f in player.supported_formats)
        check(
            purposes == [MediaPlayerFormatPurpose.DEFAULT, MediaPlayerFormatPurpose.ANNOUNCEMENT]
            and all((f.format, f.sample_rate, f.num_channels, f.sample_bytes) == ("wav", 48000, 1, 2) for f in player.supported_formats),
            "formats: wav 48 kHz mono 16-bit for default and announcement",
        )
        states = States()
        client.subscribe_states(states)
        await states.wait(MediaPlayerState.IDLE, 0)
        check(True, "subscribed state starts idle")
        key = player.key

        for run in range(args.runs):
            source.release.clear()
            source.sent.pop("prepared.wav", None)
            sent, lines, seen = await announce(client, key, agent, states, source.url("prepared.wav"))
            playing = await states.wait(MediaPlayerState.PLAYING, seen)
            logged, match = await agent.wait_line(FIRST_BLOCK.pattern, lines)
            held = source.sent.get("prepared.wav", 0)
            if run == 0:
                check(held < len(source.prepared), f"first block decoded with {held} of {len(source.prepared)} body bytes sent")
                before = time.monotonic()
                await client.device_info()
                check(time.monotonic() - before < 0.1, "API answers while an announcement plays")
            source.release.set()
            idle = await states.wait(MediaPlayerState.IDLE, seen + 1, timeout=6)
            _, ended = await agent.wait_line(ENDED.pattern, lines)
            check(ended.group(1) == "finished" and ended.group(2) == "2.00", f"prepared run {run + 1}: finished after 2.00 s of stream audio")
            timings.append(
                {
                    "kind": "prepared",
                    "first_block_ms": float(match.group(1)),
                    "cue_ms": float(match.group(2)),
                    "response_ms": float(match.group(3)),
                    "decode_ms": float(match.group(4)),
                    "client_state_ms": (playing - sent) * 1000,
                    "client_log_ms": (logged - sent) * 1000,
                    "playing_s": idle - playing,
                }
            )

        for run in range(args.runs):
            sent, lines, seen = await announce(client, key, agent, states, source.url("tts.wav"))
            playing = await states.wait(MediaPlayerState.PLAYING, seen)
            logged, match = await agent.wait_line(FIRST_BLOCK.pattern, lines)
            check(match.group(5, 6) == ("16000", "1"), f"tts run {run + 1}: chunked unknown-length 16 kHz stream decoded")
            check(float(match.group(3)) >= 400, "the source's 400 ms preparation shows as response time")
            idle = await states.wait(MediaPlayerState.IDLE, seen + 1, timeout=6)
            _, ended = await agent.wait_line(ENDED.pattern, lines)
            check(ended.group(1) == "finished" and ended.group(2) == "1.00", "tts stream finished after 1.00 s")
            timings.append(
                {
                    "kind": "tts",
                    "first_block_ms": float(match.group(1)),
                    "cue_ms": float(match.group(2)),
                    "response_ms": float(match.group(3)),
                    "decode_ms": float(match.group(4)),
                    "client_state_ms": (playing - sent) * 1000,
                    "client_log_ms": (logged - sent) * 1000,
                    "playing_s": idle - playing,
                }
            )

        sent, lines, seen = await announce(client, key, agent, states, source.url("long.wav"))
        first, _ = await agent.wait_line(FIRST_BLOCK.pattern, lines)
        await asyncio.sleep(1.0)
        rss_start = agent.rss_kib()
        leads = []
        for _ in range(10):
            await asyncio.sleep(0.5)
            leads.append(source.sent["long.wav"] - (time.monotonic() - first) * 96_000)
        rss_end = agent.rss_kib()
        check(rss_end - rss_start < 512, f"memory steady on an endless stream: RSS {rss_start} -> {rss_end} KiB")
        check(max(leads) < 4 << 20 and max(leads[5:]) <= max(leads[:5]) + 400_000, f"source lead bounded by socket buffers: {int(min(leads))}..{int(max(leads))} bytes")
        stop_sent = time.monotonic()
        client.media_player_command(key, command=MediaPlayerCommand.STOP)
        idle = await states.wait(MediaPlayerState.IDLE, seen + 1)
        _, ended = await agent.wait_line(ENDED.pattern, lines)
        await asyncio.sleep(0.3)
        check(ended.group(1) == "stopped" and idle - stop_sent < 0.2, f"stop: idle after {(idle - stop_sent) * 1000:.0f} ms")
        check(abs(float(ended.group(2)) - (stop_sent - first)) < 0.35, f"output paced to real time: {ended.group(2)} s of audio in {stop_sent - first:.2f} s")
        check("long.wav" in source.closed and source.closed["long.wav"] - stop_sent < 0.3, "stop closes the source connection")

        sent, lines, seen = await announce(client, key, agent, states, source.url("long.wav"))
        await agent.wait_line(FIRST_BLOCK.pattern, lines)
        await announce(client, key, agent, states, source.url("quick.wav"))
        _, replaced = await agent.wait_line(ENDED.pattern, lines)
        check(replaced.group(1) == "replaced", "a new announcement replaces the running one")
        await states.wait(MediaPlayerState.IDLE, seen + 1)
        await asyncio.sleep(0.1)
        last = [m for m in (ENDED.search(l) for _, l in agent.lines[lines:]) if m]
        check(len(last) == 2 and last[1].group(1) == "finished" and last[1].group(2) == "0.10", "the replacement plays to its end")

        failures = [
            ("missing.wav", "failed: HTTP status 404"),
            ("redirect.wav", "failed: redirect refused"),
            ("notwav.mp3", "failed: not a WAV stream"),
            ("deep.wav", "failed: unsupported WAV format"),
            ("stall.wav", "failed: stream stalled"),
        ]
        for name, reason in failures:
            requests = len(source.requests)
            sent, lines, seen = await announce(client, key, agent, states, source.url(name))
            stamp, ended = await agent.wait_line(ENDED.pattern, lines, timeout=STALL_S + 5)
            await states.wait(MediaPlayerState.IDLE, seen)
            check(ended.group(1) == reason, f"{name}: {reason}, idle")
            if name == "stall.wav":
                check(STALL_S <= stamp - sent < STALL_S + 1.5, f"stall limit {stamp - sent:.2f} s")
            check(source.requests[requests:] == [f"/announce/{name}"], f"{name}: one request, no redirect followed")
            sent, lines, seen = await announce(client, key, agent, states, source.url("quick.wav"))
            _, ended = await agent.wait_line(ENDED.pattern, lines)
            check(ended.group(1) == "finished", f"after {name} the next announcement plays")
            await states.wait(MediaPlayerState.IDLE, seen + 1)

        refused_urls = [
            source.url("quick.wav", port=source.port + 1),
            source.url("quick.wav", prefix="/other/"),
            source.url("quick.wav", host="localhost"),
            source.url("quick.wav", scheme="https"),
            source.url("../quick.wav"),
            f"http://user:{TOKEN}@127.0.0.1:{source.port}/announce/quick.wav",
        ]
        for url in refused_urls:
            requests, lines, seen = len(source.requests), len(agent.lines), len(states.items)
            client.media_player_command(key, media_url=url, announcement=True)
            await agent.wait_line(r"announce: refused \(source not approved\)", lines)
            await asyncio.sleep(0.1)
            check(len(source.requests) == requests and len(states.items) == seen, "unapproved source: no request, no state change")
        lines = len(agent.lines)
        client.media_player_command(key, media_url=source.url("quick.wav"))
        await agent.wait_line(r"announce: refused, only announcements are handled", lines)

        await client.disconnect()
        log = "\n".join(line for _, line in agent.lines)
        check(TOKEN not in log and "http://" not in log and "/announce/" not in log and "localhost" not in log, "no URL, path or token in the agent log")
        check(all(len(line) < 200 and line.isprintable() for _, line in agent.lines), "agent log lines are short text")
    finally:
        agent.stop()
        source.server.close()

    print("timings (ms; client_* measured by this script, the rest by the agent):")
    for kind in ("prepared", "tts"):
        rows = [t for t in timings if t["kind"] == kind]
        summary = {
            field: f"{statistics.median(r[field] for r in rows):.1f} [{min(r[field] for r in rows):.1f}-{max(r[field] for r in rows):.1f}]"
            for field in ("cue_ms", "response_ms", "decode_ms", "first_block_ms", "client_state_ms", "client_log_ms", "playing_s")
        }
        print(f"  {kind}: " + ", ".join(f"{k} {v}" for k, v in summary.items()))
    print("PASS")


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
