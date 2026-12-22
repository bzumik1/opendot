# SPDX-License-Identifier: MIT OR Apache-2.0
import re
from urllib.parse import urlsplit

from .common import (
    DIGEST,
    FILE_NAME,
    HERE,
    IDENTIFIER,
    Refused,
    canonical,
    is_count,
    keys,
    load_json,
    matches,
    require,
    sha256,
    text,
)
from .licences import (
    ALWAYS_REJECTED,
    LICENCE_URLS,
    check_licence,
    check_name,
    has_item_licences,
    names,
)

KINDS = ("speech", "noise", "rir", "voice")
CORPORA = HERE / "corpora.json"
TRAINER = HERE / "trainer.json"
COMMIT = re.compile(r"[0-9a-f]{40}")
TRAINER_NAME = re.compile(r"(?:[A-Za-z0-9_]+/){0,2}[A-Za-z0-9_]+(?:\.py)?")
FILE_LIMIT = 64 * 1024**3
CARD = "MODEL_CARD"
FROM_SCRATCH = "none"
CARD_LICENCES = {
    "CC0": "CC0-1.0",
    "CC BY 4.0": "CC-BY-4.0",
    "https://creativecommons.org/licenses/by/4.0/": "CC-BY-4.0",
}
CARD_LICENCE = re.compile(r"^\* License: ([^(\n]+?)(?: \([^\n]*\))?$", re.MULTILINE)
CARD_TRAINING = re.compile(
    r"^## Training\n\n(.+?)(?:\n\n|\Z)", re.MULTILINE | re.DOTALL
)
CARD_BASE = re.compile(
    r"Finetuned (?:for \d+ epochs )?from the (?:U\.S\. English )?(\w+) base model\b"
)


def check_url(value, where, schemes=("https",)):
    text(value, where)
    parts = urlsplit(value)
    require(
        parts.scheme in schemes, f"{where} is not an {' or '.join(schemes)} address"
    )
    require(parts.hostname and "." in parts.hostname, f"{where} has no host")
    require(
        parts.username is None and parts.password is None, f"{where} has credentials"
    )
    require(
        value.isascii() and not parts.fragment and "\\" not in value,
        f"{where} is not a plain address",
    )
    return value


def title(value, where):
    text(value, where)
    require(value.isascii(), f"{where} is not plain ASCII")
    return value


def check_files(files, where, pattern=FILE_NAME):
    require(isinstance(files, list) and files, f"{where} has no files")
    seen = set()
    for file in files:
        keys(file, ("name", "url", "size", "sha256"), (), f"a file of {where}")
        name = file["name"]
        require(matches(pattern, name), f"{where} has an unsafe file name: {name!r}")
        require(".." not in name, f"{where} has an unsafe file name: {name!r}")
        require(name.lower() not in seen, f"{where} lists {name} twice")
        seen.add(name.lower())
        check_url(file["url"], f"the address of {name}")
        require(is_count(file["size"], 0, FILE_LIMIT), f"{name} has no usable size")
        require(matches(DIGEST, file["sha256"]), f"{name} has no SHA-256")


def check_lineage(lineage, rejected, where):
    require(isinstance(lineage, list), f"the lineage of {where} is not a list")
    for source in lineage:
        wanted = ("title", "license", "url", "attribution")
        keys(source, wanted, (), f"the lineage of {where}")
        title(source["title"], f"a source of {where}")
        text(source["attribution"], f"the attribution of a source of {where}")
        check_url(source["url"], f"a source of {where}")
        check_licence(source["license"], f"{source['title']}, a source of {where},")
        for name in ("title", "url", "attribution"):
            check_name(source[name], rejected, where)
        require(
            not has_item_licences((source["title"], source["url"])),
            f"{source['title']}, a source of {where}, has a licence for each item",
        )


def check_voice(corpus, rejected, where):
    require(corpus["derived_from"], f"the voice {where} does not name its data")
    require("base_voice" in corpus, f"the voice {where} does not name its base voice")
    base = title(corpus["base_voice"], f"the base voice of {where}")
    for name in (base, f"en_US {base}", f"en_GB {base}"):
        check_name(name, rejected, where)
    require(
        CARD in {file["name"] for file in corpus["files"]},
        f"the voice {where} has no {CARD}",
    )
    require(
        base == FROM_SCRATCH
        or any(names(base, source["title"]) for source in corpus["derived_from"]),
        f"the data of {where} does not name the base voice {base}",
    )


def check_card(corpus, data):
    where = f"the {CARD} of {corpus['id']}"
    try:
        card = data.decode()
    except UnicodeDecodeError:
        raise Refused(f"{where} is not a text") from None
    licences = [CARD_LICENCES.get(value) for value in CARD_LICENCE.findall(card)]
    require(licences == [corpus["license"]], f"{where} states another licence")
    training = CARD_TRAINING.findall(card)
    require(len(training) == 1, f"{where} does not describe the training")
    told = " ".join(training[0].split())
    found = CARD_BASE.match(told)
    base = found[1] if found else None
    if told.startswith("Trained from scratch"):
        base = FROM_SCRATCH
    require(
        base == corpus["base_voice"],
        f"{where} names the base voice {base}, not {corpus['base_voice']}",
    )


def check_items(corpus, where):
    items = corpus["per_item"]
    keys(items, ("file", "member", "field", "allow"), (), f"the items of {where}")
    require(
        items["file"] in {file["name"] for file in corpus["files"]},
        f"{where} reads its item licences from a file it does not list",
    )
    text(items["member"], f"the item list of {where}")
    text(items["field"], f"the licence field of {where}")
    require(
        isinstance(items["allow"], dict) and items["allow"],
        f"{where} allows no item licence",
    )
    for url, licence in items["allow"].items():
        check_licence(licence, f"an item of {where}")
        require(
            LICENCE_URLS.get(url) == licence,
            f"{where} maps {url!r} to {licence}, which it is not",
        )


CORPUS_KEYS = (
    "id",
    "title",
    "kind",
    "license",
    "evidence_url",
    "attribution",
    "files",
    "derived_from",
)


def check_corpus(corpus, rejected, itemized=None):
    optional = ("per_item", "base_voice")
    keys(corpus, ("id",), (*CORPUS_KEYS, *optional), "a corpus")
    where = corpus["id"]
    require(matches(IDENTIFIER, where), f"a corpus has an unsafe id: {where!r}")
    check_licence(corpus.get("license"), where)
    keys(corpus, CORPUS_KEYS, optional, where)
    title(corpus["title"], f"the title of {where}")
    text(corpus["attribution"], f"the attribution of {where}")
    require(corpus["kind"] in KINDS, f"{where} has an unknown kind")
    check_url(corpus["evidence_url"], f"the evidence of {where}")
    check_files(corpus["files"], where)
    named = (
        where,
        corpus["title"],
        corpus["evidence_url"],
        corpus["attribution"],
        *(file["name"] for file in corpus["files"]),
        *(file["url"] for file in corpus["files"]),
    )
    for value in named:
        check_name(value, rejected, where)
    check_lineage(corpus["derived_from"], rejected, where)
    if corpus["kind"] == "voice":
        check_voice(corpus, rejected, where)
    else:
        require("base_voice" not in corpus, f"{where} is no voice but has a base voice")
    if itemized is None:
        itemized = "per_item" in corpus
    require(
        itemized or not has_item_licences(named),
        f"{where} has a licence for each item, which its entry does not check",
    )
    if "per_item" in corpus:
        check_items(corpus, where)


def check_rejected(entries):
    require(isinstance(entries, list), "the rejected sources are not a list")
    patterns = []
    for entry in entries:
        keys(
            entry,
            ("title", "license", "reason", "evidence_url", "match"),
            (),
            "a rejected source",
        )
        title = text(entry["title"], "the title of a rejected source")
        text(entry["license"], f"the licence of {title}")
        text(entry["reason"], f"the reason against {title}")
        check_url(
            entry["evidence_url"], f"the evidence against {title}", ("https", "http")
        )
        require(
            isinstance(entry["match"], list) and entry["match"],
            f"{title} has no names to match",
        )
        for pattern in entry["match"]:
            text(pattern, f"a name of {title}")
            require(
                sum(map(len, pattern.split())) >= 3, f"a name of {title} is too short"
            )
            patterns.append(pattern)
    for name in ALWAYS_REJECTED:
        require(
            any(names(pattern, name) for pattern in patterns),
            f"the rejected sources do not list {name}",
        )
    return patterns


def check_manifest(manifest):
    keys(manifest, ("schema", "corpora", "rejected"), (), "the manifest")
    require(manifest["schema"] == 1, "the manifest has another schema")
    rejected = check_rejected(manifest["rejected"])
    require(
        isinstance(manifest["corpora"], list) and manifest["corpora"],
        "the manifest has no corpora",
    )
    seen = set()
    for corpus in manifest["corpora"]:
        check_corpus(corpus, rejected)
        require(corpus["id"].lower() not in seen, f"{corpus['id']} is listed twice")
        seen.add(corpus["id"].lower())
    return manifest


def check_trainer(trainer):
    keys(
        trainer,
        ("schema", "title", "license", "url", "commit", "files"),
        (),
        "the trainer list",
    )
    require(trainer["schema"] == 1, "the trainer list has another schema")
    text(trainer["title"], "the title of the trainer")
    check_licence(trainer["license"], "the trainer")
    check_url(trainer["url"], "the address of the trainer")
    require(matches(COMMIT, trainer["commit"]), "the trainer has no pinned commit")
    check_files(trainer["files"], "the trainer", TRAINER_NAME)
    for file in trainer["files"]:
        require(
            trainer["commit"] in file["url"].split("/"),
            f"{file['name']} is not from the pinned commit",
        )
    return trainer


def load_manifest(path=CORPORA):
    return check_manifest(load_json(path))


def load_trainer(path=TRAINER):
    return check_trainer(load_json(path))


def digest(value):
    return sha256(canonical(value))


def by_id(manifest):
    return {corpus["id"]: corpus for corpus in manifest["corpora"]}
