import argparse
from collections import Counter
import json
from pathlib import Path

import numpy as np

from freeze import checked, sha
from development import readers
from metrics import selection_proxy
from metrics import block_sensitivity, bucket, paired, poisson, timing


def stats(rows, counts, hours=None):
    if hours is None:
        hours = np.ones_like(counts, float)
    return paired([r["group"] for r in rows], [r["lang"] for r in rows], counts, hours)


def panel_report(rows, names, kind, held=False):
    counts = np.array([[len(r["answers"][n]["events"]) for n in names] for r in rows])
    summary = dict(
        n=len(rows),
        hours=sum(r["samples"] for r in rows) / 57600000,
        events=counts.sum(0).tolist(),
        files=(counts > 0).sum(0).tolist(),
    )
    if kind in (
        "speech",
        "noise",
        "tv",
        "music",
        "icsi",
        "ami",
        "vox",
        "sonyc",
        "pooled_speech",
        "vox-dev",
        "vox-cal",
        "speech-test",
        "speech-train",
        "noise-test",
        "english",
        "pooled_noise",
    ):
        summary["median_seconds"] = float(np.median([r["samples"] for r in rows]) / 16000)
        exposure = np.array(
            [[r["samples"] - r["answers"][n]["disabled"] for n in names] for r in rows]
        )
        hours = exposure / 57600000
        summary.update(
            armed=[poisson(int(k), h) for k, h in zip(counts.sum(0), hours.sum(0))],
            wall=[poisson(int(k), summary["hours"]) for k in counts.sum(0)],
            paired=stats(rows, counts, hours),
            leave_one_out=block_sensitivity(rows, counts, hours),
        )
    elif kind in ("timed", "room"):
        for key in ("r2", "complete"):
            out = timing(rows, names, key == "complete")
            out["comparison"] = stats(rows, out.pop("miss"))
            summary[key] = out
    elif kind == "similar":
        if held:
            summary.pop("hours")
        else:
            summary.update(comparison=stats(rows, counts > 0))
        summary["texts"] = {}
        for text in sorted({r["text"] for r in rows}):
            sub = counts[[r["text"] == text for r in rows]]
            summary["texts"][text] = [len(sub), (sub > 0).sum(0).tolist()]
    else:
        summary.update(
            comparison=stats(rows, counts == 0),
            extra_files=(counts > 1).sum(0).tolist(),
            extra_comparison=stats(rows, counts > 1),
            extra_fires=np.maximum(0, counts - 1).sum(0).tolist(),
        )
        bins = {}
        for i, r in enumerate(rows):
            for attr, value in (
                ("language", r["lang"]),
                ("codec", r["ext"]),
                ("duration", int(r["samples"] // 32000)),
                ("level", int(r["dbfs"] // 10)),
            ):
                bins.setdefault(f"{attr}/{value}", []).append(i)
        summary["slices"] = {k: [len(v), (counts[v] == 0).sum(0).tolist()] for k, v in bins.items()}
    return summary


def labels(directory, raw):
    data = {}
    for r in raw:
        label = json.loads((directory / (r["id"] + ".json")).read_bytes())
        if label["id"] != r["id"] or label["pcm"] != r["pcm"] or label["strength"] != "weak":
            raise ValueError("label mismatch")
        data[r["id"]] = label
    if len({r["rule"] for r in data.values()}) != 1:
        raise ValueError("mixed label rules")
    return data


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("--labels", type=Path)
    parser.add_argument("--noise-index", type=Path)
    parser.add_argument("--compare", nargs=2, metavar=("REFERENCE", "CANDIDATE"))
    args = parser.parse_args()
    base = args.directory
    run = json.loads((base / "run.json").read_bytes())
    if sha((base / "run.json").read_bytes()) != base.name:
        raise ValueError("wrong run")
    if run["partition"] != "dev":
        history = [
            json.loads(line) for line in (base.parent / "access.jsonl").read_text().splitlines()
        ]
        if not any(r["run"] == base.name and r["action"] == "complete" for r in history):
            raise PermissionError("cannot report an incomplete sealed run")
    panels = {
        p.stem: list(map(json.loads, p.read_text().splitlines()))
        for p in sorted(base.glob("*.jsonl"))
    }
    from score import receipt, reference_sample

    for name in panels:
        for record in panels[name]:
            row = record.copy()
            saved = row.pop("receipt")
            if run["partition"] == "test" and reference_sample(name, row["id"]):
                if not run["stream"] or row.get("reference") != run["stream"]:
                    raise ValueError("unverified reference")
            if receipt(base.name, name, row) != saved:
                raise ValueError("changed result")
        checksum = (base / (name + ".sha256")).read_text().strip()
        if sha((base / (name + ".jsonl")).read_bytes()) != checksum:
            raise ValueError("unverified scores")
    raw = panels["raw"]
    names = sorted(raw[0]["answers"], key=lambda n: (n != "stock", n))
    output = "report.json"
    if args.compare:
        if len(set(args.compare)) != 2 or not set(args.compare) <= set(names):
            raise ValueError("need two distinct scored models")
        names = args.compare
        output = "comparison-" + sha(json.dumps(names).encode()) + ".json"
        print(output)
    result = {
        "models": names,
        "digests": {k: sha((base / (k + ".jsonl")).read_bytes()) for k in panels},
    }
    panels["all"] = raw
    panels["quiet"] = [r for r in raw if "low_energy" in r["quarantine"]]
    panels["quarantine"] = [r for r in raw if r["quarantine"]]
    panels["raw"] = [r for r in raw if not r["quarantine"]]
    if "noise" in run.get("exposures", {}):
        path = args.noise_index or base.parent / "noise-index.json"
        index = json.loads(checked(path, run["exposures"]["noise"]))
    else:
        index = json.loads(args.noise_index.read_bytes()) if args.noise_index else None
    if index is not None:
        if len(panels["noise"]) != len(index):
            raise ValueError("noise index")
        for r, meta in zip(panels["noise"], index):
            if r["pcm"] != meta["pcm"]:
                raise ValueError("noise mismatch")
            r["group"] = meta["group"]
        panels["music"] = [r for r, meta in zip(panels["noise"], index) if meta["music"]]
    if args.labels or "label" in raw[0]:
        data = labels(args.labels, raw) if args.labels else {r["id"]: r["label"] for r in raw}
        panels["asr"] = [r for r in panels["raw"] if data[r["id"]]["asr"]]
        result["asr_coverage"] = {
            k: Counter(bucket(r["lang"]) for r in panels[k]) for k in ("asr", "raw")
        }
        result["candidate_counts"] = Counter(len(r["candidates"]) for r in data.values())
        eligible = panels["raw"]
        regions = {r["id"]: data[r["id"]]["candidates"] for r in eligible}
        result["cold"] = {
            "no_region": sum(not v for v in regions.values()),
            "all_regions_early": sum(bool(v) and v[-1]["end"] <= 16320 for v in regions.values()),
            "entirely_disabled": sum(r["samples"] <= 16320 for r in eligible),
        }
        for early in (True, False):
            sub = [
                r
                for r in eligible
                if regions[r["id"]]
                and regions[r["id"]][-1]["end"] > 16320
                and (regions[r["id"]][0]["end"] <= 16320) == early
            ]
            result["cold"]["early" if early else "later"] = [
                len(sub),
                [sum(not r["answers"][n]["events"] for r in sub) for n in names],
            ]
        packet = []
        for lang in ("cs", "en", "other"):
            for status in (True, False):
                options = [
                    r["id"]
                    for r in panels["raw"]
                    if bucket(r["lang"]) == lang and data[r["id"]]["asr"] == status
                ]
                packet.extend(sorted(options, key=lambda key: sha(("review/" + key).encode()))[:12])
        (base / "packet.json").write_text(
            json.dumps([data[key] for key in packet], indent=2) + "\n"
        )
        result["label_digest"] = sha(json.dumps(data, sort_keys=True).encode())
    if "moderate" in panels:
        result["selection_proxy"] = selection_proxy(panels["raw"], panels["moderate"], names)
    if "speech-train" in panels:
        cfg = {"exposures": run["exposures"]}
        validated = readers(base.parent, cfg, "speech-validate")
        reading = []
        for r, meta in zip(panels["speech"], validated, strict=True):
            if r["index"] != meta["index"] or r["samples"] != meta["samples"]:
                raise ValueError("reader mismatch")
            reading.append(dict(r, group=meta["group"]))
        panels["english"] = reading + panels["speech-test"] + panels["speech-train"]
        if sum(r["samples"] for r in panels["english"]) < 50 * 57600000:
            raise ValueError("short development soak")
        if "noise-test" in panels:
            panels["pooled_noise"] = panels["noise"] + panels["noise-test"]
    for en, cs in (("ami", "vox"), ("icsi", "vox-cal"), ("english", "vox-dev")):
        if en in panels and cs in panels:
            panels["pooled_speech"] = panels[en] + panels[cs]
            result["speech_sources"] = dict(en=en, cs=cs)
    if "breath" in panels:
        import breath

        result["breath"] = breath.summarize(panels.pop("breath"), names)
    for name, rows in panels.items():
        if rows:
            result[name] = panel_report(rows, names, name, run["partition"] == "test")
    if "speech_sources" in result:
        result["speech_rates"] = {
            k: result[source]["armed"]
            for k, source in dict(result["speech_sources"], pooled="pooled_speech").items()
        }
    (base / output).write_text(json.dumps(result, indent=2, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()
