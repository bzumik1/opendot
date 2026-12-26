#!/usr/bin/env python3
import collections
import csv
import importlib.util
import pathlib
import random
import subprocess
import sys
import tempfile
import unittest

path = pathlib.Path(__file__).with_name("wake-word-first-run.py")
spec = importlib.util.spec_from_file_location("first_run", path)
run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run)


def filled(misses, people=20, repeats=6, seed=1):
    draw = random.Random(seed)
    rows = run.plan(people, repeats, seed)
    for row in rows:
        woke = draw.random() >= misses[row["device"]]
        row["missed"] = row["failed"] = int(not woke)
    return rows


class Plan(unittest.TestCase):
    def test_every_person_gets_each_condition_equally_on_both_devices_and_places(self):
        for repeats in (2, 5, 6):
            rows = run.plan(20, repeats, 7)
            self.assertEqual(len(rows), 20 * repeats * 4 * 2)
            cells = collections.Counter((r["person"], r["condition"], r["device"]) for r in rows)
            self.assertEqual(set(cells.values()), {repeats})
            if repeats % 2 == 0:
                sides = collections.Counter((r["person"], r["device"], r["left"]) for r in rows)
                self.assertEqual(len(set(sides.values())), 1)
        first = collections.Counter(r["left"] for r in rows if int(r["number"]) % (6 * 8) == 1)
        self.assertEqual(set(first.values()), {10})

    def test_the_sheet_is_fixed_by_its_seed_and_the_answers_are_right(self):
        rows = run.plan(3, 4, 5)
        self.assertEqual(rows, run.plan(3, 4, 5))
        self.assertNotEqual(rows, run.plan(3, 4, 6))
        for row in rows:
            a, _, b = row["say"].rstrip("?").split()[-3:]
            self.assertEqual(int(a) + int(b), row["answer"])
            self.assertEqual("…" in row["say"], row["condition"] != "breath")


class Score(unittest.TestCase):
    def test_poisson_limits_are_the_published_ones(self):
        for accepts, high in ((0, 2.996), (1, 4.744), (2, 6.296), (4, 9.154), (10, 16.962)):
            self.assertAlmostEqual(run.rates(accepts, 1)[2], high, 3)
        for accepts, low in ((0, 0), (1, 0.051), (5, 1.970), (10, 5.425)):
            self.assertAlmostEqual(run.rates(accepts, 1)[0], low, 3)

    def test_poisson_limits_keep_their_order_at_any_count(self):
        for accepts in (1, 10, 100, 700, 1000, 5000):
            low, rate, high = run.rates(accepts, 336)
            self.assertLess(low, rate)
            self.assertLess(rate, high)
            around = 1.645 * accepts**0.5 / 336
            self.assertAlmostEqual((high - low) / 2 / around, 1, delta=0.12 if accepts > 9 else 0.5)

    def verdict(self, rows, soaked, missing=0, hours=336):
        return next(line for line in run.score(rows, missing, soaked, hours, 3) if line.startswith("verdict"))

    def test_better_needs_fewer_misses_no_more_accepts_and_the_whole_plan(self):
        long = {"opendot": (4, 1000), "alexa": (4, 1000)}
        better = {"opendot": 0.02, "alexa": 0.15}
        self.assertIn("better", self.verdict(filled(better), long))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.1, "alexa": 0.1}), long))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.15, "alexa": 0.02}), long))
        self.assertIn("19 of at least 20", self.verdict(filled(better, people=19), long))
        part = [row for row in filled(better) if row["condition"] != "far"]
        self.assertIn("no trial of far", self.verdict(part, long))
        self.assertIn("1 planned trials", self.verdict(filled(better), long, missing=1))
        short = {"opendot": (0, 24), "alexa": (0, 24)}
        self.assertIn("withheld", self.verdict(filled(better), short))
        self.assertIn("withheld", self.verdict(filled(better), long, hours=1001))
        uneven = {"opendot": (0, 336), "alexa": (0, 1)}
        self.assertIn("same time", self.verdict(filled(better), uneven))
        noisy = {"opendot": (60, 1000), "alexa": (4, 1000)}
        self.assertIn("not shown", self.verdict(filled(better), noisy))

    def test_people_count_and_not_trials(self):
        rows = filled({"opendot": 0, "alexa": 0})
        for row in rows:
            if row["person"] == "P01" and row["device"] == "alexa":
                row["missed"] = 1
        low, high = run.bootstrap(run.people(rows, "missed"), 3)[1:3]
        self.assertLess(low, -0.09)
        self.assertEqual(high, 0)


class Sheet(unittest.TestCase):
    def setUp(self):
        self.plan = [{key: str(value) for key, value in row.items()} for row in run.plan(20, 6, 20261226)]
        hits = {"opendot": "1", "alexa": "0"}
        self.rows = [row | {"woke": hits[row["device"]], "right": hits[row["device"]]} for row in self.plan]

    def scored(self, rows, soaked="opendot,336,0\nalexa,336,0\n", plan=None):
        with tempfile.TemporaryDirectory() as name:
            directory = pathlib.Path(name)
            for title, table in (("plan", plan or self.plan), ("sheet", rows)):
                with open(directory / title, "w", newline="") as file:
                    writer = csv.DictWriter(file, run.FIELDS)
                    writer.writeheader()
                    writer.writerows(table)
            (directory / "soak").write_text("device,hours,accepts\n" + soaked)
            files = [str(directory / title) for title in ("plan", "sheet", "soak")]
            done = subprocess.run(
                [sys.executable, "-IB", str(path), "score", *files, "--seed", "1"], capture_output=True, text=True
            )
        return done.stdout.splitlines()[-1] if done.returncode == 0 else done.stderr.strip()

    def test_only_the_whole_plan_gets_a_verdict(self):
        self.assertEqual(self.scored(self.rows), "verdict: better than this Echo in this room")
        kept, conditions = {}, list(run.CONDITIONS)
        for row in self.rows:
            if row["condition"] == conditions[int(row["person"][1:]) % 4]:
                kept.setdefault((row["person"], row["device"]), row)
        self.assertEqual(len(kept), 40)
        self.assertIn("920 planned trials without a result", self.scored(list(kept.values())))
        empty = [self.rows[0] | {"woke": "", "right": ""}, *self.rows[1:]]
        self.assertIn("1 planned trials without a result", self.scored(empty))
        self.assertIn("same time", self.scored(self.rows, "opendot,336,0\nalexa,1,0\n"))
        self.assertIn("100 of 336 planned hours", self.scored(self.rows, "opendot,100,0\nalexa,100,0\n"))

    def test_a_sheet_that_is_not_the_plan_is_refused(self):
        first, *rest = self.rows
        other = "opendot" if first["device"] == "alexa" else "alexa"
        for field, value in {
            "person": "P02" if first["person"] == "P01" else "P01", "left": "nobody", "condition": "loud",
            "device": other, "say": "something else", "answer": "1",
        }.items():
            self.assertIn(f"{field} is not the planned one", self.scored([first | {field: value}, *rest]))
        self.assertIn("appears twice", self.scored([*self.rows, first]))
        self.assertIn("not in the plan", self.scored([first | {"number": "961"}, *rest]))
        self.assertIn("two accents", self.scored([first | {"accent": "Czech"}, *rest]))
        self.assertIn("must be 0 or 1", self.scored([first | {"woke": ""}, *rest]))
        self.assertIn("without a reaction", self.scored([first | {"woke": "0", "right": "1"}, *rest]))
        self.assertIn("filled in", self.scored(self.rows, plan=self.rows))
        self.assertIn("same trials", self.scored(self.rows[1:], plan=self.plan[1:]))


if __name__ == "__main__":
    unittest.main()
