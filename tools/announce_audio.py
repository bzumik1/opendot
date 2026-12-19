import array
import asyncio
import math
import pathlib
import re
import struct

RATE = 48_000
UNITY = 1 << 16
RAMP_S = 0.02
CUE_SAMPLES = 7_680
AMPLITUDE = 6000
SEGMENT = re.compile(r"announce: capturing from byte (\d+), (\d+) Hz (\d) ch")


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
    samples = (
        round(AMPLITUDE * math.sin(2 * math.pi * frequency * index / rate)) for index in range(int(rate * seconds))
    )
    return array.array("h", samples)


def scaled(samples, percent, muted=False):
    gain = 0 if muted else percent * UNITY // 100
    return array.array("h", (int(sample * gain / UNITY) for sample in samples))


def segments(lines):
    return [tuple(map(int, match.groups())) for line in lines if (match := SEGMENT.search(line))]


class Capture:
    def __init__(self, path):
        self.path = pathlib.Path(path)

    @property
    def size(self):
        return self.path.stat().st_size

    def read(self, start, end=None):
        with self.path.open("rb") as file:
            file.seek(start)
            data = file.read() if end is None else file.read(end - start)
        samples = array.array("h")
        samples.frombytes(data[: len(data) - len(data) % 2])
        return samples

    async def aread(self, start, end=None):
        return await asyncio.to_thread(self.read, start, end)


def change(captured, before, after):
    first = next((i for i, (seen, old) in enumerate(zip(captured, before)) if seen != old), None)
    if first is None:
        return None
    last = next((i for i in range(len(captured) - 1, -1, -1) if captured[i] != after[i]), first - 1)
    return first, last + 1
