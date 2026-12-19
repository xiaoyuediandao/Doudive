#!/usr/bin/env python3
"""Export timings from signed desktop checks. No prompts, paths, images, or audio."""
from pathlib import Path
import argparse
import json
import re

NUMBER = re.compile(r"^STREAM pcm=(\d+) video=(\d+) expired=(\d+) queue_us=(\d+) gap_us=(\d+)", re.M)
CLOCK = re.compile(r"^((?:PROGRAM|PHYSICAL) mode=\w+) start=(\d+) proposal=(\d+) end=(\d+) events=(\".*?\") error=", re.M)


def include_stages(row, result):
    """Capture each clock separately. Never infer a network RTT by subtraction."""
    if row["check"] == "pathsplit":
        gate=re.search(r"^SPLIT verified=(true|false)$",result,re.M)
        path=re.search(r"^PATH picks=(\d+) display_ms=(?:Some\((\d+)\)|None) finish_ms=(\d+)",result,re.M)
        if gate and path:
            row["split"] = dict(verified=gate[1]=="true", picks=int(path[1]),
                                displayed_ms=int(path[2]) if path[2] else None,
                                check_ms=int(path[3]))
            if not row["passed"] and gate[1]=="false":
                row["reason"] = "模拟丢失语音开头后，复听未能确认完整指令。"
    if row["check"].startswith("kernelcap"):
        row["input_limit"] = [int(n) for n in re.findall(r"^INPUT_LIMIT remaining=(\d+)", result, re.M)]
        row["server_endpoint"] = "ENDPOINT preserving voice tail" in result
    for key, pattern in (
        ("last_voice_to_ready_ms", r"^turn=\d+ tool_ready_ms=Some\((\d+)\)"),
        ("local_turn_ms", r"^turn=\d+ execution_ms=(\d+)"),
        ("endpoint_tail_ms", r"^endpoint tail_ms=Some\((\d+)\)"),
    ):
        samples = re.findall(pattern, result, re.M)
        if samples:
            row[key] = list(map(int, samples))
    # Record only transport metadata, never audio or transcription.
    reviews = re.findall(r"^AUDIO_REVIEW compact=(true|false) bytes=(\d+) elapsed_ms=(\d+) nonempty=(true|false)", result, re.M)
    if reviews:
        row["reviews"] = [dict(compact=fmt == "true", bytes=int(size), elapsed_ms=int(ms), nonempty=valid == "true")
                          for fmt, size, ms, valid in reviews]
    frames = re.findall(r"^frame_age_ms=(\d+) seq=(\d+) sent_ms=(\d+)", result, re.M)
    if frames:
        row["frame_delivery"] = dict(changed=[], repeated=0, intervals_ms=[])
        previous = None
        for age, seq, when in frames:
            flow = row["frame_delivery"]
            if previous is not None:
                flow["intervals_ms"].append(int(when)-previous[1])
            if previous is not None and seq == previous[0]:
                flow["repeated"] += 1
            else:
                flow["changed"].append(int(age))
            previous = (seq, int(when))
    # Omit the verified sentence, page titles and document names.
    for key, pattern in (
        ("word_edit_ms", r"^WORD edit=(\d+)ms"),
        ("word_opened_ms", r"^WORD opened=(\d+)ms"),
        ("word_verified_paragraphs", r"^WORD verified both inputs, revised copy, (\d+) paragraphs"),
    ):
        match = re.search(pattern, result, re.M)
        if match:
            row[key] = int(match[1])
    local = re.search(r"^SAFARI after=(\d+)ms site_focus=(true|false) wrong_target=(true|false)", result, re.M)
    if local:
        row["site"] = dict(elapsed_ms=int(local[1]), correct=local[2] == "true",
                           misdirected=local[3] == "true")
    public = re.search(r"^SAFARI current=(\d+)ms distinct=(\d+) visible_chars=(\d+)", result, re.M)
    if public:
        row["article"] = dict(elapsed_ms=int(public[1]), model_prefixes=int(public[2]),
                              visible_chars=int(public[3]))
    if row["check"] == "safariresearch":
        stamps = [(name, int(us)) for name, us in re.findall(
            r"^CONTROL site_([a-z]+) at_us=(\d+)", result, re.M)]
        if stamps:
            row["site_ms"] = [[name, round((us - stamps[0][1])/1000)] for name, us in stamps]
    if row["check"] in ("kernelsettle","kernelpeer"):
        row["local_stop"] = "KERNEL final_values=true" in result
    if row["check"] in ("kernelblank","kernelchanged"):
        row["confirmation"] = "CONFIRM required=true" in result
    if row["check"] in ("kerneledit","kernelblank","kernelrange") and re.search("^action error 已核对该字段的(?:全部修订|最终值)", result, re.M):
        row["overwrite_blocked"] = True


def summarize(path, stages=False):
    label = path.stem.rsplit("-", 1)[-1]
    result = path.read_text(errors="replace")
    status = re.findall(r"^CHECK (PASS|FAILED)", result, re.M)
    # A failed client check can also fail a stricter outer evidence
    # check. Preserve the failure once. Do not merge conflicting results.
    if not status or (len(status) != 1 and set(status) != {"FAILED"}):
        raise ValueError(f"Missing final status for {path.name}")
    row = dict(check=label, passed=status[0] == "PASS")
    if not row["passed"] and "光标未抵达指定位置，已取消点击" in result:
        row["reason"] = "光标没有抵达目标，已取消点击。"
    pin = path.with_suffix(".sha256")
    if pin.is_file():
        sha = pin.read_text().strip()
        if not re.fullmatch("[a-f0-9]{64}", sha):
            raise ValueError("Missing compiled binary hash")
        row["test_binary"] = sha
    media = NUMBER.findall(result)
    if media:
        row["streams"] = [dict(zip(("pcm", "video", "expired", "max_queue_us", "max_gap_us"),
                                   map(int, stats))) for stats in media]
    timing = re.findall(r"after_voiced_ms=(?:Some\((\d+)\)|None).*?pass=(true|false)", result)
    if timing:
        if any(not ms and ok == "true" for ms, ok in timing):
            raise ValueError("Successful command lacks a measured action")
        row["voice"] = [{"ms": int(ms) if ms else None, "correct": ok == "true"} for ms, ok in timing]
    start = CLOCK.search(result)
    if start:
        submitted, proposal, finished = map(int, start.group(2, 3, 4))
        row["model"] = "live" if proposal == 0 else "loopback"
        row["proposal_ms"] = proposal - submitted if proposal else None
        row["idle_ms"] = finished - submitted
        row["calls"] = len(re.findall(r"^PLANNER step", result, re.M))
        row["plans"] = [dict(steps=int(n), observed=ok == "true", elapsed_ms=int(ms))
                        for n, ok, ms in re.findall(
                            r"^KERNEL step=\d+ size=(\d+) applied=\w+ observed=(\w+) interrupted=\w+ elapsed_ms=(\d+)",
                            result, re.M)]
        row["events"] = []
        for line in json.loads(start.group(5)).splitlines():
            stamp, action, *_ = line.split()
            if not re.match("^[a-z]+$", action):
                raise ValueError("Unexpected event")
            row["events"].append([int(stamp)-submitted, action])
    if stages:
        include_stages(row, result)
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("runs", nargs="+")
    p.add_argument("--stages", action="store_true", help="Also export local stage clocks")
    args = p.parse_args()
    out = {}
    for group in args.runs:
        files = sorted(args.folder.glob(group + "-[0-9]*-*.log"),
                       key=lambda path: int(path.stem.rsplit("-", 2)[-2]))
        if not files:
            raise ValueError(group)
        out[group] = [summarize(f, args.stages) for f in files]
        print(group, sum(item["passed"] for item in out[group]), "/", len(files))
    value = json.dumps(out, indent=1, ensure_ascii=False)+"\n"
    if args.output.exists() and args.output.read_text() != value:
        raise ValueError("Metrics changed. Keep the prior record intact and use a new output file.")
    args.output.write_text(value)


if __name__ == "__main__":
    main()

