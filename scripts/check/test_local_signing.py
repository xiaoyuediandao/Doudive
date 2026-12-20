"""Local package signing must not silently change a user's installed identity."""
import contextlib
import importlib.util
import io
from pathlib import Path
import plistlib
import tempfile
import unittest
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "local_signing.py"
spec = importlib.util.spec_from_file_location("doudive_local_signing", SCRIPT)
signing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(signing)


class SigningTest(unittest.TestCase):
    dev = "Apple Development: Example"
    other = "Developer ID Application: Example"
    ids = {"A" * 40: dev, "B" * 40: other}

    def test_prefer_installed_and_otherwise_use_development(self):
        choose = signing.choose
        self.assertEqual(choose(self.ids, [], ""), "A" * 40)
        self.assertEqual(choose(self.ids, ["", self.other], ""), "B" * 40)
        self.assertEqual(choose(self.ids, [], "b" * 40), "B" * 40)

    def test_no_silent_fallback(self):
        for ids, old, requested in [
            ({}, [], ""), (self.ids, [], "-"), (self.ids, ["Apple Development: Unknown"], ""),
            ({**self.ids, "C" * 40: self.dev}, [], ""), (self.ids, [], "missing")
        ]:
            with self.assertRaises(ValueError):
                signing.choose(ids, old, requested)

    def test_implicit_hash_and_identifier_validation(self):
        def info(identifier):
            return f'Identifier={identifier}\nSignature=adhoc\n# designated => cdhash H"ABCD"\n'
        with tempfile.TemporaryDirectory() as root:
            app = Path(root)
            (app / "Contents").mkdir()
            (app / "Contents/Info.plist").write_bytes(
                plistlib.dumps({"CFBundleIdentifier": signing.BUNDLE}))
            with mock.patch.object(signing, "run", return_value=info(signing.BUNDLE)):
                self.assertEqual(signing.signature(app), ("", 'cdhash H"ABCD"', True))
            with mock.patch.object(signing, "run", return_value=info("com.unrelated.app")):
                with self.assertRaises(ValueError):
                    signing.signature(app)

    def test_mutual_requirements_are_checked_before_any_migration(self):
        old = ("old identity", "old-rule", False)
        new = ("new identity", "new-rule", False)
        adhoc = ("", "hash", True)
        for old_signature, new_signature, migrate, codes, allowed in [
            (old, new, False, [0, 0], True),
            (old, new, True, [0, 1], False),
            (old, new, True, [1, 0], False),
            (adhoc, new, False, [1, 1], False),
            (adhoc, new, True, [1, 1], True),
            (old, adhoc, True, [], False),
        ]:
            with self.subTest(migrate=migrate, codes=codes), \
                 mock.patch.object(signing, "signature", side_effect=[new_signature, old_signature]), \
                 mock.patch.object(signing.subprocess, "run", side_effect=[mock.Mock(returncode=c) for c in codes]) as run, \
                 contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as warnings:
                if allowed:
                    signing.verify("new.app", ["old.app"], migrate)
                    if migrate:
                        self.assertIn("重新询问", warnings.getvalue())
                else:
                    with self.assertRaises(ValueError):
                        signing.verify("new.app", ["old.app"], migrate)
                if codes:
                    checks = [call.args[0][-2:] for call in run.call_args_list]
                    self.assertEqual(checks, [["-R=" + old_signature[1], "new.app"],
                                              ["-R=" + new_signature[1], "old.app"]])


if __name__ == "__main__":
    unittest.main()
