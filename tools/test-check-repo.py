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

IGNORE = "/backups/\n/local/\n/out/\n/target/\n*.img\n*.bin\n*.dump\n*.key\n*.pem\n.env\nboot.seed\n"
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
    steps:
      - uses: actions/checkout@{PIN}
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
        self.write("f", "<" * 7 + " HEAD\n")
        (self.root / "g").symlink_to("a")
        self.assertEqual(self.problems(), [
            "a: binary content", "b: not UTF-8", "c: CRLF line ends", "d: larger than 1 MiB",
            "e.tflite: binary or key file type", "f:1: merge conflict marker", "g: symbolic link",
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
            "home directory": "/" + "home/someone/x",
        }
        for kind, value in secrets.items():
            with self.subTest(kind):
                self.write("a.txt", f"x\n{value}\n")
                found = self.problems()
                self.assertEqual(found, [f"a.txt:2: {kind}"])
                self.assertNotIn(value, "".join(found))

    def test_placeholders(self):
        self.write("a.txt", "aa:bb:cc:dd:ee:ff 02:00:00:00:00:07 10.0.0.0/8 192.168.0.0/16 127.0.0.1 192.0.2.1\n")
        self.assertEqual(self.problems(), [])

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

    def test_licenses(self):
        self.write("a.c", "/* SPDX-License-Identifier: (GPL-2.0 OR MIT) */\n")
        self.write("b/Cargo.toml", 'license = "Apache-2.0 AND BSD-3-Clause"\n')
        self.write("LICENSES/GPL-2.0-only.txt", "x")
        self.write("LICENSES/Apache-2.0.txt", "x")
        self.assertEqual(self.problems(), ["a.c:1: no LICENSES/MIT.txt", "b/Cargo.toml:1: no LICENSES/BSD-3-Clause.txt"])

    def test_workflows(self):
        self.write(".github/workflows/a.yml", WORKFLOW)
        self.assertEqual(self.problems(), [])
        changed = WORKFLOW.replace(PIN, "v6").replace("24.04", "latest").replace("permissions:", "x:").replace("concurrency:", "y:")
        self.write(".github/workflows/a.yml", changed)
        self.assertEqual(self.problems(), [
            ".github/workflows/a.yml: no top-level concurrency", ".github/workflows/a.yml: no top-level permissions",
            ".github/workflows/a.yml:9: runner image not pinned", ".github/workflows/a.yml:11: action not pinned to a commit",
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
