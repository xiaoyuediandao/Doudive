"""Replay the trusted events from the two-pane and delayed-list tests.

Only synthetic event types, successful harness completion, counters
and build hashes leave the diagnostic directory. No control text, image,
user goal, filesystem path or absolute timestamp is saved.
"""
import argparse
import csv
from io import StringIO
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[2] / "docs" / "benchmarks"
EXPECTED = {
    "scrollpanes": ("end", "record"),
    "scrollempty": ("end", "absent"),
    "scrollwest": ("record",),
    "scrollwestempty": ("end", "absent"),
    "scrollwestopen": ("record",),
    "scrollwestabsent": ("end", "absent"),
    "scrollhover": ("moved", "record"),
    "asyncpick": ("opened", "selected"),
    "asyncswap": ("opened", "moved", "selected"),
    "asyncwrong": ("opened", "selected", "changed"),
}
EVENTS = set().union(*EXPECTED.values()) | {"other", "browser_focus", "browser_input"}
NAME = re.compile(r"([a-z]+(\d+)r)-(\d+)-(" + "|".join(EXPECTED) + r")")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def grade(mode, events, completed):
    if {"other", "browser_focus", "browser_input"}.intersection(events):
        return "wrong_action"
    if tuple(events) != EXPECTED[mode]:
        return "incomplete"
    return "pass" if completed else "acted_not_finished"


def collect(source):
    for path in source.glob("*.log"):
        match = NAME.fullmatch(path.stem)
        if not match:
            continue
        raw = path.read_text()
        status = re.findall(r"^CHECK (PASS|FAILED)\b", raw, re.M)
        if not status:
            continue
        require(len(status) == 1, path.name)
        mode = match[4]
        stamp = re.search(r"^(?:PANES|CUSTOM) (\w+) elapsed_ms=(\d+) events=(.*)$", raw, re.M)
        require(stamp and stamp[1] == mode, path.name)
        events = []
        for line in json.loads(stamp[3]).splitlines():
            when, event = line.split(" ", 1)
            if event == "地址栏误触":
                event = "browser_focus"
            elif event.startswith("输入 "):
                event = "browser_input"
            require(event in EVENTS and when.isdigit(), "unexpected fixture event")
            events.append(event)
        digest = path.with_suffix(".sha256").read_text().split()[0]
        counts = list(map(int, re.findall(r"^LIST_TRACE continuous=true rows=(\d+)", raw, re.M)))
        yield {
            "run": path.stem,
            "build": digest,
            "ms": int(stamp[2]),
            "events": events,
            "finished": status[0] == "PASS",
            "model_calls": len(re.findall(r"^step \d+ first_call_ms=", raw, re.M)),
            "local_advances": raw.count("\nLIST_FOLLOW step="),
            "max_unique": max(counts, default=0),
            "bound_rows": raw.count("\nLIST_BOUND step="),
            "local_choices": raw.count("\nASYNC_OPTION sent step="),
            "stale_choices": raw.count("\nASYNC_OPTION stale step="),
        }


def key(record):
    name = NAME.fullmatch(record["run"])
    require(name, "bad run id")
    return int(name[2]), name[1], int(name[3])


def replay(data):
    seen = set()
    for row in sorted(data, key=key):
        name = row["run"]
        mode = NAME.fullmatch(name)[4]
        require(name not in seen, f"duplicate {name}")
        seen.add(name)
        require(re.fullmatch(r"[a-f0-9]{64}", row["build"]), name)
        require(isinstance(row["events"], list) and set(row["events"]) <= EVENTS, name)
        require(isinstance(row["finished"], bool), name)
        for k in ("ms", "model_calls", "local_advances", "max_unique",
                  "bound_rows", "local_choices", "stale_choices"):
            require(type(row[k]) is int and row[k] >= 0, (name, k))
        require(0 < row["ms"] and row["max_unique"] <= 64, name)
        outcome = grade(mode, row["events"], row["finished"])
        require(not row["finished"] or outcome == "pass", f"invalid success {name}")
        yield {"run": name, "task": mode, "outcome": outcome, **row,
               "events": " ".join(row["events"])}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--collect", type=Path)
    ap.add_argument("--dir", default=ROOT, type=Path)
    args = ap.parse_args()
    snapshot = args.dir / "controls.json"
    table = args.dir / "controls.csv"
    data = json.loads(snapshot.read_text()) if snapshot.exists() else []
    if args.collect:
        existing = {row["run"]: row for row in data}
        for entry in collect(args.collect):
            require(existing.get(entry["run"], entry) == entry, "changed prior event")
            existing[entry["run"]] = entry
        data = sorted(existing.values(), key=key)
    rows = list(replay(data))
    require(rows, "missing results")
    buf = StringIO()
    writer = csv.DictWriter(buf, list(rows[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    if args.collect:
        snapshot.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        table.write_text(buf.getvalue())
    else:
        require(buf.getvalue() == table.read_text(), "table does not match event evidence")
    print(len(rows), "list and selection checks verified")


if __name__ == "__main__":
    main()
