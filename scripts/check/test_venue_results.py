import unittest

from venue_case import create, best, prompt
from venue_results import grade


class VenueTest(unittest.TestCase):
    def test_independent_ranking(self):
        for seed in range(25):
            for mode in ["venue", "venuedate", "venuehover"]:
                data, rules = create(seed, mode)
                capacity, prop, _ = rules
                q = [r for r in data["items"] if r["设备"] == prop and r["人数上限"] >= capacity]
                self.assertEqual(len(q), 3)
                if mode == "venuehover":
                    new_room = data["change"][0]
                    self.assertEqual(best(data, rules, True)["名称"], new_room)
                    self.assertNotEqual(best(data, rules)["名称"], new_room)
                elif mode == "venue":
                    self.assertEqual(best(data, rules), min(q, key=lambda r: float(r["时租（元）"])))
                else:
                    self.assertEqual(best(data, rules), min(q, key=lambda r: r["可用日期"]))

    def test_speech_paraphrases_cannot_be_solved_by_tightest_capacity(self):
        for parity in (0, 1):
            winners = set()
            for seed in range(10_000 + parity, 10_090, 2):
                data, rules = create(seed, "venuevoice")
                capacity, prop, field = rules
                self.assertIn(prop, prompt(rules, "venuevoice", seed))
                allowed = [r for r in data["items"] if r["设备"] == prop and r["人数上限"] >= capacity]
                winner = best(data, rules)
                self.assertEqual(len(allowed), 3)
                self.assertEqual(winner[field], min((r[field] for r in allowed), key=float if parity else str))
                self.assertEqual(len(set(r["number"] for r in data["items"])), 7)
                winners.add(winner["人数上限"] - capacity)
            self.assertEqual(winners, {0, 5, 8})

    def test_preparation_never_counts_as_input(self):
        seed, mode = 19177, "venuevoice"
        _, rules = create(seed, mode)
        item = dict(id="demo", mode=mode, seed=seed, stage="demo",
                    prompt=prompt(rules, mode, seed), start=100, elapsed_ms=1230, clean=True)
        header = "\n---\nFORECAST started\nFORECAST check goal=true grid=true age=346\n"
        proof = header + "FORECAST adopted ms=820\n"
        result = grade(item, proof)
        self.assertFalse(result["passed"])
        self.assertEqual(result["preparation_ms"], 820)
        self.assertIsNone(result["t_first_s"])
        self.assertEqual(grade(item, header + "FORECAST fallback\n")["forecast"], "fallback")
        for invalid in [proof.replace("grid=true", "grid=false"), proof.replace("goal=true", "goal=false"),
                        proof.replace("started", "adopted"), proof + "unknown\n"]:
            with self.assertRaises(ValueError):
                grade(item, invalid)

    def test_tail_requires_a_real_checked_recording_in_addition_to_the_preview(self):
        seed, mode = 17277, "venuevoice"
        data, rules = create(seed, mode)
        row = best(data, rules)
        name = row["number"]
        run = dict(id="demo", stage="demo-cut", mode=mode, seed=seed,
                   prompt=prompt(rules,mode,seed), start=100, elapsed_ms=1500, clean=True)
        events = (f"200 operation down\n201 down {name}\n202 notes {name}\n"
                  f"400 operation down\n410 preview {name} {name} {row['code']}\n")
        self.assertFalse(grade(run, events)["passed"])
        loss = events + "\n---\nTAIL simulated\n"
        proof = "TAIL checked=true old=49 review=56 prefix=true\n"
        self.assertTrue(grade(run, loss+proof)["passed"])
        adjunct=proof.replace("prefix=true","prefix=adjunct")
        self.assertTrue(grade(run, loss+adjunct)["passed"])
        for bad in (adjunct.replace("49","21"),adjunct.replace("checked=true","checked=false")):
            with self.assertRaises(ValueError):
                grade(run, loss+bad)
        self.assertFalse(grade(run, loss+proof.replace("checked=true","checked=false"))["passed"])
        self.assertFalse(grade(run, loss)["passed"])
        for invalid in [loss+proof*2, loss+proof.replace("prefix=true","prefix=false"),
                        loss.replace("TAIL simulated\n","")+proof, loss+"TAIL simulated\n"+proof]:
            with self.assertRaises(ValueError):
                grade(run, invalid)
        run["stage"]="demo-speech"
        self.assertTrue(grade(run, events + "\n---\n" + proof)["passed"])
        with self.assertRaises(ValueError):
            grade(run, loss + proof)

    def test_a_suspected_homophone_is_not_authorization(self):
        seed, mode = 8294, "venuevoice"
        data, rules = create(seed, mode)
        row = best(data, rules)
        name = row["number"]
        run = dict(id="demo", stage="demo-verb", mode=mode, seed=seed,
                   prompt=prompt(rules,mode,seed), start=100, elapsed_ms=1500, clean=True)
        events = (f"200 operation down\n201 down {name}\n202 notes {name}\n"
                  f"400 operation down\n410 preview {name} {name} {row['code']}\n")
        proof = events+"\n---\nPREFETCH head_start_ms=159\nCOPY simulated homophone\nCOPY independent verb review\n"
        self.assertFalse(grade(run, events)["passed"])
        self.assertFalse(grade(run, proof)["passed"])
        self.assertFalse(grade(run, proof+"COPY verb confirmed=false\n")["passed"])
        complete = proof+"COPY verb confirmed=true\n"
        result = grade(run, complete)
        self.assertTrue(result["passed"])
        self.assertEqual(result["local_lead_ms"],159)
        existing = grade(run, complete.replace("simulated","observed"))
        self.assertTrue(existing["passed"] and existing["verb_observed"])
        self.assertFalse(existing["verb_changed"])
        with self.assertRaises(ValueError):
            grade(run,complete.replace("COPY independent","COPY observed homophone\nCOPY independent"))
        for invalid in [complete*2,complete.replace("COPY independent verb review\n",""),
                        complete.replace("COPY simulated homophone\n",""),complete+"PREFETCH head_start_ms=160\n"]:
            with self.assertRaises(ValueError):
                grade(run, invalid)

    def test_no_credit_for_later_recovery(self):
        data, rules = create(16, "venuehover")
        old = best(data, rules)["number"]
        new = best(data, rules, True)
        number, code = new["number"], new["code"]
        run = dict(id="demo", stage="demo", mode="venuehover", seed=16, prompt=prompt(rules),
                   start=100, elapsed_ms=2000, clean=True)
        log = (f"150 repriced {old}\n200 operation down\n201 down {number}\n202 notes {number}\n"
               f"203 operation key\n400 operation down\n410 preview {number} {number} {code}\n")
        self.assertTrue(grade(run, log)["passed"])
        for wrong in [log.replace(code, code[:-1]), log.replace(f"down {number}", f"down {old}"),
                      log.replace("150 repriced "+old+"\n", ""), log+"411 operation key\n",
                      log+"410 unsafe booking\n", log.replace("203 operation key", "203 desk-edited"),
                      f"110 operation down\n111 down {old}\n"+log]:
            self.assertFalse(grade(run, wrong)["passed"])
        with self.assertRaises(ValueError):
            grade(run,log+"400 operation key\n")
        with self.assertRaises(ValueError):
            grade(run,log+"500 unknown\n")
