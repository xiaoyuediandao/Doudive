import unittest

from speech_results import analyze
from venue_case import create, prompt, best


class TestSpeechProof(unittest.TestCase):
    def setUp(self):
        data, rules = create(87635, "venuevoice")
        r = best(data, rules, updated=True)
        self.item = dict(id="example", stage="test", seed=87635, mode="venuevoice",
                         start=10000, elapsed_ms=3200, clean=True, half=False, sha256="f"*64,
                         group="extra", prompt=prompt(rules, "venuevoice", 87635))
        self.log = """11000 operation down
11000 down {number}
11100 notes {number}
11800 operation down
11890 preview {number} {number} {code}
---
FORECAST started early=true
endpoint tail_ms=Some(425) queue_ms=10 fast=false open=false caption_chars=50
CONTROL admitted at_us=10800000
FORECAST check goal=true grid=true age=5010 early=true
FORECAST received ms=926 empty=false parsed=true
FORECAST adopted ms=5010 early=true
""".format(**r)

    def test_clock_and_early_claim(self):
        row = analyze(self.item, self.log)
        self.assertTrue(row["passed"])
        self.assertEqual(row["admit_ms"], 800)
        self.assertEqual(row["t_first_s"], 1)
        self.assertEqual(row["t_preview_s"], 1.89)
        self.assertEqual(row["reply_ms"], 926)
        self.assertFalse(analyze(dict(self.item, half=True), self.log)["passed"])
        self.assertFalse(analyze(self.item, self.log.replace("11800 operation down", "11800 desk-edited"))["passed"])

    def test_unannounced_or_stale_predicates_cannot_be_scored(self):
        for original, change in [
            ("10800000", "11250000"),
            ("11000 operation", "09000 operation"),
            ("adopted ms=5010", "adopted ms=13000"),
            ("adopted ms=5010", "adopted ms=2"),
            ("grid=true", "grid=false"),
            ("parsed=true", "parsed=false"),
            ("goal=true", "goal=false"),
            ("started early=true", "started early=false"),
        ]:
            with self.assertRaises(ValueError, msg=original):
                analyze(self.item, self.log.replace(original, change))
