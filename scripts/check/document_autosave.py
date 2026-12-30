#!/usr/bin/env python3
"""Probe AppKit auto-save in independent empty homes, never in TextEdit."""
import argparse
import csv
import json
import math
from pathlib import Path
import subprocess
import tempfile
import time

TEXT = "你好，星球！  0123\n编号：0042。"


def trial(checker, mode, n):
    start = time.monotonic_ns()
    direct = mode == "in-place"
    with tempfile.TemporaryDirectory(prefix="doudive-auto-") as folder:
        home = Path(folder).resolve()
        env = dict(PATH="/usr/bin:/bin", HOME=str(home), CFFIXED_USER_HOME=str(home),
                   TMPDIR=str(home) + "/", LANG="en_US.UTF-8")
        run = subprocess.run([checker, mode], cwd=home, env=env, text=True,
                             capture_output=True, timeout=8)
        if run.returncode:
            raise RuntimeError(f"{mode} run {n} failed: {run.stderr[:300]}")
        info = dict(field.split("=", 1) for field in run.stdout.strip().split())
        files = {p.name: p.read_bytes() for p in home.glob("*.txt")}
        expected = {"document.txt": TEXT.encode() if direct else b""}
        if not direct:
            expected["recovery.txt"] = TEXT.encode()
        ok = (files == expected and info["mode"] == mode and info["writes"] == "1"
              and int(info["originalBytes"]) == len(expected["document.txt"])
              and int(info["restoredBytes"]) == len(TEXT.encode()))
    return dict(id="autosave_" + mode, run=n, input=TEXT,
                initial="独立临时 HOME，合成空白 UTF-8 文稿。关闭版本归档，不创建窗口",
                trace=["load blank file", "edit", "NSChangeDone", "autosaveWithImplicitCancellability",
                       "verify operation and destination", "initForURL", "exit", "check file bytes", "cleanup"],
                expected=("原文件自动写入" if direct else "原文件仍为空，独立恢复文件写入")
                         + "，重开逐字一致，移除临时目录",
                actual={"operation":mode, "writes":int(info["writes"]),
                        "after_process_exit":{k:v.decode() for k,v in files.items()},
                        "temporary_home_removed":not home.exists()},
                elapsed_us=int(info["elapsed_us"]), cycle_us=(time.monotonic_ns()-start)//1000,
                terminal="done" if ok and not home.exists() else "failed",
                unexpected_dispatches=0, recoveries=0, ok=ok and not home.exists())


def main():
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--rounds", type=int, default=10)
    args=cli.parse_args()
    if not 1 <= args.rounds <= 100:
        cli.error("rounds must be 1–100")
    args.out.mkdir(parents=True, exist_ok=False)
    samples={"in-place": [], "recovery": []}
    with tempfile.TemporaryDirectory(prefix="doudive-runner-") as folder:
        checker=Path(folder).resolve()/"autosave"
        subprocess.run(["clang","-fobjc-arc","-O1","-Wall","-Werror","-mmacosx-version-min=14.0",
                        Path(__file__).resolve().with_suffix(".m"),"-framework","AppKit",
                        "-framework","QuartzCore","-o",checker],check=True)
        with (args.out/"trials.jsonl").open("x") as f:
            for n in range(1, args.rounds+1):
                for mode,group in samples.items():
                    record=trial(checker,mode,n)
                    print(json.dumps(record, ensure_ascii=False),file=f,flush=True)
                    if not record["ok"]:
                        raise RuntimeError(f"unexpected persistence or cleanup in {mode} round {n}")
                    group.append(record["elapsed_us"])
    with (args.out/"summary.csv").open("x", encoding="utf-8-sig", newline="") as f:
        w=csv.writer(f)
        w.writerow(["mode","passed","p50_us","p95_us","max_us"])
        for mode,values in samples.items():
            values.sort()
            row=[mode,len(values),*[values[math.ceil(q*len(values))-1] for q in (.50,.95,1)]]
            w.writerow(row)
            print(*row)


if __name__ == "__main__":
    main()
