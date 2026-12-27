# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from freeze import sha
from inputs import BASE, BIN, HERE, OUT, ROOT, SEED, PILOT, digest, write
import numpy as np
from render import CHUNK, DIMS, VARIANTS, pick
from scenes import draw


def identity(total, full):
    files = [
        HERE / name for name in ("inputs.py", "launch.sh", "render.py", "fit.py", "network.py")
    ]
    files += [OUT / name for name in ("plan.json", "render.json", "banks.json", "labels.json")]
    files += [
        BASE / name
        for name in (
            "review-fixes.sha256",
            "split.jsonl",
            "speech-train-dev.json",
            "rights-soak.json",
            "exposure.json",
            "dev-soak.json",
        )
    ] + [BIN]
    if full:
        files += [OUT / "freeze.json"]
    return sha(json.dumps([SEED, total, [digest(p) for p in files]]).encode())


class Sampler:
    def __init__(self, legacy=False, cold=True):
        plan = json.loads((OUT / "plan.json").read_bytes())
        self.groups, self.bounds = plan["groups"]["legacy" if legacy else "human"], plan["bounds"]
        self.cold = int(cold)
        manifest = json.loads((OUT / "render.json").read_bytes())
        self.parts = []
        for name in sorted(manifest["chunks"], key=lambda k: int(Path(k).stem)):
            path = OUT / "features" / name
            if (
                int(path.stem) != len(self.parts) * CHUNK
                or digest(path) != manifest["chunks"][name]
            ):
                raise ValueError("features changed")
            raw = np.memmap(path, "i1", "r")
            self.parts.append(
                raw.reshape(-1, 2, *DIMS)[:, self.cold] if PILOT else raw.reshape(-1, *DIMS)
            )
        if sum(map(len, self.parts)) != self.bounds["noise"][1]:
            raise ValueError("incomplete features")

    def get(self, step, mined=None):
        rng = draw("train", SEED, "batch", step)
        ids = []
        for bucket in rng.choice(["cs", "en", "other"], 15, p=[0.3, 0.4, 0.3]):
            ids.append(pick(rng, pick(rng, self.groups[bucket])) + int(rng.integers(VARIANTS)))
        for kind, n in (
            ("positive", 9),
            ("near", 16),
            ("speech", 32),
            ("noise", 8),
            ("speech", 16),
        ):
            ids.extend(rng.integers(*self.bounds[kind], size=n).tolist())
        x = np.empty((96, *DIMS), dtype="i1")
        for j, i in enumerate(ids):
            x[j] = self.parts[i // CHUNK][i % CHUNK]
        if mined is not None:
            for j in range(80, 96):
                x[j] = mined[int(rng.integers(len(mined)))]
        edges = rng.integers(1, 6, 96, dtype=np.int32)
        masked = np.flatnonzero(rng.random(96) < 0.5)
        for j in masked:
            a = int(rng.integers(DIMS[0] - 4))
            x[j, a : a + int(rng.integers(1, 6))] = -128
            b = int(rng.integers(39))
            x[j, :, b : b + int(rng.integers(1, 3))] = -128
        return x[:, :, None, :], edges

    def representatives(self):
        x = np.concatenate([self.get(100000 + i)[0][:, :193] for i in range(22)])[:2048]
        return (x.astype("f4") + 128) * np.float32(26 / 255)


def save(path, arrays):
    tmp = path.with_suffix(".pending")
    with tmp.open("wb") as file:
        np.savez(file, *arrays)
        file.flush()
        os.fsync(file.fileno())
    tmp.replace(path)


def load(path):
    with np.load(path, allow_pickle=False) as data:
        return [data[name] for name in data.files]


def checkpoint(directory, network, step, pin):
    path = directory / f"{step:06}.npz"
    save(path, [np.array(pin), np.array(step), *[p.numpy() for p in network.state()]])
    for old in sorted(directory.glob("[0-9]*.npz"))[:-2]:
        old.unlink()
    return path


def restore(directory, network, pin):
    checkpoints = sorted(directory.glob("[0-9]*.npz"))
    if not checkpoints:
        return 0
    key, step, *params = load(checkpoints[-1])
    if key.item() != pin:
        raise ValueError("state identity changed")
    for p, value in zip(network.state(), params, strict=True):
        p.assign(value)
    if int(network.opt.iterations.numpy()) != int(step):
        raise ValueError("optimizer drift")
    return int(step)


def export(network, sampler, directory):
    from network import convert

    directory.mkdir(exist_ok=True, parents=True)
    rep = sampler.representatives()
    folded = network.fold(rep)
    save(directory.parent / (directory.name + ".float.npz"), folded)
    rep[0], rep[1] = 0, 26
    data = convert(network.name, folded, rep)
    (directory / "model.tflite").write_bytes(data)
    print("export", directory.name, sha(data))


def fit(name, tag, target, total, start):
    from network import Network, rate
    import tensorflow as tf

    tf.config.experimental.enable_op_determinism()
    tf.random.set_seed(SEED)
    directory = OUT / tag / name
    directory.mkdir(exist_ok=True, parents=True)
    if PILOT and tag == "runs":
        raise ValueError("pilot banks cannot train selection candidates")
    sampler = Sampler(tag.startswith("old-"), not tag.endswith("-warm"))
    network = Network(name)
    cell = "smoke" if tag in ("straight", "split") else tag
    pin = sha((identity(total, tag == "runs") + cell + name).encode())
    first = restore(directory, network, pin)
    print("resume", name, tag, first, target, pin)
    mined = None
    if tag == "runs":
        from mine import bank

        mined = bank(name, first, total, target)
    before = time.monotonic()
    elapsed = 0.0
    for step in range(first + 1, target + 1):
        inputs, edges = sampler.get(step, mined)
        loss = network.step(
            inputs, edges, np.float32(rate(step, total)), np.float32(mined is not None)
        )
        if step == first + 1:
            before = time.monotonic()
        elapsed = time.monotonic() - before
        if step % 100 == 0 or step == target:
            value = float(loss.numpy())
            if not np.isfinite(value):
                raise ValueError("unstable")
            print(
                "step",
                name,
                step,
                round(value, 6),
                round(elapsed, 2),
                round((step - first - 1) / max(0.001, elapsed), 3),
            )
        stop = time.monotonic() - start > 1040
        if step % 500 == 0 or step == target or stop:
            subprocess.run([ROOT / "bin/guard.sh", "16"], check=True, stdout=subprocess.DEVNULL)
            ckpt = checkpoint(directory, network, step, pin)
            print("checkpoint", step, digest(ckpt))
            if stop:
                return
    if target in (500, 3000) and tag != "runs":
        if first < target:
            write(directory / "timing.json", {"steps": target - first - 1, "seconds": elapsed})
        export(network, sampler, directory / "export")
    elif tag == "runs":
        if target in (total // 2, total):
            export(network, sampler, OUT / "exports" / f"{name}-{target}")
        else:
            from mine import snapshot

            snapshot(network, sampler, target)
    (directory / f"done-{target}").write_text(pin)


def smoke(start=None):
    start = start or time.monotonic()
    for name in ("T", "T-L"):
        for tag, target in (("straight", 500), ("split", 250), ("split", 500)):
            directory = OUT / tag / name
            if (directory / f"done-{target}").exists():
                continue
            if time.monotonic() - start > 920:
                return
            cmd = [
                sys.executable,
                "-Bu",
                str(HERE / "fit.py"),
                name,
                tag,
                str(target),
                "60000",
                str(start),
            ]
            subprocess.run(cmd, check=True)
            if not (directory / f"done-{target}").exists():
                return
        for path in ("000500.npz", "export.float.npz", "export/model.tflite"):
            a, b = [digest(OUT / tag / name / path) for tag in ("straight", "split")]
            print("compare", name, path, a, b)
            if a != b:
                raise ValueError("nonidentical resume")
    print("smoke complete")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        smoke()
    else:
        fit(
            sys.argv[1],
            sys.argv[2],
            int(sys.argv[3]),
            int(sys.argv[4]),
            float(sys.argv[5]) if len(sys.argv) > 5 else time.monotonic(),
        )
