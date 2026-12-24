"""Stage separate native apps from explicitly named inputs, never a local .app or .env."""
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
SDK = CACHE / "sparkle"
INFO = plistlib.loads((ROOT / "assets/Info.plist").read_bytes())
SOURCE = INFO["DoudiveSourceURL"]
VERSION = INFO["CFBundleShortVersionString"]
BUILD = INFO["CFBundleVersion"]
DIST = ROOT / "dist"
KEY = (ROOT / "scripts/release/sparkle.pub").read_text().strip()
FEED = f"{SOURCE}/releases/latest/download/appcast.xml"
# Order matters in appcast.xml. Sparkle selects the first compatible entry at
# equal version. The arm64 entry requires Apple silicon, Intel is the fallback.
ARCHES = ("arm64", "x86_64")
TARGETS = {"arm64": "aarch64-apple-darwin", "x86_64": "x86_64-apple-darwin"}
LABELS = {"arm64": "Apple 芯片", "x86_64": "Intel"}
APPS = {a: CACHE / a / "Doudive.app" for a in ARCHES}
DMGS = {a: DIST / f"Doudive-{VERSION}-{a}.dmg" for a in ARCHES}
DOWNLOADS = {a: f"{SOURCE}/releases/download/v{VERSION}/{p.name}" for a, p in DMGS.items()}
SPARKLE_BINARIES = ("Sparkle", "Autoupdate", "Updater.app/Contents/MacOS/Updater")


def native_arch():
    # Do not launch the Intel executable on Apple silicon, even from a
    # translated shell. Reading a Mach-O with lipo/otool does not execute it.
    result = subprocess.run(["/usr/sbin/sysctl", "-n", "hw.optional.arm64"],
                            capture_output=True, text=True)
    if result.returncode == 0 and result.stdout.strip() == "1":
        return "arm64"
    require(os.uname().machine == "x86_64", "Cannot determine native architecture")
    return "x86_64"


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
    for target in TARGETS.values():
        metadata = json.loads(subprocess.check_output([
            "cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target
        ], cwd=ROOT))
        for p in metadata["packages"]:
            if p["source"]:
                packages[p["id"]] = p
    for _, package in sorted(packages.items()):
        root = Path(package["manifest_path"]).parent
        label = f'{package["name"]} {package["version"]} ({package["license"]})'
        files = [f for f in sorted(root.iterdir()) if f.is_file()
                 and f.name.upper().startswith(("LICEN", "COPYR", "COPYING", "NOTICE"))]
        licenses_dir = root / "LICENSES"
        if not files and licenses_dir.is_dir():
            files = [f for f in sorted(licenses_dir.iterdir()) if f.is_file()]
        # Earshot packages only src/. Include the upstream MIT notice for
        # the exact crates.io version and re-review it on the next upgrade.
        # https://github.com/pykeio/earshot/blob/6d3a4a0025cf94a20401bf55028755ad20b7b9a5/LICENSE-MIT
        if not files and package["name"] == "earshot" and package["version"] == "2.0.0":
            files = [ROOT / "scripts/release/licenses/earshot-2.0.0-MIT.txt"]
        # str0m sub-crates in the same monorepo omit root LICENSE-MIT.txt in crates.io tarballs.
        # https://github.com/algesten/str0m/blob/main/LICENSE-MIT.txt
        if not files and (package["name"], package["version"]) in {
            ("is", "0.12.1"),
            ("str0m-apple-crypto", "0.7.0"),
            ("str0m-proto", "0.8.0"),
        }:
            files = [ROOT / "scripts/release/licenses/str0m-MIT.txt"]
        require(files, f"Review missing notices for {label}")
        for f in files:
            sections.setdefault(f.read_text().strip(), []).append(label)
    lines = ["Doudive · Third-party notices", "Sparkle · https://sparkle-project.org",
             (SDK / "LICENSE").read_text().strip()]
    for body, packages in sections.items():
        lines.extend(["-" * 72, "\n".join(packages), body])
    return "\n\n".join(lines) + "\n"


def stage(arch, licenses):
    app = APPS[arch]
    if app.exists():
        shutil.rmtree(app)
    contents = app / "Contents"
    resources = contents / "Resources"
    resources.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    binary = contents / "MacOS/doudive"
    shutil.copy2(ROOT / "target" / TARGETS[arch] / "release/doudive", binary)
    require(subprocess.check_output(["lipo", "-archs", binary], text=True).strip() == arch,
            f"Unexpected executable architecture for {arch}")
    shutil.copyfile(ROOT / "assets/AppIcon.icns", resources / "AppIcon.icns")
    shutil.copyfile(ROOT / "LICENSE", resources / "LICENSE")
    (resources / "THIRD_PARTY_NOTICES.txt").write_text(licenses)
    # This app is not sandboxed. Sparkle's two optional sandbox XPC services aren't used.
    framework = contents / "Frameworks/Sparkle.framework"
    shutil.copytree(SDK / "Sparkle.framework", framework, symlinks=True,
                    ignore=shutil.ignore_patterns("Headers", "PrivateHeaders", "Modules", "XPCServices"))
    # Keep the updater, its relay and its helper native too. package.sh signs
    # the modified nested code before it signs the outer bundle.
    for name in SPARKLE_BINARIES:
        tool = framework / "Versions/B" / name
        subprocess.run(["lipo", tool, "-thin", arch, "-output", tool], check=True)
    info = dict(INFO, DoudiveArchitecture=arch, SUPublicEDKey=KEY, SUFeedURL=FEED, SUEnableAutomaticChecks=True,
                SUAutomaticallyUpdate=True, SUScheduledCheckInterval=21600,
                SUSendsSystemProfile=False, SURequireSignedFeed=True,
                SUVerifyUpdateBeforeExtraction=True, SURequireFeedBundleIdentifier=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    print(f"Staged Doudive {VERSION} ({BUILD}) for {arch}")


if __name__ == "__main__":
    validate_version()
    licenses = notices()
    for arch in ARCHES:
        stage(arch, licenses)
