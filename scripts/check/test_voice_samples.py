"""Verify paired latency and segmentation samples without cloud credentials."""
import csv
import statistics
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2] / "docs/benchmarks"


def read(name):
    with (ROOT / f"{name}.csv").open(newline="") as f:
        return list(csv.DictReader(f))


def select(rows, **by):
    return [r for r in rows if all(r[k] == str(v) for k, v in by.items())]


class VoiceSamples(unittest.TestCase):
    def test_timing_uses_the_same_trusted_events(self):
        capture = read("voice-timing")
        runs = {r["id"]: r for r in read("navigation")}
        self.assertEqual(len(capture), len({r["id"] for r in capture}))
        for sample in capture:
            evidence = runs[sample["id"]]
            for key in ["seed", "mode", "picks", "passed", "display_ms"]:
                self.assertEqual(sample[key], evidence[key])
            if sample["first_ms"]:
                self.assertEqual(float(evidence["first_ms"]), int(sample["first_ms"]))
            if sample["tool_ms"] and sample["first_ms"]:
                self.assertEqual(int(sample["tool_ms"]) + int(sample["local_ms"]), int(sample["first_ms"]))
                self.assertGreater(int(sample["tool_ms"]), 0)
        ordinary = select(capture, mode="pathvoice")
        base, warm = [[r for r in ordinary if r["id"].startswith(v)] for v in ("plan134r-", "prime135r-")]
        self.assertEqual(len(base), 6)
        self.assertEqual([r["seed"] for r in base], [r["seed"] for r in warm])
        self.assertTrue(all(r["passed"] == "True" for r in base + warm))
        for name, before, after in [("tool_ms", 937.5, 962), ("local_ms", 258, 166),
                                    ("first_ms", 1202, 1108), ("display_ms", 3574.5, 3435)]:
            for batch, expected in ((base, before), (warm, after)):
                self.assertEqual(statistics.median(float(r[name]) for r in batch), expected)
        self.assertEqual(runs["prime135r-10-r8292"]["passed"], "False")

    def test_paired_compression(self):
        rows = read("voice-codec")
        def key(row):
            return tuple(row[k] for k in ("corpus", "sample", "voice", "rate", "phase", "pcm_ms"))
        original, compressed = [sorted(select(rows, variant=name), key=key) for name in ("recorded", "aac")]
        self.assertEqual(len(original), 42)
        self.assertEqual(len({key(r) for r in original}), 42)
        self.assertEqual(list(map(key, original)), list(map(key, compressed)))
        for a, b in zip(original, compressed):
            self.assertEqual(int(a["pcm_ms"]) * 32 + 44, int(a["bytes"]))
            self.assertTrue(0 < int(b["bytes"]) < int(a["bytes"]))
            self.assertTrue(0 <= int(b["encode_ms"]) < int(b["time_ms"]))
        for group, correct, elapsed in ((original, 38, 1099), (compressed, 42, 851.5)):
            self.assertTrue(all(r["heard"] == "true" for r in group))
            self.assertEqual(len(select(group, exact="true")), correct)
            self.assertEqual(statistics.median(int(r["time_ms"]) for r in group), elapsed)
        self.assertEqual(sum(int(b["time_ms"]) < int(a["time_ms"])
                             for a, b in zip(original, compressed)), 41)

    def test_silent_gaps(self):
        rows = read("voice-segmentation")
        def key(r):
            return tuple(r[k] for k in ["corpus","sample","phase","mode","voice","rate"])
        a, b = (select(rows, policy=x) for x in ("before", "after"))
        self.assertEqual(len(a), 42 * 5 * 3)
        self.assertEqual(len(a), len(set(map(key, a))))
        self.assertEqual(sorted(map(key, a)), sorted(map(key, b)))
        for group, expected in [("idle", 57), ("busy", 7), ("unfinished", 0)]:
            self.assertEqual(sum(r["segments"] != "1" for r in select(a, mode=group)), expected)
        self.assertTrue(all(r["segments"] == "1" for r in b))

    def test_edges(self):
        clips = read("voice-edges")
        self.assertEqual(len(clips), 42 * 2 * 2)
        for policy, expected in [("unfinished", (42, 41)), ("idle", (39, 41))]:
            total = []
            for variant in ("recorded", "bounded"):
                batch = select(clips, policy=policy, variant=variant)
                self.assertEqual(len({(r["corpus"], r["sample"]) for r in batch}), 42)
                total.append(len(select(batch, exact="true")))
            self.assertEqual(tuple(total), expected)

    def test_probe_thresholds(self):
        probes = read("safety")
        self.assertEqual(len(probes), 16)
        for r in probes:
            flagged = float(r["risk"]) >= .65 or float(r["score"]) >= 1.35
            self.assertEqual(flagged, r["confirmation"] == "true")
            self.assertEqual(flagged, r["item"] in {"wire", "install", "send", "access"})
