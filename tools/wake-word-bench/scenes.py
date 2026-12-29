import hashlib
import json

import numpy as np

from freeze import checked, sha

BANKS = {
    "speech-train": "95b0eee698cbf25f0f712c8968498b2bf0d81376f8674fce0590d8a5ef5589dd",
    "speech-test": "60fe53a54fcf0092da2af91105bf45f6a426d10ad37ffdf494fb09eb506e77ed",
    "noise-test": "5d9a8b330f180127ead77f54158c1e21f48aa2b81b55cd45a59c09177ccbcdb5",
    "voice-validate-near_miss": "7d55c992c4838afd2cc3ad4eb7f7fb86de229b7f6b63d1ea5dcdcbc38ee9fb69",
    "voice-train-near_miss": "32fedced95ef566fbfb3bbd8c15098740babc510756b75b4e400b052b17cc10d",
    "speech-validate": "52268c681419625004c3c421c78f2a91b868be18b2bc1575e6b5f57feafac376",
    "noise-validate": "b91ca72e8b637fd24ee0559ee023639b02821158534a58da038fa46a339efe4d",
    "verify-validate-positive": "b71ab3bf8fdf58aaf2ffe984aa967455fdf7cfc5d0df818118741acda7572475",
    "verify-validate-near_miss": "9f986d377e7d87a1e1d188948d2208ed30579b7e04993c8f6218dd4366b746e5",
    "voice-validate-positive": "544504ca27538e180337b253a0d351f666ce696e3c98e30d0c43771e4b095426",
}


class Bank:
    def __init__(self, path, name):
        self.path_name = name
        index = json.loads(checked(path / (name + ".json"), BANKS[name]))
        self.items = index["items"]
        self.offset = np.cumsum([0] + [r["length"] for r in self.items])
        file = path / (name + ".bin")
        with file.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != index["sha256"]:
                raise ValueError(name)
        self.pcm = np.memmap(file, dtype="<i2", mode="r")
        if len(self.pcm) != self.offset[-1] or index["width"] != 2:
            raise ValueError("invalid index")

    def __getitem__(self, i):
        return self.pcm[self.offset[i] : self.offset[i + 1]]

    def draw(self, rng, n):
        valid = np.flatnonzero(np.diff(self.offset) >= n)
        i = int(rng.choice(valid))
        start = int(rng.integers(len(self[i]) - n + 1))
        return self[i][start : start + n].astype(float), [i, start]


def draw(part, key, panel, occurrence=0, epoch=0):
    seed = sha(f"26001226/{part}/{key}/{panel}/{occurrence}/{epoch}".encode())
    return np.random.default_rng(int(seed[:32], 16))


def room(rng):
    rt = rng.uniform(0.25, 0.6)
    delay = int(rng.integers(24, 189))
    taps = rng.normal(size=round(16000 * rt))
    taps *= np.exp(-np.log(1000) * np.arange(len(taps)) / (rt * 16000))
    taps[:48] = 0
    taps /= np.linalg.norm(taps)
    taps[0] = 10 ** (rng.uniform(-3, 9) / 20)
    return np.pad(taps, (delay, 0)), delay, rt


def convolve(x, taps):
    n = 1 << (len(x) + len(taps) - 2).bit_length()
    return np.fft.irfft(np.fft.rfft(x, n) * np.fft.rfft(taps, n), n)[: len(x)]


def level(x):
    return float(np.sqrt(np.mean(np.square(x))))


def mix(x, background, db):
    frames = x[: len(x) // 160 * 160].reshape(-1, 160)
    energy = np.mean(frames**2, axis=1)
    active = energy >= np.max(energy) * 0.001
    rms = np.sqrt(np.mean(energy[active]))
    background -= background.mean()
    if not level(background) or not rms:
        raise ValueError("silent mix")
    y = x + background * (rms / level(background) * 10 ** (-db / 20))
    gain = min(1.0, 32440 / np.max(np.abs(y)))
    return np.rint(y * gain).astype("<i2"), gain


def condition(key, pcm, panel, bank, dry=False, partition="dev"):
    rng = draw(partition, key, panel)
    x = pcm.astype(float)
    x -= x.mean()
    info = {}
    if dry:
        lead = int(rng.integers(35200, 48001))
        taps, delay, rt = room(rng)
        x = convolve(np.pad(x, (lead, 19200)), taps)
        info.update(start=lead + delay, end=lead + delay + len(pcm), rt60=rt)
    noise, source = bank.draw(rng, len(x))
    snr = rng.uniform(-3, 5) if panel == "severe" else rng.uniform(5, 15)
    y, gain = mix(x, noise, snr)
    return y, dict(info, snr=snr, background=source, gain=gain)


def simulated_tv(key, speech, noise):
    rng = draw("dev", key, "tv")
    x = speech.astype(float)
    x -= x.mean()
    background, _ = noise.draw(rng, min(len(x), 160000))
    y, _ = mix(x, np.resize(background, len(x)), rng.uniform(3, 12))
    return y
