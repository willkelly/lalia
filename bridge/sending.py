"""The chosen channels and their durable Discord receipts. See bridge-send.md."""

import asyncio
from contextlib import closing
from dataclasses import dataclass, replace
import http.client
import json
import time

if __package__:
    from . import rights
    from .channels import discord_id
    from .outbound import Post, normalized
else:
    import rights
    from channels import discord_id
    from outbound import Post, normalized


@dataclass(frozen=True)
class Entry:
    channel: str
    line: int


def write(token, entry, source, message, body, nonce=None, reply=None,
          *, connection=http.client.HTTPSConnection):
    """The one write to Discord. Its path comes only from the saved entry.
    Independently, the source channel travels with the row from Lalia."""
    if not isinstance(entry, Entry) or entry.channel != source:
        raise ValueError("Wrong Discord destination")
    path = f"/api/v10/channels/{discord_id(entry.channel)}/messages"
    headers = {"Authorization": "Bot " + token, "User-Agent": rights.USER_AGENT,
               "Content-Type": "application/json"}
    if message is not None:
        path += "/" + discord_id(message)
    if body is not None:
        payload = {"content": body, "allowed_mentions": {"parse": [], "replied_user": False}}
        if message is None:
            if not nonce:
                raise ValueError("Missing nonce")
            payload.update(nonce=nonce, enforce_nonce=True)
            if reply is not None:
                payload["message_reference"] = {"message_id": discord_id(reply),
                                                "fail_if_not_exists": True}
        data = json.dumps(payload).encode()
    elif message is None:
        raise ValueError("Missing message")
    with closing(connection("discord.com", timeout=20)) as client:
        if body is None:
            client.request("DELETE", path, headers=headers)
        elif message is None:
            client.request("POST", path, data, headers=headers)
        else:
            client.request("PATCH", path, data, headers=headers)
        with client.getresponse() as response:
            raw = response.read(1024 * 1024 + 1)
            if len(raw) > 1024 * 1024:
                raise rights.Oversized
            return response.status, response.headers, raw


class Notes:
    """All SQL here runs on the spool's loop, including the live echo."""

    def __init__(self, db, tell, name):
        self.db, self.tell, self.name = db, tell, name
        self.request = None
        self.wake = lambda: None
        self.channels = {}
        self.driver = None
        self.added = asyncio.Queue()
        self.readable = {}  # The gateway can answer before Lalia does.
        self.paused = set()
        with db:
            db.execute("CREATE TABLE IF NOT EXISTS bot (id TEXT PRIMARY KEY)")
            self.bot = next((bot for bot, in db.execute("SELECT id FROM bot")), None)
            db.execute("""CREATE TABLE IF NOT EXISTS sending (
                channel TEXT PRIMARY KEY, line INTEGER NOT NULL, starting INTEGER NOT NULL)""")
            db.execute("CREATE TABLE IF NOT EXISTS send_all (enabled INTEGER PRIMARY KEY)")
            db.execute("CREATE TABLE IF NOT EXISTS send_off (channel TEXT PRIMARY KEY)")
            db.execute("CREATE TABLE IF NOT EXISTS making (channel TEXT PRIMARY KEY, name TEXT NOT NULL)")
            db.execute("""CREATE TABLE IF NOT EXISTS sent (
                channel TEXT, key TEXT, place INTEGER NOT NULL, state TEXT NOT NULL,
                message TEXT, body TEXT, refused TEXT, fallback INTEGER, nonce TEXT, after_id TEXT,
                name TEXT, answering TEXT,
                PRIMARY KEY(channel, key), UNIQUE(channel, message))""")
            db.execute("""CREATE UNIQUE INDEX IF NOT EXISTS attempting ON sent(channel)
                WHERE state = 'attempted'""")
            db.execute("""CREATE TABLE IF NOT EXISTS extra (
                channel TEXT, message TEXT, PRIMARY KEY(channel, message))""")

    def all_on(self):
        return self.db.execute("SELECT 1 FROM send_all").fetchone() is not None

    def switch_all(self, channels, on):
        with self.db:
            if on:
                self.db.execute("INSERT OR IGNORE INTO send_all VALUES (1)")
                line = time.time_ns() // 1_000_000
                for channel in channels:
                    self.include(channel, line)
            else:
                for table in ("send_all", "send_off", "making", "sending"):
                    self.db.execute(f"DELETE FROM {table}")
                self.db.execute("DELETE FROM sent WHERE message IS NULL")

    def switch(self, channel, on):
        channel = discord_id(channel)
        with self.db:
            if on:
                self.db.execute("DELETE FROM send_off WHERE channel = ?", (channel,))
                self.include(channel, time.time_ns() // 1_000_000)
            else:
                if self.all_on():
                    self.db.execute("INSERT OR IGNORE INTO send_off VALUES (?)", (channel,))
                self.db.execute("DELETE FROM sending WHERE channel = ?", (channel,))
                self.db.execute("DELETE FROM sent WHERE channel = ? AND message IS NULL", (channel,))

    def include(self, channel, line):
        return self.db.execute("""INSERT OR IGNORE INTO sending
            SELECT ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM send_off WHERE channel = ?)""",
                               (discord_id(channel), line, int(line != 0), channel)).rowcount

    def making(self, channel, wish):
        """In the transaction before asking to create a missing channel."""
        if self.all_on():
            self.db.execute("INSERT OR REPLACE INTO making VALUES (?, ?)", (channel, wish))

    def forget_request(self, channel):
        """A refusal or rename is no confirmation of a creation."""
        self.db.execute("DELETE FROM making WHERE channel = ?", (channel,))

    def made(self, channel, name):
        """In the transaction that marks the channel made. A lost spool can
        meet a channel that Lalia already had, with old posts in it."""
        if not self.all_on():
            return False
        new = self.db.execute("SELECT name FROM making WHERE channel = ?", (channel,)).fetchone()
        self.forget_request(channel)
        return self.include(channel, 0 if new == (name,) else time.time_ns() // 1_000_000)

    def ready(self, bot):
        self.bot = discord_id(bot)
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO bot VALUES (?)", (bot,))

    def connect(self, request):
        self.request = request

    def allowed(self, channel):
        if self.readable.get(channel) is False:
            self.paused.discard(channel)
        self.readable[channel] = True
        if channel in self.channels:
            self.channels[channel].allowed.set()

    def closed(self, channel):
        self.readable[channel] = False
        if channel in self.channels:
            self.channels[channel].allowed.clear()
            self.pause(channel)

    def listed(self, visible):
        for channel in (self.channels.keys() | self.readable.keys()) - set(visible):
            self.closed(channel)

    def pause(self, channel):
        if channel not in self.paused:
            self.paused.add(channel)
            self.tell(f"Sending to {self.name(channel)} paused. Check the bot's rights.")

    def incoming(self, channel, mid, raw):
        """Called inside the incoming message's transaction, before the next event."""
        if raw is None:
            return bool(self.db.execute("""
                UPDATE sent SET state = 'ended', body = NULL, refused = NULL
                WHERE channel = ? AND message = ?""", (channel, mid)).rowcount)
        if not isinstance(raw.get("author"), dict):
            return False
        author = raw["author"].get("id")
        if self.bot is None or author != self.bot and not (
                isinstance(author, str) and raw["author"].get("bot") and
                self.db.execute("SELECT 1 FROM bot WHERE id = ?", (author,)).fetchone()):
            return False
        if author == self.bot and isinstance(nonce := raw.get("nonce"), str):
            pending = self.db.execute("""SELECT after_id FROM sent
                WHERE channel = ? AND state = 'attempted' AND nonce = ?""", (channel, nonce)).fetchone()
            if pending and int(discord_id(mid)) > int(pending[0]):
                self.db.execute("""UPDATE sent SET state = 'there', message = ?
                    WHERE channel = ? AND state = 'attempted' AND nonce = ?""", (mid, channel, nonce))
        return True

    def target(self, channel, mid):
        row = self.db.execute("SELECT key FROM sent WHERE channel = ? AND message = ?",
                              (channel, mid)).fetchone()
        return "@" + row[0] if row else mid

    def changed(self, channel):
        if channel in self.channels:
            self.channels[channel].changed.set()

    async def start(self, driver):
        self.driver = driver
        entries = self.db.execute("SELECT channel, line, starting FROM sending").fetchall()
        for channel, line, _ in entries:
            entry = Entry(discord_id(channel), line)
            self.channels[channel] = Channel(self, entry, driver)
        driver.rows = self.changed
        for channel, _, starting in entries:
            if starting:
                await self.channels[channel].begin()
            self.added.put_nowait((self.channels[channel], False))

    def joined(self, channel):
        """Only after commit. With no bot the next start reads the entry."""
        if self.driver is None:
            return
        line, starting = self.db.execute("SELECT line, starting FROM sending WHERE channel = ?",
                                         (channel,)).fetchone()
        sender = Channel(self, Entry(discord_id(channel), line), self.driver)
        self.channels[channel] = sender
        if self.readable.get(channel):
            sender.allowed.set()
        elif channel in self.readable:
            self.pause(channel)
        self.added.put_nowait((sender, starting))

    async def run(self):
        async with asyncio.TaskGroup() as group:
            while True:
                sender, starting = await self.added.get()
                group.create_task(sender.run(starting))


class Pause(Exception):
    """The next rights change, or a restart, can help."""


class Retry(Exception):
    """The attempt, if any, must be settled before another send."""


class Channel:
    def __init__(self, notes, entry, driver):
        self.notes, self.db, self.driver = notes, notes.db, driver
        self.entry, self.channel = entry, entry.channel
        self.changed, self.allowed = asyncio.Event(), asyncio.Event()
        self.next_request = 0
        self.changed.set()

    async def people(self):
        oldest, = self.db.execute("""SELECT min(place) FROM sent
            WHERE channel = ? AND state = 'there'""", (self.channel,)).fetchone()
        since = self.entry.line if oldest is None else min(self.entry.line, oldest - 1)
        rows = [Post.read(line) for line in await self.driver.ask(f"people {self.channel} {since}")]
        if any(row.channel != self.channel for row in rows):
            raise ValueError("Wrong Lalia channel")
        # Deleting for good leaves no row. A new store that still fills up has
        # none either, so Lalia must say of each missing one that it is erased.
        here = {row.key for row in rows}
        absent = {key: place for key, place in self.db.execute("""SELECT key, place FROM sent
            WHERE channel = ? AND state IN ('there', 'refused', 'retry')""", (self.channel,)) if key not in here}
        if absent:
            for line in await self.driver.ask(f"erased {self.channel} {' '.join(absent)}"):
                word, key = line.split(" ")
                if word != "erased" or key not in absent:
                    raise ValueError("Invalid answer to erased")
                rows.append(Post(self.channel, key, absent[key], "", "", deleted=True))
        # In their old places, so before any answer to them.
        return sorted(rows, key=lambda row: row.place)

    async def begin(self):
        # A fast clock may have put posts beyond the switch already.
        rows = await self.people()
        with self.db:
            self.db.executemany("""INSERT OR IGNORE INTO sent(channel,key,place,state)
                VALUES (?,?,?,'old')""", ((self.channel, row.key, row.place)
                                          for row in rows if row.place > self.entry.line))
            self.db.execute("UPDATE sending SET starting = 0 WHERE channel = ?", (self.channel,))

    async def run(self, starting):
        if starting:
            await self.begin()
        failures = 0
        while True:
            await self.changed.wait()
            await self.allowed.wait()
            self.changed.clear()
            try:
                await self.send()
                if self.notes.readable.get(self.channel):
                    self.notes.paused.discard(self.channel)
                failures = 0
            except Pause:
                self.notes.pause(self.channel)
                self.changed.set()
            except Retry as error:
                self.changed.set()
                if error.args:
                    await asyncio.sleep(error.args[0])
                else:
                    failures = min(failures + 1, 8)
                    await asyncio.sleep(min(2 ** (failures - 1), 120))
            # A read may have been denied while a send was in flight.
            if self.notes.readable.get(self.channel) is False:
                self.allowed.clear()

    async def ask(self, operation, *args):
        if operation is write and (self.notes.channels.get(self.channel) is not self
                                   or args[0] is not self.entry):
            raise ValueError("Channel is not on the sending list")
        if (wait := self.next_request - time.monotonic()) > 0:
            await asyncio.sleep(wait)
        if self.notes.readable.get(self.channel) is False:
            self.allowed.clear()
            raise Pause
        # A rights hint during the request counts too.
        self.allowed.clear()
        try:
            status, data, delay = await self.notes.request(operation, *args)
        except (OSError, http.client.HTTPException, rights.Oversized, ValueError, Retry):
            self.allowed.set()
            raise Retry from None
        if status in (401, 403) or status == 404 and (
                not isinstance(data, dict) or type(data.get("code")) is not int or data["code"] != 10008):
            raise Pause
        self.allowed.set()
        if status >= 500 or (operation is write and not isinstance(data, dict)):
            raise Retry
        if delay > 1 / 50 and status != 429:
            self.next_request = time.monotonic() + delay
        return status, data, delay

    async def page(self, query):
        status, page, delay = await self.ask(
            rights.request, f"/channels/{self.channel}/messages?{query}")
        if status == 429:
            raise Retry(delay)
        if status != 200 or not isinstance(page, list):
            raise Retry
        if len(page) > (1 if query == "limit=1" else 100):
            raise Retry
        ids = set()
        for message in page:
            if (not isinstance(message, dict) or message.get("channel_id") != self.channel
                    or not isinstance(message.get("author"), dict)
                    or not isinstance(message.get("content"), str)):
                raise Retry
            try:
                ids.add(discord_id(message.get("id")))
                discord_id(message["author"].get("id"))
            except ValueError:
                raise Retry from None
        if len(ids) != len(page):
            raise Retry
        return page

    def note(self, key):
        return self.db.execute("""SELECT state, message, body, refused, fallback, name, answering FROM sent
            WHERE channel = ? AND key = ?""", (self.channel, key)).fetchone()

    def retry(self, key):
        # No message to find, but keep the names from the first attempt.
        self.db.execute("""UPDATE sent SET state = 'retry', body = NULL
            WHERE channel = ? AND key = ? AND state = 'attempted'""", (self.channel, key))

    def settle(self, key, mid):
        self.db.execute("""UPDATE sent SET state = 'there', message = ?
            WHERE channel = ? AND key = ? AND state = 'attempted'""",
                        (discord_id(mid), self.channel, key))

    async def readable(self, mid):
        # A history page without Read Message History looks exactly like
        # the end. Asking for a single message can give a definite refusal.
        status, item, delay = await self.ask(
            rights.request, f"/channels/{self.channel}/messages/{mid}")
        if status == 429:
            raise Retry(delay)
        if status != 404 and (status != 200 or not isinstance(item, dict)
                              or item.get("channel_id") != self.channel or item.get("id") != mid):
            raise Retry

    async def recover(self):
        # A saved attempt without an answer is unsure, even on the first start
        # after a crash. Nonces are remembered by Discord for only minutes.
        attempt = self.db.execute("""SELECT key, body, after_id FROM sent
            WHERE channel = ? AND state = 'attempted'""", (self.channel,)).fetchone()
        if attempt:
            key, body, after = attempt
            found = set()
            before = None
            while True:
                page = await self.page(f"before={before}&limit=100" if before else "limit=100")
                if not page:
                    await self.readable(before or (self.channel if after == "0" else after))
                    break
                for item in page:
                    mid = item["id"]
                    if before and int(mid) >= int(before):
                        raise Retry
                    if int(mid) <= int(after):
                        continue
                    if (item["author"]["id"] == self.notes.bot and normalized(item["content"]) == body
                            and self.notes.target(self.channel, mid) == mid):
                        found.add(mid)
                before = min((item["id"] for item in page), key=int)
                if len(page) < 100 or int(before) <= int(after):
                    break
            with self.db:
                if self.note(key)[0] == "attempted":
                    if found:
                        first, *extra = sorted(found, key=int)
                        self.settle(key, first)
                        self.db.executemany("INSERT OR IGNORE INTO extra VALUES (?,?)",
                                            ((self.channel, mid) for mid in extra))
                    else:
                        self.retry(key)
            self.notes.wake()
        for source, mid in self.db.execute("SELECT * FROM extra WHERE channel = ?",
                                           (self.channel,)).fetchall():
            status, _, delay = await self.ask(write, self.entry, source, mid, None)
            if status == 429:
                raise Retry(delay)
            if status not in (204, 404):
                raise Retry
            with self.db:
                self.db.execute("DELETE FROM extra WHERE channel = ? AND message = ?", (source, mid))

    def reference(self, row):
        if row.thread or not row.reply:
            return None
        if row.reply.startswith("@"):
            parent = self.note(row.reply[1:])
            return parent[1] if parent and parent[0] == "there" else None
        return row.reply

    async def create(self, row):
        reply = self.reference(row)
        latest = await self.page("limit=1")
        after = latest[0]["id"] if latest else "0"
        while True:
            fallback = bool(row.reply and not reply)
            body = row.body(fallback)
            with self.db:
                self.db.execute("""INSERT OR REPLACE INTO sent
                    (channel,key,place,state,body,fallback,nonce,after_id,name,answering)
                    VALUES (?,?,?,'attempted',?,?,?,?,?,?)""",
                                (row.channel, row.key, row.place, body, fallback, row.nonce(), after,
                                 row.name, row.answering))
            try:
                status, answer, delay = await self.ask(
                    write, self.entry, row.channel, None, body, row.nonce(), reply)
            except (Retry, Pause) as error:
                if self.note(row.key)[0] == "attempted":
                    if isinstance(error, Pause):
                        # Discord refused this POST. Incoming replies no
                        # longer have to wait for it to acquire an ID.
                        with self.db:
                            self.retry(row.key)
                        self.notes.wake()
                    raise
                self.allowed.set()
                return  # The live echo answered first.
            if self.note(row.key)[0] != "attempted":
                return
            with self.db:
                if status in (200, 201):
                    try:
                        mid = discord_id(answer.get("id"))
                    except ValueError:
                        raise Retry from None
                    if (answer.get("channel_id") != row.channel
                            or not isinstance(answer.get("author"), dict)
                            or answer["author"].get("id") != self.notes.bot
                            or int(mid) <= int(after) or self.notes.target(row.channel, mid) != mid):
                        raise Retry
                    self.settle(row.key, mid)
                elif status == 429:
                    self.retry(row.key)
                elif reply and (answer.get("code") == 10008 or status == 400
                                and isinstance(answer.get("errors"), dict)
                                and "message_reference" in answer["errors"]):
                    reply = None  # Save the fallback before trying it.
                    continue
                elif status == 400:
                    self.db.execute("""UPDATE sent SET state = 'refused'
                        WHERE channel = ? AND key = ?""", (row.channel, row.key))
                else:
                    raise Retry
            if status == 429:
                self.notes.wake()
                raise Retry(delay)
            return

    async def send(self):
        await self.recover()
        for row in await self.people():
            note = self.note(row.key)
            if not note:
                if not row.deleted and row.place > self.entry.line:
                    await self.create(row)
                    self.notes.wake()
                continue
            state, mid, body, refused, fallback, name, answering = note
            if state in ("old", "ended"):
                continue
            if row.name != name or row.answering != answering:
                row = replace(row, name=name, answering=answering)
            wanted = None if row.deleted else row.body(fallback)
            if state in ("refused", "retry"):
                if row.deleted:
                    with self.db:
                        self.db.execute("DELETE FROM sent WHERE channel = ? AND key = ?",
                                        (row.channel, row.key))
                elif wanted != body and row.place > self.entry.line:
                    await self.create(row)
                    self.notes.wake()
                continue
            if state != "there":
                raise ValueError("Unsettled send")
            if wanted is not None and wanted in (body, refused):
                continue
            # A lost edit answer can be followed by a return to the old text.
            # Until Discord answers, neither body is known to be there.
            if wanted is not None:
                with self.db:
                    self.db.execute("""UPDATE sent SET body = NULL, refused = NULL
                        WHERE channel = ? AND key = ? AND state = 'there'""", (row.channel, row.key))
            status, _, delay = await self.ask(write, self.entry, row.channel, mid, wanted)
            with self.db:
                if status == 404 or status == 204 and row.deleted:
                    self.notes.incoming(row.channel, mid, None)
                elif status in (200, 400) and not row.deleted:
                    self.db.execute("""UPDATE sent SET body = ?, refused = ?
                        WHERE channel = ? AND key = ? AND state = 'there'""",
                                    (wanted if status == 200 else body, wanted if status == 400 else None,
                                     row.channel, row.key))
                elif status == 429:
                    raise Retry(delay)
                else:
                    raise Retry
