import json
from pathlib import Path
import sys

from audit import audit
from freeze import checked, sha
from reserve_readers import RIGHTS
from preflight import digest


def configure(base, template, trainer):
    data = audit(base)
    cfg = json.loads(template.read_bytes())
    cfg["panels"].extend(["speech-test", "speech-train", "noise-test", "vox-dev"])
    cfg["trainer"] = str(trainer.resolve())
    pins = {
        name: digest(base / (name + "-dev.json"))
        for name in ("speech-validate", "speech-test", "speech-train")
    }
    pins["noise"] = digest(base / "noise-index.json")
    pins["noise-test"] = digest(base / "noise-test.json")
    pins["vox-dev"] = data["vox-dev"]["sha256"]
    cfg["exposures"] = pins
    rights = json.loads(checked(base / "rights.json", RIGHTS))
    rights["changes"] = (
        "Inventory, segmentation, resampling, background mixes, synthetic speech and room simulation. "
        "Only development scoring. Round 2 validation, spent speech and noise test, and whole LibriSpeech "
        "readers reserved from speech-train. Exclude these readers from all training, mixtures and mining. "
        "VoxPopuli Czech by day for development, calibration and test. SONYC mixes by sensor. "
        "Playback simulation uses training material only."
    )
    for name, value in (("dev-soak", cfg), ("exposure", data), ("rights-soak", rights)):
        payload = (json.dumps(value, indent=2, sort_keys=True) + "\n").encode()
        (base / (name + ".json")).write_bytes(payload)
        print(name, sha(payload))


if __name__ == "__main__":
    configure(*map(Path, sys.argv[1:]))
