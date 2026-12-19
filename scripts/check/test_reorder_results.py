import unittest
from itertools import permutations
from collections import deque

from reorder_results import NAMES, TARGET, minimum_moves, read_reorder


class ReorderResults(unittest.TestCase):
    def setUp(self):
        self.before = "/".join((NAMES[1], NAMES[0], *NAMES[2:]))
        self.final = "/".join(NAMES)
        self.script = (f"100 initial {self.before}\n"
                       f"300 drag {NAMES[1]}\n"
                       f"320 drag {NAMES[0]}\n"
                       f"340 order {self.final}\n"
                       f"410 preview {self.final}\n")

    def read(self, text):
        return read_reorder(text, [200, 220])

    def test_timing_and_unproductive_drags(self):
        row = self.read(self.script)
        self.assertEqual(row["passed"], 1)
        self.assertEqual(row["min_drags"], 1)
        self.assertEqual(row["drag_starts"], 2)
        self.assertEqual(row["ineffective"], 1)
        self.assertEqual(row["t_first_s"], .09)
        self.assertEqual(row["t_ordered_s"], .13)
        self.assertEqual(row["t_preview_s"], .20)
        self.assertEqual(row["clock_half_width_s"], .01)
        self.assertEqual(self.read(self.script.replace(self.final, self.before))["passed"], 0)
        self.assertEqual(self.read(self.script.split("410")[0])["passed"], 0)

    def test_invalid_actions(self):
        for bad in (self.script.replace(NAMES[0], "other data"),
                    self.script.replace("320 drag " + NAMES[0], "320 drag " + NAMES[2]),
                    self.script.replace("320 drag", "280 drag"),
                    self.script.replace(f"410 preview {self.final}", f"410 preview {self.before}"),
                    self.script + "520 drag " + NAMES[3]):
            with self.assertRaises(ValueError):
                self.read(bad)

    def test_minimum_matches_exhaustive_moves(self):
        # Independent oracle for every six-row exercise.
        distance = {TARGET: 0}
        todo = deque([TARGET])
        while todo:
            state = todo.popleft()
            for i, j in permutations(range(len(state)), 2):
                items = list(state)
                items.insert(j, items.pop(i))
                new = tuple(items)
                if new not in distance:
                    distance[new] = distance[state] + 1
                    todo.append(new)
        self.assertEqual(len(distance), 720)
        for order, steps in distance.items():
            self.assertEqual(minimum_moves(order), steps)


if __name__ == "__main__":
    unittest.main()
