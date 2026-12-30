#!/usr/bin/env python3
"""Repeat the local stop/ownership stress tests and optional synthetic speech tests."""
import argparse
import ast
import csv
import json
import math
import os
from pathlib import Path
import re
import subprocess
import tempfile

from desktop_regressions import ROOT, build

INTERACTION = "production_acceptance_tests::interaction_regressions::"
LIVE = "production_acceptance_tests::live_provider_acceptance::"
STRESS = INTERACTION + "controls_stress_ordered_work_and_stop_never_wait_for_a_late_response"
OWNER = "openai_live_runner::tests::audio_fifo_is_owned_before_startup_and_released_without_a_timer"
# Never run a partial filter with --ignored. Other tests use live providers.
VOICE = (
    INTERACTION + "device_speech_freezes_and_vetoes_an_active_send",
    LIVE + "device_before_handshake_then_live_ack",
    LIVE + "device_native_audio_first_action",
    LIVE + "device_sequential_before_speech_end",
)


def run(binary, log, names):
    args = [binary, "--exact", "--nocapture", "--test-threads=1", *names]
    env = os.environ.copy()
    if names == VOICE:
        args.append("--ignored")
        env["DOUDIVE_TEST_LOCAL_VOICE"] = "1"
    log.parent.mkdir(exist_ok=True)
    with log.open("x") as file:
        task = subprocess.run(args, cwd=ROOT, env=env, stdout=file, stderr=subprocess.STDOUT,
                              timeout=180)
    text = log.read_text()
    if task.returncode or f"test result: ok. {len(names)} passed; 0 failed;" not in text:
        raise RuntimeError(f"Missing or failed tests in {log}")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", required=True, type=Path, help="new evidence directory")
    cli.add_argument("--rounds", type=int, default=10)
    cli.add_argument("--local-voice-rounds", type=int, default=0,
                     help="opt in to on-device Mandarin with synthesized audio and loopback only")
    args = cli.parse_args()
    if args.rounds < 1 or args.local_voice_rounds < 0:
        cli.error("Invalid round count")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="doudive-controls-") as tmp:
        agent = build(Path(tmp))["doudive_agent"]
        for n in range(1, args.rounds + 1):
            run(agent, out / "controls" / f"{n}.log", (STRESS,))
            run(agent, out / "owner" / f"{n}.log", (OWNER,))
        controls(out, args.rounds)
        for n in range(1, args.local_voice_rounds + 1):
            run(agent, out / "voice" / f"replay-{n}.log", VOICE)
            print(f"voice {n}/{args.local_voice_rounds}", flush=True)
        if args.local_voice_rounds:
            voice(out, args.local_voice_rounds)


def table(file, header, rows):
    with file.open("x", encoding="utf-8-sig", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(header)
        writer.writerows(rows)


def quantiles(values):
    values = sorted(values)
    return [values[math.ceil(p * len(values)) - 1] for p in (.50, .95, 1)]


def controls(out, rounds):
    rows = []
    for n in range(1, rounds + 1):
        log = (out / "controls" / f"{n}.log").read_text()
        sample = json.loads(log.split("LOCAL_SAMPLES ")[1].splitlines()[0])
        tasks = [s["task"] for s in sample]
        if len(sample) != 30 or tasks != sorted(set(tasks)) or any(
            s["cycle"] != i or s["dispatches"] or not (s["detached"] and s["cancelled"])
            for i, s in enumerate(sample, 1)
        ):
            raise RuntimeError(f"Invalid cancellation evidence in round {n}")
        rows.extend(dict(run=n, **s) for s in sample)
    keys = list(rows[0])
    table(out / "controls.csv", keys, ([r[k] for k in keys] for r in rows))
    summary = []
    for run in [*range(1, rounds + 1), "all"]:
        group = [r for r in rows if run in ("all", r["run"])]
        for key in ("ready_us", "stop_us", "terminal_us", "elapsed_us"):
            summary.append([run, key, len(group), *quantiles(r[key] for r in group)])
    table(out / "control-summary.csv", ["run", "metric", "n", "p50_us", "p95_us", "max_us"], summary)
    print(f"control cycles {len(rows)}", flush=True)

# Names match exactly the samples emitted by the Rust harness. Times are
# relative to the last non-silent frame, not a live provider's response.
SEQUENCE = ("先打开计算器然后帮我打开系统设置", "第一项在整句结束前模拟派发，第二项在后，各一次", "模拟动作")
SHORT = ("打开计算器。", "只派发一次", "模拟动作")
CASES = {
    "NATIVE active hold": ("先别发送。", "句尾前冻结，不发送", "冻结"),
    "LOCAL_EAR": SHORT,
    "LOCAL_SEQUENCE": SEQUENCE,
    "NATIVE Volcengine sequence": SEQUENCE,
    "NATIVE OpenAi sequence": SEQUENCE,
    "NATIVE Volcengine short": SHORT,
    "NATIVE Volcengine veto": ("不要（停顿）打开计算器。", "不派发", "无派发"),
    "NATIVE Volcengine pauses": ("请你（停顿）帮我（停顿）先别发送", "不派发", "无派发"),
}


def voice(out, rounds):
    rows, summary = [], []
    for n in range(1, rounds + 1):
        text = (out / "voice" / f"replay-{n}.log").read_text()
        cases = re.findall(r"^(NATIVE [^=\n]+|LOCAL_EAR|LOCAL_SEQUENCE) end_ms=(\d+) (.*)$",
                           text, re.MULTILINE)
        if sorted(name for name, *_ in cases) != sorted(CASES):
            raise RuntimeError(f"Incomplete or duplicate speech samples in round {n}")
        for name, end, trace in cases:
            phrase, expected, terminal = CASES[name]
            initial = "任务处理中，模拟发送尚未执行" if terminal == "冻结" else "本机增量识别和回环"
            if terminal == "冻结":
                first = int(re.search(r"frozen_ms=Some\((\d+)\)", trace)[1])
            else:
                actions = ast.literal_eval(re.search(r"(?:dispatch|actions)=(\[.*?\])", trace)[1])
                first = actions[0] if actions else None
                if isinstance(first, tuple):
                    first = first[0]
            delta = first - int(end) if first is not None else ""
            should_precede_end = terminal == "冻结" or CASES[name] == SEQUENCE
            if (terminal == "无派发" and first is not None
                    or terminal == "模拟动作" and first is None
                    or should_precede_end and (first is None or first >= int(end))):
                raise RuntimeError(f"Unexpected dispatch in {name}, round {n}")
            rows.append([name, n, phrase, initial, expected, trace, terminal, "是", end, first, delta])
    table(out / "voice.csv", ["场景", "轮次", "合成语音", "初始条件", "预期", "实际", "结果",
                              "通过", "最后有声帧_ms", "首次模拟派发或冻结_ms", "相对最后语音帧_ms"], rows)
    for name in CASES:
        deltas = [r[-1] for r in rows if r[0] == name and r[-1] != ""]
        summary.append([name, rounds, len(deltas), *(quantiles(deltas) if deltas else ("", "", ""))])
    table(out / "voice-summary.csv", ["scenario", "n", "events", "p50_ms", "p95_ms", "max_ms"], summary)


if __name__ == "__main__":
    main()
