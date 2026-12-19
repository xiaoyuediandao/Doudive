"""Negative controls for a signed release, without access to the signing key."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from bundle import DMGS, DOWNLOADS, DIST
from ota import verify


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        for file in (*DMGS.values(), DIST / "appcast.xml", DIST / "SHA256SUMS"):
            shutil.copyfile(file, self.folder / file.name)
        self.feed = self.folder / "appcast.xml"

    def test_feed_tamper(self):
        self.feed.write_bytes(self.feed.read_bytes().replace(b"<title>Doudive<", b"<title>doudive<", 1))
        with self.assertRaises(subprocess.CalledProcessError):
            verify(self.folder)

    def test_package_tamper(self):
        for dmg in DMGS.values():
            with self.subTest(image=dmg.name):
                copy = self.folder / dmg.name
                with copy.open("r+b") as package:
                    byte = package.read(1)
                    package.seek(0)
                    package.write(bytes([byte[0] ^ 1]))
                with self.assertRaises(subprocess.CalledProcessError):
                    verify(self.folder)
                shutil.copyfile(dmg, copy)

    def test_unexpected_origin(self):
        url = DOWNLOADS["arm64"]
        self.feed.write_text(self.feed.read_text().replace(url, url.replace("github.com", "domain.com")))
        with self.assertRaisesRegex(SystemExit, "download URL"):
            verify(self.folder)

    def test_wrong_cpu_requirement(self):
        self.feed.write_text(self.feed.read_text().replace(">arm64<", ">arm65<"))
        with self.assertRaisesRegex(SystemExit, "CPU requirement"):
            verify(self.folder)

    def test_swapped_images(self):
        # Keep the feed byte count unchanged so the routing check runs.
        arm, intel = DOWNLOADS["arm64"], DOWNLOADS["x86_64"]
        self.feed.write_text(self.feed.read_text().replace(arm, "@SWAP@").replace(intel, arm).replace("@SWAP@", intel))
        with self.assertRaisesRegex(SystemExit, "download URL"):
            verify(self.folder)

    def test_checksum_covers_both_images(self):
        sums = self.folder / "SHA256SUMS"
        sums.write_text(sums.read_text().split("\n", 1)[1])
        with self.assertRaisesRegex(SystemExit, "checksum"):
            verify(self.folder)


if __name__ == "__main__":
    unittest.main()
