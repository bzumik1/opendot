import array
import asyncio
import math
import pathlib
import re
import struct
import time

from aiohttp import web

RATE = 48_000
SLOT = 0.1
SLOT_SAMPLES = int(RATE * SLOT)
BASE = 1013.0
STEP = 53.0
SLOTS = 32
CHUNK = 0.05
BURST = 3.0
NORMAL = 8000
FULL = 32767
FADE_IN = 0.2


def header(channels, data_size=None):
    size = 0xFFFFFFFF if data_size is None else data_size
    riff = 0xFFFFFFFF if data_size is None else data_size + 36
    return (
        b"RIFF"
        + struct.pack("<I", riff)
        + b"WAVEfmt "
        + struct.pack("<IHHIIHH", 16, 1, channels, RATE, RATE * channels * 2, channels * 2, 16)
        + b"data"
        + struct.pack("<I", size)
    )


def frequency(slot):
    return BASE + STEP * (slot % SLOTS)


def table(amplitude):
    return [
        array.array("h", (round(amplitude * math.sin(2 * math.pi * frequency(i) * n / RATE)) for n in range(SLOT_SAMPLES)))
        for i in range(SLOTS)
    ]


TABLES = {}


def tone(first, count, channels, amplitude):
    if amplitude not in TABLES:
        TABLES[amplitude] = table(amplitude)
    tables, out, n = TABLES[amplitude], array.array("h"), first
    while n < first + count:
        slot, offset = divmod(n, SLOT_SAMPLES)
        take = min(SLOT_SAMPLES - offset, first + count - n)
        piece = tables[slot % SLOTS][offset : offset + take]
        if channels == 2:
            both = array.array("h", bytes(4 * take))
            both[0::2] = piece
            both[1::2] = piece
            piece = both
        out.extend(piece)
        n += take
    return out.tobytes()


class Connection:
    def __init__(self, name):
        self.name = name
        self.sent = 0
        self.open = True
        self.began = time.monotonic()
        self.ended = None


class Flow:
    def __init__(self, port=0, prefix="/flow/", host="127.0.0.1"):
        self.port, self.prefix, self.host = port, prefix, host
        self.connections = []
        self.requests = []
        self.runner = None

    @property
    def base(self):
        return f"http://{self.host}:{self.port}{self.prefix}"

    def url(self, name):
        return self.base + name

    @property
    def open(self):
        return [c for c in self.connections if c.open]

    def seen(self, name):
        return [c for c in self.connections if c.name == name]

    async def start(self):
        app = web.Application()
        app.router.add_get(self.prefix + "{name:.+}", self.handle)
        self.runner = web.AppRunner(app, access_log=None)
        await self.runner.setup()
        site = web.TCPSite(self.runner, self.host, self.port)
        await site.start()
        self.port = site._server.sockets[0].getsockname()[1]
        return self

    async def stop(self):
        await self.runner.cleanup()

    async def handle(self, request):
        name = request.match_info["name"]
        self.requests.append(name)
        kind, _, argument = name.partition("-")
        if kind == "missing":
            return web.Response(status=404)
        if kind == "redirect":
            return web.Response(status=302, headers={"Location": self.url("mono")})
        connection = Connection(name)
        self.connections.append(connection)
        again = len(self.seen(name)) - 1
        if kind == "stall" and again:
            kind, argument = ("finite", "") if again > int(argument or 0) else ("closed", "")
        try:
            if kind == "closed":
                request.transport.close()
                return web.Response(status=503)
            if kind == "mp3":
                return web.Response(body=b"ID3\x04\x00\x00\x00\x00\x00\x00" + bytes(2000), content_type="audio/mpeg")
            response = web.StreamResponse(headers={"Content-Type": "audio/wav"})
            if kind in ("mono", "stereo", "loud", "loudstereo"):
                return await self.endless(request, response, connection, 2 if "stereo" in kind else 1, FULL if "loud" in kind else NORMAL)
            if kind in ("finite", "cut"):
                seconds = float(argument or 2)
                channels = 1
                total = int(seconds * RATE)
                response.content_length = 44 + total * 2 * channels
                await response.prepare(request)
                await response.write(header(channels, total * 2 * channels))
                limit = total if kind == "finite" else total // 3
                await self.paced(response, connection, 0, limit, channels, NORMAL, burst=BURST)
                if kind == "cut":
                    request.transport.close()
                return response
            if kind == "stall":
                response.enable_chunked_encoding()
                await response.prepare(request)
                await response.write(header(1))
                await response.write(tone(0, SLOT_SAMPLES, 1, NORMAL))
                while request.transport is not None and not request.transport.is_closing():
                    await asyncio.sleep(0.1)
                return response
            return web.Response(status=404)
        finally:
            connection.open = False
            connection.ended = time.monotonic()

    async def endless(self, request, response, connection, channels, amplitude):
        response.enable_chunked_encoding()
        await response.prepare(request)
        await response.write(header(channels))
        await self.paced(response, connection, 0, None, channels, amplitude, burst=BURST)
        return response

    async def paced(self, response, connection, first, limit, channels, amplitude, burst):
        per = int(RATE * CHUNK)
        began = time.monotonic()
        position = first
        try:
            while limit is None or position < limit:
                count = per if limit is None else min(per, limit - position)
                if position / RATE >= burst:
                    due = began + (position / RATE - burst)
                    wait = due - time.monotonic()
                    if wait > 0:
                        await asyncio.sleep(wait)
                    elif wait < -1:
                        began += -wait
                await response.write(tone(position, count, channels, amplitude))
                position += count
                connection.sent = position
        except (ConnectionResetError, ConnectionError):
            pass


def left(samples, channels):
    return samples[0::channels] if channels > 1 else samples


def peak(samples):
    return max((abs(s) for s in samples), default=0)


def levels(samples, channels, rate, window=0.01):
    mono = left(samples, channels)
    step = max(int(rate * window), 1)
    return [peak(mono[i : i + step]) for i in range(0, len(mono) - step + 1, step)]


def measure(mono, rate, begin, end):
    crossings = []
    for i in range(begin + 1, end):
        a, b = mono[i - 1], mono[i]
        if a < 0 <= b:
            crossings.append(i - 1 + (-a) / (b - a))
    if len(crossings) < 3:
        return None
    return (len(crossings) - 1) * rate / (crossings[-1] - crossings[0])


def slots(samples, channels, rate, window=0.02, floor=40):
    mono = left(samples, channels)
    step = int(rate * window)
    found = []
    for begin in range(0, len(mono) - step + 1, step):
        if peak(mono[begin : begin + step]) < floor:
            found.append((begin / rate, None))
            continue
        f = measure(mono, rate, begin, begin + step)
        index = None
        if f is not None:
            guess = round((f - BASE) / STEP)
            if 0 <= guess < SLOTS and abs(f - frequency(guess)) < 12:
                index = guess
        found.append((begin / rate, index))
    return found


def runs(found):
    out = []
    for at, index in found:
        if index is None:
            continue
        if out and out[-1][2] == index and at - out[-1][1] < 0.05:
            out[-1][1] = at
        else:
            out.append([at, at, index])
    return out


def first_slot(found):
    for at, index in found:
        if index is not None:
            return at, index
    return None


def last_slot(found):
    for at, index in reversed(found):
        if index is not None:
            return at, index
    return None


def delta(before, after):
    return (after - before + SLOTS // 2) % SLOTS - SLOTS // 2


def sequential(found):
    marks = runs(found)
    bad = [(a[2], b[2]) for a, b in zip(marks, marks[1:]) if delta(a[2], b[2]) != 1]
    return len(marks), bad


def proc_status(pid):
    out = {}
    for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
        match = re.match(r"(VmHWM|VmRSS|Threads):\s+(\d+)", line)
        if match:
            out[match[1]] = int(match[2])
    return out


class Timeline:
    def __init__(self, capture):
        self.capture = capture
        self.marks = []
        self.task = None

    async def watch(self):
        last = -1
        while True:
            size = self.capture.size
            if size != last:
                self.marks.append((time.monotonic(), size))
                last = size
            await asyncio.sleep(0.004)

    def start(self):
        self.task = asyncio.create_task(self.watch())

    async def stop(self):
        self.task.cancel()
        try:
            await self.task
        except asyncio.CancelledError:
            pass

    def size_at(self, moment):
        found = 0
        for at, size in self.marks:
            if at > moment:
                break
            found = size
        return found

    def last_growth(self):
        return self.marks[-1][0] if self.marks else None

    def grew_between(self, begin, end):
        return self.size_at(end) - self.size_at(begin)


class Format:
    def __init__(self, rate, channels):
        self.rate, self.channels = rate, channels

    def seconds(self, size):
        return size / (2 * self.channels * self.rate)


def decode(capture, fmt, begin, end=None):
    return slots(capture.read(begin, end), fmt.channels, fmt.rate)


def ramp(capture, fmt, begin, end=None):
    return levels(capture.read(begin, end), fmt.channels, fmt.rate)


def dominant(samples, channels, rate):
    mono = left(samples, channels)
    if peak(mono) < 8:
        return None
    return measure(mono, rate, 0, len(mono))


def continuity(capture, fmt, first_begin, paused_size, resume_begin):
    window = int(1.2 * fmt.rate * fmt.channels * 2)
    before = last_slot(decode(capture, fmt, first_begin, paused_size))
    after_slots = decode(capture, fmt, resume_begin, resume_begin + window)
    after = first_slot(after_slots)
    steps = ramp(capture, fmt, resume_begin, resume_begin + int(0.5 * fmt.rate * fmt.channels * 2))
    out = {"before": before, "after": after, "runs": sequential(after_slots)}
    out["full"] = max(steps, default=0)
    out["quiet"] = max(steps[:2], default=0)
    out["settled"] = steps[len(steps) // 2] if steps else 0
    out["step"] = delta(before[1], after[1]) if before and after else None
    return out


async def stamp(lines, mark, pattern):
    while True:
        if any(re.search(pattern, line) for line in lines[mark:]):
            return time.monotonic()
        await asyncio.sleep(0.002)
