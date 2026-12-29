# SPDX-License-Identifier: MIT OR Apache-2.0
import os
from pathlib import Path

from . import contract, verify, window
from . import manifest as manifests
from . import recipe as recipes
from .common import (
    DIGEST,
    Refused,
    dump_json,
    is_count,
    is_number,
    keys,
    load_json,
    matches,
    parse_json,
    read_regular,
    require,
    sha256,
    write_atomic,
)
from .fetch import read_trainer
from .licences import LICENCE_TEXTS, check_licence

LICENCE = "Apache-2.0"
TEXT_LIMIT = 256 * 1024
NOTE = (
    "Every corpus used to train, select or test this model is listed here with "
    "its licence. "
    "The list was checked against the allowed licences when the bundle was made "
    "and again when it was installed. It is the statement of the person who "
    "trained the model."
)
CORPUS_KEYS = (
    "id",
    "title",
    "kind",
    "license",
    "non_commercial",
    "evidence_url",
    "attribution",
    "derived_from",
    "files",
    "use",
)
WINDOW_USES = ("train", "select", "calibrate", "test")
WINDOW_INPUTS = ("recipe", "code", "data", "requirements", "seed", "processor")
WINDOW_REPORT = (
    "schema",
    "model_sha256",
    "split",
    "score",
    "cutoff",
    "paired",
    "unpaired",
    "selection",
    "calibration",
    "limits",
    "timing",
    "passed",
)
LIMITS = {
    "missed_clear": 0.15,
    "speech_false_accepts_per_hour": 0.5,
    "noise_false_accepts_per_hour": 1.0,
    "similar_accepted": 0.05,
    "further_hits": 0.01,
    "latency_p95_ms": 500.0,
}
PAIRED_LEAST = 64
LATENCY = "latency_p95_ms"
POINT = ("cutoff", "armed_hours", "speech_accepts_per_hour", "missed_worst", "missed")
SPEECH_LIMITS = {"standalone": 0.10, "paired": 2.0}
STEP_LIMIT_MS = 3.0
INPUT_KEYS = (
    "manifest",
    "recipe",
    "trainer",
    "prepared",
    "seed",
    "requirements",
    "processor",
)


def licence_digest(trainer):
    return next(file for file in trainer["files"] if file["name"] == "LICENSE")[
        "sha256"
    ]


def notice(provenance):
    model = provenance["models"][0]
    code = provenance.get("trainer")
    lines = [f'{model["name"]}: a wake word model for "{model["phrase"]}"', ""]
    if code is None:
        lines.append("Trained with OpenDot's tools/wake-word-train-v2.")
    else:
        lines += [
            "Trained with OpenDot's tools/wake-word-train and with code of",
            f"{code['title']} ({code['license']}),",
            f"{code['url']}, commit {code['commit']}.",
        ]
    lines += [
        "",
        "The model was trained, selected or tested with these works, which were",
        "changed: resampled, mixed, reverberated and turned into features. The model",
        "file contains none of them.",
    ]
    for corpus in provenance["training_corpus"]["corpora"]:
        lines += ["", f"{corpus['title']} ({corpus['license']})"]
        lines += [corpus["attribution"], corpus["evidence_url"]]
        lines.append(f"  licence: {LICENCE_TEXTS[corpus['license']]}")
        lines.append(f"  used to: {', '.join(corpus['use'])}")
        for licence, count in sorted(corpus.get("item_licenses", {}).items()):
            lines.append(f"  items: {count} under {LICENCE_TEXTS[licence]}")
        for source in corpus["derived_from"]:
            lines += [
                f"  made from {source['title']} ({source['license']}), {source['url']}",
                f"    {source['attribution']}",
                f"    licence: {LICENCE_TEXTS[source['license']]}",
            ]
    return "\n".join(lines) + "\n"


def describe(corpus, used):
    entry = {
        "id": corpus["id"],
        "title": corpus["title"],
        "kind": corpus["kind"],
        "license": corpus["license"],
        "non_commercial": False,
        "evidence_url": corpus["evidence_url"],
        "attribution": corpus["attribution"],
        "derived_from": corpus["derived_from"],
        "use": used["use"],
        "files": [
            {"name": file["name"], "url": file["url"], "sha256": file["sha256"]}
            for file in corpus["files"]
            if file["name"] in used["files"]
        ],
    }
    if "per_item" in corpus:
        entry["item_licenses"] = used["item_licenses"]
    if "base_voice" in corpus:
        entry["base_voice"] = corpus["base_voice"]
    return entry


def check_cutoff(report, recipe):
    sweep = report["validate"]
    require(
        isinstance(sweep, dict)
        and list(sweep) == [str(value) for value in recipe["cutoffs"]],
        "the report did not choose the cutoff on the validation set",
    )
    results = {int(value): sweep[value] for value in sweep}
    try:
        chosen = verify.choose(results, recipe)
    except (AttributeError, KeyError, TypeError):
        raise Refused("the report has a damaged validation") from None
    require(
        chosen == report["cutoff"],
        "the cutoff is not the one that the validation set gives",
    )


def make(work, output, manifest, trainer, recipe):
    data = read_regular(work / "model" / "model.tflite", contract.MODEL_LIMIT)
    digest = sha256(data)
    prepared = load_json(work / "prepared" / "prepared.json", 16 * 1024 * 1024)
    training = load_json(work / "model" / "training.json")
    report = verify.load_report(work / "model" / "report.json")
    require(report["model_sha256"] == digest, "the report is about another model")
    require(training["model_sha256"] == digest, "the training made another model")
    require(
        report["recipe"] == manifests.digest(recipe), "the report used another recipe"
    )
    check_cutoff(report, recipe)
    require(report["passed"] is True, "the model did not pass its verification")
    for part, value in (
        ("manifest", manifests.digest(manifest)),
        ("recipe", manifests.digest(recipe)),
        ("trainer", manifests.digest(trainer)),
    ):
        require(training[part] == value, f"the {part} changed after the training")
    require(
        prepared["digest"] == training["prepared"],
        "the prepared data changed after the training",
    )
    for split, banks in report["banks"].items():
        for kind, value in banks.items():
            name = verify.bank_name(split, kind)
            require(
                prepared["banks"][name]["sha256"] == value,
                f"the report used another {name}",
            )
    corpora = manifests.by_id(manifest)
    provenance = {
        "schema": 1,
        "kind": "local",
        "models": [
            {
                "name": recipe["model"]["name"],
                "phrase": recipe["model"]["phrase"],
                "file": "local.tflite",
                "sha256": digest,
                "license": LICENCE,
                "cutoff": report["cutoff"],
            }
        ],
        "license_file": {"sha256": licence_digest(trainer)},
        "training_corpus": {
            "non_commercial": False,
            "statement": NOTE,
            "corpora": [
                describe(corpora[name], prepared["used"][name])
                for name in sorted(prepared["used"])
            ],
        },
        "trainer": {
            name: trainer[name] for name in ("title", "license", "url", "commit")
        },
        "inputs": {
            "manifest": training["manifest"],
            "recipe": training["recipe"],
            "trainer": training["trainer"],
            "prepared": training["prepared"],
            "seed": recipe["seed"],
            "requirements": {
                "prepare.txt": prepared["requirements"],
                "train.txt": training["requirements"],
            },
            "processor": training["processor"],
        },
        "report": report,
    }
    check_provenance(provenance, digest, trainer)
    output.mkdir(parents=True, exist_ok=True)
    write_atomic(output / "model.tflite", data)
    write_atomic(output / "LICENSE", read_trainer(trainer, work, "LICENSE"))
    write_atomic(output / "NOTICE", notice(provenance))
    write_atomic(output / "provenance.json", dump_json(provenance))
    return digest


def _corpora(corpus_list, rejected, uses=recipes.SPLITS):
    require(
        isinstance(corpus_list, list) and corpus_list, "the bundle lists no corpora"
    )
    seen = set()
    for corpus in corpus_list:
        optional = ("item_licenses", "base_voice")
        keys(corpus, CORPUS_KEYS, optional, "a corpus of the bundle")
        where = corpus["id"]
        require(corpus["non_commercial"] is False, f"{where} is non-commercial")
        require(where not in seen, f"{where} is listed twice")
        seen.add(where)
        require(
            isinstance(corpus["use"], list)
            and corpus["use"]
            and set(corpus["use"]) <= set(uses),
            f"{where} does not say what it was used for",
        )
        checked = {
            name: value
            for name, value in corpus.items()
            if name not in ("non_commercial", "item_licenses", "use")
        }
        for file in corpus["files"]:
            keys(file, ("name", "url", "sha256"), (), f"a file of {where}")
        checked["files"] = [{**file, "size": 1} for file in corpus["files"]]
        manifests.check_corpus(checked, rejected, "item_licenses" in corpus)
        require(corpus.get("item_licenses", True), f"{where} names no item licence")
        for licence, count in corpus.get("item_licenses", {}).items():
            check_licence(licence, f"an item of {where}")
            require(is_count(count, 1, 10**9), f"{where} has a wrong item count")


def check_processor(host):
    keys(host, ("model", "caches"), (), "the processor of the bundle")
    caches = host["caches"]
    require(isinstance(caches, dict) and len(caches) <= 16, "a damaged processor")
    for value in (host["model"], *caches, *caches.values()):
        good = isinstance(value, str) and value.isprintable() and len(value) <= 128
        require(good, "a damaged processor")


def check_training_corpus(corpus, rejected=None, uses=recipes.SPLITS):
    keys(corpus, ("non_commercial", "statement", "corpora"), (), "the training corpus")
    require(corpus["non_commercial"] is False, "the training corpus is non-commercial")
    require(corpus["statement"] == NOTE, "the bundle has another statement")
    if rejected is None:
        rejected = manifests.check_rejected(manifests.load_manifest()["rejected"])
    _corpora(corpus["corpora"], rejected, uses)


def is_reason(value):
    return (
        isinstance(value, str)
        and value.isprintable()
        and len(value) <= 500
        and bool(value.strip())
    )


def check_point(point, most, where):
    hours = point["armed_hours"]
    require(is_number(hours, 0, 10**6) and hours > 0, f"{where} has no armed_hours")
    for key, top in zip(POINT[2:], (10**6, 1, 1), strict=True):
        require(is_number(point[key], 0, top), f"{where} has no {key}")
    require(
        point["speech_accepts_per_hour"] <= most, f"{where} accepts speech too often"
    )


def check_selection(selection):
    where = "the selection on development"
    keys(selection, POINT, (), where)
    require(
        is_count(selection["cutoff"], *recipes.CUTOFF), f"{where} has no usable cutoff"
    )
    check_point(selection, SPEECH_LIMITS["standalone"], where)


def check_calibration(calibration, model):
    keys(calibration, tuple(SPEECH_LIMITS), (), "the calibration of the report")
    alone, paired = calibration["standalone"], calibration["paired"]
    for name, cutoff in (("standalone", model["cutoff"]), ("paired", model["paired"])):
        point = calibration[name]
        if name == "paired" and cutoff is None:
            require(
                point is None, "the calibration has a paired point without a cutoff"
            )
            continue
        keys(point, POINT, (), f"the {name} calibration")
        require(
            is_count(point["cutoff"], 0, 255) and point["cutoff"] == cutoff,
            f"the {name} calibration is of another cutoff",
        )
        check_point(point, SPEECH_LIMITS[name], f"the {name} calibration")
    if paired is not None:
        old = [alone[key] for key in ("missed_worst", "missed")]
        new = [paired[key] for key in ("missed_worst", "missed")]
        require(
            new != old and all(n <= o for n, o in zip(new, old, strict=True)),
            "the paired cutoff misses no fewer words than the other one",
        )


def check_timing(timing):
    keys(timing, ("step_p95_ms", "unmeasured"), (), "the timing of the report")
    step, reason = timing["step_p95_ms"], timing["unmeasured"]
    if step is None:
        require(
            is_reason(reason), "the report does not say why it has no time of a step"
        )
        return
    require(reason is None, "the report has a time of a step and a reason for none")
    require(is_number(step, 0, 10**6) and step > 0, "the report has no time of a step")
    require(step < STEP_LIMIT_MS, "a step of the model takes too long")


def check_window_report(report, model):
    keys(report, WINDOW_REPORT, (), "the report of the bundle")
    require(report["schema"] == 2, "the report has another schema")
    require(
        report["model_sha256"] == model["sha256"], "the report is about another model"
    )
    for name in ("split", "score"):
        require(matches(DIGEST, report[name]), f"the report has no digest of {name}")
    for name in ("cutoff", "paired"):
        require(report[name] == model[name], f"the report used another {name}")
    reason = report["unpaired"]
    if report["paired"] is None:
        require(
            is_reason(reason),
            "the report does not say why there is no paired cutoff",
        )
    else:
        require(reason is None, "the report has a paired cutoff and a reason for none")
    check_selection(report["selection"])
    check_calibration(report["calibration"], model)
    values = report["limits"]
    keys(values, tuple(LIMITS), (), "the limits of the report")
    for name, value in values.items():
        least = -(10**6) if name == LATENCY else 0
        require(is_number(value, least, 10**6), f"the report has no {name}")
    require(
        all(values[name] <= limit for name, limit in LIMITS.items()),
        "the model did not keep the limits",
    )
    check_timing(report["timing"])
    require(report["passed"] is True, "the model did not pass its verification")


def check_window_provenance(provenance, data, trainer, rejected=None):
    parts = ("schema", "kind", "models", "license_file", "training_corpus")
    keys(provenance, (*parts, "contract", "inputs", "report"), (), "the provenance")
    require(provenance["schema"] == 2, "the provenance has another schema")
    require(provenance["kind"] == "local", "the bundle does not hold a local model")
    models = provenance["models"]
    require(isinstance(models, list) and len(models) == 1, "the bundle needs one model")
    model = models[0]
    names = ("name", "phrase", "file", "sha256", "license", "cutoff", "paired")
    keys(model, names, (), "a model")
    recipes.check_model({"name": model["name"], "phrase": model["phrase"]})
    require(model["file"] == "local.tflite", "the model has another file name")
    require(model["sha256"] == sha256(data), "the model does not have its SHA-256")
    require(model["license"] == LICENCE, f"the model is not under {LICENCE}")
    cutoff = model["cutoff"]
    require(is_count(cutoff, *recipes.CUTOFF), "the cutoff is out of range")
    require(
        model["paired"] is None or is_count(model["paired"], PAIRED_LEAST, cutoff - 1),
        "the paired cutoff is not between 64 and the other cutoff",
    )
    require(
        provenance["contract"] == window.inspect(data),
        "the bundle describes another model",
    )
    require(
        provenance["license_file"] == {"sha256": licence_digest(trainer)},
        "the bundle names another licence text",
    )
    check_training_corpus(provenance["training_corpus"], rejected, WINDOW_USES)
    inputs = provenance["inputs"]
    keys(inputs, WINDOW_INPUTS, (), "the inputs of the bundle")
    require(is_count(inputs["seed"], 0, 2**31 - 1), "the bundle has a wrong seed")
    for name in WINDOW_INPUTS[:4]:
        require(matches(DIGEST, inputs[name]), f"the bundle has no digest of {name}")
    check_processor(inputs["processor"])
    check_window_report(provenance["report"], model)


def pack(source, output, trainer):
    source, output = Path(source), Path(output)
    data = read_regular(source / "model.tflite", window.MODEL_LIMIT)
    licence = read_regular(source / "LICENSE", TEXT_LIMIT)
    require(
        sha256(licence) == licence_digest(trainer),
        "the licence text does not have the pinned SHA-256",
    )
    training = load_json(source / "training.json")
    keys(
        training,
        ("model_sha256", "name", "phrase", *WINDOW_INPUTS),
        (),
        "the training",
    )
    digest = sha256(data)
    require(training["model_sha256"] == digest, "the training made another model")
    report = load_json(source / "report.json")
    keys(report, WINDOW_REPORT, (), "the report")
    provenance = {
        "schema": 2,
        "kind": "local",
        "models": [
            {
                "name": training["name"],
                "phrase": training["phrase"],
                "file": "local.tflite",
                "sha256": digest,
                "license": LICENCE,
                "cutoff": report["cutoff"],
                "paired": report["paired"],
            }
        ],
        "contract": window.inspect(data),
        "license_file": {"sha256": sha256(licence)},
        "training_corpus": {
            "non_commercial": False,
            "statement": NOTE,
            "corpora": load_json(source / "corpora.json", 16 * 1024 * 1024),
        },
        "inputs": {name: training[name] for name in WINDOW_INPUTS},
        "report": report,
    }
    check_window_provenance(provenance, data, trainer)
    output.mkdir(parents=True, exist_ok=True)
    write_atomic(output / "model.tflite", data)
    write_atomic(output / "LICENSE", licence)
    write_atomic(output / "NOTICE", notice(provenance))
    write_atomic(output / "provenance.json", dump_json(provenance))
    return digest


def check_provenance(provenance, digest, trainer, rejected=None):
    keys(
        provenance,
        (
            "schema",
            "kind",
            "models",
            "license_file",
            "training_corpus",
            "trainer",
            "inputs",
            "report",
        ),
        (),
        "the provenance",
    )
    require(provenance["schema"] == 1, "the provenance has another schema")
    require(provenance["kind"] == "local", "the bundle does not hold a local model")
    models = provenance["models"]
    require(isinstance(models, list) and len(models) == 1, "the bundle needs one model")
    model = models[0]
    keys(
        model, ("name", "phrase", "file", "sha256", "license", "cutoff"), (), "a model"
    )
    recipes.check_model({"name": model["name"], "phrase": model["phrase"]})
    require(model["file"] == "local.tflite", "the model has another file name")
    require(matches(DIGEST, model["sha256"]), "the model has no SHA-256")
    require(model["sha256"] == digest, "the model does not have its SHA-256")
    require(model["license"] == LICENCE, f"the model is not under {LICENCE}")
    require(is_count(model["cutoff"], *recipes.CUTOFF), "the cutoff is out of range")
    require(
        provenance["license_file"] == {"sha256": licence_digest(trainer)},
        "the bundle names another licence text",
    )
    code = provenance["trainer"]
    keys(code, ("title", "license", "url", "commit"), (), "the trainer of the bundle")
    check_licence(code["license"], "the trainer of the bundle")
    for value in code.values():
        require(isinstance(value, str) and value.isprintable(), "a damaged trainer")
    check_training_corpus(provenance["training_corpus"], rejected)
    inputs = provenance["inputs"]
    keys(inputs, INPUT_KEYS, (), "the inputs of the bundle")
    require(is_count(inputs["seed"], 0, 2**31 - 1), "the bundle has a wrong seed")
    for name in ("manifest", "recipe", "trainer", "prepared"):
        require(matches(DIGEST, inputs[name]), f"the bundle has no digest of {name}")
    packages = inputs["requirements"]
    keys(packages, ("prepare.txt", "train.txt"), (), "the requirements of the bundle")
    for name, value in packages.items():
        require(matches(DIGEST, value), f"the bundle has no digest of {name}")
    check_processor(inputs["processor"])
    report = provenance["report"]
    keys(report, verify.REPORT_KEYS, (), "the report of the bundle")
    require(report["model_sha256"] == digest, "the report is about another model")
    require(report["recipe"] == inputs["recipe"], "the report used another recipe")
    require(report["cutoff"] == model["cutoff"], "the report used another cutoff")
    require(report["validate"], "the cutoff was not chosen on the validation set")
    require(report["passed"] is True, "the model did not pass its verification")


def read(bundle, trainer):
    bundle = Path(bundle)
    require(bundle.is_dir(), "the bundle is not a directory")
    data = read_regular(bundle / "model.tflite", window.MODEL_LIMIT)
    licence = read_regular(bundle / "LICENSE", TEXT_LIMIT)
    require(
        sha256(licence) == licence_digest(trainer),
        "the licence text of the bundle does not have the pinned SHA-256",
    )
    provenance = parse_json(
        read_regular(bundle / "provenance.json", 16 * 1024 * 1024), "provenance.json"
    )
    require(isinstance(provenance, dict), "the provenance is not an object")
    if provenance.get("schema") == 2:
        check_window_provenance(provenance, data, trainer)
    else:
        contract.inspect(data)
        check_provenance(provenance, sha256(data), trainer)
    text = read_regular(bundle / "NOTICE", TEXT_LIMIT)
    require(
        text == notice(provenance).encode(),
        "the NOTICE of the bundle does not fit its provenance",
    )
    return data, licence, text, provenance


def pin(provenance):
    model = provenance["models"][0]
    names = ["sha256", "name", "phrase", "cutoff"]
    if model.get("paired") is not None:
        names.append("paired")
    return "".join(f"{name}={model[name]}\n" for name in names)


def install(bundle, directory, trainer):
    data, licence, text, provenance = read(bundle, trainer)
    directory = Path(directory)
    require(str(directory) not in ("", "."), "the target is not a directory")
    directory.mkdir(parents=True, exist_ok=True)
    for name in ("PIN", "PROVENANCE.json"):
        if os.path.lexists(directory / name):
            os.unlink(directory / name)
    write_atomic(directory / "local.tflite", data)
    write_atomic(directory / "LICENSE", licence)
    write_atomic(directory / "NOTICE", text)
    write_atomic(directory / "PROVENANCE.json", dump_json(provenance))
    write_atomic(directory / "PIN", pin(provenance))
    return provenance["models"][0]
