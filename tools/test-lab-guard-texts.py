import importlib.util
import inspect
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


ota = load("ota", REPO / "bootctl-ubi/lab/cannoli/ota.py")
ebch = load("ebch_lab", REPO / "tools/ota-ebch-qemu/lab.py")


class Board:
    name = "board"

    def __init__(self, text, code=0):
        self.text = text
        self.code = code

    def exec(self, command):
        assert command == "cat /sys/class/ubi/opendot_guard", command
        return self.code, self.text


class GuardTexts(unittest.TestCase):
    def test_a_slot_text_is_accepted_with_and_without_userdata(self):
        for slot in "ab":
            want = f"cache boot_{slot} system_{slot}"
            self.assertEqual(ota.guard_texts(want), (want + "\n", want + " userdata\n"))
            for text in (want + "\n", want + " userdata\n"):
                self.assertEqual(ota.guard(Board(text), want), want)

    def test_the_other_texts_have_one_form(self):
        for want in ("none", "cache"):
            self.assertEqual(ota.guard_texts(want), (want + "\n",))
            self.assertEqual(ota.guard(Board(want + "\n"), want), want)
            for text in (want + " userdata\n", want, want + "\n\n", ""):
                with self.assertRaises(ota.LabError, msg=repr(text)):
                    ota.guard(Board(text), want)

    def test_any_other_token_is_refused(self):
        for slot, other in (("a", "b"), ("b", "a")):
            want = f"cache boot_{slot} system_{slot}"
            for text in (
                "", "\n", want, want + " userdata", want + "\n\n", want + " userdata\n\n",
                want + " \n", want + " userdata \n", want + "  userdata\n", want + "\tuserdata\n",
                want + " tee1\n", want + " userdata tee1\n", want + " tee1 userdata\n",
                want + " userdata userdata\n", want + " Userdata\n", want + " userdata2\n",
                want + " user\n", want + " cache\n", f"cache boot_{slot} userdata system_{slot}\n",
                f"cache userdata boot_{slot} system_{slot}\n", f"userdata cache boot_{slot} system_{slot}\n",
                f"cache boot_{slot} userdata\n", f"cache boot_{other} system_{other}\n",
                f"cache boot_{other} system_{other} userdata\n", f"cache boot_{slot} system_{other} userdata\n",
                f"boot_{slot} system_{slot} userdata\n", "cache\n", "cache userdata\n", "userdata\n", "none\n",
            ):
                self.assertNotIn(text, ota.guard_texts(want), repr(text))
                with self.assertRaises(ota.LabError, msg=repr(text)):
                    ota.guard(Board(text), want)
            with self.assertRaises(ota.LabError):
                ota.guard(Board(want + "\n", code=1), want)

    def test_a_text_that_is_no_guard_text_is_not_a_wish(self):
        for want in ("", "cache boot_a", "cache boot_a system_b", "cache boot_a system_a userdata", "cache userdata",
                     "cache boot_c system_c", "cache boot_a system_a\n"):
            with self.assertRaises(ota.LabError, msg=repr(want)):
                ota.guard_texts(want)

    def test_the_ebch_lab_waits_for_either_slot_text(self):
        source = inspect.getsource(ebch.prepare)
        self.assertIn('ota.guard_texts(f"cache boot_{slot} system_{slot}")', source)
        self.assertIn("in want", source)
        self.assertNotIn("== want", source)


if __name__ == "__main__":
    unittest.main()
