#!/usr/bin/env python3
"""Pin the executable and source tree before drawing a new paired suite."""
from datetime import datetime, timezone
from pathlib import Path
import argparse
import hashlib
import json
import plistlib
import subprocess

ROOT = Path(__file__).resolve().parents[3]
APP = ROOT / "Doudive.app/Contents"


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def source():
    h = hashlib.sha256()
    files = [ROOT / p for p in ("Cargo.toml", "Cargo.lock", ".cargo/config.toml")]
    for d in ("assets", "crates"):
        files.extend(p for p in (ROOT/d).rglob("*") if p.is_file() and not p.name.startswith("."))
    for p in sorted(files):
        h.update(f"{digest(p)}  {p.relative_to(ROOT).as_posix()}\n".encode())
    return h.hexdigest()


def bundle():
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep", APP.parent], check=True)
    meta = plistlib.loads((APP/"Info.plist").read_bytes())
    return {
        "version": meta["CFBundleShortVersionString"], "build": meta["CFBundleVersion"],
        "signed_executable": digest(APP/"MacOS"/meta["CFBundleExecutable"]),
        "source": source(),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    state = bundle()
    if args.verify:
        saved = json.loads(args.manifest.read_text())
        if any(saved.get(k) != v for k, v in state.items()):
            raise SystemExit("The signed application or source tree has changed")
        print("Matched source and signed app", state["signed_executable"])
    else:
        state["sealed_utc"] = datetime.now(timezone.utc).isoformat(timespec="microseconds")
        with args.manifest.open("x") as f:
            json.dump(state, f, indent=2)
            f.write("\n")
