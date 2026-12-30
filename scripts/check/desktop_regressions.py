#!/usr/bin/env python3
"""Repeat the offline desktop cases and native offscreen checks.

No installed app, provider credentials, model traffic, microphone, system
pasteboard, user document editing or event delivery. The editor simulates
a recovery copy in its own temporary directory. Rust owns the timers
around each simulated operation. AppKit time includes launching the checker.
"""

import argparse
import base64
import collections
import csv
import datetime
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
PACKAGES = ("doudive-agent", "doudive-macos-sys")
NATIVE = {
    "consent": ("内存中的 Tab 和鼠标事件", "AppKit 能识别由助手注入的事件，禁止自我批准", "PASS synthetic consent"),
    "editor": ("你好，星球！  0123\n编号：0042。", "两个同名离屏窗口，目标精确输入、模拟临时 RTF 恢复并清理", "PASS offscreen text"),
    "cards": ("合成目录和长回复", "6 行、悬停命中、收展、复制失败与恢复、35 行滚动、未知状态、关闭和跨任务隔离", "native card checks"),
    "markers": ("合成目标、障碍、画面边界", "标注布局、挂载、取消、淡出替换、空间与屏幕变化通知后清理并保留结果卡", "PASS bare arrow"),
}
FIELDS = ("id", "input", "initial", "trace", "expected", "actual", "terminal",
          "elapsed_us", "unexpected_dispatches", "recoveries", "ok")


def validate_round(records):
    # Catch accidental filtering, missing suites, and test renames that
    # remove a stage before publishing rates. A pre-down veto has [] trace.
    actions = "launch url right modifier hover fill select form keyhold axset click double hold drag scroll type hotkey burst menu ax"
    required = {f"stop_{action}_{stage}" for action in actions.split() for stage in range(6)}
    required.update("appkit_" + name for name in NATIVE)
    required.update(f"press_{cause}_{stage}" for cause in ("stop", "speech", "share")
                    for stage in ("before", "held", "up", "after"))
    required.update("""
        calc_local calc_wrong calc_partial finder_local finder_already finder_cycle_2
        editor_local editor_wrong editor_switched article_transfer article_duplicate
        safari_new_tab safari_section viewport_tab viewport_clipped live_24_steps
        viewport_tab_same_title viewport_tab_missing viewport_tab_obscured viewport_tab_ambiguous
        viewport_commit_same_tab_title viewport_commit_transfer_tab viewport_commit_missing_area
        viewport_commit_scale viewport_commit_ax_off viewport_commit_editor_at_point
        marker_restart marker_local_text_line marker_local_control marker_timeout marker_silent_ws
        marker_ui_button marker_ui_text marker_ui_double
        marker_revoked marker_permission marker_unknown regrant_before_commit
        regrant_during_response regrant_handshake locked_display_mismatch
        confirmation_delete confirmation_pay handoff_motion handoff_keyboard handoff_speech
        stop_inflight_recover done_no_tail done_tail_stop
        calc_zhdisplay calc_endisplay calc_otherformula
        scope_regrant scope_replace scope_new_task scope_pause scope_rejected scope_amended scope_clear
        pixel_local_paper pixel_local_shifted pixel_local_ascii pixel_render
        pixel_canvas_paper pixel_canvas_shifted pixel_canvas_ascii
    """.split())
    if missing := required.difference(records):
        raise RuntimeError(f"missing mandatory scenarios: {sorted(missing)}")


def build(directory):
    cmd = ["cargo", "test", "--offline", "--locked", "--lib", "--no-run",
           "--message-format=json-render-diagnostics"]
    for package in PACKAGES:
        cmd += ["-p", package]
    result = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
    bins = {}
    for obj in map(json.loads, result.stdout.splitlines()):
        if not (obj.get("executable") and obj["profile"]["test"]):
            continue
        name = obj["target"]["name"]
        binary = directory / name
        # Do not charge CFBundle scanning a large deps directory to a case.
        source = obj["executable"]
        if subprocess.run(["cp", "-c", source, binary], stderr=subprocess.DEVNULL).returncode:
            shutil.copy2(source, binary)
        bins[name] = binary
    if set(bins) != {p.replace("-", "_") for p in PACKAGES}:
        raise RuntimeError("unexpected test executables")
    return bins


def collect(binary, report):
    # One process per suite, serial cases. No opt-in microphone/provider tests.
    args = [binary, "desktop_regressions::", "--nocapture", "--test-threads=1"]
    run = subprocess.run(args, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True, timeout=180)
    report.write_text(run.stdout)
    for line in run.stdout.splitlines():
        if "DD_CASE " in line:
            record = json.loads(line.partition("DD_CASE ")[2])
            if set(record) != set(FIELDS):
                raise RuntimeError("bad record " + line[:80])
            yield record
    if run.returncode or not re.search(r"test result: ok\. [1-9]\d* passed; 0 failed", run.stdout):
        raise RuntimeError(f"failed or missing cases in {report}")


def native(checker, test, folder):
    input_text, expected, marker = NATIVE[test]
    start = time.monotonic_ns()
    process = subprocess.run([checker, folder, "--" + test],
                             cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, timeout=45)
    elapsed = (time.monotonic_ns() - start) // 1000
    passed = process.returncode == 0 and marker in process.stdout and "PASS" in process.stdout
    return dict(id="appkit_" + test, input=input_text, initial="AppKit 离屏，无生产应用",
                trace=["check --" + test, "assert", "exit"], expected=expected,
                actual=process.stdout.strip(), terminal="done" if passed else "failed",
                elapsed_us=elapsed, unexpected_dispatches=0, recoveries=0, ok=passed)


def pixel_trials(checker, agent, scratch, report, previews):
    """The ignored replay tests are explicitly scoped to this generated directory."""
    scenes = json.loads((scratch / "cases.json").read_text(encoding="utf-8"))
    targets = {t["id"]: (s, t) for s in scenes for t in s["turns"]}
    process = subprocess.run(
        [agent, "replay_marker_capture", "--ignored", "--nocapture", "--test-threads=1"],
        cwd=ROOT, env={**os.environ, "DD_MARKER_REPLAY": str(scratch)},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=35)
    report.write_text(process.stdout, encoding="utf-8")
    if process.returncode or "test result: ok. 2 passed; 0 failed" not in process.stdout:
        raise RuntimeError(f"marker replay failed, see {report}")
    for line in process.stdout.splitlines():
        if "DD_PIXEL " not in line:
            continue
        sample = json.loads(line.partition("DD_PIXEL ")[2])
        path, name = sample["path"], sample["id"]
        scene, t = targets[name]
        scale = [scene["width"]/1000, scene["height"]/1000]*2 if path == "local" else [2]*4
        bounds = [round(x*k, 2) for x, k in zip(sample["bounds"], scale)]
        expected = t["bounds"]
        ok = (len(bounds) == 4 and sample["red"] == t["red"]
              and sample["kind"].lower() == "arrow"
              and all(abs(x-y) < 8 for x, y in zip(bounds, expected)))
        color = "红色" if t["red"] else "默认色"
        yield dict(id=f"pixel_{path}_{name}", input=t["goal"],
                   initial=f'{name} · 合成侧栏，1240 × 800，无辅助功能标签，2 倍显示',
                   trace=[path, "Vision", sample["kind"], {"px": bounds, "red": sample["red"]}],
                   expected=f"{color}箭头，四边距实测字形 {expected} 各小于 8 像素",
                   actual=f"目标框 {bounds} 像素，指定红色 {sample['red']}",
                   terminal="done" if ok else "failed", elapsed_us=sample["elapsed_us"],
                   unexpected_dispatches=0, recoveries=0, ok=ok)
    start = time.monotonic_ns()
    draw = subprocess.run([checker, scratch, "--pixel-render"],
                          cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True, timeout=30)
    elapsed = (time.monotonic_ns()-start)//1000
    ok = draw.returncode == 0 and "PASS offscreen arrows on measured labels" in draw.stdout
    if ok:
        for image in ("paper-arrow.png", "shifted-arrow.png"):
            shutil.copyfile(scratch / image, previews / image)
    yield dict(id="pixel_render", input=targets["paper"][1]["goal"],
               initial="浅色与深色放大的合成侧栏，使用画布实测框和颜色",
               trace=["read target_rect", "DDGuideView", "count pixels", "hit test"],
               expected="红色笔画像素超过 100，距离目标框大于 0 且小于 12 点，鼠标穿透",
               actual=draw.stdout.strip(), terminal="done" if ok else "failed", elapsed_us=elapsed,
               unexpected_dispatches=0, recoveries=0, ok=ok)


def stats(trials, out):
    result = []
    for name, group in sorted(trials.items()):
        samples = sorted(x["elapsed_us"] for x in group)
        n = len(samples)
        p50, p95 = [samples[math.ceil(n*p) - 1] for p in (.50, .95)]
        passed = sum(x["ok"] for x in group)
        outcomes = collections.Counter(x["terminal"] for x in group)
        result.append([name, n, passed, f"{100*passed/n:.1f}%",
                       sum(x["unexpected_dispatches"] for x in group),
                       sum(x["recoveries"] for x in group), p50, p95, samples[-1],
                       " ".join(f"{k}={v}" for k, v in sorted(outcomes.items()))])
    with (out / "summary.csv").open("w", encoding="utf-8-sig", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["用例", "次数", "符合预期", "符合率", "非预期派发", "预期恢复",
                         "p50_us", "p95_us", "max_us", "终态"])
        writer.writerows(result)
    return result


def make_view(out):
    """A portable viewer with no network, eval, remote assets or local file reads at run time."""
    view = Path(__file__).with_name("desktop_review.html.in").read_text(encoding="utf-8")
    for tag, name in (("NORMAL", "card-list"), ("HOVER", "card-hover"), ("FOLD", "card-fold"),
                      ("LIGHT_LABEL", "paper-arrow"), ("DARK_LABEL", "shifted-arrow")):
        image = (out / "previews" / f"{name}.png").read_bytes()
        view = view.replace(f"__{tag}__", base64.b64encode(image).decode("ascii"))
    with (out / "trials.jsonl").open(encoding="utf-8") as source:
        records = json.dumps(list(map(json.loads, source)), ensure_ascii=False, separators=(",", ":"))
    # Keep even quoted markup inert within the application/json element.
    view = view.replace("__TRIALS__", records.replace("<", r"\u003c"))
    (out / "index.html").write_text(view, encoding="utf-8")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--rounds", type=int, default=10)
    cli.add_argument("--out", type=Path)
    args = cli.parse_args()
    if not 1 <= args.rounds <= 100:
        cli.error("rounds must be 1–100")
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out = (args.out or ROOT / "target" / ("desktop-check-" + stamp)).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        cli.error(f"choose an empty directory instead of {out}")
    logs = out / "logs"
    screens = out / "previews"
    logs.mkdir()
    screens.mkdir()
    trials = collections.defaultdict(list)
    manifest = None
    try:
        with tempfile.TemporaryDirectory(prefix="doudive-desktop-") as scratch, \
                (out / "trials.jsonl").open("w") as records:
            binaries = build(Path(scratch))
            checker = Path(scratch) / "appearance" / "check"
            subprocess.run(["bash", "scripts/check/appearance.sh", "--cards"], cwd=ROOT,
                           env=dict(os.environ, DD_APPEARANCE_CHECK_DIR=str(checker.parent)),
                           check=True, timeout=180)
            fixtures = Path(scratch) / "synthetic"
            fixtures.mkdir()
            subprocess.run([checker, fixtures, "--pixel-fixture"],
                           cwd=ROOT, check=True, timeout=30)
            for run in range(1, args.rounds+1):
                seen = set()

                def save(record, suite):
                    name = record["id"]
                    if not all(record[k] for k in ("input", "initial", "actual", "expected", "terminal")):
                        raise RuntimeError(f"incomplete evidence for {name}")
                    if record["trace"] is None or any(record[k] < 0 for k in (
                            "elapsed_us", "unexpected_dispatches", "recoveries")):
                        raise RuntimeError(f"bad metric for {name}")
                    if name in seen:
                        raise RuntimeError(f"duplicate id {name}")
                    seen.add(name)
                    trials[name].append(record)
                    print(json.dumps(dict(run=run, suite=suite, **record), ensure_ascii=False),
                          file=records, flush=True)
                    if not record["ok"]:
                        raise RuntimeError(f"failed scenario {name}, see {out}")

                for suite, binary in binaries.items():
                    for item in collect(binary, logs / f"{suite}-{run}.txt"):
                        save(item, suite)
                for test in NATIVE:
                    save(native(checker, test, screens), "appkit")
                for item in pixel_trials(checker, binaries["doudive_agent"], fixtures,
                                         logs / f"vision-{run}.txt", screens):
                    save(item, "appkit" if item["id"] == "pixel_render" else "vision")
                validate_round(seen)
                if manifest is None:
                    manifest = seen
                elif manifest != seen:
                    raise RuntimeError(f"different cases: {manifest ^ seen}")
                print(f"round {run}/{args.rounds}, {len(seen)} records", flush=True)
    finally:
        table = stats(trials, out)
    if not table or any(row[1] != args.rounds or row[2] != args.rounds for row in table):
        raise RuntimeError("incomplete runs")
    make_view(out)
    print(f"{len(table)} scenarios, {len(table)*args.rounds} checks, results in {out}")


if __name__ == "__main__":
    main()
