#!/usr/bin/env python3
"""The public snapshot refuses private details and lets examples through."""
import importlib.util
from pathlib import Path
import sys
import unittest

path = Path(__file__).with_name("public-snapshot.py")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("snapshot", path)
snapshot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(snapshot)


def found(text, name="doc/files.md", words=()):
    data = text if isinstance(text, bytes) else text.encode()
    return list(snapshot.problems(name, data, words))


class Snapshot(unittest.TestCase):
    def test_refuses(self):
        # Put together here, or the snapshot would refuse this file.
        for text in ("-----BEGIN OPENSSH " + "PRIVATE KEY-----\nabc", "gh" + "p_" + "a" * 36,
                     "to" + "ken = '" + "a1" * 16 + "'", "someone" + "@posteo.de",
                     "ssh 192.168" + ".77.5", "100.101" + ".102.103", "/home" + "/someone/x",
                     "C:\\Users" + "\\someone", "/mnt" + "/drive", "Id: 1234567890" + "98765432",
                     "ask a01234567" + "89abcdef"):
            self.assertEqual(len(found(text)), 1, text)

    def test_lets_examples_through(self):
        for text in ("192.168.1.20", "a@example.org", "/home/alice/x", "git@github.com", "token = token()",
                     "id 123456789012345678", "x" * 300_000):
            self.assertEqual(found(text), [], text)

    def test_agent_names_only_in_our_own_files(self):
        agent = "a01234567" + "89abcdef"
        for name in ("Cargo.lock", "backend/vendor/a/b.rs"):
            self.assertEqual(found(agent, name), [], name)
        self.assertEqual(found(b"\xff" + agent.encode(), "a.sqlite3")[1:], [f"line 1: a name like an agent's: {agent}"])

    def test_names_of_this_computer(self):
        self.assertEqual(found("on Mybox, today", words=["mybox"]), ["line 1: the name mybox"])
        self.assertEqual(found("", "app/mybox.dart", ["mybox"]), ["line 0: the name mybox"])
        self.assertEqual(found("myboxes", words=["mybox"]), [])

    def test_links_to_files_left_out(self):
        for service in ("bridge", "house"):
            self.assertIsNotNone(snapshot.left_out(f"deploy/{service}/compose.yaml"))
        text = "See [the\nplan](history.md#a), [this](files.md) and [that](https://example.org/history.md)."
        self.assertEqual(snapshot.unlink("doc/a.md", text),
                         "See the\nplan, [this](files.md) and [that](https://example.org/history.md).")

    def test_only_documents_that_somebody_has_read(self):
        for name in ("doc/new-notes.md", "doc/new.json", "NOTES.md", "backend/notes.MD"):
            self.assertEqual(len(found("harmless", name)), 1, name)
        for name in ("doc/files.md", "README.md", "backend/notes.rs"):
            self.assertEqual(found("harmless", name), [], name)

    def test_kept_profiles(self):
        profiles = "backend/api/tests/profiles/"
        # The public pair has the same eleven names, including the text and
        # file data, which would pass the binary check on their own.
        def names(version):
            root = snapshot.ROOT / profiles / version
            return {p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()}

        files = names("f0adb14e3")
        self.assertEqual(len(files), 11)
        self.assertEqual(names("ac243ee26"), files)
        marker = snapshot.ROOT / "backend/api/tests/omitted-profiles.txt"
        if marker.exists():
            self.assertEqual(marker.read_text("utf-8"), "dedcae88c\n")
            self.assertFalse((snapshot.ROOT / profiles / "dedcae88c").exists())
        else:
            self.assertEqual(names("dedcae88c"), files)
        for file in files:
            self.assertIn("NOT CHECKED", snapshot.left_out(profiles + "dedcae88c/" + file))
            self.assertIsNone(snapshot.left_out(profiles + "f0adb14e3/" + file))
            path = profiles + "ac243ee26/" + file
            self.assertIsNone(snapshot.left_out(path))
            self.assertEqual(found((snapshot.ROOT / path).read_bytes(), path), [])
            self.assertIsNone(snapshot.left_out(profiles + "10ced4ccb/" + file))

    def test_unknown_files(self):
        profiles = "backend/api/tests/profiles/"
        for file in ("ada.txt", "bo/identity.cbor", "ada/lalia.sqlite3-files/blobs.db"):
            self.assertIn("NOT CHECKED", snapshot.left_out(profiles + "dedcae88c/" + file))
            self.assertIsNone(snapshot.left_out(profiles + "10ced4ccb/" + file))
        self.assertEqual(found(b"\xff\x00", "a.sqlite3"), ["an unknown binary file"])
        self.assertIn("a font that is not known as free", found(b"x", "app/fonts/typefaces.pack"))

    def test_only_notices_may_name_authors(self):
        mail = "someone" + "@posteo.de"
        self.assertEqual(found(mail, "tool/notice-supplements/a.txt"), [])


unittest.main()
