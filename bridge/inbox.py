"""What one can read of a Discord message, and a spool that no odd one stops."""

from hashlib import sha256
import json

if __package__:
    from .channels import webhook_echo
    from .spool import Spool
else:
    from channels import webhook_echo
    from spool import Spool


# System messages have no text of their own, or only the name in the braces.
_EVENTS = {
    4: "[renamed the channel: {}]", 5: "[changed the channel's picture]",
    6: "[pinned a message]", 7: "[joined the server]", 8: "[boosted the server]",
    9: "[boosted the server]", 10: "[boosted the server]", 11: "[boosted the server]",
    12: "[follows a channel: {}]", 18: "[started a thread: {}]", 46: "[a poll has ended]",
}
ODD = "[a message that Lalia cannot show]"


def _displays(components):
    """The texts of a bot's message that is made of components."""
    for part in components:
        if part["type"] == 10:
            yield part["content"]
        yield from _displays(part.get("components", []))


def _parts(raw, app):
    """What one can read of a message, or of the copy in a forwarded one."""
    text = raw["content"]
    if raw["type"] in _EVENTS:
        text = _EVENTS[raw["type"]].format(text)
    yield text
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
    for sticker in raw.get("sticker_items", []):
        yield f"[sticker: {sticker['name']}]"
    if poll := raw.get("poll"):
        yield f"[poll] {poll['question']['text']}"
        for answer in poll["answers"]:
            yield f"- {answer['poll_media'].get('text') or answer['poll_media']['emoji']['name']}"
    for snapshot in raw.get("message_snapshots", []):
        copy = snapshot["message"]
        yield "[forwarded]"
        # The copy does not say whether an app wrote it.
        inside = [*_parts(copy, app=False), files(len(copy["attachments"]))]
        yield "\n".join(part for part in inside if part) or ODD


def files(count):
    return f"[{count} file{'s' if count > 1 else ''} on Discord]" if count else None


def readable(raw):
    """The same message, with all that one can read of it as its text."""
    app = raw.get("webhook_id") is not None or raw["author"].get("bot", False)
    known = dict(raw, content="\n".join(part for part in _parts(raw, app) if part))
    if (raw.get("message_reference") or {}).get("type") == 1:
        known["message_reference"] = {}  # A forwarded message is no reply.
    return known


class Inbox(Spool):
    """A spool in which one odd message never stops those after it."""

    NOBODY = "1"  # No account has this ID. It marks the line in place of a message.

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
        if raw is None:
            return super()._store(channel, message_id, raw, through, backlog=backlog)
        try:
            if webhook_echo(raw, self._application):
                return True  # Our own message never gets a line either.
            if raw.get("type") == 21:
                return True  # A thread's copy of the message that began it.
            raw = readable(raw)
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
        if self._held(channel, message_id)[0] is None:
            super()._store(channel, message_id, {
                "content": ODD, "author": {"id": self.NOBODY, "username": "Discord"},
                "timestamp": "2015-01-01T00:00:00+00:00"}, through)
        # Of a message that could be read before, Lalia keeps the older text.
        return True
