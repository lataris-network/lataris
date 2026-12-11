"""Tests for status/incident.py: python3 -I contrib/deploy/status/incident_test.py"""
import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("incident", HERE / "incident.py")
incident = importlib.util.module_from_spec(spec)
spec.loader.exec_module(incident)


def run(path, *args):
    return subprocess.run([sys.executable, "-I", str(HERE / "incident.py"), "--file", str(path), *args],
                          capture_output=True, text=True)


class Incidents(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.file = pathlib.Path(self.dir.name) / "incidents.json"

    def tearDown(self):
        self.dir.cleanup()

    def test_a_note_goes_from_added_to_resolved_and_the_file_stays_valid(self):
        r = run(self.file, "add", "--title", "Explorer is slow", "--body", "Looking at it.", "--affects", "Explorer")
        self.assertEqual(r.returncode, 0, r.stderr)
        nid = r.stdout.strip()
        self.assertRegex(nid, r"^\d{4}-\d\d-\d\d-explorer-is-slow$")
        doc = json.loads(self.file.read_text())
        self.assertEqual((doc["schema"], doc["notes"][0]["state"], doc["notes"][0]["resolved"]), (1, "investigating", None))
        self.assertEqual(oct(os.stat(self.file).st_mode & 0o777), "0o644")
        self.assertEqual(run(self.file, "update", nid, "--state", "monitoring", "--body", "A fix is out.").returncode, 0)
        self.assertEqual(run(self.file, "resolve", nid).returncode, 0)
        note = json.loads(self.file.read_text())["notes"][0]
        self.assertEqual((note["state"], isinstance(note["resolved"], int), note["body"]), ("resolved", True, "A fix is out."))
        self.assertEqual(run(self.file, "check").returncode, 0)
        self.assertIn("resolved", run(self.file, "list").stdout)
        self.assertEqual(run(self.file, "remove", nid).returncode, 0)
        self.assertEqual(json.loads(self.file.read_text())["notes"], [])

    def test_a_note_with_a_link_or_no_title_is_refused_and_nothing_is_written(self):
        for args in (["--title", "See https://evil.example"], ["--title", "  "], ["--title", "ok", "--body", "x" * 2001]):
            r = run(self.file, "add", *args)
            self.assertEqual(r.returncode, 1, args)
            self.assertFalse(self.file.exists(), args)

    def test_a_hand_edited_file_that_is_not_valid_is_named(self):
        doc = {"schema": 1, "updated_at": 1, "notes": [
            {"id": "a", "title": "t", "body": "", "state": "resolved", "started": 1, "updated": 1,
             "resolved": None, "affects": []}]}
        self.file.write_text(json.dumps(doc))
        r = run(self.file, "check")
        self.assertEqual(r.returncode, 1)
        self.assertIn("needs resolved", r.stderr)
        for bad in ({"schema": 2, "updated_at": 1, "notes": []}, {"schema": 1, "updated_at": "x", "notes": []},
                    {"schema": 1, "updated_at": 1, "notes": [{"id": "Bad Id"}]}):
            with self.assertRaises(ValueError):
                incident.validate(bad)

    def test_a_temporary_file_swapped_for_a_link_never_publishes_what_it_points_at(self):
        # The directory belongs to lataris-status and root runs this tool: whoever owns the directory
        # can swap the temporary file for a link while it is written. Root must not make the link's
        # target world-readable, nor put the link in place.
        secret = pathlib.Path(self.dir.name) / "root-only"
        secret.write_text("secret")
        os.chmod(secret, 0o600)
        made = []
        real_mkstemp, real_dump = tempfile.mkstemp, json.dump

        def mkstemp(*a, **k):
            fd, tmp = real_mkstemp(*a, **k)
            made.append(tmp)
            return fd, tmp

        def dump(*a, **k):
            real_dump(*a, **k)
            os.unlink(made[-1])
            os.symlink(secret, made[-1])

        doc = {"schema": 1, "updated_at": 1, "notes": []}
        with mock.patch.object(incident.tempfile, "mkstemp", mkstemp), mock.patch.object(incident.json, "dump", dump):
            with self.assertRaises(SystemExit):
                incident.save(str(self.file), doc)
        self.assertEqual(oct(os.stat(secret).st_mode & 0o777), "0o600")
        self.assertFalse(self.file.is_symlink())

    def test_a_link_in_place_of_the_file_is_refused(self):
        secret = pathlib.Path(self.dir.name) / "root-only"
        secret.write_text(json.dumps({"schema": 1, "updated_at": 1, "notes": []}))
        self.file.symlink_to(secret)
        for args in (["list"], ["add", "--title", "Explorer is slow"], ["check"]):
            r = run(self.file, *args)
            self.assertEqual(r.returncode, 1, args)
            self.assertIn("symbolic link", r.stderr, args)
        self.assertTrue(self.file.is_symlink(), "left as it was")

    def test_an_unknown_note_is_an_error_and_an_empty_file_is_valid(self):
        self.assertEqual(run(self.file, "resolve", "nope").returncode, 1)
        self.file.write_text(json.dumps({"schema": 1, "updated_at": 1, "notes": []}))
        self.assertEqual(run(self.file, "check").returncode, 0)


if __name__ == "__main__":
    unittest.main()
