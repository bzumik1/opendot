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
            "vitest": ["unit"],
            "page": [{"part": "all", "tests": ["simple.spec.ts"], "browsers": ["chromium"]}],
            "browser": [{"part": "demo", "tests": ["demo.ts"], "workers": 3}],
            "by_hand": [{"file": "guided.ts", "reason": "Only on request."}],
            "helpers": ["flow.ts"],
        }
        self.write("demo.ts", NAMED)
        self.write("guided.ts", NAMED)
        self.write("flow.ts", "import { expect } from '@playwright/test'\n")
        self.write("simple.spec.ts", NAMED)
        self.write("../test/unit/ubi.test.ts", "")

    def write(self, name, text):
        path = self.web / "e2e" / name
        path.parent.mkdir(parents=True, exist_ok=True)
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

    def test_page_test_without_a_part_fails(self):
        self.write("missed.spec.ts", NAMED)
        self.write("deep/missed.spec.ts", NAMED)
        self.write("missed.spec.tsx", NAMED)
        self.assert_fails("page test missed.spec.ts: belongs to no part")
        self.assert_fails("page test deep/missed.spec.ts: belongs to no part")
        self.assert_fails("browser file missed.spec.tsx: belongs to no part")

    def test_page_test_listed_twice_or_gone_fails(self):
        self.parts["page"].append({"part": "again", "tests": ["simple.spec.ts", "gone.spec.ts"], "browsers": ["firefox"]})
        self.assert_fails("page test simple.spec.ts: listed 2 times")
        self.assert_fails("page test gone.spec.ts: listed, but it does not exist")

    def test_page_test_cannot_hide_among_the_other_files(self):
        self.write("hidden.spec.ts", NAMED)
        self.parts["helpers"].append("hidden.spec.ts")
        self.assert_fails("page test hidden.spec.ts: belongs to no part")
        self.assert_fails("browser file hidden.spec.ts: listed, but it does not exist")

    def test_page_part_needs_known_browsers(self):
        for browsers in ([], ["chrome"], ["chromium", "x; y"]):
            with self.subTest(browsers):
                self.parts["page"][0]["browsers"] = browsers
                self.assert_fails("page part all: needs browsers from chromium, firefox, webkit")
        del self.parts["page"][0]["browsers"]
        self.assert_fails("page part all: needs browsers from chromium, firefox, webkit")

    def test_vitest_file_outside_the_projects_fails(self):
        for name in ("test/other/a.test.ts", "test/a.test.ts", "test/unit/a.test.tsx", "test/unit/a.spec.ts", "src/core/a.test.ts", "a.test.ts"):
            with self.subTest(name):
                self.write(f"../{name}", "")
                self.assert_fails(f"vitest file {name}: belongs to no project")

    def test_file_that_can_load_vitest_tests_needs_the_right_name(self):
        ways = [
            *(f"import {{ expect, {name} }} from 'vitest'\n" for name in ("test", "it", "describe", "suite", "bench")),
            "import {\n  describe,\n} from \"vitest\"\n",
            "import * as runner from 'vitest'\n",
            'import * as runner from "vitest"\n',
            "const { test } = await import('vitest')\n",
            "export * from 'vitest'\n",
        ]
        for text in ways:
            with self.subTest(text):
                for name in ("test/unit/stages.ts", "e2e/flow.ts", "more.ts"):
                    self.write(f"../{name}", text)
                    self.assert_fails(f"vitest file {name}: belongs to no project")
                    (self.web / name).unlink()
        self.write("flow.ts", "")
        for text in ("export const image = 1\n", "import { expect, vi } from 'vitest'\n"):
            with self.subTest(text):
                self.write("../test/unit/stages.ts", text)
                code, output = self.run_check()
                self.assertEqual(code, 0, output)

    def test_built_and_installed_files_are_not_tests_of_ours(self):
        for name in ("node_modules/x/a.test.js", "dist/a.test.js", "dist-test/a.test.js"):
            self.write(f"../{name}", "")
        code, output = self.run_check()
        self.assertEqual(code, 0, output)

    def test_vitest_project_that_is_not_listed_fails(self):
        self.write("../test/device/a.test.ts", "")
        self.assert_fails("vitest file test/device/a.test.ts: belongs to no project")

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
        self.parts["page"].append({"part": "none", "tests": [], "browsers": ["chromium"]})
        self.assert_fails("page part none: has no tests")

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
        self.write("b[1].spec.ts", NAMED)
        self.parts["page"][0]["tests"].append("b[1].spec.ts")
        self.assert_fails("b[1].spec.ts: unusual characters in the name")
        self.rust.add("c; d")
        self.parts["rust"][0]["tests"].append("c; d")
        self.assert_fails("c; d: unusual characters in the name")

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

    def test_jobs_of_the_page(self):
        for name in ("install.spec.ts", "web-install.spec.ts"):
            self.write(name, NAMED)
        self.parts["page"].append({"part": "two", "tests": ["install.spec.ts"], "browsers": ["firefox"]})
        self.parts["page"].append({"part": "three", "tests": ["web-install.spec.ts"], "browsers": ["firefox"]})
        code, output = self.run_check("--jobs")
        self.assertEqual(code, 0, output)
        listed = json.loads(output)
        self.assertEqual(listed["vitest"], ["unit"])
        files = ["simple.spec.ts", "install.spec.ts", "web-install.spec.ts"]
        taken = [[name for name in files if re.search(part["filter"][1:-1], f"/work/web-flasher/e2e/{name}")] for part in listed["page"]]
        self.assertEqual(taken, [[name] for name in files])


if __name__ == "__main__":
    unittest.main()
