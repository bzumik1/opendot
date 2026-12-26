import unittest

import numpy as np

from breath import GAPS, PHASES, splice, summarize


class BreathTest(unittest.TestCase):
    def test_paired(self):
        word = np.pad(np.full(3200, 1000), (160, 320))
        cmd = np.pad(np.full(6400, -3000), (320, 320))
        streams = list(splice(word, cmd, 17))
        self.assertEqual(len(streams), len(GAPS) * PHASES)
        rows = []
        for pcm, meta in streams:
            gap, phase, end = meta["gap"], meta["phase"], meta["end"]
            self.assertEqual(meta["start"], 38400 + 160 + 17 + phase * 160)
            self.assertEqual(end - meta["start"], 3200)
            np.testing.assert_array_equal(pcm[:end], streams[phase * len(GAPS)][0][:end])
            if gap == "alone":
                self.assertFalse(pcm[end:].any())
            else:
                self.assertEqual(np.flatnonzero(pcm < 0)[0], end + int(gap) * 16)
                self.assertEqual(pcm.min(), -1000)
            events = [] if gap == "0" and phase < 6 else [[end + 4800, 251]]
            rows.append(
                dict(meta, lang="en", group="a", parent="k", answers={"m": {"events": events}})
            )
        result = summarize(rows, ["m"])
        self.assertEqual(result["models"]["m"]["lost"], [0, 6, 0, 0, 0, 0])
        self.assertEqual(result["models"]["m"]["by300"], [1, 0.5, 1, 1, 1, 1])
        self.assertEqual(result["models"]["m"]["no_hit"]["point"], [0, 0.5, 0, 0, 0, 0])
        self.assertEqual(result["n"], 1)
        with self.assertRaises(ValueError):
            summarize(rows + rows, ["m"])


if __name__ == "__main__":
    unittest.main()
