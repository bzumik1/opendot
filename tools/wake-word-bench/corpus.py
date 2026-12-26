import fcntl
import json
import os
import time

import numpy as np

from freeze import PARTS, checked, sha

SPLIT = "c62e9499fd33d64a651508e6f8dce525b98bc233a17e5fe6c2d297555ef95952"


class Partition:
    def __init__(self, root, part, run, unblind=False, calibrate=False, resume=False):
        if part not in PARTS or unblind != (part == "test") or calibrate != (part == "cal"):
            raise PermissionError("wrong or missing partition authorization")
        self.root = root
        self.part = part
        self.run = run
        self.base = root / "run/bench"
        self.path = self.base / "access.jsonl"
        self.sealed = part in ("test", "cal")
        if self.sealed:
            if len(run) != 64:
                raise ValueError("need a frozen run digest")
            with self.path.open("a+b") as ledger:
                fcntl.flock(ledger, fcntl.LOCK_EX)
                ledger.seek(0)
                entries = [json.loads(line) for line in ledger]
                prior = [e for e in entries if e["part"] == part]
                if prior and (not resume or any(e["run"] != run or e["action"] == "complete" for e in prior)):
                    raise PermissionError("spent partition")
                if resume and not prior:
                    raise PermissionError("no run to resume")
                self.record("resume" if resume else "open", ledger)
        rows = map(json.loads, checked(self.base / "split.jsonl", SPLIT).splitlines())
        self.rows = {r["id"]: r for r in rows if r["partition"] == part}

    def record(self, action, ledger=None):
        if not self.sealed:
            return
        if ledger is None:
            with self.path.open("ab") as out:
                fcntl.flock(out, fcntl.LOCK_EX)
                self.record(action, out)
            return
        entry = dict(when=time.time_ns(), part=self.part, run=self.run, split=SPLIT, action=action)
        ledger.write((json.dumps(entry, sort_keys=True) + "\n").encode())
        ledger.flush()
        os.fsync(ledger.fileno())

    def read(self, key):
        from decode import center, decode

        row = self.rows[key]
        self.record(key)
        path = self.root / "dl/nabu" / row["lang"] / (key + row["ext"])
        raw, _ = decode(checked(path, row["source_sha256"]), row["ext"])
        if sha(center(raw).tobytes()) != row["pcm_sha256"]:
            raise ValueError("decode changed")
        return raw


def intervals(raw):
    x = raw.astype(np.float64)
    x -= x.mean()
    if len(x) < 320:
        return []
    frames = np.lib.stride_tricks.sliding_window_view(x, 320)[::160]
    db = 10 * np.log10(np.maximum(np.mean(frames**2, axis=1), 1e-8))
    floor = np.percentile(db, 20)
    active = False
    spans = []
    for i, level in enumerate(db):
        active = level >= floor + (6 if active else 10)
        if active:
            if not spans or 160 * i - spans[-1][1] > 4000:
                spans.append([160 * i, 0])
            spans[-1][1] = 160 * i + 320
    return [dict(start=a, end=b, review=[max(0, a-1920), min(len(x), b+1920)]) for a, b in spans]
