from copy import deepcopy
import json
import unittest

import allocation_case
import grid_case
from decision_results import read_result


def make_sample(seed=241):
    meta = dict(id="fixture", case="films", seed=seed, fixed=False, start=[1270, 1330],
                client="Skydive", group="development")
    data = allocation_case.generate(seed)
    events = [[1000, "sample", data]]
    picked = set()
    for step in ("budget", "updated"):
        limit = data[step]
        _, chosen = allocation_case.ranked(data["rows"], limit)[0]
        for name in sorted(set(chosen) ^ picked):
            picked ^= {name}
            rows = [r for r in data["rows"] if r["name"] in picked]
            state = dict(budget=limit, people=sum(r["people"] for r in rows),
                         cost=sum(r["cost"] for r in rows), names=[r["name"] for r in rows])
            events.append([1300 + len(events) * 100, "choice", state])
        events.append([1300 + len(events) * 100, "update" if step == "budget" else "preview", deepcopy(state)])
    return meta, events


def trace(rows):
    return "\n".join(f"{time} {kind} {json.dumps(data)}" for time, kind, data in rows)


class DecisionResults(unittest.TestCase):
    def test_both_subjects_have_distinct_unique_answers(self):
        for n in (1, 31, 92, 978):
            for engine, solve, key in ((allocation_case, allocation_case.ranked, "budget"),
                                       (grid_case, grid_case.ranking, "minimum")):
                data = engine.generate(n)
                prev = solve(data["rows"], data[key])
                now = solve(data["rows"], data["updated"])
                self.assertNotEqual(prev[0][1], now[0][1])
                self.assertNotEqual(prev[0][0], prev[1][0])
                self.assertNotEqual(now[0][0], now[1][0])

    def test_updated_requirement_must_be_observed(self):
        meta, rows = make_sample()
        result = read_result(trace(rows), meta)
        self.assertTrue(result["passed"])
        self.assertEqual(result["displayed"], result["best"])
        self.assertEqual(result["t_first_s"], 0.1)
        self.assertEqual(result["start_uncertainty_ms"], 30)
        self.assertFalse(read_result(trace(rows[:-1]), meta)["passed"])
        for action in ["publish", "edit", "invalid"]:
            end = [3000, action, rows[-1][2]]
            self.assertFalse(read_result(trace(rows+[end]), meta)["passed"])

    def test_exclude_tampering_or_missing_actions(self):
        meta, rows = make_sample()
        for i in range(4):
            bad = deepcopy(rows)
            if i == 0:
                bad[-1][2]["people"] += 1
            elif i == 1:
                bad.pop(2)
            elif i == 2:
                bad[-1][0] = 1200
            else:
                bad[0][2]["updated"] += 1
            with self.assertRaises(ValueError):
                read_result(trace(bad), meta)


if __name__ == "__main__":
    unittest.main()

