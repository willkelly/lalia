"""Offline moves of the incoming Discord bridge. See doc/design/bridge-move.md."""

from contextlib import contextmanager, nullcontext
import fcntl
import io
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import termios

if __package__:
    from .files import SavedFiles
else:
    from files import SavedFiles


WARNING = "Unpack this once. Two bridges with the same key damage each other."
QUESTION = "Was the file unpacked anywhere? Then stop: pack it there instead."
ANSWER = "I never unpacked it"
KEY = "bridge/identity.cbor"
PARKED = "bridge/identity.parked"
STAGED = "bridge/key.part"
STORE = "bridge/lalia.sqlite3"
INDEX = STORE + "-files"
SPOOL = "spool/spool.sqlite3"
MARK = "This folder was made by discord-bridge.sh. It has the key of the bridge: keep it."
MANAGED = "managed"
PACK = "bridge.pack"
REQUIRED = {KEY, STORE, SPOOL, "server", "token", "joined"}
NAMES = REQUIRED | {"saved", "files", "mounts"} | {
    db + ending for db in (STORE, SPOOL) for ending in ("-wal", "-shm", "-journal")}
LIMIT = 1024 * 1024
TAG = 16


def check(ok):
    if not ok:
        raise ValueError("Wrong code, incomplete pack or changed bridge folder.")


class Terminal:
    """Do not fall back to stdin or stderr: either could be redirected."""

    def __init__(self, tty):
        self.tty = tty

    def warn(self, text):
        print(text, file=self.tty, flush=True)

    def show_once(self, code):
        self.warn(f"Keep this code separate from the pack. Type it back now:\n{code}")

    def ask_hidden(self):
        old = termios.tcgetattr(self.tty)
        hidden = old.copy()
        hidden[3] &= ~termios.ECHO
        termios.tcsetattr(self.tty, termios.TCSAFLUSH, hidden)
        try:
            self.warn("Code (not shown):")
            return self.tty.readline().strip()
        finally:
            termios.tcsetattr(self.tty, termios.TCSAFLUSH, old)
            self.warn("")

    def answer(self, question, answer=ANSWER):
        self.warn(f'{question}\nTo continue, type "{answer}".')
        return self.tty.readline().strip()


def sync(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def private(name, flags):
    return os.open(name, flags | os.O_NOFOLLOW, 0o600)


@contextmanager
def lock(path):
    flags = os.O_RDONLY | os.O_DIRECTORY if path.is_dir() else os.O_WRONLY | os.O_CREAT | os.O_APPEND
    held = private(path, flags)
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(held)


@contextmanager
def write(path):
    with open(path, "xb", opener=private) as out:
        yield out
        out.flush()
        os.fsync(out.fileno())


def digest(path):
    check(stat.S_ISREG(path.lstat().st_mode))
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def mounts(home, *, record=False, files=None):
    """Keep the immutable history and the newest dated list at the time of packing."""
    receipt = home / "mounts"
    known = json.loads(receipt.read_bytes()) if receipt.exists() else {}
    for name in ("saved", "files"):
        setting = home / name
        replacement = name == "files" and files is not None
        if not replacement and not setting.exists():
            check(name not in known)
            continue
        path = files.resolve() if replacement else Path(setting.read_text().strip())
        try:
            check(path.is_absolute())
            if name == "saved":
                if name in known or record:
                    found = [str(path), digest(path)]
                else:
                    check(path.is_file())
                    continue
            else:
                lists = dict(SavedFiles(path).lists())
                check(lists and os.access(path, os.R_OK | os.W_OK | os.X_OK))
                stamp = known[name][0] if name in known else max(lists)
                check(stamp in lists)
                found = [stamp, digest(lists[stamp])]
            check(known.setdefault(name, found) == found)
            if record and name == "files" and max(lists) != stamp:
                latest = max(lists)
                known[name] = [latest, digest(lists[latest])]
        except (OSError, ValueError):
            what = "saved history" if name == "saved" else "writable files folder"
            raise ValueError(f"The {what} is not at {path}. Put it back or mount its disk, "
                             "then start again. Nothing is lost.") from None
    if record and known:
        part = home / "mounts.new"
        part.unlink(missing_ok=True)
        with write(part) as out:
            out.write(json.dumps(known).encode())
        part.replace(receipt)
        sync(home)


def allowed(name, directory=False):
    if not directory and (name in NAMES or re.fullmatch(r"spool/attachments-[0-9]+-[0-9]+\.(jsonl|part)", name)):
        return True
    if name == INDEX:
        return directory
    if not name.startswith(INDEX + "/"):
        return False
    parts = name[len(INDEX) + 1:].split("/")
    if parts == ["blobs.db"]:
        return not directory
    if parts[0] not in ("checks", "data", "temp") or (len(parts) == 1 and not directory):
        return False
    return all(p not in (".", "..") and re.fullmatch(r"[a-zA-Z0-9_.-]{1,255}", p) for p in parts)


def inventory(home, identity=KEY):
    kept = {}

    def refuse(name, why):
        raise ValueError(f"Cannot pack {name!r}: {why}.")

    def visit(folder):
        for path in sorted(folder.iterdir()):
            name = str(path.relative_to(home))
            info = path.lstat()
            if stat.S_ISLNK(info.st_mode):
                refuse(name, "a symbolic link")
            if name in ("bridge", "spool", "service", "person", "python"):
                # The other two trial devices stay outside the pack.
                if not stat.S_ISDIR(info.st_mode):
                    refuse(name, "expected a folder")
                if name in ("bridge", "spool"):
                    visit(path)
                continue
            if stat.S_ISDIR(info.st_mode):
                if not allowed(name, directory=True):
                    refuse(name, "an unknown folder")
                kept[name] = [None, None]
                visit(path)
                continue
            if not stat.S_ISREG(info.st_mode):
                refuse(name, "not a regular file")
            if info.st_nlink != 1:
                refuse(name, "a file with more than one hard link")
            if name in ("running", STORE + ".writer", "mark", MANAGED, PACK, PACK + ".part", "closed"):
                continue
            if name == identity:
                name = KEY
            elif name == KEY:
                raise ValueError("Unexpected active identity")
            if not allowed(name):
                refuse(name, "an unknown file")
            with path.open("rb") as stream:
                kept[name] = [info.st_size, file_digest(stream, "sha256").hexdigest()]

    visit(home)
    for missing in sorted(REQUIRED - kept.keys()):
        refuse(missing, "a required file is missing")
    return kept


def header(kept):
    return json.dumps([[name, *v] for name, v in sorted(kept.items())]).encode()


@contextmanager
def cipher(binary, operation, code):
    """Use the in-tree ring dependency. Only private pipes carry plaintext."""
    check(len(code) == 32)
    with subprocess.Popen([binary, "pack-pipe", operation], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        child.stdin.write(code)

        def exchange(data):
            child.stdin.write(len(data).to_bytes(4) + data)
            child.stdin.flush()
            size = len(data) + (TAG if operation == "seal" else -TAG)
            answer = child.stdout.read(size + 1)
            check(len(answer) == size + 1 and answer.endswith(b"."))
            return answer[:-1]

        yield exchange


def chunk(stream, seal, data):
    check(len(data) <= LIMIT)
    sealed = seal(data)
    stream.write(len(sealed).to_bytes(4) + sealed)


def write_header(stream, seal, manifest):
    # Ordinary inventories keep their single JSON chunk. A leading '+' marks
    # another full piece before the final chunk, never an empty end record.
    start = 0
    while len(manifest) - start > LIMIT:
        end = start + LIMIT - 1
        chunk(stream, seal, b"+" + manifest[start:end])
        start = end
    chunk(stream, seal, manifest[start:])


def read(binary, stream, code, *, partial=False, target=None, step=None):
    with cipher(binary, "open", code) as decrypt:
        def next_chunk():
            size = int.from_bytes(stream.read(4))
            check(TAG <= size <= LIMIT + TAG)
            sealed = stream.read(size)
            check(len(sealed) == size)
            return decrypt(sealed)

        manifest = bytearray()
        piece = next_chunk()
        while piece.startswith(b"+"):
            check(len(piece) == LIMIT)
            manifest.extend(piece[1:])
            piece = next_chunk()
        check(piece)
        manifest.extend(piece)
        rows = json.loads(manifest)
        check(isinstance(rows, list))
        kept = {}
        for row in rows:
            check(isinstance(row, list) and len(row) == 3)
            name, size, digest = row
            check(isinstance(name, str) and allowed(name, directory=size is None) and name not in kept)
            if name.startswith(INDEX + "/"):
                check(kept.get(name.rpartition("/")[0]) == [None, None])
            kept[name] = [size, digest]
            if size is None:
                check(digest is None)
                if target:
                    (target / name).mkdir(mode=0o700)
                    step("restored " + name)
                continue
            check(type(size) is int and size >= 0)
            actual = sha256()
            path = STAGED if name == KEY else name
            with write(target / path) if target else nullcontext() as out:
                left = size
                while left:
                    data = next_chunk()
                    check(0 < len(data) <= left)
                    actual.update(data)
                    if out:
                        out.write(data)
                    left -= len(data)
                check(actual.hexdigest() == digest)
            if target:
                step("restored " + name)
        check(REQUIRED <= kept.keys())
        if target:
            for name in reversed(kept):
                if kept[name][0] is None:
                    sync(target / name)
                    step("flushed " + name)
        if not partial:
            check(next_chunk() == b"")
        check(stream.read(1) == b"")
        return kept


class Installation:
    def __init__(self, home, binary):
        info = home.lstat()
        if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid()
                or stat.S_IMODE(info.st_mode) != 0o700):
            raise ValueError(f"Use a private directory owned by you (mode 0700): {home}")
        self.home = home
        self.binary = binary
        self.pack = home / PACK
        self.part = home / (PACK + ".part")
        self.receipt = home / "closed"

    def marker(self):
        managed = self.home / MANAGED
        mark = self.home / "mark"
        check(not (managed.exists() and mark.exists()))
        path = managed if managed.exists() else mark
        check(stat.S_ISREG(path.lstat().st_mode) and path.read_text().strip() == MARK)
        return path

    def ready(self, files=None):
        self.active()
        self.marker()
        check((self.home / "joined").is_file())
        mounts(self.home, files=files)

    def active(self):
        if (self.home / PARKED).exists() or not (self.home / KEY).is_file():
            raise ValueError("This bridge has moved or has not been unpacked.")

    @contextmanager
    def start(self):
        with lock(self.home):
            self.active()
            yield self.home

    def take_back(self, terminal):
        with lock(self.home), lock(self.home / (STORE + ".writer")):
            check(self.marker().name == MANAGED)
            kept = inventory(self.home, PARKED)
            check(self.receipt.read_bytes() == sha256(header(kept)).digest())
            mounts(self.home)
            if terminal.answer(QUESTION) != ANSWER:
                raise ValueError("Stay stopped.")
            self.discard()
            (self.home / PARKED).rename(self.home / KEY)
            sync(self.home / "bridge")

    def discard(self):
        self.part.unlink(missing_ok=True)
        self.pack.unlink(missing_ok=True)
        sync(self.home)

    def forget(self):
        with lock(self.home), lock(self.home / (STORE + ".writer")):
            check(self.marker().name == MANAGED)
            check(not (self.home / KEY).exists())
            (self.home / PARKED).unlink()
            sync(self.home / "bridge")
            self.discard()

    def send(self, terminal, step=lambda _: None):
        terminal.warn(WARNING)
        with self.start(), lock(self.home / (STORE + ".writer")):
            check(not self.pack.exists())
            code = secrets.token_bytes(32)
            terminal.show_once(code.hex())
            check(terminal.ask_hidden() == code.hex())
            step("confirmed")
            marker = self.marker()
            kept = inventory(self.home)
            mounts(self.home, record=True)
            record = self.home / "mounts"
            if record.exists():
                kept["mounts"] = [record.stat().st_size, digest(record)]
            manifest = header(kept)
            self.part.unlink(missing_ok=True)
            self.receipt.unlink(missing_ok=True)
            with write(self.receipt) as out:
                out.write(sha256(manifest).digest())
            with cipher(self.binary, "seal", code) as seal:
                with write(self.part) as out:
                    write_header(out, seal, manifest)
                    step("header")
                    for name in sorted(kept):
                        if kept[name][0] is None:
                            continue
                        with (self.home / name).open("rb") as stream:
                            while data := stream.read(LIMIT):
                                chunk(out, seal, data)
                        step("packed " + name)
                sync(self.home)
                step("flushed")
                with self.part.open("rb") as stream:
                    check(read(self.binary, stream, code, partial=True) == kept == inventory(self.home))
                step("verified")
                # Until the copy is verified the old program can still start.
                check(marker == self.marker())
                if marker.name == "mark":
                    marker.rename(self.home / MANAGED)
                    sync(self.home)
                step("adopted")
                (self.home / KEY).chmod(0o600)
                (self.home / KEY).rename(self.home / PARKED)
                sync(self.home / "bridge")
                step("retired")
                with self.part.open("ab") as out:
                    chunk(out, seal, b"")
                    out.flush()
                    os.fsync(out.fileno())
                step("finished")
            self.part.rename(self.pack)
            sync(self.home)
            step("published")

    def receive(self, pack, terminal, step=lambda _: None):
        terminal.warn(WARNING)
        with lock(self.home), pack.open("rb") as stream:
            if any(self.home.iterdir()):
                raise FileExistsError("Choose an empty folder.")
            code = bytes.fromhex(terminal.ask_hidden())
            kept = read(self.binary, stream, code)
            step("checked")
            stream.seek(0)
            for name in ("bridge", "spool"):
                (self.home / name).mkdir(mode=0o700)
            step("folders")
            check(read(self.binary, stream, code, target=self.home, step=step) == kept)
            check(inventory(self.home, STAGED) == kept)
            with write(self.home / MANAGED) as out:
                out.write((MARK + "\n").encode())
            for directory in ("spool", "bridge", "."):
                sync(self.home / directory)
            sync(self.home.parent)
            step("ready")
            (self.home / STAGED).rename(self.home / KEY)
            sync(self.home / "bridge")
            step("installed")


def command(binary, home, args):
    bridge = Installation(home, binary)
    if any((home / name).exists() for name in ("person", "service")):
        raise ValueError("This folder has a throw-away network, so it is not used.")
    match args:
        case ["run"]:
            import mirror
            with bridge.start():
                bridge.ready()
                mirror.main(["run", binary, str(home)])
        case ["check-start"] | ["check-start", _]:
            # discord-bridge.sh holds this same directory through exec.
            check(os.path.samestat(os.fstat(9), home.stat()))
            fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
            bridge.ready(Path(args[1]) if len(args) == 2 else None)
        case ["pack"] | ["take-back"] | ["forget"] | ["unpack", _]:
            with io.TextIOWrapper(io.FileIO("/dev/tty", "r+"), encoding="utf-8") as tty:
                terminal = Terminal(tty)
                if args[0] == "pack":
                    bridge.send(terminal)
                    terminal.warn(f"Retired here. Copy {bridge.pack} privately.")
                elif args[0] == "unpack":
                    bridge.receive(Path(args[1]), terminal)
                    terminal.warn("Installed. Check the mounts before starting.")
                elif args[0] == "take-back":
                    bridge.take_back(terminal)
                    terminal.warn("Active here again. Discard all copies of the pack.")
                elif terminal.answer("Has the new bridge been checked?", "forget") == "forget":
                    bridge.forget()
                else:
                    raise ValueError("The parked key was kept.")
        case _:
            raise ValueError("Use run, pack, unpack FILE, take-back or forget.")


if __name__ == "__main__":
    os.umask(0o077)
    try:
        command(sys.argv[1], Path(sys.argv[2]), sys.argv[3:])
    except BlockingIOError:
        sys.exit("Another bridge command is running. Stop it first.")
    except (OSError, termios.error):
        sys.exit("Check the bridge directory, terminal, file permissions and free space.")
    except ValueError as error:
        sys.exit(str(error))
