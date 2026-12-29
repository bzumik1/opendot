#!/usr/bin/env python3
import collections
import datetime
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
        row["language"] = "Czech" if int(row["person"][1:]) % 2 else "English"
    return rows


def log(*texts, day="Dec 26", first=0):
    return [
        f"{day} 21:{at // 60:02}:{at % 60:02} opendot daemon.info opendot-agent: {text}\n"
        for at, text in enumerate(texts, first)
    ]


START = "wake: listening"
NEAR = datetime.datetime(2026, 12, 26)
HEARD = 'wake: heard "Okay Nabu", probability 249 of 255, started'
AGENT = "supervisor: starting with the key in /etc/opendot/api.key, encrypted and reachable on the network"


def stop(ms):
    return f"wake: not listening, armed for {ms} ms"


def blue(number):
    return f"voice: run {number} blue written after 41 ms, the wake word is kept for the check"


def hit(number, ms, *after):
    return [START, f"wake: run {number}", stop(ms), HEARD, blue(number), *after]


def count(*pieces, near=NEAR, **options):
    lines = run.hours([(str(at), piece) for at, piece in enumerate(pieces)], near, **options)
    found = {}
    for line in lines:
        name, text = line.split(": ", 1)
        found.setdefault(name, []).append(text)
    total = found.pop("total")[0]
    numbers = [int(word) for word in total.replace(",", "").split() if word.isdigit()]
    return (
        numbers[0],
        len(found.get("light-up", [])),
        found,
        dict(zip(("lit", "dark", "refused", "holes", "lives"), numbers[1:])),
    )


class Hours(unittest.TestCase):
    def test_a_hit_ends_its_own_stretch_wherever_its_blue_line_arrives(self):
        texts = [START, "wake: run 1", stop(400), HEARD, START, blue(1), stop(70)]
        for at in (2, 3, 4, 5, 6):
            moved = [text for text in texts if text != blue(1)]
            moved.insert(at, blue(1))
            ms, lit, found, _ = count(log(AGENT, *moved, START, stop(0)))
            self.assertEqual((ms, lit), (470, 1))
            place = "Dec 26 21:00:04, run 1" if at == 2 else "Dec 26 21:00:03, run 1"
            self.assertEqual(found["light-up"], [place])

    def test_a_light_that_comes_before_the_end_of_its_stretch_is_not_open_any_more(self):
        early = log(START, "wake: run 1", blue(1), stop(300), HEARD)
        self.assertEqual(count(early)[:2], (300, 1))
        self.assertEqual(count(early, log(START, stop(7), first=50))[:2], (307, 1))

    def test_a_hit_that_started_a_run_without_its_number_is_no_quiet_time(self):
        ms, lit, found, _ = count(log(START, stop(9), HEARD, START, stop(5)))
        self.assertEqual((ms, lit), (5, 0))
        self.assertIn("without a number", found["not counted"][0])

    def test_a_piece_that_ends_within_a_line_still_joins(self):
        whole = log(*hit(1, 300), START, stop(5000))
        expected = count(whole)
        self.assertEqual(expected[:2], (5300, 1))
        for lines in range(1, len(whole)):
            for kept in range(len(whole[lines])):
                self.assertEqual(count([*whole[:lines], whole[lines][:kept]], whole), expected)
        with self.assertRaises(SystemExit):
            count([whole[0][:-1]], whole)

    def test_a_torn_line_that_was_given_an_end_is_refused(self):
        whole = log("test: begin a", *hit(1, 300), START, stop(5000), "test: end a")
        with self.assertRaises(SystemExit):
            count([*whole[:6], whole[6][:-6] + "\n"], whole[1:], names=["a"])

    def test_the_last_hit_before_a_restart_keeps_its_own_duration(self):
        for end in (AGENT, "supervisor: agent exited with status 1 after 90 s; starting again in 2 s"):
            ms, lit, _, totals = count(log(*hit(1, 400), end, *hit(1, 5000), START, stop(1)))
            self.assertEqual((ms, lit, totals["lives"]), (5401, 2, 1))

    def test_a_stretch_without_its_beginning_or_its_end_does_not_count(self):
        ms, _, found, _ = count(log(stop(9000), START, stop(5), START, START, stop(6), START, AGENT, START))
        self.assertEqual(ms, 11)
        self.assertEqual(len(found["not counted"]), 4)
        self.assertIn("21:00:00: no beginning", found["not counted"][0])

    def test_overlapping_pieces_count_once(self):
        whole = log(AGENT, *hit(1, 100), START, stop(20), START, stop(20), *hit(2, 3), START, stop(7))
        expected = count(whole)
        self.assertEqual(expected[:2], (150, 2))
        for begin in range(1, len(whole)):
            for end in range(begin + 1, len(whole) + 1):
                self.assertEqual(count(whole[:end], whole[begin:]), expected, (begin, end))
        self.assertEqual(count(whole, whole), expected)
        self.assertEqual(count(whole, whole[-3:]), expected)
        same = [line for text in (START, stop(3)) * 3 for line in log(text)]
        self.assertEqual(count(same, same)[0], 9)

    def test_time_between_pieces_that_do_not_overlap_is_a_hole(self):
        whole = log(AGENT, START, stop(3_600_000), START, stop(3_600_000), START, stop(8))
        ms, _, found, totals = count(whole[:4], whole[4:])
        self.assertEqual((ms, totals["holes"]), (3_600_008, 1))
        self.assertEqual(len(found["not counted"]), 2)
        self.assertEqual(count(whole[:4], whole[3:])[0], 7_200_008)

    def test_a_run_is_not_joined_over_a_hole_or_a_restart(self):
        whole = log(*hit(1, 400), START, stop(5))
        ms, lit, found, _ = count(whole[:4], whole[4:])
        self.assertEqual((ms, lit), (5, 0))
        self.assertIn("whether run 1 lit", found["not counted"][0])
        ms, lit, _, totals = count(log(START, "wake: run 1", stop(9), HEARD, AGENT, blue(1), START, stop(5)))
        self.assertEqual((ms, lit, totals["dark"]), (14, 0, 1))
        ms, _, found, totals = count(log(START, "wake: run 1", stop(9), HEARD, AGENT))
        self.assertEqual((ms, totals["dark"], "not counted" in found), (9, 1, False))

    def test_a_run_counts_as_soon_as_the_log_shows_how_it_went_on(self):
        self.assertEqual(count(log(*hit(1, 9)))[:2], (9, 1))
        dark = [START, "wake: run 1", stop(9), HEARD, START]
        for later in (["wake: run 2"], [stop(0), "test: begin a"], [stop(0), "test: end a"], [AGENT]):
            ms, lit, _, totals = count(log(*dark, *later))
            self.assertEqual((ms, lit, totals["dark"]), (9, 0, 1), later)

    def test_a_blue_line_that_may_lie_in_a_hole_takes_its_stretch_out(self):
        first = log("test: begin a", START, "wake: run 1", stop(300), HEARD, START, stop(20), START)
        ms, lit, found, totals = count(first, log(blue(1), stop(500), "test: end a", first=9), names=["a"])
        self.assertEqual((ms, lit, totals["dark"]), (20, 0, 0))
        self.assertIn("whether run 1 lit", found["not counted"][1])
        twice = [START, "wake: run 1", stop(300), HEARD]
        ms, lit, _, totals = count([line.replace(":0", ":1") for line in log(*twice, AGENT, *twice)])
        self.assertEqual((ms, lit, totals["dark"]), (300, 0, 1))

    def test_a_run_without_a_light_and_a_refused_hit_are_listed_apart(self):
        refused = 'wake: heard "Okay Nabu", probability 249 of 255, refused, busy'
        ms, lit, found, totals = count(
            log(
                START,
                "wake: run 4",
                stop(9),
                HEARD,
                START,
                stop(8),
                refused,
                "voice: run 5 blue written after 3 ms, x",
                START,
                stop(1),
                AGENT,
            )
        )
        self.assertEqual((ms, lit, totals["dark"], totals["refused"]), (18, 0, 1, 1))
        self.assertEqual(found["refused"], ["Dec 26 21:00:06"])

    def test_counting_stops_at_the_planned_hour_and_leaves_out_what_came_after(self):
        texts = [*hit(1, 1_800_000), *hit(2, 1_800_000), *hit(3, 10), START, stop(5)]
        self.assertEqual(count(log(*texts), most=1)[:2], (3_600_000, 2))
        texts = [*hit(1, 1_800_000), *hit(2, 1_800_001), START, stop(5)]
        self.assertEqual(count(log(*texts), most=1)[:2], (3_600_000, 1))
        self.assertEqual(count(log(*texts), most=2)[:2], (3_600_006, 2))

    def test_nothing_after_the_planned_hour_enters_the_numbers(self):
        refused = 'wake: heard "Okay Nabu", probability 249 of 255, refused, busy'
        texts = [START, stop(1_800_000), refused, START, stop(1_800_000), refused]
        after = [START, stop(5), refused, stop(9), refused]
        _, _, found, totals = count(log(*texts) + log(*after, day="Dec 27"), most=1)
        self.assertEqual((totals["refused"], found["day"]), (2, ["Dec 26, 1.00 hours, 0 light-ups"]))
        self.assertEqual(found["refused outside a whole stretch"], ["Dec 27 21:00:04"])
        _, _, _, totals = count(log(START, stop(3_600_001), refused), most=1)
        self.assertEqual(totals["refused"], 0)

    def test_only_what_lies_in_the_chosen_windows_counts(self):
        texts = [
            *hit(1, 100),
            "test: begin one",
            *hit(2, 20),
            START,
            stop(3),
            "test: end one",
            START,
            "test: begin two",
            stop(1000),
            *hit(3, 5),
            START,
            "test: end two",
            stop(2000),
            "test: begin three",
        ]
        whole = log(*texts)
        self.assertEqual(count(whole)[:2], (3128, 3))
        self.assertEqual(count(whole, names=["one"])[:2], (23, 1))
        self.assertEqual(count(whole, names=["two"])[:2], (5, 1))
        self.assertEqual(count(whole, names=["one", "two"])[:2], (28, 2))
        self.assertEqual(count(whole[:12], whole[9:], names=["one", "two"])[:2], (28, 2))
        for name in ("three", "four"):
            with self.assertRaises(SystemExit):
                count(whole, names=[name])
        for more in (["test: begin one"], ["test: end one"], ["test: begin one", "test: end one"]):
            with self.assertRaises(SystemExit):
                count(whole + log(*more, first=50), names=["one"])

    def placed(self, lines, *seen, **options):
        return count(lines, other=seen, **options)[2]["other device"][0]

    def test_the_other_device_is_counted_in_the_same_time(self):
        whole = log(START, day="Dec 31", first=1770) + log(stop(120_000), day="Dec 31", first=1891)
        whole += log(START, stop(200_000), first=2400, day="Dec 31")
        for time, name in (
            ("21:29:27", "outside"),
            ("21:29:28", "unclear"),
            ("21:29:33", "unclear"),
            ("21:29:34, film", "counted"),
            ("21:31:27", "counted"),
            ("21:31:28", "unclear"),
            ("21:31:33", "unclear"),
            ("21:31:34", "outside"),
            ("21:30", "counted"),
            ("21:29", "unclear"),
            ("21:31", "unclear"),
            ("21:27", "outside"),
        ):
            self.assertIn(f"1 {name}", self.placed(whole, f"Dec 31 {time}"), time)
        found = count(whole, other=["Dec 31 21:30:00", "", "Dec 31 21:30"])[2]
        self.assertEqual(found["other device"], ["2 counted, 0 unclear, 0 outside"])
        with self.assertRaises(SystemExit):
            count(whole, other=["yesterday"])

    def test_no_time_or_less_than_a_minute_never_holds_a_light_of_the_other_device(self):
        nothing = log("test: begin a", START, stop(0), "test: end a")
        self.assertIn("2 outside", self.placed(nothing, "Dec 26 21:00:02", "Dec 26 21:00", names=["a"]))
        short = log(START) + log(stop(59_000), first=119)
        self.assertIn("0 counted, 1 unclear", self.placed(short, "Dec 26 21:01"))
        tiny = log(START, stop(900))
        self.assertIn("0 counted, 1 unclear", self.placed(tiny, "Dec 26 21:00:01"))

    def test_a_clock_that_moved_leaves_the_other_device_unclear(self):
        ahead = log(START) + log(stop(60_000), first=600)
        self.assertIn("0 counted, 2 unclear", self.placed(ahead, "Dec 26 21:01:30", "Dec 26 21:09:30"))
        little = log(START) + log(stop(600_000), first=616)
        self.assertIn("0 counted, 1 unclear", self.placed(little, "Dec 26 21:05"))
        steady = log(START) + log(stop(600_000), first=602)
        self.assertIn("1 counted, 0 unclear", self.placed(steady, "Dec 26 21:05"))

    def test_a_clock_that_moved_around_the_planned_hour_leaves_the_other_device_unclear(self):
        lines = log("test: begin a", START) + [
            line.replace(" 21:00:0", " 23:00:1") for line in log(stop(7_200_000), "test: end a", first=7)
        ]
        self.assertIn("0 counted, 1 unclear", self.placed(lines, "Dec 26 22:00:09", most=1, names=["a"]))
        cut = {"from": "Dec 26 21:00:00", "to": "Dec 26 23:00:05", "ms": 7_200_000}
        (surely, possible) = run.heard(run.cut([cut], run.HOUR, NEAR)[0], NEAR)
        hour = NEAR + datetime.timedelta(hours=22)
        self.assertEqual(surely[1], hour)
        self.assertEqual(possible[1], hour + datetime.timedelta(seconds=6))

    def test_times_that_the_clock_of_the_unit_passed_twice_are_refused(self):
        once = log("test: begin a", START) + log(stop(300_000), first=302)
        twice = once + log(START, first=304) + log(stop(300_000), first=66) + log("test: end a", first=360)
        self.assertEqual(count(twice, names=["a"])[0], 600_000)
        with self.assertRaises(SystemExit):
            self.placed(twice, "Dec 26 21:03", names=["a"])
        with self.assertRaises(SystemExit):
            self.placed(log(START, first=9) + log(stop(1)), "Dec 26 21:03")
        other = [*once, *log("test: end a", first=303)]
        later = log("test: begin b", START, first=600) + log(stop(60_000), "test: end b", first=662)
        self.assertIn("1 counted", self.placed(other + later, "Dec 26 21:03", names=["a", "b"]))
        self.assertIn("1 counted", self.placed(other + later, "Dec 26 21:03", names=["a"]))
        for again in (log(AGENT, first=200), [line.replace(" 21:1", " 21:0") for line in later]):
            with self.assertRaises(SystemExit):
                self.placed(other + again, "Dec 26 21:03", names=["a"])
        early = log(AGENT, day="Jan  1") + other
        self.assertIn("1 counted", self.placed(early, "Dec 26 21:03", names=["a"]))

    def test_the_other_device_is_placed_by_the_real_calendar(self):
        def night(first, last, ms):
            return [
                log(START, day=first)[0].replace("21:00:00", "23:00:00"),
                log(stop(ms), day=last)[0].replace("21:00:00", "01:00:00"),
            ]

        year = night("Dec 31", "Jan  1", 7_199_000)
        self.assertIn("2 counted", self.placed(year, "Dec 31 23:30:00", "Jan 1 00:30"))
        spring = night("Feb 28", "Mar  1", 7_199_000)
        near = datetime.datetime(2027, 2, 20)
        self.assertIn("2 counted", self.placed(spring, "Feb 28 23:59:30", "Mar 1 00:30", near=near))
        with self.assertRaises(SystemExit):
            self.placed(spring, "Feb 29 12:00", near=near)
        leap = night("Feb 29", "Mar  1", 7_199_000)
        self.assertIn("1 counted", self.placed(leap, "Feb 29 23:59:30", near=datetime.datetime(2028, 3, 9)))

    def test_the_time_after_the_planned_hour_is_cut_off_for_the_other_device_too(self):
        whole = log(START) + [line.replace(" 21:", " 23:") for line in log(stop(7_200_000), first=1)]
        found = count(whole, most=1, other=["Dec 26 21:30:00", "Dec 26 22:30:00"])[2]
        self.assertEqual(found["other device"], ["1 counted, 0 unclear, 1 outside"])
        self.assertEqual(found["other device, outside"], ["Dec 26 22:30:00"])
        cut = run.cut([{"from": "Dec 26 20:00:00", "to": "Dec 26 21:00:03", "ms": 3_600_999}], 3_600_000, NEAR)
        self.assertEqual((cut[0]["to"], cut[0]["end"].microsecond), ("Dec 26 21:00:02", 1000))

    def test_days_are_listed_and_other_lines_are_left_out(self):
        other = ["Dec 26 21:00:00 opendot daemon.info sshd: wake: listening\n", "text\n"]
        lines = log(*hit(1, 1_800_000)) + other + log(START, stop(3_600_000), "voice: run 1 idle", day="Dec 27")
        ms, _, found, _ = count(lines)
        self.assertEqual(ms, 5_400_000)
        self.assertEqual(found["day"], ["Dec 26, 0.50 hours, 1 light-ups", "Dec 27, 1.00 hours, 0 light-ups"])
        night = log(START) + log(stop(3_600_000), day="Dec 27")
        self.assertEqual(count(night)[2]["day"], ["Dec 27, 1.00 hours, 0 light-ups"])
        with self.assertRaises(SystemExit):
            run.hours([("empty", other)], NEAR)

    def test_the_program_reads_the_pieces(self):
        with tempfile.TemporaryDirectory() as folder:
            name = pathlib.Path(folder) / "piece"
            name.write_text("".join(log(*hit(1, 7_200_000), START, stop(1))))
            done = subprocess.run(
                [sys.executable, "-I", path, "hours", "--near", "2026-12-26", "--stop", "2", name],
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn("total: 7200000 ms = 2.00 hours, 1 light-ups", done.stdout)
            last = log(stop(7_200_000), HEARD, blue(1), "test: end main", START, stop(1))
            last = [line.replace(" 21:", " 23:") for line in last]
            name.write_text("".join(log("test: begin main", START, "wake: run 1") + last))
            seen = pathlib.Path(folder) / "seen"
            seen.write_text("Dec 26 21:30\n")
            words = [
                sys.executable,
                "-I",
                path,
                "hours",
                "--near",
                "2026-12-26",
                "--window",
                "main",
                "--other",
                seen,
                name,
            ]
            done = subprocess.run(words, capture_output=True, text=True, check=True)
            self.assertIn("total: 7200000 ms = 2.00 hours, 1 light-ups", done.stdout)
            self.assertIn("other device: 1 counted", done.stdout)


class Plan(unittest.TestCase):
    def test_every_person_gets_each_condition_equally_on_both_devices_and_places(self):
        for repeats in (2, 4, 6):
            rows = run.plan(20, repeats, 7)
            self.assertEqual(len(rows), 20 * repeats * 4 * 2)
            cells = collections.Counter((r["person"], r["condition"], r["device"]) for r in rows)
            self.assertEqual(set(cells.values()), {repeats})
            sides = collections.Counter((r["person"], r["condition"], r["device"], r["left"]) for r in rows)
            self.assertEqual(set(sides.values()), {repeats // 2})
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

    def verdict(self, rows, soaked, missing=0, hours=1000, repeats=6):
        return next(line for line in run.score(rows, missing, soaked, repeats, hours, 3) if line.startswith("verdict"))

    def test_the_claim_needs_fewer_misses_few_false_light_ups_and_the_whole_plan(self):
        long = {"opendot": (4, 1000, 0), "alexa": (4, 1000, 0)}
        better = {"opendot": 0.02, "alexa": 0.15}
        self.assertTrue(self.verdict(filled(better), long).startswith("verdict: fewer missed light-ups"))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.1, "alexa": 0.1}), long))
        self.assertIn("not shown", self.verdict(filled({"opendot": 0.15, "alexa": 0.02}), long))
        self.assertIn("19 of at least 20", self.verdict(filled(better, people=19), long))
        part = [row for row in filled(better) if row["condition"] != "far"]
        self.assertIn("no trial of far", self.verdict(part, long))
        self.assertIn("1 planned trials", self.verdict(filled(better), long, missing=1))
        short = {"opendot": (0, 24, 0), "alexa": (0, 24, 0)}
        self.assertIn("withheld", self.verdict(filled(better), short))
        for hours in (336, 999, 1001):
            self.assertIn("1000 hours of listening instead", self.verdict(filled(better), long, hours=hours))
        self.assertIn("4 of at least 6 repeats", self.verdict(filled(better, repeats=4), long, repeats=4))
        uneven = {"opendot": (0, 336, 0), "alexa": (0, 1, 0)}
        self.assertIn("same time", self.verdict(filled(better), uneven))
        for noisy in ((60, 1000, 0), (4, 1000, 56)):
            self.assertIn("not shown", self.verdict(filled(better), {"opendot": noisy, "alexa": (4, 1000, 0)}))
        self.assertIn(
            "not shown",
            self.verdict(filled(better), {"opendot": (60, 1000, 0), "alexa": (4, 1000, 56)}),
        )

    def test_half_of_the_people_speak_czech_and_everybody_has_a_first_language(self):
        quiet = {"opendot": (4, 1000, 0), "alexa": (4, 1000, 0)}
        rows = filled({"opendot": 0.02, "alexa": 0.15})
        lines = run.score(rows, 0, quiet, 6, 1000, 3)
        self.assertEqual(sum(", Czech: " in line and "10 people" in line for line in lines), 2)
        for language, reason in (
            ("", "1 people without a first language"),
            ("Slovak", "less than half"),
        ):
            changed = [row | {"language": language} if row["person"] == "P01" else row for row in rows]
            self.assertIn(reason, self.verdict(changed, quiet))

    def test_commands_that_fail_stand_in_the_verdict(self):
        rows = filled({"opendot": 0.02, "alexa": 0.15})
        for row in rows:
            row["failed"] = int(row["device"] == "opendot")
        verdict = self.verdict(rows, {"opendot": (4, 1000, 0), "alexa": (4, 1000, 0)})
        self.assertTrue(verdict.endswith("not part of it: 100.0% and 0.0%"), verdict)

    def test_a_person_with_one_device_is_left_out_and_the_verdict_is_withheld(self):
        quiet = {"opendot": (4, 1000, 0), "alexa": (4, 1000, 0)}
        rows = filled({"opendot": 0.02, "alexa": 0.15})
        part = [row for row in rows if (row["person"], row["device"], row["condition"]) != ("P01", "alexa", "far")]
        lines = run.score(part, 6, quiet, 6, 1000, 3)
        self.assertEqual([", 19 people, 228 trials" in line for line in lines if ", far: " in line], [True, True])
        self.assertEqual([", 20 people" in line for line in lines if ", all: " in line], [True, True])
        self.assertIn("6 planned trials without a result", lines[-1])
        alone = [row for row in rows if row["device"] == "opendot"]
        self.assertIn("nobody has results with both", self.verdict(alone, quiet, missing=480))

    def test_an_exact_tie_is_not_shown(self):
        rows = run.plan(20, 6, 20261226)
        misses = {("alexa", person): 1 for person in range(1, 6)} | {("opendot", 6): 4, ("alexa", 6): 3}
        for row in rows:
            key = row["device"], int(row["person"][1:])
            misses[key] = misses.get(key, 0) - 1
            row["missed"] = row["failed"] = int(misses[key] >= 0)
            row["language"] = "Czech"
        quiet = {device: (0, 336, 0) for device in run.DEVICES}
        lines = run.score(rows, 0, quiet, 6, 336, 20261226)
        self.assertIn("missed +0.0%", lines[-2])
        self.assertTrue(lines[-1].startswith("verdict: not shown"), lines[-1])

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
        plan = [{key: str(value) for key, value in row.items()} for row in run.plan(20, 6, 20261226)]
        hits = {"opendot": "1", "alexa": "0"}
        said = {row["person"]: ("Czech", "English")[int(row["person"][1:]) % 2] for row in plan}
        self.rows = [
            row
            | {
                "woke": hits[row["device"]],
                "right": hits[row["device"]],
                "language": said[row["person"]],
            }
            for row in plan
        ]
        self.frozen = self.tool("plan").stderr.split()[-1]

    def tool(self, *words, seed="20261226"):
        words = [sys.executable, "-IB", str(path), *words, "--seed", seed]
        return subprocess.run(words, capture_output=True, text=True, check=False)

    def judged(self, sheet, soaked, *options, frozen=None, seed="20261226"):
        with tempfile.TemporaryDirectory() as name:
            files = [pathlib.Path(name) / title for title in ("sheet", "soak")]
            for file, text in zip(files, (sheet, soaked)):
                file.write_text(text)
            words = ("score", *map(str, files), "--frozen", frozen or self.frozen, *options)
            done = self.tool(*words, seed=seed)
        return done.stdout.splitlines()[-1] if done.returncode == 0 else done.stderr.strip()

    def scored(self, rows, soaked="opendot,336,0,0\nalexa,336,0,0\n"):
        return self.judged(run.written(rows), "device,hours,accepts,unclear\n" + soaked)

    def test_only_the_whole_plan_gets_a_verdict(self):
        claim = "fewer missed light-ups than this Echo, with false light-ups within +0.02 an hour"
        wrong = "Commands without a right answer, not part of it: 0.0% and 100.0%"
        self.assertEqual(self.scored(self.rows), f"verdict: {claim}. {wrong}")
        kept, conditions = {}, list(run.CONDITIONS)
        for row in self.rows:
            if row["condition"] == conditions[int(row["person"][1:]) % 4]:
                kept.setdefault((row["person"], row["device"]), row)
        self.assertEqual(len(kept), 40)
        self.assertIn("920 planned trials without a result", self.scored(list(kept.values())))
        empty = [self.rows[0] | {"woke": "", "right": ""}, *self.rows[1:]]
        self.assertIn("1 planned trials without a result", self.scored(empty))
        self.assertIn("same time", self.scored(self.rows, "opendot,336,0,0\nalexa,1,0,0\n"))
        for hours in (100, 1000):
            both = f"opendot,{hours},0,0\nalexa,{hours},0,0\n"
            self.assertIn(
                f"{hours} hours of listening instead of the planned 336",
                self.scored(self.rows, both),
            )

    def test_a_sheet_that_is_not_the_plan_is_refused(self):
        first, *rest = self.rows
        other = "opendot" if first["device"] == "alexa" else "alexa"
        for field, value in {
            "person": "P02" if first["person"] == "P01" else "P01",
            "left": "nobody",
            "condition": "loud",
            "device": other,
            "say": "something else",
            "answer": "1",
        }.items():
            self.assertIn(f"{field} is not the planned one", self.scored([first | {field: value}, *rest]))
        self.assertIn("appears twice", self.scored([*self.rows, first]))
        self.assertIn("not in the plan", self.scored([first | {"number": "961"}, *rest]))
        self.assertIn("two first languages", self.scored([first | {"language": "Slovak"}, *rest]))
        self.assertIn("must be 0 or 1", self.scored([first | {"woke": ""}, *rest]))
        self.assertIn("without a reaction", self.scored([first | {"woke": "0", "right": "1"}, *rest]))

    def test_a_line_left_empty_needs_no_language(self):
        first, *rest = self.rows
        empty = first | {"woke": "", "right": ""}
        for rows in ([empty | {"language": ""}, *rest], [*rest, empty | {"language": ""}], [empty, *rest]):
            text = self.scored(rows)
            self.assertNotIn("two first languages", text)
            self.assertIn("verdict", text)
        self.assertIn("two first languages", self.scored([empty | {"language": "Slovak"}, *rest]))
        self.assertIn("two first languages", self.scored([first | {"language": ""}, *rest]))

    def test_only_what_was_frozen_is_scored(self):
        text, soaked = (
            run.written(self.rows),
            "device,hours,accepts,unclear\nopendot,336,0,0\nalexa,336,0,0\n",
        )
        self.assertIn("verdict: fewer", self.judged(text, soaked))
        for options in (
            ("--people", "19"),
            ("--people", "40"),
            ("--repeats", "2"),
            ("--hours", "1000"),
        ):
            self.assertIn("plan that was frozen", self.judged(text, soaked, *options))
        self.assertIn("even number of repeats", self.tool("plan", "--repeats", "7").stderr)
        self.assertIn("plan that was frozen", self.judged(text, soaked, seed="1"))
        self.assertIn("plan that was frozen", self.judged(text, soaked, frozen="0" * 64))
        other = self.tool("plan", "--hours", "400").stderr.split()[-1]
        self.assertNotEqual(other, self.frozen)
        self.assertIn("instead of the planned 400", self.judged(text, soaked, "--hours", "400", frozen=other))

    def test_a_file_with_other_columns_is_refused(self):
        soaked = "device,hours,accepts,unclear\nopendot,336,0,0\nalexa,336,0,0\n"
        header, *lines = run.written(self.rows).splitlines()
        twice = "\n".join([header + ",woke,right", *(line + ",0,0" for line in lines)])
        self.assertIn("first line must be exactly", self.judged(twice, soaked))
        self.assertIn("first line must be exactly", self.judged("", soaked))
        self.assertIn("first line must be exactly", self.judged("\n".join(lines), soaked))
        for broken in (lines[0] + ",1", lines[0].rsplit(",", 1)[0]):
            text = "\n".join([header, broken, *lines[1:]])
            self.assertIn("does not have 11 columns", self.judged(text, soaked))
        text = run.written(self.rows)
        double = "device,hours,accepts,accepts\nopendot,336,90,0\nalexa,336,0,0\n"
        self.assertIn("first line must be exactly", self.judged(text, double))
        self.assertIn("one line per device", self.judged(text, soaked + "opendot,336,0,0\n"))


if __name__ == "__main__":
    unittest.main()
