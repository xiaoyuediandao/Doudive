"""Stage a fresh Universal app from explicitly named inputs, never a local .app or .env."""
import base64
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / "target/distribution"
APP = CACHE / "Doudive.app"
SDK = CACHE / "sparkle"
INFO = plistlib.loads((ROOT / "assets/Info.plist").read_bytes())
SOURCE = INFO["DoudiveSourceURL"]
VERSION = INFO["CFBundleShortVersionString"]
BUILD = INFO["CFBundleVersion"]
DMG = ROOT / "dist" / f"Doudive-{VERSION}-universal.dmg"
KEY = (ROOT / "scripts/release/sparkle.pub").read_text().strip()
FEED = f"{SOURCE}/releases/latest/download/appcast.xml"
DOWNLOAD = f"{SOURCE}/releases/download/v{VERSION}/{DMG.name}"
ARCHES = ["aarch64-apple-darwin", "x86_64-apple-darwin"]


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def validate_version():
    package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    require(package["version"] == VERSION and BUILD.isdecimal(), "Cargo / Info.plist mismatch")
    require(package["repository"] == SOURCE and SOURCE in (ROOT / "LICENSE").read_text(),
            "Repository and copyright notice must agree")
    require(len(base64.b64decode(KEY, validate=True)) == 32, "Invalid Sparkle public key")
    if os.environ.get("GITHUB_ACTIONS") == "true" and os.getenv("GITHUB_REF_TYPE") == "tag":
        require(os.environ["GITHUB_REF_NAME"] == f"v{VERSION}", "Tag must match the application")
        require(SOURCE == "https://github.com/" + os.environ["GITHUB_REPOSITORY"],
                "Forks must configure their own release repository and public key")


def notices():
    """Include the full shipped license notices, grouping identical texts."""
    sections = {}
    packages = {}
    for arch in ARCHES:
        metadata = json.loads(subprocess.check_output([
            "cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", arch
        ], cwd=ROOT))
        for p in metadata["packages"]:
            if p["source"]:
                packages[p["id"]] = p
    for _, package in sorted(packages.items()):
        root = Path(package["manifest_path"]).parent
        label = f'{package["name"]} {package["version"]} ({package["license"]})'
        files = [f for f in sorted(root.iterdir()) if f.is_file()
                 and f.name.upper().startswith(("LICEN", "COPYR", "COPYING", "NOTICE"))]
        require(files, f"Review missing notices for {label}")
        for f in files:
            sections.setdefault(f.read_text().strip(), []).append(label)
    lines = ["Doudive · Third-party notices", "Sparkle · https://sparkle-project.org",
             (SDK / "LICENSE").read_text().strip()]
    for body, packages in sections.items():
        lines.extend(["-" * 72, "\n".join(packages), body])
    return "\n\n".join(lines) + "\n"


def stage():
    validate_version()
    if APP.exists():
        shutil.rmtree(APP)
    contents = APP / "Contents"
    resources = contents / "Resources"
    resources.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    binary = contents / "MacOS/doudive"
    subprocess.run(["lipo", "-create", *[ROOT / "target" / arch / "release/doudive" for arch in ARCHES],
                    "-output", binary], check=True)
    shutil.copyfile(ROOT / "assets/AppIcon.icns", resources / "AppIcon.icns")
    shutil.copyfile(ROOT / "LICENSE", resources / "LICENSE")
    (resources / "THIRD_PARTY_NOTICES.txt").write_text(notices())
    # This app is not sandboxed. Sparkle's two optional sandbox XPC services aren't used.
    framework = contents / "Frameworks/Sparkle.framework"
    shutil.copytree(SDK / "Sparkle.framework", framework, symlinks=True,
                    ignore=shutil.ignore_patterns("Headers", "PrivateHeaders", "Modules", "XPCServices"))
    info = dict(INFO, SUPublicEDKey=KEY, SUFeedURL=FEED, SUEnableAutomaticChecks=True,
                SUAutomaticallyUpdate=True, SUScheduledCheckInterval=21600,
                SUSendsSystemProfile=False, SURequireSignedFeed=True,
                SUVerifyUpdateBeforeExtraction=True, SURequireFeedBundleIdentifier=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    print(f"Staged Doudive {VERSION} ({BUILD}) for arm64 and x86_64")


if __name__ == "__main__":
    stage()
