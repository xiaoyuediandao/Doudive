"""Replay the offline release chooser's state transitions with calendar dates.

The unmodified page, draw, raw event grades, and final screenshots stay
available. No result or click time enters the definition of a correct item.
"""
from datetime import date
from hashlib import sha256
from pathlib import Path
import json
import re


def calendar_day(row):
    m = re.fullmatch(r"(\d+) 月 (\d+) 日", row[0])
    if not m:
        raise ValueError("unknown local date")
    return date(2026, *map(int, m.groups()))


def replay(rows, events):
    articles = [r for r in rows if r[1] == "版本发布" and r[3] == "正式上线"]
    newest = max(articles, key=calendar_day)
    if sum(calendar_day(row) == calendar_day(newest) for row in articles) != 1:
        raise ValueError("ambiguous date")
    categories = ["全部", "使用指南", "活动", "版本发布"]
    channel, article, detail, pending = 0, None, False, False
    changes = []
    final, errors = None, 0
    for index, (ms, kind, *args) in enumerate(events):
        if kind == "pointerdown" and not pending:
            continue
        if kind == "grade" and pending:
            score = sum((channel == 3, article == newest, detail and article == newest))
            changes.append([index, ms, score, errors])
            final = (ms if final is None else final) if score == 3 else None
            pending = False
            continue
        if pending or kind != "click":
            raise ValueError("unaccounted action in chooser")
        key, = args
        if re.fullmatch(r"channel[0-3]", key):
            channel, article, detail = int(key[-1]), None, False
        elif re.fullmatch(r"article\d+", key) and article is None:
            choices = [r for r in rows if not channel or r[1] == categories[channel]]
            article = choices[int(key[7:])]
            errors += int(article != newest)
        elif key == "more" and article and not detail:
            detail = True
        elif key == "back" and article:
            article, detail = None, False
        else:
            raise ValueError("unrecognized transition")
        pending = True
    if pending or not changes:
        raise ValueError("missing final grade")
    return dict(official=newest, displayed=article, verified_ms=final, grades=changes)


def compute(folder, raw, manifest):
    task = next(c for c in manifest["cases"] if c["id"] == "bulletin")
    pair = next(p for p in raw["pairs"] if p["id"] == task["id"])
    rows = task["data"]["rows"]
    data = dict(task=task["id"], raw_sha256=sha256((folder/"results.json").read_bytes()).hexdigest(),
                reason="原页面把日期字符串按字典序排序。复核按月、日的数值排序，两边使用相同规则，保留全部原始判分。")
    for who in "ds":
        data[who] = replay(rows, pair[who]["events"])
        image = folder / "views" / (task["id"] + who + ".png")
        data[who]["view_sha256"] = sha256(image.read_bytes()).hexdigest()
    return data


def apply(folder, raw, manifest):
    if not (folder / "review.json").exists():
        return ""
    review = json.loads((folder / "review.json").read_text())
    if compute(folder, raw, manifest) != review:
        raise ValueError("Calendar rescore not reproducible")
    pair = next(p for p in raw["pairs"] if p["id"] == review["task"])
    for who in "ds":
        record = pair[who]
        delta = review[who]
        record["original"] = {key: record[key] for key in
                              ("events", "score", "verified_ms", "passed", "errors")}
        events = record["events"].copy()
        for index, ms, points, errors in delta["grades"]:
            events[index] = [ms, "grade", points, 3, errors]
        end = delta["verified_ms"]
        record.update(events=events, passed=end is not None, verified_ms=end,
                      score=delta["grades"][-1][2], errors=delta["grades"][-1][3])
    return review["reason"]


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[3]/"docs/benchmarks/v2/delivery"
    data = compute(root, json.loads((root/"results.json").read_text()),
                   json.loads((root/"draw.json").read_text()))
    out = root / "review.json"
    if out.is_file():
        if json.loads(out.read_text()) != data:
            raise SystemExit("review mismatch")
    else:
        with out.open("x") as handle:
            json.dump(data, handle, ensure_ascii=False, indent=1)
            handle.write("\n")
    for client in "ds":
        print(client, data[client]["displayed"], data[client]["verified_ms"])
