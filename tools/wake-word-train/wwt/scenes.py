# SPDX-License-Identifier: MIT OR Apache-2.0
import numpy as np

from .audio import (
    RATE,
    add_at_snr,
    decibel,
    from_bytes,
    reverberate,
    rms,
    segment,
    tilt,
)

LEAD = int(2.2 * RATE)
TAIL = int(0.5 * RATE)
FLOOR_DBFS = (-80.0, -55.0)


class Sources:
    def __init__(self, noise, rir, speech):
        self.noise = noise
        self.rir = rir
        self.speech = speech

    def pick(self, rng, bank, length):
        samples = from_bytes(bank.read(int(rng.integers(len(bank)))))
        return segment(rng, samples, length)


def _uniform(rng, bounds):
    return float(rng.uniform(bounds[0], bounds[1]))


def _finish(rng, samples, level, plan):
    target = decibel(_uniform(rng, plan["level_dbfs"]))
    samples = samples * (target / level) if level > 0 else samples
    floor = decibel(_uniform(rng, FLOOR_DBFS))
    samples = samples + rng.standard_normal(len(samples)) * floor
    peak = float(np.abs(samples).max(initial=0.0))
    return samples * (0.99 / peak) if peak > 0.99 else samples


def phrase(rng, dry, sources, plan, lead=LEAD, tail=TAIL):
    start, end = lead, lead + len(dry)
    scene = np.zeros(end + tail)
    level = rms(dry)
    scene[start:end] = dry
    if rng.random() < plan["context"]:
        gap = int(rng.integers(RATE // 20, RATE // 2))
        length = start - gap
        before = sources.pick(rng, sources.speech, length)
        loudness = rms(before)
        if loudness > 1e-4:
            fade = np.linspace(1.0, 0.0, RATE // 100)
            before[-len(fade) :] *= fade
            scene[:length] = before * (level / loudness * decibel(rng.uniform(-6, 3)))
    if rng.random() < plan["tilt"]:
        scene = tilt(scene, float(rng.uniform(-3, 3)))
    if rng.random() < plan["rir"]:
        response = from_bytes(sources.rir.read(int(rng.integers(len(sources.rir)))))
        scene = reverberate(scene, response)
    level = rms(scene[start:end])
    if rng.random() < plan["noise"]:
        noise = sources.pick(rng, sources.noise, len(scene))
        scene = add_at_snr(scene, level, noise, _uniform(rng, plan["snr_db"]))
    if rng.random() < plan["babble"]:
        noise = sources.pick(rng, sources.speech, len(scene))
        scene = add_at_snr(scene, level, noise, _uniform(rng, plan["babble_snr_db"]))
    return _finish(rng, scene, level, plan), start, end


def speech(rng, samples, sources, plan):
    if rng.random() < plan["speech_rir"]:
        response = from_bytes(sources.rir.read(int(rng.integers(len(sources.rir)))))
        samples = reverberate(samples, response)
    level = rms(samples)
    if rng.random() < plan["speech_noise"]:
        noise = sources.pick(rng, sources.noise, len(samples))
        samples = add_at_snr(
            samples, level, noise, _uniform(rng, plan["speech_snr_db"])
        )
    return _finish(rng, samples, level, plan)


def background(rng, samples, plan):
    return _finish(rng, samples, rms(samples), plan)


def stream(rng, clips):
    parts = []
    for clip in clips:
        parts.append(clip)
        parts.append(np.zeros(int(rng.integers(0, RATE * 3 // 10))))
    return np.concatenate(parts)
