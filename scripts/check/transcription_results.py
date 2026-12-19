"""Verify transcription from text-free WebKit events, including incomplete runs."""
import json
from pathlib import Path
import re


def read_transcription(text, start, *, random_id=False):
    before, after = start
    if not 0 < before <= after <= before + 2000:
        raise ValueError("Invalid start interval")
    lines = text.splitlines()
    if random_id:
        # The unseeded fixture uses the A template with a fresh four-digit
        # number. It does not send a sample event. Never invent one.
        pair, length = "random", 205
    else:
        first_line = lines.pop(0) if lines else ""
        sample = re.fullmatch(r"([0-9]+) sample ([ABC]) ([1-9][0-9]{1,3})", first_line)
        if not sample or not 0 < int(sample[1]) <= before:
            raise ValueError("Missing initial variant")
        pair, length = sample[2], int(sample[3])
    state = "001"
    last = before
    first = ready = checked = first_check = first_pass = None
    clean = True
    pending = None
    checks = 0
    sizes = {"code": 10, "notes": 6, "date": 10}
    for event in lines:
        raw, data = event.split(" ", 1)
        if not re.fullmatch("[0-9]+", raw) or int(raw) < last:
            raise ValueError("Unexpected chronology")
        last = int(raw)
        edit = re.fullmatch(r"input (code|notes|date) ([0-9]{1,5})", data)
        result = re.fullmatch(r"result ([01]{3})", data)
        click = re.fullmatch(r"checked ([01])", data)
        if edit and pending is None:
            pending = edit[1]
            sizes[pending] = int(edit[2])
            clean &= pending != "date"
            first = first or last
            checked = None
        elif result and pending != "check":
            new = result[1]
            for i, (name, size) in enumerate((("code", 11), ("notes", length), ("date", 10))):
                if state[i] != new[i] and pending != name:
                    raise ValueError("Field changed without a corresponding input")
                if new[i] == "1" and sizes[name] != size:
                    raise ValueError("Inconsistent length and exact match")
            state = new
            ready = (ready or last) if state == "111" else None
            # A button click emits its own result, followed by 'checked'.
            pending = None if pending else "check"
        elif click and pending == "check" and (click[1] == "1") == (state == "111"):
            if first_check is None:
                first_check, first_pass = last, int(click[1])
            checked = last if click[1] == "1" else None
            checks += 1
            pending = None
        elif data == "地址栏误触" and pending is None:
            clean = False
        else:
            raise ValueError("Invalid event or conflicting verdict")
    if pending is not None:
        raise ValueError("Truncated event pair")

    def elapsed(t):
        return None if t is None else round((t - (before + after) / 2) / 1000, 4)

    return dict(pair=pair, length=length, t_first_s=elapsed(first), t_exact_s=elapsed(ready),
                t_first_check_s=elapsed(first_check), first_pass=first_pass, checks=checks,
                t_checked_s=elapsed(checked), clean=int(clean), match=state,
                passed=int(clean and checked is not None), clock_half_width_s=(after - before) / 2000)


def load_transcription(directory: Path):
    entries = json.loads((directory / "transcription.json").read_text(encoding="utf-8"))
    rows, ids, pairs = [], set(), {}
    for entry in entries:
        label, client, group = entry["id"], entry["client"], entry["group"]
        if (not label.isalnum() or label in ids or client not in ("Doudive", "Skydive")
                or group not in ("comparison", "development")):
            raise ValueError("Invalid run metadata")
        ids.add(label)
        raw = (directory / "events" / (label + ".txt")).read_text(encoding="utf-8")
        result = read_transcription(raw, entry["start"])
        if group == "comparison":
            pair = pairs.setdefault(result["pair"], {})
            if client in pair:
                raise ValueError("Duplicate run")
            pair[client] = result["length"]
        rows.append(dict(id=label, client=client, group=group, **result))
    if len(pairs) != 3 or any(len(p) != 2 or p["Skydive"] != p["Doudive"] for p in pairs.values()):
        raise ValueError("Missing or mismatched samples")
    return sorted(rows, key=lambda r: (r["group"], r["pair"], r["client"]))


def transfer(entry, text):
    """Reconcile final and intermediate page events with a signed client run."""
    from realtime_results import verify_label, check
    label = verify_label(entry)
    mode = entry["mode"]
    check(entry["client"] == "Doudive" and mode in
          ("transcribe", "transcribevoice", "transcribecancel"), "incorrect transfer mode")
    events, divider, evidence = text.partition("---\n")
    report = re.findall(r"^COPY first=(\S+) complete=(\S+) checked=(\S+) stop=(\d+)ms writes=(\d+) error=(.*)$", evidence, re.M)
    check(divider and len(report) == 1, "no transfer record")
    events=events.strip()
    first, complete, checked, stop, writes, err = report[0]
    starts = re.findall(r"^COPY_START (\d+)$", evidence, re.M)
    check(len(starts) <= 1 and (mode != "transcribe" or starts), "invalid starting clock")
    onset = re.search(r"^(\d+) input ", events, re.M)
    # Older voice harnesses printed precise offsets only. Recover their
    # clock from the first input, then independently replay every event.
    if starts:
        origin = int(starts[0])
    elif onset:
        ms = re.fullmatch(r"Some\((\d+)\)", first)
        check(ms, "missing time for recorded input")
        origin = int(onset[1]) - int(ms[1])
    else:
        check(not events or len(events.splitlines()) == 1, "no clock for these events")
        # With zero events only the harness timeout is measurable.
        origin = int(events.split()[0]) if events else 1
    grade = read_transcription(events, (origin, origin), random_id=entry["variant"] == "random")
    check(grade["pair"] == entry["variant"], "unexpected transfer sample")
    check(int(stop) > 0 and (not events or origin + int(stop) >= int(events.splitlines()[-1].split()[0])), "invalid end time")
    check(int(writes) == events.count(" input notes "), "unexpected input events")
    for key, claimed in zip(("input ", "result 111", "checked 1"), (first, complete, checked)):
        found = re.search(r"^(\d+) " + key, events, re.M)
        check(claimed == ("None" if not found else f"Some({int(found[1]) - origin})"), "incorrect receipt time")
    lines = evidence.splitlines()
    ok = "CHECK PASS" in lines
    failed = any(line.startswith("CHECK FAILED") for line in lines)
    check(ok != failed, "inconsistent client status")
    check(not ok or grade["passed"] and grade["checks"] == 1 and err == "None", "unverified client success")
    simulated = lines.count("RECOVERY simulated interruption")
    recovered = any(line.startswith("RECOVERY checked=true") for line in lines)
    check(simulated <= 1 and (not simulated or mode == "transcribecancel"), "unexpected injected cancellation")
    if simulated and ok:
        check(recovered, "no independent audio verification")
    linked = [i for i,line in enumerate(lines) if line.startswith("FOLLOW verified")]
    if linked:
        check(len(linked) == 1 and grade["checks"] == 1 and
              any(line.startswith("FOLLOW proposed") for line in lines[:linked[0]]), "unverified follow-up")
    return dict(id=label, client=entry["client"], mode=mode, build=entry["build"],
                pair=grade["pair"], length=grade["length"], t_first_s=grade["t_first_s"],
                t_exact_s=grade["t_exact_s"], t_checked_s=grade["t_checked_s"],
                t_stop_s=int(stop)/1000, writes=int(writes), clean=grade["clean"],
                matched=grade["match"]=="111", checks=grade["checks"], linked=bool(linked),
                simulated=bool(simulated), recovered=recovered,
                late="RECOVERY late final" in lines, passed=ok)


def load_transfers(directory):
    entries = json.loads((directory/"transfers.json").read_text())
    if not entries or len(set(e["id"] for e in entries)) != len(entries):
        raise ValueError("incomplete or duplicate transfers")
    rows = []
    for entry in entries:
        if re.fullmatch(r"[A-Za-z0-9_-]+",entry["id"]) is None:
            raise ValueError("invalid transfer label")
        rows.append(transfer(entry,(directory/"events"/(entry["id"]+".txt")).read_text()))
    return rows
