"""An empty event log is insufficient evidence of blocking a live command."""
import unittest

from focus_results import grade


class VoiceWindow(unittest.TestCase):
    @staticmethod
    def verify(before, after):
        return grade("test-voicecover", "voicecover", before + "---\n" + after + "CHECK PASS\n", "a" * 64)

    def test_block_late_arrival(self):
        ok = "VOICE_WINDOW sent_matches=true accepted=false at_ms=910\n"
        ready = "750 cover-ready\n"
        accepted = ok.replace("accepted=false", "accepted=true")
        self.assertTrue(self.verify(ready, ok)["passed"])
        self.assertEqual(self.verify(ready, ok)["transition_ms"], 160)
        for trace in ["", ok.replace("910", "725"), ok + ok, accepted, ok + accepted]:
            self.assertFalse(self.verify(ready, trace)["passed"])
        for events in ["", ready+"926 cover-event\n", "541 cover-event\n"+ready]:
            self.assertFalse(self.verify(events, ok)["passed"])
