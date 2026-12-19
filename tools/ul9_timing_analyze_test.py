import importlib.util
import io
import pathlib
import unittest

spec = importlib.util.spec_from_file_location(
    "ul9_timing_analyze", pathlib.Path(__file__).with_name("ul9_timing_analyze.py")
)
az = importlib.util.module_from_spec(spec)
spec.loader.exec_module(az)

TRIGGER = 1_000_000_000
STEP = 5_000_000


def row(i, status=None, avail=480, before=None, after=None, trigger=TRIGGER, avail_max=None, delay=None):
    if status is None:
        status = TRIGGER + (i + 1) * STEP
    if before is None:
        before = max(status, TRIGGER + (i + 1) * STEP) + 20_000
    if after is None:
        after = before + 3_000
    if avail_max is None:
        avail_max = avail
    if delay is None:
        delay = avail
    return (
        "period index=%d before_ns=%d status_ns=%d after_ns=%d trigger_ns=%d avail=%d avail_max=%d delay=%d\n"
        % (i, before, status, after, trigger, avail, avail_max, delay)
    )


def report(rows=None, period=480, reads=3, complete=True, geometry=None, start=None, header="ul9-timing 1\n"):
    if rows is None:
        rows = [row(i) for i in range(reads)]
    if geometry is None:
        geometry = (
            "geometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 "
            "period_frames=%d periods=4 buffer_frames=%d tstamp=monotonic\n" % (period, period * 4)
        )
    if start is None:
        start = "start before_ns=%d after_ns=%d\n" % (TRIGGER - 1000, TRIGGER + 1000)
    text = header + geometry + start + "".join(rows)
    if complete is True:
        text += "complete reads=%d\n" % len(rows)
    elif complete:
        text += complete
    return text.encode("ascii")


def run(data):
    return az.analyze(az.parse(data))


def reason(data):
    with_error = None
    try:
        az.parse(data)
    except az.ReportError as error:
        with_error = str(error)
    return with_error


def flag_codes(result):
    return [code for _, code in result["flags"]]


class Valid(unittest.TestCase):
    def test_a_clean_report_has_no_flags_and_zero_residuals(self):
        result = run(report())
        self.assertEqual(result["flags"], [])
        self.assertEqual([r["pointer"] for r in result["rows"]], [480, 960, 1440])
        self.assertEqual([r["residual"] for r in result["rows"]], [0, 0, 0])
        self.assertEqual([r["naive_residual"] for r in result["rows"]], [0, 0, 0])
        self.assertEqual(result["max_bracket"], 3_000)
        self.assertEqual((result["min_age"], result["max_age"]), (20_000, 20_000))
        self.assertEqual(result["closer"], "tie")

    def test_the_smallest_and_largest_reads_and_periods(self):
        self.assertEqual(run(report(reads=1))["reads"], 1)
        self.assertEqual(run(report(reads=16))["reads"], 16)
        self.assertEqual(run(report(period=1, reads=1, rows=[row(0, avail=1, status=TRIGGER + 10_417)]))["period"], 1)
        self.assertEqual(run(report(period=4800, reads=1, rows=[row(0, avail=4800, status=TRIGGER + 50_000_000)]))["period"], 4800)

    def test_a_repeated_status_for_the_same_pointer_is_an_observation(self):
        rows = [
            row(0, avail=1152, status=TRIGGER + 12_000_000),
            row(1, avail=672, status=TRIGGER + 12_000_000, before=TRIGGER + 12_100_000),
        ]
        result = run(report(rows=rows))
        self.assertEqual([r["pointer"] for r in result["rows"]], [1152, 1152])
        self.assertEqual(result["repeats"], 1)
        self.assertEqual(result["repeats_same_pointer"], 1)
        self.assertEqual(result["flags"], [])
        self.assertEqual(result["rows"][0]["residual"], 0)

    def test_a_status_earlier_than_before_is_not_rejected(self):
        rows = [row(0, before=TRIGGER + 90_000_000, after=TRIGGER + 90_001_000)]
        result = run(report(rows=rows))
        self.assertEqual(result["rows"][0]["age"], 90_000_000 - STEP)
        self.assertEqual(flag_codes(result), [])

    def test_a_negative_residual_is_reported_and_exact(self):
        rows = [row(0, avail=480, status=TRIGGER + STEP - 1_234_567)]
        result = run(report(rows=rows))
        self.assertEqual(result["rows"][0]["residual"], -1_234_567)
        self.assertEqual(result["rows"][0]["naive_residual"], -1_234_567)
        self.assertEqual(flag_codes(result), [])
        self.assertIn("residual_ns pointer=index*period+avail min=-1234567 max=-1234567", az.render(result))

    def test_pointer_and_naive_estimates_differ(self):
        rows = [row(0, avail=960, status=TRIGGER + 2 * STEP), row(1, avail=960, status=TRIGGER + 3 * STEP)]
        result = run(report(rows=rows))
        self.assertEqual([r["residual"] for r in result["rows"]], [0, 0])
        self.assertEqual([r["naive_residual"] for r in result["rows"]], [STEP, STEP])
        self.assertEqual(result["closer"], "pointer")

    def test_the_nominal_period_boundary_is_exact(self):
        at = run(report(rows=[row(0, status=TRIGGER + 2 * STEP)]))
        self.assertEqual(at["rows"][0]["residual"], STEP)
        self.assertEqual(flag_codes(at), [])
        over = run(report(rows=[row(0, status=TRIGGER + 2 * STEP + 1)]))
        self.assertEqual(flag_codes(over), ["residual-exceeds-nominal-period"])
        low = run(report(rows=[row(0, status=TRIGGER)]))
        self.assertEqual(low["rows"][0]["residual"], -STEP)
        self.assertEqual(flag_codes(low), [])
        below = run(report(rows=[row(0, status=TRIGGER - 1)]))
        self.assertIn("residual-exceeds-nominal-period", flag_codes(below))

    def test_fractional_period_durations_are_compared_exactly(self):
        self.assertEqual(az.frames_ns(7), az.Fraction(7 * 10**9, 96000))
        within = run(report(period=7, rows=[row(0, avail=7, status=TRIGGER + 145_833)]))
        self.assertEqual(flag_codes(within), [])
        beyond = run(report(period=7, rows=[row(0, avail=7, status=TRIGGER + 145_834)]))
        self.assertEqual(flag_codes(beyond), ["residual-exceeds-nominal-period"])
        self.assertEqual(beyond["rows"][0]["residual"], 145_834 - az.frames_ns(7))

    def test_rounding_is_half_up_and_exact(self):
        self.assertEqual(az.round_ns(az.Fraction(1, 2)), 1)
        self.assertEqual(az.round_ns(az.Fraction(-1, 2)), 0)
        self.assertEqual(az.round_ns(az.Fraction(-3, 2)), -1)
        self.assertEqual(az.round_ns(az.Fraction(499, 1000)), 0)
        self.assertEqual(az.round_ns(az.Fraction(-501, 1000)), -1)

    def test_large_values_stay_exact(self):
        big = 2**62
        rows = [row(0, status=big + STEP, before=big + STEP + 5, after=big + STEP + 9, trigger=big)]
        start = "start before_ns=%d after_ns=%d\n" % (big - 1, big + 1)
        result = run(report(rows=rows, start=start))
        self.assertEqual(result["rows"][0]["residual"], 0)


class Flags(unittest.TestCase):
    def test_a_repeated_status_with_a_changed_pointer(self):
        rows = [row(0, avail=480, status=TRIGGER + STEP), row(1, avail=480, status=TRIGGER + STEP)]
        self.assertEqual(flag_codes(run(report(rows=rows))), ["repeated-status-with-pointer-change"])

    def test_a_status_that_advances_without_the_pointer(self):
        rows = [row(0, avail=960, status=TRIGGER + 2 * STEP), row(1, avail=480, status=TRIGGER + 2 * STEP + 1000, before=TRIGGER + 2 * STEP + 100_000)]
        self.assertEqual(flag_codes(run(report(rows=rows))), ["status-advanced-without-pointer"])

    def test_a_pointer_that_goes_backwards(self):
        rows = [row(0, avail=1440, status=TRIGGER + 3 * STEP), row(1, avail=480, status=TRIGGER + 3 * STEP + 1, before=TRIGGER + 3 * STEP + 100_000)]
        codes = flag_codes(run(report(rows=rows)))
        self.assertIn("pointer-went-backwards", codes)

    def test_a_step_that_deviates_from_the_pointer_step(self):
        rows = [row(0, avail=480, status=TRIGGER + STEP), row(1, avail=480, status=TRIGGER + 2 * STEP + STEP + 1)]
        codes = flag_codes(run(report(rows=rows)))
        self.assertIn("step-deviates-from-pointer-by-more-than-nominal-period", codes)
        rows = [row(0, avail=480, status=TRIGGER + STEP), row(1, avail=480, status=TRIGGER + 3 * STEP)]
        self.assertNotIn(
            "step-deviates-from-pointer-by-more-than-nominal-period", flag_codes(run(report(rows=rows)))
        )

    def test_a_status_after_the_bracket_and_before_the_trigger(self):
        rows = [row(0, status=TRIGGER + STEP, before=TRIGGER + 2000, after=TRIGGER + 3000)]
        self.assertIn("status-after-bracket", flag_codes(run(report(rows=rows))))
        rows = [row(0, status=TRIGGER - 1)]
        self.assertIn("status-before-trigger", flag_codes(run(report(rows=rows))))

    def test_avail_max_below_avail(self):
        rows = [row(0, avail_max=479)]
        self.assertEqual(flag_codes(run(report(rows=rows))), ["avail-max-below-avail"])

    def test_a_trigger_outside_the_start_bracket(self):
        start = "start before_ns=%d after_ns=%d\n" % (TRIGGER + 1, TRIGGER + 2)
        self.assertEqual(flag_codes(run(report(start=start))), ["trigger-outside-start-bracket"])

    def test_flags_do_not_change_the_exit_code_and_are_printed(self):
        out, err = io.StringIO(), io.StringIO()
        code = az.main(["x"], io.BytesIO(report(rows=[row(0, avail_max=1)])), out, err)
        self.assertEqual(code, 0)
        self.assertIn("flag index=0 avail-max-below-avail\nflags=1\n", out.getvalue())
        self.assertEqual(err.getvalue(), "")


class Malformed(unittest.TestCase):
    def rejects(self, data, part=None):
        message = reason(data)
        self.assertIsNotNone(message, data)
        if part:
            self.assertIn(part, message)

    def test_a_missing_complete_line(self):
        self.rejects(report(complete=False), "complete line missing")

    def test_a_wrong_complete_count(self):
        self.rejects(report(complete="complete reads=2\n"), "complete reads=2 but 3")
        self.rejects(report(complete="complete reads=0\n", rows=[]), "out of range")
        self.rejects(report(complete="complete reads=17\n", rows=[row(i) for i in range(17)]), "out of range")

    def test_input_after_the_complete_line(self):
        self.rejects(report() + b"complete reads=3\n", "follows the complete line")
        self.rejects(report() + b"\n", "follows the complete line")
        self.rejects(report() + report(), "follows the complete line")

    def test_empty_and_unterminated_input(self):
        self.rejects(b"", "empty")
        self.rejects(report()[:-1], "no newline")
        self.rejects(b"\n")

    def test_bytes_and_characters_outside_the_grammar(self):
        self.rejects(report().replace(b"ul9-timing 1", b"ul9-timing 1\r"), "control character")
        self.rejects(report().replace(b"avail=480", b"avail=\xc3\xa9", 1), "not ASCII")
        self.rejects(report().replace(b"avail=480", b"avail=48\x000", 1), "control character")
        self.rejects(report().replace(b"avail=480", b"avail=480\t", 1), "control character")

    def test_input_over_the_bound(self):
        self.rejects(b"x" * (az.MAX_BYTES + 1), "larger than")

    def test_main_reads_only_one_byte_past_the_bound(self):
        class Stream:
            def __init__(self):
                self.asked = []

            def read(self, n):
                self.asked.append(n)
                return b"x" * n

        stream = Stream()
        err = io.StringIO()
        self.assertEqual(az.main(["x"], stream, io.StringIO(), err), 1)
        self.assertEqual(stream.asked, [az.MAX_BYTES + 1])
        self.assertIn("larger than", err.getvalue())

    def test_header_and_geometry_grammar(self):
        self.rejects(report(header="ul9-timing 2\n"), "first line")
        self.rejects(report(header="ul9-timing 1 \n"), "first line")
        base = report().decode()
        for old, new in (
            ("card=mt-snd-card", "card=other"),
            ("device=hw:0,9", "device=hw:0,8"),
            ("format=S32_LE", "format=S16_LE"),
            ("access=interleaved", "access=mmap"),
            ("channels=6", "channels=2"),
            ("rate=96000", "rate=48000"),
            ("periods=4", "periods=3"),
            ("buffer_frames=1920", "buffer_frames=1919"),
            ("tstamp=monotonic", "tstamp=default"),
            (" tstamp=monotonic", ""),
            ("period_frames=480", "period_frames=0480"),
            ("period_frames=480 periods=4", "periods=4 period_frames=480"),
            ("card=mt-snd-card device", "card=mt-snd-card  device"),
        ):
            self.rejects(base.replace(old, new, 1).encode(), None)

    def test_period_size_range(self):
        self.rejects(report(period=0, rows=[row(0, avail=0)]))
        self.rejects(report(period=4801, rows=[row(0, avail=0)]), "out of range")

    def test_identity_is_exact(self):
        message = reason(report().replace(b"mt-snd-card", b"qemu-card"))
        self.assertIn("identity", message)
        self.assertIn("identity", reason(report().replace(b"hw:0,9", b"hw:1,0")))

    def test_number_grammar(self):
        for old, new in (
            ("avail=480", "avail=+480"),
            ("avail=480", "avail=-1"),
            ("avail=480", "avail=0480"),
            ("avail=480", "avail="),
            ("avail=480", "avail=4.8"),
            ("avail=480", "avail=0x1e0"),
            ("delay=480", "delay=-0"),
            ("delay=480", "delay=- 5"),
            ("delay=480", "delay=1e3"),
            ("index=0", "index=00"),
            ("index=0", "index=-0"),
            ("before_ns=", "before_ns=0x"),
        ):
            self.rejects(report().decode().replace(old, new, 1).encode())

    def test_extra_missing_and_reordered_fields(self):
        base = report().decode()
        self.rejects(base.replace(" delay=480", "", 1).encode())
        self.rejects(base.replace("delay=480\n", "delay=480 extra=1\n", 1).encode())
        self.rejects(base.replace("before_ns=", "status_ns=", 1).encode())
        self.rejects(base.replace("period index", "period  index", 1).encode())
        self.rejects(base.replace("start before_ns", "start  before_ns", 1).encode())

    def test_period_indexes_must_run_from_zero_in_order(self):
        rows = [row(0), row(2), row(1)]
        self.rejects(report(rows=rows), "index 2, expected 1")
        self.rejects(report(rows=[row(1), row(2)]), "index 1, expected 0")
        self.rejects(report(rows=[row(0), row(0)]), "index 0, expected 1")

    def test_numbers_beyond_the_ranges(self):
        self.rejects(report(rows=[row(0, status=2**63)]), "out of range")
        self.rejects(report(rows=[row(0, status=0)]), "out of range")
        self.rejects(report(rows=[row(0, trigger=0)]), "out of range")
        self.rejects(report(rows=[row(0, delay=2**63)]), "out of range")
        self.rejects(report(rows=[row(0, delay=-(2**63) - 1)]), "out of range")
        self.rejects(report(rows=[row(0, avail=1921)]), "exceeds the buffer")
        self.rejects(report(rows=[row(0, avail_max=1921)]), "exceeds the buffer")
        self.rejects(report(rows=[row(0, avail=10**19)]))

    def test_time_order(self):
        self.rejects(report(start="start before_ns=5 after_ns=4\n"), "start bracket")
        self.rejects(report(rows=[row(0, before=TRIGGER + 10, after=TRIGGER + 9)]), "bracket goes backwards")
        self.rejects(report(rows=[row(0, before=TRIGGER)]), "precedes the earlier bracket")
        rows = [row(0), row(1, before=row_after(0) - 1)]
        self.rejects(report(rows=rows), "precedes the earlier bracket")

    def test_status_may_repeat_but_not_go_backwards(self):
        rows = [row(0), row(1, status=TRIGGER + STEP - 1, before=row_after(0) + 10)]
        self.rejects(report(rows=rows), "status_ns goes backwards")

    def test_trigger_must_not_change(self):
        rows = [row(0), row(1, trigger=TRIGGER + 1)]
        self.rejects(report(rows=rows), "trigger_ns differs")

    def test_a_valid_report_repeated_after_garbage_is_not_accepted(self):
        self.rejects(b"noise\n" + report())

    def test_main_reports_a_rejection_on_stderr_only(self):
        out, err = io.StringIO(), io.StringIO()
        self.assertEqual(az.main(["x"], io.BytesIO(report(complete=False)), out, err), 1)
        self.assertEqual(out.getvalue(), "")
        self.assertTrue(err.getvalue().startswith("ul9-timing-analysis: rejected:"))

    def test_main_rejects_arguments(self):
        out, err = io.StringIO(), io.StringIO()
        self.assertEqual(az.main(["x", "file"], io.BytesIO(report()), out, err), 2)
        self.assertEqual(out.getvalue(), "")


def row_after(i):
    status = TRIGGER + (i + 1) * STEP
    return status + 20_000 + 3_000


class Excursions(unittest.TestCase):
    MS = 1_000_000

    def pair(self, second):
        rows = [
            row(0, avail=960, status=TRIGGER + 10 * self.MS),
            row(1, avail=960, status=TRIGGER + second),
        ]
        return run(report(period=960, rows=rows))

    def test_five_milliseconds_exactly_is_not_counted_and_one_nanosecond_more_is(self):
        at = self.pair(25 * self.MS)
        self.assertEqual([r["residual"] for r in at["rows"]], [0, 5 * self.MS])
        self.assertEqual(at["excursions"], {"residual": 0, "naive": 0, "step": 0})
        self.assertEqual(flag_codes(at), [])
        over = self.pair(25 * self.MS + 1)
        self.assertEqual(over["excursions"], {"residual": 1, "naive": 1, "step": 1})
        self.assertEqual(flag_codes(over), [])

    def test_the_negative_side_is_counted_the_same_way(self):
        self.assertEqual(self.pair(15 * self.MS)["excursions"], {"residual": 0, "naive": 0, "step": 0})
        under = self.pair(15 * self.MS - 1)
        self.assertEqual(under["excursions"], {"residual": 1, "naive": 1, "step": 1})
        self.assertEqual(flag_codes(under), [])

    def test_the_counts_are_separate_for_each_quantity(self):
        rows = [row(0, avail=960, status=TRIGGER + 15 * self.MS + 1)]
        self.assertEqual(run(report(period=960, rows=rows))["excursions"], {"residual": 1, "naive": 1, "step": 0})
        rows = [row(0, avail=960, status=TRIGGER + 5 * self.MS + 1), row(1, avail=960, status=TRIGGER + 25 * self.MS)]
        self.assertEqual(run(report(period=960, rows=rows))["excursions"], {"residual": 0, "naive": 0, "step": 1})
        rows = [row(0, avail=960, status=TRIGGER + 10 * self.MS), row(1, avail=1, status=TRIGGER + 20 * self.MS)]
        self.assertEqual(run(report(period=960, rows=rows))["excursions"], {"residual": 1, "naive": 0, "step": 1})

    def test_the_comparison_is_exact_not_rounded(self):
        result = run(report(period=960, rows=[row(0, avail=1, status=TRIGGER + 5_010_417)]))
        self.assertGreater(result["rows"][0]["residual"], 5 * self.MS)
        self.assertEqual(az.round_ns(result["rows"][0]["residual"]), 5 * self.MS)
        self.assertEqual(result["excursions"]["residual"], 1)

    def test_every_period_size_uses_the_same_fixed_threshold(self):
        small = run(report(period=48, rows=[row(0, avail=48, status=TRIGGER + 5 * self.MS + 500_001)]))
        self.assertEqual(small["excursions"]["residual"], 1)
        self.assertEqual(flag_codes(small), ["residual-exceeds-nominal-period"])
        at = run(report(period=4800, rows=[row(0, avail=4800, status=TRIGGER + 55 * self.MS)]))
        self.assertEqual(at["excursions"], {"residual": 0, "naive": 0, "step": 0})
        over = run(report(period=4800, rows=[row(0, avail=4800, status=TRIGGER + 55 * self.MS + 1)]))
        self.assertEqual(over["excursions"]["residual"], 1)
        self.assertEqual(flag_codes(over), [])

    def test_the_counts_are_printed_apart_from_the_flags(self):
        out, err = io.StringIO(), io.StringIO()
        rows = [row(0, avail=960, status=TRIGGER + 10 * self.MS), row(1, avail=960, status=TRIGGER + 25 * self.MS + 1)]
        self.assertEqual(az.main(["x"], io.BytesIO(report(period=960, rows=rows)), out, err), 0)
        lines = out.getvalue().splitlines()
        self.assertIn("excursions_over_5000000ns pointer_residual=1 naive_residual=1 pointer_step_error=1", lines)
        self.assertIn("flags=0", lines)
        self.assertEqual([line for line in lines if line.startswith("flag ")], [])


class Rendering(unittest.TestCase):
    def test_the_summary_of_the_qemu_shaped_report(self):
        rows = [
            row(0, avail=1152, status=TRIGGER + 12_000_000, before=TRIGGER + 14_000_000, after=TRIGGER + 14_040_000),
            row(1, avail=672, status=TRIGGER + 12_000_000, before=TRIGGER + 19_000_000, after=TRIGGER + 19_030_000),
        ]
        out, err = io.StringIO(), io.StringIO()
        self.assertEqual(az.main(["x"], io.BytesIO(report(rows=rows)), out, err), 0)
        lines = out.getvalue().splitlines()
        self.assertEqual(lines[0], "ul9-timing-analysis 1")
        self.assertIn("status_repeats count=1 same_pointer=1", lines)
        self.assertIn("status_age_vs_before_ns min=2000000 max=7000000", lines)
        self.assertIn("bracket_ns max=40000", lines)
        self.assertIn(
            "row index=0 pointer=1152 age_ns=2000000 bracket_ns=40000 residual_ns=0 naive_residual_ns=7000000", lines
        )
        self.assertIn(
            "row index=1 pointer=1152 age_ns=7000000 bracket_ns=30000 residual_ns=0 naive_residual_ns=2000000", lines
        )
        self.assertIn("flags=0", lines)
        self.assertTrue(lines[-1].startswith("observation only"))

    def test_the_output_is_deterministic(self):
        data = report()
        self.assertEqual(az.render(run(data)), az.render(run(data)))


if __name__ == "__main__":
    unittest.main()
