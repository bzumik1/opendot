# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import json
import os
import re
import stat
from importlib import metadata
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
REPO = HERE.parent.parent
DIGEST = re.compile(r"[0-9a-f]{64}")
IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]{0,63}")
FILE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
PIN = re.compile(r"^([A-Za-z0-9._-]+)==([^\s;\\]+)", re.MULTILINE)
JSON_LIMIT = 4 * 1024 * 1024


class Refused(Exception):
    pass


def require(condition, message):
    if not condition:
        raise Refused(message)


def matches(pattern, value):
    return isinstance(value, str) and pattern.fullmatch(value) is not None


def is_count(value, low, high):
    return type(value) is int and low <= value <= high


def is_number(value, low, high):
    return type(value) in (int, float) and low <= value <= high


def keys(value, needed, optional, where):
    require(isinstance(value, dict), f"{where} is not an object")
    missing = sorted(set(needed) - set(value))
    unknown = sorted(set(value) - set(needed) - set(optional))
    require(not missing, f"{where} has no {', '.join(missing)}")
    require(not unknown, f"{where} has an unknown key: {', '.join(unknown)}")


def text(value, where, limit=2000):
    require(isinstance(value, str), f"{where} is not a text")
    require(0 < len(value) <= limit, f"{where} is empty or too long")
    require(value == value.strip(), f"{where} starts or ends with a space")
    require(value.isprintable(), f"{where} has a control character")
    return value


def _pairs(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"the key {key!r} appears twice")
        result[key] = value
    return result


def _constant(name):
    raise Refused(f"{name} is not a JSON number")


def parse_json(data, where):
    try:
        return json.loads(data, object_pairs_hook=_pairs, parse_constant=_constant)
    except Refused as error:
        raise Refused(f"{where}: {error}") from None
    except (ValueError, RecursionError) as error:
        raise Refused(f"{where} is not valid JSON: {error}") from None


def read_regular(path, limit):
    path = Path(path)
    try:
        handle = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError as error:
        raise Refused(f"cannot open {path.name}: {error.strerror}") from None
    with os.fdopen(handle, "rb") as file:
        require(
            stat.S_ISREG(os.fstat(file.fileno()).st_mode),
            f"{path.name} is not a regular file",
        )
        data = file.read(limit + 1)
    require(len(data) <= limit, f"{path.name} is larger than {limit} bytes")
    return data


def load_json(path, limit=JSON_LIMIT):
    return parse_json(read_regular(path, limit), Path(path).name)


def dump_json(value):
    return json.dumps(value, indent=2, ensure_ascii=False, allow_nan=False) + "\n"


def canonical(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return data.encode()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def pinned_packages(name, folder=HERE / "requirements"):
    data = (folder / name).read_bytes()
    pins = PIN.findall(data.decode())
    require(pins, f"{name} pins no package")
    for package, version in pins:
        try:
            installed = metadata.version(package)
        except metadata.PackageNotFoundError:
            installed = "no version"
        require(
            installed == version,
            f"{name} pins {package} {version}, but {installed} is installed",
        )
    return sha256(data)


def write_atomic(path, data):
    path = Path(path)
    part = path.with_name(path.name + ".part")
    part.unlink(missing_ok=True)
    with open(part, "xb") as file:
        file.write(data if isinstance(data, bytes) else data.encode())
    os.replace(part, path)
