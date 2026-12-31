"""A Discord server, from a made-up Discord to a real Lalia profile.

LALIA_BRIDGE names the built program. Nothing here has a
token or opens a connection; the gateway client reads the fake below.
"""

import asyncio
from contextlib import asynccontextmanager, closing, nullcontext, redirect_stdout, suppress
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from email.utils import formatdate
import errno
from hashlib import file_digest, sha256
import io
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import threading
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import AsyncMock, Mock, patch
from urllib.parse import parse_qs, urlsplit

import hegel
from hegel import HealthCheck
from hegel import generators as gs
from websockets.exceptions import ConnectionClosedError
from websockets.frames import Close

if __package__:
    from . import files as files_module, gateway, inbox, mirror, places as places_module, sending
    from .channels import fitted, shown_name, snowflake
    from .places import Places
    from .saved import Alone, Saved
    from .test_gateway import BOT, dispatch
    from .test_attachments import Host, attachment
    from . import attachments as cdn, live_files
else:
    import files as files_module
    import gateway
    import inbox
    import mirror
    import places as places_module
    import sending
    from channels import fitted, shown_name, snowflake
    from places import Places
    from saved import Alone, Saved
    from test_gateway import BOT, dispatch
    from test_attachments import Host, attachment
    import attachments as cdn
    import live_files


BINARIES = [os.environ.get("LALIA_BRIDGE")]
CHANNEL = "2"  # Older than everything else.
DAY_ONE = datetime(2026, 1, 1, tzinfo=timezone.utc)
CATEGORY, FORUM, THREADS, PRIVATE_THREAD = 4, 15, {11, 12}, 12
AFTER = int(snowflake(time.time_ns() // 1_000_000 - 24 * 3600 * 1000))
MS = 1 << 22
SEND_FAULTS = ("before", "lost", "later page", "no history", "duplicates", "echo", "settled",
               "bad receipt", 400, 403, 429, 503)
PATIENCE = float(os.environ.get("PATIENCE", 60))  # Seconds until a wrong picture counts as final. Only a failure waits.


@asynccontextmanager
async def patiently(test, *shown):
    """What never comes is a wrong answer, with what was there instead."""
    try:
        async with asyncio.timeout(PATIENCE):
            yield
    except TimeoutError:
        test.fail(f"nothing more after {PATIENCE:g} s: {[show() for show in shown]}")


class Broken(Exception):
    """The fault that a history asked for."""


# What a message can be: the fields of `origin` that only this kind has, by the
# numbers of doc/design/bridge-origin.md, and how Discord sends it. None: it
# cannot be read. The text is always Discord's own.
RICH = {"type": "rich", "title": "Build", "fields": [{"name": "State", "value": "green"}]}
COPY = {"type": 0, "content": "from afar", "embeds": [], "attachments": [{"id": "8"}]}
LONG = "x" * 2000 + "👩‍👩‍👧" * 400  # The most that Discord takes is 4000 characters.
FILE = {"id": "7", "filename": "a", "size": 1}
VOICE = {"id": "8", "filename": "b", "size": 2, "content_type": "audio/ogg", "duration_secs": 1.25,
         "description": "a word", "flags": 4, "waveform": "AA"}
PICTURE = {"id": "9", "filename": "c", "size": 3, "content_type": "image/png", "width": 30,
           "height": 20, "description": None, "url": "https://a.example/c"}
KINDS = {
    "plain": ({}, {}),
    "file": ({8: [{0: 7, 1: "a", 2: 1}]}, {"attachments": [FILE]}),
    "files": ({8: [{0: 8, 1: "b", 2: 2, 3: "audio/ogg", 6: 1250, 7: "a word", 8: 4},
                   {0: 9, 1: "c", 2: 3, 3: "image/png", 4: 30, 5: 20}]},
              {"attachments": [VOICE, PICTURE]}),
    "long": ({}, {"content": LONG}),
    "bot": ({3: {0: False}, 9: "Build\nState: green"}, {"embeds": [RICH]}),
    "bot's next card": ({3: {0: False}, 9: "Build\nState: red"}, {"embeds": [
        dict(RICH, fields=[{"name": "State", "value": "red"}])]}),
    "bot's file": ({3: {0: False}, 8: [{0: 7, 1: "a", 2: 1}]}, {"attachments": [FILE]}),
    # A bot that needs time says so first. Its answer is an edit.
    "late answer": ({3: {0: False}, 6: 20}, {"type": 20}),
    "answered": ({3: {0: False}, 6: 20}, {"type": 20}),
    "answered by a card": ({3: {0: False}, 6: 20, 9: "Build\nState: green"},
                           {"type": 20, "embeds": [RICH]}),
    "bot's long card": ({3: {0: False}, 9: "é" * 8190 + "…"},
                        {"embeds": [{"description": "é" * 8193}]}),
    "link": ({}, {"embeds": [{"type": "link", "title": "said by a site"}]}),
    "rich link": ({}, {"embeds": [dict(RICH, title="said by a site")]}),
    "late link": ({}, {"embeds": [dict(RICH, title="said by a site")]}),
    "parts": ({3: {0: False}, 9: "in a box"}, {"components": [
        {"type": 17, "components": [{"type": 10, "content": "in a box"}, {"type": 14}]}]}),
    "webhook": ({3: {0: True, 1: "f0"}}, {"webhook_id": "77", "application_id": "78"}),
    "sticker": ({7: [{0: 6, 1: "Wave", 2: 4}]},
                {"sticker_items": [{"id": "6", "name": "Wave", "format_type": 4}]}),
    "poll": ({9: "[poll] When?\n- now"}, {"poll": {
        "question": {"text": "When?"}, "answers": [{"poll_media": {"text": "now"}}]}}),
    "forward": ({9: "from afar\n[1 file on Discord]"}, {
        "message_reference": {"type": 1, "message_id": "5", "channel_id": "6"},
        "message_snapshots": [{"message": COPY}]}),
    "forward of a bot": ({9: inbox.ODD}, {
        "message_reference": {"type": 1, "message_id": "5", "channel_id": "6"},
        "message_snapshots": [{"message": dict(COPY, content="", attachments=[], embeds=[RICH])}]}),
    "join": ({6: 7}, {"type": 7}),
    "unknown type": ({6: 99}, {"type": 99}),
    "no author": (None, {"author": {}}),
    "bad time": (None, {"timestamp": "yesterday"}),
    "bad text": (None, {"content": 7}),
    "half a character": (None, {"content": "\ud83d"}),
    "bad file": (None, {"attachments": [{"id": "x"}]}),
    "file of odd width": (None, {"attachments": [dict(FILE, width=2**32)]}),
    "bad poll": (None, {"poll": {"question": None}}),
    "too much": (None, {"content": "x" * 300_000}),
}
# What an edit can turn into what. Who wrote it stays.
TURNS = (("plain", "file", "files", "sticker"),
         ("bot", "bot's next card", "bot's file", "bot's long card", "parts"),
         ("late answer", "answered", "answered by a card"))
APPS = {*TURNS[1], *TURNS[2]}
OPTIONAL = ("reactions", "poll", "components", "sticker_items", "message_snapshots")
# What an edit event can leave out, with a text that stays, so that nothing else shows it.
PARTS = {"sticker": "sticker_items", "bot": "embeds", "file": "attachments"}
EMPTY = {"content", "embeds", "attachments", "components", "poll"}  # Without the right to read them.
CONTENT = {7, 8, 9}  # The fixed keys that an edit can replace.
NO_TEXT = {"late answer", "poll", "forward", "forward of a bot", "join", "unknown type", "long"}  # Of their own, beside it.


def uncbor(data):
    """What mirror.cbor wrote, read by the general rules of CBOR."""
    def read(at):
        kind, count = data[at] >> 5, data[at] & 31
        at += 1
        if kind == 7:
            return {20: False, 21: True}[count], at
        if count >= 24:
            size = 1 << count - 24
            count, at = int.from_bytes(data[at:at + size]), at + size
        if kind < 2:
            return (count if kind == 0 else -1 - count), at
        if kind in (2, 3):
            part = data[at:at + count]
            return (part if kind == 2 else part.decode()), at + count
        parts = []
        for _ in range(count * (kind - 3)):  # An array is 4, a map is 5.
            part, at = read(at)
            parts.append(part)
        return (parts if kind == 4 else dict(zip(parts[::2], parts[1::2]))), at
    value, end = read(0)
    assert end == len(data)
    return value


class Discord:
    """A server: what it holds, what it answers, and what it tells a listener."""

    def __init__(self):
        self.messages = {}
        self.first = {}  # The kind and text that each message began with.
        self.where = {}  # The place of each message, also of deleted ones.
        self.names = {"4": ["Ada"], "77": ["Hook"]}
        self.versions = {}  # Of each message: text, fixed and changing part.
        self.odd = set()
        self.own = {}
        self.ever_odd = set()
        self.secret = set()  # In a private place, from before the bot was let in.
        self.later = []  # What happens while the next requests are on their way.
        self.world = threading.RLock()  # Between those and the test's own acts.
        self.had = set()  # Every message that Lalia has shown.
        self.unseen = set()  # Written while the bot could not read there.
        self.blind = self.blinded = False  # Without the right to read messages, now or ever.
        self.glances = []  # What the next requests find of it.
        self.sent = 0  # Milliseconds since the beginning.
        self.history = False  # Whether the owner has asked for the old messages.
        self.copied = None
        self.places = {}
        self.titles = {}  # Every name of a place.
        self.playful = {}  # The name that a person gave it in Lalia, and how many it had here.
        self.perhaps = {}  # As playful, but Lalia may not have it, or a newer one of the bridge.
        self.outrun = {}  # The same, while the bridge is still at it.
        self.asked = {}  # The names that it asked for without hearing that they are there.
        self.rivals = []  # Names that people in Lalia give in the middle of the bridge's own rename.
        self.lines = {}  # The lines that a read of ours allows.
        self.of_before = {}  # The one line that is right where notes were lost and something counted.
        self.stays = {}  # Names in Lalia of which the bridge has no note any more.
        self.begun = []  # When the bridge may have begun. An answer can get lost.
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

    def open(self, place, kind, name, parent=None, *, private=False, hidden=False,
             invited=True):
        self.places[place] = {
            "invited": invited, "id": place, "type": kind, "name": name, "parent_id": parent, "guild_id": "1",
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
        return home is None or home["hidden"] or not self.places[place]["invited"]

    def hide(self, place, hidden):
        """A right is taken from the bot, or given. Only the event says so."""
        self.places[place]["hidden"] = hidden
        if not hidden:
            self.unseen -= {mid for mid, at in self.where.items() if self.home(at) == place
                            and self.places[at]["invited"]}
        event = "GUILD_ROLE_UPDATE" if int(place) // MS % 2 else "CHANNEL_UPDATE"
        self.tell(event, {"id": place, "guild_id": "1", "flags": 1 << 17})

    def rename(self, place, name):
        self.places[place]["name"] = name
        self.places[place]["archived"] = None  # Discord renames no thread that stays archived.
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

    def see(self, may):
        """Whether the bot may read what stands in a message. Nobody tells it."""
        self.blind = not may
        self.blinded |= self.blind

    def seen(self, message):
        if not self.blind:
            return message
        return {key: part if key not in EMPTY else type(part)() if part else part
                for key, part in message.items()}

    def tell(self, name, data):
        if "channel_id" in data and self.closed(data["channel_id"]):
            return
        data = self.seen(data)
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

    def note(self, mid, own):
        """Remember what Lalia must keep now. own: what only this kind has."""
        self.own[mid] = own
        (self.odd.add if own is None else self.odd.discard)(mid)
        versions, m = self.versions.setdefault(mid, []), self.messages[mid]
        if own is None:
            self.ever_odd.add(mid)
            return
        fixed = {0: int(mid), 1: int(m["author"]["id"]), **own}
        if self.places[self.where[mid]]["parent_id"]:
            fixed[4] = int(self.where[mid])
        if ref := m.get("message_reference"):
            fixed[5] = {0: int(ref["message_id"])}
            if ref["channel_id"] != self.where[mid]:
                fixed[5][1] = int(ref["channel_id"])
            if ref.get("type") == 1:
                fixed[5][2] = True
        if not m["content"] and not CONTENT & own.keys() and own.get(6) != 7:
            fixed[9] = inbox.ODD
        now = {}
        if m["edited_timestamp"]:
            now[32] = round(datetime.fromisoformat(m["edited_timestamp"]).timestamp() * 1000)
        if m.get("reactions"):
            now[33] = [{1: "👍", 2: m["reactions"][0]["count"]}, {0: 60, 1: "wave", 2: 1}]
        versions.append((m["content"], fixed, now))

    def raw(self, mid, kind, text):
        message = {
            "id": mid, "channel_id": self.where.get(mid, CHANNEL), "webhook_id": None, "type": 0,
            "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": None, "embeds": [],
            "author": {"id": "4", "username": self.names["4"][-1]}, "content": text,
            "attachments": [], **KINDS[kind][1]}
        if kind in APPS:
            message["author"]["bot"] = True
        if kind == "webhook":
            message["author"] = {"id": "77", "username": self.names["77"][-1], "avatar": "f0"}
        return message

    def post(self, kind, text, reply_to, place=CHANNEL, mid=None):
        mid = mid or self.new_id()
        self.where[mid] = place
        if self.closed(place):
            self.unseen.add(mid)
            home = self.home(place)
            if (self.places[home]["permission_overwrites"] and home not in self.lines
                    or not self.places[place]["invited"]):
                self.secret.add(mid)
        if self.places[place]["archived"]:
            self.places[place]["archived"] = None
            self.hint("THREAD_UPDATE", place)
        text = "" if kind in NO_TEXT else text
        self.first[mid] = kind, text
        message = self.messages[mid] = self.raw(mid, kind, text)
        if reply_to and "message_reference" not in message:
            message["message_reference"] = {"message_id": reply_to, "channel_id": place}
        self.note(mid, KINDS[kind][0])
        # Discord looks at a link later than it tells of the message.
        told = dict(message, embeds=[]) if kind == "late link" else message
        self.tell("MESSAGE_CREATE", dict(told, guild_id="1"))
        return mid

    def edit(self, mid, text, kind=None, partial=""):
        """Another kind is a message that can be read no more, or again.
        partial: what the event leaves out, though the message has it: some, most, or this part."""
        self.sent += 1  # No two edits have the same time.
        stamp = (DAY_ONE + timedelta(seconds=self.sent)).isoformat()
        old, kind = self.messages[mid], kind or self.first[mid][0]
        text = "" if kind in NO_TEXT else text
        new = dict(self.raw(mid, kind, text), edited_timestamp=stamp)
        if "message_reference" in old:
            new.setdefault("message_reference", old["message_reference"])
        if "reactions" in old:
            new["reactions"] = old["reactions"]
        self.messages[mid] = new
        self.note(mid, KINDS[kind][0])
        told = {key: new[key] for key in ("id", "channel_id", "content")} if partial == "most" else {
            key: part for key, part in new.items()
            if key != partial and (partial != "some" or key not in OPTIONAL)}
        self.tell("MESSAGE_UPDATE", dict(told, guild_id="1"))

    def touch(self, mid, what):
        """A change that has no edit time."""
        own = self.own[mid]
        if own is None or what == "file" and 8 not in own:
            return
        m = self.messages[mid] = dict(self.messages[mid])
        if what == "file":
            m["attachments"] = []
        else:
            count = (m.get("reactions") or [{"count": 0}])[0]["count"] + 1
            m["reactions"] = [] if count > 3 else [
                {"emoji": {"id": None, "name": "👍"}, "count": count},
                {"emoji": {"id": "60", "name": "wave"}, "count": 1}]
        self.note(mid, own if m["attachments"] else {
            key: part for key, part in own.items() if key != 8})
        self.tell("MESSAGE_UPDATE", dict(m, guild_id="1"))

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
            if self.glances:  # One that gets lost finds nothing.
                self.see(self.glances.pop(0))
            status, body = self.answer(path)
            date = formatdate(self.clock() / 1000, usegmt=True)
        self.told = self.told and status != 200
        return status, {"Date": date}, json.dumps(body).encode()

    def bot(self, method, path, data):
        """Discord stores the message, drops the nonce from history, and
        may deliver the live echo before the HTTP client sees the answer."""
        _, api, version, channels, place, messages, *target = path.split("/")
        assert (api, version, channels, messages) == ("api", "v10", "channels", "messages")
        assert place in self.places and self.places[place]["type"] in (0, 2, 5, 13)
        assert not self.closed(place) and "gone" not in self.places[place]
        if method == "DELETE":
            mid, = target
            if mid not in self.messages:
                return 404, {"code": 10008}
            self.delete(mid)
            return 204, {}
        assert data["allowed_mentions"] == {"parse": [], "replied_user": False}
        assert "flags" not in data
        if method == "POST":
            assert not target and data["enforce_nonce"] and len(data["nonce"]) <= 25
            ref = data.get("message_reference")
            if ref:
                assert ref["fail_if_not_exists"]
                if ref["message_id"] not in self.messages:
                    return 400, {"code": 50035, "errors": {"message_reference": {}}}
            mid = self.new_id()
            self.where[mid] = place
            self.messages[mid] = dict(self.raw(mid, "plain", ""), author={"id": "42", "bot": True})
            if ref:
                self.messages[mid]["message_reference"] = ref
        else:
            assert method == "PATCH" and "message_reference" not in data
            mid, = target
            if mid not in self.messages:
                return 404, {"code": 10008}
        message = self.messages[mid]
        assert message["channel_id"] == place
        message["content"] = data["content"].replace("\r\n", "\n").replace("\r", "\n").strip()
        return 200, dict(message, nonce=data.get("nonce"))

    def answer(self, path):
        url = urlsplit(path)
        query = {key: value for key, (value,) in parse_qs(url.query).items()}
        match url.path.split("/")[1:]:
            case ["applications", "@me"]:
                return 200, {"id": "41", "flags": 1 << 23 | (0 if self.blind else 1 << 19)}
            case ["gateway", "bot"]:
                return 200, BOT
            case ["guilds", "1", "channels"]:
                if not {*self.lines} - {*self.of_before}:  # Else an earlier answer was saved before those.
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
            case ["channels", place, "users", "@me", "threads", "archived", "private"]:
                old = sorted((p for p in self.threads()
                              if p["archived"] and p["parent_id"] == place
                              and p["type"] == PRIVATE_THREAD and p["invited"]
                              and int(p["id"]) < int(query.get("before", 2**64))),
                             key=lambda p: int(p["id"]), reverse=True)
                return 200, {"threads": [self.known(p) for p in old[:2]], "has_more": len(old) > 2}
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
                return 200, self.seen(found)
            case ["channels", place, "messages"]:
                return 200, self.page(place, {key: int(value) for key, value in query.items()})

    def allow(self, place):
        """A read that may set the line of this place."""
        if place in self.of_before:
            return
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
        return [self.seen(messages[str(i)]) for i in ids]

    def connect(self, url):
        return nullcontext(Connection(self))

    async def sleep(self, delay):
        await asyncio.sleep(0)

    async def patience(self, delay):
        """Between web requests, no long wait may be silent."""
        assert delay <= 5 or self.told, "a silent wait"
        await asyncio.sleep(0)

    def whole(self, place):
        """Whether Lalia must also have what is older than the line."""
        return self.history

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
        if parent != "-" and int(parent) > int(mid):
            return True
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
        secret = {time_of(mid) for mid in self.secret
                  if not self.history or not self.places[self.where[mid]]["invited"]}
        if told := [row for rows in shown.values() for row in rows if row[0] in secret]:
            return "a secret", told
        lines = {place: row[4] for place in self.places
                 if self.places[place]["parent_id"] is None
                 and (row := places._place(place)) and row[4]}
        for place, line in lines.items():
            if line not in self.lines.get(place, ()):
                return "a line from no allowed read", place, line, self.lines
        for place, about in self.places.items():
            if (about["type"] not in (CATEGORY, FORUM) and not self.closed(place)
                    and self.home(place) not in lines):
                return "not read yet", place, about
        for place, line in lines.items():
            if place not in names:
                return "not made", place, names
            if names[place] not in self.may_be_called(place):
                return "the wrong name", place, names[place], self.may_be_called(place)
            must = {mid for mid, m in self.messages.items()
                    if self.home(self.where[mid]) == place and (int(mid) > int(line) or self.whole(place))
                    and self.places[self.where[mid]]["invited"] and m["type"] != 21}
            if found := self.wrong_rows(place, shown.get(place, []), must):
                return found
        return None

    def settled(self, places):
        """The places where a name is in doubt, but the bridge renames no more."""
        return [place for place in self.perhaps if not self.closed(place)
                and place not in places.unnamed() and places.name(place) == self.places[place]["name"]]

    def settle(self, settled, names):
        """From now on one name is right there: the one that Lalia has."""
        for place in settled:
            perhaps = self.perhaps.pop(place)
            if names[place] in perhaps:
                self.playful[place] = names[place], perhaps[names[place]]

    async def ask_lalia(self, places, ask, text):
        answer = await ask(text)
        # After a lost spool, have() takes the name on Discord when Lalia
        # answers. A new list can arrive while the question is in flight.
        place = text.removeprefix("called ")
        if place != text and place in self.stays:
            if places._db.execute("SELECT 1 FROM names WHERE id = ?", (place,)).fetchone():
                del self.stays[place]
            else:
                with self.world:
                    name = shown_name(places.name(place), place)
                    last = max(n for n, title in enumerate(self.titles[place], 1)
                               if shown_name(title, place) == name)
                    self.playful[place] = self.stays[place], last
        return answer

    def may_be_called(self, place):
        """The newest name, wherever it was given."""
        titles = [fitted(shown_name(name, place), place, self.name_room)
                  for name in self.titles[place]]
        perhaps = {name for name, count in self.perhaps.get(place, {}).items()
                   if self.closed(place) or titles[-1] == titles[count - 1]}
        given, count = self.playful.get(place, (None, 0))
        later = titles[count:]
        if self.closed(place):  # What happened since is unknown.
            return {*titles, given, *perhaps}
        if given is None or later and later[-1] != titles[count - 1]:
            return {titles[-1], *perhaps}
        # It may have changed on Discord and back while nobody looked.
        return {given, titles[-1], *perhaps} if later else {given, *perhaps}

    def wrong_rows(self, place, rows, must):
        have = {str(row[0]): row for row in rows}
        want = {str(time_of(mid)): mid for mid in must}
        if self.closed(place):
            # It keeps what it had. What was written since is a secret.
            ever = {str(time_of(mid)): mid for mid, at in self.where.items()
                    if self.home(at) == place and mid not in self.unseen
                    and self.places[at]["invited"]}
            if not set(have) <= set(ever):
                return "not to be read", place, have, ever
            if gone := (self.had & must) - {want.get(at) for at in have}:
                return "a refusal took it away", place, gone
        elif list(have) != sorted(want):
            return "not the same messages", place, list(have), sorted(want)
        else:
            for at, (_, text, kept) in have.items():
                if found := self.wrong_row(want[at], text, kept):
                    return found
            self.had |= must
        return None

    def wrong_row(self, mid, text, kept):
        """All is Discord's of now, but the writer and the kind may be those
        that it gave at any time."""
        versions, odd = self.versions[mid], mid in self.odd
        title = [None]
        if mid == self.where[mid] and self.places[self.home(mid)]["type"] == FORUM:
            title = self.titles[mid][0 if odd else -1:]
        fixed = {key: part for key, part in kept.items() if key < 32}
        now = {key: part for key, part in kept.items() if key >= 32}
        right = now.pop(34, None) in title
        def content(fixed):
            return {key: part for key, part in fixed.items() if key in CONTENT}

        line = {0: int(mid), 9: inbox.ODD}
        if self.places[self.where[mid]]["parent_id"]:
            line[4] = int(self.where[mid])
        if odd and (text, fixed, now) == ("", line, {}):
            pass
        else:  # A message that could be read before keeps an older text.
            right &= fixed.pop(2, None) in self.names[str(fixed.get(1, 4))]
            here = [(v[0], content(v[1]), v[2]) for v in versions[0 if odd else -1:]]
            right &= (text, content(fixed), now) in here
            who = [{key: part for key, part in f.items() if key not in CONTENT}
                   for f in (fixed, *(v[1] for v in versions))]
            right &= who[0] in who[1:]
        return None if right else (self.first[mid], versions, odd, title, text, kept)


class Connection:
    def __init__(self, discord):
        self.discord = discord
        self.code = None
        self.wire = asyncio.Queue()
        self.wire.put_nowait({"op": 10, "d": {"heartbeat_interval": 41000}})

    async def recv(self):
        frame = await self.wire.get()
        if frame is None:
            raise ConnectionClosedError(self.code, None)
        return json.dumps(frame)

    async def send(self, data):
        discord, frame = self.discord, json.loads(data)
        with discord.lock:
            if frame["op"] == 2 and discord.blind:
                self.wire.put_nowait(None)
                self.code = Close(4014, "")
                return
            if frame["op"] == 2:
                discord.log = [dispatch(1, "READY", {
                    "user": {"id": "42"},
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


# Each stands for a rule of names that somebody could think of.
NAMES = ("not \u202e taken", "\u200b", "\u3164", "🎉", "general", "General", "#1 fans", "@here",
         "native-x", "www.a.example", "👩‍👩‍👧" * 14, "é" * 100, "🇩🇪" * 50,
         "", " \u2060 ", "\x00\x7f", "two\nlines\x85", "x" * 400, "\u2067turned\u2069")


class Attachments(unittest.TestCase):
    """One spool across the history. The API, file host and signing device are synthetic."""

    def places(self, tell):
        places = Places(self.home / "spool", "1", tell=tell)
        places.listed([{"guild_id": "1", "id": CHANNEL, "type": 0, "name": "general"}], [])
        places.has(CHANNEL, "general")
        return places

    def setup_archive(self, home):
        self.home = Path(home)
        self.folder = self.home / "archive"
        self.folder.mkdir()
        (self.folder / "manifest-2026-01-01.jsonl").write_bytes(
            b'{"channel_id":"2","message_id":"1","attachment_id":"5","status":"failed"}\n')

    @hegel.test(test_cases=35, database=False, suppress_health_check=[HealthCheck.too_slow])
    def history(self, tc):
        kinds = ("plain", "expired", "gone", "refused", "redirect", "broken", "large")
        faults = ("none", "away", "full", "reading", "linked", "listed", "given", "marked")
        steps = [(tc.draw(gs.sampled_from(("arrive", "edit", "delete", "move"))),
                  tc.draw(gs.lists(gs.sampled_from(kinds), min_size=1, max_size=3)),
                  tc.draw(gs.sampled_from(faults))) for _ in range(tc.draw(gs.integers(1, 7)))]
        with TemporaryDirectory() as home:
            self.setup_archive(home)
            asyncio.run(self.play(steps))

    def test_file_history(self):
        self.history()

    def test_refused_is_tried_again_only_at_the_next_start(self):
        with TemporaryDirectory() as home:
            self.setup_archive(home)
            lookups = asyncio.run(self.play([
                ("arrive", ["refused"], "repeat"),
                ("restart", [], "repeat"),
                ("allow", [], "none")]))
            self.assertEqual(lookups, [(0, "1000"), (1, "1000"), (2, "1000")])

    def test_too_large_is_counted_once_and_never_retried(self):
        async def run():
            host = Host(b"12345")
            driver = Mock(files=AsyncMock())
            for first in (True, False):
                done, told = asyncio.Event(), []

                def tell(text):
                    told.append(text)
                    if "cannot come" in text:
                        done.set()

                with closing(self.places(tell)) as places:
                    live = live_files.LiveFiles(places, files_module.SavedFiles(self.folder),
                                                self.home / "spool", connection=host)
                    live.connected(self.fail)
                    if first:
                        items = [attachment("7", 5), attachment("8", 1)]
                        places.ingest(CHANNEL, dict(Discord().raw("111", "plain", "x"), attachments=items))
                        places.ack(places.pending())
                    async with patiently(self, lambda: told), asyncio.TaskGroup() as group:
                        task = group.create_task(live.run(driver, AsyncMock()))
                        await done.wait()
                        task.cancel()
                    self.assertIn("0 still to do, 2 cannot come; 2: too large", told[-1])
                    self.assertEqual(host.calls, [
                        ("cdn.discordapp.com", "GET", "/attachments/2/8/original?signature=abc",
                         {"User-Agent": gateway.rights.USER_AGENT})])
                    driver.files.assert_not_called()
                    self.assertFalse(list((self.folder / cdn.PARTS).iterdir()))
                    self.assertFalse(list((self.home / "spool").glob("attachments-*")))

        with TemporaryDirectory() as home, patch.object(cdn, "LIMIT", 4):
            self.setup_archive(home)
            asyncio.run(run())

    def test_the_disk_returns_on_a_quiet_server(self):
        async def run():
            done, told = asyncio.Event(), []
            archive = self.folder
            away = archive.rename(self.home / "away")

            def tell(text):
                told.append(text)
                if text == live_files.DISK:
                    away.rename(archive)  # No message, restart or call to heard.
                if "1 in Lalia" in text:
                    done.set()

            host = Host(b"x")
            with closing(self.places(tell)) as places:
                live = live_files.LiveFiles(places, files_module.SavedFiles(archive),
                                            self.home / "spool", connection=host)
                live.connected(self.fail)  # The live link is enough.
                places.ingest(CHANNEL, dict(Discord().raw("111", "plain", "x"), attachments=[attachment()]))
                places.ack(places.pending())
                driver = Mock(files=AsyncMock(return_value=["here 7"]))
                async with patiently(self, lambda: told), asyncio.TaskGroup() as group:
                    task = group.create_task(live.run(driver, AsyncMock()))
                    await done.wait()
                    task.cancel()
                self.assertEqual(told.count(live_files.DISK), 1)
                self.assertEqual(len(host.calls), 1)
                self.assertEqual(places.file_notes()["7"][1], None)

        with TemporaryDirectory() as home:
            self.setup_archive(home)
            asyncio.run(run())

    def test_live_messages_and_pictures_pass_a_held_backlog(self):
        async def run():
            held, release, picture = asyncio.Event(), threading.Event(), asyncio.Event()
            withdrawn = asyncio.Event()
            loop = asyncio.get_running_loop()
            calls, writes = [], []

            class CDN:
                def __init__(inner, host, timeout):
                    self.assertEqual(host, "cdn.discordapp.com")

                def request(inner, method, path, *, headers):
                    self.assertEqual(method, "GET")
                    self.assertEqual(headers, {"User-Agent": gateway.rights.USER_AGENT})
                    calls.append(path.split("/")[3])
                    if calls[-1] == "7":
                        loop.call_soon_threadsafe(held.set)
                        if not release.wait(PATIENCE):
                            self.fail("the live picture waited behind the old transfer")

                def getresponse(inner):
                    return Host(b"x")("", 0).getresponse()

                def close(inner):
                    pass

            class Lalia:
                async def ended(inner):
                    await asyncio.Future()

                async def ask(inner, text, *why):
                    if text.startswith("put "):
                        writes.append(text.split()[2])
                    if text == "gone 2 2":
                        withdrawn.set()
                    return []

                async def files(inner, text, why):
                    file = text.split()[3]
                    if file == "8":
                        picture.set()
                    return [f"here {file}"]

            async def collect(notify):
                await held.wait()
                for mid, entries in (("3", [attachment("8")]), ("4", [])):
                    places.ingest(CHANNEL, dict(discord.raw(mid, "plain", "new"), attachments=entries))
                notify()

            async def fresh(channel, mid):
                self.assertEqual((channel, mid), (CHANNEL, "2"))
                return {"7": attachment()}

            finished = asyncio.Event()

            def tell(text):
                if "1 in Lalia" in text:
                    finished.set()

            with closing(self.places(tell)) as places:
                discord = Discord()
                places.ingest(CHANNEL, dict(discord.raw("2", "plain", "old"), attachments=[attachment()]))
                places.ack(places.pending())
                live = live_files.LiveFiles(places, files_module.SavedFiles(self.folder),
                                            self.home / "spool", connection=CDN)
                live.connected(fresh)
                async with patiently(self, lambda: (writes, calls)), asyncio.TaskGroup() as group:
                    task = group.create_task(mirror.mirror(places, Lalia(), collect, files=live))
                    try:
                        await picture.wait()
                        self.assertEqual(writes, ["3", "4"])
                        self.assertEqual(calls, ["7", "8"])
                        places.delete(CHANNEL, ["2"])
                        places.wake()
                        await withdrawn.wait()
                    finally:
                        release.set()
                    await finished.wait()
                    task.cancel()
                self.assertEqual(set(places.file_notes()), {"8"})
                self.assertEqual([mid for mid, _ in live.saved.read()], ["3", "1"])
                self.assertFalse(list((self.folder / cdn.PARTS).iterdir()))

        with TemporaryDirectory() as home:
            self.setup_archive(home)
            asyncio.run(run())

    def test_each_break_and_the_last_list(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.setup_archive(tmp.name)
        asyncio.run(self.play([
            ("arrive", ["expired", "plain"], "reading"),
            ("arrive", ["plain", "plain"], "linked"),
            ("arrive", ["broken", "plain"], "listed"),
            ("arrive", ["plain"], "given"),
            ("arrive", ["expired"], "marked"),
            ("edit", ["gone", "refused", "large"], "away"),
            ("arrive", ["plain"], "full"),
            ("move", [], "none"), ("delete", [], "none")]))

    async def play(self, steps):
        discord, current, kinds, signed, original = Discord(), {}, {}, {}, {}
        lookups = []
        expected_ends = {"gone": cdn.GONE, "refused": cdn.REFUSED, "redirect": cdn.UNSAFE,
                         "large": cdn.LARGE, "broken": live_files.FRESH_BAD}
        publish = cdn._publish

        def checkpoint(where):
            nonlocal fault
            if fault == where:
                fault = None
                raise Broken

        def link(parts, private, dest, final):
            nonlocal fault
            if fault == "full":
                fault = None
                raise OSError("synthetic full disk")
            publish(parts, private, dest, final)
            checkpoint("listed" if final.startswith("manifest-") else "linked")

        def ask(token, path):
            self.assertEqual(token, "fake")
            mid = path.removeprefix("/channels/2/messages/")
            lookups.append((n, mid))
            response = [dict(item, url=item["url"] + "&fresh=1") for item in current[mid].values()]
            return 200, {}, json.dumps({"id": mid, "channel_id": "2", "attachments": response}).encode()

        class CDN:
            def __init__(inner, host, timeout):
                self.assertEqual(host, "cdn.discordapp.com")

            def request(inner, method, path, *, headers):
                self.assertEqual(method, "GET")
                self.assertEqual(headers, {"User-Agent": gateway.rights.USER_AGENT})
                file = path.split("/")[3]
                kind = kinds[file]
                self.assertNotEqual(kind, "large")
                expired = kind == "expired" and "&fresh=1" not in path
                status = {"gone": 404, "refused": 403, "redirect": 302}.get(kind, 403 if expired else 200)
                data = b"broken" if kind == "broken" else b"x"
                inner.reply = Host(data, status, **{"Content-Length": str(len(data))})("", 0)

            def getresponse(inner):
                checkpoint("reading")
                return inner.reply.getresponse()

            def close(inner):
                pass

        class Lalia:
            async def files(inner, text, why):
                _, channel, mid, *pairs = text.split()
                self.assertEqual(channel, "2")
                answers = []
                for file, path in zip(pairs[::2], pairs[1::2]):
                    self.assertIn(file, current[mid])
                    data = Path(bytes.fromhex(path).decode()).read_bytes()
                    if data == b"broken":
                        answers.append(f"no {file} {live_files.OTHER}")
                    else:
                        self.assertEqual(data, b"x")
                        self.assertEqual(signed.setdefault(file, (mid, data)), (mid, data))
                        answers.append(f"here {file}")
                checkpoint("given")
                return answers

        async def noted():
            checkpoint("marked")

        def tell(text):
            told.append(text)
            if text == live_files.DISK:
                if away.exists():
                    away.rename(self.folder)
                asyncio.get_running_loop().call_soon(places.heard)
            if "cannot come" in text:
                done.set()

        mirror.setup(self.home, "1")
        with redirect_stdout(io.StringIO()):
            mirror.files(self.home, self.folder)
        away = self.home / "away"
        stopped = False
        for n, (action, files, fault) in enumerate([*steps, ("finish", [], "none")]):
            if action == "allow":
                for file, kind in kinds.items():
                    if kind == "refused":
                        kinds[file] = "plain"
            if action == "move":
                self.folder = self.folder.rename(self.home / f"moved-{n}")
                with redirect_stdout(io.StringIO()):
                    mirror.files(self.home, self.folder)
            told, done, restart, stopped = [], asyncio.Event(), stopped, False
            with closing(self.places(tell)) as places, patch.object(cdn, "_publish", link):
                def start():
                    return live_files.LiveFiles(places, files_module.SavedFiles(self.folder),
                                                self.home / "spool", connection=CDN)

                # After a stop, the next change too may have been received by
                # an older bridge. Otherwise use the live event and its link.
                live = None if restart else start()
                rest = gateway._Rest("fake", ask, AsyncMock())
                client = gateway._Gateway("fake", "1", {}, rest)
                if action in ("arrive", "edit", "delete"):
                    mid = str(1000 + n) if action == "arrive" or not current else max(current)
                    if action == "delete" and mid in current:
                        places.delete(CHANNEL, [mid])
                        del current[mid]
                    else:
                        current[mid] = {}
                        for kind in files:
                            file = str(100 + len(kinds))
                            kinds[file] = kind
                            current[mid][file] = attachment(file, cdn.LIMIT + 1 if kind == "large" else 1)
                        raw = dict(discord.raw(mid, "plain", str(n)), attachments=list(current[mid].values()),
                                   edited_timestamp=f"2026-01-02T00:00:{n:02}+00:00")
                        self.assertTrue(places.ingest(CHANNEL, raw))
                    places.ack(places.pending())
                live = live or start()
                lookup = gateway._Collector(client, None, self.fail, asyncio.get_running_loop()).attachments

                async def repeat(channel, message):
                    # Queue the same message while its first attempt is in flight.
                    live.connected(lookup)
                    live.changed(channel, message, False)
                    return await lookup(channel, message)

                live.connected(repeat if fault == "repeat" else lookup)
                if fault == "away":
                    self.folder.rename(away)
                try:
                    async with patiently(self, lambda: told), asyncio.TaskGroup() as group:
                        task = group.create_task(live.run(Lalia(), noted))
                        await done.wait()
                        task.cancel()
                except* Broken:
                    stopped = True
                if away.exists():
                    away.rename(self.folder)
                self.assertLessEqual(told.count(live_files.DISK), 1)
                if not stopped:
                    expected = {file: expected_ends.get(kinds[file]) for msg in current.values() for file in msg}
                    notes = places.file_notes()
                    self.assertEqual({file: notes[file][1] for file in expected}, expected)
                    given = sum(reason is None for reason in expected.values())
                    self.assertIn(f"{given} in Lalia, 0 still to do, {len(expected)-given} cannot come", told[-1])
                    for mid, msg in current.items():
                        for file in msg:
                            self.assertEqual(file in signed, expected[file] is None)
            # All previously published names, including the lists, survive every step.
            for name, data in original.items():
                self.assertEqual((self.folder / name).read_bytes(), data)
            for path in self.folder.rglob("*"):
                if path.is_file() and cdn.PARTS not in path.parts:
                    original[path.relative_to(self.folder)] = path.read_bytes()
            saved = files_module.SavedFiles(self.folder)
            for mid, (_, by_id) in saved.read():
                if mid == "1":
                    continue
                for file, copies in by_id.items():
                    self.assertEqual(len(copies), 1)
                    self.assertIsNotNone(saved.whole(copies[0]))
        return lookups


@unittest.skipUnless(all(BINARIES), "LALIA_BRIDGE is needed")
class Mirror(unittest.TestCase):
    before = frozenset()  # Channels that Lalia had when the spool was lost.

    # A draw runs whole programs, so its time says nothing about how it was drawn.
    @hegel.test(test_cases=40, database=False, suppress_health_check=[HealthCheck.too_slow])
    def history(self, tc):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0
            self.before, self.copies = frozenset(), {}
            discord = Discord()
            for _ in range(tc.draw(gs.integers(0, 4))):
                self.act_on_place(tc, discord, ("open", "open", "thread"))
            start = tc.draw(gs.sampled_from(("cold", "clean", "rollback")))
            if start != "cold":  # An undisturbed start, so that there is something to lose.
                discord.post("plain", "one", None)
                asyncio.run(self.session(None, discord, home, [
                    lambda discord: discord.post("plain", "two", None)]))
                if start == "rollback":
                    self.snapshot(home, "copy 1")
                    fresh = []
                    asyncio.run(self.session(None, discord, home, [
                        lambda discord: fresh.append(discord.post("plain", "three", None))]))
                    self.assertIs(self.saved.get(time_of(fresh[0])), True)
                    asyncio.run(self.lose("store", discord, home, "copy 1"))
            for _ in range(tc.draw(gs.integers(2, 5))):
                self.act(tc, discord)  # While the bridge is off.
                asyncio.run(self.session(tc, discord, home))
                if loss := tc.draw(gs.sampled_from((None, None, "notes", "store"))):
                    self.act(tc, discord)
                    with discord.world:  # Lalia may have these, and hears nothing of it.
                        for mid in tc.draw(gs.lists(gs.sampled_from([*discord.messages]), max_size=2,
                                                    unique=True)) if discord.messages else ():
                            discord.delete(mid)
                    copy = tc.draw(gs.sampled_from([*self.copies])) if loss == "store" and self.copies else None
                    asyncio.run(self.lose(loss, discord, home, copy))
                # So much comes back, should the store be lost. A newer copy can come after an older.
                if copy := tc.draw(gs.sampled_from((None, "copy 1", "copy 2"))):
                    self.snapshot(home, copy)
            # The last start has no fault, and meets Discord as it is.
            discord.glances.clear()
            discord.see(True)
            asyncio.run(self.session(None, discord, home, [self.leave_out, self.refuse]))
            # Keep the same Discord and the notes across both directions.
            fault = tc.draw(gs.sampled_from(SEND_FAULTS))
            edits = tc.draw(gs.lists(gs.sampled_from(("write", "reply", "thread", "files", "rename",
                                                      "edit", "delete", "erase", "off", "store", "moderator",
                                                      "notes")), max_size=8))
            asyncio.run(self.from_people(home, discord, fault, edits))
            asyncio.run(self.all_channels(tc.draw(gs.sampled_from((0, 2, 5, 13))),
                                          tc.draw(gs.sampled_from(("before", "running", "stop"))),
                                          tc.draw(gs.booleans()), tc.draw(gs.booleans())))

    def test_lalia_shows_what_discord_holds(self):
        self.reached = set()
        self.history()
        self.assertEqual(self.reached, {
            "left out", "refused", "notes", "store", "counted", "deleted", "missing"}, "not drawn")

    def test_sending_survives_each_break_and_follows_only_the_chosen_channel(self):
        for fault in SEND_FAULTS:
            with self.subTest(fault=fault), TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
                asyncio.run(self.from_people(Path(home), Discord(), fault, [
                    "rename", "store", "moderator", "off", "edit", "delete",
                    "write", "thread", "files", "reply", "erase", "reply", "notes"]))

    def test_all_channels_keep_the_first_post_and_the_exception_across_a_break(self):
        for kind in (0, 2, 5, 13):
            for when in ("before", "running", "stop"):
                with self.subTest(kind=kind, when=when):
                    asyncio.run(self.all_channels(kind, when, kind == 2, when == "stop"))

    async def all_channels(self, kind, when, private, crash):
        """A person writes as soon as Lalia makes the channel, before has().
        On a crash the next called question finds that it was made."""
        discord = Discord()
        names = {}
        posts = {}
        sent = asyncio.Event()

        class Driver:
            name_room = 128

            async def ask(inner, question, *why):
                word, channel, *rest = question.split()
                if word == "called":
                    return ["name " + names[channel]] if channel in names else []
                if word == "channels":
                    for line in question.splitlines()[1:]:
                        channel, name, prior = line.split()
                        self.assertEqual(prior, "-")
                        names[channel] = name
                        posts[channel] = f"person {channel} {'ab' * 48} 1 41 6669727374 0 0 0 0 - - -"
                    return []
                self.assertEqual(word, "people")
                self.assertEqual(channel, "3", "sending in a forum or a channel switched off")
                return [posts[channel]] if int(rest[0]) < 1 else []

        async def request(operation, *args):
            if operation is gateway.rights.request:
                return *discord.answer(*args), 0
            entry, source, mid, body, nonce, reply = args
            self.assertEqual((entry.channel, source, mid), ("3", "3", None))
            return *discord.bot("POST", "/api/v10/channels/3/messages", {
                "content": body, "nonce": nonce, "enforce_nonce": True,
                "allowed_mentions": {"parse": [], "replied_user": False}}), 0

        def list_place(channel):
            places.listed([discord.known(discord.places[channel])], [])
            places.allowed(channel, discord.answered())

        def open_spool():
            places = Places(directory, "1")
            places.begin(discord.answered())
            places.sending.ready("42")
            places.sending.connect(request)
            places.sending.wake = sent.set
            return places

        driver = Driver()
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            directory = Path(tmp) / "spool"
            with closing(open_spool()) as places:
                list_place(CHANNEL)
                await mirror.have(places, driver)
                places.send_all(True)
                places.sending.switch(CHANNEL, False)
                if when == "stop":
                    await places.sending.start(driver)
            if when != "running":
                discord.open("3", kind, "fresh", private=private)
            with closing(open_spool()) as places:
                self.assertTrue(places.sending.all_on())
                places.send_all(True)
                self.assertFalse(list(places._db.execute("SELECT channel FROM sending")),
                                 "a restart forgot the individual off")
                await places.sending.start(driver)
                async with patiently(self), asyncio.TaskGroup() as group:
                    task = group.create_task(places.sending.run())
                    if when == "running":
                        discord.open("3", kind, "fresh", private=private)
                        places.sending.allowed("3")
                    discord.open("4", FORUM, "forum")
                    list_place("3")
                    list_place("4")
                    if crash:
                        places._db.execute("""CREATE TEMP TRIGGER broken BEFORE INSERT ON sending
                            BEGIN SELECT raise(ABORT, 'lost power'); END""")
                        with self.assertRaisesRegex(sqlite3.IntegrityError, "lost power"):
                            await mirror.have(places, driver)
                        self.assertFalse(places.home("3")[1], "made survived without its sending entry")
                    else:
                        await mirror.have(places, driver)
                        self.assertEqual(list(places._db.execute("SELECT * FROM sending")),
                                         [("3", 0, 0)], "a new channel would lose its first post")
                        if when != "running":
                            places.sending.allowed("3")
                        await sent.wait()
                    task.cancel()
            with closing(open_spool()) as places:
                await mirror.have(places, driver)
                self.assertEqual(list(places._db.execute("SELECT * FROM sending")), [("3", 0, 0)])
                await places.sending.start(driver)
                self.assertEqual(set(places.sending.channels), {"3"})
                await places.sending.channels["3"].send()
                self.assertEqual([(m["channel_id"], m["content"]) for m in discord.messages.values()],
                                 [("3", "**A**: first")])

    def test_all_on_a_lost_spool_does_not_publish_an_old_channel(self):
        async def check(places):
            discord = Discord()
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[CHANNEL])], [])
            places.allowed(CHANNEL, discord.answered())
            notes = places.sending
            places.send_all(True)
            notes.ready("42")
            rows = [f"person 2 {'ab' * 48} {2**60} 41 6f6c64 0 0 0 0 - - -"]
            read, sent = asyncio.Event(), asyncio.Event()

            class Driver:
                name_room = 128

                async def ask(inner, text, *why):
                    if text == "called 2":
                        return ["name 67656e6572616c"]
                    self.assertTrue(text.startswith("people 2 "))
                    read.set()
                    return list(rows)

            async def request(operation, *args):
                if operation is gateway.rights.request:
                    return *discord.answer(*args), 0
                entry, channel, mid, body, nonce, reply = args
                answer = discord.bot("POST", f"/api/v10/channels/{channel}/messages", {
                    "content": body, "nonce": nonce, "enforce_nonce": True,
                    "allowed_mentions": {"parse": [], "replied_user": False}})
                if body == "**A**: new":
                    sent.set()
                return *answer, 0

            driver = Driver()
            notes.connect(request)
            await notes.start(driver)
            async with patiently(self), asyncio.TaskGroup() as group:
                task = group.create_task(notes.run())
                await mirror.have(places, driver)
                notes.allowed(CHANNEL)
                await read.wait()
                rows.append(f"person 2 {'cd' * 48} {2**60 + 1} 41 6e6577 0 0 0 0 - - -")
                driver.rows(CHANNEL)
                await sent.wait()
                task.cancel()
            self.assertEqual([m["content"] for m in discord.messages.values()], ["**A**: new"])

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            with closing(Places(Path(tmp) / "spool", "1")) as places:
                asyncio.run(check(places))

    def test_all_follows_a_private_voice_channel_until_hidden_or_deleted(self):
        async def check(home):
            discord = Discord()
            pauses, receipts = asyncio.Queue(), asyncio.Queue()
            rows = {CHANNEL: [], "3": []}

            def tell(text):
                if text.startswith("Sending "):
                    pauses.put_nowait(text)

            class Spool(Places):
                def written(inner):
                    super().written()
                    for channel, key in inner._db.execute("SELECT channel, key FROM sent WHERE state = 'there'"):
                        if key in pending:
                            pending.remove(key)
                            receipts.put_nowait(channel)

            class Driver(mirror.Driver):
                async def ask(inner, text, *why):
                    answer = await super().ask(text, *why)
                    if text.startswith("people "):
                        return answer + rows[text.split()[1]]
                    return answer

            def write(token, entry, source, mid, body, nonce, reply):
                self.assertEqual(entry.channel, source)
                self.assertIsNone(mid)
                with discord.world:
                    status, data = discord.bot("POST", f"/api/v10/channels/{source}/messages", {
                        "content": body, "nonce": nonce, "enforce_nonce": True,
                        "allowed_mentions": {"parse": [], "replied_user": False}})
                return status, {}, json.dumps(data).encode()

            pending = set()

            def post(channel, n):
                key = f"{n:096x}"
                pending.add(key)
                rows[channel].append(f"person {channel} {key} {n} 41 3{n} 0 0 0 0 - - -")
                driver.rows(channel)

            async def collect(notify):
                rest = gateway._Rest("fake", discord.request, discord.sleep, write=write)
                client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                          places=places)
                await gateway._run(client, places, notify)

            driver = await Driver.start(BINARIES[0], "run", home)
            try:
                with closing(Spool(home / "spool", "1", tell=tell)) as places:
                    await mirror.meet(places, driver)
                    places.send_all(True)
                    await places.sending.start(driver)
                    async with patiently(self, lambda: pending), asyncio.TaskGroup() as group:
                        task = group.create_task(mirror.mirror(places, driver, collect))
                        post(CHANNEL, 1)
                        self.assertEqual(await receipts.get(), CHANNEL)
                        discord.open("3", 2, "voice", private=True)
                        post("3", 2)
                        self.assertEqual(await receipts.get(), "3")
                        pause = "Sending to voice paused. Check the bot's rights."
                        discord.hide("3", True)
                        self.assertEqual(await pauses.get(), pause)
                        post("3", 3)
                        post(CHANNEL, 4)
                        self.assertEqual(await receipts.get(), CHANNEL)
                        discord.hide("3", False)
                        self.assertEqual(await receipts.get(), "3")
                        discord.remove("3")
                        self.assertEqual(await pauses.get(), pause)
                        post("3", 5)
                        post(CHANNEL, 6)
                        self.assertEqual(await receipts.get(), CHANNEL)
                        self.assertTrue(pauses.empty())
                        self.assertEqual([m["content"] for m in discord.messages.values()],
                                         [f"**A**: {n}" for n in (1, 2, 4, 3, 6)])
                        self.assertEqual(set(places.sending.channels), {"2", "3"})
                        task.cancel()
            finally:
                await driver.close()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            network(Path(tmp))
            asyncio.run(check(Path(tmp)))

    def test_a_live_echo_settles_before_the_next_reply_even_if_the_send_is_waiting(self):
        async def check(places):
            discord = Discord()
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[CHANNEL])], [])
            places.allowed(CHANNEL, discord.answered())
            places.has(CHANNEL, "general")
            places.sending.switch(CHANNEL, True)
            key = "43" * 48
            discord.sent += 3000
            paused, answered = asyncio.Event(), asyncio.Event()
            places.sending.tell = lambda text: paused.set()
            sent, reply = [], []
            release = threading.Event()

            class Driver:
                async def ask(inner, text, *args):
                    if text.startswith("people "):
                        if not sent:
                            return []
                        return [f"person 2 {key} {2**60} 41 78 0 0 0 0 - - -"]
                    if text.startswith("put "):
                        reply.append(text.split()[5])
                        answered.set()
                    return []

                async def ended(inner):
                    await asyncio.Future()

            driver = Driver()
            await places.sending.start(driver)
            sent.append("ready")

            def write(token, entry, source, mid, body, nonce, reference):
                if sent == ["ready"]:
                    sent.append("paused")
                    return 403, {}, b"{}"
                with discord.world:
                    _, echo = discord.bot("POST", "/api/v10/channels/2/messages", {
                        "content": body, "nonce": nonce, "enforce_nonce": True,
                        "allowed_mentions": {"parse": [], "replied_user": False}})
                    sent.append(echo["id"])
                    discord.tell("MESSAGE_CREATE", dict(echo, guild_id="1"))
                    discord.post("plain", "reply", echo["id"])
                release.wait()  # No HTTP answer until Lalia has the reply.
                raise ConnectionResetError

            rest = gateway._Rest("fake", discord.request, discord.sleep, write=write)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)

            async def collect(notify):
                await gateway._run(client, places, notify)

            async with patiently(self), asyncio.TaskGroup() as group:
                running = group.create_task(mirror.mirror(places, driver, collect))
                try:
                    await paused.wait()
                    discord.hint("GUILD_ROLE_UPDATE", CHANNEL)
                    await answered.wait()
                    self.assertEqual(reply, ["@" + key])
                    self.assertEqual(len(sent), 3)
                    self.assertIsNone(places._known(CHANNEL, sent[-1]))
                finally:
                    release.set()
                    running.cancel()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            with closing(Places(Path(tmp) / "spool", "1")) as places:
                asyncio.run(check(places))

    def test_a_paused_channel_does_not_hold_up_another(self):
        async def check(places):
            discord = Discord()
            discord.open("3", 0, "other")
            places.begin(discord.answered())
            places.listed([discord.known(p) for p in discord.places.values()], [])
            for channel in ("2", "3"):
                places.allowed(channel, discord.answered())
                places.has(channel, discord.places[channel]["name"])
                places.sending.switch(channel, True)
            places.sending.ready("42")
            paused, done = asyncio.Event(), asyncio.Event()
            posts, calls = {}, []

            class Driver:
                async def ask(inner, question):
                    _, channel, _ = question.split()
                    return posts.get(channel, [])

            async def request(operation, *args):
                if operation is gateway.rights.request:
                    return *discord.answer(*args), 0
                entry, channel, mid, text, nonce, reply = args
                self.assertEqual(channel, entry.channel)
                self.assertIsNone(mid)
                calls.append((channel, text))
                if channel == "2":
                    return 403, {}, 0
                done.set()
                return 200, {"id": "100", "channel_id": channel, "author": {"id": "42"}}, 0

            notes = places.sending
            notes.tell = lambda text: paused.set()
            notes.connect(request)
            driver = Driver()
            await notes.start(driver)
            for channel in ("2", "3"):
                notes.allowed(channel)
            posts["2"] = [f"person 2 {'ab' * 48} {2**60} 41 61 0 0 0 0 - - -"]
            async with patiently(self), asyncio.TaskGroup() as group:
                task = group.create_task(notes.run())
                await paused.wait()
                posts["3"] = [f"person 3 {'cd' * 48} {2**60} 42 62 0 0 0 0 - - -"]
                driver.rows("2")
                driver.rows("3")
                await done.wait()
                self.assertEqual(calls, [("2", "**A**: a"), ("3", "**B**: b")])
                task.cancel()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            with closing(Places(Path(tmp) / "spool", "1")) as places:
                asyncio.run(check(places))

    async def from_people(self, home, discord, fault, edits):
        """Drive the sender through real spool commits and the real HTTP encoder.
        Here the people pipe is made up. api/tests/bridge.rs checks its other end."""
        place = discord.new_id()
        discord.open(place, 0, "chosen")
        discord.sent += 3000
        messages, calls, said = [], [], []
        erased = set()  # Deleted for good. Lalia has no row of them.
        keys = [f"{n:096x}" for n in range(7 + len(edits))]
        token = "not-a-token"
        directory = home / "spool"
        failure = fault
        names = None

        class People:
            async def ask(inner, line):
                word, channel, *asked = line.split()
                self.assertEqual(channel, place)
                if word == "erased":
                    return [f"erased {key}" for key in asked if key in erased]
                self.assertEqual(word, "people")
                since, = asked
                rows = []
                for message in filter(None, messages):
                    fields = message.split()
                    if int(fields[3]) > int(since):
                        if names:
                            fields[4], fields[-1] = (name.encode().hex() or "-" for name in names)
                        rows.append(" ".join(fields))
                return rows

        def row(n, text, name="Bo", *, deleted=False, reply="-", thread="-", files=0, clock=None):
            return (f"person {place} {keys[n]} {(clock or line) + n} {name.encode().hex()} "
                    f"{text.encode().hex() or '-'} {int(deleted)} {files} 0 0 {reply} {thread} 41")

        def opened():
            places = Places(directory, "1", tell=said.append)
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[place])], [])
            places.allowed(place, discord.answered())
            places.has(place, "chosen")
            places.sending.ready("42")
            places.sending.connect(request)
            return places

        class Connection:
            def __init__(inner, host, timeout):
                self.assertEqual(host, "discord.com")

            def request(inner, method, path, body=None, *, headers):
                self.assertEqual(headers["Authorization"], "Bot " + token)
                self.assertEqual(path.split("/")[4], place)
                data = json.loads(body) if body else {}
                self.assertLessEqual(set(data), {"content", "allowed_mentions",
                                                 "nonce", "enforce_nonce", "message_reference"})
                self.assertNotIn("hidden.txt", str(data))
                self.assertNotIn("private bytes", str(data))
                self.assertNotIn("ahead", str(data))
                calls.append((method, data))
                if method == "POST":
                    # Another connection sees only committed attempts.
                    path_db = places._db.execute("PRAGMA database_list").fetchone()[2]
                    with closing(sqlite3.connect(path_db)) as db:
                        saved = db.execute("""SELECT body, nonce FROM sent WHERE channel = ?
                            AND state = 'attempted'""", (place,)).fetchall()
                    self.assertEqual(saved, [(data["content"], data["nonce"])])
                if isinstance(failure, int):
                    inner.status, inner.message = failure, {"code": 50035, "message": token}
                elif failure == "before":
                    raise Broken
                else:
                    inner.status, inner.message = discord.bot(method, path, data)
                inner.headers = {"Retry-After": "2"}

            def getresponse(inner):
                return nullcontext(inner)

            def read(inner, limit):
                return json.dumps(inner.message).encode()

            def close(inner):
                pass

        async def request(operation, *args):
            nonlocal failure
            if operation is gateway.rights.request:
                if failure == "unreadable":
                    if "?" in args[0]:
                        return 200, [], 0
                    self.assertEqual(args[0], f"/channels/{place}/messages/{place}")
                    return 403, {"code": 50013}, 0
                status, data = discord.answer(*args)
                return status, data, 0
            self.assertIs(operation, sending.write)
            try:
                status, _, raw = operation(token, *args, connection=Connection)
                answer = json.loads(raw)
                if failure == "echo":
                    places.ingest(place, answer)
                    self.assertEqual(places.sending.target(place, answer["id"]), "@" + keys[2])
                    raise ConnectionResetError(token)
                if failure == "later page":
                    for _ in range(103):
                        discord.post("plain", "somebody else", None, place)
                    raise Broken
                if failure == "duplicates":
                    # Two copies found after the nonce has expired.
                    discord.bot("POST", f"/api/v10/channels/{place}/messages", calls[-1][1])
                    raise Broken
                if failure in ("lost", "no history"):
                    raise Broken
                if failure == "bad receipt":
                    answer["id"] = "bad"
                return status, answer, 2 if status == 429 else 0
            finally:
                failure = None

        def ours():
            return {mid: m["content"] for mid, m in discord.messages.items()
                    if m["channel_id"] == place and m["author"]["id"] == "42"}

        places = opened()
        discord.sent += 3000  # After the first read, including the rest of its second.
        try:
            places.sending.switch(place, True)
            line, = places._db.execute("SELECT line FROM sending WHERE channel = ?", (place,)).fetchone()
            messages.extend([row(0, "before"), row(1, "ahead")])
            await places.sending.start(People())
            sender = places.sending.channels[place]
            messages.append(row(2, "@everyone\r\nhello  ", files=2))
            expected = "**Bo**: @everyone\nhello\n2 files in Lalia"
            if fault in ("before", "lost", "later page", "duplicates", "no history"):
                with self.assertRaises(Broken):
                    await sender.send()
            elif fault in (403, 429, 503, "bad receipt"):
                with self.assertRaises(sending.Pause if fault == 403 else sending.Retry) as problem:
                    await sender.send()
                if fault == 429:
                    self.assertEqual(problem.exception.args, (2,))
                if fault == 403:
                    # A definite refusal cannot be the parent of a later reply.
                    parent = discord.post("plain", "other", None, place)
                    reply = discord.post("plain", "reply", parent, place)
                    places.catch_up(place, [discord.messages[parent], discord.messages[reply]])
                    self.assertIn(reply, [row["message_id"] for row in places.pending()])
            else:
                await sender.send()
            # The first attempt fixed the name, even if a retry is needed.
            if fault != "settled":
                messages[2] = row(2, "@everyone\r\nhello  ", "While away", files=2)
            places.close()
            places = opened()
            await places.sending.start(People())
            sender = places.sending.channels[place]
            if fault == "no history":
                failure = "unreadable"
                with self.assertRaises(sending.Pause):
                    await sender.send()
                self.assertEqual(len(calls), 1)
                failure = None
                places.sending.allowed(place)
            if fault == "duplicates":
                first, extra = ours()
                failure = "lost"
                with self.assertRaises(Broken):
                    await sender.recover()
                self.assertEqual(ours(), {first: expected})
                places.close()
                places = opened()
                await places.sending.start(People())
                sender = places.sending.channels[place]
                await sender.recover()  # Unknown message: already deleted.
                self.assertEqual(places.sending.target(place, first), "@" + keys[2])
                self.assertEqual(places.sending.target(place, extra), extra)
            if fault == "lost":
                # A reply from history can beat the search for the lost POST.
                parent, = ours()
                answer = discord.post("plain", "fast reply", parent, place)
                places.catch_up(place, [discord.messages[answer]])
                self.assertIsNotNone(places._known(place, answer))
                self.assertNotIn(answer, [row["message_id"] for row in places.pending()])
                await sender.recover()
                answered = [places.answers(row) for row in places.pending() if row["message_id"] == answer]
                self.assertEqual(answered, ["@" + keys[2]])
            if fault == 400:
                messages.append(row(3, "next"))
                await sender.send()
                self.assertEqual(list(ours().values()), ["**Bo**: next"])
                messages[2] = row(2, "changed", "While away")
                expected = "**Bo**: changed"
            await sender.send()
            self.assertEqual(list(ours().values()), (["**Bo**: next"] if fault == 400 else []) + [expected])
            mid = next(reversed(ours()))
            self.assertEqual(sum(verb == "POST" for verb, _ in calls),
                             3 if fault == 400 else 2 if fault in ("before", 403, 429, 503) else 1)
            self.assertEqual(places.sending.target(place, mid), "@" + keys[2])
            # Neither a different channel's row nor a path made up by a caller
            # is an entry on the saved list.
            with self.assertRaises(ValueError):
                await sender.ask(sending.write, sending.Entry("3", line), "3", None, "leak", "n")
            messages.append(row(5, "outside").replace(f"person {place} ", "person 3 "))
            with self.assertRaises(ValueError):
                await sender.send()
            messages.pop()
            places.catch_up(place, [discord.messages[mid]])
            self.assertIsNone(places._known(place, mid))
            messages.append(row(4, "reply", reply="@" + keys[2]))
            await sender.send()
            reply = next(reversed(ours()))
            self.assertEqual(discord.messages[reply]["message_reference"]["message_id"], mid)
            self.assertEqual(places.answers({"channel_id": place, "message_id": "8",
                                             "reference_id": reply}), "@" + keys[4])
            # The original is visible on the pipe, but predates the switch.
            # No part of its text may be included with the answer.
            messages.append(row(5, "answer", reply="@" + keys[1]))
            await sender.send()
            past = next(reversed(ours()))
            self.assertEqual(ours()[past], "> answering A\n**Bo**: answer")
            self.assertNotIn("message_reference", discord.messages[past])
            # A refused edit may not hold up the next post. A missing
            # reference gets one new attempt naming only the author.
            failure = 400
            messages[2] = row(2, "refused")
            messages.append(row(6, "another", reply="999"))
            await sender.send()
            third = next(reversed(ours()))
            self.assertEqual(ours()[third], "> answering A\n**Bo**: another")
            self.assertEqual(ours()[mid], expected)
            seen = len(calls)
            await sender.send()
            self.assertEqual(len(calls), seen)
            # A lost edit answer followed by a return to the previous text
            # must not leave the intervening edit on Discord.
            failure = "lost"
            messages[-1] = row(6, "short lived", reply="999")
            with self.assertRaises(Broken):
                await sender.send()
            messages[-1] = row(6, "another", reply="999")
            await sender.send()
            self.assertEqual(ours()[third], "> answering A\n**Bo**: another")
            wanted = (["**Bo**: next"] if fault == 400 else []) + [
                expected, "**Bo**: reply", "> answering A\n**Bo**: answer", "> answering A\n**Bo**: another"]
            original = dict(zip(ours(), wanted, strict=True))
            reply_index, third_index = len(messages) - 3, len(messages) - 1
            clock = line
            for n, action in enumerate(edits, 7):
                if action == "notes":
                    places.close()
                    shutil.rmtree(directory)
                    places = opened()
                    await places.sending.start(People())
                    self.assertEqual(places.sending.channels, {})
                    places.start_history()
                    self.assertTrue(places.walks(place))
                    # Without receipts, only the identity from READY can
                    # distinguish us from another bot with the same words.
                    kept = next(reversed(ours()))
                    copy = discord.post("plain", ours()[kept], None, place)
                    discord.messages[copy]["author"]["bot"] = True
                    places.catch_up(place, [discord.messages[kept], discord.messages[copy]])
                    self.assertIsNone(places._known(place, kept))
                    self.assertIsNotNone(places._known(place, copy))
                    break
                if action == "store":
                    before = ours()
                    places.meet("one", 1)
                    places.meet("two", 0)
                    saved, messages = messages, []
                    await sender.send()
                    self.assertEqual(ours(), before)
                    messages = saved
                    # Posts can come back before the names.
                    previous, names = names, ("Lalia", "")
                    count = len(calls)
                    await sender.send()
                    self.assertEqual(len(calls), count)
                    names = previous
                elif action == "off":
                    before = ours()
                    places.sending.switch(place, False)
                    # Even if its writer's clock runs far ahead, it was
                    # already in the store when the owner switched on again.
                    messages.append(row(n, "while off", clock=2**60))
                    places.sending.switch(place, True)
                    places.close()
                    places = opened()
                    await places.sending.start(People())
                    sender = places.sending.channels[place]
                    clock = max(sender.entry.line, clock)
                    self.assertEqual(places.sending.target(place, third), "@" + keys[6])
                    self.assertEqual(ours(), before)
                elif action == "moderator" and mid in ours():
                    discord.delete(mid)
                    del original[mid]
                    places.delete(place, [mid])
                    self.assertIsNone(places._known(place, mid))
                    messages[2] = row(2, "never again")
                elif action == "delete":
                    messages[reply_index] = row(4, "", deleted=True)
                    original.pop(reply, None)
                elif action == "erase":
                    messages[third_index] = None
                    erased.add(keys[6])
                    original.pop(third, None)
                elif action == "rename":
                    names = (f"Bo {n}", f"A {n}")
                elif action == "edit" and third in ours():
                    messages[third_index] = row(6, "@here", reply="999")
                    original[third] = "> answering A\n**Bo**: @here"
                # An answer can come together with the end of its message.
                posting = action in ("write", "reply", "thread", "files", "erase")
                if posting:
                    parent = "@" + keys[6] if action in ("reply", "erase") else "999" if action == "thread" else "-"
                    messages.append(row(n, f"post {n}", reply=parent, thread="8" if action == "thread" else "-",
                                        files=int(action == "files"), clock=clock))
                before = len(calls)
                await sender.send()
                if action == "rename":
                    self.assertEqual(calls[before:], [])
                self.assertEqual(sum(method == "POST" for method, _ in calls[before:]), int(posting))
                if posting:
                    latest = next(reversed(ours()))
                    writer, answering = names or ("Bo", "A")
                    named = action in ("thread", "erase") or action == "reply" and third not in original
                    original[latest] = ((f"> answering {answering}\n" if named else "") +
                                        f"**{writer}**: post {n}" + ("\n1 file in Lalia" if action == "files" else ""))
                    ref = discord.messages[latest].get("message_reference", {})
                    self.assertEqual(ref.get("message_id"), third if action == "reply" and not named else None)
                self.assertEqual(list(ours().items()), list(original.items()))
            self.assertNotIn(token, repr(said))
        finally:
            places.close()

    def snapshot(self, home, copy):
        shutil.rmtree(home / copy, ignore_errors=True)
        shutil.copytree(home / "bridge", home / copy)
        self.copies[copy] = deepcopy((self.links, self.saved, self.fixed, self.ages))

    async def lose(self, loss, discord, home, copy):
        """bridge-import.md, "The spool": the notes are lost, or the store is an older one. The
        key stays. What is right after that follows from what Lalia has now, not from what the
        bridge says of it."""
        saved = self.saved
        if loss == "notes":
            shutil.rmtree(home / "spool")
        elif copy:
            shutil.rmtree(home / "bridge")
            shutil.copytree(home / copy, home / "bridge")
            self.links, self.saved, self.fixed, self.ages = deepcopy(self.copies[copy])
        else:
            return
        self.reached.add(loss)
        driver = await mirror.Driver.start(BINARIES[0], "run", home)
        try:
            names = {place: mirror.named(row) for place in discord.places
                     if discord.places[place]["parent_id"] is None
                     for row in await driver.ask(f"called {place}")}
            shown = {int(row.split(" ")[1]): row.split(" ")[3] == "1" for place in names
                     for row in await driver.ask(f"show {place}")}
        finally:
            await driver.close()
        counted = {}
        for mid, place in discord.where.items():
            if (gone := shown.get(time_of(mid))) is None:
                if saved.get(time_of(mid)):
                    self.reached.add("missing")
                for of in (self.saved, self.links, self.fixed):  # It is written as if never before.
                    of.pop(time_of(mid), None)
                discord.had.discard(mid)
                continue
            self.saved[time_of(mid)] = True  # Its answer may have been lost.
            if self.ages[mid] == "new":
                counted.setdefault(discord.home(place), []).append(int(mid))
            if not gone and mid not in discord.messages:
                self.reached.add("deleted")
        of_before = {place: str((min(mids) >> 22 << 22) - 1) for place, mids in counted.items()}
        if loss == "store":
            # After lost notes the bridge may not have asked for a line yet. Now this store answers.
            places = Places(home / "spool", "1")
            for place in [*discord.of_before]:
                if not ((row := places._place(place)) and row[4]):
                    del discord.of_before[place], discord.lines[place]
                    if place in of_before:
                        discord.of_before[place] = of_before[place]
                        discord.lines[place] = {of_before[place]}
            # OPEN: a rename that the notes call done is not repeated in an older store.
            done = dict(places._db.execute("SELECT id, name FROM names WHERE name IS NOT NULL"))
            for place, name in names.items():
                titles = discord.titles[place]
                if place in done and shown_name(done[place], place) == shown_name(titles[-1], place):
                    discord.perhaps.setdefault(place, {})[name] = len(titles)
            places.close()
            return
        discord.of_before = of_before
        if counted:
            self.reached.add("counted")
        discord.lines = {place: {line} for place, line in discord.of_before.items()}
        discord.begun, discord.private = [], []
        for noted in (discord.playful, discord.perhaps, discord.outrun, discord.asked):
            noted.clear()
        # What Lalia calls a channel stays until it gets another name on Discord.
        discord.stays = names
        discord.playful.update({place: (name, len(discord.titles[place])) for place, name in names.items()})
        self.before = names.keys()
        if discord.history:
            places = Places(home / "spool", "1")
            places.start_history()
            places.close()

    def test_every_name_on_discord_becomes_one_that_the_program_takes(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp, asyncio.Runner() as loop:
            network(Path(tmp))
            driver = loop.run(mirror.Driver.start(BINARIES[0], "run", Path(tmp)))
            now = "-"

            # A property of the program's own rule: nothing here repeats it.
            @hegel.test(test_cases=1000, database=False)
            def named(tc):
                nonlocal now
                odd = gs.sampled_from([*NAMES, *(chr(c) for c in (
                    *range(0x20), *range(0x7f, 0xa1), 0xad, 0x61c, *range(0x2000, 0x2070), 0x3000, 0xfeff,
                    0x115f, 0x1160, 0x2800, 0x3164, 0xffa0))])  # The last ones look like nothing.
                name = "".join(tc.draw(gs.lists(gs.one_of(gs.text(max_size=100), odd), max_size=4)))
                wish = fitted(shown_name(name, CHANNEL), CHANNEL, driver.name_room).encode().hex()
                self.assertEqual(loop.run(driver.ask(f"channels 1\n{CHANNEL} {wish} {now}")), [])
                self.assertEqual(loop.run(driver.ask(f"called {CHANNEL}")), [f"name {wish}"])
                now = wish

            try:
                named()
                # Should one come through all the same, the others go on.
                never, good = (name.encode().hex() for name in ("two\nlines", "good"))
                self.assertEqual(loop.run(driver.ask(
                    f"channels 2\n{CHANNEL} {never} {now}\n9 {good} -")), [f"odd {CHANNEL}"])
                for channel, name in ((CHANNEL, now), ("9", good)):
                    self.assertEqual(loop.run(driver.ask(f"called {channel}")), [f"name {name}"])
            finally:
                loop.run(driver.close())

    def test_a_name_that_the_program_refuses_holds_up_only_its_channel(self):
        discord, said = Discord(), []
        discord.open("9", 0, "small")

        def cleaned(name, channel, room):
            """As if the cleaning had missed something."""
            return "two\nlines" if channel == CHANNEL else fitted(name, channel, room)

        async def start(home):
            """One start of the bridge. What the channels are called and how much is in them."""
            places = Places(home / "spool", "1", tell=said.append)
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            try:
                places.listed([discord.known(discord.places[p]) for p in (CHANNEL, "9")], [])
                for place in (CHANNEL, "9"):
                    discord.sent += 1000
                    places.begin(discord.answered())
                    places.allowed(place, discord.answered())
                    discord.sent += 1000
                    mid = discord.new_id()
                    discord.where[mid] = place
                    places.ingest(place, discord.raw(mid, "plain", "one"))
                task = asyncio.create_task(mirror.deliver(places, asyncio.Event(), driver))
                async with patiently(self):
                    while places.unnamed() or places.pending():
                        self.assertFalse(task.done(), task)
                        await asyncio.sleep(0.01)
                task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await task
                return {place: ([mirror.named(row) for row in await driver.ask(f"called {place}")],
                                len(await driver.ask(f"show {place}"))) for place in places.tops()
                        if places.home(place)[1]}
            finally:
                await driver.close()
                places.close()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            network(Path(tmp))
            with patch.object(mirror, "fitted", cleaned):
                self.assertEqual(asyncio.run(start(Path(tmp))), {"9": (["small"], 1)})
            self.assertEqual(len(said), 1)
            self.assertTrue(said[0].startswith("general: Lalia takes no such name"), said)
            # The next start gives a good one, and what waited comes.
            self.assertEqual(asyncio.run(start(Path(tmp))),
                             {CHANNEL: (["general"], 2), "9": (["small"], 2)})

    def test_the_first_name_after_losing_the_notes_is_taken_at_the_answer(self):
        async def check(home, places, when):
            discord = Discord()
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            discord.name_room = driver.name_room

            def listed():
                places.listed([discord.known(discord.places[CHANNEL])], [])

            class Lalia:
                name_room = driver.name_room

                async def ask(inner, text, *why):
                    return await discord.ask_lalia(places, inner.read, text)

                async def read(inner, text):
                    answer = await driver.ask(text)
                    if when == "during" and text == f"called {CHANNEL}":
                        listed()
                    return answer

            try:
                await driver.ask(f"channels 1\n{CHANNEL} {b'general'.hex()} -")
                # The first list got as far as a read, but no name was noted.
                discord.stays[CHANNEL] = "general"
                listed()
                places.begin(discord.answered())
                places.allowed(CHANNEL, discord.answered())
                discord.rename(CHANNEL, "room 2")
                bridge = Lalia()
                if when == "before":
                    listed()
                await mirror.have(places, bridge)
                if when == "after":
                    # Now there is a note. This is a new rename and must reach Lalia.
                    listed()
                    self.assertEqual(places.unnamed(), [CHANNEL])
                    await mirror.have(places, bridge)
                expected = "room 2" if when == "after" else "general"
                self.assertEqual(discord.may_be_called(CHANNEL), {expected})
                row, = await driver.ask(f"called {CHANNEL}")
                self.assertEqual(mirror.named(row), expected)
                self.assertEqual(places.unnamed(), [])
            finally:
                await driver.close()

        for when in ("before", "during", "after"):
            with self.subTest(when=when), TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
                home = Path(tmp)
                network(home)
                with closing(Places(home / "spool", "1")) as places:
                    asyncio.run(check(home, places, when))

    def test_a_person_who_renames_while_the_bridge_stops_keeps_the_name(self):
        ask, stopped = mirror.Driver.ask, []

        async def late(driver, text, *why):
            answer = await ask(driver, text, *why)
            if text.startswith(f"channels 1\n{CHANNEL} {'a rival'.encode().hex()} "):
                # It is there, but before anybody hears of it the bridge has to stop.
                stopped.append(text)
                discord.see(False)
                discord.post("plain", "nobody can read this", None)
                await asyncio.Event().wait()
            return answer

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0
            discord = Discord()
            asyncio.run(self.session(None, discord, home))
            discord.sent += 1000  # From here on all is newer than the first read.
            discord.rename(CHANNEL, "new here")
            discord.rivals = ["a rival"]
            with patch.object(mirror.Driver, "ask", late):
                asyncio.run(self.session(None, discord, home))
            self.assertEqual((len(stopped), self.stops), (1, 1))
            discord.see(True)
            asyncio.run(self.session(None, discord, home))
            self.assertEqual(discord.playful.get(CHANNEL, ["renamed by the bridge"])[0], "a rival")
            self.assertEqual(discord.perhaps, {})

    def readable(self, discord):
        return [p for p, about in discord.places.items()
                if about["type"] in (0, 2) and not discord.closed(p)]

    def leave_out(self, discord):
        """Edits whose events do not name a part that the message still has."""
        for place in self.readable(discord)[-1:]:
            for kind, part in PARTS.items():
                discord.edit(discord.post(kind, "one", None, place), "changed", kind, part)
            self.reached.add("left out")

    def refuse(self, discord):
        """The right goes before the bridge can ask what an edit has changed."""
        *others, place = self.readable(discord) or [None]
        if others:
            last = [mid for mid, at in discord.where.items() if at == place][-1]
            discord.edit(last, "again", partial="most")
            discord.hide(place, True)
            # When this is here, the bridge has met the refusal.
            discord.post("plain", "afterwards", None, others[0])
            self.reached.add("refused")

    def test_what_came_without_the_right_to_read_is_here_after_the_next_start(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0
            discord = Discord()
            asyncio.run(self.session(None, discord, home))
            discord.sent += 1000  # From here on all is newer than the first read.
            old = [discord.post("plain", f"text {count}", None) for count in range(6)]
            asyncio.run(self.session(None, discord, home))
            # The right goes after so many requests, none of them for a text.
            for seen in range(5):
                before = self.stops
                old.append(discord.post("plain", "nobody has read this yet", None))
                discord.glances = [True] * seen + [False] * 100
                asyncio.run(self.session(None, discord, home))
                self.assertEqual(self.stops, before + 1, seen)
                # All this happens while the bridge stands still.
                discord.edit(old[0], f"changed {seen}")
                discord.delete(old.pop())
                old += [discord.post("bot", f"later {seen}", old[0]), discord.post("file", "", None)]
                discord.glances.clear()
                discord.see(True)
                asyncio.run(self.session(None, discord, home))
                self.assertEqual(self.stops, before + 1)

    def test_a_right_that_is_gone_for_one_answer_leaves_no_empty_message(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0
            discord = Discord()
            asyncio.run(self.session(None, discord, home))
            noticed = seen = 0
            while not discord.glances:  # Until the bridge has asked for all before that moment.
                discord.sent += 1000
                # One that is really empty stands on the same page as the others.
                for kind, text in (("plain", ""), ("plain", "one"), ("bad poll", ""), ("poll", "")):
                    discord.post(kind, text, None)
                discord.glances = [True] * seen + [False, True]
                before = self.stops
                asyncio.run(self.session(None, discord, home))
                if self.stops > before:  # It was gone at the question for the right.
                    noticed += 1
                    asyncio.run(self.session(None, discord, home))
                self.assertLessEqual(self.stops, before + 1)
                seen += 1
            self.assertGreater(noticed, 0)
            self.assertGreater(seen, noticed + 4)  # Also at the messages themselves.

    def act(self, tc, discord):
        with discord.world:
            self.act_now(tc, discord)

    def act_now(self, tc, discord):
        discord.sent += 1000  # Discord's answers name their time in seconds.
        if discord.blind or tc.draw(gs.integers(0, 3)) == 3:
            # The right goes, now or in the middle of something, and comes back.
            late = tc.draw(gs.lists(gs.integers(0, 4), min_size=2, max_size=2))
            # Shorter than two answers is no person's doing. One alone has a test of its own.
            discord.glances = [True] * late[0] + [False] * (2 + late[1]) + [True]
            if tc.draw(gs.booleans()):
                discord.see(False)
        discord.rivals = tc.draw(gs.lists(gs.sampled_from(("a rival", "🎉")), max_size=2))
        discord.troubles += tc.draw(gs.lists(gs.sampled_from(
            ((429, "3"), (429, "3600"), (503, "0"), "lost")), max_size=3))
        for _ in range(tc.draw(gs.integers(0, 6))):
            what = tc.draw(gs.sampled_from(
                ("post", "post", "post", "post", "edit", "edit", "break", "file", "react", "name", "delete",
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
                    kind = "plain" if KINDS[kind][0] is None else kind
                    turns = next((turn for turn in TURNS if kind in turn), (kind,))
                    discord.edit(mid, text, tc.draw(gs.sampled_from(turns)),
                                 partial=tc.draw(gs.sampled_from(("", "some", "most"))))
                    if tc.draw(gs.booleans()):
                        discord.touch(mid, "react")
                elif what == "break":
                    odd = [name for name, (own, _) in KINDS.items() if own is None]
                    discord.edit(mid, text, tc.draw(gs.sampled_from(odd)))
                elif what in ("file", "react"):
                    discord.touch(mid, what)
                else:
                    discord.delete(mid)

    def act_on_place(self, tc, discord, choice=(
            "open", "open", "thread", "thread", "thread", "hide", "hide", "rename", "rename",
            "swap", "same", "many names", "archive", "later", "remove", "many", "blink", "busy",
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
            discord.open(thread, PRIVATE_THREAD if private else 11, name, top,
                         invited=not private or tc.draw(gs.booleans()))
            if begin:
                copy = discord.new_id()
                discord.where[copy] = thread
                discord.messages[copy] = dict(discord.raw(copy, "plain", ""), type=21)
            discord.post("plain", "in a thread", None, thread)
        elif what == "hide" and discord.places[top]["hidden"]:
            discord.hide(top, False)
        elif what in ("hide", "blink") and not discord.places[top]["hidden"]:
            # The right goes, or is gone for a moment, perhaps while a change is on its way.
            old = [mid for mid, m in discord.messages.items() if m["channel_id"] == top
                   and m["type"] != 21 and KINDS[discord.first[mid][0]][0] is not None]
            if old:
                discord.edit(old[-1], "changed", partial="most")
            discord.hide(top, True)
            if what == "hide":
                return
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
            new = tc.draw(gs.sampled_from((f"{discord.titles[place][0]}, {count}", *NAMES)))
            discord.rename(place, new)
        elif what in ("swap", "same"):  # Also with one that is gone, or gets its name later.
            other = tc.draw(gs.sampled_from([*discord.places]))
            mine, its = (discord.places[p]["name"] for p in (place, other))
            discord.rename(place, its)
            if what == "swap" and other in there:
                discord.rename(other, mine)
        elif what == "many names":
            for count in range(12):
                discord.rename(place, f"name {count}")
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
        """Note which original a message names from the first time it is saved,
        whether Lalia has that one or not. saved is None for unknown."""
        for part in text.split("\n"):
            match part.split(" "):
                case ["put", _, mid, _, _, parent, _]:
                    at = time_of(mid)
                    if self.saved.get(at) is True:
                        continue  # The link of a saved message stays.
                    self.links.setdefault(at, set()).add("-" if parent == "-" else str(time_of(parent)))
                    self.saved[at] = saved

    async def live(self, ask, places):
        """What Lalia calls its channels, and what stands in them."""
        # Before the questions for each: one may be made in between.
        everything = await ask("names")
        names, shown = {}, {}
        for place in places.tops():
            for row in await ask(f"called {place}"):
                names[place] = mirror.named(row)
        # Every network has its own General, and nothing is there twice.
        # After a lost spool it has those of before, also one that the bot sees no more.
        self.assertLessEqual(len(everything), len(names.keys() | self.before) + 1)
        for place, made in places._db.execute(
                "SELECT id, made FROM places WHERE parent IS NULL").fetchall():
            if not made:
                continue
            rows = [row.split(" ") for row in await ask(f"show {place}")]
            rows = [(int(at), gone, bytes.fromhex(text).decode(), edited == "1", reply,
                     uncbor(bytes.fromhex(origin))) for _, at, edited, gone, reply, text, origin in rows]
            here = {"-", *(str(row[0]) for row in rows)}
            for at, gone, _, edited, reply, kept in rows:
                self.assertIn(reply, {link if link in here else "?" for link in self.links[at]})
                if gone == "0":
                    self.assertEqual(edited, 32 in kept, "only Discord's time makes it edited")
                if gone == "0" and 1 in kept:
                    fixed = {key: part for key, part in kept.items()
                             if key < 32 and key not in CONTENT}
                    self.assertEqual(self.fixed.setdefault(at, fixed), fixed, "signed once")
            # Never two of one message, deleted ones included.
            self.assertEqual(len({row[0] for row in rows}), len(rows))
            shown[place] = [(at, text, kept) for at, gone, text, _, _, kept in rows if gone == "0"]
        return names, shown

    async def session(self, tc, discord, home, acts=()):
        """One start of the bridge. It ends in the drawn fault, or when it is told to.
        acts: what happens one after another once all is here."""
        fault, count, turns = None, 0, 1 + len(acts)
        if tc:
            fault = tc.draw(gs.sampled_from((None, "before", "killed", "after")))
            count = tc.draw(gs.integers(1, 6))
            turns = tc.draw(gs.integers(1, 4))
        totals = []
        places = Places(home / "spool", "1", tell=lambda what: what == places_module.COMPARED or (
            totals if what.startswith("All old messages") else discord.private).append(what))
        if (tc and discord.copied is None and not all(map(discord.closed, discord.places))
                and tc.draw(gs.booleans())):
            # Somebody saves all, and much can change before it is used.
            discord.copied = self.copy(discord, home)
        if tc and not discord.history and tc.draw(gs.booleans()):
            discord.history = True
            places.start_history()
        driver = await mirror.Driver.start(BINARIES[0], "run", home)
        discord.name_room = driver.name_room
        progress = asyncio.Event()
        ask, asked = driver.ask, 0
        thirds = set()  # Channels that had another name just now.

        async def faulty(text, *why):
            nonlocal asked
            asked += 1
            for part in text.split("\n"):
                if not part.startswith("put "):
                    continue
                _, target, mid, _, _, parent, age = part.split(" ")
                if self.saved.get(time_of(mid)) is not True:
                    self.ages[mid] = age
                line = places._place(target)[4]
                # Only what is older than the line is never unread.
                self.assertEqual(age, "old" if int(mid) <= int(line) else "new")
                walked = discord.history and places.before(discord.where[mid]) is not None
                self.assertFalse(discord.wrong_answer(mid, parent, "0" if walked else line),
                                 (mid, parent, discord.first[mid]))
                if (parent == discord.where[mid] and parent in discord.messages
                        and int(parent) > int(places._place(target)[4])):
                    # Lalia links only to what it has.
                    self.assertIn(time_of(parent), self.saved, "before its beginning")
            self.link(text, None)  # Perhaps saved, also when it is cancelled.
            wishes = [part.split(" ") for part in text.split("\n")[1:]
                      if text.startswith("channels ")]
            for place, wish, now in wishes:
                again = place not in thirds and discord.asked.get(place) == wish
                discord.asked[place] = wish
                if now == "-" or not discord.rivals:
                    continue
                # Somebody in Lalia is faster. The bridge's own is newer, and must end. But if
                # it asked before without an answer, it may be there already, and theirs stays.
                rival = discord.rivals.pop()
                known = len(discord.titles[place])
                if again:
                    discord.perhaps[place] = {rival: known}
                else:
                    discord.outrun[place] = rival, known
                    discord.perhaps.pop(place, None)
                self.assertEqual(await ask(f"channels 1\n{place} {rival.encode().hex()} {now}"), [])
                discord.playful.pop(place, None)

            def told(answer):
                self.link(text, True)
                thirds.clear()
                thirds.update(line.split(" ")[1] for line in answer if wishes)
                for place, *_ in wishes:
                    if place not in thirds:
                        discord.outrun.pop(place, None)
                        discord.asked.pop(place, None)

            if fault is None or asked < count:
                answer = await discord.ask_lalia(places, ask, text)
                told(answer)
                progress.set()
                return answer
            if fault == "killed":
                async with driver.turn:
                    driver._send(text, driver._asked).cancel()
                    driver.process.kill()
            elif fault == "after":
                told(await ask(text))
            raise Broken

        async def collect(notify):
            def tell(what):
                discord.told = True

            rest = gateway._Rest("fake", discord.request, discord.patience, tell)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places, saved=discord.copied and Saved(discord.copied))

            def news():
                notify()
                progress.set()

            await gateway._run(client, places, news)

        async def bridge():
            await mirror.meet(places, driver)
            await mirror.mirror(places, driver, collect, lambda _: progress.set())

        async def playful():
            """Somebody renames a channel in Lalia. That is newer than all on Discord."""
            made = [place for place in places.tops() if await ask(f"called {place}")
                    and not discord.closed(place)]
            if made and tc.draw(gs.booleans()):
                place = tc.draw(gs.sampled_from(made))
                name = f"in Lalia {len(discord.playful)}"
                (now,) = await ask(f"called {place}")
                with discord.world:
                    count = len(discord.titles[place])
                    discord.perhaps.setdefault(place, {})[name] = count
                answer = await ask(f"channels 1\n{place} {name.encode().hex()} {now.split(' ')[1]}")
                self.assertEqual(answer, [])
                discord.playful[place] = name, count
                discord.perhaps.pop(place, None)

        def miscounted(shown):
            """How many messages the spool counts as a mere line, and how many are one."""
            # One that is written again only for its title waits, and is there already.
            counted, = places._db.execute("SELECT count(*) FROM odd").fetchone()
            lines = sum(inbox.ODD in kept.get(9, "") for rows in shown.values() for _, _, kept in rows)
            return counted != lines and (counted, lines)

        async def person():
            for turn in range(turns):
                if turn and tc is None:
                    with discord.world:
                        discord.sent += 1000
                        acts[turn - 1](discord)
                elif turn:
                    how = tc.draw(gs.sampled_from((None, "cut", "reconnect", "end")))
                    if how:
                        discord.leave(how)
                    if not discord.later:
                        await playful()
                    self.act(tc, discord)
                with discord.world:
                    while not turn and tc is None and discord.later:
                        discord.later.pop(0)()
                live = [], {}
                with suppress(TimeoutError):
                    async with asyncio.timeout(PATIENCE):
                        # The spool can still hold one that is deleted on Discord.
                        while (discord.wrong(places, *(live := await self.live(ask, places)))
                               or miscounted(live[1])):
                            await progress.wait()
                            progress.clear()
                self.assertIsNone(discord.wrong(places, *live))
                self.assertFalse(miscounted(live[1]), "lines in place of messages")
                if settled := discord.settled(places):
                    discord.settle(settled, (await self.live(ask, places))[0])
            raise Broken

        discord.blinded = discord.blind
        driver.ask = faulty
        try:
            async with asyncio.TaskGroup() as group:
                group.create_task(bridge())
                group.create_task(person())
        except* Broken:
            pass
        except* mirror.MirrorError as errors:
            self.assertEqual(fault, "killed", errors.exceptions)
        except* gateway.GatewayError as errors:
            (group,) = errors.exceptions  # Of the bridge's own tasks.
            self.assertEqual([str(error) for error in group.exceptions], [gateway._NO_CONTENT])
            self.assertTrue(discord.blinded)
            self.stops += 1
        finally:
            discord.wire = None
            discord.end()
            await driver.close()
            # The bridge cannot tell later whose name that is, and lets it stay.
            for place, (rival, count) in discord.outrun.items():
                discord.perhaps.setdefault(place, {})[rival] = count
            discord.outrun.clear()
            # An answer that came at the end may not be saved. It is asked for again.
            saved = [place for place, in places._db.execute(
                "SELECT id FROM places WHERE parent IS NULL AND line IS NOT NULL")]
            seen, = places._db.execute("SELECT count(*) FROM places WHERE kind = 12").fetchone()
            places.close()
        self.assertLessEqual(len(totals), discord.history)
        self.assertEqual(len(discord.private), len(
            [p for p in saved if discord.places[p]["permission_overwrites"]
             and p not in discord.of_before]) + seen)

    @hegel.test(database=False)
    def test_what_is_encoded_can_be_read(self, tc):
        number = gs.integers(-2**63, 2**64 - 1)
        leaf = gs.one_of(number, gs.booleans(), gs.text(max_size=300))
        value = tc.draw(gs.dicts(gs.integers(0, 70_000), gs.one_of(
            leaf, gs.lists(leaf, max_size=30), gs.dicts(gs.integers(0, 40), leaf)), max_size=30))
        read = uncbor(mirror.cbor(value))
        self.assertEqual((read, [*read]), (value, sorted(value)))
        self.assertEqual(json.dumps(read, sort_keys=True), json.dumps(value, sort_keys=True))

    def test_the_line_stays_until_the_message_can_be_read(self):
        discord = Discord()
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            spool = inbox.Inbox(Path(home) / "spool", "1")
            self.addCleanup(spool.close)

            def content():
                (row,) = spool.pending()
                return row["content"], row["author_name"], row["origin"].get("9")

            bad = discord.raw("9", "bad text", "")
            self.assertFalse(spool.ingest(CHANNEL, bad))
            self.assertEqual(spool.pending(), [])
            self.assertTrue(spool.unreadable(CHANNEL, "9"))
            self.assertEqual(content(), ("", "", inbox.ODD))
            # Until the full message is here it can be deleted, and only a
            # known message is asked for after a pause.
            for odd in ("bad text", "bad time", "no author", "bad file"):
                self.assertFalse(spool.ingest(CHANNEL, discord.raw("9", odd, "")))
                self.assertEqual(content(), ("", "", inbox.ODD))
            self.assertTrue(spool.ingest(CHANNEL, discord.raw("9", "plain", "one")))
            self.assertEqual(content(), ("one", "Ada", None))
            self.assertFalse(spool.ingest(CHANNEL, bad))
            self.assertTrue(spool.unreadable(CHANNEL, "9"))
            self.assertEqual(content(), ("one", "Ada", None))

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

    def test_the_end_of_lalia_is_told_once_also_if_nobody_asks(self):
        async def check(asks):
            process = Mock(stdout=asyncio.StreamReader(), stderr=asyncio.StreamReader())
            driver = mirror.Driver(process, lambda what: None)
            process.stdout.feed_data(b"ok\n")
            await driver.ask("back")
            ended = [driver.ended()] + ([driver.ask("names")] if asks else [])
            ended = [asyncio.create_task(task) for task in ended]
            await asyncio.sleep(0)
            process.stderr.feed_data(b"This bridge was removed.\n")
            process.stderr.feed_eof()
            process.stdout.feed_eof()
            told = await asyncio.gather(*ended, return_exceptions=True)
            self.assertEqual([str(error) for error in told if error is not None],
                             ["Lalia stopped taking messages. This bridge was removed."])

        for asks in (False, True):
            asyncio.run(check(asks))

    def test_nobody_gets_the_answer_to_a_cancelled_question(self):
        async def check():
            process = Mock(stdout=asyncio.StreamReader())
            driver = mirror.Driver(process, lambda what: None)
            first = asyncio.create_task(driver.ask("names"))
            await asyncio.sleep(0)
            second = asyncio.create_task(driver.ask("called 2"))
            await asyncio.sleep(0)
            first.cancel()
            await asyncio.wait([first])
            process.stdout.feed_data(b"name 61\nok\nname 62\nok\n")
            self.assertEqual(await second, ["name 62"])

        asyncio.run(check())

    def test_others_ask_while_files_are_read_and_nobody_gets_their_answer(self):
        async def check():
            async def moment():
                for _ in range(10):
                    await asyncio.sleep(0)

            process = Mock(stdout=asyncio.StreamReader())
            driver = mirror.Driver(process, lambda what: None)
            asks = lambda: process.stdin.write.call_count
            first = asyncio.create_task(driver.ask("names"))
            await moment()
            never = asyncio.create_task(driver.files("files 1", ""))  # Has no turn yet.
            await moment()
            never.cancel()
            process.stdout.feed_data(b"name 61\nok\n")
            await asyncio.wait([first, never])
            self.assertEqual((first.result(), asks()), (["name 61"], 1))
            files = asyncio.create_task(driver.files("files 2", ""))
            await moment()
            process.stdout.feed_data(b"ok\n")
            await moment()
            live = asyncio.create_task(driver.ask("called 2"))
            await moment()
            process.stdout.feed_data(b"name 62\nok\n")
            self.assertEqual((await live, files.done()), (["name 62"], False))
            # Its answer would not say of which message it is.
            with self.assertRaises(AssertionError):
                await driver.files("files 3", "")
            process.stdout.feed_data(b"here 2\ngiven\n")
            self.assertEqual((await files, asks()), (["here 2"], 3))

        async def soon():
            async with patiently(self):
                await check()

        asyncio.run(soon())

    def test_a_line_that_is_no_longer_there_is_not_counted(self):
        def changed(places, discord):
            places.ingest(CHANNEL, discord.raw("9", "plain", "one"))

        def deleted(places, discord):
            places.delete(CHANNEL, ["9"])

        for since, count in ((None, 1), (changed, 0), (deleted, 0)):
            with self.subTest(since=since), TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
                discord, places = Discord(), Places(Path(home) / "spool", "1")
                self.addCleanup(places.close)
                places.begin(discord.answered())
                places.listed([discord.known(discord.places[CHANNEL])], [])
                places.allowed(CHANNEL, discord.answered())
                places.start_history()
                places.unreadable(CHANNEL, "9")
                (row,) = places.pending()
                if since:
                    since(places, discord)
                places.only_a_line(row)  # Lalia answers only now.
                self.assertEqual(places._db.execute("SELECT count(*) FROM odd").fetchone(), (count,))

    def test_what_waits_in_the_spool_still_counts_after_a_lost_store(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, places = Discord(), Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            places.meet("one", 0)
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[CHANNEL])], [])
            places.allowed(CHANNEL, discord.answered())
            discord.sent += 60_000
            for written in (True, False):
                for kind in ("file", "unknown type"):
                    mid = discord.post(kind, "", None)
                    if not places.ingest(CHANNEL, discord.messages[mid]):
                        places.unreadable(CHANNEL, mid)
                if written:
                    places.ack(places.pending())

            def counted():
                return [places._db.execute(f"SELECT count(*) FROM {notes}").fetchone()[0]
                        for notes in ("messages", "odd", "attached")]

            self.assertEqual(counted(), [4, 2, 2])
            places.meet("another", 0)
            self.assertEqual(counted(), [2, 1, 1])

    def test_a_newer_copy_of_the_store_after_an_older_one_counts_as_lost_too(self):
        async def check(home):
            store = ["one", 0]

            class Lalia:
                async def ask(self, text, *why):
                    if text == "store":
                        return ["store {} {}".format(*store)]
                    store[1] = int(text.removeprefix("mark "))
                    return []

            def notes():
                places = Places(Path(home) / "spool", "1")
                self.addCleanup(places.close)
                return places

            lalia, places = Lalia(), notes()
            await mirror.meet(places, lalia)
            self.assertEqual(store, ["one", 0])
            await mirror.noted(places, lalia)
            newer = store[1]
            for before, lost in ((newer, False), (0, True), (newer, True)):
                store[1] = before
                await mirror.meet(places, lalia)
                self.assertEqual(store[1] > before, lost)
            # The notes know nothing of the newer copy.
            shutil.rmtree(Path(home) / "spool")
            store[1], places = 0, notes()
            await mirror.meet(places, lalia)
            await mirror.noted(places, lalia)
            store[1] = newer
            await mirror.meet(places, lalia)
            self.assertGreater(store[1], newer)

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            asyncio.run(check(home))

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

            async with patiently(self), asyncio.TaskGroup() as group:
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

    def test_a_held_thread_leaves_other_channels_free(self):
        async def check(places):
            discord = Discord()
            discord.open("3", 0, "other")
            places.begin(discord.answered())
            places.listed([discord.known(p) for p in discord.places.values()], [])
            for channel in (CHANNEL, "3"):
                places.allowed(channel, discord.answered())
                places.has(channel, discord.places[channel]["name"])
            discord.sent += 3000
            earlier = discord.post("plain", "older", None)
            key = "ab" * 48
            notes = places.sending
            notes.ready("42")
            notes.switch(CHANNEL, True)

            class Driver:
                async def ask(inner, text):
                    return []

            def write(token, entry, channel, mid, body, nonce, reference):
                status, data = discord.bot("POST", f"/api/v10/channels/{channel}/messages", {
                    "content": body, "nonce": nonce, "enforce_nonce": True,
                    "allowed_mentions": {"parse": [], "replied_user": False}})
                headers = {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset-After": "bad"}
                return status, headers, json.dumps(data).encode()

            rest = gateway._Rest("fake", discord.request, discord.sleep, write=write)
            notes.connect(rest.send)
            await notes.start(Driver())
            sender = notes.channels[CHANNEL]
            with self.assertRaises(sending.Retry):
                await sender.create(sending.Post(CHANNEL, key, 2**60, "Bo", "one"))
            parent = next(reversed(discord.messages))
            thread = discord.post("plain", "beginning", parent)
            discord.open(thread, 11, "thread", CHANNEL)
            places.listed([], [discord.known(discord.places[thread])])
            places.reached(thread)
            # The thread's own reply has a known target. Its beginning
            # answers the bot message whose receipt is still missing.
            reply = discord.post("plain", "in thread", earlier, thread)
            other = discord.post("plain", "independent", None, "3")
            for channel, mid in ((thread, reply), (CHANNEL, thread), ("3", other)):
                self.assertTrue(places.ingest(channel, discord.messages[mid]))

            def take():
                rows = places.pending()
                result = [(row["message_id"], places.answers(row)) for row in rows]
                places.ack(rows)
                return result

            discord.troubles.append((403, "0"))
            with self.assertRaises(sending.Pause):
                await sender.recover()
            self.assertEqual(take(), [(other, None)])
            self.assertEqual(places.pending(), [])
            await sender.recover()
            self.assertEqual(take(), [(thread, "@" + key)])
            self.assertEqual(take(), [(reply, earlier)])
            self.assertEqual(places.pending(), [])

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            with closing(Places(Path(tmp) / "spool", "1")) as places:
                asyncio.run(check(places))

    def test_the_beginning_of_a_thread_goes_before_its_messages(self):
        discord = Discord()

        async def check(places):
            rest = gateway._Rest("fake", discord.request, discord.patience)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)
            async with patiently(self), asyncio.TaskGroup() as group:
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

    def test_a_private_thread_is_named_once_and_cannot_steer_a_terminal(self):
        discord, told = Discord(), []
        thread = discord.new_id()
        discord.open(thread, PRIVATE_THREAD, "a\x1b[2J\u202e plan", CHANNEL)
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1", tell=told.append)
            self.addCleanup(places.close)
            for _ in range(2):
                places.listed([discord.known(discord.places[CHANNEL])],
                              [discord.known(discord.places[thread])])
        self.assertEqual(told, ["The bot can read the private thread a[2J plan. "
                                "Everybody in Lalia can read it too."])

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

            async with patiently(self), asyncio.TaskGroup() as group:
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

    def walk(self, discord, home, stop=lambda written: False, refuses=(), lalia=None, said=None,
             saved=None, alone=False, last="All old messages", store=None, progress=None):
        """One start with a made-up Lalia, until everything is read or stop says so.
        Returns what was written, and where the pages that the walk saved began.
        self.offered has the pages for Lalia.
        said takes what the owner is told, and what begins like last ends the run.
        saved: the file of a copy; then it ends when all is compared. alone: without Discord.
        store: the name and the mark that Lalia has."""
        written, pages = [], []
        offered = self.offered = []

        class Lalia:
            name_room = 128

            async def ended(self):
                """It goes on for as long as the test."""

            async def ask(self, text, *why):
                first, *page = text.split("\n")
                if first.startswith("channels "):
                    return [f"full {part.split(' ')[0]}" for part in page
                            if part.split(" ")[0] in refuses]
                if page:
                    offered.append([part.split(" ")[2] for part in page])
                answers = []
                for part in page or [first]:
                    what, channel, *rest = part.split(" ")
                    answers += await lalia(part) or [] if lalia else []
                    if what == "put":
                        written.append((channel, rest[0], rest[-1]))
                if what == "put" and stop(written):
                    raise Broken
                return answers

        async def check(places):
            rest = gateway._Rest("fake", discord.request, discord.patience)
            copy = saved and Saved(saved)
            client = gateway._Alone(None, "1", {}, Alone(copy), places=places, saved=copy) if (
                alone) else gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                             places=places, saved=copy)

            async def collect(notify):
                await gateway._run(client, places, notify)

            async def end():
                walked = [p for p, about in discord.places.items()
                          if discord.whole(p) and about["type"] != FORUM and about["invited"]
                          and discord.home(p) not in refuses]
                while not all(places.before(p) == "0" for p in walked) or [
                        place for place, in places._db.execute(
                            "SELECT channel FROM messages WHERE pending = 1").fetchall()
                        if place not in refuses] or (
                        said is not None and not any(line.startswith(last) for line in said)):
                    await asyncio.sleep(0.001)
                raise Broken

            async with patiently(self), asyncio.TaskGroup() as group:
                group.create_task(mirror.mirror(places, Lalia(), collect))
                group.create_task(end())

        places = self.places = Places(Path(home) / "spool", "1",
                                      tell=(lambda what: None) if said is None else said.append,
                                      progress=(lambda text: None) if progress is None else progress.append)
        save = places.older

        def older(channel, before, *page):
            pages.append((channel, before))
            return save(channel, before, *page)

        places.older = older
        try:
            if store:
                places.meet(*store)
            places.start_history()
            asyncio.run(check(places))
        except* Broken:
            pass
        finally:
            discord.wire = None
            discord.end()
            places.close()
        return written, pages

    def test_the_walk_goes_back_page_by_page_and_goes_on_after_a_break(self):
        discord = Discord()
        discord.history = True
        for _ in range(700):
            discord.post("plain", "one", None)
        old = [*discord.messages]
        discord.sent += 5000
        waiting, live = [], []

        async def lalia(text):
            waiting.append(self.places._db.execute(
                "SELECT count(*) FROM messages WHERE pending = 1 AND queue = 1").fetchone()[0])
            if text.startswith("put") and not live:
                discord.sent += 1000
                discord.post("plain", "now", None)
                live.append(list(discord.messages)[-1])
                while not self.places.known_page(CHANNEL, live[0], live[0], 1):
                    await asyncio.sleep(0)
                for _ in range(500):  # Time enough to ask for a page too early.
                    await asyncio.sleep(0)

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            # It ends when Lalia has the second page, but the spool does not know it.
            first, pages = self.walk(discord, home, lambda written: len(written) == 2 * 256 + 1,
                                     lalia=lalia)
            self.assertEqual(self.offered, [old[-256:], old[-512:-256]])
            second, more = self.walk(discord, home)
            self.assertEqual(self.offered, [old[-512:-256], old[:-512]])
        self.assertLessEqual(max(waiting), 256)
        # A live one goes alone, after the page under way and before the next.
        self.assertEqual(first[256][1:], (live[0], "new"))
        self.assertEqual({age for _, _, age in first[:256] + first[257:] + second}, {"old"})
        self.assertEqual(len({*pages, *more}), 9)
        self.assertEqual(len(pages + more), 9, "each page once, and an empty one")

    def test_a_channel_that_closes_in_the_middle_gives_what_was_read_as_a_page(self):
        discord = Discord()
        discord.history = True
        for _ in range(150):
            discord.post("plain", "one", None)
        old = [*discord.messages]
        discord.sent += 5000
        answer = discord.answer

        def refuses(path):
            if f"before={old[50]}&" in path:
                discord.places[CHANNEL]["hidden"] = True
            return answer(path)

        discord.answer = refuses
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            self.walk(discord, home, lambda written: len(written) == 100)
            self.assertEqual(self.offered, [old[50:]])
            self.assertTrue(discord.closed(CHANNEL))
            discord.places[CHANNEL]["hidden"] = False
            discord.answer = answer
            self.walk(discord, home)
            # The end of the first run came before the spool knew.
            self.assertEqual(sum(self.offered, [])[-50:], old[:50])

    def copy(self, discord, home):
        """The file in which somebody saved all that the bot can read now."""
        path = Path(home) / "copy.sqlite3"
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("CREATE TABLE channels(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE messages(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE histories(id TEXT PRIMARY KEY, status TEXT NOT NULL)")
            for place in discord.places:
                if discord.closed(place):
                    continue
                kept = [(mid, json.dumps(m)) for mid, m in discord.messages.items()
                        if m["channel_id"] == place]
                db.execute("INSERT INTO channels VALUES (?, ?)",
                           (place, json.dumps(discord.known(discord.places[place]))))
                db.executemany("INSERT INTO messages VALUES (?, ?)", kept)
                db.execute("INSERT INTO histories VALUES (?, ?)",
                           (place, "histories_read" if kept else "empty_histories"))
        return path

    def saved_before(self, home, files={}):
        """A channel and a thread, a copy of them, and what changed since. files: of which
        message, counted from the first one, each is; the thread's come last."""
        discord = Discord()
        discord.history = True
        for n in range(300):
            discord.post("plain", f"text {n}", None)
        old = [*discord.messages]
        discord.open(old[9], 11, "a thread", CHANNEL)
        for n in range(3):
            discord.post("plain", f"in the thread {n}", None, old[9])
        posted = [*old, *(mid for mid, place in discord.where.items() if place == old[9])]
        for file, n in files.items():
            discord.messages[posted[n]]["attachments"].append(dict(FILE, id=file))
        copy = self.copy(discord, home)
        discord.edit(old[5], "changed")
        discord.delete(old[6])
        for n in range(150):
            discord.post("plain", f"newer {n}", None)
        discord.sent += 5000
        return discord, old, copy

    async def noted(self, text):
        """What Lalia was given last for each message."""
        if text.startswith(("put ", "gone ")):
            self.given[text.split(" ")[2]] = text

    def test_old_messages_come_from_a_saved_copy_and_only_newer_ones_from_discord(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            self.given = {}
            discord, old, copy = self.saved_before(home)
            before = copy.read_bytes(), copy.stat().st_mtime_ns
            asked, answer = [], discord.answer
            discord.answer = lambda path: asked.append(path) or answer(path)
            said, progress = [], []
            self.walk(discord, home, saved=copy, lalia=self.noted, said=said, last=places_module.COMPARED,
                      progress=progress)
            self.assertEqual(progress[-1], "Saved history: 100 % read, 303 of 303")
            self.assertEqual(len([line for line in said if line.startswith("All old messages")]), 1)
            # Nothing is missing, not even what is gone on Discord: until the comparison.
            self.assertEqual({*self.given}, {*discord.messages, old[6]})
            newest = sorted((mid for mid in self.given if discord.where[mid] == CHANNEL), key=int)
            self.assertEqual(self.offered[0], newest[-256:])
            self.assertIn("changed".encode().hex(), self.given[old[5]])
            self.assertTrue(self.given[old[6]].startswith("gone "), self.given[old[6]])
            walked = [path for path in asked if f"/{CHANNEL}/messages?before=" in path]
            # Two pages reach into the copy. The rest is the comparison of 450.
            self.assertLessEqual(len(walked), 2 + 5, walked)

            # It is compared once. A new session looks at the last days only.
            self.given = {}
            with patch.object(places_module, "RECENT", 0):
                discord.edit(old[7], "missed")
                self.walk(discord, home, saved=copy, lalia=self.noted, said=[])
                self.assertEqual(self.given, {})
                again = Places(Path(home) / "spool", "1")
                again.compare_again()
                again.close()
                self.walk(discord, home, saved=copy, lalia=self.noted, said=[],
                          last=places_module.COMPARED)
                self.assertEqual([*self.given], [old[7]])
            self.assertEqual((copy.read_bytes(), copy.stat().st_mtime_ns), before)
            self.assertEqual(sorted(path.name for path in Path(home).iterdir()),
                             ["copy.sqlite3", "spool"])

    def test_saved_history_progress_follows_the_committed_walk(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord = Discord()
            discord.history = True
            for _ in range(300):
                discord.post("plain", "private", None)
            copy = self.copy(discord, home)
            progress = []
            # The first 256 are in the spool, but Lalia hasn't answered.
            self.walk(discord, home, lambda written: True, saved=copy, alone=True, progress=progress)
            self.assertEqual(progress, [
                "Saved history: 0 % read, 0 of 300", "Saved history: 33 % read, 100 of 300",
                "Saved history: 66 % read, 200 of 300", "Saved history: 85 % read, 256 of 300"])
            progress.clear()
            self.walk(discord, home, saved=copy, alone=True, progress=progress, said=[])
            self.assertEqual(progress, ["Saved history: 85 % read, 256 of 300",
                                        "Saved history: 100 % read, 300 of 300"])

    def test_a_saved_copy_needs_no_discord(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home)
            there = [mid for mid in discord.messages if int(mid) <= int(old[-1])
                     or discord.where[mid] != CHANNEL] + [old[6]]
            discord.answer = Mock(side_effect=AssertionError)
            for expected in (there, []):  # The second start finds nothing new.
                self.given = {}
                self.walk(discord, home, saved=copy, alone=True, lalia=self.noted, said=[])
                self.assertEqual({*self.given}, {*expected})
            discord.answer.assert_not_called()

    def test_a_lost_store_gets_the_saved_and_the_live_messages_again(self):
        # A new store, and an older copy of the same one.
        for store in (("another", 0), ("one", 1)):
            with self.subTest(store=store), TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
                self.given = {}
                discord, old, copy = self.saved_before(home)
                self.walk(discord, home, saved=copy, lalia=self.noted, said=[],
                          last=places_module.COMPARED, store=("one", 0))
                discord.sent += 1000
                live = discord.post("plain", "now", None)
                self.walk(discord, home, saved=copy, lalia=self.noted, said=[], last="never",
                          stop=lambda written: live in [mid for _, mid, _ in written], store=("one", 100))
                self.assertTrue(self.given[live].endswith(" new"))
                before = self.given
                there = {mid: text for mid, text in before.items() if not text.startswith("gone ")}
                # Of each kind Lalia has every other one. Two of them go on Discord now, one
                # that the copy has and one that only Lalia can name.
                has = {mid: there[mid] for mid in [*there][::2] if mid != live}
                gone = [next(mid for mid in has if start < int(mid) and discord.where[mid] == CHANNEL)
                        for start in (int(old[20]), int(old[-1]))]
                for mid in gone:
                    discord.delete(mid)

                async def lalia(text):
                    await self.noted(text)
                    what, channel, *_ = text.split(" ")
                    if what == "kept" and channel == CHANNEL:
                        return [f"here {mid} {'-' if at == CHANNEL else at}"
                                for mid in has for at in [discord.where[mid]]]

                self.given = {}
                self.walk(discord, home, saved=copy, lalia=lalia, said=[],
                          last=places_module.COMPARED, store=store)
                now = {**has, **self.given}
                for mid in gone:
                    self.assertTrue(now[mid].startswith("gone "), now[mid])
                self.assertEqual({mid: text for mid, text in now.items() if not text.startswith("gone ")},
                                 {mid: text for mid, text in there.items() if mid not in gone})

    def test_progress_renews_one_line_and_leaves_notices_and_a_stop_on_their_own(self):
        async def run(places, driver, collect, wrote, files):
            wrote(1)
            wrote(2)
            places.tell("A notice.")
            places.progress("Files: 10 % read")
            places.progress("Files: 20 %")
            raise Broken

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            home = Path(home)
            mirror.setup(home, "1")
            mirror.keep(home / "token", "made up")
            with redirect_stdout(io.StringIO()):
                mirror.history(home)
            for tty in (True, False):
                with (patch.object(mirror.Driver, "start", AsyncMock()), patch.object(mirror, "mirror", run),
                      patch.object(mirror, "meet", AsyncMock()), redirect_stdout(io.StringIO()) as out):
                    out.isatty = lambda: tty
                    with self.assertRaises(Broken):
                        asyncio.run(mirror.run("", home))
                between = "\r" if tty else "\n"
                self.assertEqual(out.getvalue(), "Messages and changes written to Lalia: 1" + between +
                                 "Messages and changes written to Lalia: 3\nA notice.\n" +
                                 "Files: 10 % read" + between + "Files: 20 %" + ("     " if tty else "") + "\n")
            # EIO on a log file and other errors on a terminal are real failures.
            for tty, code in ((False, errno.EIO), (True, errno.ENOSPC)):
                with redirect_stdout(Mock()) as out:
                    out.isatty.return_value = tty
                    out.write.side_effect = OSError(code, "write failed")
                    with self.assertRaises(OSError) as error:
                        mirror._Terminal().progress("Files: 10 % read")
                    self.assertEqual(error.exception.errno, code)

    def test_only_a_trial_with_a_copy_may_lack_the_token(self):
        async def only(places, driver, collect, wrote, files):
            await collect(None)

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            home, (_, _, copy) = Path(home), self.saved_before(home)
            other = home / "other"
            other.mkdir()
            mirror.setup(other, "3")
            with self.assertRaisesRegex(mirror.MirrorError, "another Discord server"):
                mirror.saved(other, copy)
            with self.assertRaises(FileNotFoundError):
                asyncio.run(mirror.run("", other))
            with redirect_stdout(io.StringIO()):
                mirror.saved(home, copy)
            for token in (None, "made up"):
                if token:
                    mirror.keep(home / "token", token)
                with (patch.object(mirror.Driver, "start", AsyncMock()), patch.object(mirror, "mirror", only),
                      patch.object(mirror, "meet", AsyncMock()),
                      patch.object(gateway, "collect", AsyncMock()) as collect):
                    asyncio.run(mirror.run("", home))
                self.assertEqual(collect.await_args.args[:2], (token, "1"))
                self.assertEqual(collect.await_args.kwargs["saved"].guild, "1")

    def test_a_live_change_is_newer_than_a_saved_copy(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            self.given = {}
            discord, old, copy = self.saved_before(home)

            async def lalia(text):
                await self.noted(text)
                if len(self.given) == 1:
                    # It has no time of its own that would show which one is newer.
                    discord.touch(old[3], "react")
                    while not self.places.known_page(CHANNEL, old[3], old[3], 1):
                        await asyncio.sleep(0)

            self.walk(discord, home, saved=copy, lalia=lalia, stop=lambda written: len(written) >= 257)
            # Neither the comparison nor the look at the last days may repair it.
            with (patch.object(places_module.Places, "unsure", lambda self, begun: []),
                  patch.object(places_module, "RECENT", 0)):
                self.walk(discord, home, saved=copy, lalia=self.noted, said=[])
            self.assertIn("👍".encode().hex(), self.given[old[3]])

    def test_a_page_that_the_spool_did_not_note_comes_once_with_what_changed_since(self):
        """The bridge is killed when Lalia has the page."""
        ask, asked = mirror.Driver.ask, []

        async def late(driver, text, *why):
            answer = await ask(driver, text, *why)
            if text.startswith("page "):
                asked.append(text)
                if len(asked) == 1:
                    raise Broken
            return answer

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home = Path(tmp)
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0
            discord = Discord()
            discord.history = True
            places = Places(home / "spool", "1")
            places.start_history()
            places.close()
            old = [discord.post(kind, f"text {n}", None) for n, kind in enumerate(
                ("plain", "plain", "plain", "unknown type", "file", "plain"))]
            discord.sent += 5000
            with patch.object(mirror.Driver, "ask", late):
                asyncio.run(self.session(None, discord, home))
                self.assertEqual(len(asked), 1)
                discord.edit(old[0], "changed")
                discord.delete(old[1])
                discord.touch(old[2], "react")
                discord.edit(old[3], "good again", "plain")
                # All of it is right at the end, and nothing is there twice.
                asyncio.run(self.session(None, discord, home))
            self.assertGreater(len(asked), 1)

    def test_too_many_lines_stop_the_walk_before_they_are_signed(self):
        """20 are always fine, then one in 1000. After a look it goes on until they are twice as many."""
        def server(odd, plain):
            discord = Discord()
            discord.history = True
            for kind in ["plain"] * plain + ["unknown type"] * (odd - 2) + ["bad time", "bad file"]:
                discord.post(kind, "a word", None)
            discord.sent += 5000
            return discord

        def stopped(discord, home):
            with self.assertRaises(ExceptionGroup) as error:
                self.walk(discord, home, said=[])
            (reason,) = error.exception.exceptions[0].exceptions
            self.assertIsInstance(reason, mirror.MirrorError)
            return str(reason)

        def total(discord, home, lalia=None):
            said = []
            written, _ = self.walk(discord, home, said=said, lalia=lalia)
            return written, said

        async def too_large(text):
            return [f"line {plain[0]}"] if text.startswith(f"put {CHANNEL} {plain[0]} ") else None

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            homes = [Path(tmp) / name for name in "abc"]
            discord = server(19, 5)
            plain = [*discord.messages]
            written, said = total(discord, homes[0], too_large)
            self.assertEqual(len(written), 24)
            self.assertEqual(said, [
                "All old messages that the bot can read now are in Lalia. Of 24 messages, 20 are only a "
                "line that says that Lalia cannot show them; 17 of kind 99; 3 of kind 0 (an ordinary "
                "message)."])
            # The next start knows it too, and one that Lalia can read again is no line any more.
            discord.edit(plain[0], "short")
            discord.edit(plain[-1], "good again", "plain")
            self.assertIn("Of 24 messages, 18 are", total(discord, homes[0])[1][0])

            discord = server(21, 100)
            reason = stopped(discord, homes[1])
            self.assertIn("21 are only a line", reason)
            self.assertIn("19 of kind 99; 2 of kind 0", reason)
            self.assertNotIn("discord.com", reason)
            self.assertIn("21 are only a line", stopped(discord, homes[1]))
            (homes[1] / "server").write_text("1")
            (homes[1] / "server").chmod(0o600)
            with redirect_stdout(io.StringIO()) as out:
                mirror.main(["lines", str(homes[1])])
            shown = out.getvalue().splitlines()[1:]
            self.assertEqual(len(shown), 2 + 3)
            for one in shown:
                *_, place, mid = one.split("/")
                self.assertEqual((discord.where[mid], discord.first[mid][0] != "plain"), (place, True))
            written, said = total(discord, homes[1])
            self.assertEqual({mid for _, mid, _ in written}, {*discord.messages})
            self.assertIn("Of 121 messages, 21 are", said[0])
            discord.sent += 5000
            for _ in range(22):
                discord.post("unknown type", "", None)
            self.assertIn("43 are only a line", stopped(discord, homes[1]))

            # One in 1000 is a small share.
            discord = server(21, 0)
            with Places(homes[2] / "spool", "1")._db as db:
                db.execute("CREATE TEMP TABLE n AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL "
                           "SELECT i + 1 FROM n WHERE i < 21000) SELECT i FROM n")
                db.execute("INSERT INTO messages(channel, message, payload, pending, deleted) "
                           "SELECT '3', i, '{}', 0, 0 FROM n")
            self.assertIn("Of 21021 messages, 21 are", total(discord, homes[2])[1][0])

    def test_the_next_page_waits_until_lalia_has_this_one_or_refuses(self):
        async def check(places):
            for settle, more in ((lambda: places.ack(places.pending()), True),
                                 (lambda: places.refused(CHANNEL, "general", "full", places.asks()), False)):
                before = places.position(CHANNEL)
                page = [Discord().raw(str(int(before) - 1), "plain", "one")]
                places.older(CHANNEL, before, page, 0)
                room = asyncio.create_task(places.room(CHANNEL))
                for _ in range(10):
                    await asyncio.sleep(0)
                self.assertFalse(room.done())
                settle()
                async with patiently(self):
                    self.assertEqual(await room, more)

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, places = Discord(), Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[CHANNEL])], [])
            places.allowed(CHANNEL, discord.answered())
            places.start_history()
            places.walk(CHANNEL, [], None)
            asyncio.run(check(places))

    def test_an_old_message_of_a_long_thread_answers_its_beginning(self):
        discord, answers = Discord(), {}
        discord.history = True
        discord.post("plain", "one", None)
        begun, alone = list(discord.messages)[0], discord.new_id()
        discord.open(begun, 11, "from a message", CHANNEL)
        discord.open(alone, 11, "from nothing", CHANNEL)
        # More than one page each. The channel is the longest, so its own walk
        # comes to the beginning of the thread long after the thread is written.
        for place, count in ((CHANNEL, 530), (begun, 130), (alone, 130)):
            for _ in range(count):
                discord.post("plain", "one", None, place)
        for _ in range(5):  # More than one page of those too.
            old = discord.new_id()
            discord.open(old, 11, "forgotten", CHANNEL)
            discord.post("plain", "one", None, old)
            discord.archive(old)
        discord.sent += 5000

        async def lalia(text):
            if text.startswith("put "):
                _, _, mid, _, _, parent, _ = text.split(" ")
                answers[mid] = parent

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            # A break just after the archive list is saved. The first messages
            # of active threads can now be written before that list is read.
            self.walk(discord, home, lambda _: self.places.archive_known(CHANNEL), lalia=lalia)
            asked = []
            answer = discord.answer
            discord.answer = lambda path: asked.append(path) or answer(path)
            self.walk(discord, home, lalia=lalia)
            # Each list of old threads is read once, not at every later question.
            lists = [path.split("?")[0] for path in asked if "archived" in path]
            self.assertEqual(sorted(lists), sorted({*lists}))
            self.assertEqual(len(lists), 2)
        first = next(mid for mid, at in discord.where.items() if at == alone)
        self.assertEqual({}, {mid: answers.get(mid) for mid, at in discord.where.items()
                              if answers.get(mid) != {
                                  begun: begun, alone: "-" if mid == first else first}.get(at, "-")})

    def test_the_walk_brings_private_channels_and_leaves_refused_ones(self):
        discord = Discord()
        discord.history = True
        discord.open("8", 0, "staff", private=True)
        discord.open("9", 0, "small")
        thread, closed = discord.new_id(), discord.new_id()
        discord.open(thread, PRIVATE_THREAD, "a thread", "8")
        discord.open(closed, PRIVATE_THREAD, "another", "8", invited=False)
        for place in (CHANNEL, "8", "9", thread, closed):
            for _ in range(120):
                discord.post("plain", "one", None, place)
        discord.archive(thread)
        discord.sent += 5000
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            written, _ = self.walk(discord, home, refuses={"9"})
            places = Places(Path(home) / "spool", "1")
            self.assertEqual(places.start_history(), 3)
            places.close()
        self.assertEqual({mid for _, mid, _ in written}, {
            mid for mid, at in discord.where.items() if at in (CHANNEL, "8", thread)})

    def test_an_edit_of_an_old_message_waits_for_the_owners_start(self):
        discord = Discord()
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            old = discord.raw(discord.new_id(), "plain", "one")
            discord.sent += 1000
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[CHANNEL])], [])
            line = places.allowed(CHANNEL, discord.answered())
            self.assertEqual((places.position(CHANNEL), places.counts_from(CHANNEL)), ("0", line))
            places.ingest(CHANNEL, old)
            self.assertEqual(places.pending(), [])
            places.start_history()
            self.assertIsNone(places.position(CHANNEL))
            self.assertEqual(places.counts_from(CHANNEL), "0")
            places.ingest(CHANNEL, old)
            self.assertEqual(len(places.pending()), 1)

    def test_a_new_channels_first_message_precedes_the_archive_questions(self):
        async def check(home, count):
            discord, asked = Discord(), []
            for n in range(count - 1):
                discord.open(str(100 + n), 0, f"room {n}")
            finished = asyncio.Event()

            class Notes(Places):
                def walked(self):
                    super().walked()
                    finished.set()

            def request(token, path):
                asked.append(path)
                return discord.request(token, path)

            places = Notes(Path(home) / "spool", "1")
            rest = gateway._Rest("fake", request, discord.patience)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=places)
            with closing(places):
                async with patiently(self), asyncio.TaskGroup() as group:
                    running = group.create_task(gateway._run(client, places, lambda: None))
                    await finished.wait()
                    finished.clear()
                    asked.clear()
                    with discord.world:
                        discord.sent += 2000
                        new = discord.new_id()
                        discord.open(new, 0, "new")
                        discord.post("plain", "first", None, new)
                    await finished.wait()
                    running.cancel()
                self.assertEqual([row["content"] for row in places.pending()], ["first"])
            listing = asked.index("/guilds/1/channels")
            first = next(i for i, path in enumerate(asked)
                         if path.startswith(f"/channels/{new}/messages?after="))
            self.assertLessEqual(first - listing - 1, 3)
            self.assertEqual(sum("/threads/archived/" in path for path in asked[first:]),
                             2 * (count + 1))

        for count in (1, 40):
            with self.subTest(count=count), TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
                asyncio.run(check(home, count))

    def test_a_channel_comes_with_the_first_allowed_read_and_needs_no_message(self):
        asked = []

        class Lalia:
            name_room = 128

            async def ask(self, text, *why):
                asked.append(text.split(" ")[:2])
                return []

        async def start(places):
            task = asyncio.create_task(mirror.deliver(places, asyncio.Event(), Lalia()))
            for _ in range(20):
                await asyncio.sleep(0)
            task.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await task

        discord = Discord()
        discord.open("9", FORUM, "ideas")
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            places.begin(discord.answered())
            places.listed([discord.known(discord.places[p]) for p in (CHANNEL, "9")], [])
            asyncio.run(start(places))
            self.assertEqual(asked, [])  # The list alone gives no right to a name.
            places.allowed("9", discord.answered())
            for _ in range(2):  # Once is enough.
                asyncio.run(start(places))
                self.assertEqual(asked, [["called", "9"], ["channels", "1\n9"]])

    def test_a_new_title_goes_to_the_beginning_of_a_forum_thread(self):
        discord, written = Discord(), []
        discord.open("9", FORUM, "ideas")
        discord.sent += 5000
        thread = discord.new_id()
        discord.open(thread, 11, "one", "9")
        discord.post("plain", "text", None, thread, mid=thread)
        discord.post("plain", "answer", None, thread)

        def deliver(places, meanwhile=lambda: None):
            while rows := places.pending():
                for row in rows:
                    said = mirror.origin(row, places).get(34), row["content"]
                    written.append((row["message_id"] == thread, said))
                    meanwhile()
                    meanwhile = lambda: None
                    places.ack([row])

        def rename(places, name):
            discord.places[thread]["name"] = name
            places.listed([], [discord.known(discord.places[thread])])

        def untitled(places):
            found = places.untitled()
            self.assertEqual([place for place, _ in found], [thread])
            return found[0]

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            places.begin(discord.clock() - 1000)
            places.listed([discord.known(discord.places["9"])],
                          [discord.known(discord.places[thread])])
            places.allowed("9", discord.clock() - 1000)
            for message in discord.messages.values():
                places.ingest(thread, message)
            places.reached(thread)
            # Renamed while its message is on the way to Lalia: both are written.
            deliver(places, lambda: rename(places, "two"))
            self.assertEqual([said for first, said in written if first],
                             [("one", "text"), ("two", "text")])
            self.assertEqual(places.untitled(), [])
            for name in ("three", "two"):
                written.clear()
                rename(places, name)
                place, sequence = untitled(places)
                places.retitle(place, sequence, discord.messages[thread])
                deliver(places)
                self.assertEqual(written, [(True, (name, "text"))])
                self.assertEqual(places.untitled(), [])
            # An edit that came during the question is newer than the answer.
            rename(places, "four")
            place, sequence = untitled(places)
            old = discord.messages[thread]
            discord.edit(thread, "newer")
            places.ingest(thread, discord.messages[thread])
            places.retitle(place, sequence, old)
            written.clear()
            deliver(places)
            self.assertEqual(written, [(True, ("four", "newer"))])
            # Unreadable now: Lalia keeps its text, and nobody asks again and again.
            rename(places, "five")
            place, sequence = untitled(places)
            places.retitle(place, sequence, discord.raw(thread, "bad text", ""))
            self.assertEqual((places.pending(), places.untitled()), ([], []))
            # Deleted on Discord, without an event.
            rename(places, "six")
            place, sequence = untitled(places)
            places.retitle(place, sequence, None)
            self.assertEqual([row["deleted"] for row in places.pending()], [True])

    def test_after_a_lost_spool_what_came_meanwhile_counts_and_what_is_older_does_not(self):
        discord = Discord()
        discord.open("9", 0, "quiet")
        old = [discord.post("plain", f"old {n}", None) for n in range(3)]
        silent = discord.post("plain", "silent", None, "9")
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            home, fresh = Path(tmp), []
            network(home)
            self.links, self.saved, self.fixed, self.ages, self.stops = {}, {}, {}, {}, 0

            def lines(begin=False):
                places = Places(home / "spool", "1")
                try:
                    if begin:
                        places.start_history()
                        discord.history = True
                        return None
                    return [int(places.line(place)) for place in (CHANNEL, "9")]
                finally:
                    places.close()

            lines(begin=True)
            asyncio.run(self.session(None, discord, home, [
                lambda discord: fresh.append(discord.post("plain", "new", None))]))
            first, _ = lines()
            self.assertTrue(int(old[-1]) <= first < int(fresh[0]))
            shutil.rmtree(home / "spool")
            discord.sent += 60_000
            meanwhile = discord.post("plain", "nobody was there", None)
            discord.sent += 60_000
            lines(begin=True)
            # Each message goes to Lalia again, and session() looks at its age and at all rows.
            self.before = {CHANNEL, "9"}
            # Of this channel only the line before its first message that counted.
            line = (int(fresh[0]) >> 22 << 22) - 1
            discord.lines[CHANNEL] = {str(line)}
            asyncio.run(self.session(None, discord, home))
            again, quiet = lines()
            self.assertEqual(again, line)
            # Nothing counted there, so it begins at the first read again.
            self.assertGreater(quiet, int(meanwhile))
            self.assertGreater(quiet, int(silent))

    def test_a_lost_store_is_told_and_the_bridge_can_still_be_ended(self):
        async def check(home):
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            await driver.ask(f"channels 1\n{CHANNEL} {b'general'.hex()} -")
            await driver.close()
            for file in (home / "bridge").glob("lalia.sqlite3*"):
                file.unlink()
            # Each start waits, and its end leaves the store free for the next.
            for _ in range(2):
                told = asyncio.Event()
                started = asyncio.create_task(mirror.Driver.start(
                    BINARIES[0], "run", home,
                    tell=lambda what: told.set() if what == mirror.LOST else None))
                ended = asyncio.create_task(told.wait())
                await asyncio.wait([started, ended], return_when=asyncio.FIRST_COMPLETED)
                self.assertFalse(started.done())
                started.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await started

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp, patch.object(
                mirror.Driver, "patience", 0):
            network(Path(tmp))
            asyncio.run(check(Path(tmp)))

    def grab(self, folder, stamp, files):
        """A dated list, and what lies there: ID, message, channel, bytes. None: it was not saved."""
        lines = []
        for file, message, channel, data in files:
            if data is None:
                lines.append({"attachment_id": file, "message_id": message, "channel_id": channel,
                              "status": "failed"})
                continue
            path = f"files/{channel}/{file}-{stamp}"
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / path).write_bytes(data)
            lines.append({"attachment_id": file, "message_id": message, "channel_id": channel, "name": "x",
                          "path": path, "bytes": len(data), "listed_size": 1, "size_matches": False,
                          "sha256": sha256(data).hexdigest(), "content_type": None, "status": "saved"})
        (folder / f"manifest-{stamp}.jsonl").write_text("".join(json.dumps(line) + "\n" for line in lines))
        return lines

    @unittest.skipUnless(os.environ.get("LALIA_TIME_LISTS"), "opt-in measurement on local disk")
    def test_read_5000_dated_lists(self):
        """Only the first reading of the lists is timed. No saved file is opened."""
        with TemporaryDirectory() as root:
            folder = Path(root)
            for n in range(5000):
                stamp = (DAY_ONE + timedelta(seconds=n)).strftime("%Y-%m-%dT%H%M%SZ")
                self.grab(folder, stamp, [(str(10000 + n), str(n + 1), CHANNEL, b"one")])
            files = files_module.SavedFiles(folder)
            start = time.perf_counter()
            listed = files.read()
            elapsed = time.perf_counter() - start
            self.assertEqual([int(mid) for mid, _ in listed], list(range(5000, 0, -1)))
            print(f"First read of 5,000 synthetic dated lists: {elapsed:.3f} s", flush=True)

    def given(self, home, folder, answer=None, store=None, progress=lambda text: None, waiting=None):
        """One start in which all old messages are there already. What Lalia was asked, and the end."""
        asked, said = [], []

        class Lalia:
            async def ask(self, text, *why):
                """Takes the mark."""

            async def files(self, text, why):
                _, channel, message, *files = text.split(" ")
                pairs = [(file, Path(bytes.fromhex(path).decode()).name)
                         for file, path in zip(files[::2], files[1::2])]
                asked.append((channel, message, pairs))
                return answer(pairs) if answer else [f"here {file}" for file, _ in {*pairs}]

        places = Places(Path(home) / "spool", "1", tell=said.append, progress=progress)
        try:
            if store:
                places.meet(*store)
            places.old_written.set()
            places.waiting = waiting
            lalia = Lalia()
            asyncio.run(files_module.give(places, lalia, files_module.SavedFiles(folder),
                                          lambda: mirror.noted(places, lalia)))
            places.written()
        finally:
            places.close()
        return asked, said

    def test_file_progress_counts_bytes_once_and_only_after_the_notes_are_saved(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home, {
                "50": 4, "51": 4, "52": 3, "53": 2, "54": 1, "55": 0})
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder = Path(home) / "grabs"
            self.grab(folder, "2026-01-01", [
                ("50", old[4], CHANNEL, b"x" * 580), ("51", old[4], CHANNEL, b"x"),
                ("52", old[3], CHANNEL, b""), ("53", old[2], CHANNEL, b"x" * 119),
                ("54", old[1], CHANNEL, b"x" * 300), ("55", old[0], CHANNEL, None)])
            progress = []

            def show(text):
                # A second reader sees only committed results, including both files of old[4].
                with closing(Places(Path(home) / "spool", "1")) as reader:
                    count, = reader._db.execute("SELECT count(*) FROM filed").fetchone()
                progress.append((text, count))

            def answer(pairs):
                if pairs[0][0] == "53":
                    return ["no 53 refused"]
                if pairs[0][0] == "54":
                    return ["wait"]
                return [f"here {file}" for file, _ in pairs]

            self.given(home, folder, answer, progress=show, waiting=self.fail)
            self.assertEqual(progress, [
                ("Files: 0 % read, 0 of 6, 0 not saved", 0),
                ("Files: 58 % read, 2 of 6, 0 not saved", 2),
                ("Files: 70 % read, 4 of 6, 1 not saved", 4)])
            progress.clear()
            self.given(home, folder, lambda pairs: [], progress=show, waiting=self.fail)
            self.assertEqual(progress, [("Files: 70 % read, 5 of 6, 2 not saved", 5)])
            # A later list changes the weights. Only the refusal and the wait need a look.
            self.grab(folder, "2026-01-02", [
                ("50", old[4], CHANNEL, b"x" * 380), ("53", old[2], CHANNEL, b"x" * 319)])
            progress.clear()
            self.given(home, folder, progress=show)
            self.assertEqual(progress, [
                ("Files: 38 % read, 4 of 6, 1 not saved", 5),
                ("Files: 70 % read, 5 of 6, 1 not saved", 5),
                ("Files: 100 % read, 6 of 6, 1 not saved", 6)])

    def test_empty_files_and_an_absent_message_do_not_give_a_false_end(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home, {"50": 1, "51": 0})
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder, progress = Path(home) / "grabs", []
            self.grab(folder, "2026-01-01", [
                ("50", old[1], CHANNEL, b""), ("51", old[0], CHANNEL, None),
                ("52", str(AFTER), CHANNEL, b"")])
            self.given(home, folder, progress=progress.append, waiting=self.fail)
            self.assertEqual(progress, ["Files: 0 % read, 0 of 3, 0 not saved",
                                        "Files: 33 % read, 1 of 3, 0 not saved",
                                        "Files: 66 % read, 2 of 3, 1 not saved"])
            self.grab(folder, "2026-01-02", [("50", old[1], CHANNEL, b"new")])
            progress.clear()
            self.given(home, folder, progress=progress.append, waiting=self.fail)
            self.assertEqual(progress, ["Files: 99 % read, 2 of 3, 1 not saved"])

    def test_saved_files_come_once_and_a_later_list_gives_what_was_missing(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home, {
                "50": 0, "51": 0, "52": 1, "53": 300, "54": 2, "56": 3, "57": 4, "58": 7, "59": 8})
            self.walk(discord, home, saved=copy, alone=True, said=[])
            thread, folder = old[9], Path(home) / "grabs"
            inside = next(mid for mid, place in discord.where.items() if place == thread)
            day = self.grab(folder, "2026-01-01", [
                ("50", old[0], CHANNEL, b"one"), ("51", old[0], CHANNEL, b"two"),
                ("52", old[1], CHANNEL, b"cut"), ("53", inside, thread, b"three"),
                ("54", old[2], CHANNEL, b"changed"), ("55", str(AFTER), CHANNEL, b"not here yet"),
                ("56", old[3], CHANNEL, b"away"), ("57", old[4], CHANNEL, b"outside"),
                ("59", old[8], CHANNEL, None)])
            (folder / day[4]["path"]).write_bytes(b"CHANGED")
            (folder / day[6]["path"]).unlink()
            outside = Path(home) / "57"
            outside.write_bytes(b"outside")
            (folder / day[7]["path"]).unlink()
            (folder / day[7]["path"]).symlink_to(outside)
            # The working list of the program that saved them says something else.
            (folder / "manifest.jsonl").write_text("no list")
            before = {path: path.read_bytes() for path in folder.rglob("*") if path.is_file()}

            def answer(pairs):
                return [f"no {file} cut short" if name == "52-2026-01-01" else f"here {file}"
                        for file, name in pairs]

            asked, said = self.given(home, folder, answer)
            self.assertEqual(sorted(asked), sorted([
                (CHANNEL, old[0], [("50", "50-2026-01-01"), ("51", "51-2026-01-01")]),
                (CHANNEL, old[1], [("52", "52-2026-01-01")]),
                (CHANNEL, inside, [("53", "53-2026-01-01")])]))
            self.assertEqual(said, [
                "Of 9 files on Discord, 3 are in Lalia and 6 are not; 1: cut short; "
                "3: it is not there, or not as it was saved; 1: no list of saved files names it; "
                "1: the list says that it was not saved. The lists name 1 more, which no message in Lalia has."])
            # None is asked for again, and none is written to.
            self.assertEqual(self.given(home, folder, answer)[0], [])
            # A new store and an older copy of this one don't know where files lie that were given
            # later. Each comes again once its message is there. What was not taken stays so.
            self.assertEqual(self.given(home, folder, answer, ("one", 100))[0], [])
            for store in (("one", 99), ("another", 0)):
                self.assertEqual(self.given(home, folder, answer, store)[0], [])
                self.walk(discord, home, saved=copy, alone=True, said=[])
                again, told = self.given(home, folder, answer)
                self.assertEqual(sorted(again), sorted(one for one in asked if one[1] != old[1]))
                self.assertEqual(told, said)
                self.assertEqual(self.given(home, folder, answer)[0], [])
            self.assertEqual({path: path.read_bytes() for path in folder.rglob("*") if path.is_file()}, before)
            # Only what was not taken comes from a later list, before the older one.
            self.grab(folder, "2026-01-01T100000Z", [
                ("50", old[0], CHANNEL, b"better"), ("52", old[1], CHANNEL, b"whole")])
            self.assertEqual(self.given(home, folder, lambda pairs: ["here 52"])[0], [
                (CHANNEL, old[1], [("52", "52-2026-01-01T100000Z"), ("52", "52-2026-01-01")])])

    def test_a_file_counts_as_long_as_a_message_has_it(self):
        with TemporaryDirectory() as home:
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            message = Discord().raw("9", "plain", "one")

            def counts(*files, edited):
                places.ingest(CHANNEL, dict(message, attachments=[dict(FILE, id=file) for file in files],
                                            edited_timestamp=f"2026-01-02T00:00:0{edited}+00:00"))
                return places.files(set()).split(" files")[0]

            self.assertEqual(counts("7", "8", edited=1), "Of 2")
            self.assertEqual(counts("8", edited=2), "Of 1")
            places.delete(CHANNEL, ["9"])
            self.assertEqual(places.files(set()), "Of 0 files on Discord, 0 are in Lalia and 0 are not.")

    def test_a_damaged_list_decides_nothing_and_is_named(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home)
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder = Path(home) / "grabs"
            self.grab(folder, "2026-01-02", [("50", old[0], CHANNEL, b"one")])
            other, = self.grab(folder, "2026-01-01", [("51", old[1], CHANNEL, b"SECRET")])
            path = folder / "manifest-2026-01-01.jsonl"
            whole = json.dumps(other).encode()
            without = {key: part for key, part in other.items() if key != "sha256"}
            for bad in (b"", b"[]", b"\xff", whole[:-9], *(json.dumps(line).encode() for line in (
                    without, dict(other, message_id=5), dict(other, attachment_id="5 6"),
                    dict(other, path=None), dict(other, status=None)))):
                with self.subTest(bad=bad):
                    path.write_bytes(whole + b"\n" + bad + b"\n")
                    asked, (said,) = self.given(home, folder)
                    self.assertEqual(asked, [])
                    self.assertIn("Line 2 of the list manifest-2026-01-01.jsonl cannot be read", said)
            path.write_bytes(whole + b"\n")
            asked, _ = self.given(home, folder)
            self.assertEqual([message for _, message, _ in asked], [old[1], old[0]])

    def test_a_message_still_comes_when_a_list_is_damaged(self):
        discord, said, folder = Discord(), [], None
        discord.history = True
        discord.post("plain", "old", None)
        discord.sent += 5000
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            folder = Path(home) / "grabs"
            folder.mkdir()
            (folder / "manifest-2026-01-01.jsonl").write_text('{"half')

            async def lalia(text):
                if text.startswith("put") and text.endswith(" new"):
                    said.append("live")

            def tell(what):
                if "cannot be read" in what:  # Only after that it is written.
                    discord.sent += 1000
                    discord.post("plain", "now", None)
                list.append(said, what)

            real = mirror.mirror
            with patch.object(mirror, "mirror", lambda *args: real(
                    *args, files=files_module.SavedFiles(folder))):
                self.walk(discord, home, said=Mock(append=tell, __iter__=lambda _: iter([*said])),
                          lalia=lalia, last="live")
        self.assertIn("live", said)

    def test_a_folder_that_is_away_decides_nothing(self):
        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home, {"50": 0, "51": 1, "52": 2})
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder, away = Path(home) / "grabs", Path(home) / "away"
            self.grab(folder, "2026-01-01", [(str(50 + n), old[n], CHANNEL, b"%d" % n) for n in range(3)])

            def leaves(pairs):
                folder.rename(away)  # In the middle, after the first message.
                return [f"here {pairs[0][0]}"]

            asked, said = self.given(home, folder, leaves)
            self.assertEqual(([message for _, message, _ in asked], said), ([old[2]], [files_module.AWAY.format(folder)]))
            self.assertEqual(self.given(home, folder), ([], [files_module.AWAY.format(folder)]))
            away.rename(folder)
            # Lalia itself could not read one: that decides nothing either.
            asked, said = self.given(home, folder, lambda pairs: ["wait"])
            # And it holds nobody up.
            self.assertEqual([message for _, message, _ in asked], [old[1], old[0]])
            self.assertEqual(said, ["Of 3 files on Discord, 1 are in Lalia and 2 are not; "
                                    "2: it could not be looked at now, the next start tries again."])
            for answer in (lambda pairs: [], None):  # Lalia does not have the messages yet.
                asked = self.given(home, folder, answer)[0]
                self.assertEqual([message for _, message, _ in asked], [old[1], old[0]])

    def test_a_file_that_was_away_for_a_moment_gets_no_lasting_reason(self):
        class Leaves(files_module.SavedFiles):
            """Its folder goes just before the first look, and may be back at the next one."""
            back, went = True, False

            def whole(self, copy):
                if not self.went:
                    self.went = True
                    self.folder.rename(self.folder.with_name("away"))
                return super().whole(copy)

            def lists(self):
                away = self.folder.with_name("away")
                if self.back and away.exists():
                    away.rename(self.folder)
                return super().lists()

        class LeavesForGood(Leaves):
            back = False

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home, {"50": 0, "51": 0})
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder = Path(home) / "grabs"
            _, gone = self.grab(folder, "2026-01-01", [(file, old[0], CHANNEL, b"one") for file in ("50", "51")])
            (folder / gone["path"]).unlink()
            with patch.object(files_module, "SavedFiles", LeavesForGood):
                self.assertEqual(self.given(home, folder), ([], [files_module.AWAY.format(folder)]))
            folder.with_name("away").rename(folder)
            with patch.object(files_module, "SavedFiles", Leaves):
                asked, said = self.given(home, folder)
            self.assertEqual([[file for file, _ in pairs] for _, _, pairs in asked], [["50"]])
            # One that is really gone is told, and not looked for at each start.
            self.assertEqual(said, ["Of 2 files on Discord, 1 are in Lalia and 1 are not; "
                                    f"1: {files_module.CHANGED}."])
            self.assertEqual(self.given(home, folder)[0], [])

    def test_a_disk_that_does_not_answer_keeps_nobody_from_ending(self):
        async def check(home, folder, pipe, held):
            places = Places(Path(home) / "spool", "1")
            self.addCleanup(places.close)
            places.old_written.set()
            walk = asyncio.create_task(files_module.give(places, None, files_module.SavedFiles(folder), None))
            async with patiently(self):
                while True:  # Until somebody reads there.
                    await asyncio.sleep(0)
                    with suppress(OSError):
                        held.append(os.open(pipe, os.O_WRONLY | os.O_NONBLOCK))
                        return walk.cancel()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home:
            discord, old, copy = self.saved_before(home)
            self.walk(discord, home, saved=copy, alone=True, said=[])
            folder = Path(home) / "grabs"
            line, = self.grab(folder, "2026-01-01", [("50", old[0], CHANNEL, b"one")])
            pipe = folder / line["path"]
            pipe.unlink()
            os.mkfifo(pipe)
            answers, held, late = threading.Event(), [], []

            def at_last():  # A bridge that waits must not hang the test.
                if not answers.wait(PATIENCE):
                    late.append(True)
                    os.close(held.pop())

            watch = threading.Thread(target=at_last)
            watch.start()
            asyncio.run(check(home, folder, pipe, held))
            answers.set()
            watch.join()
            self.assertEqual(late, [])
            os.close(held.pop())

    def versions(self):
        here = Path(__file__).resolve().parent
        old = new = here / "mirror.py"
        first = current = BINARIES[0]
        if "LALIA_OLD_BRIDGE" in os.environ or "LALIA_OLD_TREE" in os.environ:
            first = os.environ["LALIA_OLD_BRIDGE"]
            old = Path(os.environ["LALIA_OLD_TREE"]) / "bridge" / "mirror.py"
            self.assertFalse(old.samefile(new))
            self.assertFalse(Path(first).samefile(current))
            for script, binary in ((old, first), (new, current)):
                with open(binary, "rb") as program:
                    print("mirror.py", sha256(script.read_bytes()).hexdigest(),
                          "lalia-bridge", file_digest(program, "sha256").hexdigest(), flush=True)
        return old, first, new, current

    def test_39_given_files_survive_the_upgrade_to_42(self):
        """Only the old program writes the initial spool. No bot or network.
        The new one must give exactly the three gaps in one edit."""
        old, first, new, current = self.versions()

        class Archive(files_module.SavedFiles):
            def whole(inner, copy):
                read.append(copy.path)
                return super().whole(copy)

        class Driver(mirror.Driver):
            async def files(inner, text, why):
                offers.append(text.split()[3::2])
                return await super().files(text, why)

        async def start():
            process = await asyncio.create_subprocess_exec(
                sys.executable, "-E", "-s", "-B", old, "run", first, home,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
            said = []
            try:
                async with patiently(self, lambda: said):
                    async for line in process.stdout:
                        said.append(line.decode().rstrip())
                        if "files on Discord" in said[-1]:
                            process.send_signal(signal.SIGINT)
                    self.assertEqual(await process.wait(), 0, said)
            finally:
                if process.returncode is None:
                    process.terminate()
                    await process.wait()
            self.assertTrue(any("39 are in Lalia" in line for line in said), said)

        async def resume():
            finished, told = asyncio.Event(), []

            def tell(text):
                told.append(text)
                if "cannot come" in text:
                    finished.set()

            def api(token, path):
                self.assertEqual((token, path), ("fake", f"/channels/2/messages/{last}"))
                return 200, {}, json.dumps(discord.messages[last]).encode()

            rest = gateway._Rest("fake", api, AsyncMock())
            client = gateway._Gateway("fake", "1", {}, rest)
            collector = gateway._Collector(client, None, self.fail, asyncio.get_running_loop())
            places = Places(home / "spool", "1", tell=tell)
            driver = await Driver.start(current, "run", home)
            try:
                await mirror.meet(places, driver)
                files = live_files.LiveFiles(places, Archive(folder), home / "spool", connection=host)
                files.connected(collector.attachments)
                async with patiently(self, lambda: told), asyncio.TaskGroup() as group:
                    work = group.create_task(files.run(driver, lambda: mirror.noted(places, driver)))
                    await finished.wait()
                    work.cancel()
                self.assertEqual(told[-1], "Files: 42 in Lalia, 0 still to do, 0 cannot come.")
                self.assertEqual({file: why for file, (_, why) in places.file_notes().items()},
                                 dict.fromkeys(ids))
                rows = await driver.ask(f"show {CHANNEL}")
                copies = [file for row in rows for file in uncbor(bytes.fromhex(row.split()[-1])).get(36, [])]
                self.assertCountEqual([(str(file[0]), file[2]) for file in copies],
                                      [(file, 1 if file in ids[:39] else len(picture)) for file in ids])
                return await driver.ask("store")
            finally:
                await driver.close()
                places.close()

        async def upgrade():
            await start()
            with closing(sqlite3.connect((home / "spool/spool.sqlite3").as_uri() + "?mode=ro",
                                         uri=True)) as db:
                self.assertEqual(dict(db.execute("SELECT id, why FROM filed")),
                                 {**dict.fromkeys(ids[:39]), ids[39]: live_files.OTHER})
            mark = await resume()
            self.assertEqual(await resume(), mark)
            self.assertEqual(offers, [ids[39:]])
            self.assertEqual(len(host.calls), 3)
            self.assertEqual(len(read), 3)
            self.assertTrue(set(read).isdisjoint(line["path"] for line in lines))
            self.assertEqual(len(Archive(folder).lists()), 2)
            for path, data in before.items():
                self.assertEqual(path.read_bytes(), data)

        # A complete one-pixel WebP as in api/tests/bridge.rs. All three new
        # responses differ from the size in key 8. One repairs an old refusal.
        picture = b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0\x2f\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0"
        host = Host(picture, **{"Content-Length": str(len(picture))})
        ids = [str(100 + n) for n in range(42)]
        read, offers, batch = [], [], []
        with TemporaryDirectory() as home, TemporaryDirectory(dir=new.parent) as folder:
            home, folder = Path(home), Path(folder)
            discord = Discord()
            for file in ids[:39]:
                mid = discord.post("plain", "saved", None)
                discord.messages[mid]["attachments"] = [attachment(file)]
                batch.append((file, mid, CHANNEL, b"x"))
            last = discord.post("plain", "after the grab", None)
            discord.messages[last]["attachments"] = [attachment(file) for file in ids[39:]]
            lines = self.grab(folder, "2026-01-01", batch + [(ids[39], last, CHANNEL, b"cut")])
            before = {p: p.read_bytes() for p in folder.rglob("*") if p.is_file()}
            subprocess.run([first, "found", home, "Person"], check=True, capture_output=True)
            for word, source in (("saved", self.copy(discord, home)), ("files", folder)):
                subprocess.run([sys.executable, "-E", "-s", "-B", old, word, home, source],
                               check=True, capture_output=True)
            asyncio.run(upgrade())

    def test_a_new_bridge_continues_a_folder_stopped_among_the_files(self):
        """Both programs run as shipped. For two versions see README.md."""
        old, first, _, _ = self.versions()
        self.continue_files(old, first, "interrupt")

    def test_losing_the_terminal_among_the_files(self):
        for stop in ("printing", "hangup", "nohup"):
            with self.subTest(stop=stop):
                self.continue_files(Path(mirror.__file__), BINARIES[0], stop)

    def test_only_the_owner_leaves_a_note_and_only_after_a_break(self):
        self.continue_files(Path(mirror.__file__), BINARIES[0], "kill")

    def continue_files(self, old, first, stop):
        new, current = Path(mirror.__file__), BINARIES[0]
        warning = "The last run did not end in order"

        @asynccontextmanager
        async def reading(child, path):
            # The reader cannot finish while the writer holds the pipe open.
            writer = asyncio.create_task(asyncio.to_thread(os.open, path, os.O_WRONLY))
            ended = asyncio.create_task(child.wait())
            try:
                await asyncio.wait([writer, ended], return_when=asyncio.FIRST_COMPLETED)
                if ended.done():
                    errors = await child.stderr.read() if child.stderr else b""
                    self.fail(f"bridge exited before reading {path.name}: {child.returncode} {errors!r}")
                writer.result()
                yield
            finally:
                ended.cancel()
                # Also free the writer if the bridge failed before the read.
                with os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK), "rb"):
                    os.close(await writer)

        async def compete(command):
            # Even a second start in the same second must leave this exact file alone.
            before = marker.stat()
            other = await asyncio.create_subprocess_exec(
                *command, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
            try:
                out, _ = await other.communicate()
                self.assertEqual(other.returncode, 1, out)
                self.assertIn(b"already open in another Lalia", out)
                self.assertNotIn(warning.encode(), out)
                self.assertTrue(os.path.samestat(before, marker.stat()))
            finally:
                if other.returncode is None:
                    other.kill()
                    await other.wait()

        async def lose_terminal():
            hangup = stop == "hangup"
            controlling = hangup or stop == "nohup"
            command = [sys.executable, "-E", "-s", "-B", new, "run", current, home]
            if controlling:
                # Make this the controlling terminal, so the kernel sends SIGHUP.
                # Set the disposition before exec, independently of the test runner.
                how = "SIG_DFL" if hangup else "SIG_IGN"
                command = [sys.executable, "-E", "-s", "-B", "-c",
                           "import os, signal, sys; os.login_tty(os.dup(1)); "
                           f"signal.signal(signal.SIGHUP, signal.{how}); "
                           "os.execv(sys.executable, sys.argv[1:])",
                           *command]
            if not hangup:
                os.mkfifo(missing)
            master, slave = os.openpty()
            with os.fdopen(master, "rb", buffering=0) as terminal:
                with os.fdopen(slave, "wb") as output:
                    child = await asyncio.create_subprocess_exec(
                        *command, stdin=slave, stdout=output, stderr=asyncio.subprocess.PIPE,
                        start_new_session=not controlling)
                driver = None
                try:
                    async with patiently(self):
                        async with reading(child, pipe if hangup else missing):
                            pid, = Path(f"/proc/{child.pid}/task/{child.pid}/children").read_text().split()
                            driver = os.pidfd_open(int(pid))
                            progress = b""
                            while (b"\rFiles: 70 %" if hangup else b"\rFiles: 58 %") not in progress:
                                chunk = await asyncio.to_thread(terminal.read, 4096)
                                self.assertTrue(chunk, progress)
                                progress += chunk
                            self.assertNotIn(warning.encode(), progress)
                            self.assertNotIn(b"SECRET", progress)
                            self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o600)
                            original = marker.read_text()
                            self.assertRegex(original, r"^running since \d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC\n\Z")
                            terminal.close()
                            if hangup:  # Quiet, with a read that cannot end.
                                self.assertEqual(await child.wait(), 0)
                        if not hangup:
                            # EOF made the file too short. Printing the new percentage now
                            # meets EIO. The bridge must get as far as the next message.
                            missing.unlink()
                            async with reading(child, pipe):
                                self.assertEqual(marker.read_text(), original + "terminal gone\n")
                                if stop == "kill":
                                    await compete(command)
                                    # Its driver sees EOF. Wait for that exact process
                                    # to release the profile before the next start.
                                    exited = asyncio.Event()
                                    loop = asyncio.get_running_loop()
                                    loop.add_reader(driver, exited.set)
                                    try:
                                        child.kill()
                                        self.assertEqual(await child.wait(), -signal.SIGKILL)
                                        await exited.wait()
                                    finally:
                                        loop.remove_reader(driver)
                                    self.assertEqual(marker.read_text(), original + "terminal gone\n")
                                    return original.removeprefix("running since ").strip()
                                child.send_signal(signal.SIGINT)
                                self.assertEqual(await child.wait(), 0)
                        with self.assertRaises(ProcessLookupError):
                            signal.pidfd_send_signal(driver, 0)
                finally:
                    if driver is not None:
                        with suppress(ProcessLookupError):
                            signal.pidfd_send_signal(driver, signal.SIGKILL)
                        os.close(driver)
                    if child.returncode is None:
                        child.kill()
                        await child.wait()

        async def start(script, binary, *, interrupt=False):
            child = await asyncio.create_subprocess_exec(
                sys.executable, "-E", "-s", "-B", script, "run", binary, home,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
            said = []
            try:
                async with patiently(self, lambda: said):
                    if interrupt:
                        async with reading(child, pipe):
                            child.send_signal(signal.SIGINT)
                            await child.wait()
                    async for line in child.stdout:
                        said.append(line.decode().rstrip())
                        if not interrupt and ("files on Discord" in said[-1] or
                                              said[-1] == files_module.AWAY.format(folder)):
                            child.send_signal(signal.SIGINT)
                    self.assertEqual(await child.wait(), 0, said)
            finally:
                if child.returncode is None:
                    child.terminate()
                    await child.wait()
            self.assertIn("Stopped. Nothing is lost", said[-1])
            self.assertFalse(marker.exists())
            self.assertFalse(any("waiting for new messages" in line for line in said))  # Saved only.
            return said

        async def check(binary, expected, notes):
            # Reopen both stores after exit. A repeated file or message must not
            # disappear into a dict, or into the right final number of files.
            with closing(sqlite3.connect((home / "spool/spool.sqlite3").as_uri() + "?mode=ro",
                                         uri=True)) as db:
                self.assertEqual(dict(db.execute("SELECT id, why FROM filed")), notes)
                name, mark = db.execute("SELECT name, mark FROM store").fetchone()
            driver = await mirror.Driver.start(binary, "run", home)
            try:
                self.assertEqual(await driver.ask("store"), [f"store {name} {mark}"])
                rows = await driver.ask(f"show {CHANNEL}")
            finally:
                await driver.close()
            seen = []
            for row in rows:
                _, _, edited, gone, _, text, raw = row.split(" ")
                origin = uncbor(bytes.fromhex(raw))
                seen.append((str(origin[0]), bytes.fromhex(text).decode(), edited, gone,
                             [(file[0], file[2]) for file in origin.get(36, [])]))
            self.assertCountEqual(seen, [(mid, message["content"], "0", "0", expected.get(mid, []))
                                         for mid, message in discord.messages.items()])
            return name, mark

        async def upgrade():
            previous = None
            if stop == "interrupt":
                stopped = await start(old, first, interrupt=True)
                self.assertFalse(any("files on Discord" in line for line in stopped))
            else:
                mirror.keep(marker, "running since 2026-01-02 03:04:05 UTC\nSECRET\n")
                previous = await lose_terminal()
                self.assertEqual(marker.exists(), stop == "kill")
            notes = {"50": None, "51": files_module.NOT_SAVED, "52": files_module.CHANGED}
            expected = {done: [(50, 58)]}
            name, mark = await check(first, expected, notes)
            # First start of the new program: the disk with the files is away.
            away = folder.rename(folder.with_name("away"))
            said = await start(new, current)
            self.assertIn(files_module.AWAY.format(folder), said)
            self.assertEqual([line for line in said if line.startswith(warning)],
                             [f"{warning}. It began at {previous} (terminal gone)."] if previous else [])
            self.assertEqual(await check(current, expected, notes), (name, mark))
            away.rename(folder)
            # A repeat would now lose 50 or take 52. Neither gets a new list.
            (folder / lines[0]["path"]).unlink()
            missing.write_bytes(b"b" * 12)
            pipe.unlink()
            pipe.write_bytes(b"d" * 20)
            if stop == "kill":
                marker.write_bytes(b"\xffSECRET")
                marker.chmod(0o600)
            said = await start(new, current)
            self.assertFalse(any(warning in line or "SECRET" in line for line in said))
            self.assertEqual([line for line in said if line.startswith("Files:")], [
                "Files: 70 % read, 3 of 5, 2 not saved", "Files: 100 % read, 5 of 5, 2 not saved"])
            self.assertIn("Of 5 files on Discord, 3 are in Lalia and 2 are not", said[-2])
            if first != current:
                print("\n".join(line for line in said if line.startswith(("Files:", "Of 5 files"))),
                      flush=True)
            notes.update({"53": None, "54": None})
            expected[pending] = [(53, 10), (54, 20)]
            again, end = await check(current, expected, notes)
            self.assertEqual(again, name)
            self.assertGreater(end, mark)
            # Once more with nothing to do: even a repeated write advances the mark.
            if stop == "kill":
                mirror.keep(marker, "running since 2026-01-02 03:04:05 UTC\n")
            said = await start(new, current)
            if stop == "kill":
                self.assertIn(f"{warning}. It began at 2026-01-02 03:04:05 UTC.", said)
            self.assertEqual([line for line in said if line.startswith("Files:")],
                             ["Files: 100 % read, 5 of 5, 2 not saved"])
            self.assertEqual(await check(current, expected, notes), (name, end))

        # As below, files that Lalia gives must lie outside the system temp folder.
        with TemporaryDirectory() as home, TemporaryDirectory(dir=new.parent) as folder:
            home, folder = Path(home), Path(folder) / "grabs"
            marker = home / "running"
            discord = Discord()
            pending, absent, done = [discord.post("plain", text, None)
                                     for text in ("last", "missing", "first")]
            batch = [("50", done, CHANNEL, b"a" * 58), ("51", done, CHANNEL, None),
                     ("52", absent, CHANNEL, b"b" * 12), ("53", pending, CHANNEL, b"c" * 10),
                     ("54", pending, CHANNEL, b"d" * 20)]
            for file, mid, _, data in batch:
                discord.messages[mid]["attachments"].append(dict(FILE, id=file, size=len(data or b"x")))
            lines = self.grab(folder, "2026-01-01", batch)
            missing, pipe = (folder / lines[i]["path"] for i in (2, 4))
            missing.unlink()
            pipe.unlink()
            os.mkfifo(pipe)
            subprocess.run([first, "found", home, "Person"], check=True, capture_output=True)
            for word, source in (("saved", self.copy(discord, home)), ("files", folder)):
                subprocess.run([sys.executable, "-E", "-s", "-B", old, word, home, source],
                               check=True, capture_output=True)
            asyncio.run(upgrade())

    def test_the_live_bridge_reports_completed_files_once_and_keeps_listening(self):
        discord = Discord()
        discord.history = True
        message = discord.post("plain", "before", None)
        discord.messages[message]["attachments"] = [dict(FILE, id="6")]
        discord.sent += 5000
        later = str(AFTER + 10000 * MS)
        said = []

        async def collect(token, guild, baselines, spool, notify, *, tell, places, saved, links):
            rest = gateway._Rest(token, discord.request, discord.patience)
            client = gateway._Gateway(token, guild, baselines, rest, discord.connect, discord.sleep,
                                      places=places, saved=saved)
            await gateway._run(client, spool, notify, links=links)

        async def listen():
            half, written = asyncio.Event(), asyncio.Event()

            def say(text):
                said.append(text)
                if text.startswith("Files: 50 % read"):
                    half.set()
                elif "All files done" in text:
                    with discord.world:
                        discord.sent += 5000
                        discord.post("plain", "after", None)
                elif text.startswith("Messages and changes written") and any(
                        "All files done" in s for s in said):
                    written.set()

            with patch.object(gateway, "collect", collect), patch.object(mirror, "say", say):
                async with patiently(self, lambda: said), asyncio.TaskGroup() as group:
                    run = group.create_task(mirror.run(BINARIES[0], home))
                    await half.wait()
                    self.assertFalse(any("All files done" in line for line in said))
                    with discord.world:
                        discord.sent += 5000
                        discord.post("file", "waiting", None, mid=later)
                    await written.wait()
                    run.cancel()

        with TemporaryDirectory() as home, TemporaryDirectory(dir=Path(__file__).resolve().parent) as folder:
            home, folder = Path(home), Path(folder)
            network(home)
            self.grab(folder, "2026-01-01", [("6", message, CHANNEL, b"x"), ("7", later, CHANNEL, b"y")])
            mirror.setup(home, "1")
            mirror.keep(home / "token", "fake")
            with redirect_stdout(io.StringIO()):
                mirror.history(home)
                mirror.files(home, folder)
                asyncio.run(listen())
            done, = [line for line in said if "All files done" in line]
            self.assertRegex(done, r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC: "
                                   r"All files done, waiting for new messages\.$")
            self.assertLess(said.index("Files: 100 % read, 2 of 2, 0 not saved"), said.index(done))

    def test_saved_files_reach_the_real_lalia(self):
        # Lalia gives no file from a folder for temporary ones.
        with (TemporaryDirectory(dir=os.environ.get("TMPDIR")) as home,
              TemporaryDirectory(dir=Path(__file__).resolve().parent) as folder):
            home, folder = Path(home), Path(folder)
            network(home)
            discord = Discord()
            discord.history = True
            discord.post("plain", "with files", None)
            message, = discord.messages
            discord.messages[message]["attachments"] = [
                {"id": str(file), "filename": "a.txt", "size": 3} for file in (50, 51)]
            discord.sent += 5000
            copy = self.copy(discord, home)
            self.grab(folder, "2026-01-01", [("50", message, CHANNEL, b"one"), ("51", message, CHANNEL, b"three")])
            mirror.keep(home / "server", "1")
            mirror.keep(home / "saved", str(copy))
            with redirect_stdout(io.StringIO()):
                mirror.history(home)
                mirror.files(home, folder)

            async def start():
                said, end = [], asyncio.Event()

                def say(what):
                    said.append(what)
                    if "files on Discord" in what or what == files_module.AWAY.format(folder):
                        end.set()

                with patch.object(mirror, "say", say):
                    async with patiently(self, lambda: said):
                        run = asyncio.create_task(mirror.run(BINARIES[0], home))
                        await asyncio.wait([run, asyncio.create_task(end.wait())],
                                           return_when=asyncio.FIRST_COMPLETED)
                        run.cancel()
                        await asyncio.wait([run])
                driver = await mirror.Driver.start(BINARIES[0], "run", home)
                (row,) = await driver.ask(f"show {CHANNEL}")
                await driver.close()
                return said[-1], uncbor(bytes.fromhex(row.split(" ")[-1]))[36]

            with redirect_stdout(io.StringIO()):
                said, copies = asyncio.run(start())
            self.assertIn("Of 2 files on Discord, 1 are in Lalia and 1 are not; 1: ", said)
            self.assertEqual([(copy[0], copy[2]) for copy in copies], [(50, 3)])

            # Discord still gives bytes of another size and Rust still refuses
            # them. The original list and both old files must survive; the new
            # refusal must end the work even across another start.
            host = Host(b"broken", **{"Content-Length": "6"})
            fresh = AsyncMock(return_value={"51": attachment("51", size=3)})

            async def retry():
                done = asyncio.Event()

                def tell(text):
                    if "cannot come" in text:
                        done.set()

                with closing(Places(home / "spool", "1", tell=tell)) as places:
                    driver = await mirror.Driver.start(BINARIES[0], "run", home)
                    try:
                        await mirror.meet(places, driver)
                        live = live_files.LiveFiles(places, files_module.SavedFiles(folder),
                                                    home / "spool", connection=host)
                        live.connected(fresh)
                        async with patiently(self), asyncio.TaskGroup() as group:
                            work = group.create_task(live.run(driver, lambda: mirror.noted(places, driver)))
                            await done.wait()
                            work.cancel()
                        self.assertEqual(places.file_notes()["51"][1], live_files.FRESH_BAD)
                        row, = await driver.ask(f"show {CHANNEL}")
                        self.assertEqual(uncbor(bytes.fromhex(row.split()[-1]))[36], copies)
                    finally:
                        await driver.close()

            before = {p: p.read_bytes() for p in folder.rglob("*") if p.is_file()}
            asyncio.run(retry())
            asyncio.run(retry())
            fresh.assert_awaited_once_with(CHANNEL, message)
            self.assertEqual(len(host.calls), 1)
            self.assertEqual(len(files_module.SavedFiles(folder).lists()), 2)
            for path, data in before.items():
                self.assertEqual(path.read_bytes(), data)

    def test_a_refusal_signs_nothing_and_tells_no_message(self):
        async def check(home):
            now = time.time_ns() // 1_000_000
            late, large = snowflake(now + 120_000), snowflake(now)
            secret = "a text that no log may hold"
            def kept(mid):
                return mirror.cbor({0: int(mid), 1: 4, 2: "a"}).hex()

            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            await driver.ask(f"channels 1\n{CHANNEL} {b'general'.hex()} -")
            with self.assertRaises(mirror.MirrorError) as error:
                await driver.ask(f"put {CHANNEL} {late} {secret.encode().hex()} {kept(late)} - new")
            await driver.close()
            said = str(error.exception)
            self.assertTrue(said)
            for private in (secret, secret.encode().hex(), late, str(time_of(late))):
                self.assertNotIn(private, said)
            driver = await mirror.Driver.start(BINARIES[0], "run", home)
            self.assertEqual(await driver.ask(f"show {CHANNEL}"), [])
            # One that is too large gets a line in its place, and the next one follows.
            # An older text of it stays.
            expected = [("", inbox.ODD), ("", None), ("small", None), ("small", None)]
            for text in (secret * 15_000, "", "small", secret * 15_000):
                line = await driver.ask(f"put {CHANNEL} {large} {text.encode().hex() or '-'} "
                                        f"{kept(large)} - new")
                self.assertEqual(line, [f"line {large}"] if expected[0][1] else [])
                (row,) = await driver.ask(f"show {CHANNEL}")
                text, origin = map(bytes.fromhex, row.split(" ")[-2:])
                self.assertEqual((text.decode(), uncbor(origin).get(9)), expected.pop(0))
            await driver.close()

        with TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            network(Path(tmp))
            asyncio.run(check(Path(tmp)))


if __name__ == "__main__":
    unittest.main()
