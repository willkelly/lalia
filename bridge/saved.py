"""Discord messages that were saved earlier, in Discord's own form. Only read.

The file has a row for each channel and thread, one for each message, and says
of which of them all messages were read, from the newest to the first.
"""

import json
import sqlite3
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

if __package__:
    from .channels import discord_id, milliseconds
    from .places import _THREAD
else:
    from channels import discord_id, milliseconds
    from places import _THREAD


class Saved:
    def __init__(self, path):
        # Nothing is written beside it either.
        self._db = sqlite3.connect(f"{Path(path).resolve().as_uri()}?mode=ro&immutable=1",
                                   uri=True, check_same_thread=False)
        self.places = {raw["id"]: raw for raw in self._read("SELECT data FROM channels")}
        self.guild, = {discord_id(raw["guild_id"]) for raw in self.places.values()}
        self._db.execute("PRAGMA temp_store = MEMORY")
        self._db.execute("""CREATE TEMP TABLE stands (
            channel INTEGER, id INTEGER, PRIMARY KEY (channel, id)) WITHOUT ROWID""")
        self._db.execute("""
            INSERT INTO stands SELECT json_extract(data, '$.channel_id') + 0, id + 0 FROM messages
            WHERE json_extract(data, '$.channel_id') IN (
                SELECT id FROM histories WHERE status = 'histories_read')
        """)
        self._newest = {str(channel): newest for channel, newest in self._db.execute(
            "SELECT channel, max(id) FROM stands GROUP BY channel")}

    def close(self):
        self._db.close()

    def _read(self, sql, *args):
        return [json.loads(data) for data, in self._db.execute(sql, args)]

    def covers(self, channel, before):
        """Whether everything of this channel before that message is here."""
        return int(before) <= self._newest.get(channel, 0)

    def page(self, channel, limit, before=2**63 - 1, after=0):
        """As Discord answers: the newest ones, or with after the next ones."""
        order = "ASC" if after else "DESC"
        found = self._read(f"""
            SELECT data FROM messages WHERE id IN (
                SELECT CAST(id AS TEXT) FROM stands WHERE channel = ? AND id < ? AND id > ?
                ORDER BY id {order} LIMIT ?)
        """, int(channel), min(before, 2**63 - 1), after, limit)
        return sorted(found, key=lambda raw: -int(raw["id"]))

    def one(self, channel, message):
        found = self._read("SELECT data FROM messages WHERE id = ?", message)
        return found[0] if found and found[0]["channel_id"] == channel else None

    def moment(self):
        """When its newest message was written, in ms."""
        return milliseconds(max(self._newest.values(), default=0)) + 1


class Alone:
    """Answers the questions of the bridge in place of Discord."""

    def __init__(self, saved):
        self.saved = saved

    async def dated(self, path):
        return await self.get(path), self.saved.moment()

    async def get(self, path):
        places = self.saved.places
        match urlsplit(path).path.split("/")[1:]:
            case ["guilds", _, "channels"]:
                return [p for p in places.values() if p["type"] not in _THREAD]
            case ["guilds", _, "threads", "active"]:
                return {"threads": [p for p in places.values() if p["type"] in _THREAD]}
            case ["channels", _, *_, "threads", "archived", _]:
                return {"threads": [], "has_more": False}
            case ["channels", place]:
                return places[place]
        return await self.messages(path)

    async def messages(self, path, *, message=False):
        url = urlsplit(path)
        _, _, channel, _, *one = url.path.split("/")
        if one:
            return self.saved.one(channel, *one)
        asked = {key: int(value) for key, (value,) in parse_qs(url.query).items()}
        if asked.get("after") == 0:
            asked["after"] = 1  # The same, and no question for the newest.
        return self.saved.page(channel, **asked)
