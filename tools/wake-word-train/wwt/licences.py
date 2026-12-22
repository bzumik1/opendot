# SPDX-License-Identifier: MIT OR Apache-2.0
import re
import unicodedata
from urllib.parse import unquote

from .common import Refused, require

ALLOWED = ("Apache-2.0", "CC-BY-4.0", "CC0-1.0", "MIT")

LICENCE_URLS = {
    "http://creativecommons.org/publicdomain/zero/1.0/": "CC0-1.0",
    "https://creativecommons.org/publicdomain/zero/1.0/": "CC0-1.0",
    "http://creativecommons.org/licenses/by/4.0/": "CC-BY-4.0",
    "https://creativecommons.org/licenses/by/4.0/": "CC-BY-4.0",
}

LICENCE_TEXTS = {
    "Apache-2.0": "https://www.apache.org/licenses/LICENSE-2.0",
    "CC-BY-4.0": "https://creativecommons.org/licenses/by/4.0/",
    "CC0-1.0": "https://creativecommons.org/publicdomain/zero/1.0/",
    "MIT": "https://opensource.org/license/mit",
}

ALWAYS_REJECTED = ("wham", "kahrendt microwakeword")
PER_ITEM_SOURCES = ("fsd50k", "freesound")
JOINED_LENGTH = 5

UNKNOWN = {
    "",
    "custom",
    "n/a",
    "noassertion",
    "none",
    "other",
    "proprietary",
    "public domain",
    "see dataset",
    "tbd",
    "unclear",
    "unknown",
    "unlicensed",
}


def check_licence(value, where):
    if value is None or not isinstance(value, str):
        raise Refused(f"{where} has no licence")
    if value in ALLOWED:
        return value
    folded = value.strip().lower()
    if folded in UNKNOWN or folded.startswith("licenseref"):
        raise Refused(f"{where} has a missing or unknown licence: {value!r}")
    parts = re.split(r"[^a-z0-9]+", folded)
    if "nc" in parts or "noncommercial" in folded.replace("-", "").replace(" ", ""):
        raise Refused(f"{where} is non-commercial: {value!r}")
    if "nd" in parts or "noderivatives" in folded.replace("-", "").replace(" ", ""):
        raise Refused(f"{where} forbids derivatives: {value!r}")
    if "sa" in parts or "sharealike" in folded.replace("-", "").replace(" ", ""):
        raise Refused(f"{where} is share-alike: {value!r}")
    raise Refused(
        f"{where} has the licence {value!r}, which is not one of {', '.join(ALLOWED)}"
    )


def words(value):
    plain = unicodedata.normalize("NFKD", unquote(value))
    plain = "".join(sign for sign in plain if not unicodedata.combining(sign))
    return re.findall(r"[a-z0-9]+", plain.lower())


def names(pattern, value):
    wanted = words(pattern)
    require(wanted, "a rejected name has no letters")
    found = words(value)
    joined = "".join(wanted)
    if len(joined) >= JOINED_LENGTH or pattern in ALWAYS_REJECTED:
        return joined in "".join(found)
    last = len(wanted) - 1
    for start in range(len(found) - last):
        if found[start : start + last] == wanted[:last] and found[
            start + last
        ].startswith(wanted[last]):
            return True
    return False


def has_item_licences(values):
    return any(names(source, value) for source in PER_ITEM_SOURCES for value in values)


def check_name(value, rejected, where):
    for pattern in (*ALWAYS_REJECTED, *rejected):
        if names(pattern, value):
            raise Refused(f"{where} names the rejected source {pattern!r}")
