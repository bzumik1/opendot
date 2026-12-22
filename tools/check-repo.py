#!/usr/bin/env python3
import argparse
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tokenize
from urllib.parse import unquote

BASELINE = "tools/check-repo-shellcheck.txt"
UPSTREAM = ("buildroot/board/cannoli/echo64/",)
MAX_BYTES = 1024 * 1024
BLOB_SUFFIXES = {
    ".7z", ".a", ".apk", ".bin", ".bz2", ".cpio", ".dtb", ".dump", ".elf", ".fit", ".flac", ".gz",
    ".img", ".itb", ".key", ".ko", ".mp3", ".o", ".p12", ".pcap", ".pcapng", ".pem", ".pfx", ".rar",
    ".so", ".squashfs", ".tar", ".tflite", ".ubi", ".ubifs", ".wav", ".xz", ".zip", ".zst",
}
IGNORED_SAMPLES = (
    "backups/x", "local/x", "out/x", "target/x", "x.img", "x.bin", "x.dump", "x.key", "x.pem",
    ".env", "boot.seed",
)
LICENSE_ALIASES = {"GPL-2.0": "GPL-2.0-only", "GPL-2.0+": "GPL-2.0-or-later"}
MAC = re.compile(
    r"(?<![0-9A-Fa-f:.-])[0-9A-Fa-f]{2}([:-])(?:[0-9A-Fa-f]{2}\1){4}[0-9A-Fa-f]{2}(?![0-9A-Fa-f:-])"
)
MAC_PLACEHOLDERS = {
    "00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff", "aa:bb:cc:dd:ee:ff", "01:00:00:00:00:01",
    "00:11:22:33:44:55", "00:11:22:33:44:66",
}
PRIVATE_IP = re.compile(
    r"(?<![\d.])(?:10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}"
    r"|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.\d{1,3}){2})(?![\d.])"
)
NETWORK_BASES = {"10.0.0.0", "172.16.0.0", "192.168.0.0", "100.64.0.0"}
PATTERNS = (
    ("private key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?![\"'])|b3BlbnNzaC1rZXktdjE[A]")),
    ("token", re.compile(
        r"gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}"
        r"|eyJ[A-Za-z0-9_-]{15,}\.[A-Za-z0-9_-]{15,}|sk-[A-Za-z0-9-]{24,}|xox[bap]-[0-9A-Za-z-]{10,}"
    )),
    ("device serial number", re.compile(r"(?<![0-9A-Za-z])G[0-9A-Z]{15}(?![0-9A-Za-z])")),
    ("home directory", re.compile(r"(?<![\w.])/(?:home|Users)/[A-Za-z0-9._-]+/")),
)
CONFLICT = re.compile(r"^(?:<{7} |>{7} |={7}$)")
SPDX = re.compile(r"SPDX-License-Identifier:\s*([A-Za-z0-9.+() -]+)")
CARGO_LICENSE = re.compile(r'^license\s*=\s*"([^"]+)"')
LICENSE_ID = re.compile(r"[A-Za-z][A-Za-z0-9.]*-[A-Za-z0-9.+-]+|\b(?:ISC|MIT|Zlib)\b")
LINK = re.compile(r"\[[^\]]*\]\(<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\)")
CODE_SPAN = re.compile(r"`[^`]*`")
HEREDOC = re.compile(r"<<(-?)\s*(?:'([^']+)'|\"([^\"]+)\"|\\?([A-Za-z_]\w*))")
SHELL_NOT_COMMENT = re.compile(r"#\s*shellcheck |#include\b|#(?:address|size)-cells\b|# CONFIG_\w+ is not set")
CONFIG_NOT_COMMENT = re.compile(r"# (?:CONFIG_|BR2_)\w+ is not set")
SHEBANG = re.compile(r"#!\s*(?:/usr)?/bin/(?:env\s+)?(\w+)")
ACTION = re.compile(r"^\s*(?:-\s+)?uses:\s*(\S+)")
PINNED = re.compile(r"\./|[\w./-]+@[0-9a-f]{40}$|docker://\S+@sha256:[0-9a-f]{64}$")


def tracked(root):
    names = subprocess.run(
        ["git", "ls-files", "-z", "-co", "--exclude-standard"],
        cwd=root, check=True, capture_output=True,
    ).stdout
    return sorted(name for name in set(os.fsdecode(names).split("\0")) if name and os.path.lexists(root / name))


def load(root, report):
    texts = {}
    for name in tracked(root):
        path = root / name
        if path.is_symlink():
            report(name, 0, "symbolic link")
            continue
        if path.suffix.lower() in BLOB_SUFFIXES:
            report(name, 0, "binary or key file type")
        size = path.stat().st_size
        if size > MAX_BYTES:
            report(name, 0, "larger than 1 MiB")
            continue
        data = path.read_bytes()
        if b"\0" in data:
            report(name, 0, "binary content")
            continue
        try:
            texts[name] = data.decode()
        except UnicodeDecodeError:
            report(name, 0, "not UTF-8")
    return texts


def check_ignore(root, report):
    for sample in IGNORED_SAMPLES:
        found = subprocess.run(["git", "check-ignore", "-q", "--no-index", sample], cwd=root, check=False)
        if found.returncode:
            report(".gitignore", 0, f"does not ignore {sample}")


def placeholder_mac(value):
    value = value.lower().replace("-", ":")
    return value in MAC_PLACEHOLDERS or value.startswith("02:00:00:")


def check_private(texts, report):
    for name, text in texts.items():
        if "\r\n" in text:
            report(name, 0, "CRLF line ends")
        for number, line in enumerate(text.split("\n"), 1):
            if CONFLICT.match(line):
                report(name, number, "merge conflict marker")
            if any(not placeholder_mac(match.group()) for match in MAC.finditer(line)):
                report(name, number, "MAC address")
            if any(match.group() not in NETWORK_BASES for match in PRIVATE_IP.finditer(line)):
                report(name, number, "private IPv4 address")
            for kind, pattern in PATTERNS:
                if pattern.search(line):
                    report(name, number, kind)


def prose(text):
    fence = None
    for number, line in enumerate(text.split("\n"), 1):
        marker = re.match(r"\s*(`{3,}|~{3,})", line)
        if fence:
            if marker and marker.group(1).startswith(fence):
                fence = None
        elif marker:
            fence = marker.group(1)
        else:
            yield number, line


def anchors(text):
    counts = {}
    result = set()
    for _, line in prose(text):
        heading = re.match(r"#{1,6}\s+(.*?)\s*#*\s*$", line)
        if not heading:
            continue
        title = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading.group(1)).replace("`", "")
        slug = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
        count = counts.get(slug, 0)
        counts[slug] = count + 1
        result.add(f"{slug}-{count}" if count else slug)
    return result


def check_links(root, texts, report):
    known = set(texts)
    folders = {parent.as_posix() for name in known for parent in Path(name).parents}
    slugs = {}
    for name, text in texts.items():
        if not name.endswith(".md") or name.startswith(UPSTREAM):
            continue
        for number, line in prose(text):
            for match in LINK.finditer(CODE_SPAN.sub("``", line)):
                url = unquote(match.group(1))
                if re.match(r"[a-z][a-z0-9+.-]*:", url):
                    continue
                path, _, anchor = url.partition("#")
                target = os.path.normpath(os.path.join(os.path.dirname(name), path)) if path else name
                if target not in known and target not in folders:
                    report(name, number, f"broken link {url}")
                elif anchor and target.endswith(".md"):
                    if target not in slugs:
                        slugs[target] = anchors(texts[target])
                    if anchor not in slugs[target]:
                        report(name, number, f"broken anchor {url}")


def c_comments(text, rust):
    position = 0
    line = 1
    raw = re.compile(r'(?:b|c)?r(#*)"')
    while position < len(text):
        char = text[position]
        if char == "\n":
            line += 1
            position += 1
            continue
        if text.startswith("//", position):
            end = text.find("\n", position)
            end = len(text) if end < 0 else end
            yield line, text[position:end]
            position = end
            continue
        if text.startswith("/*", position):
            end = text.find("*/", position + 2)
            end = len(text) if end < 0 else end + 2
            yield line, text[position:end]
            line += text.count("\n", position, end)
            position = end
            continue
        if rust and char in "bcr" and not (position and (text[position - 1].isalnum() or text[position - 1] == "_")):
            match = raw.match(text, position)
            if match:
                closing = '"' + match.group(1)
                end = text.find(closing, match.end())
                end = len(text) if end < 0 else end + len(closing)
                line += text.count("\n", position, end)
                position = end
                continue
        if char == '"':
            end = position + 1
            while end < len(text) and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            line += text.count("\n", position, end)
            position = end + 1
            continue
        if char == "'":
            match = re.compile(r"'(?:\\[^\n]{1,10}?|[^\\'\n])'").match(text, position)
            position = match.end() if match else position + 1
            continue
        position += 1


def python_comments(text):
    for token in tokenize.generate_tokens(io.StringIO(text).readline):
        if token.type == tokenize.COMMENT:
            yield token.start[0], token.string


def shell_comments(text):
    waiting = []
    for number, line in enumerate(text.split("\n"), 1):
        if waiting:
            strip, word = waiting[0]
            if (line.lstrip("\t") if strip else line) == word:
                waiting.pop(0)
            continue
        stripped = line.lstrip()
        if stripped.startswith("#"):
            if not SHELL_NOT_COMMENT.match(stripped):
                yield number, stripped
            continue
        for match in HEREDOC.finditer(line.replace("<<<", "")):
            waiting.append((bool(match.group(1)), match.group(2) or match.group(3) or match.group(4)))


def line_comments(text):
    for number, line in enumerate(text.split("\n"), 1):
        stripped = line.lstrip()
        if stripped.startswith("#") and not CONFIG_NOT_COMMENT.match(stripped):
            yield number, stripped


def interpreter(text):
    match = SHEBANG.match(text)
    return match.group(1) if match else None


def language(name, text):
    base = os.path.basename(name)
    suffix = Path(name).suffix
    if suffix == ".rs":
        return "rust"
    if suffix in {".c", ".h", ".dts", ".dtsi"}:
        return "c"
    if suffix == ".py" or interpreter(text) in {"python", "python3"}:
        return "python"
    if suffix == ".sh" or interpreter(text) in {"sh", "bash", "ash"}:
        return "shell"
    if suffix in {".yml", ".yaml", ".toml", ".mk", ".fragment", ".config"}:
        return "lines"
    if base in {"Makefile", "Containerfile", "Dockerfile", "Config.in"} or base.endswith(("_defconfig", ".Dockerfile")):
        return "lines"
    return None


def check_comments(texts, report):
    readers = {
        "rust": lambda text: c_comments(text, True),
        "c": lambda text: c_comments(text, False),
        "python": python_comments,
        "shell": shell_comments,
        "lines": line_comments,
    }
    for name, text in texts.items():
        kind = language(name, text)
        if kind is None or name.startswith(UPSTREAM):
            continue
        try:
            for number, comment in readers[kind](text):
                if "SPDX-License-Identifier:" in comment or (number == 1 and comment.startswith("#!")):
                    continue
                report(name, number, "comment in code")
        except (tokenize.TokenError, SyntaxError):
            report(name, 0, "does not parse as Python")


def license_ids(expression):
    base = re.sub(r"\bWITH\s+\S+", "", expression)
    return {LICENSE_ALIASES.get(found, found) for found in LICENSE_ID.findall(base)}


def check_licenses(texts, report):
    for name, text in texts.items():
        if name.endswith((".md", ".py")):
            continue
        manifest = os.path.basename(name) == "Cargo.toml"
        for number, line in enumerate(text.split("\n"), 1):
            match = SPDX.search(line) or (CARGO_LICENSE.match(line) if manifest else None)
            if not match:
                continue
            for license_id in sorted(license_ids(match.group(1))):
                if f"LICENSES/{license_id}.txt" not in texts:
                    report(name, number, f"no LICENSES/{license_id}.txt")


def check_workflows(texts, report):
    for name, text in texts.items():
        if not name.startswith(".github/workflows/") or not name.endswith((".yml", ".yaml")):
            continue
        for number, line in enumerate(text.split("\n"), 1):
            match = ACTION.match(line)
            if match and not PINNED.match(match.group(1)):
                report(name, number, "action not pinned to a commit")
            if re.match(r"\s*runs-on:.*-latest\b", line):
                report(name, number, "runner image not pinned")
        for key in ("permissions", "concurrency"):
            if not re.search(rf"^{key}:", text, re.M):
                report(name, 0, f"no top-level {key}")


def scripts(texts):
    for name, text in texts.items():
        if language(name, text) == "shell" and not name.startswith(UPSTREAM):
            directive = re.search(r"^# shellcheck shell=(\w+)", text, re.M)
            yield name, interpreter(text) or (directive.group(1) if directive else "bash")


def check_shell(root, texts, report):
    if not shutil.which("shellcheck"):
        report("shellcheck", 0, "is not installed")
        return
    busybox = shutil.which("busybox")
    names = []
    for name, shell in scripts(texts):
        names.append(name)
        parsers = [["bash", "-n"]] if shell == "bash" else [["sh", "-n"]]
        if busybox and shell != "bash":
            parsers.append([busybox, "ash", "-n"])
        for parser in parsers:
            if subprocess.run([*parser, name], cwd=root, check=False, capture_output=True).returncode:
                report(name, 0, f"{os.path.basename(parser[0])} cannot parse it")
    baseline = {line for line in texts.get(BASELINE, "").split("\n") if line}
    if not names:
        return
    found = subprocess.run(
        ["shellcheck", "-S", "warning", "-f", "gcc", "--", *names],
        cwd=root, check=False, capture_output=True, text=True,
    )
    if found.returncode not in {0, 1}:
        report("shellcheck", 0, f"stopped with status {found.returncode}")
    for line in found.stdout.splitlines():
        match = re.fullmatch(r"(.+?):(\d+):\d+: \w+: .* \[(SC\d+)\]", line)
        if not match:
            report("shellcheck", 0, "printed a line this check cannot read")
        elif f"{match.group(1)} {match.group(3)}" not in baseline:
            report(match.group(1), int(match.group(2)), match.group(3))


def check_rust(root, report):
    commands = (
        (".", ["cargo", "fmt", "--all", "--check"]),
        (".", ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings"]),
        ("tools/micprobe", ["cargo", "fmt", "--all", "--check"]),
        ("tools/micprobe", ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"]),
    )
    for folder, command in commands:
        if subprocess.run(command, cwd=root / folder, check=False).returncode:
            report(folder, 0, f"{' '.join(command[:2])} failed")


def main(arguments=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--shell", action="store_true")
    parser.add_argument("--rust", action="store_true")
    options = parser.parse_args(arguments)
    problems = []

    def report(name, number, kind):
        problems.append((name, number, kind))

    texts = load(options.root, report)
    check_ignore(options.root, report)
    check_private(texts, report)
    check_links(options.root, texts, report)
    check_comments(texts, report)
    check_licenses(texts, report)
    check_workflows(texts, report)
    if options.shell:
        check_shell(options.root, texts, report)
    if options.rust:
        check_rust(options.root, report)
    for name, number, kind in sorted(set(problems)):
        print(f"{name}:{number}: {kind}" if number else f"{name}: {kind}")
    print(f"{len(texts)} files, {len(set(problems))} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
