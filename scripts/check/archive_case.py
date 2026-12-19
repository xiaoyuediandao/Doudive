"""Transfer to a different UI, language and rule scheme with no task answers in the UI."""
import argparse
import json
from pathlib import Path
import random

QUEST = ("Read the handling guide, then route each media item to the correct workroom. "
         "Account for any new notices. Open the batch review when done and leave it there. Do not publish.")


def generate(seed, dynamic=True):
    r = random.Random(seed)
    areas = r.sample(["Grove", "Kite", "Maple", "Lark", "Dawn", "Oak", "Pine", "Isle", "Bay", "Pond"], 5)
    types = r.sample(["Newsreel", "Feature", "Interview", "Trailer"], 3)
    threshold = r.randrange(10, 61)
    priority, local, regular = types
    initial = [
        (priority,"Torn",threshold-4), (local,"Intact",threshold-1),
        (regular,"Intact",threshold), (priority,"Intact",threshold+5)
    ]
    later = [(local,"Intact",threshold), (local,"Intact",threshold-3),
             (regular,"Torn",threshold+9), (regular,"Intact",threshold+3)]
    rows = []
    for i,(kind,status,length) in enumerate(r.sample(initial,4)+r.sample(later,4)):
        meta = dict(Format=kind, Condition=status, Runtime=str(length)+" min")
        rows.append(dict(id=i+1, meta=meta, layout=r.sample(list(meta),3), labels=r.sample(areas,5)))
    return dict(seed=seed, dynamic=dynamic, areas=areas, types=types, threshold=threshold, rows=rows)


def expected(data, row):
    m = row["meta"]
    a,b,c,d,e = data["areas"]
    priority, local, _ = data["types"]
    if m["Condition"] == "Torn":
        return a
    if m["Format"] == priority:
        return b
    if m["Format"] == local and int(m["Runtime"].split()[0]) < data["threshold"]:
        return c
    return e if data["dynamic"] and row["id"] > 4 else d


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("dir", type=Path)
    cli.add_argument("--seed", type=int, default=230)
    cli.add_argument("--fixed", action="store_true")
    cli.add_argument("--judge", action="store_true")
    args = cli.parse_args()
    if args.judge:
        # Import just the repository-owned scorer in isolated Python mode.
        import importlib.util
        spec = importlib.util.spec_from_file_location("rules_case",Path(__file__).with_name("rules_case.py"))
        m = importlib.util.module_from_spec(spec)
        import sys
        sys.dont_write_bytecode = True
        spec.loader.exec_module(m)
        result = m.judge((args.dir / "events").read_text(), generate, expected)
        print(json.dumps(result,ensure_ascii=False))
        raise SystemExit(0 if result["passed"] else 1)
    sample = generate(args.seed, not args.fixed)
    html = Path(__file__).with_name("archive.html").read_text()
    (args.dir / "web.html").write_text(html.replace("__CASE__", json.dumps(sample)))
    (args.dir / "prompt").write_text(QUEST)
