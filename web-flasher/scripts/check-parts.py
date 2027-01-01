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
SPEC = re.compile(r"\.spec\.ts$")
VITEST = re.compile(r"\.(?:test|spec)\.[cm]?[jt]sx?$")
VITEST_LOADED = re.compile(r"""['"]vitest['"]""")
VITEST_NAMED = re.compile(r"""\bimport\s*(?:type\s*)?\{([^{}]*)\}\s*from\s*['"]vitest['"]""")
VITEST_RUNNERS = re.compile(r"\b(?:test|it|describe|suite|bench)\b")
BROWSERS = {"chromium", "firefox", "webkit"}
BUILT = {"node_modules", "dist", "dist-test"}
NAME = re.compile(r"[A-Za-z0-9_./-]+")
LOADS_TEST = re.compile(r"\b(?:import|export)\b[^'\"]*\btest\b[^'\"]*\bfrom\b")
PLAYWRIGHT = re.compile(r"playwright/test\b")
NAMED_IMPORT = re.compile(r"\bimport\s*(?:type\s*)?\{[^{}]*\}\s*from\s*['\"]@playwright/test['\"]")


def rust_tests():
    command = ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", str(CRATE)]
    packages = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)["packages"]
    targets = [target for package in packages for target in package["targets"]]
    return {target["name"] for target in targets if target["test"] and target["kind"] not in (["lib"], ["bin"])}


def browser_scripts():
    folder = WEB / "e2e"
    files = [str(path.relative_to(folder)) for path in folder.rglob("*") if path.is_file()]
    return {name for name in files if SCRIPT.search(name)}


def can_load_vitest(text):
    named = VITEST_NAMED.findall(text)
    return len(VITEST_LOADED.findall(text)) > len(named) or any(map(VITEST_RUNNERS.search, named))


def vitest_files():
    for entry in WEB.iterdir():
        if entry.name in BUILT:
            continue
        for path in [entry, *entry.rglob("*")]:
            named = VITEST.search(path.name) and entry.name != "e2e"
            if path.is_file() and (named or SCRIPT.search(path.name) and can_load_vitest(path.read_text())):
                yield str(path.relative_to(WEB))


def vitest_problems(listed):
    for name in sorted(vitest_files()):
        if not any(name.startswith(f"test/{project}/") and name.endswith(".test.ts") for project in listed):
            yield f"vitest file {name}: belongs to no project"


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
    for kind in ("rust", "page", "browser"):
        if not parts[kind]:
            yield f"{kind}: has no parts"
        for part in parts[kind]:
            if not part["tests"]:
                yield f"{kind} part {part['part']}: has no tests"


def wrong_browsers(parts):
    for part in parts:
        browsers = part.get("browsers", [])
        if not browsers or not set(browsers) <= BROWSERS:
            yield f"page part {part['part']}: needs browsers from {', '.join(sorted(BROWSERS))}"


def wrong_helpers(helpers):
    for name in helpers:
        path = WEB / "e2e" / name
        text = path.read_text() if path.is_file() else ""
        if LOADS_TEST.search(text) or len(PLAYWRIGHT.findall(text)) > len(NAMED_IMPORT.findall(text)):
            yield f"browser file {name}: listed under helpers, but it can load test"


def file_filter(names):
    return f"//web-flasher/e2e/({'|'.join(map(re.escape, names))})$/"


def jobs(parts):
    filtered = {kind: [{**part, "filter": file_filter(part["tests"])} for part in parts[kind]] for kind in ("page", "browser")}
    return {"rust": parts["rust"], "vitest": parts["vitest"], **filtered}


def main():
    parts = json.loads((WEB / "companion-parts.json").read_text())
    rust = [name for part in parts["rust"] for name in part["tests"]]
    page = [name for part in parts["page"] for name in part["tests"]]
    browser = [name for part in parts["browser"] for name in part["tests"]]
    scripts = browser_scripts()
    specs = {name for name in scripts if SPEC.search(name)}
    by_hand = [entry["file"] for entry in parts["by_hand"]]
    found = [
        *empty_parts(parts),
        *problems("Rust test", rust_tests(), rust),
        *vitest_problems(parts["vitest"]),
        *problems("page test", specs, page),
        *wrong_browsers(parts["page"]),
        *problems("browser file", scripts - specs, browser + by_hand + parts["helpers"]),
        *(f"{name}: unusual characters in the name" for name in rust + page + browser if not NAME.fullmatch(name)),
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
    print(f"check-parts: {len(rust)} Rust, {len(page)} page and {len(browser)} browser test files, each in one part")
    for entry in parts["by_hand"]:
        print(f"Not in CI: {entry['file']}. {entry['reason']}")


if __name__ == "__main__":
    main()
