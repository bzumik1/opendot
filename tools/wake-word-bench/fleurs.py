from concurrent.futures import ProcessPoolExecutor
import gc
import hashlib
import io
import json
from pathlib import Path
import re
import sys
import tarfile
import urllib.request

import av
import numpy as np

from freeze import sha

REVISION = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
SITE = f"https://huggingface.co/datasets/google/fleurs/resolve/{REVISION}/data/"
HOURS = {"cs_cz": 6, "sk_sk": 4}
LANGS = (
    "ar_eg cmn_hans_cn cs_cz da_dk de_de en_us es_419 fi_fi fr_fr he_il hi_in hu_hu it_it ja_jp "
    "ko_kr nb_no nl_nl pl_pl pt_br ro_ro ru_ru sk_sk sv_se tr_tr uk_ua"
).split()
PHRASE = re.compile(r"\bn[aá][ \-]?b[uúů]|набу|ナブ|नाबू|나부|نابو", re.IGNORECASE)


def pcm16(data):
    with av.open(io.BytesIO(data), format="wav", options={"protocol_whitelist": ""}) as src:
        resampler = av.AudioResampler(format="s16", layout="mono", rate=16000)
        blocks = [b for f in src.decode(audio=0) for b in resampler.resample(f)]
        blocks += resampler.resample(None)
    return np.concatenate([b.to_ndarray().ravel() for b in blocks]).astype("<i2")


def texts(lang):
    with urllib.request.urlopen(SITE + lang + "/train.tsv", timeout=60) as reply:
        rows = [line.split("\t") for line in reply.read().decode().splitlines()]
    return {r[1]: r[2] + " " + r[3] for r in rows}


def take(job):
    out, lang = job
    path = out / "parts" / (lang + ".bin")
    note = path.with_suffix(".json")
    if note.exists():
        return json.loads(note.read_bytes())
    spoken = texts(lang)
    goal = HOURS.get(lang, 2) * 57600000
    items, total, dropped, seen = [], 0, 0, set()
    with (
        urllib.request.urlopen(SITE + lang + "/audio/train.tar.gz", timeout=120) as reply,
        tarfile.open(fileobj=reply, mode="r|gz") as tar,
        path.with_suffix(".tmp").open("wb") as audio,
    ):
        etag = reply.headers.get("etag")
        for member in tar:
            if total >= goal:
                break
            if not member.isfile():
                continue
            name = Path(member.name).name
            if member.size > 8 << 20 or name not in spoken or PHRASE.search(spoken[name]):
                dropped += 1
                continue
            pcm = pcm16(tar.extractfile(member).read())
            gc.collect()
            key = sha(pcm.tobytes())
            if key in seen or not 16000 <= len(pcm) <= 960000:
                dropped += 1
                continue
            seen.add(key)
            audio.write(pcm.tobytes())
            items.append(dict(id=lang + "/" + name, lang=lang, length=len(pcm), pcm=key))
            total += len(pcm)
    path.with_suffix(".tmp").replace(path)
    row = dict(lang=lang, etag=etag, dropped=dropped, items=items)
    note.write_text(json.dumps(row) + "\n")
    return row


def main(out):
    (out / "parts").mkdir(exist_ok=True)
    items, sources = [], []
    with ProcessPoolExecutor(5) as pool:
        for row in pool.map(take, [(out, lang) for lang in LANGS]):
            hours = sum(i["length"] for i in row["items"]) / 57600000
            print(
                row["lang"],
                len(row["items"]),
                round(hours, 2),
                "h, dropped",
                row["dropped"],
                flush=True,
            )
            sources.append({k: row[k] for k in ("lang", "etag", "dropped")})
            items += row["items"]
    target = out / "multi-speech-train.bin"
    with target.with_suffix(".tmp").open("wb") as audio:
        for lang in LANGS:
            part = out / "parts" / (lang + ".bin")
            audio.write(part.read_bytes())
            part.unlink()
    target.with_suffix(".tmp").replace(target)
    with target.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    index = dict(width=2, sha256=digest, revision=REVISION, sources=sources, items=items)
    target.with_suffix(".json").write_text(json.dumps(index) + "\n")
    print(len(items), digest)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
