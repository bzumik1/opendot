import contextlib
import importlib.util
import io
import json
import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("check_supply_chain", pathlib.Path(__file__).with_name("check-supply-chain.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

REPO = pathlib.Path(__file__).resolve().parent.parent
INDEX = "registry+https://github.com/rust-lang/crates.io-index"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
SUM = "ab" * 32
OTHER_SUM = "cd" * 32
DIGEST = "sha256:" + "5e" * 32
REGISTRY = "ghcr" + ".io"
IMAGE = f"{REGISTRY}/example/tool"
URL = "https://example.org/files/tool.tar.gz"
WORKFLOW = ".github/workflows/build.yml"
HEADER = ",".join(f'"{name}"' for name in check.MANIFEST_HEADER) + "\n"
POLICY = {
    "artifact_suffixes": [".log", "SHA256SUMS", ".spdx.json"],
    "licenses": {
        "dependencies": ["Apache-2.0", "MIT"],
        "project": ["GPL-2.0-or-later", "MIT"],
        "buildroot": ["BSD-3-Clause", "GPL-2.0-only", "GPL-2.0-or-later", "LGPL-2.1-or-later", "Zlib"],
        "exceptions": ["LLVM-exception"],
    },
    "forbidden_suffixes": [".tflite", ".bin"],
    "disclosures": [],
    "disclosure_exempt": [],
    "accepted": [],
}


def write(root, relative, text):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def policy(**changes):
    data = json.loads(json.dumps(POLICY))
    for name, value in changes.items():
        if name in data["licenses"]:
            data["licenses"][name] = value
        else:
            data[name] = value
    return data


def run(script):
    return "      - run: |\n" + "".join(f"          {line}\n" for line in script.split("\n"))


def workflow(steps, head="on: push\npermissions:\n  contents: read\n", job=""):
    return f"{head}jobs:\n  build:\n    runs-on: ubuntu-24.04\n{job}    steps:\n{steps}"


def manifest(name, version="0.1.0", license='license = "MIT"\n', dependencies="", extra=""):
    return f'[package]\nname = "{name}"\nversion = "{version}"\n{license}\n[dependencies]\n{dependencies}{extra}'


def locked(name, version, dependencies=(), source=INDEX, checksum=SUM):
    lines = [f'[[package]]\nname = "{name}"\nversion = "{version}"\n']
    if source:
        lines.append(f'source = "{source}"\n')
    if checksum:
        lines.append(f'checksum = "{checksum}"\n')
    if dependencies:
        lines.append("dependencies = [\n" + "".join(f' "{entry}",\n' for entry in dependencies) + "]\n")
    return "".join(lines)


def local(name, version="0.1.0", dependencies=()):
    return locked(name, version, dependencies, None, None)


def lock(*packages, version=4):
    return f"version = {version}\n\n" + "\n".join(packages)


def crate(name, version, license="MIT", checksum=SUM):
    return {"checksum": checksum, "license": license, "name": name, "version": version}


def rows(*entries):
    return HEADER + "".join(",".join(f'"{field}"' for field in (name, "1.0", license, "COPYING", f"{name}-1.0.tar.gz", "https://example.org", "")) + "\n" for name, license in entries)


class Case(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = pathlib.Path(directory.name).resolve() / "repo"
        self.root.mkdir()

    def tree(self, files=None, crates=(), **changes):
        shutil.rmtree(self.root)
        self.root.mkdir()
        write(self.root, "LICENSE", "licence text\n")
        write(self.root, check.POLICY, json.dumps(policy(**changes)))
        write(self.root, check.CRATE_LICENSES, json.dumps({"crates": list(crates)}))
        for relative, text in (files or {}).items():
            write(self.root, relative, text)

    def records(self, legal=None, git=False):
        return check.verify(self.root, check.POLICY, legal, git)

    def found(self, legal=None, git=False):
        return [(record["rule"], record["path"], record["subject"]) for record in self.records(legal, git)[0]]

    def script(self, text, relative="tools/fetch.sh", **changes):
        self.tree({relative: text}, **changes)
        return self.found()

    def steps(self, text, **arguments):
        self.tree({WORKFLOW: workflow(text, **arguments)})
        return self.found()

    def cargo(self, manifest_text=None, lock_text=None, crates=None, files=None, **changes):
        tree = {
            "app/Cargo.toml": manifest("app", dependencies='dep = "1"\n') if manifest_text is None else manifest_text,
            "app/Cargo.lock": lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0")) if lock_text is None else lock_text,
        }
        tree.update(files or {})
        self.tree(tree, [crate("dep", "1.0.0")] if crates is None else crates, **changes)
        return self.found()

    def legal(self, target=(), host=()):
        directory = self.root.parent / "legal-info"
        write(directory, "manifest.csv", rows(*target))
        write(directory, "host-manifest.csv", rows(*host))
        return directory

    def main(self, *arguments):
        output, errors = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
            status = check.main(["--repo", str(self.root), "--no-git", *arguments])
        return status, output.getvalue(), errors.getvalue()


class Reader(unittest.TestCase):
    def load(self, text):
        return check.load_yaml(text, "w.yml")

    def refuse(self, text, message):
        with self.assertRaisesRegex(check.Failure, message):
            self.load(text)

    def test_block_collections(self):
        document = self.load("name: build\non:\n  push:\n    branches: [main]\njobs:\n  a:\n    steps:\n      - uses: x/y@v1\n        with:\n          path: out\n      - run: make\n")
        self.assertEqual(document, {"name": "build", "on": {"push": {"branches": ["main"]}}, "jobs": {"a": {"steps": [{"uses": "x/y@v1", "with": {"path": "out"}}, {"run": "make"}]}}})

    def test_keyword_keys_stay_strings(self):
        self.assertEqual(list(self.load("on: push\nyes: no\n")), ["on", "yes"])

    def test_sequence_at_the_indent_of_its_key(self):
        self.assertEqual(self.load("steps:\n- a\n- b\nlast: c\n"), {"steps": ["a", "b"], "last": "c"})

    def test_nested_sequences_and_empty_values(self):
        self.assertEqual(self.load("a:\n  - - b\n    - c\n  -\n    d: e\nf:\n"), {"a": [["b", "c"], {"d": "e"}], "f": None})

    def test_block_scalars(self):
        document = self.load("a: |\n  one\n\n  two\nb: >-\n  three\n  four\nc: end\n")
        self.assertEqual(document, {"a": "one\n\ntwo", "b": "three four", "c": "end"})
        self.assertEqual(document["a"].line, 2)

    def test_block_scalar_keeps_hashes_and_colons(self):
        self.assertEqual(self.load("run: |\n  echo a: b # c\n  - d\n")["run"], "echo a: b # c\n- d")

    def test_flow_collections(self):
        document = self.load("a: {b: c, 'd e': [f, \"g, h\"], i: {j: k}}\nl: []\nm: {}\n")
        self.assertEqual(document, {"a": {"b": "c", "d e": ["f", "g, h"], "i": {"j": "k"}}, "l": [], "m": {}})
        self.assertEqual(next(iter(document["a"])).line, 1)

    def test_quoted_scalars_and_comments(self):
        document = self.load("# first\na: 'it''s # not a comment' # comment\nb: \"tab\\tend\"\n\"c d\": e # comment\nf: g#h\n")
        self.assertEqual(document, {"a": "it's # not a comment", "b": "tab\tend", "c d": "e", "f": "g#h"})

    def test_lines(self):
        document = self.load("a: b\n\nc:\n  - d\n  - e: f\n")
        self.assertEqual([key.line for key in document], [1, 3])
        self.assertEqual(document["c"][0].line, 4)
        self.assertEqual(document["c"][1]["e"].line, 5)

    def test_anchors_and_aliases(self):
        document = self.load("on:\n  push:\n    paths: &paths\n      - a\n      - b\n  pull_request:\n    paths: *paths\nenv: &name value\ncopy: *name\n")
        self.assertEqual(document["on"]["pull_request"]["paths"], ["a", "b"])
        self.assertEqual(document["copy"], "value")

    def test_document_start_and_empty_document(self):
        self.assertEqual(self.load("---\na: b\n"), {"a": "b"})
        self.assertIsNone(self.load("# nothing\n\n"))

    def test_a_tab_inside_a_value_is_kept(self):
        self.assertEqual(self.load("a: b\tc\nd: |\n  e:\tf\n  -\tg\n"), {"a": "b\tc", "d": "e:\tf\n-\tg"})

    def test_refuses_what_it_does_not_read(self):
        self.refuse("a:\n\tb: c\n", "tab in the indentation")
        self.refuse("a:\n  -\tb: c\n", "tab after a dash")
        self.refuse("on:\n  -\tpull_request_target\n", "tab after a dash")
        self.refuse("a:\tb\n", "tab after a colon")
        self.refuse("steps:\t[{uses: x/y@main}]\n", "tab after a colon")
        self.refuse('"a":\tb\n', "tab after a colon")
        self.refuse("a\tb: c\n", "tab in a key")
        self.refuse("- run:\tmake\n", "tab after a colon")
        self.refuse("a: b\n  c\n", "multi-line scalar")
        self.refuse("a: &x\n  b: c\nd:\n  <<: *x\n", "repeated key '<<'")
        self.refuse("a: !!str b\n", "unsupported YAML")
        self.refuse('a: "\\x41"\n', "unsupported escape")
        self.refuse("a: 'b\n", "unterminated quoted scalar")
        self.refuse("a: b\na: c\n", "repeated key 'a'")
        self.refuse("a: b\n---\nc: d\n", "unsupported YAML")
        self.refuse("a: *missing\n", "unknown alias 'missing'")
        self.refuse("a: [b, c\n", "unsupported flow collection")
        self.refuse("a: {b: c, b: d}\n", "unsupported flow mapping")
        self.refuse("a: [b] c\n", "unsupported text after a value")
        self.refuse("a: |2\n  b\n", "unsupported block scalar header")
        self.refuse("  a: b\n", "unexpected indentation")
        self.refuse("a: b\n  c: d\n", "multi-line scalar")
        self.refuse("a:\n  b: c\n d: e\n", "unexpected indentation")
        self.refuse("just a scalar\n", "unsupported YAML")

    def test_error_names_the_line(self):
        self.refuse("a: b\nc: !tag d\n", "^w.yml:2: ")


class Actions(Case):
    def test_pinned_workflow_is_clean(self):
        self.assertEqual(self.steps(f"      - uses: actions/checkout@{COMMIT}\n      - uses: ./.github/actions/local\n      - run: make test\n"), [])

    def test_tag_branch_and_short_commit(self):
        found = self.steps(f"      - uses: actions/checkout@v6\n      - uses: actions/cache@main\n      - uses: actions/setup-node@{COMMIT[:12]}\n      - uses: actions/setup-go\n")
        self.assertEqual(
            found,
            [("action-not-pinned", WORKFLOW, subject) for subject in ("actions/cache@main", "actions/checkout@v6", "actions/setup-go", f"actions/setup-node@{COMMIT[:12]}")],
        )

    def test_quoted_and_flow_style_uses(self):
        found = self.steps("      - uses: \"actions/checkout@v6\"\n      - {uses: 'actions/cache@v5', with: {path: target}}\n")
        self.assertEqual(found, [("action-not-pinned", WORKFLOW, "actions/cache@v5"), ("action-not-pinned", WORKFLOW, "actions/checkout@v6")])

    def test_action_in_a_subdirectory(self):
        self.assertEqual(self.steps(f"      - uses: github/codeql-action/init@{COMMIT}\n"), [])
        self.assertEqual(self.steps("      - uses: github/codeql-action/init@v4\n"), [("action-not-pinned", WORKFLOW, "github/codeql-action/init@v4")])

    def test_finding_carries_the_line(self):
        self.tree({WORKFLOW: workflow("      - uses: actions/checkout@v6\n")})
        self.assertEqual(self.records()[0][0]["lines"], [8])

    def test_same_action_twice_is_one_finding(self):
        self.tree({WORKFLOW: workflow("      - uses: actions/checkout@v6\n      - run: true\n      - uses: actions/checkout@v6\n")})
        opened = self.records()[0]
        self.assertEqual(len(opened), 1)
        self.assertEqual(opened[0]["lines"], [8, 10])

    def test_reusable_workflow(self):
        text = "on: push\npermissions:\n  contents: read\njobs:\n  call:\n    uses: example/shared/.github/workflows/build.yml@main\n"
        self.tree({WORKFLOW: text})
        self.assertEqual(self.found(), [("action-not-pinned", WORKFLOW, "example/shared/.github/workflows/build.yml@main")])
        self.tree({WORKFLOW: text.replace("@main", f"@{COMMIT}")})
        self.assertEqual(self.found(), [])

    def test_container_action(self):
        self.assertEqual(self.steps("      - uses: docker://alpine:3.22\n"), [("image-not-pinned", WORKFLOW, "docker://alpine:3.22")])
        self.assertEqual(self.steps(f"      - uses: docker://alpine@{DIGEST}\n"), [])

    def test_steps_that_are_no_list_stop_the_check(self):
        for steps in ("      first:\n        uses: evil/action@main\n", "      uses: evil/action@main\n"):
            self.tree({WORKFLOW: workflow(steps)})
            with self.assertRaisesRegex(check.Failure, "has steps that are not a list"):
                self.found()
        self.tree({WORKFLOW: workflow("").replace("    steps:\n", "    steps: evil/action@main\n")})
        with self.assertRaisesRegex(check.Failure, "has steps that are not a list"):
            self.found()

    def test_a_job_without_steps_is_read(self):
        text = workflow("").replace("    steps:\n", f"    uses: owner/repo/.github/workflows/build.yml@{COMMIT}\n")
        self.assertNotIn("steps", text)
        self.tree({WORKFLOW: text})
        self.assertEqual(self.found(), [])

    def test_an_action_whose_runs_is_no_mapping_stops_the_check(self):
        self.tree({".github/actions/local/action.yml": "name: local\nruns: composite\n"})
        with self.assertRaisesRegex(check.Failure, "runs is not a mapping"):
            self.found()
        self.tree({".github/actions/local/action.yml": "name: local\nruns:\n  using: composite\n  steps:\n    first:\n      uses: evil/action@main\n"})
        with self.assertRaisesRegex(check.Failure, "has steps that are not a list"):
            self.found()

    def test_composite_action(self):
        text = "name: local\nruns:\n  using: composite\n  steps:\n    - uses: actions/cache@v5\n    - run: cargo build\n      shell: sh\n"
        self.tree({".github/actions/local/action.yml": text})
        self.assertEqual(
            self.found(),
            [("action-not-pinned", ".github/actions/local/action.yml", "actions/cache@v5"), ("cargo-not-locked", ".github/actions/local/action.yml", "cargo build")],
        )

    def test_other_yaml_is_not_a_workflow(self):
        self.tree({"docs/example.yml": "a: !tag b\n", ".github/dependabot.yml": "version: 2\n"})
        self.assertEqual(self.found(), [])

    def test_workflow_that_cannot_be_read_fails(self):
        for text in ("jobs:\n  a:\n    steps:\n      - uses: !x actions/checkout@v6\n", "on: push\n", "- a\n", "on: push\njobs:\n  a: text\n", "on: push\njobs:\n  a:\n    steps:\n      - text\n"):
            self.tree({WORKFLOW: text})
            with self.assertRaises(check.Failure):
                self.found()


class Permissions(Case):
    def test_missing_everywhere(self):
        self.assertEqual(self.steps("      - run: true\n", head="on: push\n"), [("workflow-permissions", WORKFLOW, "job build: not set")])

    def test_job_level_is_enough(self):
        self.assertEqual(self.steps("      - run: true\n", head="on: push\n", job="    permissions:\n      contents: read\n"), [])

    def test_empty_is_least_privilege(self):
        self.assertEqual(self.steps("      - run: true\n", head="on: push\npermissions: {}\n"), [])

    def test_shorthand(self):
        self.assertEqual(self.steps("      - run: true\n", head="on: push\npermissions: write-all\n"), [("workflow-permissions", WORKFLOW, "workflow: write-all")])
        self.assertEqual(self.steps("      - run: true\n", head="on: push\npermissions: read-all\n"), [("workflow-permissions", WORKFLOW, "workflow: read-all")])

    def test_write_scope(self):
        found = self.steps("      - run: true\n", head="on: push\npermissions:\n  contents: write\n  packages: read\n  id-token: none\n")
        self.assertEqual(found, [("workflow-permissions", WORKFLOW, "workflow: contents: write")])

    def test_job_write_scope_under_a_read_only_workflow(self):
        found = self.steps("      - run: true\n", job="    permissions:\n      id-token: write\n")
        self.assertEqual(found, [("workflow-permissions", WORKFLOW, "job build: id-token: write")])

    def test_flow_style(self):
        found = self.steps("      - run: true\n", head="on: push\npermissions: {contents: write, actions: read}\n")
        self.assertEqual(found, [("workflow-permissions", WORKFLOW, "workflow: contents: write")])

    def test_not_a_mapping(self):
        self.assertEqual(self.steps("      - run: true\n", head="on: push\npermissions: [contents]\n"), [("workflow-permissions", WORKFLOW, "workflow: unreadable")])


class Triggers(Case):
    def test_safe_triggers(self):
        for head in ("on: push\n", "on: [push, pull_request]\n", "on:\n  pull_request:\n  workflow_dispatch:\n  schedule:\n    - cron: '0 3 * * 1'\n"):
            self.assertEqual(self.steps("      - run: true\n", head=head + "permissions:\n  contents: read\n"), [])

    def test_triggers_that_hand_over_secrets(self):
        permissions = "permissions:\n  contents: read\n"
        self.assertEqual(self.steps("      - run: true\n", head="on: pull_request_target\n" + permissions), [("workflow-trigger", WORKFLOW, "pull_request_target")])
        self.assertEqual(self.steps("      - run: true\n", head="on: [push, pull_request_target]\n" + permissions), [("workflow-trigger", WORKFLOW, "pull_request_target")])
        self.assertEqual(self.steps("      - run: true\n", head="on:\n  workflow_run:\n    workflows: [build]\n" + permissions), [("workflow-trigger", WORKFLOW, "workflow_run")])


class Uploads(Case):
    def upload(self, settings, action=f"actions/upload-artifact@{COMMIT}"):
        return self.steps(f"      - uses: {action}\n{settings}")

    def test_allowed_files(self):
        self.assertEqual(self.upload("        with:\n          name: reports\n          path: |\n            out/build.log\n            out/SHA256SUMS\n            out/opendot.spdx.json\n"), [])
        self.assertEqual(self.upload("        with:\n          path: out/build.log\n"), [])

    def test_binary(self):
        self.assertEqual(self.upload("        with:\n          path: out/u-boot.bin\n"), [("artifact-upload", WORKFLOW, "out/u-boot.bin")])

    def test_each_path_is_judged(self):
        self.tree({WORKFLOW: workflow(f"      - uses: actions/upload-artifact@{COMMIT}\n        with:\n          path: |\n            out/build.log\n            out/system.sqfs\n            out/\n            !out/private.log\n")})
        opened = self.records()[0]
        self.assertEqual([(record["subject"], record["lines"]) for record in opened], [("out/", [13]), ("out/system.sqfs", [12])])

    def test_no_path(self):
        self.assertEqual(self.upload("        with:\n          name: x\n"), [("artifact-upload", WORKFLOW, "no path")])
        self.assertEqual(self.upload(""), [("artifact-upload", WORKFLOW, "no path")])

    def test_tagged_upload_is_judged_too(self):
        found = self.upload("        with:\n          path: out/image.img\n", "actions/upload-artifact@v7")
        self.assertEqual(found, [("action-not-pinned", WORKFLOW, "actions/upload-artifact@v7"), ("artifact-upload", WORKFLOW, "out/image.img")])

    def test_other_publishing_actions(self):
        for action in ("softprops/action-gh-release", "actions/deploy-pages", "example/publish-crate", "actions/attest-build-provenance"):
            self.assertEqual(self.upload("", f"{action}@{COMMIT}"), [("artifact-upload", WORKFLOW, action)])

    def test_release_command(self):
        self.assertEqual(self.steps(run("gh release upload v1 out/system.sqfs")), [("artifact-upload", WORKFLOW, "gh release upload")])
        self.assertEqual(self.script("gh release create v1 --notes x\n"), [("artifact-upload", "tools/fetch.sh", "gh release create")])
        self.assertEqual(self.script("gh release view v1\n"), [])


class Images(Case):
    def test_services_that_are_no_mapping_stop_the_check(self):
        self.tree({WORKFLOW: workflow("      - run: true\n", job="    services:\n      - image: postgres:17\n")})
        with self.assertRaisesRegex(check.Failure, "the services of job build are not a mapping"):
            self.found()

    def test_job_container_and_services(self):
        job = f"    container: ubuntu:24.04\n    services:\n      db:\n        image: postgres:17\n      cache:\n        image: redis@{DIGEST}\n"
        self.assertEqual(self.steps("      - run: true\n", job=job), [("image-not-pinned", WORKFLOW, "postgres:17"), ("image-not-pinned", WORKFLOW, "ubuntu:24.04")])
        self.assertEqual(self.steps("      - run: true\n", job=f"    container:\n      image: ubuntu@{DIGEST}\n"), [])
        self.assertEqual(self.steps("      - run: true\n", job="    container:\n      image: ubuntu:latest\n"), [("image-not-pinned", WORKFLOW, "ubuntu:latest")])

    def test_pull(self):
        self.assertEqual(self.script("docker pull ubuntu:24.04\n"), [("image-not-pinned", "tools/fetch.sh", "ubuntu:24.04")])
        self.assertEqual(self.script("podman pull --platform linux/arm64 alpine\n"), [("image-not-pinned", "tools/fetch.sh", "alpine")])
        self.assertEqual(self.script(f"docker pull ubuntu@{DIGEST}\n"), [])

    def test_pull_of_a_variable(self):
        self.assertEqual(self.script(f'image=ubuntu@{DIGEST}\ndocker pull "$image"\n'), [])
        self.assertEqual(self.script('image=ubuntu:24.04\ndocker pull "$image"\n'), [("image-not-pinned", "tools/fetch.sh", "$image")])
        self.assertEqual(self.script(f'image=ubuntu@{DIGEST}\nimage=ubuntu:24.04\ndocker pull "${{image}}"\n'), [("image-not-pinned", "tools/fetch.sh", "${image}")])
        self.assertEqual(self.script('docker pull "$1"\n'), [("image-not-pinned", "tools/fetch.sh", "$1")])
        self.assertEqual(self.script('docker pull "$(tool --print-image)"\n'), [("image-not-pinned", "tools/fetch.sh", "$(tool --print-image)")])

    def test_registry_reference(self):
        self.assertEqual(self.script(f"docker run --rm {IMAGE}:1.2 true\n"), [("image-not-pinned", "tools/fetch.sh", f"{IMAGE}:1.2")])
        self.assertEqual(self.script(f"image={IMAGE}\n"), [("image-not-pinned", "tools/fetch.sh", IMAGE)])
        self.assertEqual(self.script(f"docker run --rm {IMAGE}:1.2@{DIGEST} true\n"), [])
        self.assertEqual(self.script(f"docker run --rm {IMAGE}@{DIGEST[:-4]} true\n"), [("image-not-pinned", "tools/fetch.sh", f"{IMAGE}@{DIGEST[:-4]}")])

    def test_registry_reference_in_python(self):
        self.assertEqual(self.script(f'IMAGE = "{IMAGE}:1.2"\n', "tools/lab.py"), [("image-not-pinned", "tools/lab.py", f"{IMAGE}:1.2")])
        self.assertEqual(self.script(f'IMAGE = "{IMAGE}@{DIGEST}"\nimport subprocess\nsubprocess.run(["curl", "{URL}"])\n', "tools/lab.py"), [])

    def test_container_file(self):
        text = f"FROM debian:trixie-slim AS base\nFROM base AS build\nFROM --platform=linux/arm64 alpine@{DIGEST}\nFROM scratch\nFROM ubuntu\n"
        for name in ("Containerfile", "tools/ci.Dockerfile", "Dockerfile.dev", "x/Containerfile"):
            self.assertEqual(self.script(text, name), [("image-not-pinned", name, "debian:trixie-slim"), ("image-not-pinned", name, "ubuntu")])

    def test_stage_name_only_counts_after_its_stage(self):
        self.assertEqual(self.script(f"FROM base\nFROM alpine@{DIGEST} AS base\n", "Containerfile"), [("image-not-pinned", "Containerfile", "base")])

    def test_container_file_downloads(self):
        self.assertEqual(self.script(f"FROM scratch\nADD {URL} /tool.tar.gz\n", "Containerfile"), [("download-unverified", "Containerfile", URL)])
        self.assertEqual(self.script(f"FROM scratch\nADD --checksum={DIGEST} {URL} /tool.tar.gz\nADD local.tar /\n", "Containerfile"), [])
        self.assertEqual(self.script(f"FROM scratch\nRUN apt-get update && \\\n    curl -fsSLo /t {URL} && \\\n    tar -xf /t\n", "Containerfile"), [("download-unverified", "Containerfile", URL)])
        self.assertEqual(self.script(f'FROM scratch\nRUN curl -fsSLo /t {URL} && \\\n    echo "{SUM}  /t" | sha256sum -c -\n', "Containerfile"), [])


class Downloads(Case):
    def test_checked_download(self):
        for check_line in (
            f'echo "{SUM}  tool.tar.gz" | sha256sum -c -',
            f'echo "{SUM}  tool.tar.gz" | sha256sum --check --status',
            f'[ "$(sha256sum <tool.tar.gz | cut -d" " -f1)" = "{SUM}" ] || exit 1',
            f'echo "{SUM}  tool.tar.gz" | shasum -a 256 -c',
            f'test "$(openssl dgst -sha256 -r tool.tar.gz | cut -c1-64)" = "{SUM}"',
            f'actual=$(sha256sum tool.tar.gz | cut -d" " -f1)\necho ok\n[ "$actual" = "{SUM}" ] || exit 1',
            f'local sum="$(sha512sum ./tool.tar.gz)"\ntest "${{sum}}" = "{SUM}"',
        ):
            self.assertEqual(self.script(f"curl -fsSLo tool.tar.gz {URL}\n{check_line}\n"), [], check_line)

    def test_the_check_names_the_downloaded_file(self):
        for fetch, name in (
            (f"curl -fsSL -o out/tool.tar.gz {URL}", "out/tool.tar.gz"),
            (f"curl -fsSL --output=out/tool.tar.gz {URL}", "tool.tar.gz"),
            (f'curl -fsSL -o "${{out}}" {URL}', "$out"),
            (f'curl -fsSL -o "$3" {URL}', "${3}"),
            (f"curl -fsSLO {URL}", "tool.tar.gz"),
            (f"curl -fsS --remote-name {URL}", "tool.tar.gz"),
            (f"wget -q {URL}", "tool.tar.gz"),
            (f"wget -qO archive {URL}", "archive"),
            (f"wget --output-document=archive {URL}", "./archive"),
            (f"curl -fsSL {URL} >archive", "archive"),
            (f'curl -fsSL {URL} > "$work/archive" 2>/dev/null', "$work/archive"),
            (f"wget -qO- {URL} >>archive", "archive"),
        ):
            self.assertEqual(self.script(f'{fetch}\necho "{SUM}  {name}" | sha256sum -c -\n'), [], fetch)
            self.assertEqual(self.script(f'{fetch}\necho "{SUM}  other" | sha256sum -c -\n'), [("download-unverified", "tools/fetch.sh", URL)], fetch)

    def test_a_check_of_another_file_is_no_check(self):
        other = "https://example.org/files/other.tar.gz"
        self.assertEqual(self.script(f'curl -fsSLo a {URL}\ncurl -fsSLo b {other}\necho "{SUM}  b" | sha256sum -c -\n'), [("download-unverified", "tools/fetch.sh", URL)])
        for check_line in (
            "sha512sum -c tool.sums",
            "sha256sum my-c tool.tar.gz",
            f'echo "{SUM}  tool.tar.gz.sig" | sha256sum -c -',
            f'echo "{SUM}  xtool.tar.gz" | sha256sum -c -',
            f'echo "{SUM}  $tool.tar.gz" | sha256sum -c -',
            f'actual=$(sha256sum tool.tar.gz)\n[ "$actual2" = "{SUM}" ]',
            f'actual=$(sha256sum other)\n[ "$actual" = "{SUM}" ]',
        ):
            self.assertEqual(self.script(f"curl -fsSLo tool.tar.gz {URL}\n{check_line}\n"), [("download-unverified", "tools/fetch.sh", URL)], check_line)
        self.assertEqual(self.script(f'curl -fsSLo "$3" {URL}\necho "{SUM}  $30" | sha256sum -c -\n'), [("download-unverified", "tools/fetch.sh", URL)])

    def test_a_download_to_a_pipe_is_checked_in_its_own_line(self):
        self.assertEqual(self.script(f'[ "$(curl -fsSL {URL} | sha256sum | cut -c1-64)" = "{SUM}" ]\n'), [])
        self.assertEqual(self.script(f'curl -fsSL {URL} | tar -xz\necho "{SUM}  tool" | sha256sum -c -\n'), [("download-unverified", "tools/fetch.sh", URL)])

    def test_a_printed_or_logged_hash_is_no_check(self):
        for check_line in (
            'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\necho "tool sha256 = $sum"',
            'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\nprintf "%s = %s\\n" tool "$sum"',
            "sha256sum tool.tar.gz | tee -a build.log | grep -q .",
            'echo "sha256 = $(sha256sum tool.tar.gz)"',
            "sha256sum tool.tar.gz >sums\nsh -c 'cat sums'",
            "kind=sha256sum\nsha256sum tool.tar.gz",
            f'curl -fsSL {URL} | sha256sum | tee sums; echo "sum = ok"',
            '[ "$CI" = true ] && sha256sum tool.tar.gz',
            'if test "$V" = 1; then sha256sum tool.tar.gz; fi',
            'sha256sum tool.tar.gz | grep -Eo "^[0-9a-f]+$" >tool.sum',
            'sha256sum tool.tar.gz >tool.sum; grep -q "$CI" settings',
            'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\n[ "$CI" = true ] && echo "$sum"',
            f'test "$MODE" = fast && curl -fsSL {URL} | sha256sum',
        ):
            self.assertEqual(self.script(f"curl -fsSLo tool.tar.gz {URL}\n{check_line}\n")[:1], [("download-unverified", "tools/fetch.sh", URL)], check_line)

    def test_a_hash_is_compared_in_a_test_or_by_a_tool(self):
        for check_line in (
            f'sha256sum tool.tar.gz | grep -q "^{SUM} "',
            'sha256sum tool.tar.gz | grep -qF "$expected"',
            'sha256sum tool.tar.gz | cut -d" " -f1 | cmp - expected.sum',
            'diff <(sha256sum tool.tar.gz) expected.sum',
            f'if [[ $(sha256sum tool.tar.gz) != "{SUM}  tool.tar.gz" ]]; then exit 1; fi',
            f'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\nif ! test "$sum" == "{SUM}"; then exit 1; fi',
            f'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\necho "$sum" | grep -q {SUM}',
            f'[ "$CI" = true ] && sha256sum tool.tar.gz | grep -q {SUM}',
            'sum=$(sha256sum tool.tar.gz | cut -d" " -f1)\n[ -n "$CI" ] && [ "${sum}" != "$expected" ] && exit 1',
            'grep -q "$(sha256sum tool.tar.gz | cut -d" " -f1)" sums',
            f'test "$MODE" = fast && curl -fsSL {URL} | sha256sum | grep -q "$expected"',
        ):
            self.assertEqual(self.script(f"curl -fsSLo tool.tar.gz {URL}\n{check_line}\n"), [], check_line)

    def test_check_on_the_same_line(self):
        self.assertEqual(self.script(f'curl -fsSLo t {URL} && echo "{SUM}  t" | sha256sum -c -\n'), [])

    def test_unchecked_download(self):
        for line in (f"curl -fsSLo tool.tar.gz {URL}", f"wget -q {URL}", f"  sudo curl -O {URL}", f"if ! curl -fsSL {URL} -o t; then exit 1; fi", f"data=$(curl -fsSL {URL})", f"curl -fsSL {URL} | tar -xz"):
            self.assertEqual(self.script(line + "\n"), [("download-unverified", "tools/fetch.sh", URL)], line)

    def test_hash_that_is_only_printed_is_no_check(self):
        self.assertEqual(self.script(f"curl -fsSLo t {URL}\nsha256sum t\nmd5sum -c t.md5\n"), [("download-unverified", "tools/fetch.sh", URL)])

    def test_check_before_the_download_is_no_check(self):
        self.assertEqual(self.script(f'echo "{SUM}  t" | sha256sum -c -\ncurl -fsSLo t {URL}\n'), [("download-unverified", "tools/fetch.sh", URL)])

    def test_continuation_lines(self):
        self.tree({"tools/fetch.sh": f"set -eu\ncurl -fsSL \\\n  -o tool.tar.gz \\\n  {URL}\n"})
        opened = self.records()[0]
        self.assertEqual([(record["subject"], record["lines"]) for record in opened], [(URL, [2])])

    def test_piped_into_an_interpreter(self):
        for tail in ("| sh", "| sudo bash -s -- -y", "|python3 -", "| sh && echo done"):
            self.assertEqual(self.script(f"curl -fsSL {URL} {tail}\necho x | sha256sum -c\n"), [("download-piped", "tools/fetch.sh", URL)], tail)

    def test_words_that_are_not_commands(self):
        self.assertEqual(self.script(f'# curl -O {URL}\necho "run curl -O {URL} yourself"\nlibcurl_version=8\ncommand -v curl >/dev/null\n'), [])

    def test_variable_url(self):
        self.assertEqual(self.script('curl -fsSLo "$out" "$url"\n'), [("download-unverified", "tools/fetch.sh", "$url")])
        self.assertEqual(self.script('command curl -fsSL "$url" >"$out" 2>/dev/null\n'), [("download-unverified", "tools/fetch.sh", "$url")])

    def test_quoted_separators_stay_in_the_command(self):
        self.assertEqual(self.script(f'curl -H "Accept: a;b|c" -H \'d && e\' -H "f \\" ; g" {URL}\n'), [("download-unverified", "tools/fetch.sh", URL)])
        self.assertEqual(self.script(f'curl -fsSL "{URL}" | sh\n'), [("download-piped", "tools/fetch.sh", URL)])

    def test_workflow_steps_share_one_job(self):
        steps = run(f"curl -fsSLo t {URL}") + run(f'echo "{SUM}  t" | sha256sum -c -')
        self.assertEqual(self.steps(steps), [])
        self.assertEqual(self.steps(run(f"curl -fsSLo t {URL}")), [("download-unverified", WORKFLOW, URL)])

    def test_workflow_jobs_do_not_share_a_check(self):
        text = workflow(run(f"curl -fsSLo t {URL}")) + "  other:\n    runs-on: ubuntu-24.04\n    steps:\n" + run(f'echo "{SUM}  t" | sha256sum -c -')
        self.tree({WORKFLOW: text})
        self.assertEqual(self.found(), [("download-unverified", WORKFLOW, URL)])

    def test_workflow_line(self):
        self.tree({WORKFLOW: workflow(run(f"set -eu\ncurl -fsSLo t {URL}"))})
        self.assertEqual(self.records()[0][0]["lines"], [10])

    def test_kinds_of_script(self):
        for relative, text in (
            ("Makefile", f"fetch:\n\tcurl -fsSLo t {URL}\n"),
            ("package/tool/tool.mk", f"define FETCH\n\twget {URL}\nendef\n"),
            ("tools/fetch", f"#!/bin/sh\ncurl -fsSLo t {URL}\n"),
            ("tools/fetch-env", f"#!/usr/bin/env bash\ncurl -fsSLo t {URL}\n"),
        ):
            self.setUp()
            self.assertEqual(self.script(text, relative), [("download-unverified", relative, URL)], relative)

    def test_files_that_are_not_scripts(self):
        self.tree({"docs/fetch.md": f"curl -fsSLo t {URL}\n", "tools/fetch.txt": f"curl -fsSLo t {URL}\n", "tools/fetch.pl": f"#!/usr/bin/perl\ncurl -fsSLo t {URL}\n"})
        self.assertEqual(self.found(), [])


class Clones(Case):
    def test_unchecked_clone(self):
        for line in ("git clone https://example.org/tool.git src", "git clone --depth 1 -b v1 https://example.org/tool.git src", "git -C work clone git@example.org:tool.git", "git clone ssh://example.org/tool.git"):
            found = self.script(line + "\n")
            self.assertEqual([(rule, path) for rule, path, _ in found], [("clone-unpinned", "tools/fetch.sh")], line)

    def test_checked_clone(self):
        self.assertEqual(self.script(f"git clone https://example.org/tool.git src\ngit -C src checkout --detach {COMMIT}\n"), [])
        self.assertEqual(self.script(f'git clone https://example.org/tool.git src\n[ "$(git -C src rev-parse HEAD)" = "{COMMIT}" ] || exit 1\n'), [])

    def test_the_check_names_the_cloned_directory(self):
        remote, other = "https://example.org/tool.git", "https://example.org/other.git"
        check_line = f'[ "$(git -C b rev-parse HEAD)" = "{COMMIT}" ] || exit 1'
        self.assertEqual(self.script(f"git clone {remote} a\ngit clone {other} b\n{check_line}\n"), [("clone-unpinned", "tools/fetch.sh", remote)])
        self.assertEqual(self.script(f"git clone {remote}\ngit -C tool checkout {COMMIT}\n"), [])
        self.assertEqual(self.script(f"git clone --depth 1 --branch v1 {remote} \"$src\"\ncd \"${{src}}\"\ngit checkout {COMMIT}\n"), [])
        self.assertEqual(self.script(f"git clone {remote} src && (cd src && git checkout -q {COMMIT})\n"), [])
        self.assertEqual(self.script(f"git clone {remote} src\ngit checkout {COMMIT}\n"), [("clone-unpinned", "tools/fetch.sh", remote)])
        self.assertEqual(self.script(f"git clone {remote} src\ncd srcs\ngit checkout {COMMIT}\n"), [("clone-unpinned", "tools/fetch.sh", remote)])
        self.assertEqual(self.script(f'remote={remote}\ngit clone "$remote" "$out/src"\ngit -C "$out/src" checkout {COMMIT}\n'), [])

    def test_the_check_runs_in_the_cloned_directory(self):
        remote, other = "https://example.org/tool.git", "https://example.org/other.git"
        first = ("clone-unpinned", "tools/fetch.sh", remote)
        self.assertEqual(self.script(f"git clone {remote} a\ncd a\nmake\ncd ..\ngit clone {other} b\ncd b\ngit checkout {COMMIT}\n"), [first])
        self.assertEqual(self.script(f"git clone {remote} a\nmake -C a\ngit clone {other} b\ngit -C b checkout {COMMIT}\n"), [first])
        self.assertEqual(self.script(f'git clone {remote} a\ncd a\n[ "$(git -C /other rev-parse HEAD)" = "{COMMIT}" ]\n'), [first])
        self.assertEqual(self.script(f"git clone {remote} a\npushd a\npopd\ngit checkout {COMMIT}\n"), [first])
        self.assertEqual(self.script(f"git clone {remote} a\ncd a\ncd\ngit checkout {COMMIT}\n"), [first])
        self.assertEqual(self.script(f"git clone {remote} a\n(cd b && git checkout {COMMIT})\n"), [first])
        self.assertEqual(self.script(f'git clone {remote} a\ncd a\necho "head = $(git rev-parse HEAD)"\n'), [first])
        self.assertEqual(self.script(f'git clone {remote} a\n[ "$CI" = true ] && git -C a rev-parse HEAD\n'), [first])
        self.assertEqual(self.script(f'git clone {remote} a\ncd a\nif [ "$V" = 1 ]; then git rev-parse HEAD; fi\n'), [first])
        self.assertEqual(self.script(f'git clone {remote} a\ngit -C a log -1 && [ "$(git -C b rev-parse HEAD)" = "$PIN" ]\n'), [first])
        self.assertEqual(self.script(f"git clone {remote} a\ngit -C a status && git -C b checkout {COMMIT}\n"), [first])
        self.assertEqual(self.script(f'git clone {remote} a\ngit -C b log -1 && [ "$(git -C a rev-parse HEAD)" = "$PIN" ]\n'), [])
        self.assertEqual(self.script(f"git clone {remote} a\ngit -C b status && git -C a checkout {COMMIT}\n"), [])
        self.assertEqual(self.script(f"git clone {remote} a\ncd a\nmake\ngit checkout {COMMIT} && cd ..\n"), [])
        self.assertEqual(self.script(f"git clone {remote} a\npushd a\ngit checkout {COMMIT}\npopd\n"), [])
        self.assertEqual(self.script(f'git clone {remote} a\n[ "$(git --git-dir=a/.git rev-parse HEAD)" = "{COMMIT}" ]\n'), [])
        self.assertEqual(self.script(f'git clone {remote} a\ncd a\ngit rev-parse HEAD | grep -q "$PIN"\n'), [])

    def test_branch_checkout_is_no_check(self):
        self.assertEqual(self.script("git clone https://example.org/tool.git src\ngit -C src checkout v1.2\ngit -C src rev-parse HEAD\n"), [("clone-unpinned", "tools/fetch.sh", "https://example.org/tool.git")])

    def test_local_clone(self):
        self.assertEqual(self.script('git clone /work/src "$out/copy"\ngit clone --shared ../src copy\n'), [])

    def test_variable_remote(self):
        self.assertEqual(self.script('remote=https://example.org/tool.git\ngit clone "$remote" src\n'), [("clone-unpinned", "tools/fetch.sh", "https://example.org/tool.git")])
        self.assertEqual(self.script('remote=/work/src\ngit clone "$remote" src\n'), [])


class Installs(Case):
    def test_pip(self):
        self.assertEqual(self.script("pip install aioesphomeapi==46.35.1\n"), [("pip-unhashed", "tools/fetch.sh", "aioesphomeapi==46.35.1")])
        self.assertEqual(self.script("python3 -m pip install --quiet numpy b==1\n"), [("pip-unhashed", "tools/fetch.sh", "b==1 numpy")])
        self.assertEqual(self.script("uv pip install -r requirements.txt\n"), [("pip-unhashed", "tools/fetch.sh", "pip install")])
        self.assertEqual(self.script(".venv/bin/pip install x\n"), [])
        self.assertEqual(self.script("pip3 install --require-hashes -r requirements.txt\npip download x\npip --version\n"), [])

    def test_cargo(self):
        for command in ("build --release", "test", "clippy -- -D warnings", "install cargo-deny", "fetch", "metadata --format-version 1"):
            self.assertEqual(self.script(f"cargo {command}\n"), [("cargo-not-locked", "tools/fetch.sh", f"cargo {command.split()[0]}")], command)
        self.assertEqual(self.script("cargo build --locked\ncargo test --frozen -- --nocapture\ncargo fetch --offline\nmise exec rust@1.100.0 -- cargo clippy --locked\ncargo +1.100.0 build --locked\n"), [])
        self.assertEqual(self.script("mise exec rust@1.100.0 -- cargo clippy\nCARGO_BUILD_JOBS=4 cargo +1.100.0 doc\n"), [("cargo-not-locked", "tools/fetch.sh", "cargo clippy"), ("cargo-not-locked", "tools/fetch.sh", "cargo doc")])
        self.assertEqual(self.script("rustup run 1.100.0 cargo build\ndocker run --rm image sh -c 'cargo test'\n"), [("cargo-not-locked", "tools/fetch.sh", "cargo build")])
        self.assertEqual(self.script("rustup run 1.100.0 cargo build --locked\n"), [])

    def test_cargo_behind_wrappers_and_assignments(self):
        for line in (
            "nice -n 19 cargo build",
            "CARGO_TARGET_DIR=$work/target nice -n 19 cargo build",
            'RUSTFLAGS="-C target-feature=+crt-static" cargo build -q',
            "RUSTFLAGS='--cfg x' CC=musl-gcc cargo build",
            'env -i "$@" CARGO_TARGET_DIR="$out" cargo build --release',
            'set -- "$@" cargo build --release',
            "timeout --signal=KILL 10m cargo build",
            "sudo env PATH=$PATH cargo build",
            'if RUSTFLAGS="--cfg x" cargo build 2>log; then exit 1; fi',
            "while ! cargo build; do sleep 1; done",
            "(cd agent && cargo build)",
            "FROM x\nRUN cargo build",
        ):
            self.assertEqual(self.script(line + "\n"), [("cargo-not-locked", "tools/fetch.sh", "cargo build")], line)
            self.assertEqual(self.script(line.replace("cargo build", "cargo build --locked") + "\n"), [], line)
        self.assertEqual(self.script("cargo fmt --check\ncargo --version\ncargo locate-project\necho cargo build\n"), [])

    def test_cargo_flag_has_to_belong_to_the_command(self):
        self.assertEqual(self.script("cargo build && cargo test --locked\n"), [("cargo-not-locked", "tools/fetch.sh", "cargo build")])

    def test_rustup(self):
        self.assertEqual(self.script("rustup toolchain install stable\n"), [("toolchain-unpinned", "tools/fetch.sh", "rustup stable")])
        self.assertEqual(self.script("rustup default nightly\nrustup update beta-x86_64-unknown-linux-gnu\n"), [("toolchain-unpinned", "tools/fetch.sh", "rustup beta-x86_64-unknown-linux-gnu"), ("toolchain-unpinned", "tools/fetch.sh", "rustup nightly")])
        self.assertEqual(self.script("rustup toolchain install 1.100.0 --profile minimal\nrustup default 1.100.0\nrustup toolchain install nightly-2026-11-02\nrustup target add aarch64-unknown-linux-musl\nrustup show\n"), [])


class Cargo(Case):
    def test_clean(self):
        self.assertEqual(self.cargo(), [])

    def test_lock_version(self):
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0"), version=2)), [("lock-version", "app/Cargo.lock", "2")])
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0"), version=3)), [])

    def test_source(self):
        for source in ("git+https://example.org/dep.git#" + COMMIT, "registry+https://example.org/index", "sparse+https://example.org/index/"):
            found = self.cargo(lock_text=lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0", source=source)))
            self.assertEqual(found, [("lock-source", "app/Cargo.lock", "dep 1.0.0")], source)

    def test_checksum(self):
        for checksum in (None, "ab" * 31, "AB" * 32):
            found = self.cargo(lock_text=lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0", checksum=checksum)))
            self.assertEqual(found, [("license-table", check.CRATE_LICENSES, "dep 1.0.0"), ("lock-checksum", "app/Cargo.lock", "dep 1.0.0")], checksum)

    def test_one_crate_two_checksums(self):
        files = {
            "other/Cargo.toml": manifest("other", dependencies='dep = "1"\n'),
            "other/Cargo.lock": lock(local("other", dependencies=["dep"]), locked("dep", "1.0.0", checksum=OTHER_SUM)),
        }
        self.assertEqual(self.cargo(files=files), [("lock-checksum", "other/Cargo.lock", "dep 1.0.0")])

    def test_two_locks_that_agree(self):
        files = {"other/Cargo.toml": manifest("other", dependencies='dep = "1"\n'), "other/Cargo.lock": lock(local("other", dependencies=["dep"]), locked("dep", "1.0.0"))}
        self.assertEqual(self.cargo(files=files), [])

    def test_duplicate(self):
        found = self.cargo(lock_text=lock(local("app", dependencies=["dep 1.0.0"]), locked("dep", "1.0.0"), locked("dep", "1.0.0")))
        self.assertEqual(found, [("lock-dependency", "app/Cargo.lock", "app 0.1.0 -> dep 1.0.0"), ("lock-duplicate", "app/Cargo.lock", "dep 1.0.0")])

    def test_dependency_that_is_not_locked(self):
        found = self.cargo(manifest_text=manifest("app"), lock_text=lock(local("app"), locked("dep", "1.0.0", ["ghost"])))
        self.assertEqual(found, [("lock-dependency", "app/Cargo.lock", "dep 1.0.0 -> ghost")])

    def test_ambiguous_dependency(self):
        crates = [crate("dep", "1.0.0"), crate("dep", "2.0.0", checksum=OTHER_SUM)]
        packages = [locked("dep", "1.0.0"), locked("dep", "2.0.0", checksum=OTHER_SUM)]
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=["dep"]), *packages), crates=crates), [("lock-dependency", "app/Cargo.lock", "app 0.1.0 -> dep")])
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=["dep 2.0.0"]), locked("dep", "2.0.0", ["dep 1.0.0"], checksum=OTHER_SUM), packages[0]), crates=crates), [])
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=[f"dep 2.0.0 ({INDEX})"]), *packages), crates=crates), [])
        self.assertEqual(self.cargo(lock_text=lock(local("app", dependencies=["dep 3.0.0"]), *packages), crates=crates), [("lock-dependency", "app/Cargo.lock", "app 0.1.0 -> dep 3.0.0")])

    def test_local_package_without_a_manifest(self):
        found = self.cargo(lock_text=lock(local("app", dependencies=["dep", "helper"]), local("helper"), locked("dep", "1.0.0")))
        self.assertEqual(found, [("lock-member", "app/Cargo.lock", "helper 0.1.0")])
        found = self.cargo(lock_text=lock(local("app", "9.9.9", ["dep"]), locked("dep", "1.0.0")))
        self.assertEqual(found, [("lock-member", "app/Cargo.lock", "app 9.9.9")])

    def test_manifest_in_no_lock(self):
        self.assertEqual(self.cargo(files={"lost/Cargo.toml": manifest("lost")}), [("lock-missing", "lost/Cargo.toml", "lost")])

    def test_dependency_missing_from_the_lock(self):
        text = manifest("app", dependencies='dep = "1"\nnew = "2"\nalias = { package = "renamed", version = "1" }\n', extra='\n[dev-dependencies]\ntester = "1"\n\n[target.\'cfg(unix)\'.build-dependencies]\nbuilder = "1"\n')
        found = self.cargo(manifest_text=text)
        self.assertEqual(found, [("lock-stale", "app/Cargo.toml", f"app -> {name}") for name in ("builder", "new", "renamed", "tester")])

    def test_path_dependency_is_locked_like_any_other(self):
        files = {"helper/Cargo.toml": manifest("helper")}
        text = manifest("app", dependencies='dep = "1"\nhelper = { path = "../helper" }\n')
        self.assertEqual(self.cargo(manifest_text=text, lock_text=lock(local("app", dependencies=["dep", "helper"]), local("helper"), locked("dep", "1.0.0")), files=files), [])

    def test_patch_and_replace(self):
        text = manifest("app", dependencies='dep = "1"\n', extra='\n[patch.crates-io]\ndep = { path = "../dep" }\n\n[replace]\n"dep:1.0.0" = { path = "../dep" }\n')
        self.assertEqual(self.cargo(manifest_text=text), [("manifest-patch", "app/Cargo.toml", "patch"), ("manifest-patch", "app/Cargo.toml", "replace")])

    def test_cargo_configuration(self):
        self.assertEqual(self.cargo(files={".cargo/config.toml": '[target.aarch64-unknown-linux-musl]\nlinker = "rust-lld"\n'}), [])
        text = '[source.crates-io]\nreplace-with = "mirror"\n\n[source.mirror]\nregistry = "https://example.org/index"\n\n[registries.private]\nindex = "https://example.org/private"\n'
        self.assertEqual(self.cargo(files={"app/.cargo/config.toml": text}), [("cargo-config", "app/.cargo/config.toml", "registries"), ("cargo-config", "app/.cargo/config.toml", "source")])
        self.assertEqual(self.cargo(files={".cargo/config": 'paths = ["../dep"]\n'}), [("cargo-config", ".cargo/config", "paths")])

    def test_files_that_cannot_be_read_fail(self):
        for files in ({"app/Cargo.lock": "version = "}, {"app/Cargo.toml": "[package"}, {"app/Cargo.lock": 'version = 4\npackage = "x"\n'}, {"app/Cargo.lock": "version = 4\n[[package]]\nname = 1\n"}):
            self.setUp()
            with self.assertRaises(check.Failure):
                self.cargo(files=files)


class Licences(Case):
    def dependency(self, text):
        return [(rule, subject) for rule, _, subject in self.cargo(crates=[crate("dep", "1.0.0", text)])]

    def test_expression_tree(self):
        self.assertEqual(check.parse_expression("MIT"), ("ID", "MIT", None))
        self.assertEqual(check.parse_expression("MIT OR Apache-2.0 AND ISC"), ("OR", [("ID", "MIT", None), ("AND", [("ID", "Apache-2.0", None), ("ID", "ISC", None)])]))
        self.assertEqual(check.parse_expression("(MIT OR ISC) AND Zlib"), ("AND", [("OR", [("ID", "MIT", None), ("ID", "ISC", None)]), ("ID", "Zlib", None)]))
        self.assertEqual(check.parse_expression("MIT/Apache-2.0"), ("OR", [("ID", "MIT", None), ("ID", "Apache-2.0", None)]))
        self.assertEqual(check.parse_expression("Apache-2.0 WITH LLVM-exception"), ("ID", "Apache-2.0", "LLVM-exception"))
        self.assertEqual(check.parse_expression("GPL-2.0+"), ("ID", "GPL-2.0-or-later", None))
        self.assertEqual(check.parse_expression("GPL-2.0"), ("ID", "GPL-2.0-only", None))
        for text in ("", "  ", "MIT AND", "OR MIT", "(MIT", "MIT)", "MIT ISC", "MIT WITH", "MIT WITH OR", "MIT, ISC", "MIT & ISC", "()"):
            self.assertIsNone(check.parse_expression(text), text)

    def test_buildroot_expression(self):
        self.assertEqual(check.buildroot_expression("LGPL-2.1+ (library), GPL-2.0+ (aserver)"), ("AND", [("ID", "LGPL-2.1-or-later", None), ("ID", "GPL-2.0-or-later", None)]))
        self.assertEqual(check.buildroot_expression("BSD-3-Clause or GPL-2.0"), ("OR", [("ID", "BSD-3-Clause", None), ("ID", "GPL-2.0-only", None)]))
        self.assertEqual(check.buildroot_expression("GPL-3.0+ with exceptions"), ("ID", "GPL-3.0-or-later", "exceptions"))
        self.assertIsNone(check.buildroot_expression("pkgconf license"))
        self.assertIsNone(check.buildroot_expression("GPL-2.0,"))

    def test_allowed(self):
        for text in ("MIT", "MIT OR Apache-2.0", "Apache-2.0/MIT", "MIT AND Apache-2.0", "(MIT OR Zlib) AND Apache-2.0", "Apache-2.0 WITH LLVM-exception"):
            self.assertEqual(self.dependency(text), [], text)

    def test_choice_keeps_a_way_out(self):
        for text in ("MIT OR GPL-3.0-only", "CC-BY-NC-4.0 OR MIT", "MIT OR (Zlib AND CC-BY-ND-4.0)"):
            self.assertEqual(self.dependency(text), [], text)

    def test_not_allowed(self):
        self.assertEqual(self.dependency("GPL-3.0-only"), [("license-not-allowed", "dep 1.0.0")])
        self.assertEqual(self.dependency("MIT AND GPL-3.0-only"), [("license-not-allowed", "dep 1.0.0")])
        self.assertEqual(self.dependency("Zlib OR MPL-2.0"), [("license-not-allowed", "dep 1.0.0")])
        self.assertEqual(self.dependency("Apache-2.0 WITH Classpath-exception-2.0"), [("license-not-allowed", "dep 1.0.0")])

    def test_detail_names_the_licence(self):
        self.tree(
            {"app/Cargo.toml": manifest("app", dependencies='dep = "1"\n'), "app/Cargo.lock": lock(local("app", dependencies=["dep"]), locked("dep", "1.0.0"))},
            [crate("dep", "1.0.0", "MIT AND (Zlib OR MPL-2.0)")],
        )
        self.assertEqual(self.records()[0][0]["detail"], "MPL-2.0 in 'MIT AND (Zlib OR MPL-2.0)'; Zlib in 'MIT AND (Zlib OR MPL-2.0)'")

    def test_non_commercial(self):
        for text in ("CC-BY-NC-4.0", "CC-BY-NC-SA-4.0", "MIT AND CC-BY-NC-4.0", "PolyForm-Noncommercial-1.0.0", "Non-Commercial"):
            self.assertEqual(self.dependency(text), [("license-non-commercial", "dep 1.0.0")], text)

    def test_no_derivatives(self):
        for text in ("CC-BY-ND-4.0", "MIT AND CC-BY-ND-3.0"):
            self.assertEqual(self.dependency(text), [("license-no-derivatives", "dep 1.0.0")], text)
        self.assertEqual(self.dependency("CC-BY-NC-ND-4.0"), [("license-no-derivatives", "dep 1.0.0"), ("license-non-commercial", "dep 1.0.0")])

    def test_names_that_only_look_alike(self):
        for text in ("NCSA", "BSD-3-Clause-No-Nuclear-License", "NCGL-UK-2.0", "ANDL-1.0"):
            self.assertEqual(self.dependency(text), [("license-not-allowed", "dep 1.0.0")], text)

    def test_unknown(self):
        for text in ("", "UNKNOWN", "NOASSERTION", "NONE", "UNLICENSED", "proprietary", "MIT AND", "see LICENSE file"):
            self.assertEqual(self.dependency(text), [("license-unknown", "dep 1.0.0")], text)
        self.assertEqual(self.cargo(crates=[{"checksum": SUM, "name": "dep", "version": "1.0.0"}]), [("license-unknown", check.CRATE_LICENSES, "dep 1.0.0")])

    def test_table_has_to_match_the_locks(self):
        self.assertEqual(self.cargo(crates=[]), [("license-table", check.CRATE_LICENSES, "dep 1.0.0")])
        self.assertEqual(self.cargo(crates=[crate("dep", "1.0.0", checksum=OTHER_SUM)]), [("license-table", check.CRATE_LICENSES, "dep 1.0.0")])
        self.assertEqual(self.cargo(crates=[crate("dep", "1.0.1")]), [("license-table", check.CRATE_LICENSES, "dep 1.0.0"), ("license-table", check.CRATE_LICENSES, "dep 1.0.1")])
        self.assertEqual(self.cargo(crates=[crate("dep", "1.0.0"), crate("gone", "0.1.0")]), [("license-table", check.CRATE_LICENSES, "gone 0.1.0")])

    def test_table_that_cannot_be_read_fails(self):
        for text in ("[]", "{}", '{"crates": [1]}', "not json"):
            self.tree()
            write(self.root, check.CRATE_LICENSES, text)
            with self.assertRaises(check.Failure):
                self.found()

    def test_allowlists_are_separate(self):
        self.assertEqual(self.cargo(manifest_text=manifest("app", license='license = "GPL-2.0-or-later"\n', dependencies='dep = "1"\n')), [])
        self.assertEqual(self.dependency("GPL-2.0-or-later"), [("license-not-allowed", "dep 1.0.0")])

    def test_own_package(self):
        self.assertEqual(self.cargo(manifest_text=manifest("app", license="", dependencies='dep = "1"\n')), [("license-undeclared", "app/Cargo.toml", "app")])
        self.assertEqual(self.cargo(manifest_text=manifest("app", license='license = " "\n', dependencies='dep = "1"\n')), [("license-undeclared", "app/Cargo.toml", "app")])
        self.assertEqual(self.cargo(manifest_text=manifest("app", license='license-file = "LICENSE"\n', dependencies='dep = "1"\n')), [("license-undeclared", "app/Cargo.toml", "app")])
        self.assertEqual(self.cargo(manifest_text=manifest("app", license='license = "Apache-2.0"\n', dependencies='dep = "1"\n')), [("license-not-allowed", "app/Cargo.toml", "app")])
        self.assertEqual(self.cargo(manifest_text=manifest("app", license='license = "CC-BY-NC-4.0"\n', dependencies='dep = "1"\n')), [("disclosure-unlisted", "app/Cargo.toml", "BY-NC"), ("license-non-commercial", "app/Cargo.toml", "app")])

    def test_project_licence_file(self):
        for name in ("LICENSE", "LICENCE.md", "COPYING", "LICENSE-MIT"):
            self.setUp()
            self.tree()
            (self.root / "LICENSE").rename(self.root / name)
            self.assertEqual(self.found(), [], name)
        for name in ("docs/LICENSE", "LICENSES.txt", "NOTICE"):
            self.setUp()
            self.tree({name: "text\n"})
            (self.root / "LICENSE").unlink()
            self.assertEqual(self.found(), [("license-undeclared", "LICENSE", "project")], name)

    def test_such_licences_cannot_be_allowed(self):
        for group in ("dependencies", "project", "buildroot"):
            for name in ("CC-BY-NC-4.0", "CC-BY-ND-4.0", "unknown", "NOASSERTION", "Proprietary"):
                self.tree(**{group: ["MIT", name]})
                with self.assertRaisesRegex(check.Failure, "cannot be on an allowlist"):
                    self.found()


class LegalInfo(Case):
    def judged(self, target=(), host=()):
        self.tree()
        return self.found(self.legal(target, host))

    def test_allowed(self):
        target = [("busybox", "GPL-2.0"), ("alsa-lib", "LGPL-2.1+ (library), GPL-2.0+ (aserver)"), ("zstd", "BSD-3-Clause or GPL-2.0"), ("zlib", "Zlib"), ("mixed", "Zlib or MPL-2.0")]
        self.assertEqual(self.judged(target, [("buildroot", "GPL-2.0+")]), [])

    def test_not_allowed(self):
        found = self.judged([("busybox", "GPL-2.0, bzip2-1.0.4"), ("autoconf", "GPL-3.0+ with exceptions")], [("flex", "FLEX")])
        self.assertEqual(
            found,
            [
                ("license-not-allowed", "legal-info/host-manifest.csv", "flex 1.0"),
                ("license-not-allowed", "legal-info/manifest.csv", "autoconf 1.0"),
                ("license-not-allowed", "legal-info/manifest.csv", "busybox 1.0"),
            ],
        )

    def test_unknown(self):
        found = self.judged([("scripts", "unknown"), ("pkgconf", "pkgconf license"), ("blob", "PROPRIETARY"), ("empty", "")])
        self.assertEqual(found, [("license-unknown", "legal-info/manifest.csv", f"{name} 1.0") for name in ("blob", "empty", "pkgconf", "scripts")])

    def test_non_commercial_and_no_derivatives(self):
        found = self.judged([("model", "CC-BY-NC-4.0"), ("font", "GPL-2.0, CC-BY-ND-4.0 (artwork)")])
        self.assertEqual(found, [("license-no-derivatives", "legal-info/manifest.csv", "font 1.0"), ("license-non-commercial", "legal-info/manifest.csv", "model 1.0")])

    def test_same_package_in_both_manifests(self):
        found = self.judged([("tool", "MPL-2.0")], [("tool", "MPL-2.0")])
        self.assertEqual(found, [("license-not-allowed", "legal-info/host-manifest.csv", "tool 1.0"), ("license-not-allowed", "legal-info/manifest.csv", "tool 1.0")])

    def test_directory_that_cannot_be_read_fails(self):
        self.tree()
        directory = self.legal([("zlib", "Zlib")])
        write(directory, "manifest.csv", '"PACKAGE","VERSION"\n"zlib","1"\n')
        with self.assertRaisesRegex(check.Failure, "manifest header"):
            self.found(directory)
        write(directory, "manifest.csv", HEADER + '"zlib","1","Zlib"\n')
        with self.assertRaisesRegex(check.Failure, "row with 3 fields"):
            self.found(directory)
        (directory / "manifest.csv").unlink()
        with self.assertRaisesRegex(check.Failure, "cannot read legal-info/manifest.csv"):
            self.found(directory)

    def test_accepted_entries_wait_for_the_directory(self):
        accepted = [{"rule": "license-not-allowed", "path": "legal-info/manifest.csv", "subject": "busybox 1.0", "reason": "the bzip2 licence has no SPDX identifier"}]
        self.tree(accepted=accepted)
        self.assertEqual(self.found(), [])
        self.assertEqual(self.records(self.legal([("busybox", "GPL-2.0, bzip2-1.0.4")])), ([], [{"rule": "license-not-allowed", "path": "legal-info/manifest.csv", "subject": "busybox 1.0", "detail": "bzip2-1.0.4 in 'GPL-2.0, bzip2-1.0.4'", "lines": [], "reason": accepted[0]["reason"]}]))
        self.assertEqual(self.found(self.legal([("busybox", "GPL-2.0")])), [("accepted-stale", "legal-info/manifest.csv", "busybox 1.0")])
        directory = self.legal([("busybox", "GPL-2.0, bzip2-1.0.4")])
        manifest = directory / "manifest.csv"
        manifest.write_text(manifest.read_text().replace('"busybox","1.0"', '"busybox","1.1"'))
        self.assertEqual(
            self.found(directory),
            [("accepted-stale", "legal-info/manifest.csv", "busybox 1.0"), ("license-not-allowed", "legal-info/manifest.csv", "busybox 1.1")],
        )


class Disclosures(Case):
    def test_mentions(self):
        for text in ("data under CC BY-NC", "CC-BY-NC-SA-4.0", "CC BY-ND 4.0", "for non-commercial use", "NonCommercial", "noncommercial distribution", "Non commercial", "no derivatives", "NoDerivatives", "NO-DERIVS"):
            self.setUp()
            self.tree({"docs/models.md": f"first\n{text}\n"})
            opened = self.records()[0]
            self.assertEqual([(record["rule"], record["path"], record["lines"]) for record in opened], [("disclosure-unlisted", "docs/models.md", [2])], text)

    def test_words_that_are_no_mention(self):
        self.tree({"docs/models.md": "commercial use is fine\nNCSA and BYND\nnone derived\nsynchronous\nbynd-4\n"})
        self.assertEqual(self.found(), [])

    def test_listed_disclosure(self):
        disclosures = [{"path": "docs/models.md", "text": "WHAM! (CC BY-NC)", "reason": "training data"}]
        self.tree({"docs/models.md": "The data includes WHAM! (CC BY-NC), so say so.\n"}, disclosures=disclosures)
        self.assertEqual(self.found(), [])

    def test_listing_covers_one_line_of_one_file(self):
        disclosures = [{"path": "docs/models.md", "text": "WHAM! (CC BY-NC)", "reason": "training data"}]
        self.tree({"docs/models.md": "WHAM! (CC BY-NC)\nand a CC BY-NC font\n", "docs/other.md": "WHAM! (CC BY-NC)\n"}, disclosures=disclosures)
        self.assertEqual(self.found(), [("disclosure-unlisted", "docs/models.md", "BY-NC"), ("disclosure-unlisted", "docs/other.md", "BY-NC")])

    def test_disclosure_that_is_gone(self):
        disclosures = [{"path": "docs/models.md", "text": "WHAM! (CC BY-NC)", "reason": "training data"}]
        self.tree({"docs/models.md": "The data is free.\n"}, disclosures=disclosures)
        self.assertEqual(self.found(), [("disclosure-missing", "docs/models.md", "WHAM! (CC BY-NC)")])
        (self.root / "docs/models.md").unlink()
        self.assertEqual(self.found(), [("disclosure-missing", "docs/models.md", "WHAM! (CC BY-NC)")])

    def test_exempt_file(self):
        self.tree({"tools/rules.py": 'NAMES = ["CC-BY-NC-4.0"]\n'}, disclosure_exempt=["tools/rules.py"])
        self.assertEqual(self.found(), [])
        (self.root / "tools/rules.py").unlink()
        self.assertEqual(self.found(), [("disclosure-missing", "tools/rules.py", "exempt file")])

    def test_binary_files_are_left_alone(self):
        self.tree()
        (self.root / "docs/picture.png").parent.mkdir(parents=True)
        (self.root / "docs/picture.png").write_bytes(b"\x89PNG\0CC BY-NC\n")
        (self.root / "docs/latin.txt").write_bytes(b"CC BY-NC \xe9\n")
        self.assertEqual(self.found(), [])

    def test_missing_disclosure_cannot_be_accepted(self):
        accepted = [{"rule": "disclosure-missing", "path": "docs/models.md", "subject": "WHAM! (CC BY-NC)", "reason": "x"}]
        self.tree(accepted=accepted)
        with self.assertRaisesRegex(check.Failure, "disclosure-missing cannot be accepted"):
            self.found()


class Files(Case):
    def test_forbidden_files(self):
        self.tree({"models/okay.tflite": "x", "local-copy/BOOT.BIN": "x", "docs/bin.md": "x", "tools/tflite": "x"})
        self.assertEqual(self.found(), [("forbidden-file", "local-copy/BOOT.BIN", ".bin"), ("forbidden-file", "models/okay.tflite", ".tflite")])

    def test_walk_skips_build_output_and_links(self):
        self.tree({"out/image.bin": "x", "local/dump.bin": "x", "backups/a.bin": "x", "node_modules/a/b.bin": "x", "tools/node_modules/c.bin": "x", "cache/CACHEDIR.TAG": "x", "cache/d.bin": "x", "tools/out/e.bin": "x"})
        os.symlink(self.root / "out/image.bin", self.root / "linked.bin")
        os.symlink(self.root / "out", self.root / "tools/linked")
        self.assertEqual(self.found(), [("forbidden-file", "tools/out/e.bin", ".bin")])

    @unittest.skipUnless(shutil.which("git"), "needs git")
    def test_git_listing_leaves_ignored_files_out(self):
        self.tree({".gitignore": "*.bin\nbuild/\n", "ignored.bin": "x", "build/fetch.sh": f"curl -O {URL}\n", "new.tflite": "x", "tools/fetch.sh": f"curl -O {URL}\n"})
        subprocess.run(["git", "init", "-q", str(self.root)], check=True, stdin=subprocess.DEVNULL, capture_output=True)
        subprocess.run(["git", "-C", str(self.root), "add", "tools/fetch.sh"], check=True, stdin=subprocess.DEVNULL, capture_output=True)
        self.assertEqual(self.found(git=True), [("download-unverified", "tools/fetch.sh", URL), ("forbidden-file", "new.tflite", ".tflite")])
        self.assertEqual(
            self.found(git=False),
            [("download-unverified", "build/fetch.sh", URL), ("download-unverified", "tools/fetch.sh", URL), ("forbidden-file", "ignored.bin", ".bin"), ("forbidden-file", "new.tflite", ".tflite")],
        )

    @unittest.skipUnless(shutil.which("git"), "needs git")
    def test_git_listing_leaves_deleted_files_out(self):
        self.tree({"tools/fetch.sh": f"curl -O {URL}\n"})
        subprocess.run(["git", "init", "-q", str(self.root)], check=True, stdin=subprocess.DEVNULL, capture_output=True)
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True, stdin=subprocess.DEVNULL, capture_output=True)
        (self.root / "tools/fetch.sh").unlink()
        self.assertEqual(self.found(git=True), [])


class Policy(Case):
    def refuse(self, message, **changes):
        self.tree(**changes)
        with self.assertRaisesRegex(check.Failure, message):
            self.found()

    def test_shape(self):
        self.refuse("artifact_suffixes is not a list of strings", artifact_suffixes=".log")
        self.refuse("forbidden_suffixes is not a list of strings", forbidden_suffixes=[".bin", ""])
        self.refuse("licenses.project is not a list of strings", project=[1])
        self.refuse("disclosures is not a list", disclosures={})
        self.refuse("accepted is not a list", accepted=None)
        self.refuse("a disclosure needs path, text and reason", disclosures=[{"path": "a", "text": "b"}])
        self.refuse("a disclosure needs path, text and reason", disclosures=[{"path": "a", "text": "b", "reason": " "}])
        self.refuse("unknown keys: allow", allow=[])

    def test_licence_groups(self):
        self.tree()
        data = policy()
        del data["licenses"]["buildroot"]
        write(self.root, check.POLICY, json.dumps(data))
        with self.assertRaisesRegex(check.Failure, "licenses needs buildroot"):
            self.found()

    def test_file(self):
        self.tree()
        write(self.root, check.POLICY, "{")
        with self.assertRaisesRegex(check.Failure, "is not JSON"):
            self.found()
        write(self.root, check.POLICY, "[]")
        with self.assertRaisesRegex(check.Failure, "is not an object"):
            self.found()
        (self.root / check.POLICY).unlink()
        with self.assertRaisesRegex(check.Failure, "cannot read"):
            self.found()

    def test_accepted_entries(self):
        entry = {"rule": "pip-unhashed", "path": "tools/fetch.sh", "subject": "x", "reason": "why"}
        self.refuse("needs rule, path, subject and reason", accepted=[{name: value for name, value in entry.items() if name != "reason"}])
        self.refuse("needs rule, path, subject and reason", accepted=[{**entry, "until": "2027"}])
        self.refuse("has an empty field", accepted=[{**entry, "reason": " "}])
        self.refuse("no-such-rule cannot be accepted", accepted=[{**entry, "rule": "no-such-rule"}])
        self.refuse("is accepted twice", accepted=[entry, {**entry, "reason": "again"}])
        self.refuse("has evidence without path and text", accepted=[{**entry, "evidence": {"path": "tools/fetch.sh"}}])
        self.refuse("has evidence without path and text", accepted=[{**entry, "evidence": "tools/fetch.sh"}])

    def test_rules_that_cannot_be_accepted(self):
        self.assertEqual(
            sorted(check.UNACCEPTABLE),
            ["accepted-evidence", "accepted-stale", "disclosure-missing", "download-piped", "forbidden-file", "license-no-derivatives", "license-non-commercial"],
        )
        for rule in sorted(check.UNACCEPTABLE):
            self.refuse(f"{rule} cannot be accepted", accepted=[{"rule": rule, "path": "a", "subject": "b", "reason": "c"}])

    def test_count_of_an_accepted_entry(self):
        entry = {"rule": "pip-unhashed", "path": "tools/fetch.sh", "subject": "x", "reason": "why"}
        for count in (1, 0, -2, 2.0, "2", True, None, [2]):
            self.refuse("has a count that is not a number above 1", accepted=[{**entry, "count": count}])
        self.tree({"tools/fetch.sh": "pip install x\npip install x\n"}, accepted=[{**entry, "count": 2}])
        self.assertEqual(self.found(), [])

    def test_rules_that_need_evidence(self):
        for rule in ("download-unverified", "clone-unpinned"):
            self.refuse("needs evidence of the check made elsewhere", accepted=[{"rule": rule, "path": "a", "subject": "b", "reason": "c"}])


class Accepted(Case):
    ENTRY = {"rule": "pip-unhashed", "path": "tools/fetch.sh", "subject": "x==1", "reason": "tracked as E7-12"}
    DOWNLOAD = {"rule": "download-unverified", "path": "tools/fetch.sh", "subject": URL, "reason": "checked by tools/use.sh", "evidence": {"path": "tools/use.sh", "text": '| sha256sum -c -'}}

    def test_accepted_finding(self):
        self.tree({"tools/fetch.sh": "pip install x==1\n"}, accepted=[self.ENTRY])
        opened, accepted = self.records()
        self.assertEqual(opened, [])
        self.assertEqual(accepted, [{"rule": "pip-unhashed", "path": "tools/fetch.sh", "subject": "x==1", "detail": "installed without --require-hashes", "lines": [1], "reason": "tracked as E7-12"}])

    def test_acceptance_survives_a_moved_line(self):
        self.tree({"tools/fetch.sh": "set -eu\n\npip install x==1\n"}, accepted=[self.ENTRY])
        self.assertEqual(self.found(), [])

    def test_acceptance_covers_one_subject_in_one_file(self):
        self.tree({"tools/fetch.sh": "pip install x==1\npip install x==2\n", "tools/other.sh": "pip install x==1\n"}, accepted=[self.ENTRY])
        self.assertEqual(self.found(), [("pip-unhashed", "tools/fetch.sh", "x==2"), ("pip-unhashed", "tools/other.sh", "x==1")])

    def test_acceptance_covers_one_occurrence(self):
        self.tree({"tools/fetch.sh": "pip install x==1\nmake\npip install x==1\n"}, accepted=[self.ENTRY])
        opened, accepted = self.records()
        self.assertEqual(accepted, [])
        self.assertEqual(
            opened,
            [{"rule": "pip-unhashed", "path": "tools/fetch.sh", "subject": "x==1", "detail": "installed without --require-hashes; occurs 2 times, the policy accepts 1", "lines": [1, 3]}],
        )

    def test_acceptance_counts_the_occurrences(self):
        twice = {**self.ENTRY, "count": 2}
        self.tree({"tools/fetch.sh": "pip install x==1\nmake\npip install x==1\n"}, accepted=[twice])
        opened, accepted = self.records()
        self.assertEqual(opened, [])
        self.assertEqual([(record["lines"], record["reason"]) for record in accepted], [([1, 3], "tracked as E7-12")])
        for text, times in (("pip install x==1\n", 1), ("pip install x==1\n" * 3, 3)):
            self.tree({"tools/fetch.sh": text}, accepted=[twice])
            opened, accepted = self.records()
            self.assertEqual(accepted, [])
            self.assertEqual([record["detail"] for record in opened], [f"installed without --require-hashes; occurs {times} times, the policy accepts 2"])

    def test_a_finding_without_a_line_counts_once(self):
        entry = {"rule": "license-undeclared", "path": "LICENSE", "subject": "project", "reason": "D1 is open"}
        self.tree(accepted=[entry])
        (self.root / "LICENSE").unlink()
        self.assertEqual([record["lines"] for record in self.records()[1] if record["rule"] == "license-undeclared"], [[]])
        self.assertEqual(self.found(), [])

    def test_stale_entry(self):
        self.tree({"tools/fetch.sh": "pip install --require-hashes -r requirements.txt\n"}, accepted=[self.ENTRY])
        self.assertEqual(self.found(), [("accepted-stale", "tools/fetch.sh", "x==1")])

    def test_evidence_holds(self):
        files = {"tools/fetch.sh": f"curl -fsSLo t {URL}\n", "tools/use.sh": f'echo "{SUM}  t" | sha256sum -c -\n'}
        self.tree(files, accepted=[self.DOWNLOAD])
        self.assertEqual(self.found(), [])

    def test_evidence_gone(self):
        files = {"tools/fetch.sh": f"curl -fsSLo t {URL}\n", "tools/use.sh": "tar -xf t\n"}
        self.tree(files, accepted=[self.DOWNLOAD])
        self.assertEqual(self.found(), [("accepted-evidence", "tools/use.sh", "| sha256sum -c -"), ("download-unverified", "tools/fetch.sh", URL)])
        (self.root / "tools/use.sh").unlink()
        self.assertEqual(self.found(), [("accepted-evidence", "tools/use.sh", "| sha256sum -c -"), ("download-unverified", "tools/fetch.sh", URL)])

    def test_evidence_has_to_sit_on_one_line(self):
        files = {"tools/fetch.sh": f"curl -fsSLo t {URL}\n", "tools/use.sh": "echo x |\n sha256sum -c -\n"}
        self.tree(files, accepted=[self.DOWNLOAD])
        self.assertIn(("download-unverified", "tools/fetch.sh", URL), self.found())


class CommandLine(Case):
    def test_clean(self):
        self.tree()
        self.assertEqual(self.main(), (0, "supply chain: 0 open, 0 accepted\n", ""))

    def test_open_findings(self):
        self.tree({"tools/fetch.sh": f"set -eu\ncurl -O {URL}\n"})
        status, output, errors = self.main()
        self.assertEqual(status, 1)
        self.assertEqual(output, "supply chain: 1 open, 0 accepted\n")
        self.assertEqual(errors, f"FAIL download-unverified tools/fetch.sh:2 {URL}: no checksum check follows this curl\n")

    def test_accepted_findings(self):
        self.tree({"tools/fetch.sh": "pip install x==1\n"}, accepted=[Accepted.ENTRY])
        self.assertEqual(self.main(), (0, "supply chain: 0 open, 1 accepted\n", ""))
        self.assertEqual(self.main("--show-accepted")[1], "accepted pip-unhashed tools/fetch.sh:1 x==1: installed without --require-hashes (tracked as E7-12)\nsupply chain: 0 open, 1 accepted\n")

    def test_errors(self):
        self.tree(accepted=[{"rule": "download-piped", "path": "a", "subject": "b", "reason": "c"}])
        status, output, errors = self.main()
        self.assertEqual((status, output), (2, ""))
        self.assertEqual(errors, f"check-supply-chain: {check.POLICY}: download-piped cannot be accepted\n")

    def test_other_policy(self):
        self.tree({"tools/fetch.sh": "pip install x==1\n"})
        write(self.root.parent, "strict.json", json.dumps(policy(accepted=[Accepted.ENTRY])))
        self.assertEqual(self.main()[0], 1)
        self.assertEqual(self.main("--policy", str(self.root.parent / "strict.json"))[0], 0)

    def test_legal_info(self):
        self.tree()
        self.assertEqual(self.main("--legal-info", str(self.legal([("zlib", "Zlib")])))[0], 0)
        status, _, errors = self.main("--legal-info", str(self.legal([("blob", "unknown")])))
        self.assertEqual((status, errors), (1, "FAIL license-unknown legal-info/manifest.csv blob 1.0: unknown in 'unknown'\n"))
        self.assertEqual(self.main("--legal-info", str(self.root / "missing"))[0], 2)

    def test_report(self):
        self.tree({"tools/fetch.sh": f"pip install x==1\ncurl -O {URL}\n"}, accepted=[Accepted.ENTRY])
        first, second = self.root.parent / "first.json", self.root.parent / "second.json"
        self.assertEqual(self.main("--report", str(first))[0], 1)
        self.assertEqual(self.main("--report", str(second))[0], 1)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        document = json.loads(first.read_text(encoding="utf-8"))
        self.assertEqual(sorted(document), ["accepted", "open", "rules", "tool"])
        self.assertEqual(document["tool"], check.TOOL)
        self.assertEqual(document["rules"], check.RULES)
        self.assertEqual(document["open"], [{"rule": "download-unverified", "path": "tools/fetch.sh", "subject": URL, "detail": "no checksum check follows this curl", "lines": [2]}])
        self.assertEqual([record["subject"] for record in document["accepted"]], ["x==1"])
        self.assertEqual(sorted(path.name for path in self.root.parent.iterdir()), ["first.json", "repo", "second.json"])

    def test_report_that_cannot_be_written(self):
        self.tree()
        status, _, errors = self.main("--report", str(self.root.parent / "missing" / "report.json"))
        self.assertEqual(status, 2)
        self.assertIn("cannot write", errors)

    def test_no_report_after_an_error(self):
        self.tree(accepted=None)
        report = self.root.parent / "report.json"
        self.assertEqual(self.main("--report", str(report))[0], 2)
        self.assertFalse(report.exists())


class Repository(unittest.TestCase):
    def test_tree_is_clean(self):
        opened, accepted = check.verify(REPO, check.POLICY, None, True)
        self.assertEqual([check.describe(record) for record in opened], [])
        self.assertTrue(all(record["reason"] for record in accepted))

    def test_every_rule_is_documented(self):
        text = (REPO / "docs/reproducible-sbom.md").read_text(encoding="utf-8")
        self.assertEqual([rule for rule in check.RULES if f"`{rule}`" not in text], [])

    def test_ci_workflow_uploads_no_binaries(self):
        document = check.load_yaml((REPO / ".github/workflows/supply-chain.yml").read_text(encoding="utf-8"), "supply-chain.yml")
        self.assertEqual(document["permissions"], {"contents": "read"})
        paths = [entry.strip() for job in document["jobs"].values() for step in job["steps"] if "upload-artifact" in step.get("uses", "") for entry in step["with"]["path"].split("\n")]
        self.assertTrue(paths)
        self.assertEqual([path for path in paths if not path.endswith((".log", "SHA256SUMS"))], [])


if __name__ == "__main__":
    unittest.main()
