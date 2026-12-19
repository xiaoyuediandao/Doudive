import unittest

from transcription_results import read_transcription

START = [1000, 1200]
SET = """900 sample B 218
1600 input code 11
1601 result 101
2100 input notes 218
2101 result 111
"""


class TranscriptionTests(unittest.TestCase):
    def test_contents_only(self):
        row = read_transcription(SET, START)
        self.assertEqual((row["match"], row["passed"]), ("111", 0))
        self.assertEqual((row["t_first_s"], row["t_exact_s"]), (0.5, 1.001))
        self.assertIsNone(row["t_checked_s"])
        self.assertIsNone(row["first_pass"])

    def test_self_correction(self):
        changes = """2400 input notes 218
2400 result 101
2500 result 101
2500 checked 0
3100 input notes 218
3100 result 111
3300 result 111
3300 checked 1
"""
        row = read_transcription(SET + changes, START)
        self.assertEqual((row["checks"], row["first_pass"], row["passed"]), (2, 0, 1))
        self.assertEqual((row["t_first_check_s"], row["t_exact_s"], row["t_checked_s"]),
                         (1.4, 2.0, 2.2))

    def test_unrelated_change(self):
        changes = """2200 input date 9
2200 result 110
2500 input date 10
2500 result 111
"""
        for extra in [changes, "2500 地址栏误触\n"]:
            row = read_transcription(SET + extra + "2700 result 111\n2700 checked 1\n", START)
            self.assertEqual((row["checks"], row["clean"], row["passed"]), (1, 0, 0))

    def test_stale_check(self):
        row = read_transcription(SET + "2400 result 111\n2400 checked 1\n"
                                 "2500 input notes 218\n2500 result 111\n", START)
        self.assertIsNone(row["t_checked_s"])
        self.assertEqual(row["passed"], 0)

    def test_inconsistent_or_private_events(self):
        for extra in ["2700 result 110", "2700 checked 1", "3200 input code 9",
                      "2700 result 111\n2700 checked 0", "3400 input date raw-text",
                      "2010 input notes 5\n2400 result 101", "2400 input notes 207\n2400 result 111"]:
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                read_transcription(SET + extra + "\n", START)

