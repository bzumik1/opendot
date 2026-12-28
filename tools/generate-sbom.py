import argparse
import csv
import datetime
import hashlib
import io
import json
import os
import pathlib
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.parse
import uuid

TOOL = "opendot-generate-sbom"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
DATA = "tools/supply-chain"
COMPONENTS = f"{DATA}/components.json"
CRATE_LICENSES = f"{DATA}/crate-licenses.json"
PRUNE = frozenset({".git", "node_modules", "__pycache__", ".venv"})
PRUNE_ROOT = frozenset({"out", "local", "backups"})
HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
TOKEN = re.compile(r"\s*(\(|\)|[A-Za-z0-9.+-]+)")
SPDX_HEADER = re.compile(r"SPDX-License-Identifier:\s*(.+?)\s*(?:\*/|-->)?\s*$")
PIP_INSTALL = re.compile(r"\bpip3?\s+install\s+(.*)$")
PIP_REQUIREMENT = re.compile(r"^([A-Za-z0-9][A-Za-z0-9._-]*)(?:\[[^\]]*\])?(?:==([A-Za-z0-9._+!-]+))?$")
PIP_VALUE_OPTIONS = frozenset(
    """-r --requirement -c --constraint -e --editable -i --index-url --extra-index-url -f --find-links -t --target
    --prefix --root --python-version --platform --implementation --abi --only-binary --no-binary --cache-dir""".split()
)
SHELL_END = frozenset({"&&", "||", ";", "|", "&"})
MANIFEST_HEADER = ["PACKAGE", "VERSION", "LICENSE", "LICENSE FILES", "SOURCE ARCHIVE", "SOURCE SITE", "DEPENDENCIES WITH LICENSES"]
DEPENDENCY = re.compile(r"(\S+) \[[^\]]*\]")
MAX_MANIFEST = 1 << 20
MAX_FILE = 16 << 20
GNU = ("AGPL-1.0", "AGPL-3.0", "GFDL-1.1", "GFDL-1.2", "GFDL-1.3", "GPL-1.0", "GPL-2.0", "GPL-3.0", "LGPL-2.0", "LGPL-2.1", "LGPL-3.0")
LICENSES = frozenset(
    """0BSD Apache-1.1 Apache-2.0 Artistic-1.0-Perl Artistic-2.0 BSD-1-Clause BSD-2-Clause BSD-2-Clause-Patent
    BSD-3-Clause BSD-3-Clause-Clear BSD-4-Clause BSD-4-Clause-UC BSL-1.0 BlueOak-1.0.0 CC-BY-3.0 CC-BY-4.0
    CC-BY-NC-4.0 CC-BY-NC-ND-4.0 CC-BY-NC-SA-4.0 CC-BY-ND-4.0 CC-BY-SA-3.0 CC-BY-SA-4.0 CC0-1.0 CDDL-1.0 CDDL-1.1
    CDLA-Permissive-2.0 EPL-1.0 EPL-2.0 FSFAP FTL HPND ICU IJG ISC Libpng MIT MIT-0 MPL-1.1 MPL-2.0 NCSA NTP OFL-1.1 OLDAP-2.8 OpenSSL
    PSF-2.0 Python-2.0 Sleepycat TCL Unicode-3.0 Unicode-DFS-2016 Unlicense Vim W3C WTFPL X11 Zlib blessing
    bzip2-1.0.6 curl libtiff zlib-acknowledgement""".split()
) | frozenset(f"{name}-{suffix}" for name in GNU for suffix in ("only", "or-later"))
EXCEPTIONS = frozenset(
    """Autoconf-exception-2.0 Autoconf-exception-3.0 Bison-exception-2.2 Classpath-exception-2.0 GCC-exception-2.0
    GCC-exception-3.1 LLVM-exception Libtool-exception Linux-syscall-note OpenSSL-exception u-boot-exception-2.0""".split()
)
OPERATORS = frozenset({"AND", "OR", "WITH", "(", ")"})
KINDS = {
    "application": ("APPLICATION", "application"),
    "container": ("CONTAINER", "container"),
    "data": ("OTHER", "data"),
    "firmware": ("FIRMWARE", "firmware"),
    "library": ("LIBRARY", "library"),
    "model": ("OTHER", "machine-learning-model"),
    "operating-system": ("OPERATING_SYSTEM", "operating-system"),
    "source": ("SOURCE", "library"),
}
ROLES = {
    "runtime": ("CONTAINS", True, "required"),
    "build": ("BUILD_TOOL_OF", False, "excluded"),
    "test": ("TEST_DEPENDENCY_OF", False, "excluded"),
    "unused": ("OPTIONAL_DEPENDENCY_OF", False, "excluded"),
    "patch": ("PATCH_FOR", False, "required"),
}
USES = ("runtime", "build", "test", "unused")
MEMBER_ROLES = USES[:3]
DEPENDENCY_KINDS = {None: 0, "normal": 0, "build": 1, "dev": 2}


class Failure(Exception):
    pass


def fail(message):
    raise Failure(message)


def read_bytes(path, what, limit=MAX_FILE):
    try:
        with open(path, "rb") as stream:
            data = stream.read(limit + 1)
    except OSError as error:
        fail(f"cannot read {what}: {error}")
    if len(data) > limit:
        fail(f"{what} is larger than {limit} bytes")
    return data


def read_text(path, what, limit=MAX_FILE):
    try:
        return read_bytes(path, what, limit).decode("utf-8")
    except UnicodeDecodeError as error:
        fail(f"{what} is not UTF-8: {error}")


def read_toml(root, relative):
    try:
        return tomllib.loads(read_text(root / relative, relative))
    except tomllib.TOMLDecodeError as error:
        fail(f"{relative} is not TOML: {error}")


def read_json(root, relative):
    try:
        return json.loads(read_text(root / relative, relative))
    except ValueError as error:
        fail(f"{relative} is not JSON: {error}")


def walk(root):
    found = []
    for directory, names, files in os.walk(root):
        skip = PRUNE | PRUNE_ROOT if pathlib.Path(directory) == root else PRUNE
        names[:] = sorted(
            name
            for name in names
            if name not in skip
            and not os.path.islink(os.path.join(directory, name))
            and not os.path.exists(os.path.join(directory, name, "CACHEDIR.TAG"))
        )
        for name in sorted(files):
            path = pathlib.Path(directory, name)
            if not path.is_symlink() and path.is_file():
                found.append(path.relative_to(root).as_posix())
    return sorted(found)


def listing(root, use_git):
    if not use_git or not (root / ".git").exists():
        return walk(root)
    try:
        done = subprocess.run(
            ["git", "-C", str(root), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            check=False,
            timeout=120,
        )
    except (OSError, subprocess.SubprocessError) as error:
        fail(f"cannot list the files with git: {error}")
    if done.returncode != 0:
        fail(f"git ls-files failed: {done.stderr.decode('utf-8', 'replace').strip()}")
    try:
        names = [name for name in done.stdout.decode("utf-8").split("\0") if name]
    except UnicodeDecodeError as error:
        fail(f"git lists a path that is not UTF-8: {error}")
    return sorted({name for name in names if not (root / name).is_symlink() and (root / name).is_file()})


def split_expression(text):
    text, position, found = text.replace("/", " OR "), 0, []
    while position < len(text):
        match = TOKEN.match(text, position)
        if not match:
            return found if not text[position:].strip() else None
        found.append(match.group(1))
        position = match.end()
    return found


def license_id(token):
    if token in LICENSES:
        return token
    if token.endswith("+"):
        base = token[:-1]
        if base in GNU:
            return f"{base}-or-later"
        if base.endswith("-only") or base.endswith("-or-later"):
            raise ValueError(token)
        return f"{license_id(base)}+"
    if token in GNU:
        return f"{token}-only"
    raise ValueError(token)


def normalize_license(text):
    items = split_expression(text) if isinstance(text, str) else None
    if not items:
        return None
    index = 0

    def atom():
        nonlocal index
        token = items[index]
        index += 1
        if token == "(":
            inner = either()
            if items[index] != ")":
                raise ValueError(token)
            index += 1
            return f"({inner})"
        if token in OPERATORS:
            raise ValueError(token)
        name = license_id(token)
        if index < len(items) and items[index] == "WITH":
            exception = items[index + 1]
            if exception not in EXCEPTIONS:
                raise ValueError(exception)
            index += 2
            return f"{name} WITH {exception}"
        return name

    def chain(operator, part):
        nonlocal index
        parts = [part()]
        while index < len(items) and items[index] == operator:
            index += 1
            parts.append(part())
        return f" {operator} ".join(parts)

    def both():
        return chain("AND", atom)

    def either():
        return chain("OR", both)

    try:
        expression = either()
    except (ValueError, IndexError):
        return None
    return expression if index == len(items) else None


def buildroot_license(raw):
    parts = [re.sub(r"\([^()]*\)", " ", part).strip() for part in raw.split(",")]
    converted = []
    for part in parts:
        part = re.sub(r"\s+or\s+", " OR ", part)
        expression = normalize_license(re.sub(r"\s+with\s+", " WITH ", part))
        if expression is None:
            return None
        converted.append(f"({expression})" if len(parts) > 1 and " OR " in expression else expression)
    return " AND ".join(converted)


def digests(data):
    return {"sha1": hashlib.sha1(data).hexdigest(), "sha256": hashlib.sha256(data).hexdigest()}


def file_entry(root, relative):
    data = read_bytes(root / relative, relative)
    entry = {"path": relative, **digests(data)}
    for line in data[:4096].decode("utf-8", "replace").splitlines()[:5]:
        match = SPDX_HEADER.search(line)
        if match:
            entry["license"] = normalize_license(match.group(1))
            break
    return entry


def lock_dependency(entry, by_name, relative):
    name, _, rest = entry.partition(" ")
    version, _, source = rest.partition(" ")
    matches = [
        package
        for package in by_name.get(name, [])
        if (not version or package["version"] == version) and (not source or f"({package.get('source')})" == source)
    ]
    if len(matches) != 1:
        fail(f"{relative} has a dependency '{entry}' that does not name exactly one package")
    return matches[0]


def lock_files(files):
    return [name for name in files if pathlib.PurePosixPath(name).name == "Cargo.lock"]


def load_locks(root, files):
    crates, members = {}, {}
    for relative in lock_files(files):
        data = read_toml(root, relative)
        if data.get("version") not in (3, 4):
            fail(f"{relative} has lock version {data.get('version')}, not 3 or 4")
        by_name, seen = {}, set()
        for package in data.get("package", []):
            name, version, source = package.get("name"), package.get("version"), package.get("source")
            if not isinstance(name, str) or not isinstance(version, str):
                fail(f"{relative} has a package without a name or a version")
            if (name, version, source) in seen:
                fail(f"{relative} lists {name} {version} twice")
            seen.add((name, version, source))
            by_name.setdefault(name, []).append(package)
            if source is None:
                continue
            checksum = package.get("checksum")
            if source != CRATES_IO or not isinstance(checksum, str) or not HEX64.match(checksum):
                fail(f"{relative}: {name} {version} does not come from crates.io with a SHA-256 checksum")
            known = crates.setdefault((name, version), {"checksum": checksum, "locks": set(), "depends": set()})
            if known["checksum"] != checksum:
                fail(f"{name} {version} has two checksums in the lock files")
        for package in data.get("package", []):
            key = (package["name"], package["version"])
            table = members if package.get("source") is None else crates
            record = table.setdefault(key, {"locks": set(), "depends": set()})
            record["locks"].add(relative)
            for entry in package.get("dependencies", []):
                target = lock_dependency(entry, by_name, relative)
                record["depends"].add((target.get("source") is not None, target["name"], target["version"]))
    return crates, members


def load_crate_licenses(root, crates, target):
    table = read_json(root, CRATE_LICENSES)
    entries = table.get("crates") if isinstance(table, dict) else None
    if not isinstance(entries, list):
        fail(f"{CRATE_LICENSES} has no crates list")
    if table.get("target") != target:
        fail(f"{CRATE_LICENSES} was made for the target {table.get('target')}, not {target}; run --update-crate-licenses")
    known = {}
    for entry in entries:
        if not isinstance(entry, dict):
            fail(f"{CRATE_LICENSES} holds an entry that is not an object")
        known[(entry.get("name"), entry.get("version"))] = entry
    for (name, version), crate in crates.items():
        entry = known.get((name, version))
        if entry is None or entry.get("checksum") != crate["checksum"]:
            fail(f"{CRATE_LICENSES} has no entry for {name} {version} with the locked checksum; run --update-crate-licenses")
        if entry.get("use") not in USES:
            fail(f"{CRATE_LICENSES} does not say how {name} {version} is used; run --update-crate-licenses")
        crate["use"] = entry["use"]
        crate["license_text"] = entry.get("license") or (f"licence file {entry['license_file']}" if entry.get("license_file") else None)
    return known


def crate_manifest(cache, name, version, checksum):
    archives = sorted(cache.glob(f"*/{name}-{version}.crate"))
    for archive in archives:
        data = read_bytes(archive, str(archive), 64 << 20)
        if hashlib.sha256(data).hexdigest() != checksum:
            continue
        try:
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as bundle:
                member = bundle.extractfile(f"{name}-{version}/Cargo.toml")
                text = member.read(MAX_MANIFEST + 1) if member else None
        except (tarfile.TarError, KeyError, OSError, EOFError) as error:
            fail(f"cannot read Cargo.toml of {name} {version}: {error}")
        if text is None or len(text) > MAX_MANIFEST:
            fail(f"{name} {version} has no usable Cargo.toml")
        try:
            return tomllib.loads(text.decode("utf-8"))
        except (UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
            fail(f"Cargo.toml of {name} {version} is not TOML: {error}")
    fail(f"no archive of {name} {version} with the locked checksum under {cache}; run cargo fetch --locked")


def cargo_metadata(root, relative, target, home):
    manifest = root / pathlib.PurePosixPath(relative).parent / "Cargo.toml"
    command = [os.environ.get("CARGO") or "cargo", "metadata", "--format-version", "1", "--locked", "--offline", "--all-features"]
    command += ["--filter-platform", target, "--manifest-path", str(manifest)]
    environment = {**os.environ, "CARGO_HOME": str(home)} if home else None
    try:
        done = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, env=environment, check=False, timeout=600)
    except (OSError, subprocess.SubprocessError) as error:
        fail(f"cannot run cargo metadata for {relative}: {error}")
    if done.returncode != 0:
        fail(f"cargo metadata failed for {relative}: {done.stderr.decode('utf-8', 'replace').strip()[-400:]}")
    try:
        return json.loads(done.stdout.decode("utf-8"))
    except ValueError as error:
        fail(f"cargo metadata for {relative} is not JSON: {error}")


def resolved_uses(data, roles, uses):
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    pending = [(identity, USES.index(roles.get(packages[identity]["name"], "runtime"))) for identity in data["workspace_members"]]
    best = {}
    while pending:
        identity, level = pending.pop()
        if any("proc-macro" in target["kind"] for target in packages[identity]["targets"]):
            level = max(level, DEPENDENCY_KINDS["build"])
        if best.get(identity, len(USES)) <= level:
            continue
        best[identity] = level
        for edge in nodes[identity]["deps"]:
            for kind in {entry["kind"] for entry in edge["dep_kinds"]}:
                pending.append((edge["pkg"], max(level, DEPENDENCY_KINDS[kind])))
    for identity, level in best.items():
        if packages[identity]["source"] is not None:
            key = (packages[identity]["name"], packages[identity]["version"])
            uses[key] = min(uses.get(key, len(USES)), level)


def crate_uses(root, files, roles, target, home):
    uses = {}
    for relative in lock_files(files):
        data = cargo_metadata(root, relative, target, home)
        try:
            resolved_uses(data, roles, uses)
        except (KeyError, TypeError, ValueError, AttributeError) as error:
            fail(f"cargo metadata for {relative} has an unknown shape: {error!r}")
    return uses


def crate_license_table(crates, cache, target, uses):
    entries = []
    for (name, version), crate in sorted(crates.items()):
        package = crate_manifest(cache, name, version, crate["checksum"]).get("package", {})
        entry = {"name": name, "version": version, "checksum": crate["checksum"], "use": USES[uses.get((name, version), len(USES) - 1)]}
        if isinstance(package.get("license"), str):
            entry["license"] = package["license"]
        if isinstance(package.get("license-file"), str):
            entry["license_file"] = package["license-file"]
        entries.append(entry)
    lines = ",\n".join("  " + json.dumps(entry, sort_keys=True, ensure_ascii=False) for entry in entries)
    return '{\n "crates": [\n' + lines + '\n ],\n "target": ' + json.dumps(target) + "\n}\n"


def member_manifests(root, files):
    found = {}
    for relative in files:
        if pathlib.PurePosixPath(relative).name != "Cargo.toml":
            continue
        data = read_toml(root, relative)
        package = data.get("package")
        if isinstance(package, dict) and isinstance(package.get("name"), str):
            found.setdefault(package["name"], []).append((relative, package))
    return found


def spdx_ref(*parts):
    return "SPDXRef-" + re.sub(r"[^A-Za-z0-9.-]", "-", "-".join(parts))


def purl(kind, name, version=None, namespace=None):
    path = "/".join(urllib.parse.quote(part, safe="._-~") for part in (*(namespace or "").split("/"), name) if part)
    suffix = "@" + urllib.parse.quote(version, safe="._-~") if version else ""
    return f"pkg:{kind}/{path}{suffix}"


def component(key, kind, name, **fields):
    record = {"key": key, "kind": kind, "name": name, "role": "runtime", "parent": "root", "depends": set(), "properties": {}, "files": []}
    record.update(fields)
    return record


def set_license(record, text):
    expression = normalize_license(text)
    if expression:
        record["license"] = expression
    elif text:
        record["license_text"] = text


def check_roles(roles, members):
    for name, role in sorted(roles.items()):
        if role not in MEMBER_ROLES or name not in {member for member, _ in members}:
            fail(f"{COMPONENTS}: rust_roles names {name} with the role {role}, which no lock file or role list knows")


def rust_components(root, files, project, roles, target):
    crates, members = load_locks(root, files)
    check_roles(roles, members)
    load_crate_licenses(root, crates, target)
    manifests = member_manifests(root, files)
    records = []
    for (name, version), crate in sorted(crates.items()):
        record = component(
            f"crate/{name}@{version}", "library", name, version=version, purl=purl("cargo", name, version),
            sha256=crate["checksum"], download=f"https://static.crates.io/crates/{name}/{name}-{version}.crate", parent=None,
            role=crate["use"],
        )
        set_license(record, crate.get("license_text"))
        record["properties"]["opendot:use"] = f"{crate['use']} on {target}"
        record["properties"]["opendot:lockfiles"] = " ".join(sorted(crate["locks"]))
        record["depends"] = {f"crate/{n}@{v}" for registry, n, v in crate["depends"] if registry}
        records.append(record)
    for (name, version), member in sorted(members.items()):
        declared = [package for relative, package in manifests.get(name, []) if package.get("version") == version]
        if not declared:
            fail(f"no Cargo.toml in the tree declares the locked package {name} {version}")
        record = component(f"member/{name}@{version}", "application", name, version=version, role=roles.get(name, "runtime"))
        text = declared[0].get("license")
        set_license(record, text if isinstance(text, str) else project.get("license"))
        record["properties"]["opendot:lockfiles"] = " ".join(sorted(member["locks"]))
        record["depends"] = {f"{'crate' if registry else 'member'}/{n}@{v}" for registry, n, v in member["depends"]}
        records.append(record)
    return records


def check_evidence(root, entry):
    for item in entry.get("evidence", []):
        path, line, text = item.get("path"), item.get("line"), item.get("text")
        if not isinstance(path, str) or isinstance(line, str) == isinstance(text, str):
            fail(f"{COMPONENTS}: {entry.get('id')} has evidence without a path and either a line or a text")
        lines = [found.strip() for found in read_text(root / path, path).splitlines()]
        if not (line in lines if isinstance(line, str) else text and any(text in found for found in lines)):
            fail(f"{COMPONENTS}: {path} no longer holds '{line or text}', which pins {entry.get('id')}")


def listed_files(root, files, entry, field):
    found = []
    for item in entry.get(field, []):
        matches = [name for name in files if name == item or name.startswith(item.rstrip("/") + "/")]
        if not matches:
            fail(f"{COMPONENTS}: {entry.get('id')} names {item}, which holds no file")
        found.extend(matches)
    return sorted(set(found))


def declared_components(root, files, declared):
    records = []
    for entry in declared:
        identity, kind, name = entry.get("id"), entry.get("kind"), entry.get("name")
        if not isinstance(identity, str) or not isinstance(name, str) or kind not in KINDS:
            fail(f"{COMPONENTS}: an entry has no id, no name or an unknown kind")
        if entry.get("role", "runtime") not in ROLES:
            fail(f"{COMPONENTS}: {identity} has an unknown role")
        check_evidence(root, entry)
        record = component(f"declared/{identity}", kind, name, role=entry.get("role", "runtime"), version=entry.get("version"))
        record["parent"] = f"declared/{entry['parent']}" if entry.get("parent") else "root"
        record["buildroot"] = entry.get("buildroot")
        set_license(record, entry.get("license"))
        archive, vcs = entry.get("archive"), entry.get("vcs")
        if archive:
            if not HEX64.match(str(archive.get("sha256"))):
                fail(f"{COMPONENTS}: {identity} has an archive without a SHA-256")
            record["download"], record["sha256"] = archive.get("url"), archive["sha256"]
        elif vcs:
            if not HEX40.match(str(vcs.get("commit"))):
                fail(f"{COMPONENTS}: {identity} has a repository without a full commit")
            record["download"] = f"git+{vcs.get('url')}@{vcs['commit']}"
            record["vcs"] = vcs.get("url")
            record["properties"]["opendot:commit"] = vcs["commit"]
        if entry.get("purl"):
            record["purl"] = entry["purl"]
        if entry.get("comment"):
            record["comment"] = entry["comment"]
        for field in ("configs", "patches", "notices"):
            for relative in listed_files(root, files, entry, field):
                record["files"].append({**file_entry(root, relative), "role": field})
        records.append(record)
    return records


def read_manifest(directory, name):
    text = read_text(directory / name, name)
    rows = list(csv.reader(io.StringIO(text, newline="")))
    if not rows or rows[0] != MANIFEST_HEADER:
        fail(f"{name} does not start with the Buildroot legal-info header")
    for row in rows[1:]:
        if len(row) != len(MANIFEST_HEADER) or not row[0]:
            fail(f"{name} holds a row that is not a Buildroot legal-info package")
    return rows[1:]


def legal_hashes(directory):
    path = directory / "legal-info.sha256"
    if not path.is_file():
        return {}
    found = {}
    for line in read_text(path, "legal-info.sha256").splitlines():
        digest, separator, name = line.partition("  ")
        if not separator or not HEX64.match(digest):
            fail("legal-info.sha256 holds a line that is not a SHA-256 and a path")
        found[name] = digest
    return found


def buildroot_components(directory, declared):
    hashes = legal_hashes(directory)
    by_package = {record["buildroot"]: record for record in declared if record.get("buildroot")}
    records = []
    for manifest, target in (("manifest.csv", True), ("host-manifest.csv", False)):
        prefix, sources = ("buildroot-target", "sources") if target else ("buildroot-host", "host-sources")
        rows = read_manifest(directory, manifest)
        names = {row[0] for row in rows}
        if len(names) != len(rows):
            fail(f"{manifest} lists a package twice")
        for name, version, text, license_files, archive, site, depends in sorted(rows):
            pinned = by_package.get(name)
            if pinned:
                if pinned.get("version") != version:
                    fail(f"{manifest} has {name} {version}, but {COMPONENTS} pins {pinned.get('version')}")
                digest = hashes.get(f"{sources}/{name}-{version}/{archive}")
                if digest and pinned.get("sha256") and digest != pinned["sha256"]:
                    fail(f"{manifest} saved {archive} with a SHA-256 that {COMPONENTS} does not pin")
                pinned["properties"]["buildroot:license"] = text
                continue
            record = component(f"{prefix}/{name}", "library", name, version=version or None, role="runtime" if target else "build")
            record["purl"] = purl("generic", name, version or None)
            expression = buildroot_license(text)
            if expression:
                record["license"] = expression
            elif text and text != "unknown":
                record["license_text"] = text
            record["properties"]["buildroot:license"] = text
            if license_files:
                record["properties"]["buildroot:license-files"] = license_files
            remote = re.match(r"^[a-z][a-z0-9+.-]*://\S+$", site) is not None
            if archive and archive != "not saved":
                record["properties"]["buildroot:source-archive"] = archive
                digest = hashes.get(f"{sources}/{name}-{version}/{archive}" if version else f"{sources}/{name}/{archive}")
                if digest:
                    record["sha256"] = digest
                if remote and re.match(r"^(https?|ftp)://", site):
                    record["download"] = f"{site.rstrip('/')}/{archive}"
            if remote:
                record["properties"]["buildroot:source-site"] = site
            wanted = {other if target else other.removeprefix("host-") for other in DEPENDENCY.findall(depends)}
            record["depends"] = {f"{prefix}/{other}" for other in wanted if other in names and other not in by_package}
            record["depends"] |= {by_package[other]["key"] for other in wanted if other in by_package}
            records.append(record)
    return records


def pip_requirements(line):
    match = PIP_INSTALL.search(line)
    found, skip = [], False
    for word in match.group(1).split() if match else ():
        word = word.strip("\"'")
        if word in SHELL_END:
            break
        if skip or word.startswith("-"):
            skip = word in PIP_VALUE_OPTIONS
            continue
        requirement = PIP_REQUIREMENT.match(word)
        if requirement:
            found.append((re.sub(r"[-_.]+", "-", requirement.group(1)).lower(), requirement.group(2) or ""))
    return found


def python_components(root, files):
    sources = [name for name in files if name.endswith(".py")]
    tools = component("python/tools", "application", "opendot-python-tools")
    tools["files"] = [{**file_entry(root, relative), "role": "sources"} for relative in sources]
    records, seen = [tools], set()
    for relative in files:
        if not re.match(r"^\.github/workflows/[^/]+\.ya?ml$", relative):
            continue
        for line in read_text(root / relative, relative).splitlines():
            for name, version in pip_requirements(line):
                if (name, version) in seen:
                    continue
                seen.add((name, version))
                record = component(f"pypi/{name}@{version}", "library", name, version=version or None, role="test", parent="python/tools")
                record["purl"] = purl("pypi", name, version or None)
                record["properties"]["opendot:installed-by"] = relative
                records.append(record)
    return records


def load_components(root):
    data = read_json(root, COMPONENTS)
    project = data.get("project") if isinstance(data, dict) else None
    if not isinstance(project, dict) or not isinstance(project.get("name"), str) or not isinstance(data.get("components"), list):
        fail(f"{COMPONENTS} has no project or no components")
    roles = data.get("rust_roles", {})
    if not isinstance(roles, dict):
        fail(f"{COMPONENTS} has rust_roles that are not an object")
    target = data.get("rust_target")
    if not isinstance(target, dict) or not isinstance(target.get("triple"), str) or not target.get("evidence"):
        fail(f"{COMPONENTS} has no rust_target with a triple and its evidence")
    check_evidence(root, {**target, "id": "rust_target"})
    return data, project, roles, target["triple"]


def collect(root, legal_info, use_git=True):
    files = listing(root, use_git)
    data, project, roles, target = load_components(root)
    declared = declared_components(root, files, data["components"])
    records = declared + rust_components(root, files, project, roles, target) + python_components(root, files)
    if legal_info is not None:
        records += buildroot_components(legal_info, declared)
    keys = {record["key"] for record in records}
    if len(keys) != len(records):
        fail("two components share a key")
    for record in records:
        if record["parent"] not in keys | {"root", None}:
            fail(f"{record['key']} has the unknown parent {record['parent']}")
        record["depends"] = sorted(record["depends"] & keys)
    return project, sorted(records, key=lambda record: record["key"])


def timestamp(epoch):
    try:
        moment = datetime.datetime.fromtimestamp(int(epoch), datetime.timezone.utc)
    except (TypeError, ValueError, OverflowError, OSError):
        fail("SOURCE_DATE_EPOCH must be a number of seconds")
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def stable_uuid(document):
    canonical = json.dumps(document, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return str(uuid.UUID(bytes=hashlib.sha256(canonical).digest()[:16], version=5))


def license_comment(record):
    return f"Declared as: {record['license_text']}" if record.get("license_text") else None


def spdx_file(reference, entry):
    return {
        "SPDXID": reference,
        "fileName": f"./{entry['path']}",
        "checksums": [{"algorithm": "SHA1", "checksumValue": entry["sha1"]}, {"algorithm": "SHA256", "checksumValue": entry["sha256"]}],
        "licenseConcluded": "NOASSERTION",
        "licenseInfoInFiles": [entry.get("license") or "NOASSERTION"],
        "copyrightText": "NOASSERTION",
    }


def spdx_package(record, reference, file_references):
    package = {
        "SPDXID": reference,
        "name": record["name"],
        "downloadLocation": record.get("download") or "NOASSERTION",
        "filesAnalyzed": bool(record["files"]),
        "licenseConcluded": "NOASSERTION",
        "licenseDeclared": record.get("license") or "NOASSERTION",
        "copyrightText": "NOASSERTION",
        "primaryPackagePurpose": KINDS[record["kind"]][0],
    }
    if record.get("version"):
        package["versionInfo"] = record["version"]
    if record.get("sha256"):
        package["checksums"] = [{"algorithm": "SHA256", "checksumValue": record["sha256"]}]
    if record.get("purl"):
        package["externalRefs"] = [{"referenceCategory": "PACKAGE-MANAGER", "referenceType": "purl", "referenceLocator": record["purl"]}]
    if license_comment(record):
        package["licenseComments"] = license_comment(record)
    notes = [record["comment"]] if record.get("comment") else []
    notes += [f"{name}: {value}" for name, value in sorted(record["properties"].items())]
    if notes:
        package["comment"] = "\n".join(notes)
    if record["files"]:
        joined = "".join(sorted(entry["sha1"] for entry in record["files"])).encode("ascii")
        package["packageVerificationCode"] = {"packageVerificationCodeValue": hashlib.sha1(joined).hexdigest()}
        package["hasFiles"] = file_references
    return package


def spdx_document(project, records, created, version):
    root = spdx_ref("Package", project["name"])
    references = {"root": root}
    for record in records:
        references[record["key"]] = spdx_ref("Package", record["key"])
    if len(set(references.values())) != len(references):
        fail("two components share an SPDX identifier")
    described = {
        "SPDXID": root,
        "name": project["name"],
        "downloadLocation": "NOASSERTION",
        "filesAnalyzed": False,
        "licenseConcluded": "NOASSERTION",
        "licenseDeclared": normalize_license(project.get("license")) or "NOASSERTION",
        "copyrightText": "NOASSERTION",
        "primaryPackagePurpose": "FIRMWARE",
    }
    if version:
        described["versionInfo"] = version
    if project.get("license_note"):
        described["licenseComments"] = project["license_note"]
    packages, files, relationships = [described], [], [("SPDXRef-DOCUMENT", "DESCRIBES", root)]
    used = set()
    for record in records:
        reference, file_references = references[record["key"]], []
        for entry in record["files"]:
            identifier = spdx_ref("File", entry["path"], hashlib.sha256(entry["path"].encode("utf-8")).hexdigest()[:8])
            if identifier not in used:
                used.add(identifier)
                files.append(spdx_file(identifier, entry))
            file_references.append(identifier)
        packages.append(spdx_package(record, reference, sorted(set(file_references))))
        if record["parent"]:
            relation, forward, _ = ROLES[record["role"]]
            parent = references[record["parent"]]
            relationships.append((parent, relation, reference) if forward else (reference, relation, parent))
        relationships += [(reference, "DEPENDS_ON", references[other]) for other in record["depends"]]
    document = {
        "spdxVersion": "SPDX-2.3",
        "dataLicense": "CC0-1.0",
        "SPDXID": "SPDXRef-DOCUMENT",
        "name": project["name"],
        "creationInfo": {"created": created, "creators": [f"Tool: {TOOL}"]},
        "packages": sorted(packages, key=lambda package: package["SPDXID"]),
        "files": sorted(files, key=lambda entry: entry["SPDXID"]),
        "relationships": [
            {"spdxElementId": source, "relationshipType": relation, "relatedSpdxElement": target}
            for source, relation, target in sorted(set(relationships))
        ],
    }
    base = str(project.get("namespace") or "https://spdx.org/spdxdocs").rstrip("/")
    document["documentNamespace"] = f"{base}/{project['name']}-{stable_uuid(document)}"
    return document


def cyclonedx_component(record, reference):
    item = {"type": KINDS[record["kind"]][1], "bom-ref": reference, "name": record["name"], "scope": ROLES[record["role"]][2]}
    if record.get("version"):
        item["version"] = record["version"]
    if record.get("purl"):
        item["purl"] = record["purl"]
    if record.get("sha256"):
        item["hashes"] = [{"alg": "SHA-256", "content": record["sha256"]}]
    if record.get("license"):
        item["licenses"] = [{"expression": record["license"]}]
    elif record.get("license_text"):
        item["licenses"] = [{"license": {"name": record["license_text"]}}]
    if record.get("vcs"):
        item["externalReferences"] = [{"type": "vcs", "url": record["vcs"]}]
    elif record.get("download"):
        item["externalReferences"] = [{"type": "distribution", "url": record["download"]}]
    if record.get("comment"):
        item["description"] = record["comment"]
    if record["properties"]:
        item["properties"] = [{"name": name, "value": value} for name, value in sorted(record["properties"].items())]
    if record["files"]:
        item["components"] = [
            {
                "type": "file",
                "bom-ref": f"{reference}#{entry['path']}",
                "name": entry["path"],
                "hashes": [{"alg": "SHA-1", "content": entry["sha1"]}, {"alg": "SHA-256", "content": entry["sha256"]}],
                "properties": [{"name": "opendot:role", "value": entry["role"]}],
            }
            for entry in sorted(record["files"], key=lambda entry: entry["path"])
        ]
    return item


def cyclonedx_document(project, records, created, version):
    root = f"opendot:{project['name']}"
    references = {"root": root}
    for record in records:
        references[record["key"]] = f"opendot:{record['key']}"
    depends = {reference: set() for reference in references.values()}
    for record in records:
        if record["parent"]:
            depends[references[record["parent"]]].add(references[record["key"]])
        depends[references[record["key"]]] |= {references[other] for other in record["depends"]}
    described = {"type": "firmware", "bom-ref": root, "name": project["name"]}
    if version:
        described["version"] = version
    if normalize_license(project.get("license")):
        described["licenses"] = [{"expression": normalize_license(project["license"])}]
    document = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "timestamp": created,
            "tools": {"components": [{"type": "application", "name": TOOL}]},
            "component": described,
        },
        "components": sorted((cyclonedx_component(record, references[record["key"]]) for record in records), key=lambda item: item["bom-ref"]),
        "dependencies": [{"ref": reference, "dependsOn": sorted(targets)} for reference, targets in sorted(depends.items())],
    }
    document["serialNumber"] = f"urn:uuid:{stable_uuid(document)}"
    return document


def render(document):
    return json.dumps(document, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def write_atomic(output, text):
    output = pathlib.Path(output)
    handle, temporary = tempfile.mkstemp(prefix=f".{output.name}.", dir=output.parent)
    try:
        with os.fdopen(handle, "w", encoding="utf-8", newline="\n") as stream:
            stream.write(text)
        os.chmod(temporary, 0o644)
        os.replace(temporary, output)
    except BaseException:
        try:
            os.unlink(temporary)
        except OSError:
            pass
        raise


def cargo_cache(option):
    home = pathlib.Path(option or os.environ.get("CARGO_HOME") or pathlib.Path.home() / ".cargo")
    return home / "registry" / "cache"


def generate(root, legal_info, epoch, version, use_git=True):
    project, records = collect(root, legal_info, use_git)
    created = timestamp(epoch)
    return render(spdx_document(project, records, created, version)), render(cyclonedx_document(project, records, created, version))


def main(argv):
    parser = argparse.ArgumentParser(prog="generate-sbom.py")
    parser.add_argument("--repo", default=pathlib.Path(__file__).resolve().parent.parent)
    parser.add_argument("--legal-info")
    parser.add_argument("--version")
    parser.add_argument("--spdx")
    parser.add_argument("--cyclonedx")
    parser.add_argument("--cargo-home")
    parser.add_argument("--update-crate-licenses", action="store_true")
    parser.add_argument("--check-crate-licenses", action="store_true")
    parser.add_argument("--no-git", action="store_true")
    options = parser.parse_args(argv[1:])
    root = pathlib.Path(options.repo).resolve()
    try:
        if options.update_crate_licenses or options.check_crate_licenses:
            files = listing(root, not options.no_git)
            _, _, roles, target = load_components(root)
            crates, members = load_locks(root, files)
            check_roles(roles, members)
            uses = crate_uses(root, files, roles, target, options.cargo_home)
            text = crate_license_table(crates, cargo_cache(options.cargo_home), target, uses)
            if options.update_crate_licenses:
                write_atomic(root / CRATE_LICENSES, text)
            elif read_text(root / CRATE_LICENSES, CRATE_LICENSES) != text:
                fail(f"{CRATE_LICENSES} does not match the locked crates; run --update-crate-licenses")
            return 0
        if not options.spdx and not options.cyclonedx:
            parser.error("give --spdx, --cyclonedx or both")
        if "SOURCE_DATE_EPOCH" not in os.environ:
            fail("SOURCE_DATE_EPOCH is not set; it fixes the creation time of the documents")
        legal_info = pathlib.Path(options.legal_info) if options.legal_info else None
        spdx, cyclonedx = generate(root, legal_info, os.environ["SOURCE_DATE_EPOCH"], options.version, not options.no_git)
        if options.spdx:
            write_atomic(options.spdx, spdx)
        if options.cyclonedx:
            write_atomic(options.cyclonedx, cyclonedx)
    except (Failure, OSError) as error:
        print(f"generate-sbom: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
