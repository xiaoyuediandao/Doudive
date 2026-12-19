"""Exercise a real, on-quit update of an isolated disposable host, on a logged-in Mac."""
import functools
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
from bundle import APP, CACHE, ROOT, SDK, require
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


def probe(temp):
    executable = temp / "probe"
    run("clang", "-fobjc-arc", "-framework", "AppKit", "-F", SDK, "-framework", "Sparkle",
        "-Wl,-rpath,@executable_path/../Frameworks", "-o", executable, PROBE / "host.m")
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
            result = run(binary, timeout=60, stdout=subprocess.PIPE)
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


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir=CACHE, prefix="ota-probe-") as temp:
        probe(Path(temp))
