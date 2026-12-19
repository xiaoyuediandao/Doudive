"""Recompute the same-host report from sanitized timing evidence only.

Run with python3 -B scripts/check/benchmark_summary.py
Use --check to verify the CSV and offline HTML report against the original page events.
No application credentials, live UI, or network are used.
"""
from argparse import ArgumentParser
import csv
from io import StringIO
import json
from pathlib import Path
import statistics
import re
from collections import Counter

from formbench_results import read_run, sanitize
from handover_results import load_handover
from release_results import load_catalog
from venue_results import load_venues
from speech_results import load_speech
from picker_results import load_pickers
from control_results import replay as replay_controls
from safari_results import summarize as safari_input
from reorder_results import load_reorder
from transcription_results import load_transcription, load_transfers
from dispatch_results import load_dispatch
from decision_results import load_decisions
from guide_results import load_guides
from handbook_results import load_handbooks
from focus_results import load_focus
from realtime_results import load_paths, load_handoffs, load_media
from phase_times import summarize

ROOT = Path(__file__).resolve().parents[2] / "docs/benchmarks"
TASKS = {
    "bench5": "五轮 · 指令附资料",
    "paper5": "五轮 · 仅看页面",
    "bench1": "差旅报销",
    "bench2": "采购协同",
    "bench3": "合同变更",
    "bench4": "物流清关",
    "bench6": "医疗登记",
    "paper3": "合同变更 · 仅看页面",
}


def middle(bounds):
    return None if bounds is None else round(sum(bounds) / 2000, 4)


def load_runs(directory):
    manifest = json.loads((directory / "runs.json").read_text(encoding="utf-8"))
    # Four early runs logged exact field counts but only displayed the
    # weighted score. Keep their source and 10ms resolution explicit.
    cards = directory / "cards" / "transcribed.json"
    manual = json.loads(cards.read_text(encoding="utf-8")) if cards.exists() else {}
    rows = []
    keys = set()
    for info in manifest:
        label = info["id"]
        if not label.replace("-", "").isalnum() or label in keys:
            raise ValueError(f"Invalid run name {label}")
        keys.add(label)
        data = (directory / "events" / (label + ".txt")).read_text(encoding="utf-8")
        if "\n".join(sanitize(data)) + "\n" != data:
            raise ValueError(f"Unexpected raw data in {label}")
        result = read_run(data, *info["start"])
        if result["exact"] is None or result["first_ms"] is None:
            raise ValueError(f"Missing events in {label}")
        row = dict(id=label, task=info["task"], client=info["client"], group=info["group"],
                   total=result["total"], first_exact=result["exact"], final_exact=result["final_exact"],
                   t_first_s=middle(result["first_ms"]), t_grade_s=middle(result["result_ms"]),
                   t_final_s=middle(result["final_result_ms"]), t_verified_s=middle(result["verified_ms"]),
                   t_last_event_s=middle(result["last_action_ms"]),
                   clock_half_width_s=(info["start"][1]-info["start"][0])/2000,
                   pointer_down=result["recorded_events"]["pointerdown"],
                   first_pass=int(result["passed"]), final_pass=int(result["final_passed"]))
        for i in [10, 20, 30, 40, 50]:
            row[f"t_{i}_s"] = middle(result["first_at_least_ms"].get(str(i)))
        initial = result["scorecard"] or {}
        final = result["final_scorecard"] or {}
        row["score_source"] = "events" if initial else ""
        if label in manual:
            if (initial or not result["result_ms"] or result["exact"] != manual[label]["exact"]
                    or result["exact"] != result["final_exact"]
                    or not (cards.parent / (label + ".png")).is_file()):
                raise ValueError(f"Unexpected manual score for {label}")
            initial = final = manual[label]
            row["score_source"] = "screen"
        row["initial_score"] = initial.get("score")
        row["final_score"] = final.get("score")
        for field in ["ms", "clicks", "miss", "invalid", "shown", "handled"]:
            row["page_" + field] = initial.get(field)
        state = info.get("client_end")
        elapsed = info.get("checked_ms")
        if state not in (None, "ended", "stopped", "reply") or ((state is None) != (elapsed is None)):
            raise ValueError(f"Invalid client state for {label}")
        if elapsed is not None and (type(elapsed) is not int or elapsed < 0):
            raise ValueError(f"Invalid client time for {label}")
        row["review_window_s"] = info.get("review_window_s")
        row["client_end"] = state
        row["t_check_s"] = elapsed / 1000 if elapsed is not None else None
        row["canvas"] = info.get("canvas", "desktop" if info["client"] == "Skydive" else "window")
        row["reviewed_reset"] = int(info.get("reviewed_reset", False))
        row["build_sha256"] = info.get("build_sha256", "")
        if row["group"] == "retest" and (
            row["client"] != "Doudive"
            or not re.fullmatch("[0-9a-f]{64}", row["build_sha256"])
        ):
            raise ValueError(f"Invalid retest build for {label}")
        if row["canvas"] not in ("desktop", "window") or row["reviewed_reset"] not in (0, 1):
            raise ValueError(f"Invalid review for {label}")
        rows.append(row)
    if not manual.keys() <= keys:
        raise ValueError("Scorecard without matching run")
    retest = [r for r in rows if r["group"] == "retest"]
    if retest:
        validation = Counter(r["task"] for r in retest)
        original = Counter(r["task"] for r in rows if r["group"] == "comparison" and r["client"] == "Doudive")
        if validation != original or len({r["build_sha256"] for r in retest}) != 1:
            raise ValueError("Retest needs one build and the full original task mix")
    return rows


def render_csv(rows):
    buffer = StringIO()
    writer = csv.DictWriter(buffer, fieldnames=rows[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    return buffer.getvalue()


def load_timings(directory, rows):
    timings = json.loads((directory / "timings.json").read_text(encoding="utf-8"))
    if set(timings) != {r["id"] for r in rows if r["client"] == "Doudive"}:
        raise ValueError("Unexpected run in timings")
    return [summarize(r, timings[r["id"]]) for r in rows if r["client"] == "Doudive"]


def render_report(rows, handover, reorder, transcription, dispatch, timings, decisions, guides, handbooks, focus, paths, handoffs, media, catalog, venues, transfers, speech, controls, safari):
    template = Path(__file__).with_name("benchmark_report.html").read_text(encoding="utf-8")
    data = json.dumps(dict(runs=rows, tasks=TASKS, handover=handover, reorder=reorder,
                             transcription=transcription, dispatch=dispatch, timings=timings,
                             decisions=decisions, guides=guides, handbooks=handbooks, focus=focus,
                             paths=paths, handoffs=handoffs, media=media, catalog=catalog,venues=venues,transfers=transfers,speech=speech,controls=controls,safari=safari),
                      ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    if template.count("REPORT_DATA") != 1:
        raise ValueError("Invalid report template")
    return template.replace("REPORT_DATA", data.replace("<", r"\u003c"))


def med(group, key):
    data = [r[key] for r in group if r[key] is not None]
    return f"{statistics.median(data):.3f}" if data else "—"


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--dir", type=Path, default=ROOT)
    args = parser.parse_args()
    rows = load_runs(args.dir)
    handover = load_handover(args.dir)
    catalog = load_catalog(args.dir)
    venues = load_venues(args.dir)
    speech = load_speech(args.dir)
    pickers = load_pickers(args.dir)
    controls = list(replay_controls(json.loads((args.dir / "controls.json").read_text())))
    safari = [safari_input(m) for m in json.loads((args.dir / "safari-input.json").read_text())]
    reorder = load_reorder(args.dir)
    transcription = load_transcription(args.dir)
    transfers = load_transfers(args.dir)
    dispatch = load_dispatch(args.dir)
    decisions = load_decisions(args.dir)
    guides = load_guides(args.dir)
    handbooks = load_handbooks(args.dir)
    focus = load_focus(args.dir)
    paths = load_paths(args.dir)
    handoffs = load_handoffs(args.dir)
    media = load_media(args.dir)
    timings = load_timings(args.dir, rows)
    for name, content in (("summary.csv", render_csv(rows)), ("handover.csv", render_csv(handover)),
                          ("reorder.csv", render_csv(reorder)), ("timings.csv", render_csv(timings)),
                          ("transfers.csv", render_csv(transfers)), ("transcription.csv", render_csv(transcription)), ("dispatch.csv", render_csv(dispatch)),
                          ("decisions.csv", render_csv(decisions)), ("guides.csv", render_csv(guides)),
                          ("handbooks.csv", render_csv(handbooks)), ("focus.csv", render_csv(focus)),
                          ("navigation.csv", render_csv(paths)), ("handoffs.csv", render_csv(handoffs)), ("media.csv", render_csv(media)),
                          ("controls.csv", render_csv(controls)), ("safari-input.csv", render_csv(safari)),
                          ("pickers.csv", render_csv(pickers)), ("catalog.csv", render_csv(catalog)), ("venues.csv",render_csv(venues)), ("speech.csv",render_csv(speech)),
                          ("index.html", render_report(rows, handover, reorder, transcription, dispatch, timings, decisions, guides, handbooks, focus, paths, handoffs, media, catalog, venues, transfers, speech, controls, safari))):
        path = args.dir / name
        if args.check:
            if path.read_bytes() != content.encode():
                raise SystemExit(name + " out of date")
        else:
            path.write_text(content, encoding="utf-8")
    print(f"{len(rows)} form, {len(handover)} handover, {len(reorder)} reorder, "
          f"{len(transcription)} transcription, {len(dispatch)} dispatch, "
          f"{len(decisions)} decision, {len(guides)} guide, {len(handbooks)} handbook, {len(focus)} focus, "
          f"{len(paths)} path, {len(handoffs)} handoff, {len(media)} media, {len(catalog)} catalog, {len(venues)} venue, {len(transfers)} copy, {len(pickers)} picker, {len(speech)} speech/inventory, {len(controls)} list, {len(safari)} Safari runs verified")
    for label in ["baseline", "reference", "updated"]:
        group = [r for r in dispatch if r["group"] == label]
        print("dispatch", label, "n", len(group), "passed", sum(r["passed"] for r in group),
              "median seconds (first action, done)", med(group, "t_first_s"), med(group, "t_done_s"),
              "median of medians (ms)", med(group, "median_ms"))
    for client in ["Skydive", "Doudive"]:
        copies = [r for r in transcription if r["client"] == client and r["group"] == "comparison"]
        print("transcription", client, "n", len(copies),
              "exact", sum(r["match"] == "111" for r in copies),
              "checked", sum(r["passed"] for r in copies),
              "median seconds (first input, exact)", med(copies, "t_first_s"), med(copies, "t_exact_s"))
        order = [r for r in reorder if r["client"] == client]
        print("reorder", client, "n", len(order), "final", sum(r["passed"] for r in order),
              "median seconds (first drag, preview)", med(order, "t_first_s"), med(order, "t_preview_s"))
        group = [r for r in handover if r["client"] == client]
        print("handover", client, "n", len(group), "final", sum(r["passed"] for r in group),
              "median seconds (first action, first preview)", med(group, "t_first_s"), med(group, "t_preview_s"))
    for task in dict.fromkeys(row["task"] for row in rows):
        for client in ["Skydive", "Doudive"]:
            group = [r for r in rows if r["client"] == client and r["group"] == "comparison" and r["task"] == task]
            if group:
                print(task, client, "n", len(group), "first", sum(r["first_pass"] for r in group),
                      "final", sum(r["final_pass"] for r in group), "median seconds",
                      med(group, "t_first_s"), med(group, "t_grade_s"), med(group, "t_verified_s"))


if __name__ == "__main__":
    main()
