"""Grade the native menu / text interleave from trusted fixture events."""
import json
import re
from statistics import median

MODES = ("常温", "低温", "热风", "蒸汽", "蒸烤", "超低温")
SHELVES = ("P1", "P20", "P2", "P200", "P10", "P100")
EXPECTED = [value for k in range(6)
            for value in (MODES[k], SHELVES[k], f"S-{3*k+2:03d}")]


def grade(item, text):
    # Use wall time at the observer, not keyboard-post timestamps.
    times, events = [], []
    # The browser reports focus then one trusted input, followed by
    # change before advancing. The final text field retains focus.
    expected = [step for n, value in enumerate(EXPECTED) for step in (
        ("focus", n, "" if n % 3 == 2 else "请选择"),
        ("input", n, value), ("change", n, value))]
    menu_focus = {}
    effects = []
    for event in text.splitlines():
        m = re.fullmatch(r"(\d+) (focus|input|change) (\d+) (\S*) (\d+)", event)
        if not m:
            raise ValueError("unexpected picker event")
        t, field, value = int(m[1]), int(m[3]), m[4]
        clock = int(m[5])
        if not 0 <= field < 18 or (times and (t < times[-1][0] or clock < times[-1][1])):
            raise ValueError("invalid edit index or timestamp")
        if value not in {*EXPECTED, "", "请选择"}:
            raise ValueError("unknown test value")
        times.append((t, clock))
        events.append((m[2], field, value))
        if field % 3 != 2:
            if m[2] == "focus":
                menu_focus[field] = clock
            if m[2] == "input" and field in menu_focus:
                effects.append(clock - menu_focus[field])
    menu_durations = []
    for n, ms in item["actions"]:
        if type(n) is not int or type(ms) is not int or not 0 <= n < 18 or not 0 <= ms <= 15000:
            raise ValueError("invalid picker timing")
        if n % 3 != 2:
            menu_durations.append(ms)
    delivered = events == expected[:-1] or events == expected
    if [n for n, _ in item["actions"]] != list(range(len(item["actions"]))):
        raise ValueError("duplicated or missing picker timing")
    # The independent program also checks the actual controls after its
    # last edit. Do not count event success alone as an end-to-end pass.
    elapsed = item["total_ms"]
    if elapsed is not None and (type(elapsed) is not int or not 0 <= elapsed <= 180000):
        raise ValueError("invalid picker duration")
    if item["checked"] and (not delivered or elapsed is None or
                            [n for n, _ in item["actions"]] != list(range(18))):
        raise ValueError("inconsistent final picker readback")
    return dict(id=item["id"], stage=item["stage"], inputs=sum(e[0] == 'input' for e in events),
                delivered=delivered, passed=item["checked"] and delivered,
                menu_count=len(menu_durations),
                focus_to_input_ms=median(effects) if effects else None,
                menu_median_ms=median(menu_durations) if menu_durations else None,
                combined_ms=elapsed, build=item["sha256"])


def load_pickers(root):
    rows = []
    ids = set()
    for item in json.loads((root / "pickers.json").read_text(encoding="utf-8")):
        key = item["id"]
        if key in ids or not re.fullmatch(r"[a-z0-9]+-\d+-pickersweep", key):
            raise ValueError("invalid picker id")
        if (not re.fullmatch("[a-f0-9]{64}", item["sha256"]) or
                type(item["checked"]) is not bool or item["stage"] != key.split("-")[0]):
            raise ValueError("invalid picker build")
        ids.add(key)
        rows.append(grade(item, (root / "events" / (key + ".txt")).read_text(encoding="utf-8")))
    return rows
