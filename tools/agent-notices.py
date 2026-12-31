import hashlib
import json
import os
import pathlib
import re
import stat
import sys
import tempfile
import tomllib
import unicodedata
import urllib.parse

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
LOCAL = {
    "opendot-agent": "agent",
    "opendot-peripherals": "peripherals",
    "opendot-ultrasound-presence": "ultrasound-presence",
}
OBSERVER_LOCAL = {"opendot-bootctl": "bootctl", "opendot-bootctl-ubi": "bootctl-ubi"}
IMPROV_LOCAL = {"opendot-peripherals": "peripherals"}
DATASTORE_LOCAL = {"opendot-datastore": "datastore"}
RUST_TARGET = "aarch64-unknown-linux-musl"
SPDX = re.compile(r"^[A-Za-z0-9.+() -]+$")
NOTICE_NAME = re.compile(r"^(licen[cs]e|copying|notice|unlicense|patents|copyright|acknowledge?ments?|authors|credits|attribution)", re.IGNORECASE)
SHA256 = re.compile(r"^[0-9a-f]{64}$")
MAX_NOTICE = 1 << 20
MAX_SOURCE = 4 << 20
MAX_LINE = 200
MAX_TERMS = 100
SOURCE_SUFFIXES = (".rs", ".c", ".h", ".pl", ".S", ".inl", ".asm", ".sh")
LEADER = re.compile(r"^\s*(?://[/!]?|/\*+|\*+|#+|;+|@+)\s*(.*?)\s*(?:\*+/)?\s*$")
COPYRIGHT = re.compile(r"^(?:Portions )?Copyright(?: \([cC]\)| ©)? \d{4}\b.*$")
COPYRIGHT_START = re.compile(r"^(?:Portions )?Copyright\b")
GRANT = "Permission is hereby granted, free of charge"
GRANT_END = "DEALINGS IN THE SOFTWARE"
RULE = "=" * 72
THIN = "-" * 72

DUAL = ("LICENSE-APACHE", "LICENSE-MIT")
BASE = {
    "aead 0.6.1": DUAL,
    "base64 0.22.1": DUAL,
    "block-buffer 0.12.3": DUAL,
    "cfg-if 1.0.5": DUAL,
    "chacha20 0.10.2": DUAL,
    "chacha20poly1305 0.11.0": DUAL,
    "cipher 0.5.2": DUAL,
    "cmov 0.5.4": DUAL,
    "cpufeatures 0.3.2": DUAL,
    "crypto-common 0.2.2": DUAL,
    "ctutils 0.4.9": DUAL,
    "curve25519-dalek 5.1.0": ("ACKNOWLEDGEMENTS.md", "LICENSE"),
    "digest 0.11.3": DUAL,
    "getrandom 0.4.4": DUAL,
    "hybrid-array 0.4.16": DUAL,
    "inout 0.2.6": DUAL,
    "libc 0.2.191": DUAL,
    "poly1305 0.9.1": DUAL,
    "rustc_version 0.4.1": DUAL,
    "semver 1.0.28": DUAL,
    "sha2 0.11.3": DUAL,
    "snow 0.10.3": DUAL,
    "subtle 2.6.1": ("LICENSE",),
    "typenum 1.20.1": ("LICENSE", "LICENSE-APACHE", "LICENSE-MIT"),
    "universal-hash 0.6.1": DUAL,
}
HTTPS = {
    "cc 1.15.0": DUAL,
    "find-msvc-tools 0.1.18": DUAL,
    "getrandom 0.2.17": DUAL,
    "once_cell 1.21.4": DUAL,
    "ring 0.17.14": (
        "LICENSE",
        "LICENSE-BoringSSL",
        "LICENSE-other-bits",
        "src/polyfill/once_cell/LICENSE-APACHE",
        "src/polyfill/once_cell/LICENSE-MIT",
        "third_party/fiat/LICENSE",
    ),
    "rustls 0.23.49": ("LICENSE-APACHE", "LICENSE-ISC", "LICENSE-MIT"),
    "rustls-pki-types 1.16.0": DUAL,
    "rustls-webpki 0.103.17": ("LICENSE",),
    "shlex 2.0.1": DUAL,
    "untrusted 0.9.0": ("LICENSE.txt",),
    "webpki-roots 1.0.12": ("LICENSE",),
    "zeroize 1.9.2": DUAL,
}
OBSERVER = {
    "block-buffer 0.12.3": DUAL,
    "cfg-if 1.0.5": DUAL,
    "cpufeatures 0.3.2": DUAL,
    "crypto-common 0.2.2": DUAL,
    "curve25519-dalek 5.1.0": ("ACKNOWLEDGEMENTS.md", "LICENSE"),
    "digest 0.11.3": DUAL,
    "ed25519 3.0.0": DUAL,
    "ed25519-dalek 3.0.0": ("LICENSE",),
    "getrandom 0.4.4": DUAL,
    "hybrid-array 0.4.16": DUAL,
    "libc 0.2.191": DUAL,
    "rustc_version 0.4.1": DUAL,
    "semver 1.0.28": DUAL,
    "sha1 0.11.0": DUAL,
    "sha2 0.11.3": DUAL,
    "signature 3.0.0": DUAL,
    "subtle 2.6.1": ("LICENSE",),
    "typenum 1.20.1": ("LICENSE", "LICENSE-APACHE", "LICENSE-MIT"),
}
IMPROV_PACKAGES = (
    "block-buffer 0.12.3",
    "cc 1.15.0",
    "cfg-if 1.0.5",
    "cpufeatures 0.3.2",
    "crypto-common 0.2.2",
    "digest 0.11.3",
    "find-msvc-tools 0.1.18",
    "getrandom 0.2.17",
    "hybrid-array 0.4.16",
    "libc 0.2.191",
    "ring 0.17.14",
    "sha2 0.11.3",
    "shlex 2.0.1",
    "typenum 1.20.1",
    "untrusted 0.9.0",
)
IMPROV = {key: {**BASE, **HTTPS}[key] for key in IMPROV_PACKAGES}
DATASTORE = {"libc 0.2.191": BASE["libc 0.2.191"]}
UL9_RING = {
    **BASE,
    **{key: HTTPS[key] for key in (
        "cc 1.15.0",
        "find-msvc-tools 0.1.18",
        "getrandom 0.2.17",
        "ring 0.17.14",
        "shlex 2.0.1",
        "untrusted 0.9.0",
    )},
}
PROFILES = {
    "0": BASE,
    "1": {**BASE, **HTTPS},
    "observer": OBSERVER,
    "ota": OBSERVER,
    "improv": IMPROV,
    "datastore": DATASTORE,
    "ul9-ring": UL9_RING,
    "ul9-button": BASE,
    "satellite": {**BASE, **HTTPS},
}
AGENT_BUILD = {
    "title": "OpenDot agent",
    "lock": "Cargo.lock",
    "package": "opendot-agent",
    "binary": "opendot-agent",
    "local": LOCAL,
}
OBSERVER_BUILD = {
    "title": "OpenDot boot observer",
    "lock": "bootctl-ubi/Cargo.lock",
    "package": "opendot-bootctl-ubi",
    "binary": "opendot-boot-observe",
    "local": OBSERVER_LOCAL,
    "features": ["cannoli-read-only"],
    "target": None,
}
OTA_BUILD = {
    **OBSERVER_BUILD,
    "target": RUST_TARGET,
    "title": "OpenDot OTA",
    "binary": "opendot-ota-control",
    "binaries": ("opendot-ota-control", "opendot-ota-restart", "opendot-ubi-install"),
    "features": ["cannoli-install", "install", "trial-reach"],
}
IMPROV_BUILD = {
    "title": "OpenDot Improv",
    "lock": "Cargo.lock",
    "package": "opendot-peripherals",
    "binary": "opendot-improv",
    "local": IMPROV_LOCAL,
    "features": ["improv-read", "improv-store"],
    "target": RUST_TARGET,
}
DATASTORE_BUILD = {
    "title": "OpenDot data store",
    "lock": "Cargo.lock",
    "package": "opendot-datastore",
    "binary": "opendot-data-save",
    "local": DATASTORE_LOCAL,
    "features": [],
    "target": RUST_TARGET,
}
UL9_RING_BUILD = {
    **AGENT_BUILD,
    "local": {**LOCAL, "voice-input": "voice-input", "micprobe": "tools/micprobe", "wake-word": "wake-word"},
    "local_version": "0.1.0",
    "features": ["panel-ring", "ul9-button", "ul9-improv", "ul9-input", "ul9-ring"],
    "target": RUST_TARGET,
}
UL9_BUTTON_BUILD = {**UL9_RING_BUILD, "features": ["ul9-button", "ul9-input"]}
SATELLITE_BUILD = {
    **UL9_RING_BUILD,
    "local": {**UL9_RING_BUILD["local"], "opendot-speaker-dsp": "speaker-dsp"},
    "features": ["announce", "announce-https", "media-output", "panel-ring", "satellite", "satellite-ring", "speaker-output", "ul9-button", "ul9-input"],
}
BUILDS = {
    "0": AGENT_BUILD,
    "1": AGENT_BUILD,
    "observer": OBSERVER_BUILD,
    "ota": OTA_BUILD,
    "improv": IMPROV_BUILD,
    "datastore": DATASTORE_BUILD,
    "ul9-ring": UL9_RING_BUILD,
    "ul9-button": UL9_BUTTON_BUILD,
    "satellite": SATELLITE_BUILD,
}
WAKE_WORD_NOTICES = {
    "wake-word/NOTICE": "c52ec0193bfbca5fd746c87b9bd8e5e772952248c34c986e6ef62d1aa3061de1",
    "wake-word/LICENSES/Apache-2.0.txt": "71c6915d04265772a0339bed47276942c678b45cc01534210ebe6984fd1aec65",
    "wake-word/LICENSES/BSD-3-Clause.txt": "2e77f12d5161b9543a3e407fef9e9fbc5b1cafc3d57a69ad9030bcecfc55bfd9",
}
SOURCES = {
    "ring 0.17.14": {
        "lines": (
            "Copyright (c) 2014, Google Inc.",
            "Copyright (c) 2014, Intel Corporation. All Rights Reserved.",
            "Copyright (c) 2015 CloudFlare, Inc.",
            "Copyright (c) 2020, CloudFlare Ltd.",
            "Copyright (c) 2022, ARM Inc.",
            "Copyright 1995-2016 The OpenSSL Project Authors. All Rights Reserved.",
            "Copyright 2016 David Judd.",
            "Copyright 2020 The BoringSSL Authors",
            "Portions Copyright (c) 2016, Google Inc.",
        ),
        "terms": ("src/polyfill/slice.rs",),
    },
    "rustls-webpki 0.103.17": {
        "lines": (
            "Copyright 2015 Brian Smith.",
            "Copyright 2022 Rafael Fernández López.",
            "Copyright 2023 Daniel McCarney.",
        ),
        "terms": (),
    },
    "untrusted 0.9.0": {
        "lines": ("Copyright 2015-2019 Brian Smith.", "Copyright 2015-2021 Brian Smith.", "Copyright 2020 Brian Smith."),
        "terms": (),
    },
}


class Failure(Exception):
    pass


def fail(message):
    raise Failure(message)


def parse_log(path):
    try:
        text = pathlib.Path(path).read_bytes().decode("utf-8")
    except (OSError, UnicodeDecodeError) as error:
        fail(f"cannot read the build log: {error}")
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    messages = []
    for number, line in enumerate(lines, 1):
        try:
            message = json.loads(line)
        except ValueError:
            fail(f"build log line {number} is not JSON")
        if not isinstance(message, dict):
            fail(f"build log line {number} is not a JSON object")
        messages.append(message)
    if not messages:
        fail("the build log is empty")
    return messages


def load_lock(root, relative):
    try:
        data = tomllib.loads((root / relative).read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
        fail(f"cannot read {relative}: {error}")
    packages = {}
    for entry in data.get("package", []):
        key = (entry.get("name"), entry.get("version"), entry.get("source"))
        if key in packages:
            fail(f"Cargo.lock lists {key[0]} {key[1]} twice")
        packages[key] = entry.get("checksum")
    return packages


def split_id(package_id):
    source, separator, fragment = str(package_id).partition("#")
    if not separator or not fragment:
        fail(f"unsupported package id {package_id}")
    if "@" in fragment:
        name, _, version = fragment.partition("@")
    else:
        name, version = source.rstrip("/").rsplit("/", 1)[-1], fragment
    if not name or not version:
        fail(f"unsupported package id {package_id}")
    return source, name, version


def check_binaries(build, package, binaries):
    names = sorted(build["binaries"])
    found = sorted(os.path.basename(str(m.get("executable"))) for m in binaries)
    if found != names:
        fail(f"the build log holds {found}, not exactly {names}")
    for binary in binaries:
        executable, name = binary["executable"], binary["target"].get("name")
        if os.path.basename(executable) != name:
            fail(f"the {package} binary target is not {os.path.basename(executable)}")
        if binary.get("features") != build["features"]:
            fail(f"the {name} features {binary.get('features')} are not {build['features']}")
        if pathlib.PurePosixPath(executable).parts[-3:-1] != (build["target"], "release"):
            fail(f"the {name} executable is not a {build['target']} release build")


def collect(messages, profile):
    build = BUILDS[profile]
    package, expected = build["package"], build["binary"]
    finished = [m for m in messages if m.get("reason") == "build-finished"]
    if len(finished) != 1 or finished[0].get("success") is not True:
        fail("the build log does not hold exactly one successful build-finished")
    seen = {}
    binaries = []
    for message in messages:
        if message.get("reason") != "compiler-artifact":
            continue
        package_id = message.get("package_id")
        manifest = message.get("manifest_path")
        target = message.get("target")
        if not isinstance(package_id, str) or not isinstance(manifest, str) or not isinstance(target, dict):
            fail("a compiler-artifact message is incomplete")
        if seen.setdefault(package_id, manifest) != manifest:
            fail(f"{package_id} is built from two manifests")
        name = split_id(package_id)[1]
        if name == package and target.get("kind") == ["bin"]:
            binaries.append(message)
    if "binaries" in build:
        check_binaries(build, package, binaries)
        return seen
    if len(binaries) != 1:
        fail(f"the build log does not hold exactly one {expected} executable")
    binary = binaries[0]
    executable = binary.get("executable")
    if not isinstance(executable, str) or os.path.basename(executable) != expected:
        fail(f"the {package} artifact has no {expected} executable")
    features = binary.get("features")
    if not isinstance(features, list):
        fail(f"the {package} artifact lists no features")
    if "features" in build:
        if binary["target"].get("name") != expected:
            fail(f"the {package} binary target is not {expected}")
        if features != build["features"]:
            fail(f"the {expected} features {features} are not {build['features']}")
        target = build["target"]
        if target and pathlib.PurePosixPath(executable).parts[-3:-1] != (target, "release"):
            fail(f"the {expected} executable is not a {target} release build")
    elif ("announce-https" in features) != (profile == "1"):
        fail(f"the opendot-agent features {sorted(features)} do not match profile {profile}")
    return seen


def classify(seen, lock, profile, root):
    build = BUILDS[profile]
    expected = build["local"]
    registry = {}
    local = {}
    for package_id, manifest in seen.items():
        source, name, version = split_id(package_id)
        if source == CRATES_IO:
            registry[(name, version)] = manifest
        elif source.startswith("path+file://"):
            if "features" in build:
                if name in local:
                    fail(f"local package {name} is built twice")
                directory = root / expected.get(name, name)
                located = urllib.parse.unquote(source.removeprefix("path+file://"))
                if located != str(directory) or manifest != str(directory / "Cargo.toml"):
                    fail(f"local package {name} is not built from {directory}")
            local[name] = (version, manifest)
        else:
            fail(f"{name} {version} comes from an unreviewed source")
    if set(local) != set(expected):
        fail(f"local packages {sorted(local)} are not {sorted(expected)}")
    for name, (version, manifest) in local.items():
        if "local_version" in build and version != build["local_version"]:
            fail(f"{name} {version} does not match the reviewed local version {build['local_version']}")
        if (name, version, None) not in lock:
            fail(f"{name} {version} is not a local package of Cargo.lock")
        parts = pathlib.PurePosixPath(manifest).parts
        suffix = pathlib.PurePosixPath(expected[name], "Cargo.toml").parts
        if parts[-len(suffix):] != suffix:
            fail(f"{name} is not built from {expected[name]}/Cargo.toml")
    wanted = {tuple(key.split(" ")) for key in PROFILES[profile]}
    missing = sorted(wanted - set(registry))
    extra = sorted(set(registry) - wanted)
    if missing or extra:
        fail(f"package set differs from profile {profile}: missing {missing}, extra {extra}")
    return registry


def read_regular(crate, relative, limit=MAX_NOTICE, allow_empty=False, digest=None):
    current = crate
    parts = relative.split("/")
    for index, part in enumerate(parts):
        current = current / part
        try:
            mode = os.lstat(current).st_mode
        except OSError as error:
            fail(f"cannot stat {relative} in {crate.name}: {error}")
        if stat.S_ISLNK(mode):
            fail(f"{relative} in {crate.name} goes through a symlink")
        last = index == len(parts) - 1
        if last and not stat.S_ISREG(mode):
            fail(f"{relative} in {crate.name} is not a regular file")
        if not last and not stat.S_ISDIR(mode):
            fail(f"{relative} in {crate.name} goes through a non-directory")
    try:
        descriptor = os.open(current, os.O_RDONLY | os.O_NOFOLLOW)
        with os.fdopen(descriptor, "rb") as handle:
            raw = handle.read(limit + 1)
    except OSError as error:
        fail(f"cannot read {relative} in {crate.name}: {error}")
    if len(raw) > limit:
        fail(f"{relative} in {crate.name} is larger than {limit} bytes")
    if digest is not None and hashlib.sha256(raw).hexdigest() != digest:
        fail(f"{relative} differs from the reviewed text")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        fail(f"{relative} in {crate.name} is not UTF-8")
    if "\x00" in text:
        fail(f"{relative} in {crate.name} holds a NUL byte")
    text = text.replace("\r\n", "\n").replace("\r", "\n").strip("\n")
    if not text.strip() and not allow_empty:
        fail(f"{relative} in {crate.name} is empty")
    return text


def find_notices(crate):
    found = []
    for directory, _, files in os.walk(crate, followlinks=False):
        for name in files:
            if NOTICE_NAME.match(name):
                path = pathlib.Path(directory) / name
                found.append(path.relative_to(crate).as_posix())
    return sorted(found)


def comment_body(line):
    match = LEADER.match(line)
    return None if match is None else match.group(1)


def scan_source(crate, reviewed):
    lines = set()
    terms = {}
    sources = []
    for directory, directories, files in os.walk(crate, followlinks=False):
        base = pathlib.Path(directory)
        for name in directories:
            if stat.S_ISLNK(os.lstat(base / name).st_mode):
                fail(f"{(base / name).relative_to(crate).as_posix()} in {crate.name} is a symlink")
        for name in files:
            if not name.endswith(SOURCE_SUFFIXES):
                continue
            relative = (base / name).relative_to(crate).as_posix()
            if relative in reviewed:
                continue
            sources.append(relative)
    for relative in sorted(sources):
        text = read_regular(crate, relative, MAX_SOURCE, True)
        bodies = [comment_body(line) for line in text.split("\n")]
        for body in bodies:
            if body is None:
                continue
            body = " ".join(body.split())
            if COPYRIGHT.match(body):
                if len(body) > MAX_LINE or any(unicodedata.category(c) == "Cc" for c in body):
                    fail(f"{relative} in {crate.name} has an unusable copyright line")
                lines.add(body)
            elif COPYRIGHT_START.match(body):
                fail(f"{relative} in {crate.name} has an unrecognised copyright line")
        for index, body in enumerate(bodies):
            if body is None or not body.startswith(GRANT):
                continue
            start = end = index
            while start > 0 and bodies[start - 1] is not None:
                start -= 1
            while end + 1 < len(bodies) and bodies[end + 1] is not None:
                end += 1
            block = bodies[start : end + 1]
            if len(block) > MAX_TERMS or not any(GRANT_END in line for line in block):
                fail(f"{relative} in {crate.name} has terms that are not a complete MIT grant")
            terms.setdefault("\n".join(block).strip("\n"), set()).add(relative)
    return sorted(lines), terms


def source_attribution(name, version, crate, reviewed, texts):
    key = f"{name} {version}"
    expected = SOURCES[key]
    lines, found = scan_source(crate, reviewed)
    missing = [line for line in expected["lines"] if line not in lines]
    if missing:
        fail(f"{key} source lacks the reviewed copyright lines {missing}")
    sources = {path for paths in found.values() for path in paths}
    absent = sorted(set(expected["terms"]) - sources)
    if absent:
        fail(f"{key} source lacks the reviewed terms in {absent}")
    known = [" ".join(text.split()) for text in texts]
    extra = {
        block: paths
        for block, paths in found.items()
        if not any(" ".join(block.split()) in text for text in known)
    }
    out = [THIN, "Source copyright lines", THIN] + lines
    for block in sorted(extra):
        out += [THIN, "Source terms: " + ", ".join(sorted(extra[block])), THIN, block]
    return out


def package_section(name, version, manifest, checksum, notices):
    manifest_path = pathlib.Path(manifest)
    crate = manifest_path.parent
    if manifest_path.name != "Cargo.toml" or not manifest_path.is_absolute():
        fail(f"{name} {version} has an unusable manifest path")
    if crate.name != f"{name}-{version}":
        fail(f"{name} {version} is not in a {name}-{version} directory")
    try:
        if stat.S_ISLNK(os.lstat(crate).st_mode) or not stat.S_ISDIR(os.lstat(crate).st_mode):
            fail(f"{name} {version} source is not a plain directory")
    except OSError as error:
        fail(f"{name} {version} source is missing: {error}")
    try:
        manifest_text = read_regular(crate, "Cargo.toml")
        document = tomllib.loads(manifest_text)
    except tomllib.TOMLDecodeError as error:
        fail(f"{name} {version} manifest is not TOML: {error}")
    package = document.get("package")
    if not isinstance(package, dict) or package.get("name") != name or package.get("version") != version:
        fail(f"{name} {version} manifest names a different package")
    license_expression = package.get("license")
    if not isinstance(license_expression, str) or not SPDX.match(license_expression.strip()):
        fail(f"{name} {version} has no SPDX license expression")
    if not isinstance(checksum, str) or not SHA256.match(checksum):
        fail(f"{name} {version} has no checksum in Cargo.lock")
    vendored = crate / ".cargo-checksum.json"
    if os.path.lexists(vendored):
        try:
            recorded = json.loads(read_regular(crate, ".cargo-checksum.json")).get("package")
        except (ValueError, AttributeError):
            fail(f"{name} {version} has an unreadable .cargo-checksum.json")
        if recorded != checksum:
            fail(f"{name} {version} checksum differs from Cargo.lock")
    expected = sorted(notices)
    found = find_notices(crate)
    if found != expected:
        fail(f"{name} {version} notice files {found} are not the reviewed {expected}")
    lines = [
        RULE,
        f"Package: {name}",
        f"Version: {version}",
        f"License: {license_expression.strip()}",
        "Source: crates.io",
        f"Checksum: {checksum}",
    ]
    texts = []
    for relative in expected:
        texts.append(read_regular(crate, relative))
        lines += [THIN, f"File: {relative}", THIN, texts[-1]]
    if f"{name} {version}" in SOURCES:
        lines += source_attribution(name, version, crate, set(expected), texts)
    return "\n".join(lines)


def generate(profile, log_path, root):
    if profile not in PROFILES:
        fail(f"profile must be one of {', '.join(PROFILES)}, not {profile}")
    root = pathlib.Path(root)
    build = BUILDS[profile]
    lock = load_lock(root, build["lock"])
    registry = classify(collect(parse_log(log_path), profile), lock, profile, root)
    sections = []
    for name, version in sorted(registry):
        checksum = lock.get((name, version, CRATES_IO))
        notices = PROFILES[profile][f"{name} {version}"]
        sections.append(package_section(name, version, registry[(name, version)], checksum, notices))
    header = [
        f"{build['title']} third-party notices, profile {profile}",
        f"{len(sections)} crates.io packages",
        "",
        "",
    ]
    if profile in ("ul9-ring", "ul9-button", "satellite"):
        lines = [RULE, "wake-word 0.1.0"]
        for relative, digest in WAKE_WORD_NOTICES.items():
            lines += [THIN, f"File: {relative}", THIN, read_regular(root, relative, digest=digest)]
        sections.append("\n".join(lines))
    return "\n".join(header) + "\n".join(sections) + "\n" + RULE + "\n"


def write_atomic(output, text):
    output = pathlib.Path(output)
    if output.is_dir():
        fail(f"{output} is a directory")
    descriptor, temporary = tempfile.mkstemp(prefix=".agent-notices-", dir=output.parent or ".")
    try:
        with os.fdopen(descriptor, "wb") as handle:
            handle.write(text.encode("utf-8"))
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temporary, 0o644)
        os.replace(temporary, output)
    except BaseException:
        try:
            os.unlink(temporary)
        except OSError:
            pass
        raise


def main(argv):
    if len(argv) != 4:
        print("usage: agent-notices.py PROFILE LOG OUTPUT", file=sys.stderr)
        return 2
    root = pathlib.Path(__file__).resolve().parent.parent
    try:
        text = generate(argv[1], argv[2], root)
        write_atomic(argv[3], text)
    except (Failure, OSError) as error:
        print(f"agent-notices: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
