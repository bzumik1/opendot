# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import io
import math

import numpy as np

from .common import canonical, require

RATE = 16000


def generator(*labels):
    seed = hashlib.sha256(canonical(labels)).digest()
    return np.random.Generator(np.random.PCG64(int.from_bytes(seed, "big")))


def decode(data):
    import soundfile

    samples, rate = soundfile.read(io.BytesIO(data), dtype="float64", always_2d=True)
    return resample(samples[:, 0], rate, RATE)


def resample(samples, source, target):
    if source == target or not len(samples):
        return samples
    common = math.gcd(source, target)
    up, down = target // common, source // common
    pad = 64 * down
    size = len(samples) + 2 * pad
    size += -size % down
    padded = np.zeros(size)
    padded[pad : pad + len(samples)] = samples
    spectrum = np.fft.rfft(padded)
    length = size // down * up
    bins = length // 2 + 1
    result = np.zeros(bins, dtype=complex)
    shared = min(bins, len(spectrum))
    result[:shared] = spectrum[:shared]
    changed = np.fft.irfft(result, length) * (length / size)
    start = 64 * up
    return changed[start : start + -(-len(samples) * up // down)]


def to_bytes(samples):
    scaled = np.clip(np.rint(samples * 32768), -32768, 32767)
    return scaled.astype("<i2").tobytes()


def from_bytes(data):
    return np.frombuffer(data, "<i2").astype(np.float64) / 32768


def rms(samples):
    return math.sqrt(float(np.mean(samples * samples))) if len(samples) else 0.0


def decibel(value):
    return 10 ** (value / 20)


def active(samples, below_db=35.0):
    block = RATE // 100
    count = len(samples) // block
    if not count:
        return None
    frames = samples[: count * block].reshape(count, block)
    energy = np.sqrt(np.mean(frames * frames, axis=1))
    peak = float(energy.max())
    if peak <= 1e-4:
        return None
    loud = np.flatnonzero(energy > peak / decibel(below_db))
    return int(loud[0]) * block, (int(loud[-1]) + 1) * block


def convolve(samples, response):
    size = len(samples) + len(response) - 1
    length = 1 << (size - 1).bit_length()
    product = np.fft.rfft(samples, length) * np.fft.rfft(response, length)
    return np.fft.irfft(product, length)[: len(samples)]


def direct_path(response, limit=RATE // 2):
    peak = int(np.argmax(np.abs(response)))
    require(abs(response[peak]) > 0, "a room response is silent")
    start = max(0, peak - RATE // 1000)
    cut = response[start : start + limit]
    return cut / np.abs(cut).max(), peak - start


def reverberate(samples, response):
    peak = int(np.argmax(np.abs(response)))
    wet = convolve(np.concatenate([samples, np.zeros(peak)]), response)[peak:]
    before, after = rms(samples), rms(wet)
    return wet * (before / after) if after else wet


def tilt(samples, amount_db):
    spectrum = np.fft.rfft(samples)
    frequency = np.fft.rfftfreq(len(samples), 1 / RATE)
    octaves = np.log2(np.maximum(frequency, 60.0) / 1000.0)
    return np.fft.irfft(spectrum * decibel(octaves * amount_db), len(samples))


def segment(rng, samples, length):
    if len(samples) < length:
        repeats = -(-length // max(len(samples), 1)) + 1
        samples = np.tile(samples, repeats)
    start = int(rng.integers(0, len(samples) - length + 1))
    return samples[start : start + length]


def add_at_snr(signal, level, noise, snr):
    loudness = rms(noise)
    if loudness <= 1e-6 or level <= 0:
        return signal
    return signal + noise * (level / loudness / decibel(snr))
