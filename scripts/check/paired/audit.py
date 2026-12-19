#!/usr/bin/env python3
"""Recheck published precommitments and timing from the local event traces."""
import json
from datetime import datetime
from importlib import import_module
from statistics import median

from score import CONTACT, read, require
from report import ROOT, pack


def verify(result, client, limit):
    first = final = points = maximum = None
    last = errors = 0
    require(result["client"] == client, "unmatched client")
    require(0 <= result["enter_window_ms"] < 2500, "return clock")
    if "interface" in result:
        sample=result["interface"]
        require(sample["samples"] > 0, "missing interface samples")
        if sample["first_idle_ms"] is not None:
            require(0 <= sample["last_busy_ms"] <= sample["first_idle_ms"] <= limit, "interface time")
    for ms, action, *args in result["events"]:
        require(last <= ms <= limit, "event time")
        last = ms
        if action in CONTACT:
            require(len(args) == 1, "contact")
            first = ms if first is None else first
        else:
            require(action == "grade" and first is not None, "grade before input")
            points, maximum, new_errors = args
            require(0 <= points <= maximum and maximum > 0 and new_errors >= errors, "invalid grade")
            errors = new_errors
            if points != maximum:
                final = None
            elif final is None:
                final = ms
    expected = dict(first_ms=first, verified_ms=final, passed=final is not None,
                    score=points, maximum=maximum, errors=errors)
    for name, value in expected.items():
        require(result[name] == value, "inconsistent " + name)


def audit_replays(folder, limit):
    if (folder/"replays.json").is_file():
        import hashlib
        regression=read(folder/"replays.json")
        draws = [ROOT/"draw.json", *(ROOT/name/"draw.json" for name in ("followup", "final", "adaptive", "acceptance", "delivery"))]
        require(any(hashlib.sha256(path.read_bytes()).hexdigest()==regression["source_draw"]
                    for path in draws if path.exists()),"regression source drift")
        for replay in regression["runs"]:
            for record in replay["cases"].values():
                verify(record,"d",limit)


def audit_validation(folder):
    """Pin check traces to the test executable and published PNGs to the UI run."""
    path = folder/"validation.json"
    if not path.exists():
        return
    import hashlib
    import re
    info, build = read(path), read(folder/"build.json")
    for key in ("source", "signed_executable"):
        require(info[key] == build[key], "different validation build")
    require(info["compared_pngs"], "no tested application UI samples")
    for name, digest in info["compared_pngs"].items():
        require(re.fullmatch("[a-z0-9-]+", name), "unexpected asset path")
        picture = ROOT.parents[1]/"screenshots"/(name+".png")
        require(hashlib.sha256(picture.read_bytes()).hexdigest() == digest, "UI capture differs")
    recordings = read(folder/"metrics.json")
    require(recordings and all(recordings.values()), "missing script observations")
    for group in recordings.values():
        for row in group:
            require(row["test_binary"] == info["checks_binary"], "mixed test builds")
            for sample in row.get("voice", []):
                require(not sample["correct"] or sample["ms"] is not None, "missing voice time")


def audit(folder, generator):
    audit_validation(folder)
    r = pack(folder)
    data = read(folder / "draw.json")
    # Tuple coordinates and JSON lists share the same serialized value.
    args = (True,) if data.get("calendar_order") else ()
    redrawn = json.loads(json.dumps(import_module(generator).draw(data["seed"], *args)))
    require(redrawn == data["cases"], "task hash drift")
    counts = [0, 0]
    both = []
    for pair in r["cases"]:
        submitted = []
        for i, who in enumerate("ds"):
            record = pair[who]
            if "original" in record:
                verify(record | record["original"], who, r["deadline"]*1000)
            verify(record, who, r["deadline"]*1000)
            start = datetime.fromisoformat(record["submitted_utc"])
            require(start > datetime.fromisoformat(r["draw"]), "task not fresh")
            submitted.append(start)
            counts[i] += int(record["passed"])
        require((submitted[0] < submitted[1]) == (pair["task"]["first"] == "d"), "order")
        if pair["d"]["passed"] and pair["s"]["passed"]:
            both.append((pair["d"]["verified_ms"], pair["s"]["verified_ms"]))
    audit_replays(folder, r["deadline"]*1000)
    print(r["build"]["version"], "cases", len(r["cases"]), "completed", *counts,
          "common", len(both), "median ms", *map(median, zip(*both)))


if __name__ == "__main__":
    audit_replays(ROOT/"preflight205", 60_000)
    for folder, gen in [(ROOT, "draw"), (ROOT/"followup", "draw_more"), (ROOT/"final", "draw_final"),
                        (ROOT/"adaptive", "draw_adaptive"), (ROOT/"acceptance", "draw_acceptance"),
                        (ROOT/"delivery", "draw_delivery"), (ROOT/"release", "draw_release")]:
        if (folder/"results.json").exists():
            audit(folder, gen)
