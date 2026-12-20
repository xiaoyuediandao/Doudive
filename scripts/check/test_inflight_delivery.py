"""Audit numeric traces from isolated audio, desktop and receipt replays."""
import json
import unittest
from collections import defaultdict
from pathlib import Path

PATH = Path(__file__).resolve().parents[2] / "docs/benchmarks/inflight-delivery.jsonl"


class InflightDelivery(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cases = defaultdict(list)
        for line in PATH.read_text(encoding="utf-8").splitlines():
            row = json.loads(line)
            cls.cases[row.pop("trial")].append(row)

    def events(self, case, name):
        return [r for r in self.cases[case] if r["event"] == name]

    def one(self, case, name):
        rows = self.events(case, name)
        self.assertEqual(len(rows), 1, (case, name))
        return rows[0]

    def test_numeric_measurements_and_order(self):
        for case, rows in self.cases.items():
            with self.subTest(case=case):
                clock = [row["ms"] for row in rows if row["event"] != "summary"]
                self.assertEqual(clock, sorted(clock))
                for row in rows:
                    for field, value in row.items():
                        if field != "event":
                            self.assertIs(type(value), int)
                for field in ("audio", "video"):
                    values = [r[field] for r in self.events(case, "lab_wire")]
                    self.assertEqual(values, sorted(values))

    def test_late_final_does_not_authorize_a_second_task(self):
        case = "two-sites"
        first, second = self.events(case, "asr")
        self.assertEqual(self.one(case, "speech_late_final")["chars"], first["chars"])
        self.assertLess(self.events(case, "onset")[-1]["ms"], first["ms"])
        work = self.one(case, "work_begin")
        self.assertGreaterEqual(work["ms"], second["ms"])
        self.assertEqual(work["chars"], first["chars"] + second["chars"])
        self.assertEqual([r["source"] for r in self.events(case, "lab_visit")], [1, 2])
        self.assertEqual(self.one(case, "perception")["verified"], 5)
        self.assertEqual(self.one(case, "lab_end")["files"], 0)

    def test_rolling_hypotheses_and_real_file_readback(self):
        for case in ("overlap-before", "overlap-after"):
            review = self.one(case, "speech_evidence")
            self.assertEqual((review["first"], review["second"], review["same"]), (65, 65, 1))
        self.assertEqual(self.one("overlap-before", "speech_evidence")["head"], 0)
        self.assertFalse(self.events("overlap-before", "work_begin"))
        self.assertEqual(self.one("overlap-before", "lab_end")["files"], 0)
        after = "overlap-after"
        self.assertEqual(self.one(after, "speech_evidence")["covered"], 1)
        self.assertFalse(self.events(after, "speech_prompt"))
        self.assertEqual(self.one(after, "work_begin")["chars"], 65)
        self.assertEqual([r["index"] for r in self.events(after, "goal_check") if r["ok"]],
                         list(range(1, 9)))
        output = self.one(after, "lab_end")
        self.assertEqual((output["files"], output["bytes"], output["same_as_typed"]), (1, 1311, 1))
        self.assertEqual(self.one("fixed-veto", "delivery_change")["withheld"], 1)
        self.assertEqual(self.one("fixed-veto", "perception")["verified"], 7)
        self.assertEqual(self.one("fixed-veto", "lab_end")["files"], 0)

    def test_live_veto_crosses_an_effect_boundary(self):
        for case in ("voice-veto", "window-veto"):
            with self.subTest(case=case):
                events = [row["event"] for row in self.cases[case]]
                order = ["lab_reserved", "input_held", "control_input", "delivery_change",
                         "input_released", "lab_withdrawn", "work_finished"]
                sequence = [events.index(name) for name in order]
                self.assertEqual(sequence, sorted(sequence))
                self.assertEqual(self.one(case, "delivery_change")["withheld"], 1)
                self.assertEqual(self.one(case, "goal_plan")["total"], 8)
                self.assertEqual([r["index"] for r in self.events(case, "goal_check") if r["ok"]],
                                 list(range(1, 8)))
                self.assertEqual(self.one(case, "perception")["planned"], 7)
                self.assertEqual(self.one(case, "work_finished")["ok"], 1)
                self.assertEqual(self.one(case, "lab_end")["files"], 0)
                held = self.one(case, "input_held")["ms"]
                freed = self.one(case, "input_released")["ms"]
                packets = [r for r in self.events(case, "lab_wire") if held < r["ms"] < freed]
                for key in ("audio", "video"):
                    self.assertGreater(packets[-1][key], packets[0][key])
                spoken = self.events(case, "onset")[-1]
                self.assertTrue(spoken["occupied"])
                if case == "window-veto":
                    self.assertLess(self.one(case, "lab_check_window")["ms"], spoken["ms"])
                    self.assertLess(spoken["ms"], self.one(case, "lab_checked")["ms"])
                    self.assertEqual(self.one(case, "lab_checked")["speaking"], 1)
                else:
                    self.assertLess(self.events(case, "lab_visit")[-1]["ms"], spoken["ms"])
                    self.assertLess(spoken["ms"], self.events(case, "lab_visit_done")[-1]["ms"])

    def test_unconfirmed_and_unrelated_speech(self):
        self.assertEqual(self.one("unconfirmed", "speech_decision")["approved"], 0)
        self.assertFalse(self.events("unconfirmed", "work_begin"))
        self.assertFalse(self.events("unconfirmed", "lab_launch"))
        control = self.one("unrelated", "summary")
        self.assertEqual((control["launched"], control["files"], control["checked"]), (0, 1, 8))
        scope = self.one("scope-narrowed", "summary")
        self.assertEqual((scope["paused"], scope["files"], scope["visits"]), (1, 0, 1))

    def test_withdrawal_keeps_all_previous_proofs(self):
        for old in ("early-before", "missing-before"):
            self.assertEqual(self.one(old, "summary")["files"], 1)
        for new in ("early-after", "reserved", "missing-after", "partial-after"):
            result = self.one(new, "summary")
            self.assertEqual((result["files"], result["checked"], result["visits"]), (0, 7, 3))
            self.assertEqual(result["withdrawn"], 1)

    def test_ranking_without_any_accepted_model_vote(self):
        self.assertEqual(self.one("vision-late", "perception")["optical_matches"], 0)
        self.assertEqual(self.one("local-before", "perception")["local_picks"], 0)
        for case in ("local-confirmed", "local-direct"):
            with self.subTest(case=case):
                self.assertFalse(any(v["accepted"] for v in self.events(case, "live_suggestion")))
                self.assertFalse(any(v["applied"] for v in self.events(case, "ranking_result")))
                self.assertEqual([v["which"] for v in self.events(case, "lab_launch")], [1, 4, 3, 2])
                self.assertEqual([v["index"] for v in self.events(case, "goal_check") if v["ok"]],
                                 [1, 4, 3, 2])
                counts = self.one(case, "perception")
                self.assertEqual(counts["local_picks"], 2)
                self.assertGreater(counts["during_input"], 0)
                self.assertGreater(counts["optical_matches"], 0)
        self.assertEqual(self.one("local-confirmed", "speech_decision")["approved"], 1)
        self.assertFalse(self.events("local-direct", "speech_prompt"))
        start = self.events("local-direct", "lab_launch")[0]["ms"]
        end = self.events("local-direct", "lab_launch_done")[0]["ms"]
        wire = [r for r in self.events("local-direct", "lab_wire") if start < r["ms"] < end]
        for key in ("audio", "video"):
            self.assertGreater(wire[-1][key], wire[0][key])
