#!/usr/bin/env python3
import contextlib
import importlib.util
import io
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("check_repo", Path(__file__).with_name("check-repo.py"))
check_repo = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_repo)

IGNORE = "/backups/\n/local/\n/out/\n/target/\n*.img\n*.bin\n*.dump\n*.key\n*.pem\n.env\nboot.seed\n*.sqfs\n*.dtb\n"
HASH = "#"
PIN = "a" * 40
WORKFLOW = f"""name: x
on: pull_request
permissions:
  contents: read
concurrency:
  group: x
jobs:
  x:
    runs-on: ubuntu-24.04
    timeout-minutes: 5
    steps:
      - uses: actions/checkout@{PIN}
        with:
          persist-credentials: false
"""


class CheckRepo(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        subprocess.run(["git", "init", "-q", folder.name], check=True)
        self.write(".gitignore", IGNORE)

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.encode())

    def problems(self, *arguments):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = check_repo.main(["--root", str(self.root), *arguments])
        lines = output.getvalue().splitlines()[:-1]
        self.assertEqual(status, 1 if lines else 0)
        return lines

    def test_empty(self):
        self.assertEqual(self.problems(), [])

    def test_files(self):
        self.write("a", b"\0")
        self.write("b", b"\xff")
        self.write("c", b"a\r\nb\r\n")
        self.write("d", b"x" * (check_repo.MAX_BYTES + 1))
        self.write("e.tflite", "x")
        self.write("e.sqfs", "x")
        self.write("f", "<" * 7 + " HEAD\n")
        (self.root / "g").symlink_to("a")
        subprocess.run(["git", "add", "-f", "e.sqfs"], cwd=self.root, check=True)
        self.assertEqual(self.problems(), [
            "a: binary content", "b: not UTF-8", "c: CRLF line ends", "d: larger than 1 MiB",
            "e.sqfs: binary or key file type", "e.tflite: binary or key file type", "f:1: merge conflict marker", "g: symbolic link",
        ])

    def test_ignored_files_are_not_read(self):
        self.write("backups/nand.img", b"\0")
        self.assertEqual(self.problems(), [])
        self.write(".gitignore", IGNORE.replace("/backups/\n", ""))
        self.assertEqual(self.problems(), [".gitignore: does not ignore backups/x"])

    def test_private_values_are_named_but_not_printed(self):
        secrets = {
            "MAC address": ":".join(["de", "ad", "be", "ef", "12", "34"]),
            "private IPv4 address": ".".join(["192", "168", "7", "9"]),
            "device serial number": "G" + "0A1B2" * 3,
            "token": "ghp_" + "a1" * 18,
            "private key": "-----BEGIN OPENSSH " + "PRIVATE KEY-----",
            "private IPv6 address": ":".join(["fd12", "3456", "789a", "", "1"]),
            "base64 key": "q83vEjRWeJCrze8SNFZ4kKvN7xI0" + "VniQq83vEjRWeJA=",
            "home directory": "/" + "home/someone/x",
        }
        for kind, value in secrets.items():
            with self.subTest(kind):
                self.write("a.txt", f"x\n{value}\n")
                found = self.problems()
                self.assertEqual(found, [f"a.txt:2: {kind}"])
                self.assertNotIn(value, "".join(found))

    def test_pgp_key(self):
        self.write("a.txt", "-----BEGIN PGP " + "PRIVATE KEY BLOCK-----\n")
        self.assertEqual(self.problems(), ["a.txt:1: private key"])

    def test_placeholders(self):
        self.write("a.txt", "aa:bb:cc:dd:ee:ff 02:00:00:00:00:07 10.0.0.0/8 192.168.0.0/16 127.0.0.1 192.0.2.1 2001:db8::1 AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n")
        self.assertEqual(self.problems(), [])

    def test_media_source_examples_count_only_in_their_files(self):
        example = ".".join(["10", "0", "0", "2"])
        other = ".".join(["10", "0", "0", "9"])
        self.write("agent/src/http_source.rs", f'const A: &str = "{example}";\nconst B: &str = "{other}";\n')
        self.write("a.txt", f"{example}\n")
        self.assertEqual(self.problems(), [
            "a.txt:1: private IPv4 address", "agent/src/http_source.rs:2: private IPv4 address",
        ])

    def test_links(self):
        self.write("docs/b.md", "# One `two`, three\n# Same\n# Same\n```\n# Not a heading\n```\n")
        self.write("a.md", "\n".join([
            "[a](docs/b.md) [a](docs) [a](https://example.com/x) [a](docs/b.md#one-two-three) [a](docs/b.md#same-1)",
            "`[a](missing.md)`", "```", "[a](missing.md)", "```",
            "[a](missing.md)", "[a](docs/b.md#not-a-heading)", "[a](#nowhere)",
        ]))
        self.assertEqual(self.problems(), [
            "a.md:6: broken link missing.md", "a.md:7: broken anchor docs/b.md#not-a-heading",
            "a.md:8: broken anchor #nowhere",
        ])

    def test_no_comment(self):
        self.write("a.rs", 'const A: &str = "http://x"; const B: char = \'"\'; const C: &str = r#"// " /* */"#;\nfn a<\'a>() {}\n')
        self.write("a.c", '#include <a.h>\nchar *a = "/* \\" // */";\n')
        self.write("a.py", f'{HASH}!/usr/bin/env python3\na = "{HASH} x"\n')
        self.write("a.sh", f"{HASH}!/bin/sh\ncat <<'EOF'\n{HASH} text\nEOF\ncat <<-EOF\n\t{HASH} text\n\tEOF\necho a{HASH}b\n")
        self.write("a.config", f"{HASH} CONFIG_A is not set\n")
        self.assertEqual(self.problems(), [])

    def test_comment(self):
        self.write("a.rs", "fn a() {}\nlet a = 'b'; // x\n")
        self.write("b.c", "int a;\n/* x\n*/ int b; // y\n")
        self.write("c.py", f"a = 1  {HASH} x\n")
        self.write("d.sh", f"cat <<EOF\nEOF\n{HASH} x\n")
        self.write("e.yml", f"a: 1\n  {HASH} x\n")
        self.write("buildroot/board/cannoli/echo64/f.c", "/* x */\n")
        self.assertEqual(self.problems(), [f"{name}: comment in code" for name in ["a.rs:2", "b.c:2", "b.c:3", "c.py:1", "d.sh:3", "e.yml:2"]])

    def test_docstring(self):
        self.write("a.py", '"""x"""\nclass A:\n    a = """y"""\n    def b(self):\n        """z"""\n')
        self.assertEqual(self.problems(), ["a.py:1: docstring in code", "a.py:5: docstring in code"])

    def test_licenses(self):
        self.write("a.c", "/* SPDX-License-Identifier: (GPL-2.0 OR MIT) */\n")
        self.write("b/Cargo.toml", 'license = "Apache-2.0 AND BSD-3-Clause"\n')
        self.write("LICENSES/GPL-2.0-only.txt", "x")
        self.write("LICENSES/Apache-2.0.txt", "x")
        self.assertEqual(self.problems(), ["a.c:1: no LICENSES/MIT.txt", "b/Cargo.toml:1: no LICENSES/BSD-3-Clause.txt"])

    def test_package_without_license(self):
        self.write("a/Cargo.toml", "[package]\nname = \"a\"\n")
        self.write("b/Cargo.toml", "[workspace]\n")
        self.assertEqual(self.problems(), ["a/Cargo.toml: no license"])

    def test_reuse(self):
        self.write("LICENSES/MIT.txt", "x")
        self.write("a/b/c.patch", "x")
        self.write("REUSE.toml", """version = 1
[[annotations]]
path = "**"
SPDX-License-Identifier = "MIT"
[[annotations]]
path = ["a/**", "a/*/c.patch"]
SPDX-License-Identifier = "MIT"
""")
        self.assertEqual(self.problems(), [])
        self.write("REUSE.toml", """version = 1
[[annotations]]
path = ["a/*.patch", "d/**"]
SPDX-License-Identifier = "MIT OR Apache-2.0"
""")
        self.assertEqual(self.problems(), [
            "REUSE.toml: no LICENSES/Apache-2.0.txt", "REUSE.toml: no default licence",
            "REUSE.toml: no file matches a/*.patch", "REUSE.toml: no file matches d/**",
        ])
        self.write("REUSE.toml", "version =")
        self.assertEqual(self.problems(), ["REUSE.toml: does not parse as TOML"])

    def workflow(self, *changes):
        text = WORKFLOW
        for old, new in changes:
            self.assertIn(old, text)
            text = text.replace(old, new)
        self.write(".github/workflows/a.yml", text)
        prefix = ".github/workflows/a.yml"
        found = self.problems()
        self.assertTrue(all(line.startswith(prefix) for line in found), found)
        return [line.removeprefix(prefix).removeprefix(":").strip() for line in found]

    def test_workflows(self):
        self.assertEqual(self.workflow(), [])
        self.assertEqual(
            self.workflow((PIN, "v6"), ("24.04", "latest"), ("permissions:", "x:"), ("concurrency:", "y:")),
            [
                "no top-level concurrency", "no top-level permissions",
                "9: runner image not pinned", "12: action not pinned to a commit",
            ],
        )

    def test_workflow_rights(self):
        other = "permissions other than contents: read"
        self.assertEqual(self.workflow(("contents: read", "contents: write")), [other])
        self.assertEqual(self.workflow(("contents: read", "contents: read\n  packages: write")), [other])
        self.assertEqual(self.workflow(("permissions:\n  contents: read", "permissions: write-all")), [other])
        self.assertEqual(
            self.workflow(("    steps:", "    permissions:\n      contents: write\n    steps:")),
            ["8: job with its own permissions"],
        )
        self.assertEqual(self.workflow(("    steps:", "    permissions: {}\n    steps:")), [])
        self.assertEqual(self.workflow(("pull_request", "pull_request_target")), ["2: trigger that runs with write access"])
        self.assertEqual(self.workflow(("false\n", "false\n      - run: echo ${{ secrets.X }}\n")), ["15: workflow reads a secret"])
        self.assertEqual(self.workflow(("false\n", "false\n      - run: echo ${{ secrets['X'] }}\n")), ["15: workflow reads a secret"])

    def test_workflow_jobs(self):
        self.assertEqual(self.workflow(("    timeout-minutes: 5\n", "")), ["8: job without a timeout"])
        kept = "12: checkout keeps its credentials"
        self.assertEqual(self.workflow(("        with:\n          persist-credentials: false\n", "")), [kept])
        self.assertEqual(self.workflow(("credentials: false", "credentials: true")), [kept])
        self.assertEqual(
            self.workflow(("false\n", f"false\n      - {{ name: x, uses: a/b@v1 }}\n      - 'uses': \"a/b@v2\"\n      - uses: a/b@{PIN}\n")),
            ["15: action not pinned to a commit", "16: action not pinned to a commit"],
        )

    def test_local_action(self):
        self.write(".github/actions/x/action.yml", "runs:\n  using: composite\n  steps:\n    - uses: a/b@v1\n")
        self.assertEqual(self.problems(), [".github/actions/x/action.yml:4: action not pinned to a commit"])

    def test_uploads(self):
        def upload(path):
            return ("false\n", f"false\n      - uses: actions/upload-artifact@{PIN}\n        with:\n{path}")

        self.assertEqual(self.workflow(upload("          path: out/*.log\n")), [])
        self.assertEqual(self.workflow(upload("          path: |\n            a.config\n            b/SHA256SUMS\n          retention-days: 7\n")), [])
        other = "upload of something other than a log, configuration or checksum"
        self.assertEqual(self.workflow(upload("          path: |\n            a.log\n            a.sqfs\n")), [f"19: {other}"])
        self.assertEqual(self.workflow(upload("          path: out/\n")), [f"17: {other}"])
        self.assertEqual(self.workflow(upload("          name: x\n")), ["15: upload without a readable path"])

    def test_rust_version(self):
        self.write("buildroot/Containerfile", "ARG RUST_VERSION=1.100.0\n")

        def rust(*commands):
            lines = "".join(f"          {command}\n" for command in commands)
            return self.workflow(("false\n", f"false\n      - run: |\n{lines}"))

        install = "rustup toolchain install 1.100.0 --profile minimal"
        self.assertEqual(rust(install, "rustup default 1.100.0", "cargo test"), [])
        self.assertEqual(rust("cargo test"), ["8: job without a pinned Rust"])
        self.assertEqual(rust(install, "rustup default 1.99.0"), ["17: Rust differs from buildroot/Containerfile"])
        self.assertEqual(
            rust(install, "rustup default 1.100.0", "rustup target add x"),
            ["18: rustup changes an unpinned toolchain"],
        )

    def test_action_table(self):
        row = "| `actions/checkout` | `{}` | v6 |\n"
        self.write("docs/repo-checks.md", row.format(PIN))
        self.assertEqual(self.workflow(), [])
        self.write("docs/repo-checks.md", row.format("b" * 40))
        self.assertEqual(self.problems(), [
            ".github/workflows/a.yml:12: action differs from the table in docs/repo-checks.md",
            "docs/repo-checks.md: no workflow uses actions/checkout at bbbbbbbbbbbb",
        ])

    @unittest.skipUnless(shutil.which("shellcheck"), "needs shellcheck")
    def test_shell(self):
        self.write("a.sh", f"{HASH}!/bin/sh\nif\n")
        self.write("b.sh", f"{HASH}!/bin/sh\nunused=1\n")
        found = self.problems("--shell")
        self.assertIn("a.sh: sh cannot parse it", found)
        self.assertIn("b.sh:2: SC2034", found)
        self.write("a.sh", f"{HASH}!/bin/sh\necho a\n")
        self.write(check_repo.BASELINE, "b.sh SC2034\nc.sh SC1000\n")
        self.assertEqual(self.problems("--shell"), [])


if __name__ == "__main__":
    unittest.main()
