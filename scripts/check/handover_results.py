"""Rebuild timings for the standalone browser handover exercise."""
import json
import re
from pathlib import Path

ALLOWED = re.compile(r"(?:operation (?:pointerdown|dragstart|input|click|drop) [A-Z0-9]{1,16}"
                     r"|searched|opened HX-\d{3}[A-Z]?|attached HX-\d{3}[A-Z]? (?:施工图|采购清单)\.pdf"
                     r"|preview [01]{7}|returned|budget-edited|地址栏误触)")


def read_handover(text, start):
    before, after = start
    if not 0 < before <= after or after - before > 2000:
        raise ValueError("Invalid start interval")
    events = []
    for line in text.splitlines():
        stamp, detail = line.split(" ", 1)
        if not ALLOWED.fullmatch(detail):
            raise ValueError("Unexpected event detail")
        if events and int(stamp) < events[-1][0]:
            raise ValueError("Nonmonotonic events")
        events.append((int(stamp), detail))
    if not events or events[0][0] < before or not events[0][1].startswith("operation "):
        raise ValueError("Missing submission or action")

    def elapsed(t):
        return round((t - (before+after)/2)/1000, 4) if t is not None else None

    def first(event):
        return next((elapsed(t) for t, label in events if label == event), None)

    labels = [label for _, label in events]
    previews = [(t, label) for t, label in events if label.startswith("preview ") or label == "returned"]
    kept = bool(previews and previews[-1][1].startswith("preview "))
    checks = previews[-1][1][8:] if kept else ""
    clean = "budget-edited" not in labels and "地址栏误触" not in labels
    path = iter(labels)
    complete = (checks == "1111111" and clean and all(step in path for step in (
        "searched", "opened HX-732", "operation dragstart DIV", "operation drop DIV",
        "attached HX-732 施工图.pdf", "preview 1111111")))
    return dict(t_first_s=elapsed(events[0][0]), t_open_s=first("opened HX-732"),
                t_attach_s=first("attached HX-732 施工图.pdf"),
                t_preview_s=next((elapsed(t) for t, label in previews if label != "returned"), None),
                t_verified_s=elapsed(previews[-1][0]) if complete else None,
                drag_starts=sum(label.startswith("operation dragstart ") for label in labels),
                exact=checks.count("1"), checks=checks, kept=int(kept), clean=int(clean), passed=int(complete),
                clock_half_width_s=(after-before)/2000)


def load_handover(directory: Path):
    entries = json.loads((directory / "handover.json").read_text(encoding="utf-8"))
    rows, ids = [], set()
    for info in entries:
        label = info["id"]
        if not label.isalnum() or label in ids or info["client"] not in ("Skydive", "Doudive"):
            raise ValueError("Invalid run metadata")
        ids.add(label)
        text = (directory / "events" / (label+".txt")).read_text(encoding="utf-8")
        rows.append(dict(id=label, client=info["client"], **read_handover(text, info["start"])))
    return rows
