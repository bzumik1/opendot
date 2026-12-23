# SPDX-License-Identifier: MIT OR Apache-2.0
import re

from .common import (
    HERE,
    is_count,
    is_number,
    keys,
    load_json,
    matches,
    require,
    text,
)
from .manifest import by_id

RECIPE = HERE / "recipe.json"
NAME = re.compile(r"[a-z][a-z0-9_]{0,31}")
PHRASE = re.compile(r"[A-Za-z0-9'](?:[A-Za-z0-9 ']{0,38}[A-Za-z0-9'])?")
SPLITS = ("train", "validate", "test")
CUTOFF = (128, 254)


def check_model(model):
    keys(model, ("name", "phrase"), (), "the model")
    require(matches(NAME, model["name"]), "the model has an unsafe name")
    require(matches(PHRASE, model["phrase"]), "the model has an unsafe phrase")


def _range(value, low, high, where):
    require(
        isinstance(value, list)
        and len(value) == 2
        and all(is_number(item, low, high) for item in value)
        and value[0] <= value[1],
        f"{where} is not a range from {low} to {high}",
    )


def _share(value, where):
    require(is_number(value, 0, 1), f"{where} is not from 0 to 1")


def _corpus(corpora, name, kinds, where):
    require(name in corpora, f"{where} uses {name!r}, which the manifest does not list")
    require(corpora[name]["kind"] in kinds, f"{where} cannot use {name}")


def _speech(speech, corpora):
    keys(
        speech,
        (
            "texts",
            "near_misses",
            "length_scale",
            "noise_scale",
            "noise_w_scale",
            "voices",
            "clips",
        ),
        (),
        "speech",
    )
    for part in ("texts", "near_misses"):
        require(isinstance(speech[part], list) and speech[part], f"{part} is empty")
        for value in speech[part]:
            text(value, f"a text of {part}", 200)
        require(len(set(speech[part])) == len(speech[part]), f"{part} repeats a text")
    for part in ("length_scale", "noise_scale", "noise_w_scale"):
        _range(speech[part], 0.1, 3, part)
    keys(speech["voices"], SPLITS, (), "voices")
    keys(speech["clips"], SPLITS, (), "clips")
    taken = {}
    for split in SPLITS:
        voices = speech["voices"][split]
        require(isinstance(voices, list) and voices, f"{split} has no voices")
        for voice in voices:
            keys(voice, ("corpus", "speakers", "weight"), (), f"a voice of {split}")
            _corpus(corpora, voice["corpus"], ("voice",), split)
            _range(voice["speakers"], 0, 9999, f"the speakers of {voice['corpus']}")
            require(is_number(voice["weight"], 0.01, 100), "a voice has a wrong weight")
            for speaker in range(voice["speakers"][0], voice["speakers"][1] + 1):
                other = taken.setdefault((voice["corpus"], speaker), split)
                require(
                    other == split,
                    f"{voice['corpus']} speaker {speaker} is in {other} and {split}",
                )
        keys(speech["clips"][split], ("positive", "near_miss"), (), f"clips of {split}")
        for count in speech["clips"][split].values():
            require(is_count(count, 1, 1000000), f"{split} has a wrong clip count")


def _audio(audio, corpora):
    keys(audio, ("speech", "noise", "rir", "keywords"), (), "audio")
    keywords = audio["keywords"]
    for part, kinds in (("speech", ("speech",)), ("noise", ("noise", "speech"))):
        keys(audio[part], SPLITS, (), part)
        seen = {}
        for split in SPLITS:
            require(isinstance(audio[part][split], list), f"{part} is not a list")
            for source in audio[part][split]:
                keys(source, ("corpus", "files", "members"), (), f"{part} of {split}")
                text(source["members"], f"the members of {source['corpus']}")
                _corpus(corpora, source["corpus"], kinds, f"{part} of {split}")
                listed = {file["name"] for file in corpora[source["corpus"]]["files"]}
                require(
                    isinstance(source["files"], list)
                    and source["files"]
                    and set(source["files"]) <= listed,
                    f"{part} of {split} names a file {source['corpus']} does not list",
                )
                for name in source["files"]:
                    require(
                        seen.setdefault((source["corpus"], name), split) == split
                        or "per_item" in corpora[source["corpus"]],
                        f"{name} is in two splits of {part}",
                    )
    keys(keywords, ("corpus", "file", "clips_per_stream"), (), "keywords")
    _corpus(corpora, keywords["corpus"], ("speech",), "keywords")
    require(
        keywords["file"]
        in {file["name"] for file in corpora[keywords["corpus"]]["files"]},
        "keywords names a file the manifest does not list",
    )
    require(is_count(keywords["clips_per_stream"], 1, 60), "a wrong keyword stream")
    keys(audio["rir"], ("corpus", "rooms", "count"), (), "rir")
    _corpus(corpora, audio["rir"]["corpus"], ("rir",), "rir")
    require(
        isinstance(audio["rir"]["rooms"], list) and audio["rir"]["rooms"], "no rooms"
    )
    for room in audio["rir"]["rooms"]:
        text(room, "a room size")
    keys(audio["rir"]["count"], SPLITS, (), "the count of rir")
    for count in audio["rir"]["count"].values():
        require(is_count(count, 1, 100000), "a wrong count of rir")


def _augment(augment):
    keys(
        augment,
        (
            "variants",
            "rir",
            "noise",
            "babble",
            "context",
            "tilt",
            "snr_db",
            "babble_snr_db",
            "speech_snr_db",
            "speech_noise",
            "speech_rir",
            "level_dbfs",
        ),
        (),
        "augment",
    )
    for part in (
        "rir",
        "noise",
        "babble",
        "context",
        "tilt",
        "speech_noise",
        "speech_rir",
    ):
        _share(augment[part], part)
    for part in ("snr_db", "babble_snr_db", "speech_snr_db"):
        _range(augment[part], -20, 60, part)
    _range(augment["level_dbfs"], -60, 0, "level_dbfs")
    require(is_count(augment["variants"], 1, 100), "variants is not a count")


def _architecture(architecture):
    keys(
        architecture,
        (
            "clip_ms",
            "stride",
            "first_conv_filters",
            "first_conv_kernel_size",
            "pointwise_filters",
            "repeat_in_block",
            "mixconv_kernel_sizes",
            "residual_connection",
        ),
        (),
        "architecture",
    )
    require(is_count(architecture["clip_ms"], 500, 4000), "clip_ms is out of range")
    require(is_count(architecture["stride"], 1, 10), "stride is out of range")
    require(is_count(architecture["first_conv_filters"], 0, 256), "a wrong first layer")
    require(
        is_count(architecture["first_conv_kernel_size"], 1, 31), "a wrong first kernel"
    )
    blocks = architecture["pointwise_filters"]
    require(
        isinstance(blocks, list)
        and 1 <= len(blocks) <= 12
        and all(is_count(value, 1, 512) for value in blocks),
        "the blocks have wrong filters",
    )
    for part, low, high in (("repeat_in_block", 1, 8), ("residual_connection", 0, 1)):
        require(
            isinstance(architecture[part], list)
            and len(architecture[part]) == len(blocks)
            and all(is_count(value, low, high) for value in architecture[part]),
            f"{part} does not fit the blocks",
        )
    kernels = architecture["mixconv_kernel_sizes"]
    require(
        isinstance(kernels, list)
        and len(kernels) == len(blocks)
        and all(
            isinstance(sizes, list)
            and sizes
            and all(is_count(size, 1, 63) and size % 2 for size in sizes)
            for sizes in kernels
        ),
        "mixconv_kernel_sizes does not fit the blocks",
    )


def _training(training):
    keys(
        training,
        (
            "batch",
            "phases",
            "end_jitter_frames",
            "average",
            "check_every",
            "mix",
            "negative_weight",
        ),
        (),
        "training",
    )
    require(is_count(training["batch"], 8, 4096), "batch is out of range")
    require(isinstance(training["phases"], list) and training["phases"], "no phases")
    for phase in training["phases"]:
        keys(phase, ("steps", "rate"), (), "a phase")
        require(is_count(phase["steps"], 1, 1000000), "a phase has wrong steps")
        require(is_number(phase["rate"], 1e-7, 1), "a phase has a wrong rate")
    require(is_count(training["end_jitter_frames"], 0, 50), "a wrong end jitter")
    require(is_number(training["average"], 0, 0.99999), "average is out of range")
    require(is_count(training["check_every"], 1, 1000000), "a wrong check_every")
    require(is_number(training["negative_weight"], 0.1, 1000), "a wrong weight")
    keys(training["mix"], ("positive", *NEGATIVES), (), "mix")
    for share in training["mix"].values():
        require(is_number(share, 0, 1000), "mix has a wrong share")
    require(training["mix"]["positive"] > 0, "mix has no positives")


NEGATIVES = ("near_miss", "speech", "keywords", "noise")


def _limits(recipe):
    keys(
        recipe["budgets"],
        ("model_bytes", "detector_bytes", "macs_per_second", "real_time_factor"),
        (),
        "budgets",
    )
    for name, value in recipe["budgets"].items():
        require(is_count(value, 1, 10**9), f"{name} is not a count")
    keys(
        recipe["acceptance"],
        (
            "false_rejects",
            "false_accepts_per_hour",
            "noise_accepts_per_hour",
            "stray",
            "near_miss_accepts",
            "latency_p95_ms",
        ),
        (),
        "acceptance",
    )
    _share(recipe["acceptance"]["false_rejects"], "false_rejects")
    _share(recipe["acceptance"]["near_miss_accepts"], "near_miss_accepts")
    _share(recipe["acceptance"]["stray"], "stray")
    for name in ("false_accepts_per_hour", "noise_accepts_per_hour"):
        require(
            is_number(recipe["acceptance"][name], 0, 1000), f"{name} is out of range"
        )
    require(
        is_count(recipe["acceptance"]["latency_p95_ms"], 10, 5000),
        "latency_p95_ms is out of range",
    )
    keys(recipe["selection"], ("false_accepts_per_hour",), (), "selection")
    require(
        is_number(
            recipe["selection"]["false_accepts_per_hour"],
            0,
            recipe["acceptance"]["false_accepts_per_hour"],
        ),
        "the selection is looser than the acceptance",
    )
    cutoffs = recipe["cutoffs"]
    require(
        isinstance(cutoffs, list)
        and cutoffs
        and cutoffs == sorted(set(cutoffs))
        and all(is_count(value, *CUTOFF) for value in cutoffs),
        "cutoffs is not a rising list from 128 to 254",
    )


def check_recipe(recipe, manifest):
    keys(
        recipe,
        (
            "schema",
            "seed",
            "model",
            "speech",
            "audio",
            "augment",
            "architecture",
            "training",
            "cutoffs",
            "budgets",
            "acceptance",
            "selection",
        ),
        (),
        "the recipe",
    )
    require(recipe["schema"] == 1, "the recipe has another schema")
    require(is_count(recipe["seed"], 0, 2**31 - 1), "the seed is out of range")
    corpora = by_id(manifest)
    check_model(recipe["model"])
    _speech(recipe["speech"], corpora)
    _audio(recipe["audio"], corpora)
    _augment(recipe["augment"])
    _architecture(recipe["architecture"])
    _training(recipe["training"])
    _limits(recipe)
    return recipe


def load_recipe(path, manifest):
    return check_recipe(load_json(path), manifest)
