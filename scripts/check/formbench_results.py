"""Summarize FormBench page events without reading any answers.

    python3 scripts/check/formbench_results.py --events test.ax.events --log test.log
    python3 scripts/check/formbench_results.py --events counterpart.events \
        --start <enter_before_ms> <enter_after_ms>

The first grade and any subsequent on-screen correction are kept separate.
On a failed first validation the exit code is nonzero, even if later corrected. An interrupted run
does not acquire a fabricated finish time. The browser's grade is sampled,
not instantaneous. All durations are wall-clock milliseconds.
"""
from argparse import ArgumentParser
from pathlib import Path
import json
import math
import re


def read_run(events, before, after):
    if not (before > 0 and before <= after):
        raise ValueError("Invalid submission window")
    first, target, phase, score, last_action = None, None, None, None, None
    reached, inputs, downs, wheels = {}, 0, 0, 0
    grades = []

    def bounds(stamp):
        return None if stamp is None else [max(0, stamp - after), stamp - before]

    for line in events.splitlines():
        tokens = line.split()
        if len(tokens) < 3 or not tokens[0].isdigit():
            continue
        stamp = int(tokens[0])
        if stamp < before:
            continue
        if tokens[1] == "score" and grades:
            grades[-1]["scorecard"] = json.loads(line.split(None, 2)[2])
            continue
        if tokens[1] == "action":
            if first is None:
                first = stamp
            last_action = stamp
            if not grades:
                inputs += tokens[2] == "input"
                downs += tokens[2] == "pointerdown"
                wheels += tokens[2] == "wheel"
        if tokens[1] == "grade":
            count, maximum = map(int, tokens[2].split("/"))
            if len(tokens) < 4 or (target and target != maximum) or not 0 <= count <= maximum:
                raise ValueError("Invalid or inconsistent grade events")
            score, target, phase = count, maximum, tokens[3]
            for milestone in range(10, score + 1, 10):
                reached.setdefault(str(milestone), stamp)
            if phase == "finished":
                grades.append(dict(exact=score, result_ms=bounds(stamp), scorecard=None))

    initial = grades[0] if grades else {}
    end = grades[-1] if grades else {}
    final = initial.get("result_ms")
    valid = bool(final and target and first and first - before <= final[1])
    # A final page can change several times after it first appeared.
    # Credit the first perfect observation that did not later regress.
    verified = None
    if valid and phase == "finished":
        for grade in reversed(grades):
            if grade["exact"] != target:
                break
            verified = grade["result_ms"]
    return dict(submit_ms=[before, after], first_ms=bounds(first), result_ms=final,
                first_to_result_ms=(before + final[1] - first if valid else None),
                first_at_least_ms={k: bounds(v) for k, v in reached.items()},
                recorded_events={"input": inputs, "pointerdown": downs, "wheel": wheels},
                phase=phase, exact=initial.get("exact", score), total=target, scorecard=initial.get("scorecard"),
                passed=bool(valid and initial.get("exact") == target),
                final_exact=score, last_action_ms=bounds(last_action), verified_ms=verified,
                final_result_ms=end.get("result_ms"), final_scorecard=end.get("scorecard"),
                final_passed=bool(valid and phase == "finished" and score == target))


def sanitize(events):
    """Only event types, clock values and numeric scores may leave a run."""
    for line in events.splitlines():
        action = re.match(r"^(\d+) action (input|change|click|wheel|pointerdown|pointerup)\b", line)
        grade = re.fullmatch(r"\d+ grade \d+/\d+ (idle|running|finished|paused)", line)
        stats = re.fullmatch(r"(\d+) score (\{.*\})", line)
        if action:
            yield action[0]
        elif grade:
            yield grade[0]
        elif stats:
            raw = json.loads(stats[2])
            fields = {k: raw[k] for k in ["score", "ms", "clicks", "miss", "invalid", "shown", "handled"]
                      if type(raw.get(k)) in (int, float) and 0 <= raw[k] <= 2**53 and math.isfinite(raw[k])}
            if raw.get("grade") in ("S", "A", "B", "C", "D", "F"):
                fields["grade"] = raw["grade"]
            yield f"{stats[1]} score {json.dumps(fields, sort_keys=True, separators=(',', ':'))}"


def client_check(log):
    """Export only observed lifecycle state and elapsed time, never messages."""
    timing = re.findall(r"(?m)^BENCH \w+ (\d+)ms .*? error=(None|Some)\b", log)
    if len(timing) != 1:
        return {}
    ms, error = timing[0]
    state = "stopped" if error == "Some" else "ended"
    # The script captures an independent CHECK for silence and strict score.
    # A wrong grade does not imply the client returned a runtime error.
    if "CHECK FAILED unexpected response" in log:
        state = "reply"
    return {"client_end": state, "checked_ms": int(ms)}


def main():
    p = ArgumentParser(description=__doc__)
    p.add_argument("--events", type=Path, required=True)
    p.add_argument("--export", type=Path, help="save only timestamps, event types and grades")
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--log", type=Path)
    group.add_argument("--start", nargs=2, type=int, metavar=("BEFORE", "AFTER"))
    args = p.parse_args()
    times = args.start
    if args.log:
        log = args.log.read_text()
        matches = re.findall(r"(?m)^BENCH_START (\d+)$", log)
        if len(matches) != 1:
            p.error("Expected one BENCH_START in the signed test log")
        times = [int(matches[0])] * 2
    data = args.events.read_text()
    result = read_run(data, *times)
    if args.export:
        clean = "\n".join(sanitize(data)) + "\n"
        if result != read_run(clean, *times):
            p.error("Sanitized event log does not reproduce this run")
        with args.export.open("x") as file:
            file.write(clean)
    if args.log:
        result.update(client_check(log))
    print(json.dumps(result, ensure_ascii=False, indent=2))
    clean_end = result.get("client_end") in (None, "ended")
    raise SystemExit(0 if result["passed"] and result["final_passed"] and clean_end else 1)


if __name__ == "__main__":
    main()
