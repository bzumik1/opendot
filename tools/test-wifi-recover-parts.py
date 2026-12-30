import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest


SCRIPT = Path(__file__).with_name("test-wifi-recover.sh").read_text()
START = SCRIPT[:SCRIPT.index("\nstubs\n")]
END = SCRIPT[SCRIPT.rindex('echo "$TESTS checks'):]


def part(number, body=":"):
    return f"""if part {number}; then
CASES=$((CASES+1))
TESTS=$((TESTS+1))
{body}
fi
"""


class Parts(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.script = self.work / "run.sh"
        runner = Path(__file__).with_name("run-wifi-recover-parts.py")
        (self.work / runner.name).symlink_to(runner.resolve())

    def command(self, cases, *args):
        self.script.write_text(START + "\n" + cases + END)
        return ["sh", str(self.script), *args]

    def check_run(self, cases, *args):
        return subprocess.run(self.command(cases, *args), capture_output=True, text=True, timeout=10)

    def test_one(self):
        run = self.check_run(part(1) + part(2), "--part", "2")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("part 2", run.stdout.splitlines()[-1])
        self.assertNotIn("== part 1", run.stdout)

    def test_headers_are_checked_before_starting_any_part(self):
        inner = part(1, "if true; then\n:\nfi\n" + part(2))
        for cases in (part(1) + part(1), part(1, part(2)), part(1) + part(2, part(3)), inner):
            with self.subTest(cases=cases):
                run = self.check_run(cases, "--part", "1")
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("invalid", run.stderr)
                self.assertNotIn("== part", run.stdout)

    def test_all_parts_are_counted(self):
        run = self.check_run(part(1) + part(2))
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("2 checks in 2 cases, 0 failed", run.stdout.splitlines()[-1])
        run = self.check_run(part(1) + part(2, "FAILS=1"))
        self.assertEqual(run.returncode, 1)
        self.assertIn("2 checks in 2 cases, 1 failed", run.stdout.splitlines()[-1])

    def test_early_success_is_incomplete(self):
        run = self.check_run(part(1, "exit 0") + part(2))
        self.assertEqual(run.returncode, 1)
        self.assertIn("FAIL part 1 did not finish: exit 0", run.stdout)
        self.assertIn("unfinished parts: 1", run.stdout.splitlines()[-1])

    def test_missing_sum(self):
        run = self.check_run(part(1), "--run-part", "1", str(self.work))
        self.assertNotEqual(run.returncode, 0)

    def test_interrupt_stops_the_grandchild(self):
        active = """sh -c 'touch "$MARK/ready"; sleep 1; touch "$MARK/escaped"' &
wait"""
        early = """sh -c 'touch "$MARK/early"; sleep 1; touch "$MARK/late"' &"""
        with subprocess.Popen(
            self.command(part(1, active) + part(2, early) + part(3)),
            env=dict(os.environ, MARK=str(self.work)),
            start_new_session=True,
        ) as process:
            try:
                until = time.monotonic() + 5
                while not all((self.work / name).exists() for name in ("ready", "early")):
                    self.assertIsNone(process.poll())
                    self.assertLess(time.monotonic(), until)
                    time.sleep(0.01)
                time.sleep(0.1)
                process.send_signal(signal.SIGINT)
                self.assertEqual(process.wait(timeout=5), 1)
                time.sleep(1.2)
                self.assertFalse((self.work / "escaped").exists())
                self.assertFalse((self.work / "late").exists())
            finally:
                if process.poll() is None:
                    process.kill()


if __name__ == "__main__":
    unittest.main()
