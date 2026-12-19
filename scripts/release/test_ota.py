"""Negative controls for a signed release, without access to the signing key."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from bundle import DMG, DOWNLOAD
from ota import verify


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        for file in (DMG, DMG.with_name("appcast.xml"), DMG.with_name("SHA256SUMS")):
            shutil.copyfile(file, self.folder / file.name)
        self.feed = self.folder / "appcast.xml"

    def test_feed_tamper(self):
        self.feed.write_bytes(self.feed.read_bytes().replace(b"<title>Doudive<", b"<title>doudive<", 1))
        with self.assertRaises(subprocess.CalledProcessError):
            verify(self.folder)

    def test_package_tamper(self):
        with (self.folder / DMG.name).open("r+b") as package:
            byte = package.read(1)
            package.seek(0)
            package.write(bytes([byte[0] ^ 1]))
        with self.assertRaises(subprocess.CalledProcessError):
            verify(self.folder)

    def test_unexpected_origin(self):
        self.feed.write_text(self.feed.read_text().replace(DOWNLOAD, DOWNLOAD.replace("github.com", "domain.com")))
        with self.assertRaisesRegex(SystemExit, "download URL"):
            verify(self.folder)


if __name__ == "__main__":
    unittest.main()
