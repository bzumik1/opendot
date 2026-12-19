import array
import asyncio
import importlib.util
import pathlib
import re
import tempfile
import threading
import unittest

HERE = pathlib.Path(__file__).parent
spec = importlib.util.spec_from_file_location("announce_audio", HERE / "announce_audio.py")
audio = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audio)

HA_CHECKS = ("ha-core-announce-check.py", "ha-core-answer-check.py", "ha-core-dl2-check.py")


class CaptureTest(unittest.TestCase):
    def capture(self, samples):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = pathlib.Path(directory.name) / "capture"
        path.write_bytes(array.array("h", samples).tobytes())
        return audio.Capture(path)

    def test_async_read_matches_read(self):
        capture = self.capture(range(100))
        for start, end in ((0, None), (20, None), (20, 60), (198, None), (0, 0)):
            self.assertEqual(asyncio.run(capture.aread(start, end)), capture.read(start, end))

    def test_async_read_leaves_the_loop_thread(self):
        capture = self.capture(range(10))
        threads = []
        original = capture.read

        def read(start, end=None):
            threads.append(threading.get_ident())
            return original(start, end)

        capture.read = read
        asyncio.run(capture.aread(0))
        self.assertEqual(len(threads), 1)
        self.assertNotEqual(threads[0], threading.get_ident())

    def test_home_assistant_checks_keep_files_and_analysis_off_the_loop(self):
        for name in HA_CHECKS:
            text = (HERE / name).read_text()
            self.assertNotIn("capture.read(", text, name)
            self.assertIsNone(re.search(r"dl2\.judge_\w+\(", text), name)


if __name__ == "__main__":
    unittest.main()
