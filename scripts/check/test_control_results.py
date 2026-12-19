import unittest
from control_results import grade, replay


class ControlTest(unittest.TestCase):
    def test_wrong_and_extra_actions_fail_even_with_correct_later_event(self):
        self.assertEqual(grade("scrollwestempty", ["other", "end", "absent"], True),
                         "wrong_action")
        self.assertEqual(grade("scrollhover", ["record", "moved"], True), "incomplete")
        self.assertEqual(grade("asyncpick", ["opened", "selected", "selected"], True),
                         "incomplete")
        self.assertEqual(grade("scrollpanes", ["end", "record"], False),
                         "acted_not_finished")
        self.assertEqual(grade("asyncswap", ["opened", "moved", "selected"], True),
                         "pass")

    def test_disagreeing_value_requires_a_deliberate_stop(self):
        events = ["opened", "selected", "changed"]
        self.assertEqual(grade("asyncwrong", events, True), "pass")
        self.assertNotEqual(grade("asyncwrong", events, False), "pass")
        self.assertEqual(grade("asyncwrong", events + ["other"], True), "wrong_action")

    def test_cannot_report_unverified_completion_or_duplicate(self):
        r = dict(run="stage119r-8-scrollwest", build="e"*64, ms=8100, events=["record"],
                 finished=True, model_calls=2, local_advances=1, max_unique=9,
                 bound_rows=1, local_choices=0, stale_choices=0)
        self.assertEqual(list(replay([r]))[0]["outcome"], "pass")
        with self.assertRaises(ValueError):
            list(replay([r, r]))
        for change in [dict(events=[]), dict(max_unique=70), dict(events=["unknown"])]:
            with self.assertRaises(ValueError):
                list(replay([{**r, **change}]))
