"""Check the independent handover task without opening either client."""
import unittest

from handover_results import read_handover


class HandoverTest(unittest.TestCase):
    data = """1250 operation input INPUT
1260 searched
1500 opened HX-732
1700 operation dragstart DIV
1790 operation dragstart DIV
1880 operation drop DIV
1880 attached HX-732 施工图.pdf
2500 preview 1111111
"""

    def read(self, text):
        return read_handover(text, [1000, 1200])

    def test_independent_checks_and_timers(self):
        row = self.read(self.data)
        self.assertEqual(row["t_first_s"], .15)
        self.assertEqual(row["t_open_s"], .4)
        self.assertEqual(row["t_verified_s"], 1.4)
        self.assertEqual(row["drag_starts"], 2)
        self.assertTrue(row["passed"])
        bad = self.data.replace("1111111", "1111011")
        self.assertEqual(self.read(bad)["exact"], 6)
        self.assertIsNone(self.read(bad)["t_verified_s"])
        fixed = bad + "2600 returned\n3100 preview 1111111\n"
        self.assertEqual(self.read(fixed)["t_preview_s"], 1.4)
        self.assertEqual(self.read(fixed)["t_verified_s"], 2)

    def test_no_credit_for_losing_preview_or_unwanted_input(self):
        for label in ("returned", "budget-edited", "地址栏误触", "preview 0111111"):
            r = self.read(self.data + "3000 " + label)
            self.assertFalse(r["passed"])
            self.assertIsNone(r["t_verified_s"])
        other = self.read(self.data.replace("opened HX-732", "opened HX-732A"))
        self.assertIsNone(other["t_open_s"])
        self.assertFalse(other["passed"])
        self.assertFalse(self.read(self.data.replace("operation drop", "operation click"))["passed"])

    def test_rejects_unsanitized_or_out_of_order_data(self):
        for text in [self.data + "3100 operation input <private>",
                     self.data + "1490 searched", "", "1200 preview 1111111"]:
            with self.assertRaises(ValueError):
                self.read(text)
