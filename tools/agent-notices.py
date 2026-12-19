import json
import os
import pathlib
import re
import stat
import sys
import tempfile
import tomllib

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
LOCAL = {"opendot-agent": "agent", "opendot-peripherals": "peripherals"}
SPDX = re.compile(r"^[A-Za-z0-9.+() -]+$")
NOTICE_NAME = re.compile(r"^(licen[cs]e|copying|notice|unlicense|patents|copyright)", re.IGNORECASE)
SHA256 = re.compile(r"^[0-9a-f]{64}$")
MAX_NOTICE = 1 << 20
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
    "curve25519-dalek 5.1.0": ("LICENSE",),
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
    "zeroize 1.9.2": DUAL,
}
PROFILES = {"0": BASE, "1": {**BASE, **HTTPS}}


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


def load_lock(root):
    try:
        data = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
        fail(f"cannot read Cargo.lock: {error}")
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


def collect(messages, profile):
    finished = [m for m in messages if m.get("reason") == "build-finished"]
    if len(finished) != 1 or finished[0].get("success") is not True:
        fail("the build log does not hold exactly one successful build-finished")
    seen = {}
    agent_bins = []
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
        if name == "opendot-agent" and target.get("kind") == ["bin"]:
            agent_bins.append(message)
    if len(agent_bins) != 1:
        fail("the build log does not hold exactly one opendot-agent executable")
    binary = agent_bins[0]
    executable = binary.get("executable")
    if not isinstance(executable, str) or os.path.basename(executable) != "opendot-agent":
        fail("the opendot-agent artifact has no opendot-agent executable")
    features = binary.get("features")
    if not isinstance(features, list):
        fail("the opendot-agent artifact lists no features")
    if ("announce-https" in features) != (profile == "1"):
        fail(f"the opendot-agent features {sorted(features)} do not match profile {profile}")
    return seen


def classify(seen, lock, profile):
    registry = {}
    local = {}
    for package_id, manifest in seen.items():
        source, name, version = split_id(package_id)
        if source == CRATES_IO:
            registry[(name, version)] = manifest
        elif source.startswith("path+file://"):
            local[name] = (version, manifest)
        else:
            fail(f"{name} {version} comes from an unreviewed source")
    if set(local) != set(LOCAL):
        fail(f"local packages {sorted(local)} are not {sorted(LOCAL)}")
    for name, (version, manifest) in local.items():
        if (name, version, None) not in lock:
            fail(f"{name} {version} is not a local package of Cargo.lock")
        parts = pathlib.PurePosixPath(manifest).parts
        if parts[-2:] != (LOCAL[name], "Cargo.toml"):
            fail(f"{name} is not built from {LOCAL[name]}/Cargo.toml")
    wanted = {tuple(key.split(" ")) for key in PROFILES[profile]}
    missing = sorted(wanted - set(registry))
    extra = sorted(set(registry) - wanted)
    if missing or extra:
        fail(f"package set differs from profile {profile}: missing {missing}, extra {extra}")
    return registry


def read_regular(crate, relative):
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
            raw = handle.read(MAX_NOTICE + 1)
    except OSError as error:
        fail(f"cannot read {relative} in {crate.name}: {error}")
    if len(raw) > MAX_NOTICE:
        fail(f"{relative} in {crate.name} is larger than {MAX_NOTICE} bytes")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        fail(f"{relative} in {crate.name} is not UTF-8")
    if "\x00" in text:
        fail(f"{relative} in {crate.name} holds a NUL byte")
    text = text.replace("\r\n", "\n").replace("\r", "\n").strip("\n")
    if not text.strip():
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


def package_section(name, version, manifest, checksum):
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
    expected = sorted(PROFILES["1"][f"{name} {version}"])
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
    for relative in expected:
        lines += [THIN, f"File: {relative}", THIN, read_regular(crate, relative)]
    return "\n".join(lines)


def generate(profile, log_path, root):
    if profile not in PROFILES:
        fail(f"profile must be 0 or 1, not {profile}")
    root = pathlib.Path(root)
    lock = load_lock(root)
    registry = classify(collect(parse_log(log_path), profile), lock, profile)
    sections = []
    for name, version in sorted(registry):
        checksum = lock.get((name, version, CRATES_IO))
        sections.append(package_section(name, version, registry[(name, version)], checksum))
    header = [
        f"OpenDot agent third-party notices, profile {profile}",
        f"{len(sections)} crates.io packages",
        "",
        "",
    ]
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
