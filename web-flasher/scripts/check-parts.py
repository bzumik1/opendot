#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import json
import pathlib
import re
import subprocess
import sys

WEB = pathlib.Path(__file__).resolve().parents[1]
CRATE = WEB.parent / "tools/opendot-flasher/Cargo.toml"
IMPORTS_TEST = re.compile(r"\bimport\b[^'\"]*\btest\b[^'\"]*\bfrom\b")


def rust_tests():
    command = ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", str(CRATE)]
    packages = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)["packages"]
    targets = [target for package in packages for target in package["targets"]]
    return {target["name"] for target in targets if target["test"] and target["kind"] not in (["lib"], ["bin"])}


def browser_tests():
    folder = WEB / "e2e"
    files = [path for path in folder.rglob("*") if path.is_file() and not path.name.endswith(".spec.ts")]
    return {str(path.relative_to(folder)) for path in files if IMPORTS_TEST.search(path.read_text(errors="replace"))}


def problems(kind, real, listed):
    for name in sorted(real | set(listed)):
        count = listed.count(name)
        if name not in real:
            yield f"{kind} test {name}: listed, but it does not exist"
        if count == 0:
            yield f"{kind} test {name}: belongs to no part"
        if count > 1:
            yield f"{kind} test {name}: listed {count} times"


def main():
    parts = json.loads((WEB / "companion-parts.json").read_text())
    rust = [name for part in parts["rust"] for name in part["tests"]]
    browser = [name for part in parts["browser"] for name in part["tests"]] + parts["by_hand"]
    found = [*problems("Rust", rust_tests(), rust), *problems("browser", browser_tests(), browser)]
    for line in found:
        print(line)
    if found:
        sys.exit(f"check-parts: {len(found)} problem(s) in web-flasher/companion-parts.json")
    print(f"check-parts: {len(rust)} Rust and {len(browser)} browser test files, each listed once")


if __name__ == "__main__":
    main()
