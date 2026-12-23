"""A Discord server, from a made-up Discord to a real Lalia profile.

LALIA_BRIDGE names the built program. Nothing here has a
token or opens a connection; the gateway client reads the fake below.
"""

import asyncio
from contextlib import nullcontext, suppress
from datetime import datetime, timedelta, timezone
from email.utils import formatdate
import json
import os
from pathlib import Path
import subprocess
import threading
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import Mock
from urllib.parse import parse_qs, urlsplit

import hegel
from hegel import generators as gs
from websockets.exceptions import ConnectionClosedError

if __package__:
    from . import gateway, inbox, mirror
    from .channels import snowflake
    from .places import Places
    from .test_gateway import BOT, dispatch
else:
    import gateway
    import inbox
    import mirror
    from channels import snowflake
    from places import Places
    from test_gateway import BOT, dispatch


BINARIES = [os.environ.get("LALIA_BRIDGE")]
CHANNEL = "2"  # Older than everything else.
DAY_ONE = datetime(2026, 1, 1, tzinfo=timezone.utc)
CATEGORY, FORUM, THREADS, PRIVATE_THREAD = 4, 15, {11, 12}, 12
AFTER = int(snowflake(time.time_ns() // 1_000_000 - 24 * 3600 * 1000))
MS = 1 << 22
PATIENCE = float(os.environ.get("PATIENCE", 60))  # Seconds until a wrong picture counts as final. Only a failure waits.


class Broken(Exception):
    """The fault that a history asked for."""


# What a message can be, and what Lalia must show of it. None: only the line in
# its place. The second part joins the message as Discord sends it.
RICH = {"type": "rich", "title": "Build", "fields": [{"name": "State", "value": "green"}]}
COPY = {"type": 0, "content": "from afar", "embeds": [], "attachments": [{"id": "8"}]}
LONG = "x" * 2000 + "👩‍👩‍👧" * 400  # The most that Discord takes is 4000 characters.
KINDS = {
    "plain": ("", {}),
    "file": ("[1 file on Discord]", {"attachments": [{"id": "7", "filename": "a", "size": 1}]}),
    "long": (LONG, {"content": LONG}),
    "bot": ("Build\nState: green", {"embeds": [RICH]}),
    "link": ("", {"embeds": [{"type": "link", "title": "said by a site"}]}),
    "rich link": ("", {"embeds": [dict(RICH, title="said by a site")]}),
    "late link": ("", {"embeds": [dict(RICH, title="said by a site")]}),
    "parts": ("in a box", {"components": [
        {"type": 17, "components": [{"type": 10, "content": "in a box"}, {"type": 14}]}]}),
    "webhook": ("", {"webhook_id": "77", "application_id": "78"}),
    "sticker": ("[sticker: Wave]", {"sticker_items": [{"id": "6", "name": "Wave"}]}),
    "poll": ("[poll] When?\n- now", {"poll": {
        "question": {"text": "When?"}, "answers": [{"poll_media": {"text": "now"}}]}}),
    "forward": ("[forwarded]\nfrom afar\n[1 file on Discord]", {
        "message_reference": {"type": 1, "message_id": "5", "channel_id": "6"},
        "message_snapshots": [{"message": COPY}]}),
    "forward of a bot": ("[forwarded]\n" + inbox.ODD, {
        "message_reference": {"type": 1, "message_id": "5", "channel_id": "6"},
        "message_snapshots": [{"message": dict(COPY, content="", attachments=[], embeds=[RICH])}]}),
    "join": ("[joined the server]", {"type": 7}),
    "unknown type": ("", {"type": 99}),
    "no author": (None, {"author": {}}),
    "bad time": (None, {"timestamp": "yesterday"}),
    "bad text": (None, {"content": 7}),
    "half a character": (None, {"content": "\ud83d"}),
    "bad file": (None, {"attachments": [{"id": "x"}]}),
    "bad poll": (None, {"poll": {"question": None}}),
    "too much": (None, {"content": "x" * 300_000}),
}
APPS = {"bot", "parts"}
NO_TEXT = {"poll", "forward", "forward of a bot", "join", "unknown type", "long"}  # Of their own, beside it.


class Discord:
    """A server: what it holds, what it answers, and what it tells a listener."""

    def __init__(self):
        self.messages = {}
        self.first = {}  # The kind and text that each message began with.
        self.where = {}  # The place of each message, also of deleted ones.
        self.names = {"4": ["Ada"], "77": ["Hook"]}
        self.may_show = {}  # Every version's text, for one that became unreadable.
        self.odd = set()
        self.marked = set()  # Changed without an edit time, so Lalia may say "edited".
        self.ever_odd = set()
        self.secret = set()  # In a private place, from before the bot was let in.
        self.later = []  # What happens while the next requests are on their way.
        self.world = threading.RLock()  # Between those and the test's own acts.
        self.unseen = set()  # Written while the bot could not read there.
        self.sent = 0  # Milliseconds since the beginning.
        self.places = {}
        self.titles = {}  # Every name of a place.
        self.lines = {}  # The lines that a read of ours allows.
        self.begun = []  # When the bridge may have begun. An answer can get lost.
        self.cut = set()  # Perhaps made in Lalia, by a session that ended there.
        self.private = []  # What the bridge said about private channels.
        self.troubles = []  # What the next requests meet.
        self.lock = threading.Lock()  # The gateway client has a thread of its own.
        self.wire = None
        self.told = False
        self.end()
        self.open(CHANNEL, 0, "general")

    def clock(self):
        return time_of(AFTER) + self.sent

    def answered(self):
        """The end of the second that an answer of now names."""
        return (self.clock() // 1000 + 1) * 1000

    def new_id(self):
        self.sent += 1
        return str(AFTER + self.sent * MS)

    # Places.

    def open(self, place, kind, name, parent=None, *, private=False, hidden=False):
        self.places[place] = {
            "id": place, "type": kind, "name": name, "parent_id": parent, "guild_id": "1",
            # Closed to everyone, whose role has the server's ID, or to one role.
            "permission_overwrites": [{"id": "1" if int(place) // MS % 2 else "7", "type": 0,
                                       "allow": "0", "deny": "1024"}] if private else [], "hidden": hidden, "archived": None}
        self.titles[place] = [name]
        self.hint("CHANNEL_CREATE" if parent is None else "THREAD_CREATE", place)

    def hint(self, name, place):
        # What it says of the place is wrong. It may only make the bridge ask.
        if not self.closed(place) or name.startswith("GUILD"):
            self.tell(name, {"id": place, "guild_id": "1", "name": "from a hint"})

    def home(self, place):
        return self.places[place]["parent_id"] or place

    def closed(self, place):
        home = self.places.get(self.home(place)) if place in self.places else None
        return home is None or home["hidden"]

    def hide(self, place, hidden):
        """A right is taken from the bot, or given. Only the event says so."""
        self.places[place]["hidden"] = hidden
        if not hidden:
            self.unseen -= {mid for mid, at in self.where.items() if self.home(at) == place}
        event = "GUILD_ROLE_UPDATE" if int(place) // MS % 2 else "CHANNEL_UPDATE"
        self.tell(event, {"id": place, "guild_id": "1", "flags": 1 << 17})

    def rename(self, place, name):
        self.places[place]["name"] = name
        if name != BAD_NAME or self.places[place]["parent_id"]:
            self.titles[place].append(name)
        self.hint("THREAD_UPDATE" if self.places[place]["parent_id"] else "CHANNEL_UPDATE", place)

    def archive(self, place):
        self.sent += 1
        self.places[place]["archived"] = self.iso(self.clock())
        self.hint("THREAD_UPDATE", place)

    def remove(self, place):
        """Of a channel that is gone, Lalia keeps what it has."""
        self.places[place]["hidden"] = self.places[place]["gone"] = True
        self.tell("CHANNEL_DELETE", {"id": place, "guild_id": "1"})

    @staticmethod
    def iso(ms):
        return (datetime(1970, 1, 1, tzinfo=timezone.utc) + timedelta(milliseconds=ms)).isoformat()

    def end(self):
        """The session is over. Discord forgets what it would have repeated."""
        self.log = None

    def tell(self, name, data):
        if "channel_id" in data and self.closed(data["channel_id"]):
            return
        with self.lock:
            if self.log is not None:
                frame = dispatch(len(self.log) + 1, name, data)
                self.log.append(frame)
                self.put(frame)

    def put(self, frame):
        if self.wire is not None:
            with suppress(RuntimeError):  # It has just ended, and hears nothing.
                self.loop.call_soon_threadsafe(self.wire.put_nowait, frame)

    def leave(self, how):
        """The connection ends. What happens next is only repeated to a session."""
        with self.lock:
            if self.log is None:
                return
            if how == "end":
                self.end()
            self.put({"cut": None, "reconnect": {"op": 7}, "end": {"op": 9, "d": False}}[how])
            self.wire = None

    def note(self, mid, kind, text):
        """Remember what Lalia must show now."""
        own, _ = KINDS[kind]
        (self.odd.add if own is None else self.odd.discard)(mid)
        if own is None:
            self.ever_odd.add(mid)
        self.may_show.setdefault(mid, []).append(
            inbox.ODD if own is None else
            "\n".join(part for part in (text, own) if part) or inbox.ODD)

    def raw(self, mid, kind, text):
        message = {
            "id": mid, "channel_id": self.where.get(mid, CHANNEL), "webhook_id": None, "type": 0,
            "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": None, "embeds": [],
            "author": {"id": "4", "username": self.names["4"][-1]}, "content": text,
            "attachments": [], **KINDS[kind][1]}
        if kind in APPS:
            message["author"]["bot"] = True
        if kind == "webhook":
            message["author"] = {"id": "77", "username": self.names["77"][-1]}
        return message

    def post(self, kind, text, reply_to, place=CHANNEL, mid=None):
        mid = mid or self.new_id()
        self.where[mid] = place
        if self.closed(place):
            self.unseen.add(mid)
            home = self.home(place)
            if self.places[home]["permission_overwrites"] and home not in self.lines:
                self.secret.add(mid)
        if self.places[place]["archived"]:
            self.places[place]["archived"] = None
            self.hint("THREAD_UPDATE", place)
        text = "" if kind in NO_TEXT else text
        self.first[mid] = kind, text
        message = self.messages[mid] = self.raw(mid, kind, text)
        if reply_to and "message_reference" not in message:
            message["message_reference"] = {"message_id": reply_to}
        self.note(mid, kind, text)
        # Discord looks at a link later than it tells of the message.
        told = dict(message, embeds=[]) if kind == "late link" else message
        self.tell("MESSAGE_CREATE", dict(told, guild_id="1"))

    def edit(self, mid, text, kind=None, partial=False):
        """Another kind is a message that can be read no more, or again."""
        self.sent += 1  # No two edits have the same time.
        stamp = (DAY_ONE + timedelta(seconds=self.sent)).isoformat()
        old, kind = self.messages[mid], kind or self.first[mid][0]
        text = "" if kind in NO_TEXT else text
        new = dict(self.raw(mid, kind, text), edited_timestamp=stamp)
        if "message_reference" in old:
            new.setdefault("message_reference", old["message_reference"])
        self.messages[mid] = new
        self.note(mid, kind, text)
        told = {key: new[key] for key in ("id", "channel_id", "content")} if partial else new
        self.tell("MESSAGE_UPDATE", dict(told, guild_id="1"))

    def drop_file(self, mid):
        """A change that has no edit time."""
        if self.first[mid][0] == "file" and mid not in self.odd:
            self.messages[mid] = dict(self.messages[mid], attachments=[])
            self.marked.add(mid)
            self.may_show[mid].append(self.messages[mid]["content"] or inbox.ODD)
            self.tell("MESSAGE_UPDATE", dict(self.messages[mid], guild_id="1"))

    def delete(self, mid):
        del self.messages[mid]
        self.tell("MESSAGE_DELETE", {
            "id": mid, "channel_id": self.where[mid], "guild_id": "1"})

    # The two ways in, as gateway.py uses them.

    def request(self, token, path):
        """One web request, in a thread. The client above it is the real one."""
        with self.world:
            if self.later:
                self.later.pop(0)()
        trouble = self.troubles.pop() if self.troubles else None
        if trouble == "lost":
            raise ConnectionResetError
        if trouble is not None:
            status, wait = trouble
            return status, {"Retry-After": wait}, b"an error page"
        with self.world:
            status, body = self.answer(path)
            date = formatdate(self.clock() / 1000, usegmt=True)
        self.told = self.told and status != 200
        return status, {"Date": date}, json.dumps(body).encode()

    def answer(self, path):
        url = urlsplit(path)
        query = {key: value for key, (value,) in parse_qs(url.query).items()}
        match url.path.split("/")[1:]:
            case ["gateway", "bot"]:
                return 200, BOT
            case ["guilds", "1", "channels"]:
                if not self.lines:  # Else an earlier answer was saved before those.
                    self.begun.append(snowflake(self.answered()))
                # It leaves the hidden ones out, or disguises them.
                return 200, [self.known(p) for p in self.places.values()
                             if p["parent_id"] is None and "gone" not in p
                             and not (p["hidden"] and int(p["id"]) // MS % 2)]
            case ["guilds", "1", "threads", "active"]:
                return 200, {"threads": [self.known(p) for p in self.threads()
                                         if not p["archived"] and not self.closed(p["id"])]}
            case ["channels", place, *_] if place not in self.places or "gone" in self.places[
                    self.home(place)]:
                return 404, {"code": 10003}
            case ["channels", place, *_] if self.closed(place):
                return 403, {"code": 50001}
            case ["channels", place]:
                return 200, self.known(self.places[place])
            case ["channels", place, "threads", "archived", "public"]:
                self.allow(place)
                old = sorted((p for p in self.threads()
                              if p["archived"] and p["parent_id"] == place
                              and p["type"] != PRIVATE_THREAD
                              and p["archived"] < query.get("before", "9")),
                             key=lambda p: p["archived"], reverse=True)
                return 200, {"threads": [self.known(p) for p in old[:2]], "has_more": len(old) > 2}
            case ["channels", place, "messages", mid]:
                found = self.messages.get(mid)
                if found is None or found["channel_id"] != place:
                    return 404, {"code": 10008}
                return 200, found
            case ["channels", place, "messages"]:
                return 200, self.page(place, {key: int(value) for key, value in query.items()})

    def allow(self, place):
        """A read that may set the line of this place."""
        public = not self.places[place]["permission_overwrites"]
        self.lines.setdefault(place, set()).update(
            str(int(place) - 1) if public and int(place) > int(begun)
            else snowflake(self.answered()) for begun in self.begun)

    def threads(self):
        return [p for p in self.places.values() if p["type"] in THREADS]

    def known(self, place):
        """As Discord describes it."""
        if self.closed(place["id"]):
            return {"id": place["id"], "type": place["type"], "name": "___hidden___",
                    "guild_id": "1",
                    "flags": 1 << 17, "permission_overwrites": []}
        return {**place, "thread_metadata": {"archive_timestamp": place["archived"]},
                "last_message_id": None}

    def page(self, place, query):
        messages = dict(self.messages)
        ids = sorted((int(mid) for mid, m in messages.items() if m["channel_id"] == place),
                     reverse=True)
        if "after" in query:
            ids = [i for i in ids if i > query["after"]][-query["limit"]:]
        else:
            if "before" not in query:  # The first read of a place, or of a new session.
                self.allow(self.home(place))
            ids = [i for i in ids if i < query.get("before", 2**64)][:query["limit"]]
        return [messages[str(i)] for i in ids]

    def connect(self, url):
        return nullcontext(Connection(self))

    async def sleep(self, delay):
        await asyncio.sleep(0)

    async def patience(self, delay):
        """Between web requests, no long wait may be silent."""
        assert delay <= 5 or self.told, "a silent wait"
        await asyncio.sleep(0)

    def wrong_answer(self, mid, parent, line):
        """Whether a message, when it is written, answers what Discord says. In
        a thread it answers at least the beginning."""
        place, m = self.where[mid], self.messages.get(mid)
        if m is None or mid in self.ever_odd:
            return False  # Deleted meanwhile, or its answer could not be read either.
        if named := m.get("message_reference", {}).get("message_id"):
            return parent != named and self.first[mid][0] not in NO_TEXT
        if self.places[place]["type"] not in THREADS:
            return parent != "-"
        if place in self.messages and self.where[place] != place and int(place) > int(line):
            return parent != place
        before = [int(old) for old, other in self.messages.items() if self.where[old] == place
                  and int(line) < int(old) < int(mid) and other["type"] != 21]
        return parent == "-" and bool(before)

    def wrong(self, places, names, shown):
        """The first difference between Discord and Lalia. shown has the rows of
        each channel, oldest first, and names what Lalia calls them."""
        with self.world:
            return self.wrong_now(places, names, shown)

    def wrong_now(self, places, names, shown):
        secret = {time_of(mid) for mid in self.secret}
        if told := [row for rows in shown.values() for row in rows if row[0] in secret]:
            return "a secret", told
        lines = {place: row[4] for place in self.places
                 if self.places[place]["parent_id"] is None
                 and (row := places._place(place)) and row[4]}
        for place, line in lines.items():
            if line not in self.lines.get(place, ()):
                return "a line from no allowed read", place, line, self.lines
        for place, about in self.places.items():
            if (about["type"] not in (CATEGORY, FORUM, PRIVATE_THREAD) and not self.closed(place)
                    and self.home(place) not in lines):
                return "not read yet", place, about
        made, perhaps = [], []
        for place, line in lines.items():
            may = self.titles[place][-1:]
            if self.closed(place) or self.places[place]["name"] == BAD_NAME:
                may = [*self.titles[place], f"discord {place}"]
            if place in shown:
                made.append(may)
            elif place in self.cut:
                perhaps.append(may)
            must = {mid for mid, m in self.messages.items()
                    if self.home(self.where[mid]) == place and int(mid) > int(line)
                    and self.places[self.where[mid]]["type"] != PRIVATE_THREAD and m["type"] != 21}
            if found := self.wrong_rows(place, shown.get(place, []), must):
                return found
        return None if fit(names, made, perhaps) else ("the wrong names", names, made, perhaps)

    def wrong_rows(self, place, rows, must):
        have = {str(row[0]): row for row in rows}
        want = {str(time_of(mid)): mid for mid in must}
        if self.closed(place):
            # It keeps what it had. What was written since is a secret.
            ever = {str(time_of(mid)): mid for mid, at in self.where.items()
                    if self.home(at) == place and mid not in self.unseen
                    and self.places[at]["type"] != PRIVATE_THREAD}
            if not set(have) <= set(ever):
                return "not to be read", place, have, ever
        elif list(have) != sorted(want):
            return "not the same messages", place, list(have), sorted(want)
        else:
            for at, (_, text, edited) in have.items():
                if found := self.wrong_row(want[at], text, edited):
                    return found
        return None

    def wrong_row(self, mid, text, edited):
        m, versions, odd = self.messages[mid], self.may_show[mid], mid in self.odd
        names = self.names["77" if self.first[mid][0] == "webhook" else "4"]
        title = [""]
        if mid == self.where[mid] and self.places[self.home(mid)]["type"] == FORUM:
            title = [f"[{name}]\n" for name in self.titles[mid]]
        bodies = versions if odd else versions[-1:]
        texts = [f"{name}: {head}{body}" for name in names for head in title for body in bodies]
        if odd:  # A message that could be read before keeps an older text.
            texts += [f"Discord: {head}{inbox.ODD}" for head in title]
        must = m["edited_timestamp"] is not None
        may = must or odd or mid in self.marked
        if text not in texts or edited and not may or must and not edited and not odd:
            return self.first[mid], versions, odd, m["edited_timestamp"], text, edited
        return None


def fit(names, made, perhaps):
    """Whether each name belongs to a channel of its own, and no made one is
    left. Two channels of Discord may have one name."""
    if not names:
        return not made
    name, *rest = names
    return (any(name in may and fit(rest, made[:i] + made[i + 1:], perhaps)
                for i, may in enumerate(made))
            or any(name in may and fit(rest, made, perhaps[:i] + perhaps[i + 1:])
                   for i, may in enumerate(perhaps)))


class Connection:
    def __init__(self, discord):
        self.discord = discord
        self.wire = asyncio.Queue()
        self.wire.put_nowait({"op": 10, "d": {"heartbeat_interval": 41000}})

    async def recv(self):
        frame = await self.wire.get()
        if frame is None:
            raise ConnectionClosedError(None, None)
        return json.dumps(frame)

    async def send(self, data):
        discord, frame = self.discord, json.loads(data)
        with discord.lock:
            if frame["op"] == 2:
                discord.log = [dispatch(1, "READY", {
                    "application": {"id": "41"}, "session_id": "s",
                    "resume_gateway_url": "wss://gateway-a.discord.gg/"})]
                missed = discord.log
            elif frame["op"] == 6 and discord.log is not None:
                seq = frame["d"]["seq"]
                missed = [*discord.log[seq:], dispatch(len(discord.log), "RESUMED", {})]
            elif frame["op"] == 6:
                missed = [{"op": 9, "d": False}]
            else:
                return
            for told in missed:
                self.wire.put_nowait(told)
            if discord.log is not None:
                discord.loop, discord.wire = asyncio.get_running_loop(), self.wire

    async def close(self, code):
        pass


def time_of(mid):
    return (int(mid) >> 22) + 1_420_070_400_000


def program(which, *args):
    return subprocess.run([BINARIES[which], *map(str, args)], check=True,
                          capture_output=True, text=True, timeout=60).stdout.strip()


def network(home):
    """The person, the service in place of the real one, and the bridge."""
    program(0, "found", home, "Person")


BAD_NAME = "not \u202e taken"


@unittest.skipUnless(all(BINARIES), "LALIA_BRIDGE is needed")
class Mirror(unittest.TestCase):
    @hegel.test(test_cases=40, database=False)
    def test_lalia_shows_what_discord_holds(self, tc):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved = {}, {}
            discord = Discord()
            for _ in range(tc.draw(gs.integers(0, 4))):
                self.act_on_place(tc, discord, ("open", "open", "thread"))
            for _ in range(tc.draw(gs.integers(2, 5))):
                self.act(tc, discord)  # While the bridge is off.
                asyncio.run(self.session(tc, discord, home))
            # The last start has no fault, and meets Discord as it is.
            asyncio.run(self.session(None, discord, home))

    def act(self, tc, discord):
        with discord.world:
            self.act_now(tc, discord)

    def act_now(self, tc, discord):
        discord.sent += 1000  # Discord's answers name their time in seconds.
        discord.troubles += tc.draw(gs.lists(gs.sampled_from(
            ((429, "3"), (429, "3600"), (503, "0"), "lost")), max_size=3))
        for _ in range(tc.draw(gs.integers(0, 6))):
            what = tc.draw(gs.sampled_from(
                ("post", "post", "post", "post", "edit", "edit", "break", "file", "name", "delete",
                 "place", "place", "place", "place")))
            if what == "place":
                self.act_on_place(tc, discord)
                continue
            place = tc.draw(gs.sampled_from(
                [p for p, about in discord.places.items() if about["type"] not in (CATEGORY, FORUM)
                 and "gone" not in discord.places[discord.home(p)]] or [None]))
            if place is None:
                continue
            old = [mid for mid, m in discord.messages.items() if m["channel_id"] == place
                   and m["type"] != 21][-20:]
            if what == "name":
                who = tc.draw(gs.sampled_from(("4", "77")))
                discord.names[who].append(f"Name {len(discord.names[who])}")
            elif what == "post" or not old:
                text = tc.draw(gs.sampled_from(("", "one", "two\nlines", "ünï 👩‍👩‍👧 \u202e")))
                kind = tc.draw(gs.sampled_from(("plain", "plain", *KINDS)))
                discord.post(kind, text, tc.draw(gs.sampled_from([None, *old, "5"])), place)
            else:
                mid = tc.draw(gs.sampled_from(old))
                kind, first = discord.first[mid]
                text = tc.draw(gs.sampled_from((first, "three", "")))
                if what == "edit":
                    # An odd message can be read after this. Its kind was only a fault.
                    discord.edit(mid, text, "plain" if KINDS[kind][0] is None else kind,
                                 partial=tc.draw(gs.booleans()))
                elif what == "break":
                    odd = [name for name, (own, _) in KINDS.items() if own is None]
                    discord.edit(mid, text, tc.draw(gs.sampled_from(odd)))
                elif what == "file":
                    discord.drop_file(mid)
                else:
                    discord.delete(mid)

    def act_on_place(self, tc, discord, choice=(
            "open", "open", "thread", "thread", "thread", "hide", "hide", "rename", "rename",
            "archive", "later", "remove", "many", "blink", "busy",
            "let in", "let in")):
        there = [p for p, about in discord.places.items()
                 if "gone" not in discord.places[discord.home(p)]]
        tops = [p for p in there if discord.places[p]["parent_id"] is None]
        what = tc.draw(gs.sampled_from(choice))
        name = f"room {len(discord.places) // 2}"
        place = tc.draw(gs.sampled_from(there or [None]))
        top = tc.draw(gs.sampled_from(tops or [None]))
        if what == "open" or not tops:
            discord.open(discord.new_id(), tc.draw(gs.sampled_from((0, 0, 2, FORUM, FORUM, CATEGORY))),
                         name, private=tc.draw(gs.booleans()),
                         hidden=tc.draw(gs.integers(0, 3)) == 3)
        elif what == "thread" and discord.places[top]["type"] == FORUM:
            thread = discord.new_id()
            discord.open(thread, 11, name, top)
            discord.post("plain", "one", None, thread, mid=thread)
        elif what == "thread" and discord.places[top]["type"] == 0:
            begun = [mid for mid, m in discord.messages.items() if m["channel_id"] == top
                     and mid not in discord.places][-3:]
            begin = tc.draw(gs.sampled_from([None, *begun]))
            private = begin is None and tc.draw(gs.booleans())
            thread = begin or discord.new_id()
            discord.open(thread, PRIVATE_THREAD if private else 11, name, top)
            if begin:
                copy = discord.new_id()
                discord.where[copy] = thread
                discord.messages[copy] = dict(discord.raw(copy, "plain", ""), type=21)
            discord.post("plain", "in a thread", None, thread)
        elif what == "hide":
            discord.hide(top, not discord.places[top]["hidden"])
        elif what == "blink" and not discord.places[top]["hidden"]:
            # The right is gone for a moment, perhaps while a change is on its way.
            old = [mid for mid, m in discord.messages.items() if m["channel_id"] == top
                   and m["type"] != 21 and KINDS[discord.first[mid][0]][0] is not None]
            if old:
                discord.edit(old[-1], "changed", partial=True)
            discord.hide(top, True)
            if discord.places[top]["type"] in (0, 2):
                discord.post("plain", "unseen", None, top)
            discord.hide(top, False)
        elif what == "busy" and discord.places[top]["type"] in (0, FORUM):
            for _ in range(3):  # More than one page.
                thread = discord.new_id()
                discord.open(thread, 11, name, top)
                discord.post("plain", "one", None, thread, mid=thread)
                discord.archive(thread)
        elif what == "let in":
            # Perhaps in the middle of the bridge's first question about it.
            place = discord.new_id()
            discord.open(place, tc.draw(gs.sampled_from((0, 0, 2))), name, private=True)

            def let_in():
                if "gone" in discord.places[place]:
                    return
                discord.hide(place, True)
                discord.post("plain", "a secret", None, place)
                discord.hide(place, False)

            discord.later += [lambda: None] * tc.draw(gs.integers(0, 6)) + [let_in]
        elif what == "rename":
            count = len(discord.titles[place])
            new = tc.draw(gs.sampled_from((f"{discord.titles[place][0]}, {count}", BAD_NAME)))
            discord.rename(place, new)
        elif what == "archive" and discord.places[place]["type"] in THREADS:
            discord.archive(place)
        elif what == "later":
            discord.sent += 100_000
        elif what == "remove" and top != CHANNEL:
            discord.remove(top)
        elif what == "many" and discord.places[top]["type"] == 0:  # More than one page.
            for _ in range(120):
                discord.post("plain", "one", None, top)

    def link(self, text, saved):
        """Note which original a message may name: the one that Discord names, if
        Lalia had it when the message was first saved. saved is None for unknown."""
        match text.split(" "):
            case ["put", _, mid, _, _, parent, _]:
                at = time_of(mid)
                if self.saved.get(at) is True:
                    return  # The link of a saved message stays.
                named = "-" if parent == "-" else str(time_of(parent))
                known = self.saved.get(time_of(parent), False) if parent != "-" else True
                self.links.setdefault(at, set()).update(
                    {True: (named,), False: ("-",), None: (named, "-")}[known])
                self.saved[at] = saved

    async def live(self, ask, places):
        """What Lalia calls its channels, and what stands in them."""
        names = [bytes.fromhex(row.split(" ")[1]).decode() for row in await ask("names")]
        names.remove("General")  # Every network has it.
        shown = {}
        for place, _, made in places._db.execute("SELECT id, parent, made FROM places").fetchall():
            if not made:
                continue
            rows = [row.split(" ") for row in await ask(f"show {place}")]
            rows = [(int(at), gone, bytes.fromhex(text).decode(), edited == "1", reply)
                    for _, at, edited, gone, reply, text in rows]
            for at, _, _, _, reply in rows:
                self.assertIn(reply, self.links[at])
            # Never two of one message, deleted ones included.
            self.assertEqual(len({row[0] for row in rows}), len(rows))
            shown[place] = [(at, text, edited) for at, gone, text, edited, _ in rows if gone == "0"]
        return names, shown

    async def session(self, tc, discord, home):
        """One start of the bridge. It ends in the drawn fault, or when it is told to."""
        fault, count, turns = None, 0, 1
        if tc:
            fault = tc.draw(gs.sampled_from((None, "before", "killed", "after")))
            count = tc.draw(gs.integers(1, 6))
            turns = tc.draw(gs.integers(1, 4))
        places = Places(home / "spool", "1", tell=discord.private.append)
        driver = await mirror.Driver.start(BINARIES[0], "run", home)
        progress = asyncio.Event()
        ask, asked = driver.ask, 0

        async def faulty(text):
            nonlocal asked
            asked += 1
            if text.startswith("put "):
                _, target, mid, _, _, parent, _ = text.split(" ")
                self.assertFalse(discord.wrong_answer(mid, parent, places._place(target)[4]),
                                 (mid, parent, discord.first[mid]))
                if (parent == discord.where[mid] and parent in discord.messages
                        and int(parent) > int(places._place(target)[4])):
                    # Lalia links only to what it has.
                    self.assertIn(time_of(parent), self.saved, "before its beginning")
            self.link(text, None)  # Perhaps saved, also when it is cancelled.
            if text.startswith("channel "):
                discord.cut.add(text.split(" ")[1])
            if fault is None or asked < count:
                answer = await ask(text)
                self.link(text, True)
                progress.set()
                return answer
            if fault == "killed":
                driver.process.stdin.write(text.encode() + b"\n")
                driver.process.kill()
            elif fault == "after":
                await ask(text)
                self.link(text, True)
            raise Broken

        async def collect(notify):
            def tell(what):
                discord.told = True

            rest = gateway._Rest("fake", discord.request, discord.patience, tell)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)

            def news():
                notify()
                progress.set()

            await gateway._run(client, places, news)

        async def person():
            for turn in range(turns):
                if turn:
                    how = tc.draw(gs.sampled_from((None, "cut", "reconnect", "end")))
                    if how:
                        discord.leave(how)
                    self.act(tc, discord)
                with discord.world:
                    while not turn and tc is None and discord.later:
                        discord.later.pop(0)()
                live = [], {}
                with suppress(TimeoutError):
                    async with asyncio.timeout(PATIENCE):
                        while discord.wrong(places, *(live := await self.live(ask, places))):
                            await progress.wait()
                            progress.clear()
                self.assertIsNone(discord.wrong(places, *live))
            raise Broken

        driver.ask = faulty
        try:
            async with asyncio.TaskGroup() as group:
                group.create_task(mirror.mirror(places, driver, collect, lambda _: progress.set()))
                group.create_task(person())
        except* Broken:
            pass
        except* mirror.MirrorError:
            self.assertEqual(fault, "killed")
        finally:
            discord.wire = None
            discord.end()
            await driver.close()
            # An answer that came at the end may not be saved. It is asked for again.
            saved = [place for place, in places._db.execute(
                "SELECT id FROM places WHERE parent IS NULL AND line IS NOT NULL")]
            places.close()
        self.assertEqual(len(discord.private), len(
            [p for p in saved if discord.places[p]["permission_overwrites"]]))

    def test_the_line_stays_until_the_message_can_be_read(self):
        discord = Discord()
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            spool = inbox.Inbox(Path(home) / "spool", "1")
            self.addCleanup(spool.close)

            def content():
                (row,) = spool.pending()
                return row["content"], row["author_name"]

            bad = discord.raw("9", "bad text", "")
            self.assertFalse(spool.ingest(CHANNEL, bad))
            self.assertEqual(spool.pending(), [])
            self.assertTrue(spool.unreadable(CHANNEL, "9"))
            self.assertEqual(content(), (inbox.ODD, "Discord"))
            # Until the full message is here it can be deleted, and only a
            # known message is asked for after a pause.
            for odd in ("bad text", "bad time", "no author", "bad file"):
                self.assertFalse(spool.ingest(CHANNEL, discord.raw("9", odd, "")))
                self.assertEqual(content(), (inbox.ODD, "Discord"))
            self.assertTrue(spool.ingest(CHANNEL, discord.raw("9", "plain", "one")))
            self.assertEqual(content(), ("one", "Ada"))
            self.assertFalse(spool.ingest(CHANNEL, bad))
            self.assertTrue(spool.unreadable(CHANNEL, "9"))
            self.assertEqual(content(), ("one", "Ada"))

    def test_our_own_message_never_gets_a_line(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            spool = inbox.Inbox(Path(home) / "spool", "1")
            self.addCleanup(spool.close)
            spool.identify("41")
            ours = dict(Discord().raw("9", "bad text", ""), webhook_id="77", application_id="41")
            spool.catch_up(CHANNEL, [ours])
            self.assertEqual((spool.pending(), spool.cursor(CHANNEL)), ([], "9"))

    def test_a_long_wait_for_lalia_is_told(self):
        async def check():
            said, process = [], Mock(stdout=asyncio.StreamReader())
            driver = mirror.Driver(process, said.append)
            process.stdout.feed_data(b"ok\n")
            await driver.ask("names")
            driver.patience = 0
            asked = asyncio.create_task(driver.ask("names"))
            while not said:
                await asyncio.sleep(0)
            self.assertFalse(asked.done())
            process.stdout.feed_data(b"name 61\nok\n")
            self.assertEqual((await asked, said), (["name 61"], [mirror.SLOW]))

        asyncio.run(check())

    def test_only_our_server_counts(self):
        discord, asked = Discord(), []
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            client = gateway._Gateway("fake", "1", {}, None, places=places)
            ours = {"channel_id": CHANNEL, "id": "9"}
            for name, data, counts in (
                    ("MESSAGE_CREATE", ours, False),  # Such as one written to the bot alone.
                    ("MESSAGE_CREATE", dict(ours, guild_id="3"), False),
                    ("CHANNEL_CREATE", {"id": "9", "guild_id": "3"}, False),
                    ("CHANNEL_DELETE", {"id": "9", "guild_id": "3"}, False),
                    ("GUILD_DELETE", {"id": "3"}, False),
                    ("GUILD_CREATE", {"id": "3"}, False),
                    ("MESSAGE_CREATE", dict(ours, guild_id="1"), True),
                    ("MESSAGE_CREATE", dict(ours, guild_id="1"), False),  # Once is enough.
                    ("GUILD_DELETE", {"id": "1"}, True),
                    ("GUILD_CREATE", {"id": "1"}, True)):
                asked.append(name)
                client.dispatch(dispatch(len(asked) + 1, name, data))
                self.assertEqual(client.survey.is_set() or not client.events.empty(), counts, asked)
                client.survey.clear()
                while not client.events.empty():
                    client.events.get_nowait()
            known = discord.known(discord.places[CHANNEL])
            for other in ({"guild_id": "3"}, {"guild_id": None}):
                self.assertEqual(places.listed([known | other], []), [])
            del known["guild_id"]
            self.assertEqual(places.listed([known], []), [])

    def test_a_bot_that_is_put_out_waits_until_it_is_back(self):
        discord, said = Discord(), []

        async def check(places):
            back, seen = asyncio.Event(), asyncio.Event()

            def request(token, path):
                if path.startswith("/guilds/") and not back.is_set():
                    return 403, {}, b'{"code": 50001}'
                return discord.request(token, path)

            def tell(what):
                discord.told = True
                said.append(what)
                if what == gateway.LEFT:
                    back.set()
                    discord.tell("GUILD_CREATE", {"id": "1"})

            rest = gateway._Rest("fake", request, discord.patience, tell)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places, tell=tell)

            def news():
                if places.pending():
                    seen.set()

            async with asyncio.timeout(PATIENCE), asyncio.TaskGroup() as group:
                running = group.create_task(gateway._run(client, places, news))
                await back.wait()
                while CHANNEL not in client.channels:
                    await asyncio.sleep(0)
                discord.sent += 1000
                discord.post("plain", "one", None)
                await seen.wait()
                running.cancel()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            asyncio.run(check(places))
        self.assertEqual(said, [gateway.LEFT])

    def test_the_beginning_of_a_thread_goes_before_its_messages(self):
        discord = Discord()

        async def check(places):
            rest = gateway._Rest("fake", discord.request, discord.patience)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)
            async with asyncio.timeout(PATIENCE), asyncio.TaskGroup() as group:
                running = group.create_task(gateway._run(client, places, lambda: None))
                while CHANNEL not in client.channels:
                    await asyncio.sleep(0)
                # The event of the first message is late, and no page has it yet.
                page = discord.page
                discord.page = lambda place, query: [
                    m for m in page(place, query) if place != CHANNEL]
                tell, discord.tell = discord.tell, lambda name, data: None
                discord.sent += 1000
                discord.post("plain", "one", None)
                begun = list(discord.messages)[-1]
                discord.tell = tell
                discord.open(begun, 11, "a thread", CHANNEL)
                discord.post("plain", "two", None, begun)
                answer = list(discord.messages)[-1]
                while not places._db.execute(
                        "SELECT 1 FROM places WHERE id = ? AND reached", (begun,)).fetchone():
                    await asyncio.sleep(0)
                running.cancel()
            self.assertTrue(places.known_page(CHANNEL, begun, begun, 1))
            # An edit moves it back in the queue.
            discord.edit(begun, "three")
            places.ingest(CHANNEL, discord.messages[begun])
            written = []
            while rows := places.pending():
                written += [(row["message_id"], places.answers(row)) for row in rows]
                places.ack(rows)
            self.assertEqual(written, [(begun, None), (answer, begun)])

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            asyncio.run(check(places))

    def test_a_crash_does_not_swallow_the_notice_of_a_private_channel(self):
        discord, told = Discord(), []
        discord.open("8", 0, "staff", private=True)

        def crash(_):
            raise Broken

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            for tell in (crash, told.append, told.append):
                places = Places(Path(home) / "spool", "1", tell=tell)
                try:
                    places.begin(discord.answered())
                    places.listed([discord.known(discord.places["8"])], [])
                    with suppress(Broken):
                        places.allowed("8", discord.answered())
                finally:
                    places.close()
        self.assertEqual(told, ["The bot can read the private channel staff. From now on, "
                                "everybody in Lalia can read it too."])

    def test_a_channel_that_becomes_private_is_named_once(self):
        discord, told = Discord(), []
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1", tell=told.append)
            self.addCleanup(places.close)
            public = discord.known(discord.places[CHANNEL]) | {"name": "plans"}
            closed = public | {"permission_overwrites": [{"id": "7", "type": 0, "deny": "1024"}]}
            places.begin(discord.answered())
            places.listed([public], [])
            places.allowed(CHANNEL, discord.answered())
            self.assertEqual(told, [])
            for _ in range(2):
                places.listed([closed], [])
        self.assertEqual(told, ["The channel plans is private on Discord now. "
                                "Everybody in Lalia can still read it."])

    def test_a_live_message_waits_for_the_beginning_of_its_thread(self):
        discord, written, seen = Discord(), [], threading.Event()
        discord.open("9", 15, "forum")
        thread = discord.new_id()

        async def check(places):
            rest = gateway._Rest("fake", discord.request, discord.patience)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)
            page = discord.page

            def late(place, query):
                answer = page(place, query)
                if place == thread and "after" in query and not seen.is_set():
                    # Its event overtakes this answer.
                    discord.post("plain", "two", None, thread)
                    self.assertTrue(seen.wait(PATIENCE))
                return answer

            def news():
                while rows := places.pending():
                    written.extend((row["message_id"], places.answers(row)) for row in rows)
                    places.ack(rows)
                if len(discord.messages) == 2:
                    second = list(discord.messages)[1]
                    if places.known_page(thread, second, second, 9):
                        seen.set()

            async with asyncio.timeout(PATIENCE), asyncio.TaskGroup() as group:
                running = group.create_task(gateway._run(client, places, news))
                while "9" not in discord.lines:
                    await asyncio.sleep(0)
                discord.sent += 1000
                discord.page = late
                discord.open(thread, 11, "a thread", "9")
                discord.post("plain", "one", None, thread)
                while len(written) < 2:
                    await asyncio.sleep(0)
                running.cancel()
            first, second = discord.messages
            self.assertEqual(written, [(first, None), (second, first)])

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            asyncio.run(check(places))

    def test_a_refused_channel_waits_and_holds_nobody_up(self):
        discord, said, asked = Discord(), [], []
        discord.open("9", 0, "small")
        discord.open("8", 0, "gone")

        class Lalia:
            refuses = {CHANNEL}

            async def ask(self, text):
                what, channel, *_ = text.split(" ")
                asked.append((what, channel))
                return ["no full"] if what == "channel" and channel in self.refuses else []

        async def start(places):
            changed = asyncio.Event()
            task = asyncio.create_task(mirror.deliver(places, changed, Lalia()))
            while places.pending():
                await asyncio.sleep(0)
            task.cancel()
            asked.sort()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            for _ in range(2):  # Asked again at the next start.
                places = Places(Path(home) / "spool", "1", tell=said.append)
                places.listed([discord.known(discord.places[p]) for p in (CHANNEL, "9", "8")], [])
                for place in (CHANNEL, "9"):
                    discord.sent += 1000
                    places.begin(discord.answered())
                    places.allowed(place, discord.answered())
                    discord.sent += 1000
                    mid = discord.new_id()
                    discord.where[mid] = place
                    places.ingest(place, discord.raw(mid, "plain", "one"))
                # One that is gone before it was written makes no channel.
                mid = discord.new_id()
                places.allowed("8", discord.answered())
                discord.where[mid] = "8"
                places.ingest("8", discord.raw(mid, "plain", "one"))
                places.delete("8", [mid])
                asyncio.run(start(places))
                self.assertEqual([row["channel_id"] for row in places.pending()], [])
                self.assertEqual({what for what in asked if what[1] == CHANNEL},
                                 {("channel", CHANNEL)})
                self.assertIn(("put", "9"), asked)
                self.assertNotIn("8", [channel for _, channel in asked])
                self.assertEqual(len(said), 1)
                self.assertIn("general: full", said.pop())
                asked.clear()
                places.close()
            Lalia.refuses = set()
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            asyncio.run(start(places))
            self.assertEqual(asked.count(("put", CHANNEL)), 2)

    def test_a_refusal_signs_nothing_and_tells_no_message(self):
        async def check(home):
            now = time.time_ns() // 1_000_000
            late, large = snowflake(now + 120_000), snowflake(now)
            secret = "a text that no log may hold"
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            await driver.ask(f"channel {CHANNEL} {b'general'.hex()}")
            with self.assertRaises(mirror.MirrorError) as error:
                await driver.ask(f"put {CHANNEL} {late} 61 {secret.encode().hex()} - -")
            await driver.close()
            said = str(error.exception)
            self.assertTrue(said)
            for private in (secret, secret.encode().hex(), late, str(time_of(late))):
                self.assertNotIn(private, said)
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            self.assertEqual(await driver.ask(f"show {CHANNEL}"), [])
            # One that is too large gets a line in its place, and the next one follows.
            # An older text of it stays.
            expected = [f"Discord: {inbox.ODD}", "a: ", "a: small", "a: small"]
            for text in (secret * 15_000, "", "small", secret * 15_000):
                await driver.ask(f"put {CHANNEL} {large} 61 {text.encode().hex() or '-'} - -")
                (row,) = await driver.ask(f"show {CHANNEL}")
                shown = bytes.fromhex(row.split(" ")[-1]).decode()
                self.assertEqual(shown, expected.pop(0))
            await driver.close()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            network(Path(tmp))
            asyncio.run(check(Path(tmp)))


if __name__ == "__main__":
    unittest.main()
