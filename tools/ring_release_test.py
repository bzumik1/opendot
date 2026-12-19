import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("ring_release", pathlib.Path(__file__).with_name("ring_release.py"))
ring_release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ring_release)

READY = "panel: ring ready 12 modules 255 x [0 0 20]"
RELEASED = "panel: ring released 12 modules, 24 writes"
OLD = "panel: ring released 12 modules, 12 writes"


def verdict(lines, since=0):
    return ring_release.verdict([line + "\n" for line in lines], since, READY)


class Verdict(unittest.TestCase):
    def test_the_release_after_the_ready_line_counts(self):
        self.assertEqual(verdict(["voice: run 5 streaming", READY, RELEASED]), "released")

    def test_a_missing_release_keeps_waiting(self):
        self.assertEqual(verdict([READY]), "waiting")
        self.assertEqual(verdict([READY, "voice: run 5 idle"]), "waiting")

    def test_no_ready_line_is_not_released(self):
        self.assertEqual(verdict([RELEASED]), "waiting")

    def test_a_release_of_an_older_run_does_not_count(self):
        self.assertEqual(verdict([OLD, READY]), "waiting")
        self.assertEqual(verdict(["voice: run 4 idle", OLD, "voice: run 5 requested"], 1), "waiting")

    def test_a_release_before_the_start_mark_does_not_count(self):
        self.assertEqual(verdict([OLD, READY], 1), "waiting")

    def test_a_failure_after_the_ready_line_is_final(self):
        for text in ("not released, i2c", "not written, i2c", "not verified, i2c"):
            self.assertEqual(verdict([READY, f"panel: ring {text}"]), "failed")

    def test_the_last_ring_line_decides(self):
        self.assertEqual(verdict([READY, RELEASED, "panel: ring not verified, i2c"]), "failed")
        self.assertEqual(verdict([READY, "panel: ring not written, i2c", RELEASED]), "released")

    def test_the_latest_ready_line_starts_the_run(self):
        self.assertEqual(verdict([READY, RELEASED, READY]), "waiting")
        self.assertEqual(verdict([READY, RELEASED, READY, RELEASED]), "released")


if __name__ == "__main__":
    unittest.main()
