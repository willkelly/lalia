"""The counting run against a made-up Discord. Nothing here opens a connection."""

from contextlib import redirect_stderr, redirect_stdout
from functools import partial
import io
import json
import os
from pathlib import Path
import re
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit

if __package__:
    from . import count, rights
else:
    import count
    import rights


TOKEN = "SECRET-token"
SERVER = "4711"
HIDDEN = [{"id": SERVER, "type": 0, "allow": "0", "deny": str(1 << 10)}]


def message(number, **more):
    """Every word that Discord could give is marked."""
    return {"id": str(number), "channel_id": "1", "type": 0, "content": "SECRET text",
            "timestamp": "2024-01-01T00:00:00+00:00", "edited_timestamp": None,
            "author": {"id": "987654321", "username": "SECRET person", "global_name": "SECRET Ada",
                       "avatar": "SECRET"}, "attachments": [], "embeds": [], "mentions": [], **more}


def messages(many, start=1000):
    return [message(start + n) for n in range(many)]


def thread(number, parent, kind=11, **more):
    return {"id": str(number), "parent_id": str(parent), "type": kind, "name": "SECRET thread",
            "last_message_id": "5", "thread_metadata": {
                "archive_timestamp": f"2024-01-01T00:00:00.{number:06}+00:00"}, **more}


def channel(number, name, kind=0, **more):
    return {"id": str(number), "type": kind, "name": name, "last_message_id": "5",
            "topic": "SECRET topic", **more}


class Discord:
    """Answers one question at a time. A channel without messages here is refused."""

    def __init__(self, channels=(), said=None, active=(), public=(), invited=(), private=()):
        self.channels, self.said = list(channels), said or {}
        self.lists = {"threads/archived/public": public, "threads/archived/private": private,
                      "users/@me/threads/archived/private": invited}
        self.active = list(active)
        self.now, self.slept, self.asked, self.before = 0.0, [], [], []

    def sleep(self, seconds):
        self.slept.append(seconds)
        self.now += seconds

    def __call__(self, token, path):
        assert token == TOKEN
        self.asked.append(path)
        self.now += 0.1
        if self.before:
            answer = self.before.pop(0)
            if isinstance(answer, BaseException):
                raise answer
            if answer:
                return answer
        found = self.answer(path)
        headers = {"X-RateLimit-Remaining": "3"}
        return (403, headers, b'{"message": "SECRET"}') if found is None else (
            200, headers, json.dumps(found).encode())

    def answer(self, path):
        url = urlsplit(path)
        query = {key: value for key, [value] in parse_qs(url.query).items()}
        if url.path == "/applications/@me":
            return {"flags": 1 << 19, "name": "SECRET bot"}
        if url.path == f"/guilds/{SERVER}/channels":
            return self.channels
        if url.path == f"/guilds/{SERVER}/threads/active":
            return {"threads": self.active}
        place, what = re.fullmatch(r"/channels/(\d+)/(.*)", url.path).groups()
        if what == "messages":
            here = self.said.get(int(place))
            if here is None:
                return None
            here = [m for m in here if int(m["id"]) < int(query.get("before", 2**64))]
            return sorted(here, key=lambda m: -int(m["id"]))[:int(query["limit"])]
        found = self.lists[what]
        if found is None:
            return None
        key = ((lambda t: int(t["id"])) if what.startswith("users") else
               (lambda t: t["thread_metadata"]["archive_timestamp"]))
        before = query.get("before")
        if before and what.startswith("users"):
            before = int(before)
        here = sorted((t for t in found if t["parent_id"] == place and (not before or key(t) < before)),
                      key=key, reverse=True)
        limit = int(query["limit"])
        return {"threads": here[:limit], "has_more": len(here) > limit}


class Counting(unittest.TestCase):
    def ran(self, discord, words=(), request=None):
        out, errors = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(errors):
            whole = count.main(list(words), server=lambda _: SERVER + "\n",
                               token=lambda _: TOKEN + "\n", request=request or discord,
                               sleep=discord.sleep, clock=lambda: discord.now)
        self.assertEqual(errors.getvalue(), "")
        for secret in ("SECRET", TOKEN, "987654321"):
            self.assertNotIn(secret, out.getvalue())
        shown, _, block = out.getvalue().partition("--- only numbers: ")
        return whole, shown.splitlines(), block.splitlines()

    def everything(self):
        rich = [
            message(2000, attachments=[
                {"id": "5", "filename": "SECRET.png", "size": 3_000_000, "url": "SECRET"},
                {"id": "6", "filename": "SECRET", "size": 1_000_000}],
                reactions=[{"count": 3, "emoji": {"id": None, "name": "SECRET"}},
                           {"count": 1, "emoji": {"id": "8", "name": "SECRET"}}]),
            message(2001, content="", type=7),
            message(2002, content="", type=99),
            message(2003, content="", sticker_items=[
                {"id": "9", "name": "SECRET", "format_type": 1}]),
            message(2004, author=None),
            message(2005, type="SECRET"),
            message(2006, embeds=[{"type": "rich", "title": "SECRET", "description": "SECRET"}]),
        ]
        return Discord(
            [channel(1, "general"), channel(2, "council", permission_overwrites=HIDDEN),
             channel(3, "locked", permission_overwrites=HIDDEN), channel(4, "help", 15),
             channel(5, "heading", 4), channel(6, "\x1b[31mred\u202e", 2), channel(7, "odd", 77)],
            {1: messages(250) + rich, 2: messages(3), 6: [], 11: messages(130),
             12: messages(4), 13: messages(100), 14: messages(2), 41: messages(1)},
            active=[thread(11, 1, message_count=129), thread(77, 70)],
            public=[thread(12, 1, message_count=9), thread(41, 4), thread(13, 1)],
            invited=[thread(14, 1, 12)], private=[thread(14, 1, 12), thread(15, 1, 12)])

    def test_what_is_counted(self):
        whole, shown, block = self.ran(self.everything())
        self.assertTrue(whole)
        self.assertEqual(shown[2:-1], [
            "general: 257 messages", "  thread 1: 100 messages",
            "  thread 2: 4 messages, but Discord says 9", "  thread 3, private: 2 messages",
            "  thread 4, private: not readable", "  thread 5: 130 messages",
            "council, private: 3 messages", "locked, private: not readable", "help: a forum",
            "  thread 1: 1 messages", "[31mred: nothing, though Discord names a last message"])
        for line in ("counted: everything that was asked for", "the bot may read texts: yes",
                     "channels: 2, not readable: 0", "private channels: 2, not readable: 1",
                     "threads: 4, not readable: 0", "private threads: 2, not readable: 1",
                     "forums: 1, other kinds of channel: 1", "threads above 100 messages: 1",
                     "threads shorter than Discord says: 1",
                     "private threads that the bridge does not find: 1",
                     "threads of channels that Discord did not list: 1",
                     "empty, though Discord names a last message: 1",
                     "messages: 497, channels and threads that were cut off: 0",
                     "by Discord's number of their kind: -1: 1, 0: 494, 7: 1, 99: 1",
                     "messages with reactions: 1, reactions: 4",
                     "messages with files: 1, files: 2, MB: 4"):
            self.assertIn(line, block)
        lines, = (line for line in block if line.startswith("only a line"))
        self.assertIn("99: 1", lines)
        self.assertIn("0: 1", lines)

    def test_the_block_to_paste_has_no_names(self):
        _, shown, block = self.ran(self.everything())
        renamed = self.everything()
        for raw in renamed.channels:
            raw["name"] = "another " + raw["name"]
        _, others, same = self.ran(renamed)
        self.assertNotEqual(shown, others)
        self.assertEqual(block, same)
        self.assertNotIn(SERVER, " ".join(shown + block))

    def test_a_thousand_of_each_or_all(self):
        def discord():
            return Discord([channel(1, "general")], {1: messages(2350)})
        few, all_of_it = discord(), discord()
        self.assertIn("general: 1000 messages or more", self.ran(few)[1])
        self.assertEqual(sum("/messages" in path for path in few.asked), 10)
        whole, shown, block = self.ran(all_of_it, ["all"])
        self.assertIn("general: 2350 messages", shown)
        self.assertIn("messages: 2350, channels and threads that were cut off: 0", block)

    def test_many_archived_threads(self):
        public = [thread(100 + n, 1) for n in range(230)]
        invited = [thread(500 + n, 1, 12) for n in range(120)]
        said = {1: [], **{int(t["id"]): messages(1) for t in public + invited}}
        _, _, block = self.ran(Discord([channel(1, "general")], said, public=public,
                                       invited=invited, private=None))
        self.assertIn("threads: 230, not readable: 0", block)
        self.assertIn("private threads: 120, not readable: 0", block)
        self.assertIn("lists of all private threads refused: 1", block)

    def test_discords_waits_are_obeyed(self):
        discord = Discord([channel(1, "general")], {1: messages(1)})
        discord.before = [
            (429, {"Retry-After": "7.5"}, b"{}"), (429, {}, b'{"retry_after": 2, "message": "SECRET"}'),
            (200, {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset-After": "3"}, b"{}"),
            OSError("SECRET"), (502, {}, b"SECRET")]
        whole, shown, block = self.ran(discord)
        self.assertTrue(whole)
        self.assertEqual([round(s, 3) for s in discord.slept[:5]], [7.5, 2, 3, 1, 2])
        self.assertIn("  Waiting 8 seconds for Discord.", shown)
        self.assertTrue(any(line.endswith("longest: 7.5, refused as too fast: 2") for line in block))

    def test_every_end_prints_what_is_there(self):
        for answer, said in (
                (KeyboardInterrupt(), "Stopped."), (ValueError("SECRET"), "Stopped by a fault: ValueError"),
                ((401, {}, b"SECRET"), rights.REFUSED[401]), ((418, {}, b"SECRET"), "Discord refuses. Status 418."),
                ((200, {}, b"SECRET"), "Stopped by a fault: JSONDecodeError"),
                ((429, {"Retry-After": "nan"}, b""), "Discord named a wait that cannot be right.")):
            with self.subTest(said=said):
                discord = Discord([channel(1, "general"), channel(2, "more")],
                                  {1: messages(150), 2: messages(9)})
                # The rights, two lists and the first page are there.
                discord.before = [None] * 4 + [answer]
                whole, shown, block = self.ran(discord)
                self.assertFalse(whole)
                self.assertIn(said, shown)
                self.assertIn("counted: NOT finished", block)
                self.assertTrue(any(line.startswith("messages: 100,") for line in block))
        for closed, said in ((0, "Discord says nothing about this bot. Is the token right?"),
                             (1, "Discord does not show this server to the bot, or its ID is wrong.")):
            discord = Discord()
            discord.before = [None] * closed + [(404, {}, b"SECRET")]
            self.assertIn(said, self.ran(discord)[1])
        discord = Discord()
        discord.before = [OSError("SECRET")] * 99
        self.assertIn("Discord does not answer.", self.ran(discord)[1])
        self.assertEqual(len(discord.asked), 6)

    def test_a_list_that_repeats_itself_ends(self):
        class Same(Discord):
            def answer(self, path):
                return super().answer(re.sub(r"before=\d+&", "", path))
        whole, shown, _ = self.ran(Same([channel(1, "general")], {1: messages(150)}), ["all"])
        self.assertFalse(whole)
        self.assertIn("Discord gives the same messages again.", shown)

    def test_only_questions_go_out_and_nothing_is_saved(self):
        discord, sent = self.everything(), []

        class Connection:
            def __init__(self, host, timeout):
                sent.append(host)

            def request(self, *args, **more):
                self.method, path = args
                sent.append((self.method, sorted(more)))
                status, self.headers, body = discord(TOKEN, path.removeprefix("/api/v10"))
                self.status, self.read = status, lambda limit: body

            def getresponse(self):
                return self

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as empty:
            old = os.getcwd()
            os.chdir(empty)
            try:
                whole, *_ = self.ran(discord, request=partial(rights.request, connection=Connection))
            finally:
                os.chdir(old)
            self.assertEqual(list(Path(empty).iterdir()), [])
        self.assertTrue(whole)
        self.assertEqual(set(sent[::2]), {"discord.com"})
        self.assertEqual({(method, *more) for method, more in sent[1::2]}, {("GET", "headers")})
        # No other way out, and no file, in the program itself.
        source = Path(count.__file__).read_text()
        for word in ("open(", "socket", "urlopen", "HTTPSConnection", "sqlite", "write(", "Path"):
            self.assertNotIn(word, source)

    def test_no_other_word(self):
        with redirect_stdout(io.StringIO()):
            self.assertFalse(count.main(["everything"], server=self.fail, token=self.fail))


if __name__ == "__main__":
    unittest.main()
