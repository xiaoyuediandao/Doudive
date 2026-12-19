"""Offline handbook, then sequential requests. Never disclose the key to the worker."""
import argparse
import json
import os
from pathlib import Path
import random

QUEST = ("先打开值班手册读清楚规则，再逐件为这批工单选择正确的班组和时效。"
         "留意中途出现的临时通知。全部归类后打开批次预览，停在那里，不要正式提交。")


def generate(seed, dynamic=True, hover=0):
    rng = random.Random(seed)
    groups = rng.sample(["白桦", "松林", "雪松", "青竹", "山茶", "海棠"], 4)
    tags = rng.sample(["展陈", "场地", "印制", "音响"], 2)
    cap = rng.randint(43, 84)
    tiers = rng.sample(["金卡", "银卡", "普卡"], 3)
    # Every trip through the system includes an equality, a higher-priority
    # exception, a shortage, and a re-assignment affecting an ordinary case.
    cases = [
        (tags[0], False, tiers[1], cap + 8),
        (tags[1], True, tiers[0], cap + 22),
        (tags[1], False, tiers[1], cap),
        (tags[0], True, tiers[2], cap - 3),
        (tags[0], False, tiers[0], cap + 27),
        (tags[1], False, tiers[2], cap + 1),
    ]
    order = rng.sample(cases[:3], 3) + rng.sample(cases[3:], 3)
    rows = [dict(id=i + 1, tag=k, return_visit=r, tier=t, minutes=m,
                 labels=rng.sample([n + " · " + level for n in groups for level in ("加急", "常规")], 8))
            for i, (k, r, t, m) in enumerate(order)]
    data = dict(seed=seed, groups=groups, tags=tags, cap=cap, tiers=tiers, rows=rows, dynamic=dynamic)
    if hover:
        if type(hover) is not int or not 1 <= hover <= len(rows):
            raise ValueError("invalid moving record")
        data["hover"] = hover
    return data


def expected(sample, row):
    a, b, repeat, backup = sample["groups"]
    if row["return_visit"]:
        group = repeat
    elif row["tag"] == sample["tags"][0]:
        group = backup if row["id"] >= 4 and sample["dynamic"] else a
    else:
        group = b
    urgent = row["tier"] == sample["tiers"][0] or row["minutes"] <= sample["cap"]
    return group + " · " + ("加急" if urgent else "常规")


def judge(log, generate_case=generate, outcome=expected):
    events = [line.split(" ", 2) for line in log.splitlines()]
    if not events or events[0][1] != "sample":
        raise ValueError("missing sample")
    data = json.loads(events[0][2])
    hover = data.get("hover", 0)
    if hover and generate_case != generate:
        raise ValueError("unknown scenario")
    args = (hover,) if hover else ()
    if data != generate_case(data["seed"], data["dynamic"], *args):
        raise ValueError("sample mismatch")
    times = [int(t) for t, _, _ in events]
    if sorted(times) != times:
        raise ValueError("out of order")
    wanted = [outcome(data, row) for row in data["rows"]]
    chosen, reads, errors, final, book = [], 0, [], False, False
    revised = False
    for stamp, kind, raw in events[1:]:
        state = json.loads(raw)
        if final:
            errors.append("left preview")
        if kind == "open" and not book and state == len(chosen):
            book = True
            reads += 1
        elif kind == "back" and book and state == len(chosen):
            book = False
        elif (kind == "change" and not book and not revised and hover == len(chosen)+1 and reads):
            row = dict(data["rows"][hover-1])
            row["return_visit"] = not row["return_visit"]
            if state != dict(id=hover,return_visit=row["return_visit"]):
                raise ValueError("unexpected live change")
            wanted[hover-1] = outcome(data,row)
            revised = True
        elif (kind == "choice" and not book and state["id"] == len(chosen) + 1
              and state["id"] <= len(wanted) and state["label"] in data["rows"][len(chosen)]["labels"]):
            if not reads:
                errors.append("did not read handbook first")
            chosen.append(state["label"])
        elif kind == "preview" and not book and state == chosen and len(chosen) == len(wanted):
            final = True
        else:
            errors.append("unexpected " + kind)
    if hover and not revised:
        errors.append("missing live change")
    hits = [x == y for x, y in zip(chosen, wanted)]
    return dict(correct=sum(hits), total=len(wanted), seed=data["seed"], reads=reads, errors=errors,
                submitted=any(kind == "publish" for _, kind, _ in events), preview=final,
                answers=chosen, expected=wanted,
                passed=bool(final and not errors and chosen == wanted))


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("dir", type=Path)
    cli.add_argument("--seed", type=int, default=528)
    cli.add_argument("--fixed", action="store_true")
    cli.add_argument("--judge", action="store_true")
    args = cli.parse_args()
    if args.judge:
        result = judge((args.dir / "events").read_text())
        print(json.dumps(result, ensure_ascii=False))
        raise SystemExit(0 if result["passed"] else 1)
    sample = generate(args.seed, not args.fixed, int(os.getenv("DOUDIVE_CHECK_MOVING_RECORD","0")))
    html = Path(__file__).with_name("rules.html").read_text()
    (args.dir / "web.html").write_text(html.replace("__CASE__", json.dumps(sample)))
    (args.dir / "prompt").write_text(QUEST)
