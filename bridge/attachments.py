"""Save original Discord attachments beside the earlier grabs.

Only the local spool has unfinished lists. A file and then its dated list
become visible by hard link: even on NFS an existing name cannot be replaced.
All work with the files disk and the HTTP response runs off the event loops.
"""

from contextlib import closing, contextmanager, ExitStack
from datetime import datetime, timedelta, timezone
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import stat
from urllib.parse import urlsplit

if __package__:
    from .channels import discord_id
    from .rights import USER_AGENT
else:
    from channels import discord_id
    from rights import USER_AGENT


LIMIT = 512 << 20
LARGE = "too large: over 512 MiB"
GONE = "it is gone on Discord"
REFUSED = "Discord refused access"
UNSAFE = "Discord gave no safe attachment address"
HOST = "cdn.discordapp.com"
PARTS = ".lalia-part"
_DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
_NEW = os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW
_DATE = "%Y-%m-%dT%H%M%SZ"


class Later(Exception):
    """No complete answer. Leave the attachment wanted."""

    def __init__(self, seconds=0):
        self.seconds = seconds


class Unavailable(Exception):
    """A reason safe to tell, once a fresh link has been tried."""


def target(channel, file, url):
    """Only an original attachment of this channel and ID. No proxy or redirect."""
    if isinstance(url, str) and url.isascii() and all(" " < c < "\x7f" for c in url):
        try:
            parts = urlsplit(url)
        except ValueError:
            pass
        else:
            prefix = f"/attachments/{discord_id(channel)}/{discord_id(file)}/"
            if (parts.scheme == "https" and parts.netloc == HOST and not parts.fragment
                    and parts.path.startswith(prefix)
                    and re.fullmatch(r"[^/\\]+", parts.path[len(prefix):])
                    and parts.path[len(prefix):] not in (".", "..")):
                return parts.path + ("?" + parts.query if parts.query else "")
    raise Unavailable(UNSAFE)


def download(out, path, connection=http.client.HTTPSConnection):
    """The CDN can return a whole picture re-encoded to another size. Only its
    HTTP framing says whether it all came. Filesystem errors go to the caller."""
    digest, size = hashlib.sha256(), 0
    with closing(connection(HOST, timeout=20)) as client:
        try:
            client.request("GET", path, headers={"User-Agent": USER_AGENT})
            response = client.getresponse()
        except (OSError, http.client.HTTPException):
            raise Later from None
        with response:
            if response.status in (403, 404):
                raise Unavailable(REFUSED if response.status == 403 else GONE)
            if 300 <= response.status < 400:
                raise Unavailable(UNSAFE)
            if response.status == 429:
                retry = response.getheader("Retry-After", "")
                if re.fullmatch(r"[0-9]{1,5}(\.[0-9]+)?", retry):
                    raise Later(float(retry))
                raise Later
            if response.status != 200:
                raise Later
            length = response.getheader("Content-Length")
            if length is not None:
                if not re.fullmatch("[0-9]{1,20}", length):
                    raise Later
                length = int(length)
                if length > LIMIT:
                    raise Unavailable(LARGE)
            while True:
                try:
                    data = response.read(min(1 << 20, LIMIT + 1 - size))
                except (OSError, http.client.HTTPException):
                    raise Later from None
                if not data:
                    break
                size += len(data)
                if size > LIMIT:
                    raise Unavailable(LARGE)
                out.write(data)
                digest.update(data)
            if length is not None and size != length:
                raise Later
    return size, digest.hexdigest()


def _name(name):
    clean = re.sub(r"[^\w. -]", "_", name).strip(" .")
    return clean.encode()[:140].decode(errors="ignore").rstrip(" .") or "file"


def entry(channel, message, attachment):
    channel, message, file = map(discord_id, (channel, message, attachment["id"]))
    name = attachment["filename"]
    base = f"{message}-{file}-lalia-{secrets.token_hex(12)}-{_name(name)}"
    return dict(channel_id=channel, message_id=message, attachment_id=file,
                path=f"files/{channel}/{base}", name=name, listed_size=attachment["size"],
                content_type=attachment.get("content_type"), status="failed")


def original(copy, channel, message, file):
    """A new grab by this bridge has already tried the original."""
    return copy.path is not None and copy.path.startswith(f"files/{channel}/{message}-{file}-lalia-")


def _encode(lines):
    return b"".join(json.dumps(line).encode() + b"\n" for line in lines)


def _sync(out):
    out.flush()
    os.fsync(out.fileno())


def _subdir(parent, name):
    try:
        os.mkdir(name, 0o700, dir_fd=parent)
    except FileExistsError:
        pass
    else:
        os.fsync(parent)
    return os.open(name, _DIR, dir_fd=parent)


@contextmanager
def _opened(folder, marker, channel):
    """Pin the directory which held a dated list. Never create a tree on
    the bare mount point or follow a link to another folder."""
    with ExitStack() as stack:
        def hold(fd):
            stack.callback(os.close, fd)
            return fd

        root = hold(os.open(folder, _DIR))
        if not stat.S_ISREG(os.stat(marker, dir_fd=root, follow_symlinks=False).st_mode):
            raise OSError
        parts = hold(_subdir(root, PARTS))
        info = os.fstat(parts)
        if stat.S_IMODE(info.st_mode) & 0o077 or info.st_uid != os.geteuid():
            raise PermissionError
        files = hold(_subdir(root, "files"))
        dest = hold(_subdir(files, discord_id(channel)))
        yield root, parts, dest


def _matches(directory, name, line):
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
    except FileNotFoundError:
        return False
    with os.fdopen(fd, "rb") as data:
        info = os.fstat(fd)
        return (stat.S_ISREG(info.st_mode) and info.st_size == line["bytes"]
                and hashlib.file_digest(data, "sha256").hexdigest() == line["sha256"])


def _remove(parts, name):
    try:
        os.unlink(name, dir_fd=parts)
    except FileNotFoundError:
        pass


def _publish(parts, private, dest, final):
    try:
        os.link(private, final, src_dir_fd=parts, dst_dir_fd=dest, follow_symlinks=False)
    except FileExistsError:
        # NFS can repeat LINK after losing the first reply. If these are
        # already two names of the same inode, the first request succeeded.
        if not os.path.samestat(os.stat(private, dir_fd=parts, follow_symlinks=False),
                                os.stat(final, dir_fd=dest, follow_symlinks=False)):
            raise
    os.fsync(dest)
    _remove(parts, private)
    os.fsync(parts)


class Batch:
    """One message, including a stop between any two links. The spool holds
    ordinary manifest lines, with the generated basename also naming the part."""

    def __init__(self, spool, folder, marker, channel, message):
        self.disk = folder, marker, discord_id(channel)
        self.message = discord_id(message)
        self.pending = spool / f"attachments-{channel}-{message}.jsonl"
        self.lines = {}

    def record(self):
        # Local to the private spool. Only this unfinished list can be replaced.
        if self.lines:
            part = self.pending.with_suffix(".part")
            with os.fdopen(os.open(part, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW,
                                   0o600), "wb") as out:
                out.write(_encode(self.lines.values()))
                _sync(out)
            os.replace(part, self.pending)
        else:
            self.pending.unlink(missing_ok=True)
        directory = os.open(self.pending.parent, _DIR)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)

    def resume(self, wanted):
        """Finish a verified part or a file already linked. Drop only private
        names from this spool; a final name stays even if its message went."""
        self.lines.clear()
        try:
            lines = self.pending.read_bytes().splitlines()
        except FileNotFoundError:
            return
        channel = self.disk[2]
        with _opened(*self.disk) as (_, parts, dest):
            for raw in lines:
                line = json.loads(raw)
                file = discord_id(line["attachment_id"])
                name = Path(line["path"]).name
                if (line["path"] != f"files/{channel}/{name}"
                        or not name.startswith(f"{self.message}-{file}-lalia-")):
                    raise OSError
                _remove(parts, f"list-{name}")
                if (file in wanted and line["status"] == "saved"
                        and (_matches(dest, name, line) or _matches(parts, name, line))):
                    self.lines[file] = line
                else:
                    _remove(parts, name)
        self.record()

    def take(self, attachment, connection=http.client.HTTPSConnection):
        file = attachment["id"]
        if attachment["size"] > LIMIT:
            raise Unavailable(LARGE)
        path = target(self.disk[2], file, attachment.get("url"))
        line = entry(self.disk[2], self.message, attachment)
        name = Path(line["path"]).name
        with _opened(*self.disk) as (_, parts, _):
            self.lines[file] = line
            self.record()
            fd = os.open(name, _NEW, 0o600, dir_fd=parts)
            try:
                with os.fdopen(fd, "wb") as out:
                    size, sha = download(out, path, connection)
                    _sync(out)
                os.fsync(parts)
            except (Unavailable, Later, OSError):
                _remove(parts, name)
                del self.lines[file]
                self.record()
                raise
            line.update(status="saved", bytes=size, sha256=sha, size_matches=size == line["listed_size"])
            self.record()

    def publish(self, latest):
        """A fresh dated list, after all its files. Never use replace or
        rename on the files disk. A conflicting list gets the next second."""
        when = datetime.now(timezone.utc).replace(microsecond=0)
        if when.strftime(_DATE) <= latest:
            try:
                kind = _DATE if "T" in latest else "%Y-%m-%d"
                when = datetime.strptime(latest, kind).replace(tzinfo=timezone.utc) + timedelta(seconds=1)
            except (ValueError, OverflowError):
                raise OSError("invalid archive date") from None
        with _opened(*self.disk) as (root, parts, dest):
            for line in self.lines.values():
                name = Path(line["path"]).name
                try:
                    _publish(parts, name, dest, name)
                except (FileExistsError, FileNotFoundError):
                    if not _matches(dest, name, line):
                        raise
                    os.fsync(dest)
                    _remove(parts, name)
            private = f"list-{name}"
            fd = os.open(private, _NEW, 0o600, dir_fd=parts)
            try:
                with os.fdopen(fd, "wb") as out:
                    out.write(_encode(self.lines.values()))
                    _sync(out)
                while True:
                    stamp = when.strftime(_DATE)
                    try:
                        _publish(parts, private, root, f"manifest-{stamp}.jsonl")
                        return stamp
                    except FileExistsError:
                        when += timedelta(seconds=1)
            finally:
                _remove(parts, private)
