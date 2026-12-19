#!/usr/bin/env python3
"""Pack only public model capabilities and synthetic timing records.

Input is the whitelist emitted by --example catalog and --example multimodal
logs, never an API response dump. Manifest rows also retain requested options
when a failed API call has no usage or tier. No application or desktop logs.
"""
import argparse
import csv
import json
import re
from collections import Counter
from pathlib import Path

PUBLIC = re.compile(r"(?:doubao|deepseek|coze|glm|kimi|qwen|hitem|hyper)[a-z0-9.-]*")
MEASURES = ("first_action", "first_token", "total", "in", "out", "audio", "think")
STATUS = re.compile(r"HTTP (\d{3}) \(([a-zA-Z0-9._-]+)\)")


def yes(value):
    return {True: "yes", False: "no", None: ""}[value]


def labels(seq):
    if not all(re.fullmatch("[a-zA-Z0-9_./-]+", s) for s in seq):
        raise ValueError("unexpected capability label")
    return "+".join(sorted(seq))


def catalog(rows):
    result = {}
    for data in rows:
        key = data["id"]
        if not PUBLIC.fullmatch(key) or key in result:
            raise ValueError("unexpected public model name or duplicate")
        modes = data.get("modalities") or {}
        endpoints = data.get("api_supported") or {}
        result[key] = dict(model=key, domain=labels([data["domain"]]) if data.get("domain") else "",
                           inputs=labels(modes.get("input_modalities") or []),
                           outputs=labels(modes.get("output_modalities") or []),
                           tools=yes(data.get("function_calling")),
                           apis=labels([k for k, v in endpoints.items() if v is True]),
                           context=int(data["context_window"]) if data.get("context_window") else "",
                           reasoning=labels((data.get("effort") or {}).get("supported_levels") or []))
    return result


def parse_error(message):
    match = STATUS.search(message)
    if match:
        return "-".join(match.groups())
    if "超时" in message:
        return "timeout"
    if "response.incomplete (length)" in message:
        return "incomplete-length"
    return "other-error"


def samples(spec, lines, models):
    group, mode, repeats, tier, reasoning = (spec[k] for k in
                                              ("models", "format", "repeats", "tier", "reasoning"))
    if not (group and set(group) <= models.keys() and len(set(group)) == len(group)
            and tier in ("standard", "fast") and reasoning in ("default", "disabled")
            and mode in ("frame", "frame+wav", "video+wav", "embedded") and repeats >= 1):
        raise ValueError("invalid synthetic manifest")
    count, rows = Counter(), []
    for line in lines:
        fmt, color, model, verdict, rest = line.split(maxsplit=4)
        if (fmt != mode or model not in group or color != "蓝绿红"[count[model] % 3]
                or verdict not in ("PASS", "FAIL", "error")):
            raise ValueError("unexpected task or order")
        count[model] += 1
        row = dict(batch=labels([spec["batch"]]), parallel=len(group), trial=count[model],
                   model=model, format=mode, color=color, requested=tier, reasoning=reasoning)
        metrics, served = {}, ""
        if verdict == "error":
            verdict = parse_error(rest)
        else:
            prefix = rest.split(" Some(")[0].split(" None")[0]
            metrics = dict(re.findall(r"(\w+)=(\d+)(?:ms)?\b", prefix))
            if (not set(MEASURES) <= metrics.keys() or f"requested={tier} " not in rest
                    or f"reasoning={reasoning} " not in rest):
                raise ValueError("missing measurements or options")
            served = re.search(r"served=([a-z_-]+) ", prefix)[1]
            if verdict == "PASS" and (int(metrics["first_action"]) <= 0
                                      or mode != "frame" and int(metrics["audio"]) <= 0):
                raise ValueError("missing action or unverified audio")
        row.update(served=served, verdict=verdict)
        for k in MEASURES:
            row[k + ("_ms" if k in MEASURES[:3] else "_tokens")] = metrics.get(k, "")
        rows.append(row)
    if count != Counter({m: repeats for m in group}):
        raise ValueError("missing or extra request")
    return sorted(rows, key=lambda r: (r["trial"], r["model"]))


def write(path, rows):
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    models = catalog(map(json.loads, (args.directory / "visible-models.jsonl").read_text().splitlines()))
    runs, seen = [], set()
    for spec in json.loads(args.manifest.read_text()):
        name = spec["batch"]
        if not re.fullmatch(r"[a-z0-9-]+", name) or name in seen:
            raise ValueError("invalid batch")
        seen.add(name)
        lines = (args.directory / (name + ".log")).read_text().splitlines()
        runs.extend(samples(spec, lines, models))
    write(args.output / "ark-capabilities.csv", list(models.values()))
    write(args.output / "ark-actions.csv", runs)
    print(len(models), "models,", len(runs), "requests,", Counter(r["verdict"] for r in runs))


if __name__ == "__main__":
    main()
