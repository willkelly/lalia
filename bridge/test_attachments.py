"""Two synthetic hosts and a private directory. No Discord or network."""

import io
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

if __package__:
    from . import attachments as a
    from .files import SavedFiles
else:
    import attachments as a
    from files import SavedFiles


def attachment(file="7", size=1, name="picture.jpg"):
    return dict(id=file, size=size, filename=name,
                url=f"https://cdn.discordapp.com/attachments/2/{file}/original?signature=abc",
                proxy_url="https://media.discordapp.net/attachments/2/7/proxy")


class Host:
    """Record the GET and its headers. Each request has its own stream."""

    def __init__(self, data=b"plain", status=200, **headers):
        self.data, self.status, self.headers = data, status, headers
        self.calls = []

    def __call__(self, host, timeout):
        class Connection:
            def request(inner, method, path, *, headers):
                self.calls.append((host, method, path, headers))

            def getresponse(inner):
                response = io.BytesIO(self.data)
                response.getheader = self.headers.get
                response.status = self.status
                self.response = response
                return response

            def close(inner):
                pass

        return Connection()


class Downloads(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.folder, self.spool = self.root / "archive", self.root / "spool"
        self.spool.mkdir()
        self.folder.mkdir()
        self.marker = "manifest-2026-01-01.jsonl"
        self.first = b'{"channel_id":"2","message_id":"1","attachment_id":"5","status":"failed"}\n'
        (self.folder / self.marker).write_bytes(self.first)

    def batch(self):
        return a.Batch(self.spool, self.folder, self.marker, "2", "3")

    def test_only_the_original_on_its_own_host(self):
        batch, item = self.batch(), attachment()
        host = Host()
        for url in (None, item["proxy_url"], *(item["url"].replace(old, new) for old, new in (
                ("https:", "http:"), (".com", ".com.attacker"), (".com", ".com:8080"),
                ("cdn.", "any@cdn."), ("/2/", "/4/"), ("/7/", "/9/"), ("original", "../x"),
                ("original", "x\r\nHeader: hello")))):
            with self.subTest(url=url), self.assertRaisesRegex(a.Unavailable, a.UNSAFE):
                batch.take(dict(item, url=url), host)
        self.assertFalse(host.calls)
        redirect = Host(status=302, Location="https://elsewhere.invalid/")
        with self.assertRaisesRegex(a.Unavailable, a.UNSAFE):
            batch.take(item, redirect)
        self.assertEqual(redirect.calls, [
            ("cdn.discordapp.com", "GET", "/attachments/2/7/original?signature=abc",
             {"User-Agent": a.USER_AGENT})])
        self.assertEqual([p.name for p in self.folder.glob("manifest-*")], [self.marker])

    def test_only_complete_bounded_responses(self):
        batch, host = self.batch(), Host()
        with patch.object(a, "LIMIT", 4):
            with self.assertRaisesRegex(a.Unavailable, a.LARGE):
                batch.take(attachment(size=5), host)
            self.assertFalse(host.calls)
            with self.assertRaisesRegex(a.Unavailable, a.LARGE):
                batch.take(attachment(), host)
            declared = Host(b"", **{"Content-Length": "5"})
            with self.assertRaisesRegex(a.Unavailable, a.LARGE):
                batch.take(attachment(), declared)
            for status, data, length in ((200, b"a", "2"), (200, b"aa", "1"), (206, b"a", "1")):
                with self.assertRaises(a.Later):
                    batch.take(attachment(), Host(data, status, **{"Content-Length": length}))
        self.assertFalse(batch.lines)
        self.assertEqual(list((self.folder / a.PARTS).iterdir()), [])

    def test_link_only_and_resume_between_links(self):
        batch = self.batch()
        batch.take(attachment(name=".../..\\\0" + "🎈猫" * 200), Host(b"whole", **{"Content-Length": "5"}))
        batch.take(attachment("8"), Host(b"second"))
        paths = [self.folder / line["path"] for line in batch.lines.values()]
        for path in paths:
            self.assertEqual(path.parent, self.folder / "files/2")
            self.assertFalse(path.name.startswith("."))
            self.assertNotIn("\\", path.name)
            self.assertLessEqual(len(os.fsencode(path.name)), 255)
            self.assertFalse(path.exists())
        # The first link succeeded, the second final name already exists.
        paths[1].write_bytes(b"keep")
        with self.assertRaises(FileExistsError):
            batch.publish("2026-01-01")
        self.assertEqual(paths[1].read_bytes(), b"keep")
        self.assertEqual(paths[0].read_bytes(), b"whole")
        self.assertEqual(len(SavedFiles(self.folder).lists()), 1)
        paths[1].unlink()  # Only the test's obstruction.
        again = self.batch()
        again.resume({"7", "8"})
        # No rename support at all on the files disk.
        with patch.object(os, "rename", side_effect=NotImplementedError), patch.object(
                os, "replace", side_effect=NotImplementedError):
            stamp = again.publish("2026-01-01")
        self.assertEqual((self.folder / self.marker).read_bytes(), self.first)
        saved = SavedFiles(self.folder)
        self.assertEqual(len(saved.lists()), 2)
        lines = [json.loads(line) for line in (self.folder / f"manifest-{stamp}.jsonl").read_bytes().splitlines()]
        self.assertEqual([(line["bytes"], line["size_matches"]) for line in lines], [(5, False), (6, False)])
        self.assertEqual([saved.whole(copies[0]) for copies in saved.read()[0][1][1].values()], paths)
        self.assertEqual(list((self.folder / a.PARTS).iterdir()), [])

    def test_no_writes_on_a_bare_mount_point_or_through_links(self):
        host = Host()
        (self.folder / self.marker).unlink()
        with self.assertRaises(OSError):
            self.batch().take(attachment(), host)
        self.assertFalse(list(self.folder.iterdir()))
        (self.folder / self.marker).write_bytes(self.first)
        for name in (a.PARTS, "files", "files/2"):
            path = self.folder / name
            path.parent.mkdir(exist_ok=True)
            path.symlink_to(self.spool)
            with self.assertRaises(OSError):
                self.batch().take(attachment(), host)
            path.unlink()
        self.assertFalse(list(self.spool.iterdir()))
        self.assertFalse(host.calls)

    def test_lost_link_reply_does_not_publish_a_second_list(self):
        batch, link = self.batch(), os.link
        batch.take(attachment(), Host())

        def repeated(*args, **kwargs):
            link(*args, **kwargs)
            link(*args, **kwargs)  # The reply to the first LINK never arrived.

        with patch.object(os, "link", repeated):
            batch.publish("2026-01-01")
        self.assertEqual(len(SavedFiles(self.folder).lists()), 2)
        self.assertFalse(list((self.folder / a.PARTS).iterdir()))
