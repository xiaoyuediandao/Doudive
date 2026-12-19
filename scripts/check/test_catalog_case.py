"""The fixture may change shape without changing its independent oracle."""
import unittest

from catalog_case import create, judge, request, STOCK, TIME, PRICE


class CatalogTest(unittest.TestCase):
    def test_competing_rows_and_independent_oracle(self):
        ranks = set()
        sides = set()
        layouts = set()
        for seed in range(108):
            data, rules = create(seed)
            color, amount, days, long_stock = rules
            rows = data["items"]
            chosen = judge(data, rules)
            self.assertEqual(len({r["number"] for r in rows}), len(rows))
            self.assertEqual(len({r["code"] for r in rows}), len(rows))
            self.assertIn(color, request(rules, seed))
            feasible = [r for r in rows if
                        not (r[STOCK] < amount or r[TIME] > days or r["配色"] != color)]
            winner = sorted(feasible, key=lambda r: -r[STOCK] if long_stock else float(r[PRICE]))[0]
            self.assertEqual(chosen, winner)
            ranks.add(rows.index(chosen))
            sides.add(data["reverse"])
            layouts.add(tuple(data["headers"]))
            self.assertNotIn(min(rows, key=lambda r: float(r[PRICE])), feasible)
            self.assertNotIn(max(rows, key=lambda r: r[STOCK]), feasible)
            self.assertEqual(len(feasible), 3)
        self.assertEqual(len(ranks), 7)
        self.assertEqual(len(sides), 2)
        self.assertGreater(len(layouts), 16)

    def test_no_judge_or_expected_data_in_browser(self):
        from catalog_case import ROOT
        source = (ROOT / "catalog.html").read_text()
        for token in ["winner", "judge(", "rules", "expected"]:
            self.assertNotIn(token, source)
        self.assertEqual(source.count("/*data*/null"), 1)
