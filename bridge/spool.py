"""Private, single-guild collector state. Only REST pages move the cursor.

Stage signed claims before sending. An uncertain delivery is replayed
with the same manifest, salts and exact surviving parts.
Acknowledging replaces the payload with timestamps and hashes, or a
tombstone. A subsequent partial edit may need a fresh REST fetch.
"""

from contextlib import contextmanager
from datetime import datetime
from enum import IntEnum
from hashlib import sha256
import json
import logging
import os
from pathlib import Path
import sqlite3
import stat

if __package__:
    from .channels import discord_id as _id, valid_title, webhook_echo
else:
    from channels import discord_id as _id, valid_title, webhook_echo


# Leave space for a backfill envelope and line terminator on stdin.
_PAGE_BYTES = 256 * 1024 - 128
_PER_CHANNEL = 64
_MAX_ID = 2**64 - 1


class _TitleState(IntEnum):
    """Values on disk in channel_titles.pending, independent of messages.pending."""

    QUARANTINED = -1
    STORED = 0
    QUEUED = 1


def _text(value):
    if not isinstance(value, str):
        raise ValueError("Invalid message text field")
    try:
        value.encode()
    except UnicodeError:
        raise ValueError("Invalid message text encoding") from None
    return value


def _number(value, most=_MAX_ID):
    if type(value) is not int or not 0 <= value <= most:
        raise ValueError("Invalid message number")
    return value


def _bound(value):
    if type(value) is int:
        return str(_number(value))
    return "0" if value == "0" else _id(value)


def _time(value):
    try:
        result = datetime.fromisoformat(_text(value))
    except ValueError:
        raise ValueError("Invalid message timestamp") from None
    if result.tzinfo is None:
        raise ValueError("Missing message timezone")
    return result


def _object(value):
    if not isinstance(value, dict):
        raise ValueError("Invalid message object")
    return value


def _array(value):
    if not isinstance(value, list):
        raise ValueError("Invalid message array")
    return value


def _attachment(raw):
    item = _object(raw)
    mime = item.get("content_type")
    return {
        "id": _id(item.get("id")),
        "filename": _text(item.get("filename")),
        "size": _number(item.get("size")),
        "content_type": None if mime is None else _text(mime),
    }


def _reaction(raw):
    item = _object(raw)
    emoji = _object(item.get("emoji"))
    name = "" if emoji.get("name") is None else _text(emoji["name"])
    if emoji.get("id") is not None:
        name += ":" + _id(emoji["id"])
    return {"emoji": name, "count": _number(item.get("count"))}


def _digest(row):
    return sha256(json.dumps(row, sort_keys=True).encode()).hexdigest()


def _receipt(row):
    if row["deleted"]:
        return {"deleted": True}
    # A full-row digest alone cannot distinguish an unversioned metadata
    # update from a conflicting author or body at the same edit time.
    return {
        "timestamp": row["timestamp"],
        "edited_timestamp": row["edited_timestamp"],
        "author_hash": sha256(row["author_id"].encode()).hexdigest(),
        "content_hash": sha256(row["content"].encode()).hexdigest(),
        # Discord renders the author's current display name even on old
        # messages. A profile rename isn't a new message observation.
        "message_hash": _digest({k: v for k, v in row.items() if k != "author_name"}),
    }


def _compact(payload):
    return json.dumps(_receipt(json.loads(payload)))


# A key that no JSON has, so never one from Discord. See inbox.origin.
ORIGIN = object()


def _normalize(key, raw, previous, pending):
    author = _object(raw.get("author", {}))
    name = author.get("global_name") or author.get("username")
    if (raw.get("content") is None or raw.get("timestamp") is None
            or "id" not in author or name is None):
        return None  # Partial gateway event: fetch by ID.

    # Only a pending revision can supply omitted fields. Never put a local
    # receipt on the wire.
    base = previous if pending else {}
    created = _time(raw["timestamp"])
    author_id = _id(author["id"])
    edited = raw.get("edited_timestamp")
    edit_time = _time(edited) if edited is not None else None
    content = _text(raw["content"])
    row = {
        **key,
        **base,
        "author_id": author_id,
        "author_name": _text(name),
        "content": content,
        "timestamp": previous.get("timestamp", raw["timestamp"]),
        "edited_timestamp": edited,
        "reference_id": base.get("reference_id"),
        "type": _number(raw.get("type", base.get("type", 0))),
        "flags": _number(raw.get("flags", base.get("flags", 0))),
        "attachments": base.get("attachments", []),
        "deleted": False,
    }
    if "message_reference" in raw:
        ref = _object(raw["message_reference"]).get("message_id")
        row["reference_id"] = None if ref is None else _id(ref)
    if "attachments" in raw:
        row["attachments"] = [_attachment(a) for a in _array(raw["attachments"])]
    for field in ("message_count", "member_count"):
        if field in raw:
            row[field] = _number(raw[field])
    if "pinned" in raw:
        if type(raw["pinned"]) is not bool:
            raise ValueError("Invalid pinned flag")
        row["pinned"] = raw["pinned"]
    if ORIGIN in raw:
        row["origin"] = raw[ORIGIN]
    if "reactions" in raw:
        row["reactions"] = [_reaction(r) for r in _array(raw["reactions"])]

    if previous:
        old = previous["edited_timestamp"]
        old_time = _time(old) if old is not None else None
        if edit_time == old_time:
            row["edited_timestamp"] = old  # Keep equivalent time zones hash-stable.
            if pending:
                row["author_name"] = previous["author_name"]
        receipt = _receipt(previous) if pending else previous
        current = _receipt(row)
        if (current["author_hash"] != receipt["author_hash"]
                or created != _time(previous["timestamp"])):
            raise ValueError("Conflicting message identity")
        if old_time and (not edit_time or edit_time < old_time):
            return previous
        # Only metadata may change at the same revision.
        if edit_time == old_time and current["content_hash"] != receipt["content_hash"]:
            return previous
        if current == receipt:
            return previous
        if not pending and "attachments" not in raw:
            return None  # Cannot reconstruct omitted attachments from a receipt.
    return row


class _Pending(dict):
    """Keep the local delivery token out of the JSON record."""

    title = None  # That of a forum's thread, once this row is written with it.

    def __init__(self, sequence, payload, backlog=False):
        super().__init__(json.loads(payload))
        self.sequence = sequence
        self.backlog = backlog


class _PendingTitle(_Pending):
    """Title tokens belong to a separate sequence space from messages."""


def _private_database(directory):
    try:
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        directory_info = directory.lstat()
        if (not stat.S_ISDIR(directory_info.st_mode)
                or directory_info.st_uid != os.geteuid()
                or stat.S_IMODE(directory_info.st_mode) != 0o700):
            raise PermissionError
        path = directory / "spool.sqlite3"
        try:
            os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600))
        except FileExistsError:
            pass
        info = path.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o600):
            raise PermissionError
        return path, directory_info, info
    except OSError:
        raise PermissionError("Cannot open private spool storage") from None


def _check_database_location(db, path, directory_info, file_info):
    """Reject detectable replacement or SQLite canonicalization to another file.

    These path checks do not prove the identity of SQLite's open descriptor:
    Python's sqlite3 interface does not expose it. The private directory is
    owned by the dedicated service user, not writable by other users.
    """
    try:
        rows = db.execute("PRAGMA database_list").fetchall()
        main, = (filename for _, name, filename in rows if name == "main")
        directory = path.parent.lstat()
        if (main != os.path.realpath(path)
                or (directory_info.st_dev, directory_info.st_ino)
                != (directory.st_dev, directory.st_ino)):
            raise PermissionError
        file = path.lstat()
        if ((file_info.st_dev, file_info.st_ino) != (file.st_dev, file.st_ino)
                or not stat.S_ISDIR(directory.st_mode)
                or directory.st_uid != os.geteuid()
                or stat.S_IMODE(directory.st_mode) != 0o700
                or not stat.S_ISREG(file.st_mode) or file.st_nlink != 1
                or file.st_uid != os.geteuid() or stat.S_IMODE(file.st_mode) != 0o600):
            raise PermissionError
    except (OSError, ValueError):
        raise PermissionError("Cannot open private spool storage") from None


@contextmanager
def _transaction(db):
    # Reserve the writer before reading state for a read-modify-write.
    with db:
        db.execute("BEGIN IMMEDIATE")
        yield


class Spool:
    def __init__(self, directory: Path, guild: str, *, title_channels=()):
        self._guild = _id(guild)
        self._title_channels = frozenset(_id(channel) for channel in title_channels)
        self._prefer_title = False
        self._prefer_backlog = False
        self._application = None
        path, directory_info, file_info = _private_database(directory)
        db = self._db = sqlite3.connect(path)
        try:
            _check_database_location(db, path, directory_info, file_info)
            mode, = db.execute("PRAGMA journal_mode = DELETE").fetchone()
            if mode != "delete":
                raise sqlite3.OperationalError("Cannot enable spool rollback journal")
            db.execute("PRAGMA synchronous = EXTRA")
            if (db.execute("PRAGMA synchronous").fetchone() != (3,)
                    or db.execute("PRAGMA secure_delete = ON").fetchone() != (1,)):
                raise sqlite3.OperationalError("Cannot enable durable spool erasure")
            db.create_function("compact", 1, _compact)
            with _transaction(db):
                db.execute("CREATE TABLE IF NOT EXISTS binding (guild TEXT NOT NULL)")
                binding = db.execute("SELECT guild FROM binding").fetchone()
                if binding is None:
                    db.execute("INSERT INTO binding VALUES (?)", (guild,))
                elif binding != (guild,):
                    raise ValueError("Spool belongs to another guild")
                if self._title_channels:
                    db.execute("""
                        CREATE TABLE IF NOT EXISTS channel_titles (
                            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                            channel TEXT UNIQUE NOT NULL, seen_ms INTEGER NOT NULL,
                            payload TEXT NOT NULL, pending INTEGER NOT NULL DEFAULT 1
                        )
                    """)
                    db.execute("""
                        CREATE INDEX IF NOT EXISTS title_outbox ON channel_titles(sequence)
                        WHERE pending = 1
                    """)
                db.execute("""
                    CREATE TABLE IF NOT EXISTS cursors (
                        channel TEXT PRIMARY KEY, last_id TEXT NOT NULL
                    )
                """)
                db.execute("""
                    CREATE TABLE IF NOT EXISTS backfill (
                        channel TEXT PRIMARY KEY, before_id TEXT NOT NULL
                    )
                """)
                db.execute("""
                    CREATE TABLE IF NOT EXISTS sweeps (
                        channel TEXT PRIMARY KEY, next_high TEXT NOT NULL
                    )
                """)
                db.execute("""
                    CREATE TABLE IF NOT EXISTS messages (
                        sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                        channel TEXT NOT NULL,
                        message TEXT NOT NULL,
                        payload TEXT NOT NULL,
                        pending INTEGER NOT NULL DEFAULT 1,
                        deleted INTEGER NOT NULL,
                        UNIQUE (channel, message)
                    )
                """)
                if "deleted" not in {col[1] for col in db.execute("PRAGMA table_info(messages)")}:
                    # Older spools kept whole acknowledged records. Compact
                    # them atomically without changing any delivery tokens.
                    db.execute("ALTER TABLE messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0")
                    db.execute("""
                        UPDATE messages SET deleted = json_extract(payload, '$.deleted'),
                            payload = CASE WHEN pending THEN payload ELSE compact(payload) END
                    """)
                db.execute("""
                    CREATE TABLE IF NOT EXISTS claim (
                        id INTEGER PRIMARY KEY AUTOINCREMENT, channel TEXT NOT NULL,
                        title INTEGER NOT NULL, manifest BLOB NOT NULL,
                        held INTEGER NOT NULL DEFAULT 0
                    )
                """)
                db.execute("CREATE INDEX IF NOT EXISTS ingress ON claim(held, id)")
                # Title and message sequences are separate positive spaces.
                # Negative tokens name titles; only messages can be erased.
                db.execute("""
                    CREATE TABLE IF NOT EXISTS claim_slot (
                        claim INTEGER NOT NULL, slot INTEGER NOT NULL, token INTEGER UNIQUE NOT NULL,
                        message TEXT, part BLOB, PRIMARY KEY(claim, slot)
                    )
                """)
                # 0 for foreground, 1 for backfill, NULL once held. Keep
                # the entire retained export out of the ready-page scans.
                if "queue" not in {col[1] for col in db.execute("PRAGMA table_info(messages)")}:
                    db.execute("ALTER TABLE messages ADD COLUMN queue INTEGER DEFAULT 0")
                    db.execute("""
                        UPDATE messages SET queue = NULL WHERE pending = 1
                        AND sequence IN (SELECT s.token FROM claim_slot AS s
                                         JOIN claim AS c ON s.claim = c.id WHERE c.held = 1)
                    """)
                db.execute("""
                    CREATE INDEX IF NOT EXISTS ready_channel ON messages(queue, sequence)
                    WHERE pending = 1 AND queue IS NOT NULL
                """)
                db.execute("""
                    CREATE INDEX IF NOT EXISTS ready_page ON messages(queue, channel, sequence)
                    WHERE pending = 1 AND queue IS NOT NULL
                """)
                # Wait only for local suppression during ingestion; during
                # confirmation the delete must have its own stored receipt.
                db.execute("""
                    CREATE TEMP VIEW blocked AS
                    SELECT s.claim FROM claim_slot AS s JOIN claim AS c ON c.id = s.claim
                    JOIN messages AS m ON m.channel = c.channel AND m.message = s.message
                    WHERE s.part IS NULL AND m.pending = 1 AND (c.held OR NOT EXISTS (
                        SELECT 1 FROM claim_slot AS d JOIN claim AS t ON d.claim = t.id
                        WHERE d.token = m.sequence AND t.held
                    ))
                """)
                db.execute("""
                    CREATE INDEX IF NOT EXISTS outbox ON messages(sequence)
                    WHERE pending = 1
                """)
                db.execute("""
                    CREATE INDEX IF NOT EXISTS delivery ON messages(channel, length(message), message)
                    WHERE pending = 1
                """)
                db.execute("""
                    CREATE INDEX IF NOT EXISTS live ON messages(channel, length(message), message)
                    WHERE deleted = 0
                """)
        except BaseException:
            db.close()
            raise

    def identify(self, application: str):
        """Bind this collector's authenticated Gateway application."""
        self._application = _id(application)

    def cursor(self, channel: str) -> str:
        row = self._db.execute(
            "SELECT last_id FROM cursors WHERE channel = ?", (_id(channel),)
        ).fetchone()
        return row[0] if row else "0"

    def watermark(self) -> int:
        """All subsequent inserts and revisions get strictly higher sequences."""
        return self._db.execute("SELECT coalesce(max(sequence), 0) FROM messages").fetchone()[0]

    def before(self, channel: str) -> str | None:
        """None starts at the newest page. Zero means the walk finished."""
        row = self._db.execute(
            "SELECT before_id FROM backfill WHERE channel = ?", (_id(channel),)
        ).fetchone()
        return _bound(row[0]) if row else None

    def sweep_high(self, channel: str) -> int:
        """Inclusive upper bound of the next descending reconciliation batch."""
        row = self._db.execute(
            "SELECT next_high FROM sweeps WHERE channel = ?", (_id(channel),)
        ).fetchone()
        return int(_id(row[0])) if row else _MAX_ID

    def known_page(self, channel: str, low: int | str, high: int | str,
                   limit: int) -> list[tuple[str, int]]:
        """Newest live IDs and revisions in an inclusive numeric interval."""
        _id(channel)
        _number(limit)
        low, high = _bound(low), _bound(high)
        # A tuple comparison on (length(message), message) can scan the whole
        # channel on each page. Seek within each decimal width in the live
        # index, including for snowflakes above SQLite's signed integer range.
        rows = []
        for width in range(len(high), len(low) - 1, -1):
            rows.extend(self._db.execute("""
                SELECT message, sequence FROM messages WHERE channel = ? AND deleted = 0
                    AND length(message) = ? AND message BETWEEN ? AND ?
                ORDER BY message DESC LIMIT ?
            """, (channel, width, low if width == len(low) else "",
                  high if width == len(high) else "9" * width, limit - len(rows))))
            if len(rows) == limit:
                break
        return rows

    def _store(self, channel, message_id, raw, through=None, *, backlog=False):
        key = {"guild_id": self._guild, "channel_id": channel, "message_id": message_id}
        if raw is not None:
            if (_id(raw.get("guild_id", self._guild)) != self._guild
                    or _id(raw.get("channel_id", channel)) != channel):
                raise ValueError("Message belongs to another source")
            if webhook_echo(raw, self._application):
                # Skip the payload, not its position in the REST page.
                return True
        payload, pending, sequence = self._db.execute(
            "SELECT payload, pending, sequence FROM messages WHERE channel = ? AND message = ?",
            (channel, message_id),
        ).fetchone() or (None, False, None)
        # A newer local observation wins over an outstanding REST read,
        # even for metadata updates with identical Discord edit times.
        if through is not None:
            if sequence is None and raw is None:
                return True  # Never infer a deletion of an unknown message.
            if sequence is not None and sequence > through:
                return True
        previous = json.loads(payload) if payload is not None else {}
        if previous.get("deleted"):
            return True
        row = ({**key, "deleted": True} if raw is None
               else _normalize(key, raw, previous, pending))
        if row is None:
            return False
        if row != previous:
            if (raw is not None and not pending and "row_hash" in previous
                    and _digest(row) == previous["row_hash"]):
                # Older receipts hashed the name and metadata together.
                # Upgrade exact replays without touching the delivery token.
                # A mismatch could be a real change, e.g. an attachment.
                self._db.execute(
                    "UPDATE messages SET payload = ? WHERE sequence = ?",
                    (json.dumps(_receipt(row)), sequence),
                )
                return True
            payload = json.dumps(row)
            if len(payload) + 2 > _PAGE_BYTES:
                raise ValueError("Message exceeds delivery page size")
            # REPLACE allocates a fresh sequence even for an A -> B -> A edit.
            if row["deleted"]:
                self._db.execute("""
                    UPDATE claim_slot SET part = NULL WHERE message = ?
                    AND claim IN (SELECT id FROM claim WHERE channel = ?)
                """, (message_id, channel))
            self._db.execute("""
                INSERT OR REPLACE INTO messages(channel, message, payload, deleted, queue)
                VALUES (?, ?, ?, ?, ?)
            """, (channel, message_id, payload, row["deleted"], backlog))
        return True

    def catch_up(self, channel: str, messages: list[dict], advance: bool = True,
                 through: int | None = None):
        """Commit a REST page. Only contiguous forward pages move the cursor."""
        with _transaction(self._db):
            self._page(channel, messages, through, advance)

    def _page(self, channel, messages, through, advance, *, backlog=False):
        _id(channel)
        page = sorted(_array(messages), key=lambda m: int(_id(_object(m).get("id"))))
        for msg in page:
            if (not self._store(channel, msg["id"], msg, through, backlog=backlog)
                    and not self._unreadable(channel, msg["id"], through)):
                raise ValueError("Incomplete REST message")
        if advance and page and int(page[-1]["id"]) > int(self.cursor(channel)):
            self._db.execute(
                "INSERT OR REPLACE INTO cursors VALUES (?, ?)",
                (channel, page[-1]["id"]),
            )
        return page

    def older(self, channel: str, before: str | None, messages: list[dict], through: int):
        """A partial write must never skip rows on the next descending GET."""
        with _transaction(self._db):
            if self.before(channel) != before or before == "0":
                raise ValueError("Stale Discord backfill")
            page = self._page(channel, messages, through, before is None, backlog=True)
            if before is None and not page:
                return False
            if before is not None and page and int(page[-1]["id"]) >= int(before):
                raise ValueError("Invalid Discord backfill range")
            self._db.execute(
                "INSERT OR REPLACE INTO backfill VALUES (?, ?)",
                (channel, page[0]["id"] if page else "0"),
            )
            return bool(page)

    def ingest(self, channel: str, message: dict, through: int | None = None) -> bool:
        """Return False if the caller must REST-fill this gateway message."""
        with _transaction(self._db):
            return self._store(_id(channel), _id(_object(message).get("id")), message, through)

    def _unreadable(self, channel, message_id, through):
        """Take a message whose full copy cannot be stored. False stops the collector."""
        return False

    def unreadable(self, channel: str, message_id: str, through: int | None = None) -> bool:
        with _transaction(self._db):
            return self._unreadable(_id(channel), _id(message_id), through)

    def delete(self, channel: str, message_ids: list[str]):
        _id(channel)
        with _transaction(self._db):
            for message_id in _array(message_ids):
                self._store(channel, _id(message_id), None)

    def finish_batch(self, channel: str, high: int | None, deleted: list[str], through: int):
        """Checkpoint only after all page and probe writes have committed."""
        _id(channel)
        with _transaction(self._db):
            for message_id in _array(deleted):
                self._store(channel, _id(message_id), None, through)
            if high is None:
                self._db.execute("DELETE FROM sweeps WHERE channel = ?", (channel,))
            else:
                self._db.execute(
                    "INSERT OR REPLACE INTO sweeps VALUES (?, ?)", (channel, _id(str(high)))
                )

    def observe_title(self, channel: str, name: str, observed_ms: int, *, fresh=False) -> bool:
        """Only a serialized, freshly verified local GET may advance logical time.

        The Gateway selects the first title per connection and subsequent
        changes. Already timestamped observations retain their original order.
        """
        if _id(channel) not in self._title_channels:
            raise ValueError("Channel outside configured title scope")
        if type(observed_ms) is not int or not 0 < observed_ms < 2**63:
            raise ValueError("Invalid title observation time")
        if not valid_title(name):
            return False
        with _transaction(self._db):
            old = self._db.execute(
                "SELECT seen_ms, payload, pending FROM channel_titles WHERE channel = ?", (channel,)
            ).fetchone()
            if old and _TitleState(old[2]) is _TitleState.QUARANTINED:
                # Suppress exact replays, but never order a new observation
                # against a timestamp the writer rejected.
                rejected = json.loads(old[1])
                if (observed_ms, name) == (rejected["observed_ms"], rejected["channel_name"]):
                    return False
            elif old and fresh:
                # Persist the smallest correction for clock rollback or two
                # observations in one millisecond, even across process restarts.
                observed_ms = max(observed_ms, old[0] + 1)
                if observed_ms >= 2**63:
                    raise ValueError("Title observation time exhausted")
            elif old:
                previous = json.loads(old[1])["channel_name"]
                if (observed_ms, name) <= (old[0], previous):
                    return False
                if name == previous:
                    # A duplicate external observation only advances the fence.
                    self._db.execute("UPDATE channel_titles SET seen_ms = ? WHERE channel = ?",
                                     (observed_ms, channel))
                    return False
            payload = json.dumps({"guild_id": self._guild, "channel_id": channel,
                                  "observed_ms": observed_ms, "channel_name": name})
            self._db.execute("""
                INSERT OR REPLACE INTO channel_titles(channel, seen_ms, payload) VALUES (?, ?, ?)
            """, (channel, observed_ms, payload))
            return True

    def _pending_title(self, unsigned):
        if self._title_channels:
            for seq, channel, payload in self._db.execute("""
                SELECT sequence, channel, payload FROM channel_titles
                WHERE pending = ? AND (NOT ? OR NOT EXISTS
                    (SELECT 1 FROM claim_slot WHERE token = -sequence))
                ORDER BY sequence
            """, (_TitleState.QUEUED, unsigned)):
                # A restart can narrow the configured scope.
                if channel in self._title_channels:
                    return [_PendingTitle(seq, payload)]
        return []

    def _messages(self, unsigned):
        if unsigned:
            for backlog in (self._prefer_backlog, not self._prefer_backlog):
                page = self._db.execute("""
                    SELECT sequence, payload, queue FROM messages
                    WHERE pending = 1 AND queue = ?
                    AND NOT EXISTS (SELECT 1 FROM claim_slot WHERE token = sequence)
                    AND channel = (
                        SELECT channel FROM messages WHERE pending = 1 AND queue = ?
                        AND NOT EXISTS (SELECT 1 FROM claim_slot WHERE token = sequence)
                        ORDER BY sequence LIMIT 1
                    ) ORDER BY sequence LIMIT ?
                """, (backlog, backlog, _PER_CHANNEL))
                if first := page.fetchone():
                    yield first
                    yield from page
                    return
            return
        yield from self._db.execute("""
            SELECT sequence, payload, queue FROM messages
            WHERE pending = 1 AND channel = (
                SELECT channel FROM messages WHERE pending = 1 ORDER BY sequence LIMIT 1
            ) ORDER BY length(message), message LIMIT ?
        """, (_PER_CHANNEL,))

    def pending(self, *, unsigned=False, most=_PAGE_BYTES) -> list[dict]:
        """Alternate message pages and standalone titles while both are pending."""
        if self._prefer_title and (title := self._pending_title(unsigned)):
            return title
        rows = []
        remaining = most
        for seq, payload, backlog in self._messages(unsigned):
            # json.dumps defaults to ASCII. Two bytes per record pay for the
            # array delimiters and comma-space separators, or a newline.
            remaining -= len(payload) + 2
            if remaining < 0:
                break
            rows.append(_Pending(seq, payload, backlog))
        rows.sort(key=lambda row: int(row["message_id"]))
        return rows if rows or self._prefer_title else self._pending_title(unsigned)

    def _tokens(self, rows, title):
        if not all(isinstance(row, _Pending) for row in _array(rows)):
            raise ValueError("Expected original pending rows")
        if title and len(rows) != 1:
            raise ValueError("Expected a standalone title")
        table = "channel_titles" if title else "messages"
        for row in rows:
            token = -row.sequence if title else row.sequence
            if self._db.execute(f"""
                SELECT 1 FROM {table} WHERE sequence = ? AND payload = ? AND pending = 1
                AND NOT EXISTS (SELECT 1 FROM claim_slot WHERE token = ?)
            """, (row.sequence, json.dumps(row), token)).fetchone():
                yield token

    def stage(self, rows, manifest, parts):
        """Never save a stale signer result after a concurrent deletion."""
        title = any(isinstance(row, _PendingTitle) for row in rows)
        channel = rows[0]["channel_id"]
        with _transaction(self._db):
            tokens = list(self._tokens(rows, title))
            if len(tokens) != len(rows):
                return None
            claim = self._db.execute(
                "INSERT INTO claim(channel, title, manifest) VALUES (?, ?, ?)",
                (channel, title, bytes.fromhex(manifest)),
            ).lastrowid
            self._db.executemany("""
                INSERT INTO claim_slot(claim, slot, token, message, part) VALUES (?, ?, ?, ?, ?)
            """, ((claim, slot, tokens[slot],
                   row.get("message_id") if part is not None else None,
                   bytes.fromhex(part) if part is not None else None)
                   for slot, (row, part) in enumerate(zip(rows, parts, strict=True))))
        if not title:
            self._prefer_backlog = not rows[0].backlog
        self._prefer_title = not title and bool(self._title_channels)
        return claim

    def claims(self, limit, *, held=False):
        """Redacted pages follow their deletes in each custody pass."""
        result = []
        for claim, channel, title in self._db.execute("""
            SELECT id, channel, title FROM claim WHERE held = ?
            AND NOT EXISTS (SELECT 1 FROM blocked WHERE blocked.claim = claim.id)
            ORDER BY id
        """, (held,)):
            if not title or channel in self._title_channels:
                result.append(claim)
                if len(result) == limit:
                    break
        return result

    def hold(self, claim):
        """Only defer resubmission. Keep every byte and original token."""
        with _transaction(self._db):
            self._db.execute("UPDATE claim SET held = 1 WHERE id = ?", (claim,))
            self._db.execute("""
                UPDATE messages SET queue = NULL
                WHERE sequence IN (SELECT token FROM claim_slot WHERE claim = ?)
            """, (claim,))

    def waiting(self):
        return self._db.execute("SELECT count(*) FROM claim WHERE held = 1").fetchone()[0]

    def signed(self, claim, *, prepare=False):
        if not prepare and self._db.execute(
                "SELECT 1 FROM blocked WHERE claim = ?", (claim,)).fetchone():
            return None
        manifest, = self._db.execute("SELECT manifest FROM claim WHERE id = ?", (claim,)).fetchone()
        parts = []
        for part, in self._db.execute("""
            SELECT CASE WHEN NOT ? THEN part END FROM claim_slot
            WHERE claim = ? ORDER BY slot
        """, (prepare, claim)):
            parts.append(part.hex() if part is not None else None)
        return {"manifest": manifest.hex(), "parts": parts}

    def is_title(self, claim):
        return self._db.execute("SELECT title FROM claim WHERE id = ?", (claim,)).fetchone() == (1,)

    def _remove(self, claim):
        self._db.execute("DELETE FROM claim_slot WHERE claim = ?", (claim,))
        self._db.execute("DELETE FROM claim WHERE id = ?", (claim,))

    def unstage(self, claim):
        """Only for pre-admission size refusal. Superseded rows stay superseded."""
        with _transaction(self._db):
            count, = self._db.execute("""
                SELECT count(*) FROM claim_slot AS s JOIN claim AS c ON c.id = s.claim
                WHERE s.claim = ? AND c.held = 0
            """, (claim,)).fetchone()
            if count < 2:
                raise ValueError("Expected an unheld multi-record claim")
            rows = [_Pending(seq, payload) for seq, payload in self._db.execute("""
                SELECT sequence, payload FROM messages JOIN claim_slot ON sequence = token
                WHERE claim = ? AND pending = 1 ORDER BY slot
            """, (claim,))]
            self._remove(claim)
            return rows if len(rows) == count else []

    def finish(self, claim, result):
        """Match the immutable original tokens, even after replacement."""
        with _transaction(self._db):
            tokens = [token for token, in self._db.execute(
                "SELECT token FROM claim_slot WHERE claim = ?", (claim,))]
            self._settle(tokens, result)
            self._remove(claim)

    def _settle(self, tokens, result):
        if not tokens or result not in (b"stored", b"future_title"):
            raise ValueError("Invalid claim receipt")
        if len(tokens) == 1 and tokens[0] < 0:
            state = _TitleState.QUARANTINED if result == b"future_title" else _TitleState.STORED
            updated = self._db.execute("""
                UPDATE channel_titles SET pending = ? WHERE pending = 1 AND sequence = ?
            """, (state, -tokens[0]))
            if state == _TitleState.QUARANTINED and updated.rowcount:
                _warn_title()
        elif result == b"stored" and min(tokens) > 0:
            self._db.executemany("""
                UPDATE messages SET pending = 0, payload = compact(payload)
                WHERE pending = 1 AND sequence = ?
            """, ((token,) for token in tokens))
        else:
            raise ValueError("Expected one standalone title")

    def refuse_future_title(self, rows: list[dict]) -> bool:
        """Handle only a standalone title, even if superseded during delivery."""
        if len(rows) != 1 or not isinstance(rows[0], _PendingTitle):
            return False
        self._ack(rows, b"future_title")
        return True

    def ack(self, rows: list[dict]):
        """A retry or a stale acknowledgment cannot clear a later revision."""
        self._ack(rows, b"stored")

    def _ack(self, rows, result):
        title = any(isinstance(row, _PendingTitle) for row in rows)
        with _transaction(self._db):
            tokens = list(self._tokens(rows, title))
            if tokens:
                self._settle(tokens, result)
        self._prefer_title = not title and bool(self._title_channels)

    def close(self):
        self._db.close()


def _warn_title():
    logging.getLogger(__name__).warning(
        "Quarantined a future Discord channel title; check collector and writer clocks. "
        "Message sync continues.")
