# SPDX-License-Identifier: MIT OR Apache-2.0
import json
from pathlib import Path
import sys
import time

from fit import load, save
from freeze import sha
from inputs import BIN, OUT, Source, digest, inventory, write
import numpy as np
from runtime import Process
from scenes import draw

ASR = (
    Path.home()
    / ".cache/huggingface/hub/models--Systran--faster-whisper-small.en/snapshots"
    / "d1d751a5f8271d482d14ca55d9e2deeebbae577f"
)
SIZE = 2048


def snapshot(network, sampler, target):
    folder = OUT / "runs" / network.name
    save(folder / f"mining-{target}.npz", network.fold(sampler.representatives()))


def stages(total):
    return [total // 4, round(7 * total / 12)]


def bank(name, first, total):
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


def sources():
    ids, _ = inventory()
    readers = json.loads((OUT / "readers.json").read_bytes())
    if sorted(map(int, readers)) != ids:
        raise ValueError("reader coverage")
    return [Source("speech-train", ids), Source("noise-train")]


def pool(src, domain, second):
    order = iter(draw("train", src.pin, "mining").permutation(src.ids))
    target = (5 if domain else 45) * 57600000
    jobs = []
    for _ in range(1 + second):
        remaining = target
        jobs = []
        while remaining:
            i = int(next(order))
            n = src.items[i]["length"]
            if n < 37000:
                continue
            jobs.append((domain, i, min(n, remaining)))
            remaining -= min(n, remaining)
    return jobs


def maxima(scores):
    smooth = np.convolve(scores, np.ones(3), "valid")
    ids = np.flatnonzero((smooth[1:-1] >= smooth[:-2]) & (smooth[1:-1] > smooth[2:])) + 1
    chosen = []
    for i in ids[np.argsort(-smooth[ids], kind="stable")]:
        if all(abs(i - j) >= 25 for j in chosen):
            chosen.append(int(i))
            if len(chosen) == 10:
                break
    return [(float(smooth[i]), (i + 1) * 4 + 193) for i in chosen]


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


def collect(folder, step, second, src, front, start):
    path = folder / f"mining-{step}.npz"
    journal = path.with_suffix(".json")
    jobs = [job for d, b in enumerate(src) for job in pool(b, d, second)]
    key = sha((digest(path) + json.dumps(jobs)).encode())
    state = json.loads(journal.read_bytes()) if journal.exists() else {"key": key, "rows": []}
    if state["key"] != key:
        raise ValueError("mining inputs changed")
    predict = predictor(folder.name, load(path))
    for j in range(len(state["rows"]), len(jobs)):
        d, i, n = jobs[j]
        features = front.features(src[d][i][:n])
        peaks = []
        if len(features) >= 229:
            scores = predict(features[None, :, None, :]).numpy()
            peaks = [[s, d, i, t] for s, t in maxima(scores) if 221 <= t <= len(features) - 8]
        state["rows"].append(peaks)
        if j % 100 == 99 or j == len(jobs) - 1:
            write(journal, state)
            print("mine", step, j + 1, len(jobs), round(time.monotonic() - start, 1))
            if time.monotonic() - start > 1020:
                return None
    return sorted([row for rows in state["rows"] for row in rows], reverse=True)


def select(peaks, src, front, folder, step, previous):
    from labels import label, load_asr

    model = load_asr(ASR)
    chosen = [[], []]
    if previous:
        older = json.loads((folder / f"picked-{previous}.json").read_bytes())
        chosen = [values[::2] for values in older]
    seen = {key for values in chosen for _, _, _, key in values}
    excluded = 0
    for rank, (s, d, i, t) in enumerate(peaks):
        if len(chosen[d]) == SIZE:
            if min(map(len, chosen)) == SIZE:
                break
            continue
        pcm = src[d][i]
        clip = pcm[(t - 197) * 160 : (t + 10) * 160]
        key = sha(clip.tobytes())
        if key in seen:
            continue
        if rank < 100 and label(model, clip)["asr"]:
            excluded += 1
            continue
        seen.add(key)
        chosen[d].append([s, i, t, key])
    if min(map(len, chosen)) != SIZE:
        raise ValueError("not enough negatives")
    write(folder / f"picked-{step}.json", chosen)
    path = folder / f"hard-{step}.npy"
    rows = []
    for d, values in enumerate(chosen):
        for _, i, t, _ in values:
            features = front.features(src[d][i][: 160 * (t + 10)])
            rows.append(features[t - 221 : t + 8])
    data = np.stack(rows)
    if data.shape != (2 * SIZE, 229, 40):
        raise ValueError("mining shape")
    np.save(folder / "new.npy", data)
    (folder / "new.npy").replace(path)
    path.with_suffix(".sha256").write_text(digest(path) + "\n")
    print("screened", excluded, "saved", data.shape, digest(path))


def main(name, step, total, start):
    folder = OUT / "runs" / name
    first, last = stages(total)
    if step not in (first, last):
        raise ValueError("invalid round")
    src = sources()
    front = Process([BIN, "features"])
    try:
        peaks = collect(folder, step, step == last, src, front, start)
        if peaks is not None and time.monotonic() - start < 850:
            select(peaks, src, front, folder, step, first if step == last else None)
    finally:
        front.close()


if __name__ == "__main__":
    main(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), float(sys.argv[4]))
