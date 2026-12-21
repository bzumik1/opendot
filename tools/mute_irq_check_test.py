import contextlib
import io
import itertools
from pathlib import Path
import runpy
import unittest

check = runpy.run_path(str(Path(__file__).with_name("mute-irq-check.py")))
Snapshot = check["Snapshot"]
zero = Snapshot(*([0] * 10))


def encode(s):
    return ("v1 " + " ".join(f"{key}={value}" for key, value in s._asdict().items()) + "\n").encode()


class Test(unittest.TestCase):
    def result(self, data):
        with contextlib.redirect_stdout(io.StringIO()):
            return check["main"](io.BytesIO(data))

    def test_driver_line(self):
        first = (b"v1 generation=1 begin_ns=1 end_ns=2 valid=1 button=0 delta=0 "
                 b"ok=1 button_count=0 delta_count=0 faults=0\n")
        last = (b"v1 generation=4 begin_ns=20 end_ns=21 valid=1 button=0 delta=0 "
                b"ok=1 button_count=2 delta_count=1 faults=0\n")
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            self.assertEqual(check["main"](io.BytesIO(first + last)), 1)
        self.assertEqual(output.getvalue(),
                         "activity windows=3 button_observations=2 delta_observations=1\n")

    def test_histories(self):
        for history in itertools.product(range(4), repeat=5):
            readings = [zero]
            for i, bits in enumerate(history, 1):
                prev = readings[-1]
                button, delta = bits >> 1, bits & 1
                readings.append(Snapshot(i, 2*i, 2*i+1, 1, button, delta, 1,
                                         prev.button_count + button, prev.delta_count + delta, 0))
            for i, first in enumerate(readings):
                for j, last in enumerate(readings):
                    self.assertEqual(self.result(encode(first) + encode(last)),
                                     0 if i == j else 1 if i < j else 2)

    def test_invalid(self):
        s = Snapshot(5, 10, 11, 1, 1, 0, 1, 2, 1, 0)
        line = encode(s)
        for key in s._fields:
            for n in (-1, 2**64-1, 2**64):
                self.assertEqual(self.result(line + encode(s._replace(**{key:n}))), 2)
        for change in (dict(faults=1), dict(ok=0), dict(valid=0), dict(button=2),
                       dict(delta=2), dict(end_ns=9), dict(button_count=0),
                       dict(delta_count=5), dict(generation=0)):
            bad = encode(s._replace(**change))
            self.assertEqual(self.result(bad + bad), 2)
        for change in (dict(end_ns=12), dict(generation=6, begin_ns=11),
                       dict(generation=6, begin_ns=11, button_count=4),
                       dict(generation=6, begin_ns=11, button_count=3, delta_count=2),
                       dict(generation=6, begin_ns=11, button_count=3, delta_count=0),
                       dict(generation=6, button_count=3)):
            self.assertEqual(self.result(line + encode(s._replace(**change))), 2)
        for data in (b"", line, line*3, line*2+b" ", line+line[:-1], line+b"x"*1000,
                     line+line.replace(b"v1", b"v2"), line+line.replace(b"=5", b"=05")):
            self.assertEqual(self.result(data), 2)


if __name__ == "__main__":
    unittest.main()
