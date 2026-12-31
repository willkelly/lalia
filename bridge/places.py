"""Which Discord channels and threads there are, and where they stand in Lalia.

doc/design/bridge-channels.md has the rules. A place is a channel, or a thread
of one. The spool keeps the messages of each place; a thread's go into the
channel that it belongs to.
"""

import asyncio
import json
import time

if __package__:
    from .channels import discord_id, milliseconds, shown_name, snowflake
    from .inbox import Inbox
    from .sending import Notes
    from .spool import _PAGE_BYTES, _PER_CHANNEL, _transaction
else:
    from channels import discord_id, milliseconds, shown_name, snowflake
    from inbox import Inbox
    from sending import Notes
    from spool import _PAGE_BYTES, _PER_CHANNEL, _transaction


_TALK = {0, 2, 5, 13}  # Text, voice, announcements, stage.
_FORUM = {15, 16}  # Only threads have messages there.
_PRIVATE_THREAD = 12  # Discord lists only those that the bot was invited to, or may manage.
_THREAD = {10, 11, _PRIVATE_THREAD}
# So many old messages may become a mere line: these for certain, and this share of all.
_ODD_LEAST, _ODD_SHARE = 20, 1000
_KINDS = {-1: "no number", 0: "an ordinary message", 19: "an answer", 20: "a bot's answer"}
_VIEW = 1 << 10
_DISGUISED = 1 << 17  # Discord's flag for a channel that the bot may not see.


def _private(channel):
    """Its own settings hide it from somebody: everyone, a role or a person."""
    return any(int(rule.get("deny") or 0) & _VIEW
               for rule in channel.get("permission_overwrites", []))


# A new session looks for missed edits and deletions among those of so many days.
RECENT = 14
COMPARED = "The old messages are compared with Discord now."


# So many old messages of one channel go to Lalia together. It is the most that
# one signed page may have.
PAGE = 256
# When Lalia is asked again for a channel or a name that it did not take: when something
# is heard from Discord, only after a newer roster, or only by the next start. Never by a clock.
_HEARD, _ROSTER, _START = range(3)
_REFUSED = {"full": _ROSTER, "taken": _START}
_SERVICE = {
    "unreachable": "auth.wilk.dev does not answer now.",
    "not_allowed": "The service does not take channels from this bridge.",
    "outdated": "The service must be deployed anew: it is older than its own list.",
    "wrong": "The service at auth.wilk.dev is older than this program.",
    "device_unknown": "The service at auth.wilk.dev does not know this bridge. Perhaps it is an "
                      "older one again and has to be deployed.",
    "unknown": "The service at auth.wilk.dev gave a reason that this program cannot read.",
}


def service_says(why):
    """What a person reads for the word with which the service, or the way to it, refused."""
    return _SERVICE.get(why, f"The service at auth.wilk.dev says {why}.")


class Places(Inbox):
    def __init__(self, directory, guild, *, tell=lambda text: None, progress=lambda text: None):
        super().__init__(directory, guild)
        self.tell, self.progress = tell, progress
        self.sending = Notes(self._db, tell, self.name)
        self._met = False  # Whether Lalia can be asked what it has, see meet().
        self._mark = 0  # The newest one in Lalia's store.
        self._found = asyncio.Event()  # It answered.
        self._refused = set()  # Channels that Lalia lacks. Their messages wait here.
        self._waits = {}  # Of each wish that was not fulfilled the name, and when to ask again.
        self._heard = [0, 0]  # How often something came that ends _HEARD and _ROSTER.
        self.wake = lambda: None  # Starts the delivery. It sets this itself.
        self._told_wishes = {}  # What the owner knows about them.
        self._left = set()  # Places whose walk back ended because Lalia lacks the channel.
        self._back = set()  # Those of them that it has now.
        self._returned = asyncio.Event()  # There are some.
        self._moved = asyncio.Event()  # Old messages were written, or are refused.
        self._gathered = None  # Of this place more old messages are being read.
        self._walked = self._told = False  # All that can be read is read, and the owner knows.
        self.old_written = asyncio.Event()  # And Lalia has it.
        self.waiting = None  # A live bridge can say when only new messages remain.
        self._files_done = False
        with self._db:
            self._db.execute("""
                CREATE TABLE IF NOT EXISTS places (
                    id TEXT PRIMARY KEY, parent TEXT, kind INTEGER NOT NULL,
                    name TEXT NOT NULL, private INTEGER NOT NULL,
                    line TEXT, reached INTEGER NOT NULL DEFAULT 0,
                    made INTEGER NOT NULL DEFAULT 0
                )
            """)
            self._db.execute("CREATE TABLE IF NOT EXISTS begun (line TEXT NOT NULL)")
            # With a row, the walk back through Discord is started.
            self._db.execute("CREATE TABLE IF NOT EXISTS history (started INTEGER NOT NULL)")
            # The last name on Discord that was dealt with, for each channel's ID.
            # With a wish Lalia was asked for that name, and the answer is not known.
            self._db.execute("CREATE TABLE IF NOT EXISTS names (id TEXT PRIMARY KEY, name TEXT, wish TEXT)")
            # What it had before, or was asked for before without an answer.
            self._db.execute("CREATE TABLE IF NOT EXISTS older (id TEXT, name TEXT, PRIMARY KEY (id, name))")
            # The title with which the first message of a forum's thread was written.
            self._db.execute("CREATE TABLE IF NOT EXISTS titled (id TEXT PRIMARY KEY, name TEXT)")
            # How many lines in place of messages somebody has looked at.
            self._db.execute("CREATE TABLE IF NOT EXISTS looked (odd INTEGER NOT NULL)")
            # Channels whose archived threads were all listed once.
            self._db.execute("CREATE TABLE IF NOT EXISTS archives (parent TEXT PRIMARY KEY)")
            # Up to which message each place is still to be compared with Discord.
            self._db.execute("CREATE TABLE IF NOT EXISTS compared (id TEXT PRIMARY KEY, high TEXT)")
            # Which saved files are in Lalia, and why others are not: up to the newest list
            # that had them. A later one may have a better copy.
            self._db.execute("CREATE TABLE IF NOT EXISTS filed (id TEXT PRIMARY KEY, stamp TEXT, why TEXT)")
            # The store of Lalia that these notes are about.
            self._db.execute("CREATE TABLE IF NOT EXISTS store (name TEXT NOT NULL, mark INTEGER NOT NULL)")
            # Channels of which Lalia was asked what it has.
            self._db.execute("CREATE TABLE IF NOT EXISTS kept (id TEXT PRIMARY KEY)")

    def _place(self, place):
        return self._db.execute(
            "SELECT parent, kind, name, private, line, made FROM places WHERE id = ?",
            (place,)).fetchone()

    # After a loss: doc/design/bridge-import.md, "The spool".

    def meet(self, name, mark):
        """The name of Lalia's store and the mark in it. In another store, or an older copy of
        this one, messages can be missing, and it doesn't know where files lie that were given
        later. So the notes on messages are worth nothing, but for what waits: Lalia says what
        it has, and Discord is read again. True if so. The next mark has to be saved then: a
        copy that comes back later must not count as this store."""
        noted = self._db.execute("SELECT name, mark FROM store").fetchone()
        lost = noted is not None and (noted[0] != name or noted[1] > mark)
        mark = max(mark, noted[1] if noted else 0)
        with self._db:
            if lost:
                self._db.execute("DELETE FROM messages WHERE NOT pending")
                self._db.execute("DELETE FROM filed WHERE why IS NULL")
                for notes in ("odd", "attached"):
                    self._db.execute(f"DELETE FROM {notes} WHERE (channel, message) NOT IN "
                                     "(SELECT channel, message FROM messages)")
                for notes in ("kept", "cursors", "backfill", "sweeps", "compared", "archives",
                              "looked", "titled"):
                    self._db.execute(f"DELETE FROM {notes}")
                self._db.execute("UPDATE places SET reached = 0")
            self._db.execute("DELETE FROM store")
            self._db.execute("INSERT INTO store VALUES (?, ?)", (name, mark))
        self._mark, self._met = mark, True
        return lost

    def next_mark(self):
        """Higher than all before. With the time in it also than those that lost notes knew."""
        self._mark = max(self._mark + 1, int(time.time() * 1000))
        return self._mark

    def marked(self, mark):
        """Lalia has it."""
        with self._db:
            self._db.execute("UPDATE store SET mark = max(mark, ?)", (mark,))

    def unasked(self):
        """Channels of which it is not known what Lalia has."""
        return [place for place, in self._db.execute(
            "SELECT id FROM places WHERE parent IS NULL AND id NOT IN (SELECT id FROM kept)")
            ] if self._met else []

    def has_of_before(self, place, first, kept):
        """first: since when messages of this channel count in Lalia, or None. So what came
        while no bridge ran counts, and everything older does not. kept: the messages that
        Lalia has, each with its thread or "-", and "line" where it shows only a line. What
        they say is not known, but one that Discord does not have any more is found."""
        with self._db:
            self._db.execute("INSERT INTO kept VALUES (?)", (place,))
            # They are older than all that is heard now.
            lowest, = self._db.execute("SELECT min(0, coalesce(min(sequence), 0)) FROM messages").fetchone()
            for n, (message, thread, *line) in enumerate(kept, 1):
                at = place if thread == "-" else thread
                if self._db.execute(
                        "INSERT OR IGNORE INTO messages(sequence, channel, message, payload, pending, deleted) "
                        "VALUES (?, ?, ?, ?, 0, 0)",
                        (lowest - n, at, message, json.dumps({"author_id": self.NOBODY} if line else {}))
                        ).rowcount and line:
                    self.odd(at, message, None)
            if first is not None:
                self._db.execute("UPDATE places SET line = ? WHERE id = ? AND line IS NULL",
                                 (str(int(snowflake(first)) - 1), place))
        self._found.set()

    async def asked_all(self):
        """Before a channel is read. The delivery asks Lalia."""
        while self.unasked():
            self._found.clear()
            self.wake()
            await self._found.wait()

    # What the gateway client asks for.

    def begin(self, moment):
        """Discord answered at this moment. The first one is kept."""
        with self._db:
            self._db.execute("INSERT INTO begun SELECT ? WHERE NOT EXISTS (SELECT 1 FROM begun)",
                             (snowflake(moment),))

    def listed(self, channels, threads):
        """Take Discord's list. Returns all places that can have messages."""
        found = []
        with self._db:
            for raw in (*channels, *threads):
                if raw.get("guild_id") != self._guild:
                    continue
                if raw.get("flags", 0) & _DISGUISED:
                    continue
                place, kind = discord_id(raw["id"]), raw["type"]
                parent = discord_id(raw["parent_id"]) if kind in _THREAD else None
                if kind not in _TALK | _FORUM | _THREAD or parent and not self._place(parent):
                    continue
                old = self._place(place)
                name = raw.get("name")
                # A thread's is only text in a message.
                if parent is None:
                    name = shown_name(name, place)
                elif kind == _PRIVATE_THREAD and not old:
                    self.tell(f"The bot can read the private thread {shown_name(name, place)}. "
                              "Everybody in Lalia can read it too.")
                private = _private(raw)
                if private and old and old[4] and not old[3]:
                    self.tell(f"The channel {name} is private on Discord now. "
                              "Everybody in Lalia can still read it.")
                self._db.execute("""
                    INSERT INTO places(id, parent, kind, name, private) VALUES (?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET name = excluded.name, private = excluded.private
                """, (place, parent, kind, name, private))
                if kind not in _FORUM:
                    found.append(place)
        return found

    def parents(self):
        """The channels that can have threads."""
        return [place for place, in self._db.execute(
            "SELECT id FROM places WHERE kind IN (0, 5, 15, 16) ORDER BY id")]

    def allowed(self, place, moment):
        """Discord allowed a read and answered at this moment, by its own clock.
        It was of messages, or of the list of threads. Returns the line of the channel."""
        place = self._place(place)[0] or place
        _, _, name, private, line, _ = self._place(place)
        if line is None:
            # One that is newer than this bridge is shown whole. But a private
            # one may have been closed to the bot until now.
            begun, = self._db.execute("SELECT line FROM begun").fetchone()
            whole = not private and int(place) > int(begun)
            line = str(int(place) - 1) if whole else snowflake(moment)
            if private:  # First, so that a crash cannot swallow it.
                self.tell(f"The bot can read the private channel {name}. From now on, "
                          "everybody in Lalia can read it too.")
            with self._db:
                self._db.execute("UPDATE places SET line = ? WHERE id = ?", (line, place))
        return line

    def reached(self, place):
        """All that was written here before is known. False if that is no news."""
        with self._db:
            return self._db.execute("UPDATE places SET reached = 1 WHERE id = ? AND reached = 0",
                                    (place,)).rowcount == 1

    def line(self, place):
        """What Lalia takes only with the walk back is up to this ID."""
        return self._place(self._place(place)[0] or place)[4]

    # The walk back, from the line to the first message.

    def start_history(self):
        """Returns how many channels it knows of now, private ones included."""
        with self._db:
            if self._db.execute("INSERT INTO history SELECT 1 "
                                "WHERE NOT EXISTS (SELECT 1 FROM history)").rowcount:
                self._db.execute("DELETE FROM compared")
        return self._db.execute(
            "SELECT count(*) FROM places WHERE parent IS NULL").fetchone()[0]

    def reads_history(self):
        return self._db.execute("SELECT 1 FROM history").fetchone() is not None

    def walks(self, place):
        """Whether what is older than the line may come to Lalia. A place that is
        newer than the line has nothing older."""
        line = self.line(place)
        return line is not None and int(line) >= int(place) and self.reads_history()

    def old(self, place, message):
        """Whether it is from before the line. That never changes: the line stays."""
        line = self.line(place)
        return line is not None and int(message) <= int(line)

    def position(self, place):
        """Before which message the walk goes on. "0" if there is nothing to
        read, None if it has not begun."""
        return self.before(place) if self.walks(place) else "0"

    def counts_from(self, place):
        """Events of older messages mean nothing here."""
        if self.walks(place) or self.before(place) is not None:
            return "0"
        return self.line(place)

    def archive_known(self, parent):
        """Whether only threads that were archived after the line can be new."""
        return not self.walks(parent) or self._db.execute(
            "SELECT 1 FROM archives WHERE parent = ?", (parent,)).fetchone() is not None

    def archive_listed(self, parent):
        if self.walks(parent):
            with self._db:
                self._db.execute("INSERT OR IGNORE INTO archives VALUES (?)", (parent,))

    def old_threads(self):
        """Discord is not asked for their list again."""
        return [place for place, in self._db.execute(
            "SELECT id FROM places WHERE parent IS NOT NULL").fetchall() if self.walks(place)]

    def walk(self, place, first, through):
        """Begin at the line. first is a thread's first message, if it has one:
        what has no link of its own answers it. One after the line is no old one."""
        with self._db:
            self._page(place, [m for m in first if self.old(place, m["id"])], through, False, backlog=True)
            self._db.execute("INSERT INTO backfill VALUES (?, ?)",
                             (place, str(int(self.line(place)) + 1)))

    def recent(self, place):
        """The first message that every new session compares with Discord."""
        newest = self.known_page(place, 0, 2**64 - 1, 1)
        since = milliseconds(newest[0][0]) - RECENT * 86_400_000 if newest else 0
        return max(int(self.counts_from(place)) + 1, int(snowflake(since)))

    def compared(self, place, more=False, high=None):
        """Up to which message this place is still to be compared. more: it has got further."""
        known = self._db.execute("SELECT high FROM compared WHERE id = ?", (place,)).fetchone()
        known = int(known[0]) if known else 2**64 - 1
        if more:
            known = min(known, self.sweep_high(place) if high is None else high)
            with self._db:
                self._db.execute("INSERT OR REPLACE INTO compared VALUES (?, ?)", (place, str(known)))
        return known

    def compare_again(self):
        with self._db:
            self._db.execute("DELETE FROM compared")

    def unsure(self, begun):
        """The places that are read to the end, but not compared with Discord since.
        begun: whether some were compared just now."""
        left = [place for place, in self._db.execute(
            "SELECT id FROM places WHERE kind NOT IN (15, 16) ORDER BY id").fetchall()
            if self.line(place) is not None and self.position(place) == "0" and self.compared(place)]
        if begun and not left and self._db.execute("SELECT 1 FROM history").fetchone():
            self.tell(COMPARED)
        return left

    def walked(self):
        """Discord has nothing more to read now."""
        self._walked = not self._told and not self._back and self._db.execute(
            "SELECT 1 FROM history, backfill WHERE before_id = '0'").fetchone() is not None

    def written(self):
        """Nothing waits for Lalia. After the walk the owner is told how it went, once a run."""
        if self._walked and not any(when == _HEARD and place in self._refused
                                    for place, (_, when) in self._waits.items()):
            self._walked, self._told = False, True
            waits = len(self._refused)
            self.tell(f"All old messages that the bot can read now are in Lalia. {self.lines()}" + (
                f" Channels that Lalia did not take, with their messages: {waits}." if waits else ""))
            self.old_written.set()
        if self._files_done and self.waiting:
            self.waiting()
            self.waiting = None

    # The saved files of old messages: files.py.

    def files_done(self):
        # A live message may still be on its way to Lalia. Let written() say it.
        if self.waiting:
            self._files_done = True
            self.wake()

    def file_notes(self):
        return {file: (stamp, why) for file, stamp, why in self._db.execute(
            "SELECT id, stamp, why FROM filed")}

    def moved_files(self):
        """Signed hashes stay; the absolute paths of this folder must be given anew."""
        with self._db:
            self._db.execute("DELETE FROM filed WHERE why IS NULL")

    def with_files(self):
        """Start from the messages, including files no grab has seen. A successful
        note survives every restart, even with another version of the program."""
        return self._db.execute("""
            SELECT DISTINCT channel, message FROM attached
            JOIN messages USING(channel, message) LEFT JOIN filed USING(id)
            WHERE NOT pending AND NOT deleted AND (stamp IS NULL OR why IS NOT NULL)
        """).fetchall()

    def attachments(self, place, message):
        return [file for file, in self._db.execute(
            "SELECT id FROM attached WHERE channel = ? AND message = ?", (place, message))]

    def file_counts(self):
        """Count an ID once, and only while its message is in Lalia."""
        return self._db.execute("""
            SELECT why, stamp IS NULL, count(DISTINCT id) FROM attached
            JOIN messages USING(channel, message) LEFT JOIN filed USING(id)
            WHERE NOT pending AND NOT deleted GROUP BY why, stamp IS NULL
        """).fetchall()

    def file_home(self, place, message):
        """The Lalia channel, or None if Lalia does not have the message now."""
        if not self._place(place) or not self._db.execute(
                "SELECT 1 FROM messages WHERE channel = ? AND message = ? AND NOT pending AND NOT deleted",
                (place, message)).fetchone():
            return None
        return self.home(place)[0]

    def filed(self, stamps):
        """For each file the newest list that has it, and why it is not taken, or None."""
        with self._db:
            self._db.executemany("INSERT OR REPLACE INTO filed VALUES (?, ?, ?)",
                                 [(file, *judged) for file, judged in stamps.items()])

    def files(self, listed):
        """How many files of messages in Lalia are there, and why others are not. listed: all
        that the lists of saved files name."""
        left = dict(self._db.execute("""
            SELECT CASE WHEN stamp IS NOT NULL THEN why
                        WHEN id IN (SELECT value FROM json_each(?)) THEN ? ELSE ? END AS reason, count(*)
            FROM attached LEFT JOIN filed USING (id) GROUP BY reason ORDER BY reason
        """, (json.dumps([*listed]), "it could not be looked at now, the next start tries again",
              "no list of saved files names it")).fetchall())
        here = left.pop(None, 0)
        known = {file for file, in self._db.execute("SELECT id FROM attached")}
        others = len(listed - known)
        return f"Of {here + sum(left.values())} files on Discord, {here} are in Lalia and {sum(left.values())} are not" + (
            "".join(f"; {count}: {why}" for why, count in left.items()) + ".") + (
            f" The lists name {others} more, which no message in Lalia has." if others else "")

    def only_a_line(self, row):
        """Lalia did not take the message itself. If it changed meanwhile, that says nothing."""
        with self._db:
            if self._db.execute("SELECT 1 FROM messages WHERE sequence = ?", (row.sequence,)).fetchone():
                self.odd(row["channel_id"], row["message_id"], row["type"])

    def lines(self):
        """In place of how many messages Lalia shows only a line, by their kind on Discord."""
        kinds = self._db.execute("SELECT kind, count(*) FROM odd GROUP BY kind ORDER BY 2 DESC").fetchall()
        messages, = self._db.execute("SELECT count(*) FROM messages WHERE deleted = 0").fetchone()
        return (f"Of {messages} messages, {sum(count for _, count in kinds)} are only a line "
                "that says that Lalia cannot show them" + "".join(
                    f"; {count} of kind {kind}" + (f" ({_KINDS[kind]})" if kind in _KINDS else "")
                    for kind, count in kinds) + ".")

    def too_odd(self):
        """Whether somebody has to look before more is signed. A line cannot get its answer
        back later. After a look it goes on, until there are twice as many."""
        odd, looked = self._db.execute(
            "SELECT (SELECT count(*) FROM odd), coalesce((SELECT max(odd) FROM looked), 0)").fetchone()
        if odd <= max(_ODD_LEAST, 2 * looked):
            return False
        messages, begun = self._db.execute("""
            SELECT (SELECT count(*) FROM messages WHERE deleted = 0), EXISTS (SELECT 1 FROM history)
        """).fetchone()
        return begun and odd * _ODD_SHARE > messages

    def look(self):
        """Some messages of each kind, to be opened on Discord. This many are fine from now on."""
        with self._db:
            self._db.execute("INSERT INTO looked SELECT count(*) FROM odd")
        return [f"kind {kind}: https://discord.com/channels/{self._guild}/{place}/{message}"
                for kind, place, message in self._db.execute("""
                    SELECT kind, channel, message FROM (
                        SELECT *, row_number() OVER (PARTITION BY kind) AS nr FROM odd)
                    WHERE nr <= 3 ORDER BY kind, nr""")] + [
            f"file {file} is not taken: {why}" for file, why in self._db.execute(
                "SELECT id, why FROM filed WHERE why IS NOT NULL ORDER BY id")]

    async def room(self, place):
        """Wait until the old messages that were read are in Lalia. False if
        Lalia does not take this channel now. If it does later, back() names the place."""
        while self.home(place)[0] not in self._refused:
            if self._next(1) is None:
                return True
            self._moved.clear()
            await self._moved.wait()
        self._left.add(place)
        return False

    async def returned(self):
        """Wait until back() names more places."""
        await self._returned.wait()
        self._returned.clear()

    def back(self):
        """The places whose walk back can go on."""
        back, self._back = self._back, set()
        return back

    def gather(self, place):
        """How many more old messages the page of this place may have. Until
        there are none, or gathered() is called, Lalia does not get them."""
        waiting, = self._db.execute("""
            SELECT count(*) FROM messages WHERE pending = 1 AND queue = 1 AND channel = ?
        """, (place,)).fetchone()
        room = max(PAGE - waiting, 0)
        self._gathered = place if room else None
        return room

    def gathered(self):
        """Whatever is here is the page: Discord has no more, or does not give it now."""
        self._gathered = None

    def ack(self, rows):
        written = []
        for row in rows:
            if row.title is not None:
                if row.title != self.name(row["channel_id"]):
                    continue  # Renamed meanwhile, so it is written again.
                with self._db:
                    self._db.execute("INSERT OR REPLACE INTO titled VALUES (?, ?)",
                                     (row["channel_id"], row.title))
            written.append(row)
        super().ack(written)
        if self.downloads is not None:
            for row in written:
                if row.get("attachments") or (row["channel_id"], row["message_id"]) in self.downloads.unfinished:
                    self.downloads.changed(row["channel_id"], row["message_id"], not row.backlog,
                                           row.get("attachments", []))
        self._moved.set()

    def untitled(self):
        """Threads of forums that were renamed since, and where their first
        message stands in the queue."""
        return self._db.execute("""
            SELECT id, sequence FROM titled JOIN places USING (id)
            JOIN messages ON channel = id AND message = id
            WHERE titled.name IS NOT places.name AND NOT pending AND NOT deleted
        """).fetchall()

    def retitle(self, thread, sequence, message):
        """Write the first message again. It is None if Discord has it no more."""
        with _transaction(self._db):
            self._db.execute("SAVEPOINT title")
            if self._db.execute("DELETE FROM messages WHERE sequence = ?", (sequence,)).rowcount:
                if not message:
                    self._db.execute("ROLLBACK TO title")
                    self._store(thread, thread, None)
                elif not self._store(thread, thread, message):
                    # It can be read no more. Lalia keeps what it has, until it can.
                    self._db.execute("ROLLBACK TO title")
                    self._db.execute("UPDATE titled SET name = ? WHERE id = ?",
                                     (self.name(thread), thread))
            self._db.execute("RELEASE title")

    def _store(self, channel, message_id, raw, through=None, *, backlog=False):
        if self.sending.incoming(channel, message_id, raw):
            return True
        if (self._place(channel) and self.old(channel, message_id) and not self.walks(channel)
                and self._held(channel, message_id)[0] is None):
            return True  # Nobody has let this one in.
        return super()._store(channel, message_id, raw, through, backlog=backlog)

    def begun_in(self, place, *, old=False):
        """The channel in which a message after the line may have begun this thread,
        or an old one."""
        parent, *_ = self._place(place)
        if parent is None:
            return None
        _, kind, _, _, line, _ = self._place(parent)
        return parent if kind not in _FORUM and old == (int(place) <= int(line)) else None

    # What the delivery to Lalia asks for.

    def home(self, place):
        """The Lalia channel of a place, and whether it was made."""
        parent, *_, made = self._place(place)
        return (place, made) if parent is None else (parent, self._place(parent)[-1])

    def tops(self):
        return [place for place, in self._db.execute("SELECT id FROM places WHERE parent IS NULL")]

    def can_send(self, place):
        row = self._place(place)
        return row and row[0] is None and row[1] in _TALK and row[-1]

    def send_all(self, on):
        self.sending.switch_all(filter(self.can_send, self.tops()), on)

    def unnamed(self):
        """Those that the bot could read and Lalia does not have, those that have
        another name on Discord than the last one, and those of which a question is
        open. What Lalia calls them does not matter here: people rename them there too."""
        return [place for place, name in self._db.execute("""
            SELECT id, places.name FROM places LEFT JOIN names USING (id)
            WHERE parent IS NULL AND line IS NOT NULL
            AND (names.name IS NOT places.name OR wish IS NOT NULL)
            ORDER BY length(id), id""")
            if self._waits.get(place, (None,))[0] != name]

    def heard(self, roster=False):
        """Something came from Discord, or a newer roster: what waits for it is asked again."""
        if self.downloads is not None:
            self.downloads.heard()
        for when in (_HEARD, _ROSTER)[:1 + roster]:
            self._heard[when] += 1
            self._waits = {place: wait for place, wait in self._waits.items() if wait[1] != when}
        self.wake()

    def asks(self):
        """A question begins now. What is heard after this may be too late for it."""
        return tuple(self._heard)

    def wishes(self, place, name, wish, now):
        """Whether to ask Lalia for this name, in the form that it gets, and whether that was
        done before. now is the name that it has, or None.

        An earlier question may have been fulfilled, though its answer was lost. What
        Lalia has beside the names that it had() was then given by somebody later. And if
        nothing is noted of a channel that is there, the spool was lost: its name stays."""
        noted, asked = self._db.execute(
            "SELECT name, wish FROM names WHERE id = ?", (place,)).fetchone() or (None, None)
        again = asked == wish or noted is asked is None
        known = now is None or now == asked != wish or self.had(place, now)
        # Without a new name on Discord it took back what was asked for.
        ask = known if again or noted == name else True
        return ask, again

    def wish(self, place, wish, now):
        """The question comes right after this: after a break it counts as asked."""
        with self._db:
            self._db.execute("INSERT OR IGNORE INTO older SELECT id, wish FROM names "
                             "WHERE id = ? AND wish <> ?", (place, wish))
            if now is not None:
                self._db.execute("INSERT OR IGNORE INTO older VALUES (?, ?)", (place, now))
                self.sending.forget_request(place)
            elif self._place(place)[1] in _TALK:
                self.sending.making(place, wish)
            self._db.execute("INSERT INTO names(id, wish) VALUES (?, ?) "
                             "ON CONFLICT(id) DO UPDATE SET wish = excluded.wish", (place, wish))

    def had(self, place, name):
        """Whether Lalia had this name before the question that is open, perhaps from one before."""
        return self._db.execute("SELECT 1 FROM older WHERE id = ? AND name = ?",
                                (place, name)).fetchone() is not None

    def name(self, place):
        return self._place(place)[2]

    def has(self, place, name, confirmed=None):
        self._refused.discard(place)
        self._waits.pop(place, None)
        self._told_wishes.pop(place, None)
        if back := {left for left in self._left if self.home(left)[0] == place}:
            self._left -= back
            self._back |= back
            self._walked = False
            self._returned.set()
        with self._db:
            first = self._db.execute("UPDATE places SET made = 1 WHERE id = ? AND made = 0",
                                     (place,)).rowcount
            added = first and self.can_send(place) and self.sending.made(place, confirmed)
            self._db.execute("INSERT OR REPLACE INTO names(id, name) VALUES (?, ?)", (place, name))
            self._db.execute("DELETE FROM older WHERE id = ?", (place,))
        if added:
            self.sending.joined(place)

    def refused(self, place, name, reason, asked):
        """Lalia has no room for this name or takes no such name, or the ID is that of another
        channel. A refused new name leaves the old one. asked: what asks() said before the question."""
        with self._db:
            self.sending.forget_request(place)
        self._wait(place, name, _REFUSED.get(reason, _START), asked)
        if self._told_wishes.get(place) == (name, reason):
            return
        self._told_wishes[place] = name, reason
        if reason == "taken":
            self.tell(f"{name}: This Discord channel can't be mirrored: a channel with its ID "
                      "exists already. What is written in it waits here.")
        elif reason == "odd":
            self.tell(f"{name}: Lalia takes no such name for a channel. Another name on Discord "
                      "helps." + ("" if self._place(place)[-1] else
                                  " Until then, what is written in it waits here."))
        elif reason != "full":
            self.tell(f"{name}: Lalia does not take this channel or its new name: {reason}. "
                      "The next start asks again.")
        elif self._place(place)[-1]:
            self.tell(f"{name}: Lalia has no room for this new name. The channel keeps the old one.")
        else:
            self.tell(f"{name}: Lalia has no room for more channels. What is written in this "
                      "one waits here.")

    def later(self, wished, why, asked):
        """Nothing is known about these channels and the names that were asked for."""
        for place, name in wished.items():
            self._wait(place, name, _START if why == "not_allowed" else _HEARD, asked)
        if self._told_wishes.get(None) != why:
            self._told_wishes[None] = why
            self.tell(f"{service_says(why)} New channels and new names wait, and what is "
                      "written in new channels too. " + (
                          "The next start asks again." if why == "not_allowed" else
                          "The bridge asks again when something happens on Discord."))

    def answered(self):
        """The service takes wishes again. If that ends once more, it is news."""
        self._told_wishes.pop(None, None)

    def _wait(self, place, name, when, asked):
        if when == _START or self._heard[when] == asked[when]:
            self._waits[place] = name, when
        if not self._place(place)[-1]:
            self._refused.add(place)
            self._moved.set()

    def answers(self, row):
        """The message that this one answers, in a thread at least its beginning."""
        place, message = row["channel_id"], row["message_id"]
        if row["reference_id"]:
            return self.sending.target(self.home(place)[0], row["reference_id"])
        if self._place(place)[0] is None:
            return None
        parent = self._place(place)[0]
        if (target := self.sending.target(parent, place)) != place:
            return target
        # A thread that began with a message has its ID.
        if self._db.execute("SELECT 1 FROM messages WHERE channel = ? AND message = ?",
                            (parent, place)).fetchone():
            return place
        first, = self._db.execute("""
            SELECT message FROM messages WHERE channel = ? ORDER BY length(message), message LIMIT 1
        """, (place,)).fetchone()
        return None if first == message else first

    def parent(self, place):
        return self._place(place)[0]

    def title(self, row):
        """The title of a forum's thread stands over its first message, which has its ID."""
        parent, _, name, *_ = self._place(row["channel_id"])
        if not parent or row["message_id"] != row["channel_id"] or self._place(parent)[1] not in _FORUM:
            return None
        row.title = name
        return name

    def _next(self, old):
        """Of which place the next old or new messages are, its parent, and old."""
        # _messages sends a thread's beginning first. If that message has
        # to wait for recovery, skip the thread so other places get a turn.
        return self._db.execute(f"""
            WITH held AS (
                SELECT channel, message FROM messages JOIN places ON id = channel
                WHERE pending = 1 AND {self._answer_held}
            )
            SELECT channel, parent, queue FROM messages JOIN places ON id = channel
            WHERE pending = 1 AND queue = ? AND (parent IS NULL OR reached)
            AND coalesce(parent, id) NOT IN (SELECT value FROM json_each(?))
            AND (NOT queue OR channel IS NOT ?)
            AND NOT {self._answer_held}
            AND NOT EXISTS (SELECT 1 FROM held
                WHERE held.channel = places.parent AND held.message = places.id)
            ORDER BY sequence LIMIT 1
        """, (old, json.dumps([*self._refused]), self._gathered)).fetchone()

    # After a crash a reply can arrive on a page before the sender finds its
    # parent. Lalia cannot change the target once the reply has been signed.
    # A live echo or the end of recovery wakes the delivery again.
    _answer_id = """coalesce(json_extract(messages.payload, '$.reference_id'),
                              CASE WHEN places.parent IS NOT NULL THEN places.id END)"""
    _answer_held = f"""
        EXISTS (SELECT 1 FROM sent
            WHERE sent.channel = coalesce(places.parent, places.id) AND state = 'attempted'
            AND (length({_answer_id}), {_answer_id}) > (length(sent.after_id), sent.after_id)
            AND NOT EXISTS (SELECT 1 FROM sent AS known
                WHERE known.channel = sent.channel AND known.message = {_answer_id}))
    """

    def pending(self, *, unsigned=False):
        """The next ones of one place, the oldest first. Either all are old or none."""
        return super().pending(unsigned=unsigned, most=PAGE * _PAGE_BYTES)

    def _messages(self, unsigned):
        first = self._next(0) or self._next(1)
        if first is None:
            return
        # The message that began a thread goes first, also if it was edited since.
        place, parent, old = first
        if beginning := self._db.execute("""
            SELECT queue FROM messages WHERE channel = ? AND message = ? AND pending = 1
        """, (parent, place)).fetchone():
            place, old = parent, *beginning
        order = "length(message) DESC, message DESC" if old else "length(message), message"
        yield from self._db.execute(f"""
            SELECT sequence, payload, queue FROM messages JOIN places ON places.id = messages.channel
            WHERE pending = 1 AND channel = ? AND queue = ? AND NOT {self._answer_held}
            ORDER BY {order} LIMIT ?
        """, (place, old, PAGE if old else _PER_CHANNEL))
