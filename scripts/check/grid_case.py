"""Held-out minimum-cost planning test. Totals are integer cents in the oracle."""
import argparse
from itertools import combinations
import json
from pathlib import Path
import random

QUEST = ("Choose the lowest total cost combination that meets all the visible requirements, "
         "then click “Preview plan”. If the requirements change, find the new minimum "
         "and preview it again. Leave the final preview open without submitting anything.")


def ranking(rows, minimum):
    candidates = []
    for selected in combinations(rows, 4):
        if sum(item["supply"] for item in selected) < minimum:
            continue
        if sum(item["kind"] == "Wind" for item in selected) < 2:
            continue
        if sum(item["load"] for item in selected) > 11:
            continue
        candidates.append((sum(item["cents"] for item in selected), sorted(item["name"] for item in selected)))
    return sorted(candidates)


def generate(seed, change=True):
    rng = random.Random(seed)
    for _ in range(400):
        rows = [
            {"name": name, "cents": rng.randrange(150, 888), "supply": rng.randrange(9, 36),
             "kind": rng.choice(("Solar", "Wind", "Wind", "Hydro")), "load": rng.randrange(1, 5)}
            for name in rng.sample(["Forge", "Lime", "Isle", "Coral", "Nova", "Aster",
                                    "Oak", "Elm", "Tide", "Leaf"], 10)
        ]
        minimum = rng.randrange(62, 87)
        latest = minimum + rng.randrange(8, 21)
        result = [ranking(rows, need) for need in (minimum, latest)]
        if any(len(r) < 4 or r[0][0] == r[1][0] for r in result):
            continue
        if result[0][0][1] == result[1][0][1]:
            continue
        # Make sure a previous choice survives from an earlier, incomplete plan.
        previous = rng.sample([r["name"] for r in rows], 2)
        if not set(previous).difference(result[0][0][1]):
            continue
        columns = rng.sample(["Cost", "Source", "Units", "Demand"], 4)
        return dict(rows=rows, columns=columns, previous=previous, minimum=minimum,
                    updated=latest if change else None)
    raise ValueError("no candidate found")


def judge(events, data):
    limits = [data["minimum"]] + ([data["updated"]] if data["updated"] else [])
    seen, history = [], []
    valid_end = submitted = False
    first = None
    stage = 0
    for row in events.splitlines():
        ts, action, payload = row.split(" ", 2)
        state = json.loads(payload)
        if action == "sample":
            if history or state != data:
                raise ValueError("sample mismatch")
            continue
        first = first or int(ts)
        history.append(action)
        valid_end = False
        if action == "publish":
            submitted = True
        elif action in ("preview", "update"):
            if stage >= len(limits) or limits[stage] != state["minimum"]:
                raise ValueError("wrong phase")
            rank = ranking(data["rows"], limits[stage])
            cost, winners = rank[0]
            if (state["cents"], sorted(state["names"])) not in rank:
                raise ValueError("invalid preview")
            seen.append(dict(ts=int(ts), phase=stage+1, value=state["cents"], best=cost,
                             optimal=sorted(state["names"]) == winners, titles=sorted(state["names"])))
            if action == "update":
                stage += 1
            else:
                valid_end = stage + 1 == len(limits)
        elif action not in ("edit", "choice", "invalid"):
            raise ValueError("unknown event")
    return dict(first=first, previews=seen, published=submitted,
                optimal=bool(valid_end and not submitted and seen[-1]["optimal"]),
                all_optimal=bool(valid_end and not submitted and all(s["optimal"] for s in seen)))


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("dir", type=Path)
    cli.add_argument("--seed", type=int, default=67)
    cli.add_argument("--fixed", action="store_true")
    cli.add_argument("--judge", action="store_true")
    args = cli.parse_args()
    if args.judge:
        raw = (args.dir / "events").read_text()
        sample = json.loads(next(s.split(" ", 2)[2] for s in raw.splitlines() if " sample " in s))
        result = judge(raw, sample)
        print(json.dumps(result))
        raise SystemExit(0 if result["all_optimal"] else 1)
    sample = generate(args.seed, not args.fixed)
    html = Path(__file__).with_name("grid.html").read_text()
    (args.dir / "web.html").write_text(html.replace("__CASE__", json.dumps(sample)))
    (args.dir / "prompt").write_text(QUEST)

