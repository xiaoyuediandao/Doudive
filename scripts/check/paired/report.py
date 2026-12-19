#!/usr/bin/env python3
"""Write a fully local comparison. Never fetch app data or invent missing times."""
from pathlib import Path
from provenance import ordered
import date_review
import csv
import hashlib
import json
import re
from statistics import median

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2] / "docs/benchmarks/v2"


def read(file):
    return json.loads(file.read_text())


def voice_report(folder):
    source=folder/"metrics.json"
    if not source.is_file():
        return ""
    groups=read(source)
    # The caller may retain previous failures in the same artifact.
    # Choose the newest whole voice suite, never individual fastest events.
    sessions=next((v for v in reversed(list(groups.values()))
                  if any(t["check"]=="burst" for t in v)),[])
    if not sessions:
        return ""
    burst=next(t for t in sessions if t["check"]=="burst")
    samples=burst.get("voice", [])
    data=[t["ms"] for t in samples if t["correct"]]
    flows=[f for t in sessions for f in t.get("streams",[]) if f["pcm"]]
    if not flows or not data:
        return ""
    stages = ""
    if all(len(burst.get(key, [])) == len(samples) for key in
           ("last_voice_to_ready_ms", "endpoint_tail_ms", "local_turn_ms")):
        stages = (f'从末尾语音到工具就绪的中位数为 {median(burst["last_voice_to_ready_ms"]):g} 毫秒，'
                  f'包含本地断句等待，断句等待中位数为 {median(burst["endpoint_tail_ms"]):g} 毫秒。'
                  f'本地执行用时中位数为 {median(burst["local_turn_ms"]):g} 毫秒。这些计时点不同，不能直接相加。')
    peak=median(f["max_queue_us"] for f in flows)/1000
    maximum=max(f["max_queue_us"] for f in flows)/1000
    return (f'连续指令 {len(samples)} 次，正确 {len(data)} 次。正确动作的耗时中位数为 {median(data)/1000:.2f} 秒。{stages}'
            f'该组 {len(flows)} 个语音连接写出 {sum(f["pcm"] for f in flows):,} 个音频包。每个连接取一次最慢的本地排队及写出时间，这些峰值的中位数为 {peak:.2f} 毫秒，最大值为 {maximum:.2f} 毫秒。'
            '计时到客户端写出为止，不包含公网往返和推理时间。')


def checks(folder):
    """Select the last complete group of each type. All timings are from
    that group, including failed attempts. Never splice together retests."""
    if not (folder / "metrics.json").exists():
        return {}
    groups=list(read(folder / "metrics.json").values())
    def group(name):
        return next((batch for batch in reversed(groups)
                     if any(t["check"]==name for t in batch)), [])
    app, word, voice = group("ui"),group("wordlong"),group("burst")
    if not app:
        return {}
    batch=[]
    for label, series in [("桌面与内核",app),("Word",word),("语音与干扰",voice), ("操作次数限制", group("kernelcap"))]:
        failures = [s["check"] for s in series if not s["passed"]]
        if series:
            batch.append([label,len(series)-len(failures),len(series),failures])
    programs=[]
    repeats=[b for b in groups if not any(t["check"]=="ui" for t in b)
             and any(t["check"]=="kernellive" for t in b)]
    for number, batch_rows in enumerate([app]+repeats):
        for r in batch_rows:
            if r["check"]=="kernellive" and r.get("model")=="live" and "events" in r:
                sample = {k:r[k] for k in ("passed","idle_ms","events","calls","plans")}
                sample.update(recheck=number > 0, reason=r.get("reason", ""))
                programs.append(sample)
    article=next((r.get("article") for r in app if r["check"]=="safariresearch" and r["passed"]),None)
    long_doc=next((r for r in word if r["check"]=="wordlong" and r["passed"] and r.get("word_verified_paragraphs")),None)
    info=[]
    repeat=[r for b in groups if b and all(r["check"]=="kernelprobe" for r in b) for r in b]
    if repeat:
        info.append(["四步计划复测",f'首轮有一次点击后未观察到后续控件。相同程序单独复测 {len(repeat)} 次，通过 {sum(r["passed"] for r in repeat)} 次。保留首轮成绩。'])
    speech = [t for b in groups if len(b)==1 and b[0]["check"]=="pathsplit" for t in b]
    if speech:
        info.append(["语音开头缺失复测",f'这项故障注入模拟一句话的开头丢失。单独复测 {len(speech)} 次，通过 {sum(t["passed"] for t in speech)} 次。保留首轮成绩。'])
    if article:
        info.append(["Safari 官网浏览",f'{article["elapsed_ms"]/1000:.2f} 秒到达原始公告并核对 {article["visible_chars"]:,} 个可见字符。'])
    if long_doc:
        info.append(["Word 长文档",f'开始编辑后 {long_doc["word_opened_ms"]/1000:.2f} 秒打开修订稿，核对 {long_doc["word_verified_paragraphs"]} 段及文档内文件。'])
    return dict(batch=batch,programs=programs,info=info)


def pack(folder):
    raw = folder / "draw.json"
    manifest, build = read(raw), read(folder / "build.json")
    results = read(folder / "results.json")
    if (build["signed_executable"] != results["executable"]
            or hashlib.sha256(raw.read_bytes()).hexdigest() != results["draw"]
            or not ordered(folder,build,manifest)):
        raise ValueError("Unsealed comparison")
    review = date_review.apply(folder, results, manifest)
    notes = read(folder / "notes.json") if (folder / "notes.json").exists() else {}
    prefix = "" if folder == ROOT else folder.name + "/"
    for pair, task in zip(results["pairs"], manifest["cases"], strict=True):
        key = pair["id"]
        if task["id"] != key or not re.fullmatch("[a-z0-9_-]+", key):
            raise ValueError("Task mismatch")
        pair["task"] = {k: task[k] for k in ("name", "title", "prompt", "rule", "first")}
        for who in "ds":
            shot = folder / "views" / (key + who + ".png")
            if not shot.is_file():
                raise ValueError(f"Missing local view {shot}")
            info = pair[who]
            if info["passed"] != (info["verified_ms"] is not None):
                raise ValueError("Outcome has no matching timestamp")
            info["view"] = str(shot.relative_to(ROOT))
            info["note"] = notes.get(key+who, "")
    return dict(build=build, review=review, checks=checks(folder), voice=voice_report(folder), draw=manifest["generated_utc"], deadline=manifest["timeout_s"],
                prefix=prefix, detail=bool(prefix and (folder/'README.md').is_file()), reference=results["reference_version"], cases=results["pairs"])


if __name__ == "__main__":
    folders = [ROOT] + sorted(p.parent for p in ROOT.glob("*/results.json"))
    runs = sorted(map(pack, folders), key=lambda r: r["draw"], reverse=True)
    data = json.dumps(runs, ensure_ascii=False, separators=(",", ":")).replace("<", "\\u003c")
    template = (HERE / "report.html").read_text()
    if template.count("/*RESULTS*/[]") != 1:
        raise ValueError("Missing data hook")
    html = template.replace("/*RESULTS*/[]", data)
    probes = ROOT / "transport/pairs.csv"
    pairs = {}
    if probes.exists():
        for row in csv.DictReader(probes.read_text().splitlines()):
            value = pairs.setdefault(int(row["pair"]), {})
            if row["arm"] in value:
                raise ValueError("Repeated probe")
            value[row["arm"]] = int(row["from_start_us"]) / 1000
            if row["arm"] == "frame":
                value["jpeg"] = int(row["jpeg_bytes"])
    points = [[record["control"], record["frame"], record["jpeg"]]
              for _, record in sorted(pairs.items())]
    html = html.replace("/*WSS*/[]", json.dumps(points))
    (ROOT / "index.html").write_text(html)
    print("Built", len(runs), "round(s)", sum(len(r["cases"]) for r in runs), "pairs")

