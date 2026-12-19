from copy import deepcopy
import json
import unittest
from tempfile import TemporaryDirectory
from pathlib import Path
from handbook_results import load_handbooks

from rules_case import generate, expected, judge
from guide_results import parse_guide, transition


def trace(data):
    return "\n".join(f"{i * 1000} {kind} {json.dumps(item)}" for i, (kind,item) in enumerate(data,1))


class HandbookTests(unittest.TestCase):
    def test_first_pair_has_matching_seed_time_and_no_invented_client_clock(self):
        with TemporaryDirectory() as tmp:
            where = Path(tmp)
            events = where/"events"
            events.mkdir()
            sample = generate(311, True)
            trace1 = trace([("sample",sample), ("open",0), ("back",0)])
            for client in ("dd","sky"):
                (events/(client+".txt")).write_text(trace1)
            a=dict(source="tickets",stage="pair",seed=311,id="dd",start=1510,
                   elapsed_ms=1600,policy_reads=0,build="0"*64,end="stopped")
            b=dict(source="tickets",stage="skydive",seed=311,id="sky",client="Skydive",
                   start=[1320,1680],end="stopped")
            def load(*records):
                (where/"handbooks.json").write_text(json.dumps(records))
                return load_handbooks(where)
            dd,sky=load(a,b)
            self.assertEqual(sky["start_uncertainty_ms"],180)
            self.assertIsNone(sky["client_elapsed_s"])
            self.assertIsNone(sky["policy_reads"])
            self.assertEqual(sky["t_first_s"],0.5)
            self.assertEqual(dd["t_first_s"],0.49)
            self.assertFalse(sky["passed"])
            for pair in [(a,), (b,), (a,dict(b,seed=310)), (a,dict(b,elapsed_ms=2000)),
                         (a,dict(b,start=[1000,2400])),(a,dict(b,start=[1800,1700]))]:
                with self.assertRaises(ValueError):
                    load(*pair)

    def test_equal_deadline_and_late_reassignment(self):
        data = generate(7)
        # Check the actual boundary and exception separately from the scorer.
        a, b, duplicate, backup = data["groups"]
        row = dict(id=4, tag=data["tags"][0], return_visit=False, tier=data["tiers"][2],
                   minutes=data["cap"])
        self.assertEqual(expected(data,row), backup+" · 加急")
        row["minutes"] += 1
        self.assertEqual(expected(data,row), backup+" · 常规")
        row["return_visit"] = True
        self.assertEqual(expected(data,row), duplicate+" · 常规")
        row["tier"] = data["tiers"][0]
        self.assertEqual(expected(data,row), duplicate+" · 加急")
        row["return_visit"], row["id"] = False, 3
        self.assertEqual(expected(data,row), a+" · 加急")
        row["tag"] = data["tags"][1]
        self.assertEqual(expected(data,row), b+" · 加急")

    def test_same_button_stale_record_is_wrong(self):
        data = generate(726, True, 2)
        original = [expected(data,r) for r in data["rows"]]
        rev = dict(id=2,return_visit=not data["rows"][1]["return_visit"])
        corrected = list(original)
        corrected[1]=expected(data,dict(data["rows"][1],**rev))
        self.assertNotEqual(corrected,original)
        def grade(labels, include=True):
            rows=[("sample",data),("open",0),("back",0)]
            rows.extend(("choice",dict(id=i+1,label=v)) for i,v in enumerate(labels))
            if include:
                rows.insert(4,("change",rev))
            return judge(trace(rows+[("preview",labels)]))
        self.assertTrue(grade(corrected)["passed"])
        self.assertFalse(grade(original)["passed"])
        self.assertFalse(grade(original,False)["passed"])

    def test_scoring_cannot_accept_wrong_submission_or_no_handbook(self):
        data = generate(309)
        correct = [expected(data,r) for r in data["rows"]]
        records = [("sample",data),("open",0),("back",0)]
        records += [("choice",dict(id=i+1, label=s)) for i,s in enumerate(correct)]
        records += [("preview",correct)]
        self.assertTrue(judge(trace(records))["passed"])
        for batch in [records[:-1],records[:1]+records[3:],records+[("publish",correct)],
                      records[:3]+[("outside",0)]+records[3:]]:
            self.assertFalse(judge(trace(batch))["passed"])
        altered = deepcopy(records)
        wrong = next(option for option in data["rows"][0]["labels"] if option != correct[0])
        altered[3][1]["label"] = wrong
        altered[-1][1][0] = wrong
        self.assertFalse(judge(trace(altered))["passed"])
        self.assertEqual(judge(trace(altered))["correct"],5)


class GuideTests(unittest.TestCase):
    def test_window_visibility_transitions_are_directional(self):
        tick = dict(before=1000,after=1301,seen=[[1315,0],[1560,1]])
        self.assertEqual(transition(tick,True),409.5)
        with self.assertRaises(ValueError):
            transition(tick,False)
        with self.assertRaises(ValueError):
            transition(dict(tick,after=1680),True)

    def test_native_overlay_must_not_obstruct_target(self):
        record = dict(id="sample-1", prompt="位置", source="voice", client="Doudive",
                      build="a"*64, passed=True, clear="GUIDE clear=21ms",
                      show="GUIDE 0 target=位置 ms=213 style=2 max_error_pt=0.6 visible=true badge_overlap=0 inside=1")
        self.assertTrue(parse_guide(record)["passed"])
        with self.assertRaises(ValueError):
            parse_guide(dict(record,show=record["show"].replace("overlap=0","overlap=1")))
        self.assertFalse(parse_guide(dict(record,show=record["show"].replace("0.6","23.0")))["passed"])
