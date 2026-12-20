import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "compare_ota_rounds", Path(__file__).with_name("compare-ota-rounds.py"))
compare = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(compare)

EVENTS = [
    "LAB controller trial slot=b seq=4 before=0 reboot=committed",
    "LAB rounds install 1 rollbacks 0: runs new from slot b, seq 5, 12 s",
]
SUMMARY = ("LAB rounds ok installs=50 rollbacks=25 trials_confirmed=75 "
           "identical_rewrites=49 bad_blocks=0 seconds=448")
POWER_CUTS = "LAB physical power cuts: 0"
PASSED = "LAB PASSED"
POWER_DOWN = "reboot: Power down"


def log(*lines):
    return "\n".join(lines) + "\n"


class ValidateTrailerTest(unittest.TestCase):
    def assert_rejected(self, *lines):
        with self.assertRaises(SystemExit):
            compare.validate_trailer(log(*lines))

    def test_accepts_exact_trailer_after_events(self):
        compare.validate_trailer(log(*EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN))

    def test_rejects_false_power_cuts(self):
        self.assert_rejected(*EVENTS, SUMMARY, "LAB physical power cuts: 200", PASSED, POWER_DOWN)

    def test_rejects_failed_power_down(self):
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED, "reboot: Power down failed")
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN, "reboot: Power down failed")

    def test_rejects_kernel_faults_anywhere(self):
        for fault in ("BUG: unable to handle kernel paging request", "Oops: 0000", "WARNING: CPU: 0 at x"):
            with self.subTest(fault=fault):
                self.assert_rejected(fault, *EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN)
                self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN, fault)

    def test_rejects_duplicated_markers(self):
        self.assert_rejected(*EVENTS, SUMMARY, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN)
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED, PASSED, POWER_DOWN)
        self.assert_rejected(PASSED, *EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN)

    def test_rejects_out_of_order_markers(self):
        self.assert_rejected(*EVENTS, SUMMARY, PASSED, POWER_CUTS, POWER_DOWN)
        self.assert_rejected(*EVENTS, POWER_CUTS, SUMMARY, PASSED, POWER_DOWN)
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED, POWER_DOWN, EVENTS[-1])

    def test_rejects_missing_or_malformed_markers(self):
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED)
        self.assert_rejected(*EVENTS, POWER_CUTS, PASSED, POWER_DOWN)
        self.assert_rejected(*EVENTS, SUMMARY + " extra", POWER_CUTS, PASSED, POWER_DOWN)
        self.assert_rejected(*EVENTS, SUMMARY.replace("seconds=448", "seconds=x"), POWER_CUTS, PASSED, POWER_DOWN)
        self.assert_rejected(*EVENTS, SUMMARY, POWER_CUTS, PASSED + " ", POWER_DOWN)


if __name__ == "__main__":
    unittest.main()
