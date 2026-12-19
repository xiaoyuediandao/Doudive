"""Recompute the paired drag experiment from a restricted event vocabulary."""
import json
from bisect import bisect_left
from pathlib import Path

NAMES = ("挑选板材", "开料与修边", "砂磨表面", "压制成型", "打蜡上光", "装箱入库")
TARGET = tuple(range(len(NAMES)))


def minimum_moves(order):
    # The undragged rows form an increasing subsequence in the initial order.
    tails = []
    for row in order:
        at = bisect_left(tails, row)
        if at == len(tails):
            tails.append(row)
        else:
            tails[at] = row
    return len(order) - len(tails)


def decode(value):
    order = tuple(NAMES.index(n) for n in value.split("/"))
    if sorted(order) != list(TARGET):
        raise ValueError("Expected a permutation")
    return order


def read_reorder(text, start):
    before, after = start
    if not 0 < before <= after <= before + 2000:
        raise ValueError("Invalid start interval")
    lines = text.splitlines()
    if not lines:
        raise ValueError("Missing events")
    t0, action, value = lines[0].split(" ", 2)
    last = int(t0)
    initial = current = decode(value)
    if action != "initial" or not 0 < last <= before or current == TARGET:
        raise ValueError("Invalid starting state")
    pending = first = first_change = preview = ordered = None
    drags = changed = 0
    for line in lines[1:]:
        stamp, action, value = line.split(" ", 2)
        t = int(stamp)
        if t < max(before, last) or preview is not None:
            raise ValueError("Unexpected chronology or post-preview actions")
        last = t
        if action == "drag":
            pending = NAMES.index(value)
            drags += 1
            first = first or t
        elif action == "order" and pending is not None:
            new = decode(value)
            # Only the row actually picked up may move.
            if [x for x in current if x != pending] != [x for x in new if x != pending]:
                raise ValueError("Multiple rows moved in a single drop")
            if new != current:
                changed += 1
                first_change = first_change or t
                ordered = t if new == TARGET else None
            pending, current = None, new
        elif action == "preview" and current == decode(value):
            preview = t
        else:
            raise ValueError("Unexpected event or mismatch with the preceding state")

    def elapsed(t):
        return None if t is None else round((t - (before + after) / 2) / 1000, 4)

    return dict(initial="".join(str(x + 1) for x in initial), min_drags=minimum_moves(initial),
                drag_starts=drags, changed=changed, ineffective=drags - changed,
                t_first_s=elapsed(first), t_change_s=elapsed(first_change),
                t_ordered_s=elapsed(ordered), t_preview_s=elapsed(preview),
                passed=int(ordered is not None and preview is not None),
                clock_half_width_s=(after - before) / 2000)


def load_reorder(directory: Path):
    entries = json.loads((directory / "reorder.json").read_text(encoding="utf-8"))
    rows, ids, pairs = [], set(), {}
    for info in entries:
        label, pair, client = info["id"], info["pair"], info["client"]
        if (not label.isalnum() or label in ids or pair not in ("A", "B", "C")
                or client not in ("Skydive", "Doudive") or client in pairs.get(pair, {})):
            raise ValueError("Invalid run metadata")
        ids.add(label)
        raw = (directory / "events" / (label + ".txt")).read_text(encoding="utf-8")
        result = read_reorder(raw, info["start"])
        pairs.setdefault(pair, {})[client] = result["initial"]
        rows.append(dict(id=label, pair=pair, client=client, **result))
    if (len(pairs) != 3 or any(len(p) != 2 or p["Skydive"] != p["Doudive"] for p in pairs.values())
            or len({p["Skydive"] for p in pairs.values()}) != 3):
        raise ValueError("Each distinct order must have one run per client")
    return sorted(rows, key=lambda r: (r["pair"], r["client"]))
