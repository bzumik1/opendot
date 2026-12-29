# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest

import numpy as np
from teacher import merged, passing, threshold


class Check(unittest.TestCase):
    def test_the_threshold_keeps_every_limit_and_ties_together(self):
        one = np.ones(4)
        a = np.array([0.1, 0.5, 0.5, 0.9])
        self.assertEqual(passing(a, one, 1), 0.5)
        self.assertEqual(threshold([(a, one, 1)]), 0.1)
        self.assertEqual(threshold([(a, one, 3)]), 0.5)
        self.assertEqual(threshold([(a, one, 4)]), 0.9)
        self.assertEqual(threshold([(a, one, 0)]), -np.inf)
        b = np.array([0.4, 0.6])
        self.assertEqual(threshold([(a, one, 3), (b, one[:2], 1)]), 0.5)
        self.assertEqual(threshold([(a, one, 4), (b, one[:2], 0)]), 0.1)

    def test_weights_count(self):
        a = np.array([0.1, 0.2, 0.3])
        self.assertEqual(threshold([(a, np.array([2, 0, 1]), 2)]), 0.2)

    def test_a_better_rival_refuses(self):
        found = np.array([[0.5, 0.2], [0.5, 0.31], [np.inf, np.inf]])
        self.assertEqual(merged(found).tolist(), [0.5, np.inf, np.inf])
        self.assertEqual(merged(found, False).tolist(), [0.5, 0.5, np.inf])


if __name__ == "__main__":
    unittest.main()
