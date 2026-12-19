#!/usr/bin/env python3
"""Replay timing calculations, or measure one Seed WSS connection with no microphone."""
import argparse
import csv
import math
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
REPORT = ROOT / "docs/benchmarks/v2/transport/pairs.csv"


def analyze(path):
    rows = list(csv.DictReader(path.read_text().splitlines()))
    if not rows or len(rows) % 2:
        raise ValueError("incomplete pairs")
    times = {"control": [], "frame": []}
    sizes = []
    for i, row in enumerate(rows):
        arm = "frame" if i % 4 in (1, 2) else "control"
        write, ping, total = (int(row[f]) for f in ("write_us", "ping_rtt_us", "from_start_us"))
        size = int(row["jpeg_bytes"])
        if (arm != row["arm"] or int(row["pair"]) != i//2+1 or int(row["position"]) != i%2+1
                or (arm == "control") != (size == 0) or size < 0 or write < 0 or ping <= 0
                or not 0 <= total - ping - write <= 1):
            raise ValueError(f"bad measurements at row {i+1}")
        if size:
            sizes.append(size)
        times[arm].append(total / 1000)
    differences = [b-a for a, b in zip(times["control"], times["frame"], strict=True)]
    print(len(differences), "pairs, JPEG bytes", min(sizes), "to", max(sizes))
    for tag, samples in list(times.items())+[("paired difference", differences)]:
        p95 = sorted(samples)[math.ceil(.95*len(samples))-1]
        print(f"{tag} ms, median {median(samples):.3f}, p95 {p95:.3f}, max {max(samples):.3f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    opts = parser.add_mutually_exclusive_group()
    opts.add_argument("--run", type=Path, metavar="NEW_CSV",
                      help="Send synthetic cards and silence to Seed-Realtime. May incur usage.")
    opts.add_argument("--validate", action="store_true", help="Compile without any online probe")
    opts.add_argument("--file", type=Path, help="Inspect a saved CSV")
    args = parser.parse_args()
    if not args.run and not args.validate:
        analyze(args.file or REPORT)
        return
    if args.run and args.run.exists():
        raise SystemExit("Use a new CSV")
    sys.path.insert(0, str(HERE.parent / "calibration"))
    from run import build
    with tempfile.TemporaryDirectory() as scratch:
        tmp = Path(scratch)
        build(tmp, HERE/"probe.rs", ("doudive_ark", "doudive_config", "serde_json", "tokio",
                                    "base64", "futures_util", "tokio_tungstenite"))
        if args.validate:
            return
        subprocess.run(["node", str(HERE.parent/"calibration/render.cjs"), str(tmp)], check=True)
        data = subprocess.check_output([str(tmp/"probe"), str(tmp), "24"], cwd=ROOT)
        (tmp/"pairs.csv").write_bytes(data)
        analyze(tmp/"pairs.csv")
        with args.run.open("xb") as target:
            target.write(data)


if __name__ == "__main__":
    main()
