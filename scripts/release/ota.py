"""Create and independently verify the signed Sparkle appcast for a stable release."""
import argparse
from datetime import datetime, timezone
from email.utils import format_datetime
from hashlib import sha256
import os
from pathlib import Path
import re
import subprocess
from xml.etree import ElementTree as ET

from bundle import (ROOT, SDK, INFO, DOWNLOADS, BUILD, VERSION, DMGS, SOURCE, KEY,
                    ARCHES, LABELS, DIST,
                    validate_version, require)

NAMESPACE = "http://www.andymatuschak.org/xml-namespaces/sparkle"
NS = "{" + NAMESPACE + "}"
ET.register_namespace("sparkle", NAMESPACE)


def sums(folder):
    files = [p.name for p in DMGS.values()] + ["appcast.xml"]
    return "".join(f"{sha256((folder / name).read_bytes()).hexdigest()}  {name}\n" for name in files)


def create(account=None):
    private = os.environ.pop("SPARKLE_PRIVATE_KEY", "").strip()
    require(bool(private) != bool(account), "Select one signing source, CI secret or local --account")
    if os.getenv("GITHUB_ACTIONS"):
        require(private and not account, "Missing release environment secret")
    args = ["--ed-key-file", "-"] if private else ["--account", account]

    def sign(file):
        return subprocess.check_output([SDK / "bin/sign_update", *args, "-p", file],
                                       input=(private + "\n").encode() if private else None).decode().strip()

    rss = ET.Element("rss", version="2.0")
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = "Doudive"
    ET.SubElement(channel, "link").text = SOURCE
    ET.SubElement(channel, NS + "bundleIdentifier").text = INFO["CFBundleIdentifier"]
    date = format_datetime(datetime.now(timezone.utc), usegmt=True)
    # Sparkle 2.11 filters by hardware before resolving equal versions in
    # document order. All existing release clients ship this version.
    for arch in ARCHES:
        dmg = DMGS[arch]
        item = ET.SubElement(channel, "item")
        ET.SubElement(item, "title").text = f"Doudive {VERSION} · {LABELS[arch]}"
        ET.SubElement(item, "pubDate").text = date
        ET.SubElement(item, NS + "version").text = BUILD
        ET.SubElement(item, NS + "shortVersionString").text = VERSION
        ET.SubElement(item, NS + "minimumSystemVersion").text = INFO["LSMinimumSystemVersion"]
        if arch == "arm64":
            ET.SubElement(item, NS + "hardwareRequirements").text = arch
        ET.SubElement(item, "enclosure", {
            "url": DOWNLOADS[arch], "length": str(dmg.stat().st_size),
            "type": "application/octet-stream", NS + "edSignature": sign(dmg),
        })
    ET.indent(rss)
    feed = DIST / "appcast.xml"
    ET.ElementTree(rss).write(feed, encoding="utf-8", xml_declaration=True)
    sign(feed)
    (DIST / "SHA256SUMS").write_text(sums(DIST))


def verify(folder):
    feed = folder / "appcast.xml"
    xml = feed.read_bytes()
    sig = re.search(rb"<!-- sparkle-signatures:\s*edSignature: (\S+)\s*length: (\d+)\s*-->\s*\Z", xml)
    require(sig and int(sig[2]) == sig.start(), "Missing or incomplete feed signature")
    channel = ET.fromstring(xml).find("channel")
    require(channel.findtext(NS + "bundleIdentifier") == INFO["CFBundleIdentifier"],
            "Incorrect target bundle")
    items = channel.findall("item")
    require(len(items) == 2, "Expected one Apple silicon and one Intel update")
    verify_args = ["swift", ROOT / "scripts/release/verify_signature.swift", KEY,
                   feed, str(sig.start()), sig[1].decode()]
    for arch, item in zip(("arm64", "x86_64"), items):
        require(item.findtext(NS + "version") == BUILD and item.findtext(NS + "shortVersionString") == VERSION,
                "Wrong version")
        require(item.findtext(NS + "minimumSystemVersion") == INFO["LSMinimumSystemVersion"], "Minimum OS drift")
        constraints = [element.text for element in item.findall(NS + "hardwareRequirements")]
        require(constraints == (["arm64"] if arch == "arm64" else []),
                "Invalid CPU requirement or item order")
        require(len(item.findall("enclosure")) == 1, "Invalid number of downloads")
        enclosure = item.find("enclosure")
        require(enclosure.get("url") == DOWNLOADS[arch], "Unexpected download URL")
        dmg = folder / DMGS[arch].name
        size = str(dmg.stat().st_size)
        require(enclosure.get("length") == size, "Truncated download")
        require(enclosure.get(NS + "edSignature"), "Missing image signature")
        verify_args.extend([dmg, size, enclosure.get(NS + "edSignature")])
    subprocess.run(verify_args, check=True)
    require((folder / "SHA256SUMS").read_text() == sums(folder), "Asset checksum mismatch")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["sign", "verify"])
    parser.add_argument("--account", help="local Sparkle Keychain account, for signing only")
    parser.add_argument("--dir", type=Path, default=DIST, help="release directory to verify")
    options = parser.parse_args()
    validate_version()
    if options.command == "sign":
        create(options.account)
    verify(options.dir)
