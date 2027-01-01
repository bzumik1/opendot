#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import json
import pathlib
import re
import subprocess
import sys

WEB = pathlib.Path(__file__).resolve().parents[1]
CRATE = WEB.parent / "tools/opendot-flasher/Cargo.toml"
SCRIPT = re.compile(r"\.[cm]?[jt]sx?$")
NAME = re.compile(r"[A-Za-z0-9_./-]+")
LOADS_TEST = re.compile(r"\b(?:import|export)\b[^'\"]*\btest\b[^'\"]*\bfrom\b")
PLAYWRIGHT = re.compile(r"playwright/test\b")
NAMED_IMPORT = re.compile(r"\bimport\s*(?:type\s*)?\{[^{}]*\}\s*from\s*['\"]@playwright/test['\"]")


def rust_tests():
    command = ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", str(CRATE)]
    packages = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)["packages"]
    targets = [target for package in packages for target in package["targets"]]
    return {target["name"] for target in targets if target["test"] and target["kind"] not in (["lib"], ["bin"])}


def browser_files():
    folder = WEB / "e2e"
    files = [str(path.relative_to(folder)) for path in folder.rglob("*") if path.is_file()]
    return {name for name in files if SCRIPT.search(name) and not name.endswith(".spec.ts")}


def problems(kind, real, listed):
    if not real:
        yield f"no {kind} found"
    for name in sorted(real | set(listed)):
        count = listed.count(name)
        if name not in real:
            yield f"{kind} {name}: listed, but it does not exist"
        if count == 0:
            yield f"{kind} {name}: belongs to no part"
        if count > 1:
            yield f"{kind} {name}: listed {count} times"


def empty_parts(parts):
    for kind in ("rust", "browser"):
        if not parts[kind]:
            yield f"{kind}: has no parts"
        for part in parts[kind]:
            if not part["tests"]:
                yield f"{kind} part {part['part']}: has no tests"


def wrong_helpers(helpers):
    for name in helpers:
        path = WEB / "e2e" / name
        text = path.read_text() if path.is_file() else ""
        if LOADS_TEST.search(text) or len(PLAYWRIGHT.findall(text)) > len(NAMED_IMPORT.findall(text)):
            yield f"browser file {name}: listed under helpers, but it can load test"


def file_filter(names):
    return f"//web-flasher/e2e/({'|'.join(map(re.escape, names))})$/"


def jobs(parts):
    browser = [{**part, "filter": file_filter(part["tests"])} for part in parts["browser"]]
    return {"rust": parts["rust"], "browser": browser}


def main():
    parts = json.loads((WEB / "companion-parts.json").read_text())
    rust = [name for part in parts["rust"] for name in part["tests"]]
    browser = [name for part in parts["browser"] for name in part["tests"]]
    by_hand = [entry["file"] for entry in parts["by_hand"]]
    found = [
        *empty_parts(parts),
        *problems("Rust test", rust_tests(), rust),
        *problems("browser file", browser_files(), browser + by_hand + parts["helpers"]),
        *(f"{name}: unusual characters in the name" for name in rust + browser if not NAME.fullmatch(name)),
        *wrong_helpers(parts["helpers"]),
        *(f"browser file {entry['file']}: by_hand without a reason" for entry in parts["by_hand"] if not entry.get("reason", "").strip()),
    ]
    for line in found:
        print(line)
    if found:
        sys.exit(f"check-parts: {len(found)} problem(s) in web-flasher/companion-parts.json")
    if sys.argv[1:] == ["--jobs"]:
        print(json.dumps(jobs(parts)))
        return
    print(f"check-parts: {len(rust)} Rust and {len(browser)} browser test files, each in one part")
    for entry in parts["by_hand"]:
        print(f"Not in CI: {entry['file']}. {entry['reason']}")


if __name__ == "__main__":
    main()
