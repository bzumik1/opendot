import argparse
import csv
import io
import json
import os
import pathlib
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib

TOOL = "opendot-check-supply-chain"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
DATA = "tools/supply-chain"
POLICY = f"{DATA}/policy.json"
CRATE_LICENSES = f"{DATA}/crate-licenses.json"
LEGAL = "legal-info"
PRUNE = frozenset({".git", "node_modules", "__pycache__", ".venv"})
PRUNE_ROOT = frozenset({"out", "local", "backups"})
MAX_FILE = 16 << 20
MAX_TEXT = 1 << 20
HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
DIGEST = re.compile(r"@sha256:[0-9a-f]{64}$")
TOKEN = re.compile(r"\s*(\(|\)|[A-Za-z0-9.+-]+)")
OPERATORS = frozenset({"AND", "OR", "WITH", "(", ")"})
GNU = ("AGPL-1.0", "AGPL-3.0", "GFDL-1.1", "GFDL-1.2", "GFDL-1.3", "GPL-1.0", "GPL-2.0", "GPL-3.0", "LGPL-2.0", "LGPL-2.1", "LGPL-3.0")
UNKNOWN = frozenset({"unknown", "noassertion", "none", "unlicensed", "proprietary"})
NON_COMMERCIAL = re.compile(r"(?:^|-)NC(?:-|$)|non-?commercial", re.IGNORECASE)
NO_DERIVATIVES = re.compile(r"(?:^|-)ND(?:-|$)|no-?deriv", re.IGNORECASE)
MENTION = re.compile(r"\bBY[- ](?:NC|ND)\b|\bnon[- ]?commercial|\bno[- ]?deriv", re.IGNORECASE)
ACTION = re.compile(r"^([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)(?:/[^@\s]+)?@(\S+)$")
PUBLISHING = re.compile(r"upload|release|publish|deploy|pages|attest", re.IGNORECASE)
UPLOAD = "actions/upload-artifact"
ASSIGNMENT = r"[A-Za-z_][A-Za-z0-9_]*=(?:\"[^\"]*\"|'[^']*'|[^\s;&|]*)\s+"
WRAPPER = r"(?:command|(?:sudo|exec|time|nice|ionice|env|xargs|timeout|nohup|setsid|set\s+--)(?:\s+(?:-[^\s;&|]*|\d[^\s;&|]*|\"\$@\"))*)\s+"
COMMAND = r"(?:^|[;&|(){`]|\b(?:then|do|else|if|elif|while|until|RUN)\s|!\s)\s*(?:" + WRAPPER + "|" + ASSIGNMENT + ")*"
DOWNLOAD = re.compile(COMMAND + r"(curl|wget)\s+(?=\S)")
CLONE = re.compile(COMMAND + r"git\s+(?:-C\s+\S+\s+)?clone\s+(?=\S)")
PULL = re.compile(COMMAND + r"(?:docker|podman)\s+pull\s+(?=\S)")
PIP = re.compile(COMMAND + r"(?:uv\s+)?(?:python3?\s+-m\s+)?pip3?\s+install\s+(?=\S)")
CARGO = re.compile(COMMAND + r"(?:rustup\s+run\s+\S+\s+|[^;&|#]*?\s--\s+)?cargo\s+(?:\+\S+\s+)?(build|test|run|check|clippy|install|bench|doc|rustc|fetch|metadata|tree)\b")
RUSTUP = re.compile(COMMAND + r"rustup\s+(?:toolchain\s+install|install|default|update)\s+(?=\S)")
FLOATING = re.compile(r"^(?:stable|beta|nightly)(?:-(?!\d{4}-\d{2}-\d{2}).*)?$")
RELEASE = re.compile(COMMAND + r"gh\s+release\s+(create|upload)\b")
LOCKED = re.compile(r"(?:^|\s)--(?:locked|frozen|offline)(?:\s|$)")
PIPED = re.compile(r"\s*\|\s*(?:sudo\s+)?(?:sh|bash|dash|zsh|ash|python3?|perl|ruby|node)\b")
HASH = re.compile(r"\bsha(?:256|512)sum\b|\bshasum\s+-a\s*(?:256|512)\b|\bopenssl\s+(?:dgst\s+-sha256|sha256)\b")
CHECK_FLAG = re.compile(r"\b(?:sha(?:256|512)sum|shasum)\b[^|;&]*?\s(?:-c|--check|--status)(?=[\s\"')]|$)")
TEST = re.compile(r"(?:^|(?<=[\s;&|(!]))(?:\[\[?\s[^\]]*\]|test\s(?:(?!&&|\|\||;).)*)")
OPERATOR = re.compile(r"\s(?:=|==|!=)\s")
COMPARER = re.compile(r"(?:^|(?<=[\s;&|(]))(?:grep\s[^|;&]*(?:\$[{(\w]|\b[0-9a-fA-F]{40,}\b)[^|;&]*|(?:cmp|diff)\s[^|;&]*)")
PRINTED = re.compile(r"(?:^|(?<=[\s;&|(]))(?:echo|printf)\s[^|;&]*")
PINNED_CHECKOUT = re.compile(r"\bcheckout\b[^;&|]*?\b[0-9a-f]{40}\b")
GIT = re.compile(r"(?:^|(?<=[\s;&|(`]))git\s")
REVISION = re.compile(r"\brev-parse\b")
MOVE = re.compile(r"(?:^|[\s;&|(])(cd|pushd|popd)(?:[ \t]+([^\s;&|()]+))?")
INSIDE = re.compile(r"(?:\s-C\s+|--git-dir[=\s]+|--work-tree[=\s]+)([^\s;&|()]+)")
CAPTURE = re.compile(r"^\s*(?:(?:local|readonly|export)\s+)?([A-Za-z_][A-Za-z0-9_]*)=")
REDIRECT = re.compile(r"(?<![0-9&>])>{1,2}\s*([^\s;&|<>()]+)")
FROM = re.compile(r"^\s*FROM\s+((?:--\S+\s+)*)(\S+)(?:\s+AS\s+(\S+))?\s*$", re.IGNORECASE)
ADD = re.compile(r"^\s*ADD\s+(.*\bhttps?://\S+.*)$", re.IGNORECASE)
REGISTRY = re.compile(
    r"(?<![\w./-])(?:docker\.io|ghcr\.io|quay\.io|gcr\.io|mcr\.microsoft\.com|public\.ecr\.aws|registry\.k8s\.io)/[\w./-]+(?::[\w.-]+)?(?:@sha256:[0-9a-f]+)?"
)
ANCHOR = re.compile(r"&([A-Za-z0-9_-]+)(?:\s+|$)")
ALIAS = re.compile(r"\*([A-Za-z0-9_-]+)\s*(?:\s#.*)?$")
VARIABLE = re.compile(r"^\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?$")
SHEBANG = re.compile(rb"^#!\s*\S*/(?:env\s+)?(?:sh|bash|dash|ash|zsh)\b")
CONTAINER_FILE = re.compile(r"^(?:Containerfile|Dockerfile)(?:\..+)?$|\.(?:Containerfile|Dockerfile)$")
MANIFEST_HEADER = ["PACKAGE", "VERSION", "LICENSE", "LICENSE FILES", "SOURCE ARCHIVE", "SOURCE SITE", "DEPENDENCIES WITH LICENSES"]
DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
CARGO_CONFIG_KEYS = ("source", "registries", "registry", "patch", "paths")
PIP_VALUE_OPTIONS = frozenset(
    """-r --requirement -c --constraint -e --editable -i --index-url --extra-index-url -f --find-links -t --target
    --prefix --root --python-version --platform --implementation --abi --only-binary --no-binary --cache-dir --python""".split()
)
NEEDS_EVIDENCE = frozenset({"download-unverified", "clone-unpinned"})
RULES = {
    "action-not-pinned": "a workflow uses an action that is not pinned to a commit",
    "workflow-permissions": "a workflow job runs without least-privilege permissions",
    "workflow-trigger": "a workflow runs on a trigger that hands secrets to untrusted code",
    "artifact-upload": "a workflow publishes a file that is not a log, a configuration, a manifest, a checksum list or a report",
    "image-not-pinned": "a container image is not pinned to a digest",
    "download-unverified": "a download is not followed by a checksum check",
    "download-piped": "a download is piped into an interpreter",
    "clone-unpinned": "a remote clone is not followed by a commit check",
    "pip-unhashed": "a pip install runs without --require-hashes",
    "cargo-not-locked": "a cargo command runs without --locked, --frozen or --offline",
    "toolchain-unpinned": "rustup installs a release channel instead of a version",
    "cargo-config": "a cargo configuration replaces the crate sources",
    "manifest-patch": "a Cargo.toml patches or replaces a crate",
    "lock-version": "a Cargo.lock has an unsupported version",
    "lock-source": "a locked crate does not come from crates.io",
    "lock-checksum": "a locked crate has no SHA-256 checksum or two different ones",
    "lock-duplicate": "a Cargo.lock lists a package twice",
    "lock-dependency": "a Cargo.lock dependency does not name exactly one package",
    "lock-member": "a Cargo.lock lists a local package that no Cargo.toml declares",
    "lock-missing": "a Cargo.toml package is in no Cargo.lock",
    "lock-stale": "a Cargo.toml dependency is missing from the Cargo.lock",
    "license-table": "the crate licence table does not match the lock files",
    "license-unknown": "a licence is missing or is not a licence expression",
    "license-non-commercial": "a licence forbids commercial use",
    "license-no-derivatives": "a licence forbids derivative works",
    "license-not-allowed": "a licence is not on the allowlist",
    "license-undeclared": "an OpenDot package or the project declares no licence",
    "disclosure-unlisted": "a non-commercial or no-derivatives mention is not a listed disclosure",
    "disclosure-missing": "a listed disclosure is no longer in the file",
    "forbidden-file": "a model, image, blob or key file is in the tree",
    "accepted-stale": "an accepted finding no longer occurs",
    "accepted-evidence": "the evidence of an accepted finding is gone",
}
UNACCEPTABLE = frozenset({"accepted-stale", "accepted-evidence", "disclosure-missing", "download-piped", "forbidden-file", "license-non-commercial", "license-no-derivatives"})


class Failure(Exception):
    pass


class Text(str):
    line = 0


class Report:
    def __init__(self):
        self.found = {}

    def add(self, rule, path, subject, detail, line=None):
        entry = self.found.setdefault((rule, path, subject), {"details": [], "lines": []})
        if detail not in entry["details"]:
            entry["details"].append(detail)
        if line and line not in entry["lines"]:
            entry["lines"].append(line)


def fail(message):
    raise Failure(message)


def text_at(value, line):
    item = Text(value)
    item.line = line
    return item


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


class Yaml:
    def __init__(self, text, relative):
        self.lines = text.split("\n")
        self.relative = relative
        self.position = 0
        self.anchors = {}

    def error(self, message):
        fail(f"{self.relative}:{self.position + 1}: {message}")

    def peek(self):
        while self.position < len(self.lines):
            raw = self.lines[self.position]
            body = raw.lstrip(" ")
            if body.startswith("\t"):
                self.error("tab in the indentation")
            if body.strip() and not body.startswith("#"):
                return len(raw) - len(body), body.rstrip()
            self.position += 1
        return None

    def end(self, rest):
        rest = rest.strip()
        if rest and not rest.startswith("#"):
            self.error("unsupported text after a value")

    def quoted(self, body):
        quote, found, index = body[0], [], 1
        while index < len(body):
            char = body[index]
            if char == quote:
                if quote == "'" and body[index + 1 : index + 2] == "'":
                    found.append("'")
                    index += 2
                    continue
                return "".join(found), body[index + 1 :]
            if quote == '"' and char == "\\":
                escaped = {"n": "\n", "t": "\t", '"': '"', "\\": "\\", "/": "/", " ": " "}.get(body[index + 1 : index + 2])
                if escaped is None:
                    self.error("unsupported escape in a quoted scalar")
                found.append(escaped)
                index += 2
                continue
            found.append(char)
            index += 1
        self.error("unterminated quoted scalar")

    def plain(self, body, stops=""):
        end = len(body)
        for index, char in enumerate(body):
            if char in stops or (char == "#" and index and body[index - 1] in " \t"):
                end = index
                break
        value = body[:end].strip()
        if value[:1] in ("&", "*", "!", "|", ">", "%", "@", "`", "?"):
            self.error("unsupported YAML")
        return value, body[end:]

    def flow_value(self, rest):
        if rest[:1] in ("[", "{"):
            return self.flow(rest)
        found, rest = self.quoted(rest) if rest[:1] in ("'", '"') else self.plain(rest, ",]}")
        return text_at(found, self.position + 1), rest

    def flow(self, body):
        mapping = body[0] == "{"
        close = "}" if mapping else "]"
        found = {} if mapping else []
        rest = body[1:].lstrip()
        while not rest.startswith(close):
            if not rest:
                self.error("unsupported flow collection")
            if mapping:
                name, rest = self.quoted(rest) if rest[:1] in ("'", '"') else self.plain(rest, ":,}")
                rest = rest.lstrip()
                if not name or not rest.startswith(":") or name in found:
                    self.error("unsupported flow mapping")
                value, rest = self.flow_value(rest[1:].lstrip())
                found[text_at(name, self.position + 1)] = value
            else:
                value, rest = self.flow_value(rest)
                found.append(value)
            rest = rest.lstrip()
            if rest.startswith(","):
                rest = rest[1:].lstrip()
            elif not rest.startswith(close):
                self.error("unsupported flow collection")
        return found, rest[1:]

    def key(self, body):
        if body[:1] in ("'", '"'):
            name, rest = self.quoted(body)
            if rest[:2] == ":\t":
                self.error("tab after a colon")
            return (name, rest[1:]) if rest[:1] == ":" and rest[1:2] in ("", " ") else None
        if body[:1] in ("[", "{", "|", ">"):
            return None
        for index, char in enumerate(body):
            if char == "#" and index and body[index - 1] in " \t":
                return None
            if char == ":" and body[index + 1 : index + 2] == "\t":
                self.error("tab after a colon")
            if char == ":" and body[index + 1 : index + 2] in ("", " "):
                if "\t" in body[:index]:
                    self.error("tab in a key")
                return body[:index].rstrip(), body[index + 1 :]
        return None

    def item(self, body):
        if body.startswith("-\t"):
            self.error("tab after a dash")
        return body == "-" or body.startswith("- ")

    def block(self, header, indent):
        self.position += 1
        start, rows, width = self.position, [], None
        while self.position < len(self.lines):
            raw = self.lines[self.position].rstrip()
            if raw:
                current = len(raw) - len(raw.lstrip(" "))
                if current <= indent:
                    break
                width = current if width is None else width
                if current < width or raw[:current].count("\t"):
                    self.error("unsupported block scalar indentation")
                rows.append(raw[width:])
            else:
                rows.append("")
            self.position += 1
        while rows and not rows[-1]:
            rows.pop()
        return text_at(("\n" if header[0] == "|" else " ").join(rows), start + 1)

    def value(self, body, indent):
        line = self.position + 1
        alias = ALIAS.match(body)
        if alias:
            if alias.group(1) not in self.anchors:
                self.error(f"unknown alias '{alias.group(1)}'")
            self.position += 1
            return self.anchors[alias.group(1)]
        if body[0] in ("|", ">"):
            header = body.split("#")[0].strip()
            if not re.fullmatch(r"[|>][+-]?", header):
                self.error("unsupported block scalar header")
            return self.block(header, indent)
        if body[0] in ("[", "{"):
            found, rest = self.flow(body)
            self.end(rest)
            self.position += 1
            return found
        if body[0] in ("'", '"'):
            found, rest = self.quoted(body)
            self.end(rest)
        else:
            found, _ = self.plain(body)
        self.position += 1
        following = self.peek()
        if following and following[0] > indent:
            self.error("unsupported multi-line scalar")
        return text_at(found, line)

    def node(self, indent):
        body = self.peek()[1]
        if self.item(body):
            return self.sequence(indent)
        if self.key(body):
            return self.mapping(indent)
        self.error("unsupported YAML")

    def sequence(self, indent):
        found = []
        while True:
            current = self.peek()
            if not current or current[0] != indent or not self.item(current[1]):
                break
            body = current[1][1:]
            inner = body.lstrip(" ")
            column = indent + 1 + len(body) - len(inner)
            anchor = ANCHOR.match(inner)
            if anchor:
                column += anchor.end()
                inner = inner[anchor.end() :]
            if not inner or inner.startswith("#"):
                self.position += 1
                following = self.peek()
                entry = self.node(following[0]) if following and following[0] > indent else None
            elif self.item(inner) or self.key(inner):
                self.lines[self.position] = " " * column + inner
                entry = self.node(column)
            else:
                entry = self.value(inner, indent)
            if anchor:
                self.anchors[anchor.group(1)] = entry
            found.append(entry)
        if current and current[0] > indent:
            self.error("unexpected indentation")
        return found

    def mapping(self, indent):
        found = {}
        while True:
            current = self.peek()
            if not current or current[0] != indent or self.item(current[1]):
                break
            pair = self.key(current[1])
            if not pair:
                self.error("unsupported YAML")
            name, rest = pair
            line = self.position + 1
            if not name or name in found or name == "<<" or name[:1] in ("&", "*", "!", "?"):
                self.error(f"unsupported or repeated key '{name}'")
            rest = rest.strip()
            anchor = ANCHOR.match(rest)
            rest = rest[anchor.end() :] if anchor else rest
            if rest and not rest.startswith("#"):
                entry = self.value(rest, indent)
            else:
                self.position += 1
                following = self.peek()
                if following and following[0] > indent:
                    entry = self.node(following[0])
                elif following and following[0] == indent and self.item(following[1]):
                    entry = self.sequence(indent)
                else:
                    entry = None
            if anchor:
                self.anchors[anchor.group(1)] = entry
            found[text_at(name, line)] = entry
        if current and current[0] > indent:
            self.error("unexpected indentation")
        return found


def load_yaml(text, relative):
    reader = Yaml(text, relative)
    first = reader.peek()
    if first and first == (0, "---"):
        reader.position += 1
        first = reader.peek()
    if not first:
        return None
    if first[0] != 0:
        reader.error("unexpected indentation")
    document = reader.node(0)
    if reader.peek():
        reader.error("unsupported YAML")
    return document


def canonical(token):
    if token.endswith("+") and token[:-1] in GNU:
        return f"{token[:-1]}-or-later"
    return f"{token}-only" if token in GNU else token


def parse_expression(text):
    text, position, items = text.replace("/", " OR "), 0, []
    while position < len(text):
        match = TOKEN.match(text, position)
        if not match:
            if text[position:].strip():
                return None
            break
        items.append(match.group(1))
        position = match.end()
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
            return inner
        if token in OPERATORS:
            raise ValueError(token)
        exception = None
        if index < len(items) and items[index] == "WITH":
            exception = items[index + 1]
            if exception in OPERATORS:
                raise ValueError(exception)
            index += 2
        return ("ID", canonical(token), exception)

    def chain(operator, part):
        nonlocal index
        parts = [part()]
        while index < len(items) and items[index] == operator:
            index += 1
            parts.append(part())
        return parts[0] if len(parts) == 1 else (operator, parts)

    def both():
        return chain("AND", atom)

    def either():
        return chain("OR", both)

    try:
        tree = either()
    except (ValueError, IndexError):
        return None
    return tree if index == len(items) else None


def buildroot_expression(raw):
    trees = []
    for part in raw.split(","):
        part = re.sub(r"\s+with\s+", " WITH ", re.sub(r"\s+or\s+", " OR ", re.sub(r"\([^()]*\)", " ", part)))
        tree = parse_expression(part)
        if tree is None:
            return None
        trees.append(tree)
    return trees[0] if len(trees) == 1 else ("AND", trees)


def blockers(tree, allowed, exceptions):
    if tree[0] == "ID":
        _, name, exception = tree
        found = set()
        if NON_COMMERCIAL.search(name):
            found.add(("license-non-commercial", name))
        if NO_DERIVATIVES.search(name):
            found.add(("license-no-derivatives", name))
        if name.lower() in UNKNOWN:
            found.add(("license-unknown", name))
        if not found and name not in allowed and not (name.endswith("+") and name[:-1] in allowed):
            found.add(("license-not-allowed", name))
        if exception is not None and exception not in exceptions:
            found.add(("license-not-allowed", f"{name} WITH {exception}"))
        return found
    parts = [blockers(part, allowed, exceptions) for part in tree[1]]
    if tree[0] == "OR" and not all(parts):
        return set()
    return set().union(*parts)


def judge(report, path, subject, text, tree, allowed, exceptions):
    if tree is None:
        report.add("license-unknown", path, subject, f"'{text}' is not a licence expression" if text else "no licence expression")
        return
    for rule, name in sorted(blockers(tree, allowed, exceptions)):
        report.add(rule, path, subject, f"{name} in '{text}'")


def logical_lines(text, first=1):
    found, pending, start = [], "", None
    for offset, raw in enumerate(text.split("\n")):
        start = first + offset if start is None else start
        if raw.endswith("\\"):
            pending += raw[:-1] + " "
            continue
        found.append((start, pending + raw))
        pending, start = "", None
    if pending:
        found.append((start, pending))
    return [(line, body) for line, body in found if not body.lstrip().startswith("#")]


def words(segment):
    try:
        return shlex.split(segment, comments=False, posix=True)
    except ValueError:
        return [word.strip("'\"") for word in segment.split()]


def command_end(text):
    quote, skip = None, False
    for index, char in enumerate(text):
        if skip:
            skip = False
        elif char == "\\" and quote != "'":
            skip = True
        elif quote:
            quote = None if char == quote else quote
        elif char in "'\"":
            quote = char
        elif char in ";|)`" or text[index : index + 2] == "&&":
            return index
    return len(text)


def command_words(body, start):
    rest = body[start:]
    end = command_end(rest)
    return words(rest[:end]), rest[end:]


def plain(text):
    return re.sub(r"\$\{([A-Za-z_][A-Za-z0-9_]*|\d+)\}", r"$\1", text)


def names(target):
    target = plain(target).rstrip("/")
    base = target.rsplit("/", 1)[-1]
    return {name for name in (target, base if "$" not in base else "") if name}


def mentions(body, wanted):
    return any(re.search(r"(?<![\w$.-])" + re.escape(name) + r"(?![\w-]|\.\w)", plain(body)) for name in wanted)


def later(lines, index, offset):
    return [lines[index][1][offset:]] + [body for _, body in lines[index + 1 :]]


def tied(body, spots):
    rest = PRINTED.sub(lambda match: " " * len(match.group()), body)
    spans = [match.span() for match in TEST.finditer(rest) if OPERATOR.search(match.group())]
    for match in COMPARER.finditer(rest):
        head = re.split(r";|&&|\|\|", body[: match.start()])[-1]
        spans.append((match.start() - (len(head) if head.rstrip().endswith("|") else 0), match.end()))
    return any(start <= spot < end for spot in spots for start, end in spans)


def hash_checked(body, start=0):
    return bool(CHECK_FLAG.search(body, start) or tied(body, [match.start() for match in HASH.finditer(body, start)]))


def commit_checks(body):
    return [match.start() for match in PINNED_CHECKOUT.finditer(body)] + [match.start() for match in REVISION.finditer(body) if tied(body, [match.start()])]


def download_target(tool, found, command):
    target, remote = None, False
    for position, word in enumerate(found):
        previous = found[position - 1] if position else ""
        if tool == "curl":
            if previous in ("-o", "--output") or re.match(r"^-[A-Za-z]+o$", previous):
                target = word
            elif word.startswith("--output="):
                target = word.split("=", 1)[1]
            elif word in ("--remote-name", "--remote-name-all") or re.match(r"^-[A-Za-z]*O[A-Za-z]*$", word):
                remote = True
        elif previous in ("-O", "--output-document") or re.match(r"^-[A-Za-z]+O$", previous):
            target = word
        elif word.startswith("--output-document="):
            target = word.split("=", 1)[1]
        elif re.match(r"^-[A-Za-z]*O-$", word):
            target = "-"
    redirect = REDIRECT.search(command)
    if redirect and target in (None, "-") and not remote:
        target = redirect.group(1).strip("\"'")
    if target is None and (remote or tool == "wget"):
        address = next((word for word in found if "://" in word), "")
        target = re.split(r"[?#]", address)[0].rstrip("/").rsplit("/", 1)[-1] or None
    return None if target in ("-", "/dev/null", "/dev/stdout") else target


def download_checked(texts, target, whole):
    if target is None:
        return hash_checked(whole, len(whole) - len(texts[0]))
    wanted = names(target)
    for position, body in enumerate(texts):
        if not HASH.search(body) or not mentions(body, wanted):
            continue
        if hash_checked(body):
            return True
        capture = CAPTURE.match(body)
        used = re.compile(r"\$\{?" + capture.group(1) + r"\b") if capture else None
        for other in texts[position + 1 :] if capture else []:
            spots = [match.start() for match in used.finditer(other)]
            if spots and (CHECK_FLAG.search(other) or tied(other, spots)):
                return True
    return False


def clone_target(found, remote):
    operands = [word for position, word in enumerate(found) if not word.startswith("-") and found[position - 1 : position] not in (["--branch"], ["-b"], ["--depth"], ["--origin"], ["-o"], ["--reference"], ["-c"], ["--config"], ["--jobs"], ["-j"], ["--filter"])]
    after = operands[operands.index(remote) + 1 :] if remote in operands else []
    if after:
        return after[0]
    return re.sub(r"\.git$", "", remote.rstrip("/").rsplit("/", 1)[-1].rsplit(":", 1)[-1]) or None


def clone_checked(texts, target):
    if target is None:
        return False
    wanted, entered = names(target), False
    for body in texts:
        events = [(move.start(), move) for move in MOVE.finditer(body)] + [(spot, None) for spot in commit_checks(body)]
        for spot, move in sorted(events, key=lambda event: event[0]):
            if move:
                entered = move.group(1) != "popd" and mentions(move.group(2) or "", wanted)
                continue
            begin = max([match.start() for match in GIT.finditer(body, 0, spot)], default=0)
            named = [mentions(word, wanted) for word in INSIDE.findall(body[begin:spot])]
            if any(named) or (not named and entered):
                return True
    return False


def assigned(context, name):
    return re.findall(rf"(?:^|[\s;(]){re.escape(name)}=[\"']?([^\s\"';)]+)", context, re.MULTILINE)


def scan_commands(report, relative, lines, context):
    for index, (line, body) in enumerate(lines):
        for match in DOWNLOAD.finditer(body):
            found, rest = command_words(body, match.end())
            operands = [word for word in found if not re.match(r"-|\d*[<>]", word)]
            if not operands:
                continue
            subject = next((word for word in found if "://" in word), operands[-1])
            command = body[match.end() :][: command_end(body[match.end() :])]
            if PIPED.match(rest):
                report.add("download-piped", relative, subject, f"{match.group(1)} output runs as a program", line)
            elif not download_checked(later(lines, index, match.end()), download_target(match.group(1), found, command), body):
                report.add("download-unverified", relative, subject, f"no checksum check follows this {match.group(1)}", line)
        for match in CLONE.finditer(body):
            found, _ = command_words(body, match.end())
            remote = written = None
            for word in found:
                variable = VARIABLE.match(word)
                for source in assigned(context, variable.group(1)) if variable else [word]:
                    if remote is None and re.match(r"(?:https?|git|ssh|ftp)://|[\w.-]+@[\w.-]+:", source):
                        remote, written = source, word
            if remote and not clone_checked(later(lines, index, match.end()), clone_target(found, written)):
                report.add("clone-unpinned", relative, remote, "no commit check follows this clone", line)
        for match in PULL.finditer(body):
            found, _ = command_words(body, match.end())
            operands = [word for position, word in enumerate(found) if not word.startswith("-") and found[position - 1 : position] != ["--platform"]]
            image = operands[0] if operands else "?"
            variable = VARIABLE.match(image)
            values = assigned(context, variable.group(1)) if variable else [image]
            if not values or not all(DIGEST.search(value) for value in values):
                report.add("image-not-pinned", relative, image, "pulled without a digest", line)
        for match in PIP.finditer(body):
            found, _ = command_words(body, match.end())
            if "--require-hashes" in found:
                continue
            names, skip = [], False
            for word in found:
                if skip or word.startswith("-"):
                    skip = not skip and word in PIP_VALUE_OPTIONS
                    continue
                names.append(word)
            report.add("pip-unhashed", relative, " ".join(sorted(names)) or "pip install", "installed without --require-hashes", line)
        for match in CARGO.finditer(body):
            found, _ = command_words(body, match.end())
            if not LOCKED.search(" ".join(found)):
                report.add("cargo-not-locked", relative, f"cargo {match.group(1)}", "runs without --locked, --frozen or --offline", line)
        for match in RUSTUP.finditer(body):
            found, _ = command_words(body, match.end())
            for word in found:
                if FLOATING.match(word):
                    report.add("toolchain-unpinned", relative, f"rustup {word}", "a release channel changes with time", line)
        for match in RELEASE.finditer(body):
            report.add("artifact-upload", relative, f"gh release {match.group(1)}", "publishes release files", line)
        for match in REGISTRY.finditer(body):
            if not DIGEST.search(match.group(0)):
                report.add("image-not-pinned", relative, match.group(0), "named without a digest", line)


def scan_container_file(report, relative, lines):
    stages = set()
    for line, body in lines:
        match = FROM.match(body)
        if match:
            image = match.group(2)
            if image != "scratch" and image not in stages and not DIGEST.search(image):
                report.add("image-not-pinned", relative, image, "base image without a digest", line)
            if match.group(3):
                stages.add(match.group(3))
        match = ADD.match(body)
        if match and "--checksum=sha256:" not in match.group(1):
            subject = next(word for word in match.group(1).split() if "://" in word)
            report.add("download-unverified", relative, subject, "ADD without --checksum", line)


def check_image(report, relative, value, where):
    image = value.get("image") if isinstance(value, dict) else value
    if isinstance(image, str) and not DIGEST.search(image):
        report.add("image-not-pinned", relative, image, f"{where} image without a digest", getattr(image, "line", None))


def check_uses(report, relative, value):
    line = getattr(value, "line", None)
    if not isinstance(value, str) or not value:
        report.add("action-not-pinned", relative, "uses", "uses is not a string", line)
        return None
    if value.startswith("./"):
        return None
    if value.startswith("docker://"):
        if not DIGEST.search(value):
            report.add("image-not-pinned", relative, value, "action image without a digest", line)
        return None
    match = ACTION.match(value)
    if not match or not HEX40.match(match.group(2)):
        report.add("action-not-pinned", relative, str(value), "not pinned to a 40-digit commit", line)
    return match.group(1).lower() if match else str(value)


def check_permissions(report, relative, value, where):
    line = getattr(value, "line", None)
    if value is None or value == {}:
        return
    if isinstance(value, str):
        report.add("workflow-permissions", relative, f"{where}: {value}", "permissions are not listed one by one", line)
        return
    if not isinstance(value, dict):
        report.add("workflow-permissions", relative, f"{where}: unreadable", "permissions are not a mapping", line)
        return
    for scope, level in value.items():
        if level not in ("read", "none"):
            report.add("workflow-permissions", relative, f"{where}: {scope}: {level}", "more than read access", scope.line)


def check_upload(report, relative, step, suffixes):
    settings = step.get("with")
    path = settings.get("path") if isinstance(settings, dict) else None
    if not isinstance(path, str) or not path.strip():
        report.add("artifact-upload", relative, "no path", "upload without a path", getattr(step.get("uses"), "line", None))
        return
    for offset, entry in enumerate(path.split("\n")):
        entry = entry.strip()
        if entry and not entry.startswith("!") and not any(entry.endswith(suffix) for suffix in suffixes):
            report.add("artifact-upload", relative, entry, "not an allowed artifact", path.line + offset)


def check_steps(report, relative, steps, suffixes):
    lines = []
    if steps is None:
        return lines
    if not isinstance(steps, list):
        fail(f"{relative} has steps that are not a list")
    for step in steps:
        if not isinstance(step, dict):
            fail(f"{relative} has a step that is not a mapping")
        if "uses" in step:
            action = check_uses(report, relative, step["uses"])
            if action == UPLOAD:
                check_upload(report, relative, step, suffixes)
            elif action and PUBLISHING.search(action.split("/")[-1]):
                report.add("artifact-upload", relative, action, "publishing action outside the artifact rule", step["uses"].line)
        script = step.get("run")
        if isinstance(script, str):
            lines.extend(logical_lines(script, script.line))
    return lines


def check_workflow(report, relative, text, policy):
    document = load_yaml(text, relative)
    if not isinstance(document, dict):
        fail(f"{relative} is not a mapping")
    if "runs" in document and "jobs" not in document:
        runs = document["runs"]
        if not isinstance(runs, dict):
            fail(f"{relative}: runs is not a mapping")
        scan_commands(report, relative, check_steps(report, relative, runs.get("steps"), policy["artifact_suffixes"]), text)
        return
    triggers = document.get("on")
    names = list(triggers) if isinstance(triggers, (dict, list)) else [triggers]
    for name in names:
        if name in ("pull_request_target", "workflow_run"):
            report.add("workflow-trigger", relative, str(name), "runs with the base repository's token and secrets", getattr(name, "line", None))
    if "permissions" in document:
        check_permissions(report, relative, document["permissions"], "workflow")
    jobs = document.get("jobs")
    if not isinstance(jobs, dict) or not jobs:
        fail(f"{relative} has no jobs")
    for name, job in jobs.items():
        if not isinstance(job, dict):
            fail(f"{relative}: job {name} is not a mapping")
        if "permissions" in job:
            check_permissions(report, relative, job["permissions"], f"job {name}")
        elif "permissions" not in document:
            report.add("workflow-permissions", relative, f"job {name}: not set", "neither the workflow nor the job sets permissions", name.line)
        if "uses" in job:
            check_uses(report, relative, job["uses"])
        if "container" in job:
            check_image(report, relative, job["container"], "job container")
        services = job.get("services", {})
        if not isinstance(services, dict):
            fail(f"{relative}: the services of job {name} are not a mapping")
        for service in services.values():
            check_image(report, relative, service, "service")
        scan_commands(report, relative, check_steps(report, relative, job.get("steps"), policy["artifact_suffixes"]), text)


def is_workflow(relative):
    path = pathlib.PurePosixPath(relative)
    if path.suffix not in (".yml", ".yaml"):
        return False
    return path.parent.as_posix() == ".github/workflows" or (path.stem == "action" and relative.startswith(".github/actions/"))


def check_scripts(report, root, files, policy):
    for relative in files:
        path = pathlib.PurePosixPath(relative)
        if is_workflow(relative):
            check_workflow(report, relative, read_text(root / relative, relative), policy)
            continue
        container = bool(CONTAINER_FILE.search(path.name))
        script = container or path.suffix in (".sh", ".mk") or path.name == "Makefile"
        if not script and path.suffix not in (".py",):
            script = bool(SHEBANG.match(read_bytes(root / relative, relative)[:128]))
        if script:
            text = read_text(root / relative, relative)
            lines = logical_lines(text)
            scan_commands(report, relative, lines, text)
            if container:
                scan_container_file(report, relative, lines)
        elif path.suffix == ".py":
            text = read_text(root / relative, relative)
            for offset, body in enumerate(text.split("\n")):
                for match in REGISTRY.finditer(body):
                    if not DIGEST.search(match.group(0)):
                        report.add("image-not-pinned", relative, match.group(0), "named without a digest", offset + 1)


def declared_dependencies(data):
    found = set()
    tables = [data] + [table for table in data.get("target", {}).values() if isinstance(table, dict)]
    for table in tables:
        for kind in DEPENDENCY_TABLES:
            for name, value in (table.get(kind) or {}).items():
                found.add(value["package"] if isinstance(value, dict) and isinstance(value.get("package"), str) else name)
    return found


def check_cargo(report, root, files):
    manifests, crates, locked = {}, {}, {}
    for relative in files:
        path = pathlib.PurePosixPath(relative)
        if path.name == "Cargo.toml":
            data = read_toml(root, relative)
            for key in ("patch", "replace"):
                if key in data:
                    report.add("manifest-patch", relative, key, f"[{key}] changes where crates come from")
            package = data.get("package")
            if isinstance(package, dict) and isinstance(package.get("name"), str):
                manifests.setdefault(package["name"], []).append((relative, data))
        elif path.parent.name == ".cargo" and path.name in ("config.toml", "config"):
            data = read_toml(root, relative)
            for key in CARGO_CONFIG_KEYS:
                if key in data:
                    report.add("cargo-config", relative, key, f"[{key}] changes where crates come from")
    for relative in files:
        if pathlib.PurePosixPath(relative).name != "Cargo.lock":
            continue
        data = read_toml(root, relative)
        if data.get("version") not in (3, 4):
            report.add("lock-version", relative, str(data.get("version")), "lock version is not 3 or 4")
        packages = data.get("package", [])
        if not isinstance(packages, list) or not all(isinstance(package, dict) for package in packages):
            fail(f"{relative} has no package list")
        by_name, seen = {}, set()
        for package in packages:
            name, version, source = package.get("name"), package.get("version"), package.get("source")
            if not isinstance(name, str) or not isinstance(version, str) or not isinstance(source, (str, type(None))):
                fail(f"{relative} has a package without a name or a version")
            label = f"{name} {version}"
            if (name, version, source) in seen:
                report.add("lock-duplicate", relative, label, "listed twice")
            seen.add((name, version, source))
            by_name.setdefault(name, []).append(package)
            if source is None:
                if not any(entry["package"].get("version") in (version, None) or isinstance(entry["package"].get("version"), dict) for _, entry in manifests.get(name, [])):
                    report.add("lock-member", relative, label, "no Cargo.toml declares this package and version")
                locked.setdefault(name, set()).update(str(entry).split(" ")[0] for entry in package.get("dependencies", []))
                continue
            checksum = package.get("checksum")
            if source != CRATES_IO:
                report.add("lock-source", relative, label, f"comes from {source}")
            if not isinstance(checksum, str) or not HEX64.match(checksum):
                report.add("lock-checksum", relative, label, "no SHA-256 checksum")
                continue
            known = crates.setdefault((name, version), {"checksum": checksum, "lock": relative})
            if known["checksum"] != checksum:
                report.add("lock-checksum", relative, label, f"checksum differs from {known['lock']}")
        for package in packages:
            for entry in package.get("dependencies", []):
                name, _, rest = str(entry).partition(" ")
                version, _, source = rest.partition(" ")
                matches = [
                    other
                    for other in by_name.get(name, [])
                    if (not version or other["version"] == version) and (not source or f"({other.get('source')})" == source)
                ]
                if len(matches) != 1:
                    report.add("lock-dependency", relative, f"{package['name']} {package['version']} -> {entry}", "does not name exactly one package")
    for name, entries in sorted(manifests.items()):
        for relative, data in entries:
            if name not in locked:
                report.add("lock-missing", relative, name, "no Cargo.lock lists this package")
                continue
            for dependency in sorted(declared_dependencies(data) - locked[name]):
                report.add("lock-stale", relative, f"{name} -> {dependency}", "declared in Cargo.toml but not locked")
    return crates, manifests


def check_licenses(report, root, files, crates, manifests, policy):
    licenses = policy["licenses"]
    exceptions = set(licenses["exceptions"])
    table = read_json(root, CRATE_LICENSES)
    entries = table.get("crates") if isinstance(table, dict) else None
    if not isinstance(entries, list) or not all(isinstance(entry, dict) for entry in entries):
        fail(f"{CRATE_LICENSES} has no crates list")
    known = {(entry.get("name"), entry.get("version")): entry for entry in entries}
    for (name, version), crate in sorted(crates.items()):
        entry = known.get((name, version))
        if entry is None or entry.get("checksum") != crate["checksum"]:
            report.add("license-table", CRATE_LICENSES, f"{name} {version}", "no entry with the locked checksum")
            continue
        text = entry.get("license") if isinstance(entry.get("license"), str) else ""
        judge(report, CRATE_LICENSES, f"{name} {version}", text, parse_expression(text), set(licenses["dependencies"]), exceptions)
    for name, version in sorted(key for key in known if key not in crates):
        report.add("license-table", CRATE_LICENSES, f"{name} {version}", "in no lock file")
    for name, found in sorted(manifests.items()):
        for relative, data in found:
            text = data["package"].get("license")
            if not isinstance(text, str) or not text.strip():
                report.add("license-undeclared", relative, name, "the package has no license field")
                continue
            judge(report, relative, name, text, parse_expression(text), set(licenses["project"]), exceptions)
    if not any(re.match(r"(?:LICEN[CS]E|COPYING)(?:[.-].*)?$", name) for name in files):
        report.add("license-undeclared", "LICENSE", "project", "the repository has no licence file at its root")


def check_legal_info(report, directory, policy):
    licenses = policy["licenses"]
    for name in ("manifest.csv", "host-manifest.csv"):
        path = f"{LEGAL}/{name}"
        text = read_text(directory / name, path)
        rows = list(csv.reader(io.StringIO(text)))
        if not rows or rows[0] != MANIFEST_HEADER:
            fail(f"{path} does not start with the Buildroot manifest header")
        for row in rows[1:]:
            if len(row) != len(MANIFEST_HEADER):
                fail(f"{path} has a row with {len(row)} fields")
            judge(report, path, f"{row[0]} {row[1]}".strip(), row[2], buildroot_expression(row[2]), set(licenses["buildroot"]), set(licenses["exceptions"]))


def check_disclosures(report, root, files, policy, policy_path):
    exempt = set(policy["disclosure_exempt"])
    skipped = exempt | {policy_path, CRATE_LICENSES}
    listed = {}
    for entry in policy["disclosures"]:
        listed.setdefault(entry["path"], []).append(entry["text"])
    used = set()
    for relative in files:
        if relative in skipped:
            continue
        data = read_bytes(root / relative, relative)
        if len(data) > MAX_TEXT or b"\0" in data:
            continue
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            continue
        for offset, body in enumerate(text.split("\n")):
            covered = [phrase for phrase in listed.get(relative, []) if phrase in body]
            used.update((relative, phrase) for phrase in covered)
            match = MENTION.search(body)
            if match and not covered:
                report.add("disclosure-unlisted", relative, match.group(0), "mentioned outside the listed disclosures", offset + 1)
    for relative, phrases in sorted(listed.items()):
        for phrase in phrases:
            if (relative, phrase) not in used:
                report.add("disclosure-missing", relative, phrase, "the listed disclosure is gone")
    for relative in sorted(exempt - set(files)):
        report.add("disclosure-missing", relative, "exempt file", "the exempt file is gone")


def check_files(report, files, policy):
    for relative in files:
        lowered = relative.lower()
        for suffix in policy["forbidden_suffixes"]:
            if lowered.endswith(suffix):
                report.add("forbidden-file", relative, suffix, "this kind of file stays out of the repository")


def strings(value, what):
    if not isinstance(value, list) or not all(isinstance(item, str) and item for item in value):
        fail(f"policy: {what} is not a list of strings")
    return value


def load_policy(root, relative):
    data = read_json(root, relative)
    if not isinstance(data, dict):
        fail(f"{relative} is not an object")
    unknown = sorted(set(data) - {"artifact_suffixes", "licenses", "forbidden_suffixes", "disclosures", "disclosure_exempt", "accepted"})
    if unknown:
        fail(f"{relative} has unknown keys: {', '.join(unknown)}")
    licenses = data.get("licenses")
    if not isinstance(licenses, dict) or sorted(licenses) != ["buildroot", "dependencies", "exceptions", "project"]:
        fail(f"{relative}: licenses needs buildroot, dependencies, exceptions and project")
    policy = {
        "artifact_suffixes": strings(data.get("artifact_suffixes"), "artifact_suffixes"),
        "licenses": {name: strings(value, f"licenses.{name}") for name, value in licenses.items()},
        "forbidden_suffixes": [suffix.lower() for suffix in strings(data.get("forbidden_suffixes"), "forbidden_suffixes")],
        "disclosure_exempt": strings(data.get("disclosure_exempt"), "disclosure_exempt"),
        "disclosures": [],
        "accepted": {},
    }
    for group in ("dependencies", "project", "buildroot"):
        for name in policy["licenses"][group]:
            if NON_COMMERCIAL.search(name) or NO_DERIVATIVES.search(name) or name.lower() in UNKNOWN:
                fail(f"{relative}: {name} cannot be on an allowlist")
    for entry in data.get("disclosures") if isinstance(data.get("disclosures"), list) else fail(f"{relative}: disclosures is not a list"):
        if not isinstance(entry, dict) or sorted(entry) != ["path", "reason", "text"] or not all(isinstance(value, str) and value.strip() for value in entry.values()):
            fail(f"{relative}: a disclosure needs path, text and reason")
        policy["disclosures"].append(entry)
    for entry in data.get("accepted") if isinstance(data.get("accepted"), list) else fail(f"{relative}: accepted is not a list"):
        if not isinstance(entry, dict) or not {"rule", "path", "subject", "reason"} <= set(entry) or set(entry) - {"rule", "path", "subject", "reason", "evidence", "count"}:
            fail(f"{relative}: an accepted finding needs rule, path, subject and reason")
        if not all(isinstance(entry[name], str) and entry[name].strip() for name in ("rule", "path", "subject", "reason")):
            fail(f"{relative}: an accepted finding has an empty field")
        key = (entry["rule"], entry["path"], entry["subject"])
        if entry["rule"] not in RULES or entry["rule"] in UNACCEPTABLE:
            fail(f"{relative}: {entry['rule']} cannot be accepted")
        if key in policy["accepted"]:
            fail(f"{relative}: {' | '.join(key)} is accepted twice")
        count = entry.get("count", 1)
        if type(count) is not int or count < 1 or entry.get("count") == 1:
            fail(f"{relative}: {' | '.join(key)} has a count that is not a number above 1")
        evidence = entry.get("evidence")
        if evidence is None and entry["rule"] in NEEDS_EVIDENCE:
            fail(f"{relative}: {' | '.join(key)} needs evidence of the check made elsewhere")
        if evidence is not None and not (
            isinstance(evidence, dict) and sorted(evidence) == ["path", "text"] and all(isinstance(value, str) and value.strip() for value in evidence.values())
        ):
            fail(f"{relative}: {' | '.join(key)} has evidence without path and text")
        policy["accepted"][key] = entry
    return policy


def settle(root, files, report, policy, with_legal):
    opened, accepted = [], []
    for key, finding in report.found.items():
        entry = policy["accepted"].get(key)
        record = {"rule": key[0], "path": key[1], "subject": key[2], "detail": "; ".join(finding["details"]), "lines": sorted(finding["lines"])}
        if entry is None or key[0] in UNACCEPTABLE:
            opened.append(record)
            continue
        evidence = entry.get("evidence")
        if evidence is not None:
            held = evidence["path"] in files and any(evidence["text"] in line for line in read_text(root / evidence["path"], evidence["path"]).split("\n"))
            if not held:
                opened.append(record)
                opened.append({"rule": "accepted-evidence", "path": evidence["path"], "subject": evidence["text"], "detail": f"accepted {' | '.join(key)} relies on it", "lines": []})
                continue
        times = max(len(finding["lines"]), 1)
        if times != entry.get("count", 1):
            opened.append({**record, "detail": f"{record['detail']}; occurs {times} times, the policy accepts {entry.get('count', 1)}"})
            continue
        accepted.append({**record, "reason": entry["reason"]})
    for key in policy["accepted"]:
        if key not in report.found and (with_legal or not key[1].startswith(f"{LEGAL}/")):
            opened.append({"rule": "accepted-stale", "path": key[1], "subject": key[2], "detail": f"{key[0]} no longer occurs; drop it from the policy", "lines": []})

    def order(record):
        return (record["rule"], record["path"], record["subject"])

    return sorted(opened, key=order), sorted(accepted, key=order)


def verify(root, policy_path, legal_info, use_git):
    files = listing(root, use_git)
    policy = load_policy(root, policy_path)
    report = Report()
    check_scripts(report, root, files, policy)
    crates, manifests = check_cargo(report, root, files)
    check_licenses(report, root, files, crates, manifests, policy)
    check_disclosures(report, root, files, policy, policy_path)
    check_files(report, files, policy)
    if legal_info is not None:
        check_legal_info(report, legal_info, policy)
    return settle(root, files, report, policy, legal_info is not None)


def describe(record):
    place = record["path"] + (f":{record['lines'][0]}" if record["lines"] else "")
    return f"{record['rule']} {place} {record['subject']}: {record['detail']}"


def write_atomic(output, text):
    directory = output.parent
    try:
        handle, name = tempfile.mkstemp(dir=directory, prefix=f".{output.name}.")
    except OSError as error:
        fail(f"cannot write {output}: {error}")
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as stream:
            stream.write(text)
        os.replace(name, output)
    except OSError as error:
        try:
            os.unlink(name)
        except OSError:
            pass
        fail(f"cannot write {output}: {error}")


def main(argv):
    parser = argparse.ArgumentParser(prog="check-supply-chain.py")
    parser.add_argument("--repo", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parent.parent)
    parser.add_argument("--policy", default=POLICY)
    parser.add_argument("--legal-info", type=pathlib.Path)
    parser.add_argument("--report", type=pathlib.Path)
    parser.add_argument("--no-git", action="store_true")
    parser.add_argument("--show-accepted", action="store_true")
    options = parser.parse_args(argv)
    try:
        opened, accepted = verify(options.repo.resolve(), options.policy, options.legal_info, not options.no_git)
        if options.report:
            document = {"tool": TOOL, "rules": RULES, "open": opened, "accepted": accepted}
            write_atomic(options.report, json.dumps(document, indent=1, sort_keys=True, ensure_ascii=False) + "\n")
    except Failure as error:
        print(f"check-supply-chain: {error}", file=sys.stderr)
        return 2
    for record in accepted if options.show_accepted else []:
        print(f"accepted {describe(record)} ({record['reason']})")
    for record in opened:
        print(f"FAIL {describe(record)}", file=sys.stderr)
    print(f"supply chain: {len(opened)} open, {len(accepted)} accepted")
    return 1 if opened else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
