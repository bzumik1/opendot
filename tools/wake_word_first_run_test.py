#!/usr/bin/env python3
import collections
import importlib.util
import pathlib
import random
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

    def verdict(self, rows, soaked):
        return next(line for line in run.score(rows, soaked, 3) if line.startswith("verdict"))

    def test_better_needs_fewer_misses_no_more_accepts_and_the_whole_plan(self):
        long = {"opendot": (4, 1000), "alexa": (4, 1000)}
        better = {"opendot": 0.02, "alexa": 0.15}
        self.assertIn("better", self.verdict(filled(better), long))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.1, "alexa": 0.1}), long))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.15, "alexa": 0.02}), long))
        self.assertIn("not shown", self.verdict(filled(better, people=19), long))
        part = [row for row in filled(better) if row["condition"] != "far"]
        self.assertIn("not shown", self.verdict(part, long))
        short = {"opendot": (0, 24), "alexa": (0, 24)}
        self.assertIn("not shown", self.verdict(filled(better), short))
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


if __name__ == "__main__":
    unittest.main()
