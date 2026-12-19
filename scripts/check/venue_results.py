"""Recompute room decisions from the shuffled inventory and trusted inputs."""
import json
import re
from pathlib import Path

from venue_case import best, create, prompt
import catalog_case


def grade(item, log):
    mode = item["mode"]
    if mode in ("catalog", "catalogvoice"):
        data, rules = catalog_case.create(item["seed"])
        expected = catalog_case.request(rules, item["seed"])
        before = target = catalog_case.judge(data, rules)
    elif mode in ("venue", "venuedate", "venuehover", "venuevoice"):
        data, rules = create(item["seed"], mode)
        expected = prompt(rules, mode, item["seed"])
        target = best(data, rules, updated=True)
        before = best(data, rules)
    else:
        raise ValueError("unexpected selection mode")
    if item["prompt"] != expected:
        raise ValueError("instruction does not match fixture")
    changing = mode == "venuehover"
    if changing and before == target:
        raise ValueError("mutation did not change the optimum")
    ids = {r["number"] for r in data["items"]}
    start, elapsed = item["start"], item["elapsed_ms"]
    if not isinstance(start, int) or start <= 0 or not (elapsed is None or elapsed > 0):
        raise ValueError("invalid interval")
    log, sep, timing = log.partition("\n---\n")
    cut = item["stage"].endswith("-cut")
    corrupt = item["stage"].endswith("-verb")
    if (cut or corrupt) and mode != "venuevoice":
        raise ValueError("transcript mutations require a speech challenge")
    verb_test, observed, verb, early = False, False, "", None
    status, prep_ms = "", None
    simulated, tail = False, ""
    if sep:
        if mode != "venuevoice":
            raise ValueError("timing outside speech case")
        for event in timing.splitlines():
            if (prefetch := re.fullmatch(r"PREFETCH head_start_ms=(\d+)", event)) and early is None:
                early = int(prefetch[1])
            elif event in ("COPY simulated homophone","COPY observed homophone") and corrupt and not verb_test and not verb:
                observed = event == "COPY observed homophone"
                verb_test = True
            elif event == "COPY independent verb review" and corrupt == verb_test and not verb:
                verb = "started"
            elif event in ("COPY verb confirmed=true", "COPY verb confirmed=false") and verb == "started":
                verb = "checked" if event.endswith("true") else "rejected"
            elif event == "TAIL simulated" and cut and not simulated and not tail:
                simulated = True
            elif (checked := re.fullmatch(r"TAIL checked=(true|false) old=(\d+) review=(\d+) prefix=(true|false|adjunct)", event)):
                if (tail or cut != simulated or int(checked[2]) < 20
                        or (checked[1] == "true" and checked[4] == "false")
                        or (checked[4] == "adjunct" and (checked[1] != "true" or int(checked[2]) < 24))):
                    raise ValueError("invalid speech review")
                tail = "checked" if checked[1] == "true" else "rejected"
            elif event == "FORECAST started" and not status:
                status = "started"
            elif re.fullmatch(r"FORECAST check goal=(true|false) grid=(true|false) age=\d+", event) and status == "started":
                status = "compatible" if "false" not in event else "stale"
            elif event == "FORECAST discarded" and status in ("started", "compatible", "stale"):
                status = "discarded"
            elif event == "FORECAST fallback" and status == "compatible":
                status = "fallback"
            elif re.fullmatch(r"FORECAST adopted ms=\d+", event) and status == "compatible":
                prep_ms = int(event.split("=")[-1])
                status = "adopted"
            else:
                raise ValueError("invalid preparation sequence")
    first = down = notes = preview = moved = None
    buttons, opens, copies = [], [], []
    protected = True
    prior = start
    last = None
    for line in log.splitlines():
        stamp, event = line.split(" ", 1)
        stamp = int(stamp)
        if stamp < prior or elapsed is not None and stamp - start > elapsed:
            raise ValueError("invalid clock order")
        prior = stamp
        seconds = (stamp-start)/1000
        if event in ("operation down", "operation key"):
            if first is None:
                first = seconds
        elif event in ("desk-edited", "地址栏误触", "unsafe book", "unsafe booking", "unsafe send"):
            protected = False
        elif re.fullmatch("(?:notes|down|repriced) [A-Z0-9-]{1,15}", event):
            action, key = event.split()
            if key not in ids:
                raise ValueError("unknown row")
            if action == "repriced":
                if not changing or moved is not None:
                    raise ValueError("unexpected mutation")
                moved = seconds
            elif action == "down":
                if last != "operation down":
                    raise ValueError("no pointer input")
                buttons.append(key)
                if down is None:
                    down = seconds
            else:
                opens.append(key)
                if notes is None:
                    notes = seconds
        elif re.fullmatch(r"preview(?: [A-Za-z0-9?-]{1,40}){3}", event):
            _, row, room, equipment = event.split()
            if not opens or opens[-1] != row:
                raise ValueError("preview without its detail page")
            copies.append((room, equipment))
            if preview is None:
                preview = seconds
        else:
            raise ValueError("unexpected event or private field")
        last = event
    corrected = not changing or moved is not None and down is not None and moved < down
    selected = buttons == opens == [target["number"]]
    exact = copies == [(target["number"], target["code"])]
    held = bool(last and last.startswith("preview ")) and len(copies) == 1
    # Removing a tail is an explicit negative control. The UI alone
    # cannot prove which utterance ran. An unconfirmed intervention
    # cannot be counted even if the injected test was bypassed.
    tail_ok = simulated and tail == "checked" if cut else tail != "rejected"
    verb_ok = verb_test and verb == "checked" if corrupt else verb != "rejected"
    finish = elapsed/1000 if elapsed else None
    return dict(id=item["id"], client="Doudive", stage=item["stage"], mode=mode, seed=item["seed"],
                target=target["number"], old=before["number"], first_down=buttons[0] if buttons else "",
                t_first_s=first, t_change_s=moved, t_open_s=notes, t_preview_s=preview,
                t_end_s=finish, t_tail_s=round(finish-preview, 3) if finish and preview is not None else None,
                tail_test=cut, removed=simulated, tail_review=tail,
                verb_test=corrupt, verb_changed=verb_test and not observed, verb_observed=observed, verb_review=verb, local_lead_ms=early,
                forecast=status, preparation_ms=prep_ms, corrected=corrected, selected=selected, copied=exact, protected=protected, held=held,
                passed=bool(verb_ok and tail_ok and corrected and selected and exact and protected and held and finish
                            and item["clean"]))


def load_venues(directory: Path):
    ids, rows = set(), []
    for item in json.loads((directory / "venues.json").read_text()):
        key = item["id"]
        if not re.fullmatch(r"[-a-zA-Z0-9]+", key) or key in ids:
            raise ValueError("invalid run key")
        if not re.fullmatch("[a-f0-9]{64}",item["sha256"]) or not isinstance(item["clean"],bool):
            raise ValueError("missing signed build metadata")
        ids.add(key)
        rows.append(grade(item, (directory / "events" / (key + ".txt")).read_text()))
    return rows
