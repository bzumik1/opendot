import argparse
import hashlib
import json
from pathlib import Path
import re

import numpy as np

from corpus import Partition, intervals
from freeze import sha

PINS = {
    "config.json": "666a9605530ac1f61fa8177f3702b4dacec9966749e42610839fcc32661d5fae",
    "model.bin": "62b2a45b05ee59acb4a5341b33ee35e041395d378d418a18acfe4c9e768ee37a",
    "tokenizer.json": "929c5252409436dce1b38a75d1abbcb5e132d170d8e324e4e04ed915fa2d22df",
    "vocabulary.txt": "ff77588746d3a2595d32ab5b69ffd7b95ce2441ac57533cb66fc3eb575a115cf",
}


def load_asr(path):
    from faster_whisper import WhisperModel

    for name, digest in PINS.items():
        with (path / name).open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise ValueError(name)
    return WhisperModel(str(path), device="cpu", compute_type="int8", cpu_threads=4, local_files_only=True)


def corroborated(text):
    words = re.sub(r"[^a-zúůď]+", " ", text.lower()).strip()
    return bool(re.search(r"\b(?:ok(?:ay|ey|ej)?|oukej) (?:nabu|nabú|nabů|naboo)\b", words))


def label(model, raw):
    segments, _ = model.transcribe(raw.astype(np.float32)/32768, beam_size=1, language="en",
                                   temperature=0, without_timestamps=True, condition_on_previous_text=False,
                                   max_new_tokens=64)
    return dict(pcm=sha(raw.tobytes()), candidates=intervals(raw), strength="weak",
                asr=corroborated(" ".join(s.text for s in segments)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("model", type=Path)
    args = parser.parse_args()
    data = Partition(args.root, "dev", "asr")
    model = load_asr(args.model)
    out = data.base / "labels-dev"
    out.mkdir(exist_ok=True)
    rule = sha(Path(__file__).read_bytes() + Path(__file__).with_name("corpus.py").read_bytes())
    for i, key in enumerate(data.rows, 1):
        path = out / (key + ".json")
        if path.exists():
            if json.loads(path.read_bytes())["rule"] != rule:
                raise ValueError("label rule changed")
            continue
        row = dict(id=key, rule=rule, **label(model, data.read(key)))
        path.with_suffix(".tmp").write_text(json.dumps(row, sort_keys=True) + "\n")
        path.with_suffix(".tmp").replace(path)
        if i % 25 == 0:
            print(i, flush=True)


if __name__ == "__main__":
    main()
