"""The private pipe, the public text, and the one way to write it."""

from dataclasses import replace
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from contextlib import closing, redirect_stdout

if __package__:
    from . import mirror, move, sending
    from .outbound import Post, REST
    from .places import Places
else:
    import mirror
    import move
    import sending
    from outbound import Post, REST
    from places import Places


class OutboundTest(unittest.TestCase):
    post = Post("2", "ab" * 48, 1, "Zoë 音", "@everyone @here\n<@7> <@&8> 🎵")

    def test_text_and_files(self):
        row = replace(self.post, files=2, poll=True, newer=True)
        self.assertEqual(row.body(False), "**Zoë 音**: " + self.post.text +
                         "\n2 files in Lalia\nA poll in Lalia\nMore in Lalia")
        row = replace(self.post, files=1, text="")
        self.assertEqual(row.body(False), "**Zoë 音**: \n1 file in Lalia")

    def test_name_and_reply(self):
        row = replace(self.post, name="**A**_`", answering="<X>")
        self.assertEqual(row.body(True), "> answering \\<X\\>\n**\\*\\*A\\*\\*\\_\\`**: " + row.text)
        self.assertEqual(self.post.body(True), "> answering a message in Lalia\n**Zoë 音**: " + row.text)
        self.assertEqual(replace(row, text=" x\r\ny\r  ").body(False), "**\\*\\*A\\*\\*\\_\\`**: x\ny")

    def test_text_limits_keep_the_reply_and_file_line(self):
        for text in ("🎵" * 2001, "a" * 2001):
            row = replace(self.post, text=text, files=1, answering="A")
            body = row.body(True)
            self.assertTrue(body.startswith("> answering A\n**Zoë 音**: " + text[:500]))
            self.assertTrue(body.endswith(REST + "\n1 file in Lalia"))
            self.assertIn(len(body.encode("utf-16-le")), (3998, 4000))

    def test_device_and_event_both_count(self):
        nonce = self.post.nonce()
        self.assertLessEqual(len(nonce), 25)
        self.assertEqual(nonce, replace(self.post, text="changed").nonce())
        for key in ("cd" * 32 + "ab" * 16, "ab" * 32 + "cd" * 16):
            self.assertNotEqual(nonce, replace(self.post, key=key).nonce())

    def test_pipe_has_no_place_for_a_file_name(self):
        line = f"person 2 {self.post.key} 1 41 - 0 2 0 0 - - -"
        self.assertEqual(Post.read(line).files, 2)
        for bad in (line + " hidden.txt", line.replace(" 2 0 0 ", " hidden.txt 0 0 "),
                    line.replace(self.post.key, "ab" * 16), line.replace("person", "row")):
            with self.assertRaises(ValueError):
                Post.read(bad)

    def test_no_mentions_on_create_reply_or_edit(self):
        calls = []

        class Connection:
            def __init__(inner, host, timeout):
                self.assertEqual(host, "discord.com")

            def request(inner, method, path, data, headers):
                calls.append((method, path, json.loads(data)))

            def getresponse(inner):
                raise ConnectionResetError

            def close(inner):
                pass

        for mid, reply in ((None, None), (None, "8"), ("7", None)):
            with self.assertRaises(ConnectionResetError):
                sending.write("fake", sending.Entry("2", 0), "2", mid, self.post.body(False),
                              self.post.nonce(), reply, connection=Connection)
        path = "/api/v10/channels/2/messages"
        self.assertEqual([(verb, url) for verb, url, _ in calls],
                         [("POST", path), ("POST", path), ("PATCH", path + "/7")])
        for _, _, data in calls:
            self.assertEqual(data["allowed_mentions"], {"parse": [], "replied_user": False})
            self.assertNotIn("flags", data)
        self.assertEqual(calls[1][2]["message_reference"], {"message_id": "8", "fail_if_not_exists": True})
        self.assertNotIn("message_reference", calls[2][2])

    def test_only_the_saved_destination(self):
        def forbidden(*args, **kwargs):
            self.fail("opened a connection outside the list")

        for entry, source in (("2", "2"), (sending.Entry("2", 0), "3"),
                              (sending.Entry("2/other", 0), "2/other")):
            for mid, body in ((None, "new"), ("9", "edit"), ("9", None)):
                with self.assertRaises(ValueError):
                    sending.write("fake", entry, source, mid, body, "nonce", connection=forbidden)
        with self.assertRaises(ValueError):
            sending.write("fake", sending.Entry("2", 0), "2", "1/other", None, connection=forbidden)

    def test_the_switch_needs_a_stopped_bridge_and_a_mirrored_channel(self):
        with TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()) as out:
            home = Path(tmp)
            mirror.setup(home, "1")
            with closing(Places(home / "spool", "1")) as places:
                for i, kind in enumerate([0, 2, 15, 11, 0, 5, 13, 16, 12], 2):
                    places.listed([dict(id=str(i), guild_id="1", name="chosen", type=kind,
                                        parent_id="2")], [])
                    if i != 6:
                        places.has(str(i), "chosen")
                # An installed bridge is started under a lock of its own.
                with move.lock(home), mirror.switch_lock(home, running=True):
                    pass
                # Its packing holds only that one, a run by hand only the other.
                for held in (move.lock(home), mirror.switch_lock(home, running=True)):
                    with held:
                        for channel in ("2", "all"):
                            for on in (True, False):
                                with self.assertRaises(mirror.MirrorError):
                                    mirror.send(home, channel, on)
                for bad in ("4", "5", "6", "9", "10", "11", "chosen"):
                    with self.assertRaises((ValueError, mirror.MirrorError), msg=f"accepted {bad}"):
                        mirror.send(home, bad, True)
                self.assertEqual(list(places._db.execute("SELECT * FROM sending")), [])
                mirror.main(["send", tmp, "2"])
                self.assertIn("chosen", out.getvalue())
                self.assertEqual(list(places._db.execute("SELECT channel FROM sending")), [("2",)])
                mirror.main(["send", tmp, "2", "off"])
                self.assertEqual(list(places._db.execute("SELECT * FROM sending")), [])
                for channel in ("3", "7", "8"):
                    mirror.main(["send", tmp, channel])
                mirror.main(["send", tmp, "all"])
                entries = dict(places._db.execute("SELECT channel, line FROM sending"))
                self.assertEqual(set(entries), {"2", "3", "7", "8"})
                self.assertTrue(all(line > 0 for line in entries.values()))
                mirror.main(["send", tmp, "3", "off"])
                mirror.main(["send", tmp, "all"])
                del entries["3"]
                self.assertEqual(dict(places._db.execute("SELECT channel, line FROM sending")), entries)
                mirror.main(["send", tmp, "3"])
                self.assertEqual(places._db.execute(
                    "SELECT starting FROM sending WHERE channel='3'").fetchone(), (1,))
                mirror.main(["send", tmp, "3", "off"])
                mirror.main(["send", tmp, "all", "off"])
                self.assertIn("including individual choices", out.getvalue())
                self.assertEqual(list(places._db.execute("SELECT * FROM sending")), [])
                mirror.main(["send", tmp, "all"])
                self.assertEqual({c for c, in places._db.execute("SELECT channel FROM sending")},
                                 {"2", "3", "7", "8"})

    def test_no_token_in_a_failed_write(self):
        def unavailable(*args, **kwargs):
            raise OSError("unreachable")

        with self.assertRaises(OSError) as failed:
            sending.write("only-for-the-header", sending.Entry("2", 0), "2", None,
                          "text", self.post.nonce(), connection=unavailable)
        self.assertNotIn("only-for-the-header", str(failed.exception))
