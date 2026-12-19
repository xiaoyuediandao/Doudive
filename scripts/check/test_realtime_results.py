"""Check physical evidence independently of a successful model reply."""
import json
import tempfile
import unittest
from pathlib import Path

from focus_results import grade
from realtime_results import load_handoffs, load_media, names_for, path_result


class Receipts(unittest.TestCase):
    def setUp(self):
        self.local = dict(id="local", client="Doudive", seed=2156, mode="pathway",
                          start=[1000, 1000], finish_ms=705, group="updated", build="a"*64)
        self.names=names_for(2156, "pathway")
        self.lines=[]
        for i,name in enumerate(self.names):
            self.lines.extend([f"{900+150*i} ready {i} {name}",
                               f"{1010+150*i} down {i} true {name}",
                               f"{1020+150*i} pick {i} true {name}"])
        self.lines.append("1700 complete 5")
        self.details=("PATH_START 1000 prompt=...\n"
                      "PATH picks=5 display_ms=Some(700) finish_ms=705 ready_down_ms=[10, 110, 110, 110, 110] err=None\n"
                      "CHECK PASS\n")

    def result(self, lines=None, proof=None):
        return path_result(self.local, "\n".join(lines or self.lines)+"\n---\n"+(proof or self.details))

    def test_real_clicks_and_client_are_independent(self):
        row=self.result()
        self.assertEqual((row["first_ms"],row["typical_ms"],row["display_ms"]),(10,110,700))
        self.assertTrue(row["passed"] and row["verified"])
        failed=self.result(proof=self.details.replace("CHECK PASS","CHECK FAILED connection"))
        self.assertTrue(failed["verified"])
        self.assertFalse(failed["passed"])

    def test_wrong_duplicate_early_and_missing_press(self):
        lines=self.lines
        wrong=[r.replace("down 2 true","down 2 false") for r in lines]
        for changed in (wrong, lines[1:], lines[:4]+lines[5:], lines[:1]+lines[2:],
                        lines[:4]+lines[3:], lines+["1710 ignored"], lines[:-1],
                        lines[:3]+[lines[3].replace("1050","880")]+lines[4:]):
            with self.subTest(lines=changed), self.assertRaises(ValueError):
                self.result(lines=changed)

    def test_forged_success_time_group_and_voice(self):
        for field in ["1000","[10,", "Some(700)", "finish_ms=705", "CHECK PASS"]:
            with self.subTest(field=field),self.assertRaises(ValueError):
                self.result(proof=self.details.replace(field,"999"))
        self.local.update(group="reference")
        with self.assertRaises(ValueError):
            self.result()
        self.local.update(mode="pathcut",group="recovery")
        for i,name in enumerate(names_for(2156,"pathcut")):
            self.lines=[s.replace(self.names[i],name) for s in self.lines]
        proof=self.details+"CLIP simulated\nCLIP corrected=true\n"
        self.assertTrue(self.result(proof=proof)["passed"])
        for bad in [self.details,proof+"CLIP corrected=true\n",proof.replace("CLIP simulated","")]:
            with self.assertRaises(ValueError):
                self.result(proof=bad)

    def test_backup_and_misheard_require_evidence_of_real_audio(self):
        for i,name in enumerate(names_for(2156,"pathheard")):
            self.lines=[s.replace(self.names[i],name) for s in self.lines]
        for mode,evidence in [("pathheard","HOMOPHONE simulated\nHOMOPHONE exact=true\n"),
                    ("pathbackup","BACKUP no input from the interrupted utterance\nBACKUP heard=11 local_ms=5031\n")]:
            self.local.update(mode=mode,group="recovery")
            self.assertTrue(self.result(proof=self.details+evidence)["passed"])
            for bad in [self.details, self.details+evidence+evidence]:
                with self.assertRaises(ValueError):
                    self.result(proof=bad)
        self.local.update(mode="pathvoice",group="voice",finish_ms=None)
        lines=[self.lines[0],self.lines[1].replace("1010","962"),self.lines[2]]
        bad=self.result(lines=lines,proof="PATH_START 1000 prompt=...\nCHECK FAILED unexpected down\n")
        self.assertEqual(bad["premature_ms"],38)
        self.assertIsNone(bad["first_ms"])
        self.assertFalse(bad["verified"] or bad["passed"])

    def test_interrupted_speech_needs_both_evidence_and_events(self):
        self.local.update(mode="pathsplit",group="recovery")
        for i,name in enumerate(names_for(2156,"pathsplit")):
            self.lines=[s.replace(self.names[i],name) for s in self.lines]
        proof=self.details+"SPLIT simulated prefix=true\nSPLIT verified=true\n"
        self.assertTrue(self.result(proof=proof)["passed"])
        for bad in [self.details,proof+"SPLIT rejected\n",proof.replace("SPLIT verified=true","")]:
            with self.assertRaises(ValueError):
                self.result(proof=bad)
        self.local.update(mode="pathorphan")
        proof=("PATH_START 1000 prompt=example\nPATH picks=0 display_ms=None finish_ms=705 ready_down_ms=[] err=None\n"
               "SPLIT simulated prefix=false\nSPLIT rejected\nPATH ignored orphan\nCHECK PASS\n")
        self.assertTrue(self.result(proof=proof,lines=self.lines[:1])["stopped"])
        for lines in (self.lines,self.lines[:2]):
            with self.assertRaises(ValueError):
                self.result(proof=proof,lines=lines)

    def test_peer_uses_midpoint_and_does_not_invent_a_client_receipt(self):
        row=dict(id="sk",client="Skydive",group="reference",mode="pathway",seed=2156,start=[991,1009])
        data="\n".join(self.lines)
        result=path_result(row,data)
        self.assertEqual(result["display_ms"],700)
        self.assertEqual(result["uncertainty_ms"],9)
        self.assertIsNone(result["finish_ms"])
        for wrong in [dict(row,start=[1000,1020]),dict(row,finish_ms=700),dict(row,id="../token")]:
            with self.assertRaises(ValueError):
                path_result(wrong,data)

    def test_no_confirmation_means_no_click(self):
        text="---\nCHECK PASS\nGUIDE preference expiry, no click\n"
        self.assertTrue(grade("proof","markask",text,"b"*64)["passed"])
        for bad in ["10 绿色按钮\n"+text, text.replace("no click","unknown")]:
            self.assertFalse(grade("proof","markask",bad,"b"*64)["passed"])

    def test_handoff_needs_two_verified_inputs(self):
        entry=dict(id="local",client="Doudive",variant="local",stage="release",build="c"*64)
        record=("OVERLAP step=1 event_ms=52 ready_ms=33 prior_open=true\n"
                "OVERLAP step=2 event_ms=52 ready_ms=42 prior_open=true\n"
                "OVERLAP overall_ms=310 receipt_to_new_request=[33, 42] inputs=2\n"
                "CHECK PASS\ntool 点击 (55, 91) 绿色按钮\nADVANCE step=1\n"
                "tool 点击 (16, 44) 红色按钮\nADVANCE step=2\n")
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            (root/"handoffs.json").write_text(json.dumps([entry]))
            (root/"events").mkdir()
            file=root/"events/local.txt"
            file.write_text(record)
            self.assertTrue(load_handoffs(root)[0]["passed"])
            for bad in [record.replace("true","false"), record.replace("红色","蓝色"),
                        record.replace("ms=310","ms=31"),record+"tool 点击 (7, 8) 蓝色按钮\n"]:
                file.write_text(bad)
                with self.assertRaises(ValueError):
                    load_handoffs(root)

    def test_media_pairing_and_expected_values(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            src=Path(__file__).resolve().parents[2]/"docs"/"benchmarks"
            for stage in ["initial","repeat"]:
                name=f"seed-{stage}.jsonl"
                file=root/name
                file.write_text((src/name).read_text())
            self.assertTrue(load_media(root))
            lines=file.read_text().splitlines()
            file.write_text("\n".join(lines[:-1]))
            with self.assertRaises(ValueError):
                load_media(root)
            item=json.loads(lines[-1])
            item["expected"][1]="123456"
            file.write_text("\n".join(lines[:-1]+[json.dumps(item)]))
            with self.assertRaises(ValueError):
                load_media(root)


if __name__=="__main__":
    unittest.main()

