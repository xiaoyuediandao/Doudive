"""Offline verification of native Safari input timings on local synthetic pages."""
import argparse
import csv
from io import StringIO
import json
from pathlib import Path
import re
from statistics import median

DEFAULT = Path(__file__).resolve().parents[2] / "docs" / "benchmarks"
RUN = re.compile(r"grid(\d+)r-(\d+)-(safarigrid|safarientry)")


def check(ok, why):
    if not ok:
        raise ValueError(why)


def collect(log):
    text = log.read_text()
    checks = re.findall(r"^CHECK (PASS|FAILED)\b", text, re.M)
    if not checks:
        return None
    check(len(checks) == 1, log.name)
    items = []
    for n, role, elapsed in re.findall(r"^GRID n=(\d+) role=(\w+) elapsed_ms=(\d+)$", text, re.M):
        check(int(n) == len(items), log.name)
        items.append([role, int(elapsed)])
    costs = re.search(r"^GRID verified=(\d+) total_ms=(\d+) input_ms=(\d+) guards_ms=(\d+)$", text, re.M)
    trace = [
        list(map(int, m.groups())) for m in re.finditer(
            r"^MENU posted_us=(\d+) dismissed_us=(\d+) ready_us=(\d+)$", text, re.M)
    ]
    reads = list(map(int, re.findall(r"^POPUP native=true found_us=(\d+)$", text, re.M)))
    pointers = len(re.findall(r"^NATIVE visible=true pointer=true$", text, re.M))
    # No browser content, requested labels or coordinates go into the report.
    return dict(run=log.stem, passed=checks[0] == "PASS",
                build=log.with_suffix(".sha256").read_text().split()[0],
                costs=list(map(int, costs.groups())) if costs else [], items=items, reads=reads,
                trace=trace, pointers=pointers)


def summarize(r):
    name = r["run"]
    m = RUN.fullmatch(name)
    check(m and re.fullmatch(r"[0-9a-f]{64}", r["build"]), name)
    mixed = m[3] == "safarigrid"
    check(type(r["passed"]) is bool, name)
    rows, trace, reads = r["items"], r["trace"], r["reads"]
    check(0 <= len(rows) <= 18 and 0 <= r["pointers"] <= len(reads), name)
    for i, (role, elapsed) in enumerate(rows):
        expected = "AXPopUpButton" if mixed and i % 3 != 2 else "AXTextField"
        check(role == expected and type(elapsed) is int and elapsed > 0, name)
    if r["passed"]:
        count, total, commands, checks = r["costs"]
        check(count == len(rows) == 18, name)
        check(len(trace) == len(reads) == (12 if mixed else 0), name)
        check(total >= max(commands, checks) > 0 and abs(sum(t for _, t in rows) - commands) <= 3, name)
    else:
        count, total, commands, checks = 0, None, None, None
    samples = []
    if r["passed"]:
        for found, (issued, dismissed, stable) in zip(reads, trace):
            check(0 < found <= issued <= dismissed < stable, name)
            samples.append([found, issued - found, dismissed - issued, stable - dismissed])
    phases = [round(median(group) / 1000, 2) for group in zip(*samples)] if samples else [None] * 4

    def latency(role):
        timings = [ms for kind, ms in rows if kind == role]
        return median(timings) if timings else None

    return dict(run=name, passed=r["passed"], verified=count, elapsed_ms=total, input_ms=commands,
                guards_ms=checks, editor_ms=latency("AXTextField"), popup_ms=latency("AXPopUpButton"),
                find_ms=phases[0], send_ms=phases[1], close_ms=phases[2], confirm_ms=phases[3],
                pointers=r["pointers"], build=r["build"])


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--dir", type=Path, default=DEFAULT)
    ap.add_argument("--collect", type=Path)
    args = ap.parse_args()
    raw, output = args.dir / "safari-input.json", args.dir / "safari-input.csv"
    data = json.loads(raw.read_text()) if raw.exists() else []
    known = {r["run"]: r for r in data}
    check(len(known) == len(data), "duplicate test")
    if args.collect:
        for log in args.collect.glob("grid*r-*-safari*.log"):
            if RUN.fullmatch(log.stem) and (row := collect(log)):
                check(known.get(row["run"], row) == row, log.stem)
                known[row["run"]] = row
    data = sorted(known.values(), key=lambda r: tuple(map(int, RUN.fullmatch(r["run"]).groups()[:2])))
    results = [summarize(row) for row in data]
    check(results, "no observations")
    buffer = StringIO()
    writer = csv.DictWriter(buffer, fieldnames=list(results[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(results)
    if args.collect:
        raw.write_text(json.dumps(data, indent=2) + "\n")
        output.write_text(buffer.getvalue())
    else:
        check(buffer.getvalue() == output.read_text(), "results changed")
    print(len(results), "Safari control tests verified")


if __name__ == "__main__":
    main()
