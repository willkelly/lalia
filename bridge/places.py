"""Which Discord channels and threads there are, and where they stand in Lalia.

doc/design/bridge-channels.md has the rules. A place is a channel, or a thread
of one. The spool keeps the messages of each place; a thread's go into the
channel that it belongs to.
"""

import json

if __package__:
    from .channels import discord_id, snowflake, valid_title
    from .inbox import Inbox
    from .spool import _PER_CHANNEL
else:
    from channels import discord_id, snowflake, valid_title
    from inbox import Inbox
    from spool import _PER_CHANNEL


_TALK = {0, 2, 5, 13}  # Text, voice, announcements, stage.
_FORUM = {15, 16}  # Only threads have messages there.
_THREAD = {10, 11}  # Private threads are 12, and stay closed.
_VIEW = 1 << 10
_DISGUISED = 1 << 17  # Discord's flag for a channel that the bot may not see.


def _private(channel):
    """Its own settings hide it from somebody: everyone, a role or a person."""
    return any(int(rule.get("deny") or 0) & _VIEW
               for rule in channel.get("permission_overwrites", []))


class Places(Inbox):
    def __init__(self, directory, guild, *, tell=lambda text: None):
        super().__init__(directory, guild)
        self.tell = tell
        self._refused = set()  # Asked again at the next start.
        self._named = {}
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

    def _place(self, place):
        return self._db.execute(
            "SELECT parent, kind, name, private, line, made FROM places WHERE id = ?",
            (place,)).fetchone()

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
                if parent is None and not valid_title(name):
                    name = old[2] if old else f"discord {place}"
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

    def begun_in(self, place):
        """The channel in which a message after the line may have begun this thread."""
        parent, *_ = self._place(place)
        if parent is None:
            return None
        _, kind, _, _, line, _ = self._place(parent)
        return parent if kind not in _FORUM and int(place) > int(line) else None

    # What the delivery to Lalia asks for.

    def home(self, place):
        """The Lalia channel of a place, and whether it was made."""
        parent, *_, made = self._place(place)
        return (place, made) if parent is None else (parent, self._place(parent)[-1])

    def unnamed(self):
        """(channel, name) of those that Lalia has, perhaps by an older name."""
        return [(place, name) for place, name in self._db.execute(
            "SELECT id, name FROM places WHERE made = 1") if self._named.get(place) != name]

    def name(self, place):
        return self._place(place)[2]

    def has(self, place, name):
        self._named[place] = name
        with self._db:
            self._db.execute("UPDATE places SET made = 1 WHERE id = ?", (place,))

    def refused(self, place, name, reason):
        """Its messages wait here. A refused new name leaves the old one."""
        self._named[place] = name
        if not self._place(place)[-1]:
            self._refused.add(place)
        self.tell(f"Lalia does not take the channel {name}: {reason}")

    def answers(self, row):
        """The message that this one answers, in a thread at least its beginning."""
        place, message = row["channel_id"], row["message_id"]
        if row["reference_id"] or self._place(place)[0] is None:
            return row["reference_id"]
        parent = self._place(place)[0]
        # A thread that began with a message has its ID.
        if self._db.execute("SELECT 1 FROM messages WHERE channel = ? AND message = ?",
                            (parent, place)).fetchone():
            return place
        first, = self._db.execute("""
            SELECT message FROM messages WHERE channel = ? ORDER BY length(message), message LIMIT 1
        """, (place,)).fetchone()
        return None if first == message else first

    def title(self, row):
        """The title of a forum's thread stands over its first message, which has its ID."""
        parent, _, name, *_ = self._place(row["channel_id"])
        opens = parent and row["message_id"] == row["channel_id"]
        return f"[{name}]" if opens and self._place(parent)[1] in _FORUM else None

    def _messages(self, unsigned):
        # A thread waits until its beginning is known: a link cannot be added later.
        oldest = self._db.execute("""
            SELECT channel, parent FROM messages JOIN places ON id = channel
            WHERE pending = 1 AND (parent IS NULL OR reached)
            AND coalesce(parent, id) NOT IN (SELECT value FROM json_each(?))
            ORDER BY sequence LIMIT 1
        """, (json.dumps([*self._refused]),)).fetchone()
        if oldest is None:
            return
        # The message that began a thread goes first, also if it was edited since.
        place, parent = oldest
        if self._db.execute("""
            SELECT 1 FROM messages WHERE channel = ? AND message = ? AND pending = 1
        """, (parent, place)).fetchone():
            place = parent
        yield from self._db.execute("""
            SELECT sequence, payload, queue FROM messages WHERE pending = 1 AND channel = ?
            ORDER BY length(message), message LIMIT ?
        """, (place, _PER_CHANNEL))
