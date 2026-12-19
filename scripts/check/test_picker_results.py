import unittest

from picker_results import EXPECTED, grade


class NativeMenus(unittest.TestCase):
    def setUp(self):
        self.item = dict(id="test-1-pickersweep", stage="test", sha256="1" * 64,
                         actions=[[n, 485] for n in range(18)], total_ms=9000, checked=True)
        self.lines = []
        for n, v in enumerate(EXPECTED):
            start = 500 * (n + 1)
            for mode, value, delta in [
                ("focus", "" if n % 3 == 2 else "请选择", 0),
                ("input", v, 425),
                ("change", v, 425),
            ]:
                self.lines.append(f"{start + delta} {mode} {n} {value} {start + delta}")

    def run_trace(self):
        return grade(self.item, "\n".join(self.lines))

    def test_all_fields_and_menu_effect(self):
        self.assertEqual(self.run_trace()["focus_to_input_ms"], 425)
        self.lines.pop()
        self.assertTrue(self.run_trace()["passed"])

    def test_no_pass_without_independent_readback(self):
        self.item["checked"] = False
        self.assertFalse(self.run_trace()["passed"])
        self.lines = self.lines[:4]
        self.assertFalse(self.run_trace()["delivered"])

    def test_duplicate_input_or_wrong_prefix_fails(self):
        self.lines.insert(1, self.lines[1])
        with self.assertRaises(ValueError):
            self.run_trace()
        self.lines.pop(1)
        self.lines[4] = self.lines[4].replace("P1", "P100")
        with self.assertRaises(ValueError):
            self.run_trace()

    def test_out_of_order_events_and_forged_timing_fail(self):
        self.lines[0], self.lines[1] = self.lines[1], self.lines[0]
        with self.assertRaises(ValueError):
            self.run_trace()
        self.lines[0], self.lines[1] = self.lines[1], self.lines[0]
        self.item["actions"][9][0] = 8
        with self.assertRaises(ValueError):
            self.run_trace()
