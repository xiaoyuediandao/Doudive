"""Verify the shipped bytes, including Finder layout and the copy a user would run."""
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile

from ds_store import DSStore
from bundle import (DMGS, ROOT, INFO, BUILD, VERSION, FEED, KEY, SPARKLE_BINARIES,
                    native_arch, require, validate_version)


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True).stdout.decode().strip()


def check_app(app, arch):
    contents = app / "Contents"
    exe = contents / "MacOS/doudive"
    run("codesign", "--verify", "--deep", "--strict", app)
    framework = contents / "Frameworks/Sparkle.framework/Versions/B"
    binaries = {exe, *(framework / name for name in SPARKLE_BINARIES)}
    for binary in binaries:
        require(run("lipo", "-archs", binary) == arch,
                f"Expected only {arch} in {binary.name}")
        require(os.access(binary, os.X_OK), f"Not executable: {binary.name}")
    require(VERSION.encode() in exe.read_bytes(), "Missing compiled version")
    require("minos " + INFO["LSMinimumSystemVersion"] in run("vtool", "-show-build", exe),
            "Unexpected deployment target")
    require("@rpath/Sparkle.framework" in run("otool", "-L", exe), "Sparkle not linked")
    require("@executable_path/../Frameworks" in run("otool", "-l", exe), "Unexpected rpath")
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    for key, value in dict(INFO, DoudiveArchitecture=arch, SUFeedURL=FEED, SUPublicEDKey=KEY, SURequireSignedFeed=True,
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
        elif p.is_file() and p not in binaries:
            with p.open("rb") as stream:
                magic = stream.read(4).hex()
            require(magic not in {"cafebabe", "cafebabf", "bebafeca", "bfbafeca", "cffaedfe",
                                  "cefaedfe", "feedfacf", "feedface"}, f"Unexpected Mach-O: {p}")
    # An Intel --version probe would launch Rosetta on an Apple silicon Mac.
    if arch == native_arch():
        require(run(exe, "--version") == f"doudive {VERSION}", "Executable version mismatch")


def verify(dmg):
    validate_version()
    arch = next((a for a, image in DMGS.items() if image.name == dmg.name), None)
    require(arch is not None, "Unexpected disk image name or version")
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
            check_app(mount / "Doudive.app", arch)
            with tempfile.TemporaryDirectory(prefix="doudive-copy-") as install:
                copy = Path(install) / "Doudive.app"
                run("ditto", mount / "Doudive.app", copy)
                check_app(copy, arch)
        finally:
            run("hdiutil", "detach", mount)
    print(f"Verified {dmg.name} ({BUILD}), drag target, mounted and copied apps, {arch} only")


if __name__ == "__main__":
    for image in ([Path(name).resolve() for name in sys.argv[1:]] or DMGS.values()):
        verify(image)
