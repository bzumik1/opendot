from pathlib import Path
import subprocess
import sys
import tempfile

import numpy as np

from freeze import checked, sha
from scenes import Bank, convolve, draw, level, room


def residue(root, bank, executable, pin, key, samples, epoch=0):
    if not 16000 <= samples <= 480000:
        raise ValueError("invalid duration")
    checked(executable, pin)
    if bank.path_name != "voice-train-near_miss":
        raise ValueError("training voices only")
    rng = draw("train", key, "playback", epoch=epoch)
    eligible = [
        i
        for i, row in enumerate(bank.items)
        if row["voice"] == "en_US-libritts-high" and row["speaker"] < 700
    ]
    lead = 32000
    ref = np.zeros(lead + samples + 256)
    cursor = 0
    while cursor < len(ref):
        clip = bank[int(rng.choice(eligible))]
        take = min(len(clip), len(ref) - cursor)
        ref[cursor : cursor + take] = clip[:take] / 32768
        cursor += take + int(rng.integers(1600, 4800))
    ref *= 0.65 / np.max(np.abs(ref))
    taps, delay, rt = room(rng)
    path = np.pad(taps[delay:], (int(rng.integers(8, 41)), 0))
    driver = np.tanh(1.7 * ref)
    mics = [convolve(driver, np.pad(path, (i, 0))) * rng.uniform(0.14, 0.2) for i in range(3)]
    frames = np.column_stack([*mics, ref, ref]).astype("<f4")
    subprocess.run([root / "bin/guard.sh", "16"], check=True, stdout=subprocess.DEVNULL)
    with tempfile.TemporaryDirectory(dir=root / "run/bench") as scratch:
        src, dest = Path(scratch) / "in", Path(scratch) / "out"
        frames.tofile(src)
        subprocess.run([executable, src, dest], check=True)
        out = np.fromfile(dest, "<f4")[lead + 256 :]
    if len(out) != samples or not np.isfinite(out).all() or not level(out):
        raise ValueError("invalid simulated residue")
    return out, dict(phase="train", simulated=True, rt60=rt, sha256=sha(out.tobytes()))


if __name__ == "__main__":
    root, prepared, executable = map(Path, sys.argv[1:4])
    bank = Bank(prepared, "voice-train-near_miss")
    x, meta = residue(root, bank, executable, sys.argv[4], "smoke", 64000)
    y, repeat = residue(root, bank, executable, sys.argv[4], "smoke", 64000)
    np.testing.assert_array_equal(x, y)
    print(meta, level(x))
