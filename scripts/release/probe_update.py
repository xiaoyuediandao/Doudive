"""Exercise a real, on-quit update of an isolated disposable host, on a logged-in Mac."""
import argparse
import functools
import os
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import threading
import time
import uuid

import dmgbuild
from bundle import APP, BUILD, CACHE, FEED, INFO, KEY, ROOT, SDK, require
from ota import NAMESPACE

PROBE = ROOT / "scripts/release/probe"


def run(*args, **opts):
    return subprocess.run(args, check=True, **opts)


def build_host(app, executable, identifier, build, url, key):
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    shutil.copy(executable, contents / "MacOS/probe")
    shutil.copytree(APP / "Contents/Frameworks", contents / "Frameworks", symlinks=True)
    info = dict(CFBundleIdentifier=identifier, CFBundlePackageType="APPL", CFBundleExecutable="probe",
                CFBundleName=app.stem, CFBundleVersion=str(build), CFBundleShortVersionString=f"{build}.0",
                LSUIElement=True, SUFeedURL=url, SUPublicEDKey=key, SUEnableAutomaticChecks=True,
                SUAutomaticallyUpdate=True, SURequireSignedFeed=True, SUVerifyUpdateBeforeExtraction=True,
                SURequireFeedBundleIdentifier=True, NSAppTransportSecurity={"NSAllowsLocalNetworking": True})
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--sign", "-", "--force", app)


def compile_probe(temp):
    executable = temp / "probe"
    run("clang", "-fobjc-arc", "-framework", "AppKit", "-F", SDK, "-framework", "Sparkle",
        "-Wl,-rpath,@executable_path/../Frameworks", "-o", executable, PROBE / "host.m")
    return executable


def probe(temp):
    executable = compile_probe(temp)
    public, secret = subprocess.check_output(["swift", PROBE / "keys.swift"]).splitlines()

    def sign(file):
        return subprocess.check_output([SDK / "bin/sign_update", "-f", "-", "-p", file],
                                       input=secret + b"\n").decode().strip()

    identifier = "com.doudive.update-test." + uuid.uuid4().hex
    web = temp / "public"
    web.mkdir()
    handler = functools.partial(SimpleHTTPRequestHandler, directory=str(web))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        base = f"http://127.0.0.1:{server.server_port}"
        installed = temp / "installed/DoudiveProbe.app"
        next_app = temp / "next/DoudiveProbe.app"
        for n, app in enumerate((installed, next_app), 1):
            build_host(app, executable, identifier, n, base + "/appcast.xml", public.decode())
        dmg = web / "probe.dmg"
        dmgbuild.build_dmg(str(dmg), "DoudiveProbe", settings=dict(files=[str(next_app)],
                           symlinks={"Applications": "/Applications"}))
        run("codesign", "--sign", "-", dmg)
        feed = web / "appcast.xml"
        feed.write_text(f"""<rss version="2.0" xmlns:sparkle="{NAMESPACE}"><channel>
            <title>Probe</title><sparkle:bundleIdentifier>{identifier}</sparkle:bundleIdentifier>
            <item><title>Probe 2</title><sparkle:version>2</sparkle:version>
            <sparkle:shortVersionString>2.0</sparkle:shortVersionString>
            <enclosure url="{base}/probe.dmg" length="{dmg.stat().st_size}"
            sparkle:edSignature="{sign(dmg)}" type="application/octet-stream" /></item></channel></rss>""")
        sign(feed)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            binary = installed / "Contents/MacOS/probe"
            result = run(binary, timeout=105, stdout=subprocess.PIPE)
            print(result.stdout.decode())
            require(b"ready on quit" in result.stdout, "No automatic install")
            for _ in range(150):
                info = installed / "Contents/Info.plist"
                if info.is_file() and plistlib.loads(info.read_bytes())["CFBundleVersion"] == "2":
                    break
                time.sleep(0.2)
            run("codesign", "--verify", "--deep", "--strict", installed)
            require(b"launch 2" in run(binary, stdout=subprocess.PIPE, timeout=5).stdout,
                    "Version did not advance after quit")
            print("Sparkle installed version 2 on quit and the updated host launched")
        finally:
            server.shutdown()
            thread.join()


def public_probe(temp, previous):
    """Exercise the production feed on a scratch copy, waiting only for our helper."""
    target = temp / "Target/Doudive.app"
    target.parent.mkdir()
    run("ditto", previous, target)
    run("codesign", "--verify", "--deep", "--strict", target)
    info_file = target / "Contents/Info.plist"
    info = plistlib.loads(info_file.read_bytes())
    require(info["CFBundleIdentifier"] == INFO["CFBundleIdentifier"] and info["SUPublicEDKey"] == KEY
            and info["SUFeedURL"] == FEED and info["SURequireSignedFeed"]
            and info["SUVerifyUpdateBeforeExtraction"] and info["SURequireFeedBundleIdentifier"],
            "Refuse unexpected update source")
    old = int(info["CFBundleVersion"])
    require(old <= int(BUILD), "Probe refuses version regression")
    host = temp / "DoudiveProbe.app"
    build_host(host, compile_probe(temp), "com.doudive.public-test." + uuid.uuid4().hex, 1, FEED, KEY)
    home = temp / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), CFFIXED_USER_HOME=str(home), DD_PROBE_PUBLIC="1")
    if old == int(BUILD):
        env.update(DD_PROBE_ONLY="1", DD_PROBE_CURRENT="1")
    result = subprocess.run([host / "Contents/MacOS/probe"], env=env, cwd=temp,
                            stdout=subprocess.PIPE, timeout=110)
    print(result.stdout.decode())
    result.check_returncode()
    if old == int(BUILD):
        require(b"already current" in result.stdout, "Unexpected newer feed")
        return
    require(b"ready on quit" in result.stdout and f"available {BUILD}".encode() in result.stdout,
            "Expected upgrade not offered")
    for _ in range(200):
        if info_file.is_file() and plistlib.loads(info_file.read_bytes())["CFBundleVersion"] == BUILD:
            break
        time.sleep(0.2)
    from verify_image import check_app
    check_app(target)
    print(f"Verified public Sparkle upgrade on disposable copy from {old} to {BUILD}")


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("--public-copy", type=Path, help="copy a trusted previous release .app to test live OTA")
    path = args.parse_args().public_copy
    with tempfile.TemporaryDirectory(dir=CACHE, prefix="ota-probe-") as temp:
        if path:
            public_probe(Path(temp).resolve(), path.resolve())
        else:
            probe(Path(temp))
