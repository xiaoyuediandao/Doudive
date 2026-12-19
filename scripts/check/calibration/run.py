#!/usr/bin/env python3
"""Reproduce a comparison of first tool proposals. Never control the desktop."""
import argparse
import csv
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
REPORT = ROOT / 'docs/benchmarks/v2/calibration'


def summarize(directory, surfaces=False):
    data = json.loads((directory / "set.json").read_text())
    expected = {row['id']: row["correct"] for row in data}
    if len(data) != len(expected) or not data:
        raise ValueError("card set")
    groups = [('first', ('fast', 'low')), ('second', ('seed', 'patch'))]
    if surfaces:
        groups = [('proposals', ('desktop', 'window', 'bounds'))]
        common = {key.split('-')[0] for key in expected}
        if (set(expected) != {f"{key}-{suffix}" for key in common for suffix in groups[0][1]}
                or any(len({expected[f"{key}-{suffix}"] for suffix in groups[0][1]}) != 1
                       for key in common)):
            raise ValueError("unmatched surface triplets")
    for name, profiles in groups:
        rows = list(csv.DictReader((directory / f'{name}.csv').read_text().splitlines()))
        if surfaces:
            if any(row['setting'] != "fast" for row in rows):
                raise ValueError("wrong comparison")
            for row in rows:
                row["setting"] = row["task"].split("-")[-1]
        if len(rows) != (1 if surfaces else len(profiles)) * len(expected):
            raise ValueError("missing comparison")
        for profile in profiles:
            attempts = [row for row in rows if row['setting'] == profile]
            keys = {k for k in expected if not surfaces or k.endswith("-" + profile)}
            if {r['task'] for r in attempts} != keys:
                raise ValueError("mismatched cards")
            times = []
            solved = 0
            for row in attempts:
                index = expected[row['task']]
                correct = int(row['prediction']) == index
                delay = int(row['proposal_ms'])
                if (index != int(row['expected']) or correct != int(row['correct'])
                        or delay < 0 or (delay == 0 and correct)):
                    raise ValueError("inconsistent result")
                solved += correct
                if delay:
                    times.append(delay)
            print(profile, f"{solved}/{len(attempts)}",
                  "proposals", len(times), "median ms",
                  statistics.median(times) if times else "n/a")


def build(tmp, source=HERE/"probe.rs", dependencies=("doudive_ark", "doudive_config", "serde_json", "tokio")):
    # Link the exact artifacts from the workspace's locked dependency graph.
    artifacts = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "doudive-ark",
         "--example", "multimodal", "--message-format=json"], cwd=ROOT)
    libs = {}
    for line in artifacts.splitlines():
        record = json.loads(line)
        if record.get("reason") == "compiler-artifact":
            for filename in record["filenames"]:
                if filename.endswith(".rlib"):
                    libs[record["target"]["name"]] = filename
    args = ["rustc", "--edition=2021", str(source), "-L",
            "dependency=" + str(Path(libs["doudive_ark"]).parent), "-o", str(tmp / "probe")]
    for dep in dependencies:
        args.extend(["--extern", dep + "=" + libs[dep]])
    subprocess.run(args, cwd=ROOT, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--surfaces", action="store_true",
                        help="Use the three alternate views of each synthetic toolbar")
    opts = parser.add_mutually_exclusive_group()
    opts.add_argument("--validate", action="store_true",
                      help="Build the client and check the synthetic render without model calls")
    opts.add_argument("--run", type=Path, metavar="NEW_FOLDER",
                      help="Sends 40 synthetic prompts (24 with --surfaces) to Ark, billed to the configured key")
    args = parser.parse_args()
    directory = REPORT / "surfaces" if args.surfaces else REPORT
    if not (args.validate or args.run):
        if not args.surfaces:
            summarize(REPORT)
        summarize(REPORT / "surfaces", True)
        return
    with tempfile.TemporaryDirectory() as scratch:
        tmp = Path(scratch)
        build(tmp)
        output = args.run.resolve() if args.run else tmp
        if args.run:
            output.mkdir()
        renderer = "surfaces.cjs" if args.surfaces else "render.cjs"
        subprocess.run(["node", str(HERE / renderer), str(output)], check=True)
        if args.validate:
            equal = (output / "set.json").read_bytes() == (directory / "set.json").read_bytes()
            print("Local geometry matches recorded run" if equal else "Card geometry differs on this host")
            return
        env = dict(os.environ, PROBE_MS="7100")
        env.pop("ONLY_PROBES", None)
        batches = [('first', ['fast', 'low']), ('second', ['patch', 'seed'])]
        if args.surfaces:
            batches = [('proposals', ['fast'])]
        for tag, settings in batches:
            with (output / f"{tag}.csv").open("x") as report:
                subprocess.run([str(tmp / "probe"), str(output), *settings],
                               cwd=ROOT, env=env, stdout=report, check=True)
        summarize(output, args.surfaces)


if __name__ == "__main__":
    main()
