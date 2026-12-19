"""Recompute independent handbook outcomes from visible-page interaction logs."""
from collections import Counter
import json
import re

import rules_case
import archive_case

SOURCES = {"tickets":rules_case, "archive":archive_case}


def result(entry, raw):
    generator = SOURCES[entry["source"]]
    if entry["stage"]=="hover":
        if generator is not rules_case or not entry.get("hover"):
            raise ValueError("missing hover target")
        task=generator.generate(entry["seed"],True,entry["hover"])
    else:
        task = generator.generate(entry["seed"],True)
    first = raw.splitlines()[0].split(" ",2)
    if json.loads(first[2]) != task:
        raise ValueError("handbook sample does not match its seed")
    r = rules_case.judge(raw,generator.generate,generator.expected)
    client = entry.get("client", "Doudive")
    if client == "Doudive":
        before = after = entry["start"]
        elapsed = entry["elapsed_ms"]
        if not re.fullmatch("[a-f0-9]{64}", entry["build"]) or elapsed <= 0:
            raise ValueError("invalid build or duration")
        if entry["policy_reads"] < 0:
            raise ValueError("invalid reference reads")
        if entry["stage"] == "skydive":
            raise ValueError("wrong client")
    elif client == "Skydive":
        before, after = entry["start"]
        elapsed = None
        if (entry["stage"] != "skydive" or any(k in entry for k in ["policy_reads","elapsed_ms","build"])
                or not 0 < before <= after <= before + 2000):
            raise ValueError("invalid comparison")
    else:
        raise ValueError("unknown client")
    start = (before + after) / 2
    events = [(int(ts),kind) for ts,kind,_ in (line.split(" ",2) for line in raw.splitlines()[1:])]
    if (int(first[0])>before or any(t<after for t,_ in events)
            or elapsed and any(t>after+elapsed+40 for t,_ in events)):
        raise ValueError("invalid clock")
    if entry["end"] not in ["complete","transport","stopped"]:
        raise ValueError("unrecorded end")
    def at(kind):
        return next(((t-start)/1000 for t,k in events if k==kind),None)
    intervals = [ts for ts, k in events if k=="choice"]
    return dict(id=entry["id"],client=client,source=entry["source"],stage=entry["stage"],seed=r["seed"],
                build=entry.get("build"),start_uncertainty_ms=(after-before)/2,
                t_first_s=(events[0][0]-start)/1000 if events else None,
                t_back_s=at("back"),t_pick_s=at("choice"),
                t_last_pick_s=(intervals[-1]-start)/1000 if intervals else None,
                t_preview_s=at("preview"),client_elapsed_s=elapsed/1000 if elapsed else None,
                reads=r["reads"], correct=r["correct"], total=r["total"], attempted=len(r["answers"]),
                mismatches=" ".join(str(i+1) for i,(u,v) in enumerate(zip(r["answers"],r["expected"])) if u!=v),
                policy_reads=entry.get("policy_reads"),preview=r["preview"],published=r["submitted"],
                end=entry["end"],passed=r["passed"] and entry["end"]=="complete")


def load_handbooks(root):
    manifest = json.loads((root/"handbooks.json").read_text())
    rows,seen = [],set()
    for entry in manifest:
        label=entry["id"]
        if not re.fullmatch("[A-Za-z0-9-]+",label) or label in seen:
            raise ValueError("duplicate or unsafe id")
        row=result(entry,(root/"events"/(label+".txt")).read_text())
        seen.add(label)
        rows.append(row)
    # Both peers must have the exact same generator, seed and dynamic
    # scenario. Allow repetitions only in explicitly distinct stages.
    pairs = Counter((r["source"],r["seed"],r["client"]) for r in rows
                    if r["stage"] in ("skydive","pair"))
    for source,seed,_ in pairs:
        if any(pairs[source,seed,peer] != 1 for peer in ("Doudive","Skydive")):
            raise ValueError("unpaired first run")
    for r in rows:
        if r["stage"] == "repeat" and (r["source"],r["seed"],"Skydive") not in pairs:
            raise ValueError("missing original pair")
    return rows
