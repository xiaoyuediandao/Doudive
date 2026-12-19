"""Verify the shipped bytes, including Finder layout and the copy a user would run."""
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile

from ds_store import DSStore
from bundle import DMG, ROOT, INFO, BUILD, VERSION, FEED, KEY, require, validate_version


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True).stdout.decode().strip()


def check_app(app):
    contents = app / "Contents"
    exe = contents / "MacOS/doudive"
    run("codesign", "--verify", "--deep", "--strict", app)
    for binary in (exe, contents / "Frameworks/Sparkle.framework/Sparkle"):
        require({"arm64", "x86_64"} <= set(run("lipo", "-archs", binary).split()),
                f"Missing universal architecture in {binary.name}")
    require("@rpath/Sparkle.framework" in run("otool", "-L", exe), "Sparkle not linked")
    require("@executable_path/../Frameworks" in run("otool", "-l", exe), "Unexpected rpath")
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    for key, value in dict(INFO, SUFeedURL=FEED, SUPublicEDKey=KEY, SURequireSignedFeed=True,
                           SURequireFeedBundleIdentifier=True, SUVerifyUpdateBeforeExtraction=True,
                           SUAutomaticallyUpdate=True, SUEnableAutomaticChecks=True).items():
        require(info.get(key) == value, f"Invalid {key}")
    require((contents / "Resources/LICENSE").read_bytes() == (ROOT / "LICENSE").read_bytes(),
            "License mismatch")
    require("Sparkle" in (contents / "Resources/THIRD_PARTY_NOTICES.txt").read_text(), "Missing notices")
    for p in app.rglob("*"):
        require(not (p.name.startswith(".env") or p.suffix in (".p8", ".p12", ".pem", ".key")),
                f"Private file in bundle: {p.name}")
        if p.is_symlink():
            require(p.resolve(strict=True).is_relative_to(app.resolve()), "Symlink escapes app")
    require(run(exe, "--version") == f"doudive {VERSION}", "Executable version mismatch")


def verify(dmg):
    validate_version()
    run("hdiutil", "verify", dmg)
    run("codesign", "--verify", "--strict", dmg)
    with tempfile.TemporaryDirectory(prefix="doudive-mount-") as temp:
        mount = Path(temp)
        run("hdiutil", "attach", dmg, "-readonly", "-nobrowse", "-mountpoint", mount)
        try:
            visible = {f.name for f in mount.iterdir() if not f.name.startswith(".")}
            require(visible == {"Doudive.app", "Applications"}, "Unexpected volume contents")
            require(os.readlink(mount / "Applications") == "/Applications", "Broken Applications link")
            require((mount / ".background.tiff").is_file(), "Missing Retina artwork")
            with DSStore.open(str(mount / ".DS_Store"), "r") as db:
                require("660, 428" in db["."]["bwsp"]["WindowBounds"], "Unexpected Finder window size")
                left = db["Doudive.app"]["Iloc"]
                right = db["Applications"]["Iloc"]
                require(left[0] < right[0] and left[1] == right[1], "Wrong Finder layout")
                require(db["."]["icvp"]["backgroundType"] == 2, "Missing Finder background")
            check_app(mount / "Doudive.app")
            with tempfile.TemporaryDirectory(prefix="doudive-copy-") as install:
                copy = Path(install) / "Doudive.app"
                run("ditto", mount / "Doudive.app", copy)
                check_app(copy)
        finally:
            run("hdiutil", "detach", mount)
    print(f"Verified {dmg.name} ({BUILD}), drag target, mounted and copied apps, both architectures")


if __name__ == "__main__":
    verify(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else DMG)
