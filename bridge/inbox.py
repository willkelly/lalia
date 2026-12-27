"""What one can read of a Discord message, and a spool that no odd one stops."""

from hashlib import sha256
import json

if __package__:
    from .channels import webhook_echo
    from .spool import ORIGIN, Spool, _id, _number, _text
else:
    from channels import webhook_echo
    from spool import ORIGIN, Spool, _id, _number, _text


ODD = "[a message that Lalia cannot show]"
_ORDINARY = {0, 19}  # A message, and one that answers another.
# These say something without a text. Of others Lalia knows only the number.
_EVENTS = {4, 5, 6, 7, 8, 9, 10, 11, 12, 18, 46}


def _displays(components):
    """The texts of a bot's message that is made of components."""
    for part in components:
        if part["type"] == 10:
            yield part["content"]
        yield from _displays(part.get("components", []))


def _notice(raw, app):
    """What is no text of the writer, in words of the bridge."""
    # Only an app can write these. What stands under a person's message is
    # Discord's preview of a link: the words of a site, not of the person.
    for embed in raw["embeds"] if app else ():
        if embed.get("type", "rich") == "rich":
            yield embed.get("title")
            yield embed.get("description")
            for field in embed.get("fields", []):
                yield f"{field['name']}: {field['value']}"
    if app:
        yield from _displays(raw.get("components", []))
    if poll := raw.get("poll"):
        yield f"[poll] {poll['question']['text']}"
        for answer in poll["answers"]:
            yield f"- {answer['poll_media'].get('text') or answer['poll_media']['emoji']['name']}"
    for snapshot in raw.get("message_snapshots", []):
        copy = snapshot["message"]
        count = len(copy["attachments"])
        # The copy does not say whether an app wrote it.
        inside = [copy["content"], *_notice(copy, app=False),
                  *(f"[sticker: {s['name']}]" for s in copy.get("sticker_items", [])),
                  f"[{count} file{'s' if count > 1 else ''} on Discord]" if count else None]
        yield "\n".join(part for part in inside if part) or ODD


def _without_nothing(fields):
    return {key: value for key, value in fields.items() if value is not None}


def _u32(value):
    return None if value is None else _number(value, 2**32 - 1)


def _maybe(value):
    return None if value is None else _text(value)


def _file(raw):
    length = raw.get("duration_secs")
    return _without_nothing({
        0: int(_id(raw["id"])), 1: _text(raw["filename"]), 2: _number(raw["size"]),
        3: _maybe(raw.get("content_type")), 4: _u32(raw.get("width")), 5: _u32(raw.get("height")),
        6: None if length is None else _number(round(length * 1000)),
        7: _maybe(raw.get("description")) or None, 8: _number(raw.get("flags") or 0) or None})


def _reactions(raw):
    for reaction in raw:
        emoji = reaction["emoji"]
        yield _without_nothing({
            0: None if emoji.get("id") is None else int(_id(emoji["id"])),
            1: _maybe(emoji.get("name")) or "", 2: _number(reaction["count"])})


def origin(raw):
    """The fields of `origin` that the message itself gives, by the numbers of
    doc/design/bridge-origin.md. The spool's row and the places give the rest."""
    hook, writer = raw.get("webhook_id") is not None, raw["author"]
    app = hook or writer.get("bot", False)
    ref = raw.get("message_reference") or {}
    kind = None if raw["type"] in _ORDINARY else _u32(raw["type"])
    files, stickers = raw["attachments"], raw.get("sticker_items", [])
    notice = "\n".join(part for part in _notice(raw, app) if part)
    if not (raw["content"] or notice or files or stickers or kind in _EVENTS):
        notice = ODD
    answers = None
    if ref.get("message_id") is not None:
        elsewhere = ref.get("channel_id") not in (None, raw.get("channel_id"))
        answers = _without_nothing({
            0: int(_id(ref["message_id"])), 1: int(_id(ref["channel_id"])) if elsewhere else None,
            2: True if ref.get("type") == 1 else None})
    return _without_nothing({
        3: _without_nothing({0: hook, 1: _maybe(writer.get("avatar")) if hook else None})
        if app else None,
        5: answers, 6: kind,
        7: [{0: int(_id(s["id"])), 1: _text(s["name"]), 2: _u32(s["format_type"])}
            for s in stickers] or None,
        8: [_file(file) for file in files] or None,
        9: _cut(_text(notice)) or None,
        33: [*_reactions(raw.get("reactions", []))] or None})


def _cut(words):
    """At a whole sign. The limit is Lalia's for the words of a bridge."""
    if len(data := words.encode()) <= _NOTICE_BYTES:
        return words
    return data[:_NOTICE_BYTES - len("…".encode())].decode(errors="ignore") + "…"


_NOTICE_BYTES = 16_384


class Inbox(Spool):
    """A spool in which one odd message never stops those after it."""

    NOBODY = "1"  # No account has this ID. It marks the line in place of a message.

    def __init__(self, directory, guild):
        super().__init__(directory, guild)
        self.downloads = None
        self._kinds = {}  # Of messages that could not be read, until they get their line.
        with self._db:
            # Those of which Lalia shows ODD, and Discord's number for their kind.
            self._db.execute("""
                CREATE TABLE IF NOT EXISTS odd (
                    channel TEXT NOT NULL, message TEXT NOT NULL, kind INTEGER NOT NULL,
                    PRIMARY KEY (channel, message)
                )
            """)

            # The files that the messages have on Discord. Of the rest only check values stay.
            self._db.execute("""
                CREATE TABLE IF NOT EXISTS attached (
                    channel TEXT NOT NULL, message TEXT NOT NULL, id TEXT NOT NULL,
                    PRIMARY KEY (channel, message, id)
                ) WITHOUT ROWID
            """)

    def odd(self, channel, message_id, kind):
        """Lalia shows only the line. kind is -1 if Discord's is no number. This belongs to
        the caller's transaction, and must not end it."""
        kind = kind if type(kind) is int and 0 <= kind < 2**32 else -1
        self._db.execute("INSERT OR IGNORE INTO odd VALUES (?, ?, ?)", (channel, message_id, kind))

    def _known(self, channel, message_id):
        return self._db.execute("SELECT sequence FROM messages WHERE channel = ? AND message = ?",
                                (channel, message_id)).fetchone()

    def _held(self, channel, message_id):
        row = self._db.execute(
            "SELECT payload, sequence FROM messages WHERE channel = ? AND message = ?",
            (channel, message_id)).fetchone()
        if row is None:
            return None, 0
        payload = json.loads(row[0])
        nobody = sha256(self.NOBODY.encode()).hexdigest()
        return (payload.get("author_id") == self.NOBODY
                or payload.get("author_hash") == nobody), row[1]

    def _store(self, channel, message_id, raw, through=None, *, backlog=False):
        """False asks for the full message, or, if this is it, for the line in its place."""
        before = self._known(channel, message_id)
        done = self._take(channel, message_id, raw, through, backlog)
        if done and self._known(channel, message_id) != before:
            self._db.execute("DELETE FROM odd WHERE channel = ? AND message = ?", (channel, message_id))
            self._db.execute("DELETE FROM attached WHERE channel = ? AND message = ?", (channel, message_id))
            self._db.executemany("INSERT OR IGNORE INTO attached VALUES (?, ?, ?)", [
                (channel, message_id, _id(file["id"])) for file in (raw or {}).get("attachments", [])])
            if self.downloads is not None:
                # The spool deliberately drops expiring URLs. Keep only a live
                # event's links in memory, until its row is acknowledged.
                live = raw if through is None and not backlog else None
                self.downloads.remember(channel, message_id, (live or {}).get("attachments", []))
            if raw is not None and ODD in origin(raw).get(9, ""):
                self.odd(channel, message_id, raw["type"])
        self._kinds.pop((channel, message_id), None)
        if not done:
            self._kinds[channel, message_id] = raw.get("type")
        return done

    def _take(self, channel, message_id, raw, through, backlog):
        if raw is None:
            return super()._store(channel, message_id, raw, through, backlog=backlog)
        try:
            if webhook_echo(raw, self._application):
                return True  # Our own message never gets a line either.
            if raw.get("type") == 21:
                return True  # A thread's copy of the message that began it.
            known = {**raw, ORIGIN: json.loads(json.dumps(origin(raw)))}  # Keys as the spool gives them.
            if (raw.get("message_reference") or {}).get("type") == 1:
                known["message_reference"] = {}  # A forwarded message is no reply.
            raw = known
        except (AttributeError, KeyError, TypeError, ValueError):
            return False
        in_place, sequence = self._held(channel, message_id)
        self._db.execute("SAVEPOINT line")
        if in_place and (through is None or sequence <= through):
            # If it can be read now, it is by another author than nobody.
            self._db.execute("DELETE FROM messages WHERE sequence = ?", (sequence,))
        try:
            done = super()._store(channel, message_id, raw, through, backlog=backlog)
        except ValueError:
            done = False
        if not done:
            # Without the line, a later deletion would never be asked for.
            self._db.execute("ROLLBACK TO line")
        self._db.execute("RELEASE line")
        return done

    def _unreadable(self, channel, message_id, through):
        kind = self._kinds.pop((channel, message_id), None)
        if self._held(channel, message_id)[0] is None:
            super()._store(channel, message_id, {
                "content": "", "author": {"id": self.NOBODY, "username": ""},
                "timestamp": "2015-01-01T00:00:00+00:00", ORIGIN: {"9": ODD}}, through)
            self.odd(channel, message_id, kind)
        # Of a message that could be read before, Lalia keeps the older text.
        return True
