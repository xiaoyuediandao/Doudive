"""Export only phase timings and counts from Doudive's local diagnostic log."""
import re
from statistics import median


def extract(log):
    # These are sent to stderr from inside the fixture runner. Never copy
    # the rest of a line, especially AX labels, tool values, or error text.
    def series(pattern):
        return [[int(i), int(ms)] for i, ms in re.findall(pattern, log, re.MULTILINE)]
    return {
        "first": series(r"^step (\d+) first_call_ms=(\d+)$"),
        "ax": series(r"^STEP (\d+) AX (\d+)ms(?: |$)"),
        "action_errors": len(re.findall(r"^action error ", log, re.MULTILINE)),
        "verified_drag": len(re.findall(r"^ORDER verified continuation \d+$", log, re.MULTILINE)),
    }


def summarize(run, raw):
    if set(raw) != {"first", "ax", "action_errors", "verified_drag"} or run["client"] != "Doudive":
        raise ValueError("unexpected diagnostic data")
    out = {"id": run["id"], "task": run["task"], "group": run["group"]}
    for field in ("first", "ax"):
        series = raw[field]
        last = 0
        repeated = 0
        same = 0
        ms = []
        for point in series:
            if type(point) is not list or len(point) != 2 or any(type(n) is not int for n in point):
                raise ValueError("invalid timing point")
            i, elapsed = point
            # A revoked proposal does not consume a step. The replacement
            # can have the same step number, up to four renewals in a row.
            same = same + 1 if i == last else 0
            if not 1 <= i <= 1000 or i < last or same > 4 or not 0 <= elapsed <= 400000:
                raise ValueError("invalid step or timing")
            repeated += int(i == last)
            last = i
            ms.append(elapsed)
        out[field + "_n"] = len(ms)
        out[field + "_repeat"] = repeated
        out[field + "_total_s"] = round(sum(ms)/1000, 3) if ms else None
        out[field + "_median_ms"] = median(ms) if ms else None
    for field in ("action_errors", "verified_drag"):
        x = raw[field]
        if type(x) is not int or not 0 <= x < 10000:
            raise ValueError("invalid action count")
        out[field] = x
    # The check time includes the independent end-of-task poll. AX and
    # first calls do not account for all time. Do not infer input speed by
    # subtracting them from the overall duration.
    out["t_check_s"] = run["t_check_s"]
    return out
