"""Time real, non-mutating screen cues. The two display clocks are not interchangeable."""
from collections import Counter
import json
import re


def transition(raw, visible):
    a, b = raw["before"], raw["after"]
    (t1, n1), (t2, n2) = raw["seen"]
    if not (0 < a < b <= t1 < t2 and b - a < 2000):
        raise ValueError("inconsistent observation times")
    if (n1, n2) != ((0, 1) if visible else (1, 0)):
        raise ValueError("missing overlay transition")
    return t2 - (a + b) / 2


def parse_guide(event):
    client = event["client"]
    source = event["source"]
    if client == "Skydive" and source == "text":
        show = transition(event["show"], True)
        clear = transition(event["clear"], False)
        label, target, error = event["scene"], event["target"], None
        passed = event["observed"] is True
    elif client == "Doudive" and source in ("voice", "text"):
        m = re.fullmatch(
            r"GUIDE \d+ target=(\S+) ms=(\d+) style=([0-3]) max_error_pt=(\d+\.\d+) "
            r"visible=true badge_overlap=0 inside=1", event["show"])
        c = re.fullmatch(r"GUIDE clear=(\d+)ms", event["clear"])
        if not m or not c or not re.fullmatch("[0-9a-f]{64}", event["build"]):
            raise ValueError("incomplete guide record")
        target, show, error, clear = m[1], int(m[2]), float(m[4]), int(c[1])
        label = ["定位框与提示", "箭头与提示", "圈选与提示", "圈选加箭头"][int(m[3])]
        passed = event["passed"] is True and error <= 12
    else:
        raise ValueError("invalid guide source")
    return dict(id=event["id"], client=client, source=source, target=target, label=label,
                t_show_ms=show, t_clear_ms=clear, max_error_pt=error,
                prompt=event["prompt"], passed=passed)


def load_guides(root):
    ids = json.loads((root / "guides.json").read_text())
    if len(set(ids)) != len(ids):
        raise ValueError("duplicate guide record")
    rows, pairs = [], Counter()
    for key in ids:
        if not re.fullmatch("[a-zA-Z0-9-]+", key):
            raise ValueError("unsafe id")
        event = json.loads((root / "events" / (key + ".txt")).read_text())
        if event["id"] != key:
            raise ValueError("mismatched guide record")
        row = parse_guide(event)
        rows.append(row)
        if row["source"] == "text":
            pairs[row["prompt"], row["target"], row["client"]] += 1
    for prompt, target, _ in pairs:
        if any(pairs[prompt, target, name] != 1 for name in ("Skydive", "Doudive")):
            raise ValueError("unpaired guide record")
    return rows
