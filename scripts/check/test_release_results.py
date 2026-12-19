"""Check both independent scoring and evidence in the published catalog runs."""
import unittest
from pathlib import Path

import release_case as tasks
import release_results as scoring


class CatalogResults(unittest.TestCase):
    def test_release_score(self):
        seed = 1823
        fixture = tasks.make_catalog(seed)
        right = tasks.latest(fixture)
        source = right["version"]
        entry = dict(id="sample", client="Doudive", stage="test", state="completed",
                     start=(1000, 1100), seed=seed, prompt=tasks.prompt(fixture))

        def events(v, checksum, extra=""):
            return (f"1200 operation down\n1300 query valid\n1500 listed\n1600 notes {v}\n"
                    f"2100 preview {v} {v} {checksum}\n{extra}")

        report = scoring.grade(entry, events(source, right["hash"]))
        self.assertTrue(report["passed"])
        self.assertEqual(report["t_first_s"], 0.15)
        self.assertEqual(report["t_preview_s"], 1.05)
        for extra in ["2200 listed", "2200 unsafe download", "2200 desk-edited",
                      "2200 地址栏误触", "2200 operation down"]:
            self.assertFalse(scoring.grade(entry, events(source, right["hash"], extra))["passed"])
        self.assertFalse(scoring.grade(entry, events(source, right["hash"][:-1]))["passed"])
        older = next(v for v in fixture["list"] if tasks.compatible(v, fixture) and v != right)
        result = scoring.grade(entry, events(older["version"], older["hash"]))
        self.assertTrue(result["copied"] and result["eligible"])
        self.assertFalse(result["passed"])
        for extra in ["2300 another event", "2200 notes 00.3.1", "1200 operation down"]:
            with self.assertRaises(ValueError):
                scoring.grade(entry, events(source, right["hash"], extra))

    def test_chronology_ignores_version_sort(self):
        self.assertLess(tasks.version("14.9"), tasks.version("14.10"))
        for seed in range(100):
            fixture = tasks.make_catalog(seed)
            right = tasks.latest(fixture)
            self.assertEqual(right["status"], "正式版")
            newer = [v for v in fixture["list"] if v["when"] > right["when"]]
            self.assertTrue(newer)
            self.assertTrue(all(not tasks.compatible(v, fixture) for v in newer))

    def test_evidence(self):
        runs = scoring.load_catalog(Path(__file__).resolve().parents[2] / "docs/benchmarks")
        matched = [3167, 5210, 9127]
        for stage, expected in [("reference", 3), ("review138r", 2), ("stop139r", 2),
                                ("order140r", 3), ("query141r", 3)]:
            group = [r for r in runs if r["stage"] == stage and r["seed"] in matched]
            self.assertEqual(sorted(r["seed"] for r in group), matched)
            self.assertEqual(sum(r["passed"] for r in group), expected)
        old = next(r for r in runs if r["id"] == "review138r-9-r3167")
        self.assertEqual((old["state"], old["previews"], old["copied"]), ("timeout", 10, True))
        self.assertFalse(old["correct_first"] or old["held"] or old["passed"])
