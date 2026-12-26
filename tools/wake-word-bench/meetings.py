from collections import defaultdict
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import wave
import xml.etree.ElementTree as ET
import zipfile

from freeze import checked, sha
from labels import corroborated

PINS = {
    "ami": "b56e5babb2496b8795deeeda7e71178d7fbc9963f94276cf2a3f4b56ebbc9f9d",
    "icsi": "cf4860245b9ca9c9ed11a66e5a74cfea2a99a686a52f7580aa0a6bc2225895a9",
}


def log(root, source, key):
    with (root / "run/bench/acquisition.jsonl").open("a") as out:
        print(
            json.dumps(dict(action="inventory", source=source, id=key, time=time.time_ns())),
            file=out,
        )


def annotations(folder, source):
    clips = defaultdict(list)
    with zipfile.ZipFile(io.BytesIO(checked(folder / (source + ".zip"), PINS[source]))) as z:
        for path in z.namelist():
            if not path.endswith(".words.xml"):
                continue
            key = Path(path).name.split(".")[0]
            text = []
            for word in ET.fromstring(z.read(path)).iter("w"):
                if not word.text or not word.get("starttime") or not word.get("endtime"):
                    continue
                try:
                    start, end = [
                        round(float(word.get(p)) * 16000) for p in ("starttime", "endtime")
                    ]
                except ValueError:
                    continue
                if end > start >= 0:
                    text.append(word.text)
                    clips[key].append((start, end))
            if corroborated(" ".join(text)):
                clips[key].append(None)
    return clips


def spans(words, n):
    segments = []
    for a, b in sorted(words):
        if a >= n:
            break
        if not segments or a - segments[-1][1] > 30 * 16000:
            segments.append([a, min(n, b)])
        else:
            segments[-1][1] = max(segments[-1][1], min(n, b))
    return segments


def fetch(root, source, row):
    key, size = row["id"], row["size"]
    if not re.fullmatch(r"[A-Za-z0-9]{6,7}", key) or not 44 < size < 350000000:
        raise ValueError("invalid meeting")
    suffix = (
        f"AMICorpusMirror/amicorpus/{key}/audio/{key}.Array1-01.wav"
        if source == "ami"
        else f"ICSIsignals/NXT/{key}.interaction.wav"
    )
    url = "https://groups.inf.ed.ac.uk/ami/" + suffix
    if row["url"] != url:
        raise ValueError("unexpected URL")
    subprocess.run([root / "bin/guard.sh", "4"], check=True, stdout=subprocess.DEVNULL)
    result = subprocess.run(
        [
            "curl",
            "-qfsS",
            "--retry",
            "1",
            "--retry-delay",
            "5",
            "--limit-rate",
            "12M",
            "--max-time",
            "120",
            "--max-filesize",
            str(size),
            url,
        ],
        capture_output=True,
        check=True,
    )
    data = result.stdout
    if len(data) != size:
        raise ValueError("length mismatch")
    with wave.open(io.BytesIO(data)) as f:
        if (f.getframerate(), f.getsampwidth(), f.getnchannels()) != (16000, 2, 1):
            raise ValueError("format")
        pcm = f.readframes(f.getnframes())
        if len(pcm) != 2 * f.getnframes():
            raise ValueError("truncation")
    return sha(data), pcm


def inventory(root, source):
    folder = root / "dl/astra"
    log(root, source, "annotations")
    text = annotations(folder, source)
    catalog = list(map(json.loads, (folder / (source + ".jsonl")).read_text().splitlines()))
    path = root / "run/bench" / (source + ".jsonl")
    known = (
        {r["id"]: r for r in map(json.loads, path.read_text().splitlines())}
        if path.exists()
        else {}
    )
    if any("shard" in r for r in known.values()):
        raise ValueError("refusing to overwrite segmented meeting inventory")
    seen = {r["pcm"] for r in known.values() if "pcm" in r}
    errors = 0
    for row in catalog:
        hours = sum(b - a for v in known.values() for a, b in v.get("segments", [])) / 57600000
        if hours >= (50 if source == "icsi" else 70):
            break
        key = row["id"]
        if key in known:
            continue
        if row["status"] != 200 or not text[key] or None in text[key]:
            meta = dict(
                row, excluded="missing" if not text[key] or row["status"] != 200 else "mention"
            )
        else:
            log(root, source, key)
            try:
                digest, pcm = fetch(root, source, row)
            except (subprocess.CalledProcessError, ValueError, wave.Error) as e:
                errors += 1
                if isinstance(e, subprocess.CalledProcessError) and e.cmd[0] != "curl":
                    raise
                reason = (
                    "curl-" + str(e.returncode)
                    if isinstance(e, subprocess.CalledProcessError)
                    else str(e)
                )
                print(source, "unavailable", reason, errors, flush=True)
                with (root / "logs/astra-unavailable.jsonl").open("a") as out:
                    print(json.dumps(dict(id=key, reason=reason)), file=out)
                if errors >= 5:
                    break
                time.sleep(6)
                continue
            errors = 0
            n = len(pcm) // 2
            segments = spans(text[key], n)
            h = sha(pcm)
            del pcm
            if h in seen or not segments:
                meta = dict(row, excluded="duplicate or empty")
            else:
                seen.add(h)
                meta = dict(row, samples=n, segments=segments, sha256=digest, pcm=h)
            time.sleep(1)
        with path.open("a") as out:
            print(json.dumps(meta, sort_keys=True), file=out)
        known[key] = meta
        if len(known) % 10 == 0:
            print(source, len(known), flush=True)
    payload = "".join(
        json.dumps(known[r["id"]], sort_keys=True) + "\n" for r in catalog if r["id"] in known
    )
    path.with_suffix(".tmp").write_text(payload)
    path.with_suffix(".tmp").replace(path)
    print(
        source,
        "files",
        len(known),
        "eligible hours",
        sum(b - a for v in known.values() for a, b in v.get("segments", [])) / 57600000,
        flush=True,
    )


if __name__ == "__main__":
    inventory(Path(sys.argv[1]), sys.argv[2])
