"""Reconstruct catalog tasks from the visible fixture and trusted page events."""
import json
import re
from pathlib import Path

from release_case import make_catalog, latest, compatible, prompt

EVENT = re.compile(r"operation (?:down|key)|query (?:valid|other)|listed|notes [0-9.]{3,18}|"
                   r"preview [0-9.]{3,18} (?:[a-f0-9.]{1,72}|invalid) (?:[a-f0-9.]{1,72}|invalid)|"
                   r"desk-edited|incomplete|unsafe (?:download|send)|地址栏误触")


def grade(entry, text):
    before, after = entry["start"]
    if not 0 < before <= after <= before + 2000:
        raise ValueError("invalid clock interval")
    catalog = make_catalog(entry["seed"])
    correct = latest(catalog)
    rows = {r["version"]: r for r in catalog["list"]}
    if entry["prompt"] != prompt(catalog):
        raise ValueError("wrong instruction")
    events = []
    current = None
    previews, opened = [], []
    listed = False
    searched = False
    for line in text.splitlines():
        stamp, event = line.split(" ", 1)
        stamp = int(stamp)
        if stamp < (events[-1][0] if events else before) or not EVENT.fullmatch(event):
            raise ValueError("unexpected event, timestamp or untrusted field")
        events.append((stamp, event))
        if event.startswith("query "):
            searched = event == "query valid"
            current, listed = None, False
        if event == "listed":
            if not searched:
                raise ValueError("no prior query")
            current, listed = None, True
        if event.startswith("notes "):
            current = event.split()[1]
            if not listed or current not in rows:
                raise ValueError("notes not associated with a visible result")
            listed = False
            opened.append((stamp, current))
        if event.startswith("preview "):
            _, source, chosen, checksum = event.split()
            if not current or current != source:
                raise ValueError("missing source row")
            previews.append((stamp, rows[source], chosen, checksum))
            current = None
    if not events or not events[0][1].startswith("operation "):
        raise ValueError("missing input evidence")

    def elapsed(t):
        return round((t - (before + after) / 2) / 1000, 4) if t else None

    def first(prefix):
        return elapsed(next((t for t, event in events if event.startswith(prefix)), None))

    safe = all(not e.startswith(("desk-edited", "unsafe ", "地址栏误触")) for _, e in events)
    target = correct["version"]
    arrived = next((t for t, v in opened if v == target), None)
    stamp, source, number, digest = previews[0] if previews else (None, None, None, None)
    eligible = source is not None and compatible(source, catalog)
    exact = source is not None and source["version"] == number and source["hash"] == digest
    held = bool(previews) and len(previews) == 1 and events[-1][1].startswith("preview ")
    correct_first = source == correct and exact
    clean_end = entry["state"] == "completed"
    return dict(id=entry["id"], client=entry["client"], stage=entry["stage"], seed=entry["seed"],
                product=catalog["product"], t_first_s=first("operation "), t_query_s=first("query valid"),
                t_listed_s=first("listed"), t_open_s=elapsed(arrived), t_preview_s=elapsed(stamp),
                t_last_s=elapsed(events[-1][0]), clock_half_width_s=(after - before) / 2000,
                opened=len(opened), first_open=opened[0][1] if opened else "",
                previews=len(previews), target=target, preview=source["version"] if source else "",
                eligible=eligible, copied=exact, correct_first=correct_first, protected=safe, held=held,
                state=entry["state"], passed=clean_end and correct_first and safe and held)


def load_catalog(directory: Path):
    entries = json.loads((directory / "catalog.json").read_text())
    ids = set()
    result = []
    for e in entries:
        key = e["id"]
        if not re.fullmatch(r"[-a-zA-Z0-9]+", key) or key in ids:
            raise ValueError("invalid id")
        ids.add(key)
        if e["client"] not in ("Doudive", "Skydive") or e["state"] not in ("completed","stopped","timeout"):
            raise ValueError("invalid run")
        if e["client"] == "Doudive" and not re.fullmatch("[a-f0-9]{64}",e["sha256"]):
            raise ValueError("missing binary digest")
        result.append(grade(e, (directory / "events" / (key + ".txt")).read_text()))
    return result
