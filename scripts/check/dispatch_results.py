"""Measure only foreground page events. No model or binary is needed to compare them."""
import json
from pathlib import Path
import re
from statistics import median


def read_dispatch(text, start):
    before, after = start
    if not 0 < before <= after <= before + 2000:
        raise ValueError("Invalid start interval")
    lines = text.splitlines()
    sample = re.fullmatch(r"([0-9]+) sample ([ABC]) ([0-9]{1,10})", lines.pop(0) if lines else "")
    if not sample or not 0 < int(sample[1]) <= before:
        raise ValueError("Missing initial sample")
    last = int(sample[1])
    first = complete = pending = None
    steps, latencies = [], []
    count = missed = 0
    for line in lines:
        timestamp, event = line.split(" ", 1)
        if not re.fullmatch(r"[0-9]+", timestamp) or int(timestamp) < last:
            raise ValueError("Unexpected chronology")
        last = int(timestamp)
        ready = re.fullmatch(r"ready ([1-8])((?: [A-C]-(?:17|71)){7})", event)
        pick = re.fullmatch(r"pick ([1-8]) ([A-C]-(?:17|71))", event)
        if ready and pending is None and int(ready[1]) == count + 1:
            target, *options = ready[2].split()
            if len(set(options)) != 6 or target not in options or (count == 0 and last > before):
                raise ValueError("Malformed layout or late start")
            steps.append(event)
            pending = (last, target)
        elif last < before:
            raise ValueError("Early action")
        elif pick and pending and int(pick[1]) == count + 1:
            first = first or last
            if pending[1] == pick[2]:
                if count:
                    latencies.append(last - pending[0])
                count += 1
                pending = None
            else:
                missed += 1
        elif event in ("地址栏误触", "outside " + str(count)):
            missed += 1
            first = first or last
        elif event == "done 8" and count == 8 and complete is None:
            complete = last
        else:
            raise ValueError("Bad target, sequence, or event")
    if not steps or (count == 8 and not complete):
        raise ValueError("Truncated event stream")

    def elapsed(t):
        return None if t is None else round((t - (before + after) / 2) / 1000, 4)

    stats = dict(pair=sample[2], correct=count, missed=missed,
                 passed=int(complete is not None and not missed), t_first_s=elapsed(first),
                 t_done_s=elapsed(complete), clock_half_width_s=(after-before)/2000,
                 median_ms=median(latencies) if len(latencies) == 7 else None)
    stats.update({f"target_{i+2}_ms": latencies[i] if i < len(latencies) else None for i in range(7)})
    return stats, [sample[3], *steps]


def load_dispatch(directory: Path):
    entries = json.loads((directory / "dispatch.json").read_text(encoding="utf-8"))
    seen, layouts, rows = set(), {}, []
    groups = {"baseline": "Doudive", "reference": "Skydive", "updated": "Doudive", "development": "Doudive"}
    ids = set()
    for info in entries:
        label, group = info["id"], info["group"]
        if (not label.replace("-", "").isalnum() or label in ids or group not in groups):
            raise ValueError("Invalid run metadata")
        ids.add(label)
        raw = (directory / "events" / (label + ".txt")).read_text(encoding="utf-8")
        stats, layout = read_dispatch(raw, info["start"])
        pair = stats["pair"]
        old = layouts.get(pair, [])
        if any(a != b for a, b in zip(layout, old)):
            raise ValueError("Layout or target differs within pair")
        if len(layout) > len(old):
            layouts[pair] = layout
        if group != "development":
            if (pair, group) in seen:
                raise ValueError("Duplicate group")
            seen.add((pair, group))
        rows.append(dict(id=label, group=group, client=groups[group], **stats))
    if len(seen) != 9:
        raise ValueError("Three matched sequences expected")
    return sorted(rows, key=lambda r: (r["pair"], list(groups).index(r["group"])))
