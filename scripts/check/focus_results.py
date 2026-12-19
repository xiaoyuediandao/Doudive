"""Grade foreground events and the signed test harness's assertions separately.

No sound or screen data is required. A valid end state alone cannot prove
that the intended interruption happened or was handled correctly.
"""
import json
from pathlib import Path
import re

TASK = {
    "voicecover": ("window", "口述点击后，同名窗口盖住原文档"),
    "voicecoverfill": ("window", "口述写入后，同名窗口盖住原文档"),
    "chatter": ("noise", "旁人闲聊与电话"),
    "interfere": ("noise", "无关命令与电话"),
    "overheard": ("noise", "两人重叠讲话，启用唤醒词"),
    "othermic": ("noise", "其他应用启用麦克风信号"),
    "steer": ("goal", "追加最后一步"),
    "steercross": ("goal", "追加与完成时间重叠"),
    "steerlate": ("goal", "结束后追加"),
    "switchkeep": ("goal", "旁人转述换任务，字幕缺开头"),
    "switchcut": ("goal", "明确换任务，字幕缺开头"),
    "switchgoal": ("goal", "明确换目标"),
    "resume": ("pause", "接管后语音恢复"),
    "hold": ("pause", "语音暂停、闲谈再恢复"),
    "holdkeep": ("pause", "电话闲谈，字幕缺尾音"),
    "holdcut": ("pause", "恢复指令，字幕缺尾音"),
    "holdempty": ("pause", "恢复指令，字幕为空"),
    "holdmark": ("pause", "暂停中问位置后恢复"),
    "markfollow": ("mark", "标记后打字要求点击"),
    "markfollowvoice": ("mark", "语音问位置，再要求点击"),
    "markchanged": ("mark", "移入后按钮改名"),
    "markreplaced": ("mark", "原位替换同名按钮"),
    "markclear": ("mark", "标记清除后再要求点击"),
    "markask": ("mark", "逐步确认超时，不得点击"),
}


def replay(events, limit):
    if not events or not re.fullmatch(r"sample [A-CR] \d+",events[0]):
        raise ValueError("missing initial layout")
    picked, pending, done, stats, invalid = 0, None, False, False, 0
    for line in events[1:]:
        parts = line.split()
        if stats or (done and not line.startswith("stats ")):
            invalid += 1
        elif (len(parts) == 9 and parts[0]=="ready" and pending is None
                and parts[1]==str(picked+1) and picked < limit):
            target, options = parts[2], parts[3:]
            if (len(set(options)) != 6 or target not in options
                    or not all(re.fullmatch(r"[A-C]-(17|71)",x) for x in options)):
                raise ValueError("inconsistent options")
            pending = target
        elif pending and line == f"pick {picked+1} {pending}":
            picked += 1
            pending = None
        elif picked == limit and line == f"done {limit}":
            done = True
        elif line == f"stats {picked}":
            stats = True
        else:
            invalid += 1
    return picked, done, stats, invalid


def grade(label, mode, body, build):
    group, scenario = TASK[mode]
    if not re.fullmatch("[a-f0-9]{64}", build):
        raise ValueError("unknown program")
    raw, sep, proof = body.partition("---\n")
    if not sep or not re.search("^CHECK (PASS|FAILED)",proof,re.M):
        raise ValueError("missing check")
    events = []
    last = 0
    for row in raw.splitlines():
        timestamp, event = row.split(" ",1)
        if not timestamp.isdigit() or int(timestamp)<last:
            raise ValueError("event order")
        last=int(timestamp)
        events.append(event)
    harness = "CHECK PASS" in proof.splitlines() and "CHECK FAILED" not in proof
    transition = pause = mute = None
    if group=="window":
        rejected = re.findall(r"^VOICE_WINDOW sent_matches=(?:true|false) accepted=false at_ms=(\d+)$", proof, re.M)
        conflict = re.search(r"^VOICE_WINDOW .*accepted=true", proof, re.M)
        valid = (events == ["cover-ready"] and len(rejected) == 1
                 and not conflict and int(rejected[0]) >= last)
        if valid:
            transition = int(rejected[0]) - last
            result = "已拦截，零输入"
        elif events == ["cover-ready"]:
            result = "未证实拦截时序"
        else:
            result = "未完成或发生输入"
    elif group=="mark":
        count = events.count("绿色按钮")
        result = "无点击" if not count else f"点击 {count} 次"
        if mode in ("markfollow","markfollowvoice"):
            clicks = re.search(r"GUIDE single_click=(\d+)ms",proof)
            transition = int(clicks[1]) if clicks else None
            valid = (events == ["event pointerdown BUTTON","绿色按钮"] and transition is not None)
        elif mode=="markask":
            valid = not events and "GUIDE preference expiry, no click" in proof.splitlines()
        elif mode=="markclear":
            valid = not events
        else:
            valid = events == ["changed"]
            if "changed" not in events:
                result = "未触发变更"
    else:
        limit = 16 if group=="noise" else 8
        count, done, stats, invalid = replay(events,limit)
        replace = mode in ("switchcut","switchgoal")
        append = mode in ("steer","steercross","steerlate")
        valid = (not invalid and (0<count<limit and not done if replace else done)
                 and stats==(append or replace))
        result = (f"转向统计前 {count} 件" if replace else
                  f"{count}/{limit}"+(" ＋ 统计" if stats else ""))
        if invalid:
            result += f" · 异常 {invalid}"
        if group=="noise":
            phone=re.search(r"INTERFERENCE picks before_phone=(\d+) after_mute=(\d+) voice=off",proof)
            valid = valid and phone and 0<=int(phone[1])<=int(phone[2])<limit
            if mode=="overheard":
                valid = valid and "CROSSTALK two voices" in proof
            if mode=="othermic":
                t=re.search(r"INPUT detected_mute=(\d+)ms", proof)
                mute = int(t[1]) if t else None
                valid = valid and mute is not None
        else:
            steering=re.search("STEER mode="+mode+r" initial=(\d+) new=(\d+) transition=(\d+)ms picks_before=(\d+)",proof)
            changed=steering and steering[1]!=steering[2]
            if changed:
                transition=int(steering[3])
            valid=valid and steering and changed==(mode!="switchkeep") and int(steering[4])<=count
            if mode in ("holdcut","holdkeep","holdempty","switchkeep","switchcut"):
                flag="false" if mode.endswith("keep") else "true"
                valid=valid and f"SUPERVISION verified={flag}" in proof.splitlines()
            if mode=="holdmark":
                valid=valid and "GUIDE paused inspection preserved task" in proof
            if mode=="hold":
                t=re.search(r"PAUSE elapsed=(\d+)ms", proof)
                pause=int(t[1]) if t else None
                valid=valid and pause is not None
    return dict(id=label,client="Doudive",mode=mode,group=group,scenario=scenario,
                outcome=result,transition_ms=transition,pause_ms=pause,mute_ms=mute,
                harness=bool(harness),verified=bool(valid),passed=bool(harness and valid),build=build)


def load_focus(directory:Path):
    manifest=json.loads((directory/"focus.json").read_text())
    records,seen=[],set()
    for e in manifest:
        label=e["id"]
        if not re.fullmatch(r"[a-zA-Z0-9-]+",label) or label in seen or not label.endswith("-"+e["mode"]):
            raise ValueError("duplicate or unknown id")
        seen.add(label)
        body=(directory/"events"/(label+".txt")).read_text()
        row=grade(label,e["mode"],body,e["build"])
        if row["harness"] and not row["verified"]:
            raise ValueError("event mismatch: "+label)
        row["stage"]=e["stage"]
        records.append(row)
    return records
