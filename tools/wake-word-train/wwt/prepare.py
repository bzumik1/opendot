# SPDX-License-Identifier: MIT OR Apache-2.0
import math
import multiprocessing
from concurrent.futures import ProcessPoolExecutor
from fnmatch import fnmatchcase
from pathlib import PurePosixPath

import numpy as np

from . import audio, harness, scenes, speech
from .archives import Zip, tar_members
from .bank import Bank, Writer
from .common import (
    HERE,
    Refused,
    dump_json,
    load_json,
    parse_json,
    pinned_packages,
    require,
    sha256,
    sha256_file,
    write_atomic,
)
from .fetch import open_pinned, say
from .manifest import CARD, by_id, check_card, digest
from .recipe import SPLITS
from .verify import KINDS, bank_name

RATE = audio.RATE
TRAIN_STREAM = 60 * RATE
VERIFY_STREAM = 600 * RATE
NOISE_ITEM = 30 * RATE
SPLIT_SHARES = (("train", 0.8), ("validate", 0.1), ("test", 0.1))
SHARED = ("audio.py", "bank.py", "common.py", "prepare.py")
CODE = {
    "noise": (*SHARED, "archives.py"),
    "rir": (*SHARED, "archives.py"),
    "speech": (*SHARED, "archives.py"),
    "keywords": (*SHARED, "archives.py"),
    "voices": (*SHARED, "speech.py"),
    "scenes": (*SHARED, "harness.py", "scenes.py"),
}
DATA = {
    "noise": ("noise",),
    "rir": ("rir",),
    "speech": ("speech",),
    "keywords": ("speech",),
    "voices": ("voice",),
    "scenes": (),
}
CHUNK = 64


def split_of(seed, group):
    value = float(audio.generator(seed, "split", group).random())
    for split, share in SPLIT_SHARES:
        if value < share:
            return split
        value -= share
    return "test"


def allowed_items(corpus, work):
    rule = corpus["per_item"]
    path = open_pinned(corpus, rule["file"], work)
    with Zip([path]) as archive:
        listed = parse_json(archive.read(rule["member"]), rule["member"])
    require(isinstance(listed, dict), f"{rule['member']} is not an object")
    result = {}
    for name, facts in listed.items():
        licence = rule["allow"].get(facts.get(rule["field"]))
        if licence is not None:
            result[name] = (licence, facts.get("uploader") or name)
    require(result, f"{corpus['id']} has no item with an allowed licence")
    return result


def members(corpus, source, work):
    paths = [open_pinned(corpus, name, work) for name in source["files"]]

    def wanted(name):
        return fnmatchcase(name, source["members"])

    if all(path.name.endswith(".tar.gz") for path in paths):
        for path in paths:
            yield from tar_members(path, wanted)
        return
    whole = any(path.name.endswith(".z01") for path in paths)
    for group in [paths] if whole else [[path] for path in paths]:
        with Zip(group) as archive:
            for name in sorted(archive.members):
                if wanted(name):
                    yield name, archive.read(name)


class Used:
    def __init__(self):
        self.entries = {}

    def add(self, corpus, files, split, licence=None):
        entry = self.entries.setdefault(
            corpus["id"], {"files": set(), "use": set(), "item_licenses": {}}
        )
        entry["files"].update(files)
        entry["use"].add(split)
        if licence:
            counts = entry["item_licenses"]
            counts[licence] = counts.get(licence, 0) + 1

    def facts(self):
        return {
            name: {
                "files": sorted(entry["files"]),
                "use": [split for split in SPLITS if split in entry["use"]],
                "item_licenses": entry["item_licenses"],
            }
            for name, entry in self.entries.items()
        }


def make_noise(context, split):
    used = Used()
    writer = Writer(context.directory, f"noise-{split}", 2)
    for source in context.recipe["audio"]["noise"][split]:
        corpus = context.corpora[source["corpus"]]
        items = allowed_items(corpus, context.work) if "per_item" in corpus else None
        names = list(source["files"])
        if items is not None:
            names.append(corpus["per_item"]["file"])
        for name, data in members(corpus, source, context.work):
            licence = None
            if items is not None:
                facts = items.get(PurePosixPath(name).stem)
                if facts is None:
                    continue
                licence, group = facts
                if split_of(context.seed, f"{corpus['id']}/{group}") != split:
                    continue
            samples = audio.decode(data)
            if len(samples) < RATE // 10 or audio.rms(samples) < 1e-4:
                continue
            count = max(1, round(len(samples) / NOISE_ITEM))
            size = math.ceil(len(samples) / count)
            for start in range(0, len(samples), size):
                writer.add(audio.to_bytes(samples[start : start + size]))
            used.add(corpus, names, split, licence)
    return {writer.path.stem: writer.close()}, used


def make_rir(context, split):
    used = Used()
    plan = context.recipe["audio"]["rir"]
    corpus = context.corpora[plan["corpus"]]
    names = [file["name"] for file in corpus["files"]]
    writer = Writer(context.directory, f"rir-{split}", 2)
    with Zip([open_pinned(corpus, name, context.work) for name in names]) as archive:
        found = []
        for name in sorted(archive.members):
            parts = name.split("/")
            if len(parts) != 4 or not name.endswith(".wav"):
                continue
            room = f"{parts[1]}/{parts[2]}"
            if parts[1] in plan["rooms"] and split_of(context.seed, room) == split:
                found.append(name)
        count = min(len(found), plan["count"][split])
        rng = audio.generator(context.seed, "rir", split)
        for index in sorted(rng.permutation(len(found))[:count]):
            samples = audio.decode(archive.read(found[index]))
            writer.add(audio.to_bytes(audio.direct_path(samples)[0] * 0.99))
    used.add(corpus, names, split)
    return {writer.path.stem: writer.close()}, used


def make_speech(context, split):
    used = Used()
    limit = TRAIN_STREAM if split == "train" else VERIFY_STREAM
    writer = Writer(context.directory, f"speech-{split}", 2)
    parts, size, place = [], 0, None

    def flush():
        nonlocal parts, size
        if parts:
            writer.add(b"".join(parts))
        parts, size = [], 0

    def ready():
        for source in context.recipe["audio"]["speech"][split]:
            corpus = context.corpora[source["corpus"]]
            used.add(corpus, source["files"], split)
            yield from members(corpus, source, context.work)

    for name, data in context.map(decode_member, ready()):
        folder = PurePosixPath(name).parent
        if folder != place or size + len(data) > limit * 2:
            flush()
            place = folder
        parts.append(data)
        size += len(data)
    flush()
    return {writer.path.stem: writer.close()}, used


def decode_member(member):
    name, data = member
    return name, audio.to_bytes(audio.decode(data))


def make_keywords(context, split):
    used = Used()
    plan = context.recipe["audio"]["keywords"]
    corpus = context.corpora[plan["corpus"]]
    used.add(corpus, [plan["file"]], split)
    path = open_pinned(corpus, plan["file"], context.work)
    lists = {"./validation_list.txt": "validate", "./testing_list.txt": "test"}
    held = {}
    for name, data in tar_members(path, lists.__contains__):
        for line in data.decode("ascii").split():
            held[f"./{line}"] = lists[name]
    require(len(held) > 1000, "the keyword archive has no split lists")

    def wanted(name):
        return (
            name.endswith(".wav")
            and not name.startswith("./_")
            and held.get(name, "train") == split
        )

    writer = Writer(context.directory, f"keywords-{split}", 2)
    for _, data in context.map(decode_member, tar_members(path, wanted)):
        writer.add(data)
    return {writer.path.stem: writer.close()}, used


def speak_chunk(task):
    path, jobs, seed, targets = task
    return speech.speak(path, jobs, seed, targets)


def make_voices(context, split):
    used = Used()
    plan = context.recipe["speech"]
    voices = plan["voices"][split]
    paths = {}
    for voice in voices:
        corpus = context.corpora[voice["corpus"]]
        files = [file["name"] for file in corpus["files"]]
        for name in files:
            open_pinned(corpus, name, context.work)
        check_card(corpus, open_pinned(corpus, CARD, context.work).read_bytes())
        model = next(name for name in files if name.endswith(".onnx"))
        paths[voice["corpus"]] = context.work / "corpora" / voice["corpus"] / model
        used.add(corpus, files, split)
    facts = {}
    for kind, texts in (
        ("positive", plan["texts"]),
        ("near_miss", plan["near_misses"]),
    ):
        rng = audio.generator(context.seed, "voices", split, kind)
        jobs = speech.plan(rng, voices, texts, plan["clips"][split][kind], plan)
        targets = plan["texts"] if kind == "near_miss" else []
        tasks = []
        for name in dict.fromkeys(job["corpus"] for job in jobs):
            mine = [job for job in jobs if job["corpus"] == name]
            for start in range(0, len(mine), CHUNK):
                seed = speech.seed_of(context.seed, split, kind, name, start)
                tasks.append((paths[name], mine[start : start + CHUNK], seed, targets))
        writer = Writer(context.directory, f"voice-{split}-{kind}", 2)
        dropped = 0
        for task, results in zip(tasks, context.map(speak_chunk, tasks), strict=True):
            for job, data in zip(task[1], results, strict=True):
                if data is None:
                    dropped += 1
                    continue
                writer.add(data, text=job["text"], voice=job["corpus"])
        require(len(writer.items) > 0, f"no {kind} clip of {split} is usable")
        facts[writer.path.stem] = writer.close() | {"dropped": dropped}
    return facts, used


STATE = {}


def open_sources(directory, names, plan, seed, binary):
    STATE["plan"], STATE["seed"], STATE["binary"] = plan, seed, binary
    STATE["banks"] = {name: Bank(directory, name, check=False) for name in names}


def sources(split):
    banks = STATE["banks"]
    return scenes.Sources(
        banks[f"noise-{split}"], banks[f"rir-{split}"], banks[f"speech-{split}"]
    )


def phrase_scene(split, kind, index, variant):
    rng = audio.generator(STATE["seed"], "scene", split, kind, index, variant)
    bank = STATE["banks"][f"voice-{split}-{kind}"]
    dry = audio.from_bytes(bank.read(index))
    lead = scenes.LEAD if split == "train" else scenes.LEAD + RATE // 2
    tail = scenes.TAIL if split == "train" else 3 * RATE // 2
    scene, start, end = scenes.phrase(
        rng, dry, sources(split), STATE["plan"], lead, tail
    )
    facts = {"start": start, "end": end, "text": bank.items[index]["text"]}
    return audio.to_bytes(scene), facts


def negative_scene(split, kind, index, variant):
    rng = audio.generator(STATE["seed"], "scene", split, kind, index, variant)
    if kind == "keywords":
        bank = STATE["banks"][f"keywords-{split}"]
        clips = [audio.from_bytes(bank.read(at)) for at in index]
        samples = scenes.speech(
            rng, scenes.stream(rng, clips), sources(split), STATE["plan"]
        )
    elif kind == "speech":
        samples = audio.from_bytes(STATE["banks"][f"speech-{split}"].read(index))
        samples = scenes.speech(rng, samples, sources(split), STATE["plan"])
    else:
        samples = audio.from_bytes(STATE["banks"][f"noise-{split}"].read(index))
        samples = scenes.background(rng, samples, STATE["plan"])
    return audio.to_bytes(samples), {}


def scene_chunk(task):
    split, kind, jobs, as_features = task
    make = phrase_scene if kind in ("positive", "near_miss") else negative_scene
    made = [make(split, kind, index, variant) for index, variant in jobs]
    if not as_features:
        return made
    rows = harness.features(STATE["binary"], [data for data, _ in made])
    results = []
    for data, (_, facts) in zip(rows, made, strict=True):
        if "end" in facts:
            facts = {"end": max(0, math.ceil((facts["end"] - 480) / 160))}
        results.append((data, facts))
    return results


def scene_jobs(context, split, kind, counts):
    variants = context.recipe["augment"]["variants"] if split == "train" else 1
    if kind in ("positive", "near_miss"):
        count = counts[f"voice-{split}-{kind}"]
        return [
            (index, variant) for index in range(count) for variant in range(variants)
        ]
    if kind == "keywords":
        size = context.recipe["audio"]["keywords"]["clips_per_stream"]
        count = counts[f"keywords-{split}"]
        order = audio.generator(context.seed, "keywords", split).permutation(count)
        return [
            (tuple(int(value) for value in order[start : start + size]), 0)
            for start in range(0, count, size)
        ]
    return [(index, 0) for index in range(counts[f"{kind}-{split}"])]


def make_scenes(context, split):
    banks = [f"noise-{split}", f"rir-{split}", f"speech-{split}"]
    banks += [f"voice-{split}-positive", f"voice-{split}-near_miss"]
    if split == "train":
        kinds = ("positive", "near_miss", "speech", "keywords", "noise")
        banks.append("keywords-train")
    else:
        kinds = KINDS
    counts = {}
    for name in banks:
        with Bank(context.directory, name) as bank:
            counts[name] = len(bank)
    facts = {}
    arguments = (
        context.directory,
        banks,
        context.recipe["augment"],
        context.seed,
        context.binary,
    )
    with context.pool(open_sources, arguments) as pool:
        for kind in kinds:
            jobs = scene_jobs(context, split, kind, counts)
            size = 32 if kind in ("positive", "near_miss", "keywords") else 2
            tasks = [
                (split, kind, jobs[start : start + size], split == "train")
                for start in range(0, len(jobs), size)
            ]
            name = f"features-{kind}" if split == "train" else bank_name(split, kind)
            writer = Writer(context.directory, name, 80 if split == "train" else 2)
            for results in bounded(pool, scene_chunk, tasks, context.jobs * 4):
                for data, extra in results:
                    writer.add(data, **extra)
            facts[name] = writer.close()
    return facts, Used()


def bounded(pool, function, tasks, limit):
    waiting = []
    for task in tasks:
        waiting.append(pool.submit(function, task))
        if len(waiting) >= limit:
            yield waiting.pop(0).result()
    for future in waiting:
        yield future.result()


STAGES = (
    ("noise", make_noise, ("audio",)),
    ("rir", make_rir, ("audio",)),
    ("speech", make_speech, ("audio",)),
    ("keywords", make_keywords, ("audio",)),
    ("voices", make_voices, ("speech",)),
    ("scenes", make_scenes, ("audio", "speech", "augment")),
)


class Context:
    def __init__(self, manifest, recipe, work, binary, jobs):
        self.corpora = by_id(manifest)
        self.recipe = recipe
        self.seed = recipe["seed"]
        self.work = work
        self.binary = binary
        self.jobs = jobs
        self.directory = work / "prepared"
        self.directory.mkdir(parents=True, exist_ok=True)

    def pool(self, initializer=None, arguments=()):
        return ProcessPoolExecutor(
            self.jobs,
            mp_context=multiprocessing.get_context("spawn"),
            initializer=initializer,
            initargs=arguments,
        )

    def map(self, function, tasks):
        with self.pool() as pool:
            yield from bounded(pool, function, tasks, self.jobs * 4)


def probe(binary):
    rng = audio.generator("probe")
    samples = np.concatenate([rng.standard_normal(RATE) * 0.01, rng.random(RATE) - 0.5])
    return sha256(harness.features(binary, [audio.to_bytes(samples)])[0])


def fresh(context, facts):
    for name, expected in facts.items():
        try:
            with Bank(context.directory, name) as bank:
                if bank.sha256 != expected["sha256"]:
                    return False
        except (OSError, Refused):
            return False
    return True


def data_facts(manifest, stage):
    return [
        {
            "id": corpus["id"],
            "license": corpus["license"],
            "files": [[file["name"], file["sha256"]] for file in corpus["files"]],
            "per_item": corpus.get("per_item"),
            "base_voice": corpus.get("base_voice"),
        }
        for corpus in manifest["corpora"]
        if corpus["kind"] in DATA[stage]
    ]


def run(manifest, recipe, work, binary, jobs):
    context = Context(manifest, recipe, work, binary, jobs)
    front_end = probe(binary)
    requirements = pinned_packages("prepare.txt")
    banks, used, previous = {}, {}, {}
    for stage, make, parts in STAGES:
        for split in SPLITS:
            if stage == "keywords" and split != "train":
                continue
            key = digest(
                {
                    "stage": [stage, split],
                    "seed": recipe["seed"],
                    "corpora": data_facts(manifest, stage),
                    "recipe": {part: recipe[part] for part in parts},
                    "code": {
                        name: sha256_file(HERE / "wwt" / name) for name in CODE[stage]
                    },
                    "requirements": requirements,
                    "front_end": front_end,
                    "previous": {
                        name: value
                        for name, value in previous.items()
                        if stage == "scenes" and name.endswith(split)
                    },
                }
            )
            state = context.directory / f"stage-{stage}-{split}.json"
            known = load_json(state) if state.exists() else {}
            if known.get("key") != key or not fresh(context, known["banks"]):
                say(f"preparing {stage} for {split}")
                state.unlink(missing_ok=True)
                facts, counted = make(context, split)
                known = {"key": key, "banks": facts, "used": counted.facts()}
                write_atomic(state, dump_json(known))
            banks |= known["banks"]
            previous[f"{stage}-{split}"] = known["key"]
            for name, entry in known["used"].items():
                merge(used, name, entry)
    result = {
        "schema": 1,
        "manifest": digest(manifest),
        "requirements": requirements,
        "banks": {name: banks[name] for name in sorted(banks)},
        "used": {name: used[name] for name in sorted(used)},
    }
    result["digest"] = digest(result)
    write_atomic(context.directory / "prepared.json", dump_json(result))
    return result["digest"]


def merge(used, name, entry):
    mine = used.setdefault(name, {"files": [], "use": [], "item_licenses": {}})
    mine["files"] = sorted({*mine["files"], *entry["files"]})
    mine["use"] = [split for split in SPLITS if split in {*mine["use"], *entry["use"]}]
    for licence, count in entry["item_licenses"].items():
        mine["item_licenses"][licence] = mine["item_licenses"].get(licence, 0) + count
