from collections import defaultdict
import json
from pathlib import Path

import numpy as np

from freeze import checked, sha
from metrics import paired
from scenes import Bank, level

GAPS = ("alone", "0", "50", "100", "200", "400")
PHASES = 12
TEXTS = {"turn on the light", "set a timer", "stop", "play some music", "what time is it"}


def bounds(pcm):
    x = pcm.astype(float)
    frames = np.pad(x, (0, -len(x) % 160)).reshape(-1, 160)
    energy = np.mean(frames**2, axis=1)
    active = np.flatnonzero(energy > energy.max() * 10 ** (-3.5))
    if not len(active):
        raise ValueError("silent phrase")
    return int(active[0]) * 160, min(len(x), int(active[-1] + 1) * 160)


def commands(part, cfg):
    if part.part == "dev":
        bank = Bank(Path(cfg["prepared"]), "voice-validate-near_miss")
        return [bank[i] for i, r in enumerate(bank.items) if r["text"] in TEXTS]
    if part.part != "test":
        raise PermissionError("no calibration splices")
    from wwt.speech import speak

    from held import reserved

    path = reserved(part, cfg, "breath")
    jobs = [
        dict(
            espeak=None, text=text, length_scale=1.0, noise_scale=0.6, noise_w_scale=0.5, speaker=0
        )
        for text in (
            "rozsviť světlo",
            "nastav minutku",
            "kolik je hodin",
            "zastav přehrávání",
            "zhasni v kuchyni",
        )
    ]
    audio = speak(path, jobs, 26001226, ["okej nabu", "oukej nabu"])
    if not all(audio):
        raise ValueError("missing reserved command")
    return [np.frombuffer(x, "<i2") for x in audio]


def splice(word, command, offset):
    a, b = bounds(word)
    start, stop = bounds(command)
    x = word[:b].astype(float)
    y = command[start:stop].astype(float)
    y *= level(x[a:]) / level(y)
    gain = min(1.0, 32767 / max(np.abs(x).max(), np.abs(y).max()))
    x, y = (np.rint(gain * z).astype("<i2") for z in (x, y))
    for phase in range(PHASES):
        lead = 38400 + offset + phase * 160
        end = lead + len(x)
        alone = np.pad(x, (lead, 6400 + len(y) + 19200))
        for gap in GAPS:
            pcm = alone.copy()
            if gap != "alone":
                at = end + int(gap) * 16
                pcm[at : at + len(y)] = y
            yield pcm, dict(start=lead + a, end=end, phase=phase, gap=gap)


def trials(part, cfg, directory):
    from report import labels

    data = checked(directory / "raw.jsonl", (directory / "raw.sha256").read_text().strip())
    rows = list(map(json.loads, data.splitlines()))
    if part.part == "dev" and "labels" in cfg:
        annotations = labels(Path(cfg["labels"]), rows)
        if sha(json.dumps(annotations, sort_keys=True).encode()) != cfg["labels_sha256"]:
            raise ValueError("wrong development labels")
    else:
        annotations = {r["id"]: r["label"] for r in rows}
    speech = commands(part, cfg)
    for r in rows:
        key = r["id"]
        label = annotations[key]
        if r["quarantine"] or not label["asr"] or len(label["candidates"]) != 1:
            continue
        pcm = part.read(key)
        if sha(pcm.tobytes()) != label["pcm"]:
            raise ValueError("changed word")
        (target,) = label["candidates"]
        word = pcm[target["review"][0] : target["end"]]
        cmd = speech[int(sha(("command/" + key).encode()), 16) % len(speech)]
        for audio, meta in splice(word, cmd, int(key[:8], 16) % 160):
            trial = sha(f"{key}/{meta['phase']}/{meta['gap']}".encode())
            yield audio, dict(meta, id=trial, parent=key, group=r["group"], lang=r["lang"])


def summarize(rows, names):
    files = defaultdict(dict)
    for r in rows:
        at = (r["phase"], r["gap"])
        if at in files[r["parent"]]:
            raise ValueError("repeated phase")
        files[r["parent"]][at] = r
    hits = np.zeros((len(files), PHASES, len(GAPS), len(names)), dtype=bool)
    early = np.zeros_like(hits)
    for i, v in enumerate(files.values()):
        for p in range(PHASES):
            for j, gap in enumerate(GAPS):
                item = v[p, gap]
                left = (item["start"] + item["end"]) // 2
                for k, name in enumerate(names):
                    events = item["answers"][name]["events"]
                    hits[i, p, j, k] = bool(events)
                    early[i, p, j, k] = any(left < e[0] <= item["end"] + 4800 for e in events)
    blocks = [v[0, "alone"]["group"] for v in files.values()]
    langs = [v[0, "alone"]["lang"] for v in files.values()]
    summary = dict(n=len(files), groups=len(set(blocks)), phases=PHASES, gaps=GAPS, models={})
    for i, name in enumerate(names):
        yes = hits[:, :, :, i]
        base = yes[:, :, :1]
        no = 1 - yes.mean(1)
        comparison = paired(blocks, langs, no, np.ones_like(no))
        summary["models"][name] = dict(
            no_hit=comparison["pooled"],
            lost=(base & ~yes).sum((0, 1)).tolist(),
            gained=(~base & yes).sum((0, 1)).tolist(),
            by300=early[:, :, :, i].mean((0, 1)).tolist(),
        )
    summary["between_models"] = {
        gap: paired(blocks, langs, 1 - hits[:, :, j, :].mean(1), np.ones((len(files), len(names))))[
            "pooled"
        ]
        for j, gap in enumerate(GAPS)
    }
    return summary
