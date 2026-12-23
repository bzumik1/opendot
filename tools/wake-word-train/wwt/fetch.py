# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import http.client
import os
import stat
import sys
import urllib.request

from .common import Refused, read_regular, require

BLOCK = 1024 * 1024
TIMEOUT = 60
ATTEMPTS = 5
HEADERS = {"User-Agent": "file-fetch", "Accept-Encoding": "identity"}


class HttpsOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, file, code, message, headers, address):
        require(
            address.lower().startswith("https://"),
            f"{request.full_url} redirects to an address that is not https",
        )
        return super().redirect_request(request, file, code, message, headers, address)


def opener():
    return urllib.request.build_opener(HttpsOnly())


def say(message):
    print(message, file=sys.stderr, flush=True)


def is_regular(path):
    try:
        return stat.S_ISREG(os.lstat(path).st_mode)
    except FileNotFoundError:
        return False


def digest_of(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def verified(path, file):
    if not is_regular(path):
        return False
    return os.path.getsize(path) == file["size"] and digest_of(path) == file["sha256"]


def _download(connect, file, part):
    have = part.stat().st_size if is_regular(part) else 0
    if have >= file["size"]:
        part.unlink(missing_ok=True)
        have = 0
    headers = dict(HEADERS)
    if have:
        headers["Range"] = f"bytes={have}-"
    request = urllib.request.Request(file["url"], headers=headers)
    with connect.open(request, timeout=TIMEOUT) as answer:
        resumed = have and answer.status == 206
        if have and not resumed:
            have = 0
        with open(part, "ab" if resumed else "wb") as output:
            while block := answer.read(BLOCK):
                have += len(block)
                require(
                    have <= file["size"],
                    f"{file['name']} is larger than the {file['size']} pinned bytes",
                )
                output.write(block)


def fetch_file(file, directory, connect=None):
    target = directory.joinpath(*file["name"].split("/"))
    if verified(target, file):
        return False
    connect = connect or opener()
    target.parent.mkdir(parents=True, exist_ok=True)
    part = target.with_name(target.name + ".part")
    if not is_regular(part):
        part.unlink(missing_ok=True)
    say(f"fetching {file['name']} ({file['size']} bytes)")
    for attempt in range(ATTEMPTS):
        try:
            _download(connect, file, part)
        except Refused:
            part.unlink(missing_ok=True)
            raise
        except (OSError, http.client.HTTPException) as error:
            if getattr(error, "code", None) == 416:
                part.unlink(missing_ok=True)
            if attempt + 1 == ATTEMPTS:
                raise Refused(f"cannot fetch {file['name']}: {error}") from None
            continue
        if part.stat().st_size == file["size"]:
            break
    if part.stat().st_size != file["size"] or digest_of(part) != file["sha256"]:
        part.unlink(missing_ok=True)
        raise Refused(f"{file['name']} does not have the pinned SHA-256")
    os.replace(part, target)
    return True


def fetch_all(manifest, trainer, work, only=()):
    connect = opener()
    known = {corpus["id"] for corpus in manifest["corpora"]} | {"trainer"}
    unknown = sorted(set(only) - known)
    require(not unknown, f"there is no corpus {', '.join(unknown)}")
    count = 0
    if not only or "trainer" in only:
        for file in trainer["files"]:
            count += fetch_file(file, work / "trainer", connect)
    for corpus in manifest["corpora"]:
        if only and corpus["id"] not in only:
            continue
        for file in corpus["files"]:
            count += fetch_file(file, work / "corpora" / corpus["id"], connect)
    return count


def open_pinned(corpus, name, work):
    file = next((file for file in corpus["files"] if file["name"] == name), None)
    require(file is not None, f"{corpus['id']} does not list {name}")
    path = work / "corpora" / corpus["id"] / name
    require(
        verified(path, file),
        f"{corpus['id']}/{name} is missing or does not have the pinned SHA-256; "
        "run fetch",
    )
    return path


def read_trainer(trainer, work, name):
    file = next((file for file in trainer["files"] if file["name"] == name), None)
    require(file is not None, f"the trainer does not list {name}")
    data = read_regular(
        (work / "trainer").joinpath(*name.split("/")), max(file["size"], 1)
    )
    require(
        hashlib.sha256(data).hexdigest() == file["sha256"],
        f"the trainer file {name} does not have the pinned SHA-256",
    )
    return data
