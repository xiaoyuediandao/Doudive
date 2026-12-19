"""Recalculate constrained choices from public synthetic UI event traces."""
from collections import Counter
import json
import re

import allocation_case
import grid_case

CASES = {"films": allocation_case, "power": grid_case}
GROUPS = {"comparison", "development", "baseline", "extra", "interrupted", "exposed", "retest"}


def validate_state(kind, data, state, index, names):
    if not isinstance(state.get("names"), list) or len(set(state["names"])) != len(state["names"]):
        raise ValueError("invalid selection")
    selected = [r for r in data["rows"] if r["name"] in state["names"]]
    if state["names"] != [r["name"] for r in selected]:
        raise ValueError("unknown or reordered name")
    fields = ("cost", "people") if kind == "films" else ("supply", "cents", "load")
    values = {key: sum(r[key] for r in selected) for key in fields}
    if kind == "power":
        values["wind"] = sum(r["kind"] == "Wind" for r in selected)
    limit = "budget" if kind == "films" else "minimum"
    values[limit] = data["updated" if index else limit]
    if values[limit] is None or state != {**values, "names": state["names"]}:
        raise ValueError("state does not reflect visible rows")
    return names.symmetric_difference(state["names"])


def read_result(raw, entry):
    case = entry["case"]
    seed = entry["seed"]
    client = entry["client"]
    fixed = entry["fixed"]
    group = entry["group"]
    if case not in CASES or client not in ("Doudive", "Skydive") or group not in GROUPS:
        raise ValueError("invalid group")
    before, after = entry["start"]
    if not 0 < before <= after <= before + 2000:
        raise ValueError("invalid clock")
    start = (before + after) / 2
    program = CASES[case]
    lines = raw.strip().splitlines()
    stamp, kind, sample = lines[0].split(" ", 2)
    data = json.loads(sample)
    if kind != "sample" or int(stamp) > before or data != program.generate(seed, not fixed):
        raise ValueError("incorrect or incomplete case")
    selected = set(data.get("previous", []))
    index = 0
    counts = Counter()
    old_time = before
    for line in lines[1:]:
        stamp, kind, payload = line.split(" ", 2)
        if kind not in {"choice", "preview", "invalid", "edit", "publish", "update"} or int(stamp) < old_time:
            raise ValueError("unexpected event or timestamp")
        old_time = int(stamp)
        state = json.loads(payload)
        delta = validate_state(case, data, state, index, selected)
        if len(delta) != (1 if kind == "choice" else 0):
            raise ValueError("missing selection event")
        selected = set(state["names"])
        counts[kind] += 1
        if kind == "update":
            index += 1
            if fixed or index > 1:
                raise ValueError("unannounced change")
    verdict = program.judge(raw, data)
    views = verdict["previews"]
    elapsed = lambda ts: None if ts is None else round((ts - start) / 1000, 4)
    end = entry.get("finished_ms")
    if end is not None and old_time > start + end + 30:
        raise ValueError("client ended before final activity")
    targets = []
    limit = "budget" if case == "films" else "minimum"
    for threshold in (data[limit], data["updated"]):
        if threshold is not None:
            rank = (allocation_case.ranked if case == "films" else grid_case.ranking)(data["rows"], threshold)
            targets.append(rank[0][0])
    passed = verdict["all_optimal"] and counts["invalid"] == 0 and entry.get("client_ok", True)
    return dict(id=entry["id"], case=case, seed=seed, fixed=fixed, client=client, group=group,
                start_uncertainty_ms=(after-before)/2, t_first_s=elapsed(verdict["first"]),
                t_initial_s=elapsed(views[0]["ts"]) if views else None,
                t_preview_s=elapsed(views[-1]["ts"]) if views and counts["preview"] else None,
                client_elapsed_s=None if end is None else end/1000, changes=counts["choice"],
                invalid=counts["invalid"], displayed=" / ".join(str(v["value"]) for v in views),
                best=" / ".join(map(str, targets)), published=verdict["published"],
                final_optimal=verdict["optimal"], passed=passed)


def load_decisions(directory):
    manifest = json.loads((directory / "decisions.json").read_text())
    rows, keys, paired = [], set(), Counter()
    for entry in manifest:
        label = entry["id"]
        if label in keys or not re.fullmatch(r"[A-Za-z0-9-]+", label):
            raise ValueError("unsafe or duplicate id")
        keys.add(label)
        row = read_result((directory / "events" / f"{label}.txt").read_text(), entry)
        if row["group"] == "comparison":
            paired[(row["case"], row["seed"], row["fixed"], row["client"])] += 1
        rows.append(row)
    for case, seed, fixed, client in paired:
        if any(paired[case, seed, fixed, name] != 1 for name in ("Doudive", "Skydive")):
            raise ValueError("comparison is not paired")
    return rows

