"""Validate public synthetic speech traces without retaining the media.

The timing stream is independent of the rendered page's input events.
Use the same task generator and strict all-or-nothing scorer as the original
benchmark. Nothing here is linked into the application.
"""
import json
import re

from venue_results import grade

BIT = r"(?:true|false)"
CHECK = re.compile(rf"FORECAST check goal=({BIT}) grid=({BIT}) age=(\d+)(?: early=({BIT}))?")
ADOPT = re.compile(rf"FORECAST adopted ms=(\d+)(?: early=({BIT}))?")
REPLY = re.compile(rf"FORECAST received ms=(\d+) empty=({BIT}) parsed=({BIT})")
AUDIO = re.compile(rf"COVERAGE samples_ms=(\d+) chars=(\d+) agreement=({BIT}) same=({BIT}) restricted=({BIT})")
PACKETS = re.compile(r"STREAM pcm=(\d+) video=(\d+) expired=(\d+) queue_us=(\d+) gap_us=(\d+)")


def analyze(item, log):
    voice = item["mode"] in ("venuevoice", "catalogvoice")
    if not voice and item["mode"] != "catalog":
        raise ValueError("invalid speech benchmark")
    events, sep, raw = log.partition("\n---\n")
    if not sep or (item["half"] and item["mode"] != "venuevoice"):
        raise ValueError("invalid task or proof")
    result = grade(item, events)
    prepared, early, accepted, state = 0, False, False, ""
    net_ms = age = latency = gap = queue = None
    simulated = endpoint = checked = received = False
    packets = video = dropped = 0
    reviewed = agreement = None
    controls = []
    for line in raw.splitlines():
        if line in ("FORECAST started", "FORECAST started early=true", "FORECAST started early=false"):
            if not voice or state not in ("", "started") or prepared >= 2:
                raise ValueError("duplicate preparation")
            early = line.endswith("=true")
            if early and (endpoint or prepared):
                raise ValueError("invalid early claim")
            prepared += 1
            state = "started"
        elif (m := CHECK.fullmatch(line)) and state == "started":
            if early != (m[4] == "true"):
                raise ValueError("preparation changed")
            checked = m[1] == m[2] == "true"
            state = "match" if checked else "stale"
        elif line == "FORECAST discarded" and state in ("started", "stale", "match"):
            state = "discarded"
        elif (m := REPLY.fullmatch(line)) and state == "match" and not received:
            received = True
            net_ms = int(m[1])
            accepted = m[2] == "false" and m[3] == "true"
        elif (m := ADOPT.fullmatch(line)) and state == "match":
            age = int(m[1])
            if (early != (m[2] == "true") or not endpoint or not checked
                    or (received or early) and not accepted
                    or age > (12000 if early else 2100)
                    or (net_ms is not None and age + 2 < net_ms)):
                raise ValueError("adoption without matching conditions")
            state = "adopted"
        elif line == "FORECAST fallback" and state == "match":
            state = "fallback"
        elif line == "COVERAGE simulated half" and item["half"] and not simulated:
            simulated = True
        elif (m := AUDIO.fullmatch(line)) and reviewed is None:
            # Exact transcript equality and the restrictive complementary
            # suffix check are different facts. Report both.
            agreement = m[3] == "true"
            reviewed = m[4] == "false" and m[5] == "true"
        elif re.fullmatch(r"(?:RANK resolved|CONTINUATION exact_fields=\d+|RECEIPT verified) step=\d+", line):
            controls.append(line.split()[0])
        elif line.startswith("endpoint tail_ms=") and re.fullmatch(
                rf"endpoint tail_ms=(?:Some\(\d+\)|None) queue_ms=\d+ fast={BIT} open={BIT} caption_chars=\d+", line):
            endpoint = True
        elif (m := re.fullmatch(r"CONTROL admitted at_us=(\d+)", line)) and latency is None:
            latency = int(m[1]) // 1000 - item["start"]
        elif (m := PACKETS.fullmatch(line)):
            packets += int(m[1])
            video += int(m[2])
            dropped += int(m[3])
            queue = max(queue or 0, int(m[4]))
            gap = max(gap or 0, int(m[5]))
        else:
            raise ValueError(f"unexpected timing proof for {item['id']}")
    if voice and result["t_first_s"] is not None:
        if not endpoint or latency is None or not 0 <= latency <= round(result["t_first_s"]*1000):
            raise ValueError("input without a completed and admitted instruction")
    recovered = not item["half"] or (simulated and reviewed is True and state != "adopted"
                                     and controls == ["RANK", "CONTINUATION", "RECEIPT"])
    return {**{k: result[k] for k in ("id", "client", "stage", "mode", "seed", "target", "first_down",
                                      "t_first_s", "t_open_s", "t_preview_s", "t_end_s", "selected",
                                      "copied", "protected", "held")},
            "group": item["group"], "half": item["half"], "reviewed": reviewed, "same_transcript": agreement,
            "prepared": prepared, "early": early, "forecast": state, "reply_ms": net_ms,
            "age_ms": age, "admit_ms": latency, "pcm": packets, "video": video, "dropped": dropped,
            "max_queue_us": queue, "max_gap_us": gap,
            "passed": bool(result["passed"] and recovered), "build": item["sha256"]}


def load_speech(directory):
    rows = []
    ids = set()
    for item in json.loads((directory / "speech.json").read_text()):
        key = item["id"]
        if key in ids or not re.fullmatch(r"[-a-zA-Z0-9]+", key):
            raise ValueError("duplicate or invalid recording")
        if (not re.fullmatch("[a-f0-9]{64}", item["sha256"]) or not isinstance(item["clean"], bool)
                or not isinstance(item["half"], bool) or item["group"] not in
                ("before", "during", "extra", "fault", "inventory", "other")):
            raise ValueError("invalid metadata")
        ids.add(key)
        rows.append(analyze(item, (directory / "events" / (key + ".txt")).read_text()))
    before, during = ([r["seed"] for r in rows if r["group"] == mode] for mode in ("before", "during"))
    if sorted(before) != sorted(during) or len(set(before)) != len(before):
        raise ValueError("mismatched paired speech runs")
    return rows
