import unittest

from dispatch_results import read_dispatch


def sample():
    lines = ["100 sample A 17043"]
    for n in range(1, 9):
        lines.append(f"{n*400} ready {n} B-17 A-17 A-71 B-17 B-71 C-17 C-71")
        lines.append(f"{n*400+300} pick {n} B-17")
    lines.append("3501 done 8")
    return "\n".join(lines)


def read(data):
    return read_dispatch(data, [480, 520])[0]


class DispatchTest(unittest.TestCase):
    def test_unbiased_start_and_local_intervals(self):
        stats = read(sample())
        self.assertEqual(stats["passed"], 1)
        self.assertEqual(stats["t_first_s"], 0.2)
        self.assertEqual(stats["t_done_s"], 3.001)
        self.assertEqual(stats["median_ms"], 300)
        self.assertEqual(stats["clock_half_width_s"], 0.02)
        self.assertEqual(stats["target_2_ms"], 300)

    def test_wrong_click_counts_before_correction(self):
        stats = read(sample().replace("1100 pick 2", "900 pick 2 C-71\n1100 pick 2"))
        self.assertEqual(stats["correct"], 8)
        self.assertEqual(stats["missed"], 1)
        self.assertEqual(stats["passed"], 0)
        self.assertEqual(stats["target_2_ms"], 300)
        self.assertEqual(read(sample() + "\n3712 outside 8")["passed"], 0)

    def test_missing_or_incomplete(self):
        stats = read(sample().split("1600 ready")[0])
        self.assertEqual(stats["correct"], 3)
        self.assertIsNone(stats["median_ms"])
        self.assertIsNone(stats["t_done_s"])
        self.assertEqual(stats["passed"], 0)

    def test_reject_output_outside_the_whitelist(self):
        for a, b in [("700 pick 1", "700 pick 2"), ("700 pick 1", "410 pick 1"),
                     ("ready 1", "ready 2"), ("B-17 B-71", "B-17 B-17"),
                     ("pick 3 B-17", "pick 3 confidential"),
                     ("3501 done 8", "3501 done 7"), ("\n3501 done 8", "")]:
            with self.subTest(b=b), self.assertRaises(ValueError):
                read(sample().replace(a,b))

