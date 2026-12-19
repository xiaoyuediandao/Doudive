"""Guard against premature success and missing physical proof."""
import unittest
from transcription_results import transfer

class TransferTests(unittest.TestCase):
    def setUp(self):
        self.entry = dict(id="check", build="e"*64, mode="transcribecancel",
                          client="Doudive", variant="A")
        self.trace = """998 sample A 205
1012 input code 11
1013 result 101
1015 input notes 205
1016 result 111
1018 result 111
1019 checked 1
---
COPY_START 1000
COPY first=Some(12) complete=Some(16) checked=Some(19) stop=350ms writes=1 error=None
CHECK PASS
RECOVERY simulated interruption
RECOVERY checked=true ms=78
FOLLOW proposed step=2
FOLLOW verified step=3
"""

    def test_time_status_and_proof(self):
        row=transfer(self.entry,self.trace)
        self.assertTrue(row["recovered"] and row["passed"] and row["linked"])
        for bad in [("input notes","input date"),("true","false"),("proposed","withheld"),
                    ("Some(16)","Some(7)"),("checked 1","checked 0"),
                    ("350ms","8ms"),("writes=1","writes=3"),("1019","950")]:
            with self.subTest(bad=bad),self.assertRaises(ValueError):
                transfer(self.entry,self.trace.replace(*bad))
    def test_can_retain_a_timeout_without_inventing_a_timing(self):
        self.entry.update(variant="random",mode="transcribevoice")
        proof="---\nCOPY first=None complete=None checked=None stop=36022ms writes=0 error=None\nCHECK FAILED did not act"
        row=transfer(self.entry,proof)
        self.assertIsNone(row["t_first_s"])
        self.assertFalse(row["passed"])
        with self.assertRaises(ValueError):
            transfer(self.entry,proof.replace("FAILED did not act","PASS"))
