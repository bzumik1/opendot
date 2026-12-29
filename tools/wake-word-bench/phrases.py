from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import sys
import numpy as np

from score import models
from freeze import checked, sha
from report import panel_report


def diagnostic(trainer, root, r2, config=None):
    sys.path.insert(0, str(trainer))
    from wwt.speech import speak

    bench = Path(__file__).parent
    subprocess.run([root / "bin/guard.sh", "8"], check=True)
    manifest = json.loads(
        checked(
            trainer / "corpora.json",
            "8acba2c414d8168a45483538ccb300664601345789e69983207ef3f54a609fbb",
        )
    )
    path = config or root / "run/bench/dev.json"
    cfg = json.loads(path.read_bytes())
    texts = json.loads((bench / "families.json").read_bytes())["diagnostic"]
    voices = ["en_US-mike-medium", "ru_RU-dmitri-medium", "it_IT-paola-medium", "hu_HU-imre-medium"]
    results = []
    with ExitStack() as stack:
        detectors = models(stack, root / "run/astra-target/release/wake-word-bench", cfg["models"])
        for voice in voices:
            group = sha(voice.encode())
            path = r2 / "run/corpora" / voice
            (data,) = [e for e in manifest["corpora"] if e["id"] == voice]
            for item in data["files"]:
                checked(path / item["name"], item["sha256"])
            for lang, items in texts.items():
                jobs = [
                    dict(
                        espeak="en-us" if lang == "en" else "cs",
                        text=text,
                        length_scale=speed,
                        noise_scale=0.6,
                        noise_w_scale=0.5,
                        speaker=0,
                    )
                    for text in items
                    for speed in (0.9, 1.1)
                ]
                chunks = speak(
                    path / (voice + ".onnx"),
                    jobs,
                    26001226,
                    ["okay nabu", "okej nabu", "oukej nabu"],
                )
                for job, chunk in zip(jobs, chunks):
                    if not chunk:
                        print("skipped", lang, job["text"])
                        continue
                    pcm = np.pad(np.frombuffer(chunk, "<i2"), (41600, 19200))
                    results.append(
                        dict(
                            group=group,
                            lang=lang,
                            text=job["text"],
                            pcm=sha(pcm.tobytes()),
                            samples=len(pcm),
                            answers={k: d.score(pcm) for k, d in detectors.items()},
                        )
                    )
    out = root / "run/bench/phrases.json"
    if config:
        out = out.with_name("phrases-" + sha(config.read_bytes()) + ".json")
    out.write_text(
        json.dumps(
            dict(rows=results, comparison=panel_report(results, list(detectors), "similar")),
            indent=2,
        )
        + "\n"
    )
    print(len(results), sha(out.read_bytes()))


if __name__ == "__main__":
    diagnostic(*map(Path, sys.argv[1:]))
