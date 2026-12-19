"""Offline verification for navigation, handoff, and Seed media probes.

Only synthetic page events, timing boundaries and assertions enter this report.
Requires no desktop permissions, dependencies, network or environment secrets.
"""
import json
import random
import re
import statistics
from pathlib import Path
from collections import Counter
from pathway import SETS


def check(value, reason):
    if not value:
        raise ValueError(reason)


def verify_label(entry):
    label = entry["id"]
    check(re.fullmatch("[a-zA-Z0-9-]+", label), "unsafe filename")
    if entry["client"] == "Doudive":
        check(re.fullmatch("[0-9a-f]{64}", entry["build"]), "missing test binary hash")
    else:
        check(entry["client"] == "Skydive" and "build" not in entry, "incorrect peer")
    return label


def names_for(seed, mode):
    catalog = SETS["zh" if seed % 2 or mode in ("pathvoice", "pathcut", "pathsplit", "pathorphan", "pathbackup", "pathheard") else "en"]
    rng = random.Random(seed)
    return [rng.choice(page) for page in catalog]


def path_result(entry, raw):
    label = verify_label(entry)
    seed, mode, group = entry["seed"], entry["mode"], entry["group"]
    peer = entry["client"] == "Skydive"
    names = names_for(seed, mode)
    before, after = entry["start"]
    check(mode in ("pathvoice", "pathcut", "pathsplit", "pathorphan", "pathbackup", "pathheard", "pathway", "pathpause", "pathedit", "pathblocked"), "unknown mode")
    check((group == "reference") == peer and (not peer or mode == "pathway"), "incorrect peer")
    check(0 < before <= after <= before + 1500 and (peer or before == after), "invalid clock")
    start = (before + after) / 2
    saved, _, proof = raw.partition("---\n")
    if peer:
        check(not proof and entry.get("finish_ms") is None, "invented peer timing")
    else:
        check((entry["finish_ms"] is None and "CHECK FAILED" in proof or
               isinstance(entry["finish_ms"],int) and entry["finish_ms"]>0) and
              re.search("^CHECK (PASS|FAILED)",proof,re.M), "missing assertion")
        check(f"PATH_START {before} " in proof, "start time mismatch")
    # During a provider outage one failed voice job acted while the
    # speaker was still talking. Keep its physical evidence as a failure.
    # An early action can never affect normal latency or success statistics.
    early_failure = (not peer and mode=="pathvoice" and entry["finish_ms"] is None
                     and "CHECK FAILED unexpected down" in proof.splitlines()
                     and "CHECK PASS" not in proof)
    premature_ms = None
    ready, down, end, now = None, None, None, 0
    times, picks, errors = [], 0, []
    for line in saved.splitlines():
        stamp, event = line.split(" ",1)
        check(stamp.isdigit() and int(stamp) >= now, "clock regressed")
        now = int(stamp)
        check(end is None, "events after result")
        if event == f"complete {len(names)}":
            check(picks == len(names) and down is None and ready is None, "early completion")
            end = now
            continue
        check(picks < len(names), "extra action")
        expected = f"{picks} {names[picks]}"
        target = f"{picks} true {names[picks]}"
        if event == "ready " + expected:
            check(ready is None and down is None, "duplicate render")
            check((now <= before if not picks else now >= after or premature_ms is not None), "start outside visible task")
            ready = now
        elif event == "down " + target:
            if now < after:
                check(early_failure and picks==0, "unverified early press")
                premature_ms = after - now
            check(down is None and ready is not None, "unverified or duplicate press")
            down = now
            times.append(now - (start if not picks else ready))
        elif event == "pick " + target:
            check(down is not None, "no physical press")
            ready = down = None
            picks += 1
        else:
            errors.append(event)
    exact = not errors and down is None and premature_ms is None
    stop = mode == "pathblocked" and picks == 2 and ready is not None and end is None and "重名" in proof
    if mode=="pathorphan":
        stop = (not picks and ready is not None and end is None and "PATH ignored orphan" in proof
                and proof.splitlines().count("SPLIT simulated prefix=false")==1
                and proof.splitlines().count("SPLIT rejected")==1 and "SPLIT verified" not in proof)
    if mode=="pathsplit":
        exact = (exact and proof.splitlines().count("SPLIT simulated prefix=true")==1
                 and proof.splitlines().count("SPLIT verified=true")==1 and "SPLIT rejected" not in proof)
    complete = mode not in ("pathblocked","pathorphan") and end is not None
    if mode in ("pathedit", "pathpause"):
        exact = exact and "PATH resumed after two clicks" in proof
    if mode=="pathheard":
        exact = (exact and proof.splitlines().count("HOMOPHONE simulated")==1
                 and proof.splitlines().count("HOMOPHONE exact=true")==1)
    if mode=="pathbackup":
        exact = (exact and proof.splitlines().count("BACKUP no input from the interrupted utterance")==1
                 and len(re.findall(r"^BACKUP heard=[1-9][0-9]* local_ms=\d+",proof,re.M))==1)
    if mode=="pathcut":
        exact = (exact and proof.splitlines().count("CLIP simulated")==1
                 and proof.splitlines().count("CLIP corrected=true")==1)
    if not peer:
        match = re.search(r"^PATH picks=(\d+) display_ms=(None|Some\(\d+\)) finish_ms=(\d+) ready_down_ms=(\[.*?\]) ",proof,re.M)
        if match:
            check(picks==int(match[1]) and times==json.loads(match[4]), "press timing mismatch")
            check(int(match[3])==entry["finish_ms"], "end time mismatch")
            check(match[2]==("None" if end is None else f"Some({end-before})"), "result time mismatch")
        passed = "CHECK PASS" in proof.splitlines()
        check(not passed or match and exact and (complete or stop) and "CHECK FAILED" not in proof,
              "client assertion contradicted by page")
    else:
        passed = exact and complete
    return dict(id=label,client=entry["client"],seed=seed,mode=mode,group=group,
                build=entry.get("build"),uncertainty_ms=(after-before)/2,first_ms=times[0] if times and premature_ms is None else None,
                premature_ms=premature_ms,
                transitions_ms=" ".join(str(t) for t in times[1:]),
                typical_ms=statistics.median(times[1:]) if len(times)>1 else None,
                display_ms=end-start if end is not None else None,finish_ms=entry.get("finish_ms"),
                picks=picks,unexpected=len(errors),verified=exact and (complete or stop),passed=passed,stopped=stop)


def load_paths(directory: Path):
    data = json.loads((directory/"navigation.json").read_text())
    rows,seen = [],set()
    for entry in data:
        label = verify_label(entry)
        check(label not in seen, "duplicate navigation run")
        seen.add(label)
        rows.append(path_result(entry, (directory/"events"/(label+".txt")).read_text()))
    variants = {"reference", "baseline", "updated"}
    pairs = Counter((r["seed"],r["group"]) for r in rows if r["group"] in variants)
    seeds = {s for s,_ in pairs}
    check(len(seeds)==3 and all(pairs[s,g]==1 for s in seeds for g in variants), "unequal pair counts")
    check(all(r["mode"]=="pathway" for r in rows if r["group"] in variants), "modality mismatch")
    return rows


def load_handoffs(directory:Path):
    data=json.loads((directory/"handoffs.json").read_text())
    rows=[]
    seen=set()
    for entry in data:
        label = verify_label(entry)
        check(label not in seen and entry["client"]=="Doudive" and entry["variant"] in ("local","old","cached")
              and entry["stage"] in ("release","development"), "invalid handoff run")
        seen.add(label)
        raw=(directory/"events"/(label+".txt")).read_text()
        steps=re.findall(r"^OVERLAP step=(\d+) event_ms=(\d+) ready_ms=(\d+) prior_open=(true|false)$",raw,re.M)
        total=re.findall(r"^OVERLAP overall_ms=(\d+) receipt_to_new_request=\[(\d+), (\d+)\] inputs=2$",raw,re.M)
        events=re.findall(r"^(\d+) (绿色按钮|红色按钮|蓝色按钮)$",raw,re.M)
        tools=re.findall(r"^tool 点击 .* (\S+按钮)$",raw,re.M)
        passed="CHECK PASS" in raw.splitlines()
        valid=bool(len(steps)==2 and len(total)==1 and tools==["绿色按钮","红色按钮"] and
            [s[0] for s in steps]==["1","2"] and [s[2] for s in steps]==list(total[0][1:]) and
            all((s[3]=="true")==(entry["variant"]=="local") for s in steps) and
            sum(int(s[1])+int(s[2]) for s in steps)<=int(total[0][0])+2 and
            (entry["variant"]!="local" or re.findall(r"^ADVANCE step=(\d+)",raw,re.M)==["1","2"]) and
            (not events or ([s[1] for s in events]==["绿色按钮","红色按钮"] and int(events[0][0])<int(events[1][0]))))
        check(not passed or valid and "CHECK FAILED" not in raw, "unverified handoff")
        rows.append(dict(id=label,client=entry["client"],build=entry["build"],variant=entry["variant"],
                         stage=entry["stage"],first_ms=int(steps[0][2]) if steps else None,
                         second_ms=int(steps[1][2]) if len(steps)>1 else None,
                         total_ms=int(total[0][0]) if total else None,passed=passed))
    return rows


def load_media(directory:Path):
    rows, counts, seen = [], Counter(), set()
    for stage in ["initial","repeat"]:
        records=(directory/("seed-"+stage+".jsonl")).read_text().splitlines()
        for raw in records:
            r=json.loads(raw)
            if r["mode"]=="warmup":
                check(r["success"] and stage=="repeat" and r["elapsed_ms"]>=0,"invalid warmup")
                continue
            mode,seed,delay=r["mode"],r["seed"],r["delay_ms"]
            key=(stage,seed,delay)
            check(mode in ("pixels","ocr") and (key,mode) not in seen and delay>=0,"invalid seed pair")
            counts[key]+=1
            seen.add((key,mode))
            expected=list(map(str,random.Random(seed).sample(range(100,1000),3)))
            check(expected==r["expected"],"mislabeled synthetic digits")
            response=r["reported"]
            check(r["end"] in ("complete","timeout") and len(response)<=3 and
                  (r["end"]!="complete" or len(response)==3),"invalid end")
            timeline, last, waits, images = [], 0, [], {}
            for e in r["events"]:
                check(e[-1]>=last, "out of order probe")
                last=e[-1]
                if e[0]=="image":
                    images[e[1]]=last
                elif e[0]=="ack":
                    waits.append(last-images[e[1]])
                timeline.append(e[:2] if len(e)>2 else [e[0]])
            order=[["image",0],["commit"],["answer",0],["image",1],["ack",1],
                   ["answer",1],["image",2],["ack",2],["answer",2]]
            check(timeline==order[:len(timeline)] and len(response)==sum(t[0]=="answer" for t in timeline),
                  "probe timing impossible")
            check((not r["readings"] if mode=="pixels" else len(r["readings"])==len(waits)),
                  "missing reported OCR")
            check(all(elapsed>=0 and isinstance(value,str) for value,elapsed in r["readings"]),
                  "invalid OCR timing")
            correct=[int(i<len(response) and response[i]==v) for i,v in enumerate(expected)]
            rows.append(dict(id=f"seed-{seed}-{mode}",seed=seed,stage=stage,mode=mode,delay_ms=delay,
                             observed_ms=" ".join(map(str,waits)),expected=" ".join(expected),
                             reported=" ".join(response),readings=" ".join(v for v,_ in r["readings"]),
                             first=correct[0],subsequent=sum(correct[1:]),
                             complete=r["end"]=="complete"))
    check(counts and all(v==2 for v in counts.values()),"unpaired probe")
    check(len(counts)==len({seed for stage,seed,delay in counts}),"duplicate probe seed")
    return rows


if __name__=="__main__":
    root=Path(__file__).resolve().parents[2]/"docs"/"benchmarks"
    paths=load_paths(root)
    for group in ["baseline","reference","updated"]:
        subset=[r for r in paths if r["group"]==group and r["passed"]]
        print(group,"display / first event / median second to fifth (ms)",
              *(statistics.median(r[q] for r in subset) for q in ["display_ms","first_ms","typical_ms"]))
    for r in load_handoffs(root):
        print(r["id"], r["passed"], r["first_ms"], r["second_ms"])
    probes=load_media(root)
    for stage in ("initial","repeat"):
        for mode in ("pixels","ocr"):
            subset=[r for r in probes if r["stage"]==stage and r["mode"]==mode]
            print(stage,mode,len(subset),sum(r["first"] for r in subset),
                  sum(r["subsequent"] for r in subset))

