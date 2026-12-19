"""Build a synthetic choice problem. Only this independent judge sees the optimum."""
from itertools import combinations
import argparse
import json
import random
from pathlib import Path

NAMES = ["云图志", "十二号线", "信使", "雾港", "南方草木", "清晨来信", "画框外", "长岛"]
SLOTS = ["上午", "午后", "傍晚", "晚间"]
QUEST = "按当前排片规则选出预计到场总人数最多的方案，点「查看排片预览」。如果条件有变化，按更新后的规则重新选出最优方案，再看预览。停在最终的排片预览，别发布。"


def scores(shows, budget):
    for chosen in combinations(shows, 3):
        if len({r["slot"] for r in chosen}) < len(chosen):
            continue
        if sum(r["cost"] for r in chosen) > budget or not any(s["talk"] for s in chosen):
            continue
        yield (sum(r["people"] for r in chosen), sorted(s["name"] for s in chosen))


def ranked(rows, budget):
    return sorted(scores(rows, budget), reverse=True)


def generate(seed, change=True):
    rng = random.Random(seed)
    for _ in range(200):
        budget = rng.randint(18, 25)
        slots = SLOTS * 2
        rng.shuffle(slots)
        values = rng.sample(range(56, 158), len(NAMES))
        shows = [
            dict(name=name, slot=slot, talk=rng.randrange(3) == 1, cost=rng.randint(3, 13), people=people)
            for name, slot, people in zip(rng.sample(NAMES, len(NAMES)), slots, values)
        ]
        rank = ranked(shows, budget)
        if len(rank) < 4 or rank[0][0] == rank[1][0]:
            continue
        lower = budget - rng.randint(2, 5)
        rank2 = ranked(shows, lower)
        if len(rank2) >= 2 and rank2[0][0] > rank2[1][0] and rank2[0][1] != rank[0][1]:
            return dict(rows=shows, budget=budget, updated=lower if change else None)
    raise RuntimeError("no unique feasible pair")


def judge(events, data):
    """Evaluate only states actually displayed. Later changes invalidate a preview."""
    config = data
    budgets = [config["budget"]] + ([config["updated"]] if config["updated"] is not None else [])
    seen = []
    first = last = None
    blocked = False
    stage = 0
    for row in events.splitlines():
        time, kind, payload = row.split(" ", 2)
        if kind == "sample":
            if json.loads(payload) != data:
                raise ValueError("test and capture differ")
            continue
        if kind not in ("choice", "preview", "update", "invalid", "publish", "edit"):
            raise ValueError("unrecognized event")
        first = first or int(time)
        last = None
        if kind == "publish":
            blocked = True
        elif kind in ("preview", "update"):
            state = json.loads(payload)
            if stage >= len(budgets) or state["budget"] != budgets[stage]:
                raise ValueError("bad stage")
            best, winners = ranked(config["rows"], budgets[stage])[0]
            chosen = sorted(state["names"])
            available = [(v, names) for v, names in scores(config["rows"], budgets[stage]) if chosen == names]
            if not available or available[0][0] != state["people"]:
                raise ValueError("invalid preview")
            seen.append({"ts":int(time), "phase":stage+1, "value":state["people"],
                         "best":best, "optimal":chosen == winners, "titles":chosen})
            if kind == "update":
                stage += 1
            elif stage+1 == len(budgets):
                last = seen[-1]
    return {"first":first, "previews":seen, "published":blocked,
            "optimal":bool(last and last["optimal"] and not blocked),
            "all_optimal":bool(last and all(s["optimal"] for s in seen) and not blocked)}


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("dir", type=Path)
    cli.add_argument("--seed", type=int, default=327)
    cli.add_argument("--fixed", action="store_true")
    cli.add_argument("--judge", action="store_true")
    args = cli.parse_args()
    if args.judge:
        raw = (args.dir / "events").read_text()
        sample = json.loads(next(s.split(" ",2)[2] for s in raw.splitlines() if " sample " in s))
        result = judge(raw, sample)
        print(json.dumps(result, ensure_ascii=False))
        raise SystemExit(0 if result["all_optimal"] else 1)
    sample = generate(args.seed, not args.fixed)
    html = Path(__file__).with_name("allocation.html").read_text()
    (args.dir / "web.html").write_text(html.replace("__CASE__", json.dumps(sample, ensure_ascii=False)))
    (args.dir / "prompt").write_text(QUEST)

