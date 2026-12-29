import json
from pathlib import Path
import subprocess

import numpy as np

from freeze import checked, sha


def reserved(part, cfg, use):
    if not part.sealed or part.part != "test":
        raise PermissionError("reserved for final comparison")
    part.record("voice/" + use)
    return voice_files(part.root, cfg)


def voice_files(root, cfg):
    path = Path(cfg["command_voice"])
    checked(path, "9bc0b76bb8f26e1d542bf7ed2ce8a6c764605a5f6edcc7663bd637d0b684c5d9")
    checked(
        Path(str(path) + ".json"),
        "0f3e02a631b1c17b4d6bb2fda7f113d5d52788c6494884f4e376b4b6f50cea1e",
    )
    checked(
        path.parent / "MODEL_CARD",
        "c78a2da422eef121685d066d7c3b0ad1ce28394ba279dbd7b8c2e02b6e6ac74d",
    )
    subprocess.run([root / "bin/guard.sh", "8"], check=True)
    return path


def trials(part, cfg):
    voice = reserved(part, cfg, "similar")
    from wwt.speech import speak

    families = json.loads(Path(__file__).with_name("families.json").read_bytes())["held"]
    for lang, items in families.items():
        jobs = [
            dict(
                espeak="en-us" if lang == "en" else "cs",
                speaker=0,
                text=text,
                length_scale=speed,
                noise_scale=0.6,
                noise_w_scale=0.5,
            )
            for texts in items.values()
            for text in texts
            for speed in (0.9, 1.1)
        ]
        groups = {text: sha(key.encode()) for key, texts in items.items() for text in texts}
        chunks = speak(voice, jobs, 26001226, ["okay nabu", "okej nabu", "oukej nabu"])
        for job, chunk in zip(jobs, chunks, strict=True):
            key = sha(json.dumps(job, sort_keys=True).encode())
            if not chunk:
                part.record("similar/excluded/" + key)
                continue
            text = job["text"]
            pcm = np.pad(np.frombuffer(chunk, "<i2"), (41600, 19200))
            yield pcm, dict(id=key, lang=lang, group=groups[text], text=text)
