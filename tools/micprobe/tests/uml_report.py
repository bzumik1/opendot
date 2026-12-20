import importlib.util
import unittest
from pathlib import Path

path = Path(__file__).resolve().parents[1] / "uml" / "verify.py"
spec = importlib.util.spec_from_file_location("verify", path)
report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(report)


class Verification(unittest.TestCase):
    def setUp(self):
        self.tests = report.reference()
        self.required = report.mutations(self.tests)["gpio-transient"]

    def log(self, failed):
        lines = [
            f"{'FAIL' if test in failed else 'ok'} {test}: observation"
            for test in sorted(self.tests)
        ]
        return lines + [f"result: {len(lines)} checks, {len(failed)} failed", "reboot: Power down"]

    def test_driver_requires_a_complete_clean_boot(self):
        lines = self.log(set())
        report.verify(lines, self.tests, set())
        for bad in [
            lines[:-1],
            lines[1:],
            [lines[1], *lines[1:]],
            [*lines, "Kernel panic"],
            [*lines[:-2], "result: 1 checks, 0 failed", lines[-1]],
            self.log(self.required),
        ]:
            with self.assertRaises(ValueError):
                report.verify(bad, self.tests, set())

    def test_both_models_must_detect_the_fault(self):
        report.verify(self.log(self.required), self.tests, self.required)
        for test in self.required:
            with self.assertRaises(ValueError):
                report.verify(self.log(self.required - {test}), self.tests, self.required)

    def test_a_guest_fault_cannot_count_as_a_detected_driver_fault(self):
        for test in report.COMMON:
            with self.assertRaises(ValueError):
                report.verify(self.log(self.required | {test}), self.tests, self.required)


if __name__ == "__main__":
    unittest.main()
