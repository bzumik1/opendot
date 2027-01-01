#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import contextlib
import importlib.util
import io
import json
import pathlib
import re
import sys
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("check_parts", pathlib.Path(__file__).with_name("check-parts.py"))
check_parts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_parts)

NAMED = "import { expect, test } from '@playwright/test'\n"


class CheckParts(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.web = pathlib.Path(folder.name)
        (self.web / "e2e").mkdir()
        self.rust = {"core", "app"}
        self.parts = {
            "rust": [{"part": "core", "tests": ["core"]}, {"part": "rest", "tests": ["app"]}],
            "browser": [{"part": "demo", "tests": ["demo.ts"], "workers": 3}],
            "by_hand": [{"file": "guided.ts", "reason": "Only on request."}],
            "helpers": ["flow.ts"],
        }
        self.write("demo.ts", NAMED)
        self.write("guided.ts", NAMED)
        self.write("flow.ts", "import { expect } from '@playwright/test'\n")
        self.write("simple.spec.ts", NAMED)

    def write(self, name, text):
        path = self.web / "e2e" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(text)

    def run_check(self, *arguments):
        (self.web / "companion-parts.json").write_text(json.dumps(self.parts))
        output = io.StringIO()
        with (
            mock.patch.object(check_parts, "WEB", self.web),
            mock.patch.object(check_parts, "rust_tests", lambda: self.rust),
            mock.patch.object(sys, "argv", ["check-parts.py", *arguments]),
            contextlib.redirect_stdout(output),
        ):
            try:
                check_parts.main()
            except SystemExit as stop:
                return stop.code, output.getvalue()
        return 0, output.getvalue()

    def assert_fails(self, line):
        code, output = self.run_check()
        self.assertTrue(code)
        self.assertIn(line, output.splitlines())

    def test_complete_list_passes_and_names_what_runs_by_hand(self):
        code, output = self.run_check()
        self.assertEqual(code, 0, output)
        self.assertIn("Not in CI: guided.ts. Only on request.", output)

    def test_file_without_a_part_fails(self):
        self.rust.add("missed")
        self.write("missed.ts", NAMED)
        self.assert_fails("Rust test missed: belongs to no part")
        self.assert_fails("browser file missed.ts: belongs to no part")

    def test_file_in_two_parts_fails(self):
        self.parts["rust"][1]["tests"].append("core")
        self.parts["browser"].append({"part": "again", "tests": ["demo.ts"], "workers": 1})
        self.assert_fails("Rust test core: listed 2 times")
        self.assert_fails("browser file demo.ts: listed 2 times")

    def test_name_without_a_file_fails(self):
        self.parts["rust"][0]["tests"].append("gone")
        self.parts["browser"][0]["tests"].append("gone.ts")
        self.assert_fails("Rust test gone: listed, but it does not exist")
        self.assert_fails("browser file gone.ts: listed, but it does not exist")

    def test_empty_part_fails(self):
        self.parts["rust"].append({"part": "none", "tests": []})
        self.parts["browser"].append({"part": "none", "tests": [], "workers": 1})
        self.assert_fails("rust part none: has no tests")
        self.assert_fails("browser part none: has no tests")

    def test_nothing_to_run_fails(self):
        self.parts["rust"] = []
        self.rust = set()
        self.assert_fails("rust: has no parts")
        self.assert_fails("no Rust test found")

    def test_unusual_ways_to_load_test_are_not_missed(self):
        ways = {
            "namespace.ts": "import * as pw from '@playwright/test'\npw.test('x', () => {})\n",
            "default.ts": "import pw from '@playwright/test'\nconst { test } = pw\n",
            "dynamic.mjs": "const { test } = await import('@playwright/test')\n",
            "wrapper.tsx": "import { scenario } from './flow'\n",
            "deep/folder.ts": "import { it } from '../flow'\n",
        }
        for name, text in ways.items():
            with self.subTest(name):
                self.write(name, text)
                self.assert_fails(f"browser file {name}: belongs to no part")

    def test_helper_with_tests_fails(self):
        ways = [
            NAMED,
            "import * as pw from '@playwright/test'\npw.test('x', () => {})\n",
            "import pw from '@playwright/test'\n",
            "import pw, { expect } from '@playwright/test'\n",
            "const { test } = await import('@playwright/test')\n",
            "const pw = require('playwright/test')\n",
            "export { test } from '@playwright/test'\n",
            "export * from '@playwright/test'\n",
            "import { test } from './demo'\n",
        ]
        for text in ways:
            with self.subTest(text):
                self.write("flow.ts", text)
                self.assert_fails("browser file flow.ts: listed under helpers, but it can load test")

    def test_helper_may_use_the_rest_of_playwright(self):
        self.write("flow.ts", "import {\n  errors, expect,\n  type Page,\n} from '@playwright/test'\nimport type { Locator } from \"@playwright/test\"\n")
        code, output = self.run_check()
        self.assertEqual(code, 0, output)

    def test_by_hand_needs_a_reason(self):
        for reason in ("", "  "):
            self.parts["by_hand"][0]["reason"] = reason
            self.assert_fails("browser file guided.ts: by_hand without a reason")

    def test_name_with_pattern_characters_fails(self):
        self.write("a[1].ts", NAMED)
        self.parts["browser"][0]["tests"].append("a[1].ts")
        self.assert_fails("a[1].ts: unusual characters in the name")

    def test_filter_takes_only_the_exact_file(self):
        for name in ("simple_demo.ts", "other.ts"):
            self.write(name, NAMED)
        self.parts["browser"].append({"part": "two", "tests": ["simple_demo.ts", "other.ts"], "workers": 1})
        code, output = self.run_check("--jobs")
        self.assertEqual(code, 0, output)
        files = ["demo.ts", "simple_demo.ts", "other.ts", "another.ts", "Demo.ts", "deep/demo.ts", "e2e/demo.ts", "demo.tsx", "demo_ts"]
        taken = []
        for part in json.loads(output)["browser"]:
            self.assertEqual((part["filter"][0], part["filter"][-1]), ("/", "/"))
            pattern = part["filter"][1:-1]
            taken.append([name for name in files if re.search(pattern, f"/work/web-flasher/e2e/{name}")])
        self.assertEqual(taken, [["demo.ts"], ["simple_demo.ts", "other.ts"]])


if __name__ == "__main__":
    unittest.main()
