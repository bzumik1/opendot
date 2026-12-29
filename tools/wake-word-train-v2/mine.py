# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import subprocess
import sys
import time

from fit import load, save
from freeze import sha
from inputs import BIN, OUT, digest, open_banks, write, ROOT, SEED
from render import window, DIMS, FLOOR, gain, quantize
from evidence import ASR
import numpy as np
from runtime import Process
from scenes import draw, level

SIZE = 4096
DOMAINS = ("speech-train", "noise-train", "multi-speech-train")


def snapshot(network, sampler, target):
    folder = OUT / "runs" / network.name
    save(folder / f"mining-{target}.npz", network.fold(sampler.representatives()))


def stages(total):
    return [total * k // 12 for k in (2, 4, 7, 10)]


def bank(name, first, total, target):
    if first > target:
        raise ValueError("checkpoint beyond target")
    if first == target:
        return None
    folder = OUT / "runs" / name
    path = None
    for step in stages(total):
        if first >= step:
            path = folder / f"hard-{step}.npy"
    if path is None:
        return None
    if digest(path) != path.with_suffix(".sha256").read_text().strip():
        raise ValueError("hard negatives changed")
    return np.load(path, mmap_mode="r")


def maxima(scores):
    if len(scores) < 3:
        return []
    smooth = np.convolve(scores, np.ones(3), "valid")
    padded = np.pad(smooth, 1, constant_values=-np.inf)
    ids = np.flatnonzero((smooth >= padded[:-2]) & (smooth > padded[2:]))
    chosen = []
    for i in ids[np.argsort(-smooth[ids], kind="stable")]:
        if all(abs(i - j) >= 25 for j in chosen):
            chosen.append(int(i))
            if len(chosen) == 10:
                break
    return [(float(smooth[i]), 104 + 4 * i) for i in chosen]


def scan(pcm, front, predict):
    start = 0
    peaks = []
    while start + 16960 <= len(pcm):
        features = front.features(pcm[start:])
        x = np.pad(features, ((97, 0), (0, 0)), constant_values=-128)
        scores = predict(x[None, :, None, :]).numpy()
        rounded = np.clip(np.rint(scores * 256), 0, 255).astype(np.int32)
        hits = np.flatnonzero(rounded[:-2] + rounded[1:-1] + rounded[2:] > 3 * 128)
        count = int(hits[0]) + 3 if len(hits) else len(scores)
        for value, t in maxima(scores[:count]):
            peaks.append((value, start, t))
        if not len(hits):
            break
        start += (96 + 4 * (count - 1) + 2) * 160
    return peaks


def scaled(pcm, factor):
    return pcm if factor == 1.0 else quantize(pcm.astype(float) * factor)


def scan_item(bank, i, step, front, predict):
    pcm = bank[i]
    factors = [1.0]
    if bank.path_name != "noise-train":
        raw = pcm.astype(float)
        if level(raw) < FLOOR:
            return []
        rng = draw("train", SEED, bank.pin, i, step)
        factors.append(float(gain(raw, rng.uniform(-42, -15))))
    peaks = [(s, r, t, f) for f in factors for s, r, t in scan(scaled(pcm, f), front, predict)]
    chosen = []
    for value, reset, t, factor in sorted(peaks, reverse=True):
        if all(abs((reset - r) + (t - u) * 160) >= 16000 for _, r, u, _ in chosen):
            chosen.append((value, reset, t, factor))
            if len(chosen) == 10:
                break
    return chosen


def predictor(name, params):
    from network import SCALE, conv, layout
    import tensorflow as tf

    @tf.function(input_signature=[tf.TensorSpec([1, None, 1, 40], tf.int8)], autograph=False)
    def predict(features):
        x = (tf.cast(features, tf.float32) + 128) * SCALE
        for i, (_, stride, dw) in enumerate(layout(name)):
            w, b = params[2 * i : 2 * i + 2]
            x = tf.nn.relu6(tf.nn.bias_add(conv(x, w, stride, dw), b))
        return tf.math.sigmoid(
            tf.matmul(tf.reshape(x, [-1, params[-2].shape[0]]), params[-2]) + params[-1]
        )[:, 0]

    return predict


def collect(folder, step, src, front, start):
    path = folder / f"mining-{step}.npz"
    journal = path.with_suffix(".parts")
    journal.mkdir(exist_ok=True)
    jobs = [
        (d, int(i))
        for d, b in enumerate(src)
        for i in draw("train", SEED, b.pin, step).permutation(b.ids)
    ]
    key = sha((digest(path) + digest(OUT / "banks.json") + json.dumps(jobs)).encode())
    predict = predictor(folder.name, load(path))
    peaks = []
    for j in range(0, len(jobs), 256):
        block = journal / f"{j}.json"
        if block.exists():
            state = json.loads(block.read_bytes())
            if state["key"] != key:
                raise ValueError("mining inputs changed")
        else:
            values = [
                [s, d, i, r, t, factor]
                for d, i in jobs[j : j + 256]
                for s, r, t, factor in scan_item(src[d], i, step, front, predict)
            ]
            state = {"key": key, "rows": values}
            write(block, state)
            print("mine", step, j, len(jobs), round(time.monotonic() - start, 1))
        peaks.extend(state["rows"])
        if time.monotonic() - start > 1000:
            return None
    return sorted(peaks, reverse=True)


def select(peaks, src, front, folder, step, previous):
    from labels import label, load_asr

    model = load_asr(ASR)
    chosen = [[] for _ in src]
    if previous:
        older = json.loads((folder / f"picked-{previous}.json").read_bytes())
        chosen = [values[::2] for values in older]
    seen = {key for values in chosen for _, _, _, _, _, key in values}
    excluded = 0
    for rank, (s, d, i, reset, t, factor) in enumerate(peaks):
        if len(chosen[d]) == SIZE:
            if min(map(len, chosen)) == SIZE:
                break
            continue
        pcm = scaled(src[d][i], factor)[reset:]
        clip = pcm[max(0, t - DIMS[0]) * 160 : (t + 2) * 160]
        key = sha(clip.tobytes())
        if key in seen:
            continue
        if rank < 100 and label(model, clip)["asr"]:
            excluded += 1
            continue
        seen.add(key)
        chosen[d].append([s, i, reset, t, factor, key])
    if min(map(len, chosen)) != SIZE:
        raise ValueError("not enough negatives")
    write(folder / f"picked-{step}.json", chosen)
    path = folder / f"hard-{step}.npy"
    rows = []
    for d, values in enumerate(chosen):
        for _, i, reset, t, factor, _ in values:
            pcm = scaled(src[d][i], factor)[reset:]
            features = front.features(pcm[: 160 * (t + 2)])
            rows.append(window(features, t))
    data = np.stack(rows)
    if data.shape != (len(src) * SIZE, *DIMS):
        raise ValueError("mining shape")
    np.save(folder / "new.npy", data)
    (folder / "new.npy").replace(path)
    path.with_suffix(".sha256").write_text(digest(path) + "\n")
    print("screened", excluded, "saved", data.shape, digest(path))


def main(name, step, total, start):
    folder = OUT / "runs" / name
    rounds = stages(total)
    idx = rounds.index(step)
    banks = open_banks()
    src = [banks[k] for k in DOMAINS]
    front = Process([BIN, "features"])
    try:
        peaks = collect(folder, step, src, front, start)
        if peaks is not None and time.monotonic() - start < 700:
            subprocess.run([ROOT / "bin/guard.sh", "130"], check=True)
            select(peaks, src, front, folder, step, rounds[idx - 1] if idx else None)
    finally:
        front.close()


if __name__ == "__main__":
    main(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), float(sys.argv[4]))
