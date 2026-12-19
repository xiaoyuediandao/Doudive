"""Offline checks for the two clients' common stopwatch and sanitized report."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from benchmark_summary import load_runs, render_csv
from formbench_results import read_run, sanitize, client_check


class ResultsTest(unittest.TestCase):
    def test_phase_timings_keep_no_screen_or_tool_content(self):
        from phase_times import extract, summarize
        sample="STEP 1 AX 36ms private label\nstep 1 first_call_ms=2100\naction error private account\nSTEP 2 AX 41ms\nORDER verified continuation 2\nstep 3 first_call_ms=900\n"
        series=extract(sample)
        self.assertNotIn("private",json.dumps(series))
        run=dict(id="a",client="Doudive",group="development",task="demo",t_check_s=4)
        result=summarize(run,series)
        self.assertEqual(result["first_total_s"],3)
        self.assertEqual(result["first_median_ms"],1500)
        self.assertEqual(result["ax_total_s"],.077)
        self.assertEqual(result["action_errors"],1)
        self.assertEqual(result["verified_drag"],1)
        update=summarize(run,extract(sample+"STEP 2 AX 120ms\n"))
        self.assertEqual(update["ax_repeat"],1)
        self.assertEqual(update["ax_total_s"],.197)
        for bogus in [[[0,10]],[[1,10]]*6]:
            with self.assertRaises(ValueError):
                summarize(run,dict(series,ax=bogus))
        for data in [dict(series,first=[[2,50],[1,30]]),dict(series,action_errors="private"),dict(series,ax=[[2,False]]),dict(series,other="private")]:
            with self.assertRaises(ValueError):
                summarize(run,data)

    events = """985 action click before start
990 grade 0/20 idle
1120 action pointerdown private-text
1134 action pointerup
1230 grade 11/20 running
1920 action input INPUT
2000 grade 18/20 finished
2000 score {"score":91.4,"grade":"A","ms":810,"clicks":1,"invalid":0,"secret":"name"}
2100 action pointerdown
2200 grade 20/20 finished
2201 score {"score":100,"grade":"S","ms":810,"clicks":1}
2500 action click
"""

    def test_correction_has_its_own_clock(self):
        r = read_run(self.events, 1000, 1100)
        self.assertEqual(r['first_ms'], [20, 120])
        self.assertEqual(r['result_ms'], [900, 1000])
        self.assertEqual(r['first_to_result_ms'], 880)
        self.assertEqual(r['final_result_ms'], [1100, 1200])
        self.assertEqual(r['first_at_least_ms'], {'10': [130, 230], '20': [1100, 1200]})
        self.assertEqual(r['last_action_ms'], [1400, 1500])
        self.assertEqual(r['recorded_events'], dict(pointerdown=1, input=1, wheel=0))
        self.assertFalse(r['passed'])
        self.assertTrue(r['final_passed'])
        self.assertEqual(r['scorecard']['score'], 91.4)
        self.assertEqual(r['final_scorecard']['score'], 100)

    def test_visible_score_must_remain_correct(self):
        events = self.events + "2510 grade 20/20 finished\n"
        self.assertEqual(read_run(events, 1000, 1100)["verified_ms"], [1100, 1200])
        events += "2530 grade 19/20 finished\n"
        self.assertIsNone(read_run(events, 1000, 1100)["verified_ms"])
        events += "2600 grade 20/20 finished\n"
        self.assertEqual(read_run(events, 1000, 1100)["verified_ms"], [1500, 1600])

    def test_incomplete_and_no_action(self):
        for raw in ('1120 action click\n1400 grade 20/20 running', '1200 grade 20/20 finished'):
            r = read_run(raw, 1000, 1000)
            self.assertIsNone(r["first_to_result_ms"])
            self.assertFalse(r["passed"] or r["final_passed"])
        self.assertIsNone(read_run('1120 action click\n1400 grade 20/20 running', 1000, 1000)['result_ms'])

    def test_client_status_and_grade_are_independent(self):
        log = 'BENCH sample 4100ms exact=4 correct=4 total=4 phase="finished" error=Some("private")'
        self.assertEqual(client_check(log), {"client_end":"stopped", "checked_ms":4100})
        self.assertEqual(client_check(log.replace('Some("private")','None'))["client_end"], 'ended')
        self.assertEqual(client_check(log + "\n" + log), {})

    def test_only_stats_leave_fixture(self):
        raw = self.events + '2701 arbitrary data\n2702 score {"score":"abc","clicks":true,"grade":"secret","shown":1e99,"miss":NaN}\n'
        rendered = '\n'.join(sanitize(raw)) + '\n'
        self.assertNotRegex(rendered, 'private|secret|name|abc|true|NaN|arbitrary|shown')
        self.assertEqual(list(sanitize(rendered)), rendered.splitlines())
        self.assertEqual(read_run(rendered, 1000, 1100)['exact'], 18)

    def test_inconsistent_clock_or_grades(self):
        for invalid in ['1010 grade 4/3 running', '1010 grade 1/3 running\n1210 grade 8/10 finished']:
            with self.assertRaises(ValueError):
                read_run(invalid, 1000, 1000)
        with self.assertRaises(ValueError):
            read_run('', 1000, 995)

    def test_summary_can_be_rebuilt_but_never_embeds_raw_logs(self):
        with TemporaryDirectory() as path:
            root = Path(path)
            (root / 'events').mkdir()
            row = dict(id='case', task='synthetic', group='comparison', start=[1000, 1100], client='app')
            (root / 'runs.json').write_text(json.dumps([row]))
            log = root / 'events/case.txt'
            log.write_text(self.events)
            with self.assertRaises(ValueError):
                load_runs(root)
            log.write_text('\n'.join(sanitize(self.events)) + '\n')
            data = load_runs(root)
            self.assertEqual(data[0]['t_grade_s'], .95)
            self.assertEqual(data[0]['t_final_s'], 1.15)
            self.assertEqual(data[0]['score_source'], 'events')
            self.assertEqual(render_csv(data), render_csv(load_runs(root)))


if __name__ == '__main__':
    unittest.main()
