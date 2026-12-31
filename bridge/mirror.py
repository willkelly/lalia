"""Show a Discord server live in Lalia, and send in the chosen channels.

The gateway fills the spool, and this module empties it into the Rust driver.
A row leaves the spool only after Lalia has saved it, so a crash at any point
repeats rows, and the driver answers a repeated row like a new one.
In the other direction `sending.py` asks the driver for people's posts.
"""

import asyncio
from collections import deque
from contextlib import closing, contextmanager, ExitStack, suppress
from datetime import datetime, timedelta, timezone
import errno
import fcntl
import json
import os
from pathlib import Path
import signal
import stat
import sys
import threading
import traceback

if __package__:
    from . import gateway
    from .channels import discord_id, fitted
    from .files import SavedFiles, give
    from .live_files import LiveFiles
    from .inbox import Inbox
    from .places import Places, service_says
    from .saved import Saved
else:
    import gateway
    from channels import discord_id, fitted
    from files import SavedFiles, give
    from live_files import LiveFiles
    from inbox import Inbox
    from places import Places, service_says
    from saved import Saved


SLOW = "slow"
LOST = "lost"
SERVICE = "service"
SAID = {
    gateway.NO_HISTORY: """
Discord shows no old messages of a channel that seems to have some. Perhaps the
bot lacks the right "Read Message History". Then messages that are written while
this is closed are missing.
""",
    gateway.WAITING: "Discord does not answer now, or asks to wait. This "
                     "goes on by itself.",
    gateway.LEFT: "The bot is not in this Discord server, or may not list its channels. "
                  "This goes on by itself when it is.",
    SLOW: "Lalia is still reading what it has saved. This goes on by itself.",
    SERVICE: "The service at auth.wilk.dev has not answered yet. This goes on by itself.",
    LOST: """
What the bridge had saved is lost, but not its key. It gets its own messages back
from another device that has them: open Lalia there. Until then it reads and
writes nothing. This goes on by itself. Only if somebody removed this bridge in
the meantime does nobody give them back.
""",
}


class MirrorError(Exception):
    """Safe to report without disclosing a message."""


def milliseconds(value):
    since = datetime.fromisoformat(value) - datetime(1970, 1, 1, tzinfo=timezone.utc)
    return since // timedelta(milliseconds=1)


def cbor(value):
    """In the form that Lalia signs. Every key of a map is a number."""
    def head(kind, count):
        if count < 24:
            return bytes([kind << 5 | count])
        size = next(n for n in range(4) if count < 1 << (8 << n))
        return bytes([kind << 5 | 24 + size]) + count.to_bytes(1 << size)
    match value:
        case bool():
            return b"\xf5" if value else b"\xf4"
        case int():
            return head(0, value) if value >= 0 else head(1, -1 - value)
        case str():
            return head(3, len(text := value.encode())) + text
        case list():
            return head(4, len(value)) + b"".join(map(cbor, value))
        case dict():
            fields = sorted((int(key), part) for key, part in value.items())
            return head(5, len(value)) + b"".join(cbor(k) + cbor(part) for k, part in fields)
    raise TypeError(type(value).__name__)


def origin(row, places):
    """What Lalia signs beside the text: see doc/design/bridge-origin.md."""
    fields = {**row["origin"], 0: int(row["message_id"])}
    if row["author_id"] != Inbox.NOBODY:
        fields |= {1: int(row["author_id"]), 2: row["author_name"]}
    if places.parent(row["channel_id"]):
        fields[4] = int(row["channel_id"])
    if row["edited_timestamp"] is not None:
        fields[32] = milliseconds(row["edited_timestamp"])
    if (title := places.title(row)) is not None:
        fields[34] = title
    return fields


def line(row, home, places):
    target = f"{home} {row['message_id']}"
    if row["deleted"]:
        return f"gone {target}"
    return (f"put {target} {row['content'].encode().hex() or '-'} "
            f"{cbor(origin(row, places)).hex()} {places.answers(row) or '-'} "
            f"{'old' if places.old(row['channel_id'], row['message_id']) else 'new'}")


class Driver:
    """The Rust side. It alone holds the keys and the stores."""

    patience = 5  # Seconds until a person is told why nothing happens. No limit.

    def __init__(self, process, tell):
        self.process = process
        self.tell = tell
        self.turn = asyncio.Lock()
        self._asked, self._looked = deque(), deque()  # Who waits for an ok, and for files.
        self._reader = self._end = None
        self._quiet = False  # It ended while nobody waited for an answer.
        self._running = None
        self.renewed = lambda: None  # Called when Lalia has a newer roster.
        self.rows = lambda channel: None

    @classmethod
    async def start(cls, *command, tell=lambda what: None, running=None):
        driver = cls(await asyncio.create_subprocess_exec(
            *command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE, limit=2**20,
            process_group=0), tell)  # Ctrl+C is for this side, which then ends that one.
        try:
            room, = await driver.ask("room")
            # Only the driver holds the profile's writer lock. Its first
            # answer proves it got it. Waiting for a lost store can take days.
            if running is not None and driver._end is None and driver.process.returncode is None:
                driver._running = running
                running.start()
            await driver.ask("back", LOST)
        except BaseException:
            await driver.close()
            raise
        driver.name_room = int(room.removeprefix("room "))
        return driver

    async def ask(self, text, why=None):
        """The lines before the ok. A driver that stops says why, without a message."""
        async with self.turn:
            return await self._patiently(self._send(text, self._asked), why or SLOW)

    async def files(self, text, why):
        """The same for saved files. Others can ask while their disk is read, but not for more
        files: what comes before `given` does not say of which message it is."""
        async with self.turn:
            assert not self._looked, "one message with files at a time"
            asked = self._send(text, self._asked)
            self._looked.append(looked := asyncio.get_running_loop().create_future())
            try:
                await self._patiently(asked, SLOW)
            except BaseException:
                looked.cancel()
                raise
        return await self._patiently(looked, why)

    async def _patiently(self, answer, why):
        slow = asyncio.get_running_loop().call_later(self.patience, self.tell, why)
        try:
            return await answer
        finally:
            slow.cancel()

    def _send(self, text, waiting):
        if self._end is not None:
            raise MirrorError(self._end)
        # If nobody waits for it any more, its answer is still not that of the next one.
        waiting.append(answer := asyncio.get_running_loop().create_future())
        self.process.stdin.write(text.encode() + b"\n")
        self._reader = self._reader or asyncio.create_task(self._read())
        return answer

    async def _read(self):
        lines = []
        try:
            while (line := await self.process.stdout.readline()).endswith(b"\n"):
                if line.startswith(b"rows "):
                    self.rows(discord_id(line.decode().split()[1]))
                    continue
                if line == b"roster\n":
                    self.renewed()
                    continue
                if line.startswith(b"start "):
                    self.tell(f"{service_says(line.decode().split()[1])} The bridge goes on "
                              "with the channels and people that it knows.")
                    continue
                if (waiting := {b"ok\n": self._asked, b"given\n": self._looked}.get(line)) is None:
                    lines.append(line.decode().rstrip("\n"))
                    continue
                if not (answer := waiting.popleft()).done():
                    answer.set_result(lines)
                lines = []
            reason = (await self.process.stderr.read()).decode(errors="replace").strip()
        except (ValueError, IndexError):
            reason = "Its answer cannot be read."
        self._end = f"Lalia stopped taking messages. {reason}".strip()
        self._quiet = all(answer.done() for answer in (*self._asked, *self._looked))
        for answer in (*self._asked, *self._looked):
            if not answer.done():
                answer.set_exception(MirrorError(self._end))
        self._asked.clear()
        self._looked.clear()

    async def ended(self):
        """Discord can be quiet for days. So an end that no answer tells is told here."""
        await asyncio.shield(self._reader)
        if self._quiet:
            raise MirrorError(self._end)

    async def close(self):
        # EOF lets the driver release the lock and another bridge start.
        if self._running is not None:
            self._running.end(self._end is None and self.process.returncode is None)
            self._running = None
        # Once we have asked the driver to finish, a stop must neither
        # abandon its pipes nor replace the failure that brought us here.
        self.process.stdin.close()
        waits = [self.process.wait()]
        if self._reader:
            waits.append(self._reader)
        finished = asyncio.gather(*waits)
        try:
            await asyncio.shield(finished)
        except asyncio.CancelledError:
            await finished


def named(answer):
    return bytes.fromhex(answer.removeprefix("name ")).decode()


async def have(places, driver):
    """Make the channels that Lalia lacks, and give others their new names. All in one
    question, so that the service signs once."""
    def fit(channel):
        name = places.name(channel)
        return name, fitted(name, channel, driver.name_room)

    for channel in places.unasked():
        first = await driver.ask(f"first {channel}")
        kept = [line.split(" ")[1:] for line in await driver.ask(f"kept {channel}")]
        places.has_of_before(channel, int(first[0].removeprefix("first ")) if first else None, kept)
    wished = {}
    for channel in places.unnamed():
        called = await driver.ask(f"called {channel}")
        now = named(called[0]) if called else None
        name, wish = fit(channel)
        ask, again = places.wishes(channel, name, wish, now)
        if ask:
            wished[channel] = name, wish, now, again
        else:
            places.has(channel, name, now)
    while wished:
        for channel, (_, wish, now, _) in wished.items():
            places.wish(channel, wish, now)
        asked = places.asks()
        lines = [f"{channel} {wish.encode().hex()} {now.encode().hex() if now else '-'}"
                 for channel, (_, wish, now, _) in wished.items()]
        answer = await driver.ask("\n".join([f"channels {len(lines)}", *lines]), SERVICE)
        if answer and answer[0].startswith("later "):
            places.later({channel: name for channel, (name, *_) in wished.items()},
                         answer[0].removeprefix("later "), asked)
            return
        places.answered()
        outrun = {}
        for line in answer:
            what, channel, *third = line.split(" ")
            if what != "name":
                places.refused(channel, wished.pop(channel)[0], what, asked)
                continue
            now = named(f"name {third[0]}")
            if not wished[channel][-1] or places.had(channel, now):
                # Somebody in Lalia was faster, so it starts from their name again.
                del wished[channel]
                name, wish = fit(channel)
                outrun[channel] = name, wish, now, False
            else:
                places.has(channel, wished.pop(channel)[0], now)
        for channel, (name, wish, *_) in wished.items():
            places.has(channel, name, wish)
        # Each new turn needs one more rename by a person, so this ends.
        wished = outrun


async def meet(places, driver):
    """Before anything is read: is this the store that the spool knows?"""
    answer = await driver.ask("store")
    try:
        store, = answer
        kind, name, value = store.split(" ")
        if kind != "store" or not name:
            raise ValueError
        mark = int(value)
    except ValueError:
        raise MirrorError("Lalia did not say which store it has. The bridge cannot start.") from None
    if places.meet(name, mark):
        await noted(places, driver)


async def noted(places, driver):
    """After something was written, and before the notes say so: the same mark in Lalia and
    in the notes. An older copy of Lalia's store then has a lower one."""
    mark = places.next_mark()
    await driver.ask(f"mark {mark}")
    places.marked(mark)


async def deliver(places, changed, driver, wrote=lambda count: None):
    places.wake = changed.set
    places.sending.wake = changed.set
    while True:
        changed.clear()
        while True:
            await have(places, driver)
            if not (rows := places.pending()):
                places.written()
                break
            if places.too_odd():
                raise MirrorError(
                    f"Stopped for a look, and nothing is lost. {places.lines()} The word "
                    '"lines" names some of them. After that the next start goes on.')
            home, made = places.home(rows[0]["channel_id"])
            if not made:
                continue  # Listed since the question above.
            if rows[0].backlog and len(rows) > 1:
                # In one page. After a crash the same call finds what is there.
                lines = [line(row, home, places) for row in rows]
                told = await driver.ask("\n".join([f"page {len(rows)}", *lines]))
                for row in rows:
                    if f"line {row['message_id']}" in told:
                        places.only_a_line(row)
            else:
                for row in rows:
                    if await driver.ask(line(row, home, places)):
                        places.only_a_line(row)
            await noted(places, driver)
            places.ack(rows)
            wrote(len(rows))
        await changed.wait()


async def mirror(places, driver, collect, wrote=lambda count: None, files=None):
    """Run until one side fails. collect gets the wakeup for new rows. files: the
    saved ones, for messages that Lalia has already."""
    changed = asyncio.Event()
    driver.renewed = lambda: places.heard(roster=True)
    async with asyncio.TaskGroup() as group:
        if places.sending.driver is not None:
            group.create_task(places.sending.run())
        group.create_task(deliver(places, changed, driver, wrote))
        group.create_task(collect(changed.set))
        group.create_task(driver.ended())
        if isinstance(files, LiveFiles):
            group.create_task(files.run(driver, lambda: noted(places, driver)))
        elif files is not None:
            group.create_task(give(places, driver, files, lambda: noted(places, driver)))


def private(path):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
            or stat.S_IMODE(info.st_mode) & 0o077):
        raise MirrorError(f"{path.name} must be readable only by you")
    return path.read_text().strip()


_DATE = "%Y-%m-%d %H:%M:%S UTC"


def now():
    return datetime.now(timezone.utc).strftime(_DATE)


class _Running:
    """A note for the next start. Never a lock or a reason to stop."""

    def __init__(self, directory, terminal):
        self.path = directory / "running"
        self.terminal = terminal
        self.file = None

    def previous(self):
        # Never print arbitrary text from a damaged or older note.
        with suppress(OSError, ValueError, MirrorError):
            if self.path.lstat().st_size > 80:
                return
            text = private(self.path)
            start, _, why = text.partition("\n")
            when = datetime.strptime(start, "running since " + _DATE).strftime(_DATE)
            if start == f"running since {when}" and why in ("", "terminal gone"):
                reason = " (terminal gone)" if why else ""
                return f"The last run did not end in order. It began at {when}{reason}."

    def start(self):
        previous = self.previous()
        with suppress(OSError):
            self.path.unlink(missing_ok=True)
            self.file = open(self.path, "xb", buffering=0,
                             opener=lambda path, flags: os.open(path, flags, 0o600))
            self.file.write(f"running since {now()}\n".encode())
            self.terminal.on_loss = self.lost
            if self.terminal.gone:
                self.lost()
        if previous:
            self.terminal.tell(previous)

    def lost(self):
        with suppress(OSError):
            self.file.write(b"terminal gone\n")

    def end(self, orderly):
        self.terminal.on_loss = None
        if self.file is not None:
            with suppress(OSError):
                if orderly and os.path.samestat(self.path.lstat(), os.fstat(self.file.fileno())):
                    self.path.unlink()
            with suppress(OSError):
                self.file.close()


class _Terminal:
    """The gateway can speak from another thread, even during a file read."""
    def __init__(self):
        self.lock = threading.Lock()
        self.tty = sys.stdout.isatty()  # A hangup can change the answer.
        self.width = 0
        self.gone = False
        self.on_loss = None

    @contextmanager
    def _writing(self):
        with self.lock:
            try:
                yield
            except OSError as error:
                if not self.tty or error.errno != errno.EIO:
                    raise
                # A terminal can go away without sending SIGHUP. Keep reading
                # driver replies, and let even Python's final flush succeed.
                with open(os.devnull, "w") as sink:
                    os.dup2(sink.fileno(), sys.stdout.fileno())
                self.gone = True
                if self.on_loss:
                    self.on_loss()

    def progress(self, text):
        with self._writing():
            if self.tty:
                print(("\r" if self.width else "") + text.ljust(self.width), end="", flush=True)
                self.width = len(text)
            else:
                say(text)

    def tell(self, text=None):
        with self._writing():
            if self.width:
                print(flush=True)
                self.width = 0
            if text is not None:
                say(text)


@contextmanager
def switch_lock(directory, *, running=False):
    """The switch excludes a run even at startup. The driver's profile lock
    still arbitrates between two starts and reports which profile is open.
    Whoever starts, packs or unpacks an installed bridge (move.py,
    discord-bridge.sh) holds the directory, so the switch needs both, and a
    run asks only for what its own starter does not hold."""
    with ExitStack() as held:
        for path in (directory / "server",) if running else (directory, directory / "server"):
            fd = os.open(path, os.O_RDONLY)
            held.callback(os.close, fd)
            try:
                fcntl.flock(fd, (fcntl.LOCK_SH if running else fcntl.LOCK_EX) | fcntl.LOCK_NB)
            except BlockingIOError:
                raise MirrorError("Stop the bridge first.") from None
        yield


def send(directory, channel, on):
    with switch_lock(directory), closing(Places(directory / "spool", private(directory / "server"))) as places:
        if channel == "all":
            say("Sending to all mirrored text, voice, announcement and stage channels, "
                "including private and future channels, except those switched off." if on else
                "Sending off for all channels, including individual choices. Exceptions cleared.")
            places.send_all(on)
            return
        if not places.can_send(discord_id(channel)):
            raise MirrorError("Choose a mirrored text, voice, announcement or stage channel by Discord ID.")
        say(f"{places.name(channel)}: sending to Discord {'on' if on else 'off'}.")
        places.sending.switch(channel, on)


async def run(binary, directory, terminal=None):
    with switch_lock(directory, running=True):
        await _run(binary, directory, terminal)


async def _run(binary, directory, terminal):
    """directory holds server, token and the profiles of the trial. With a saved
    copy it may have no token: then Discord is asked nothing."""
    guild = discord_id(private(directory / "server"))
    known = None
    if (directory / "saved").exists():
        copy = Path(private(directory / "saved"))
        if not copy.is_file():
            raise MirrorError(f"The saved history is not at {copy}. Put it back or mount its disk, "
                              "then start again. Nothing is lost.")
        known = Saved(copy)
    files = SavedFiles(private(directory / "files")) if (directory / "files").exists() else None
    token = None
    if known is None or (directory / "token").exists():
        token = private(directory / "token")
    terminal = terminal or _Terminal()
    places = Places(directory / "spool", guild, tell=terminal.tell, progress=terminal.progress)
    if token is not None:
        places.waiting = lambda: terminal.tell(f"{now()}: All files done, waiting for new messages.")
    links = None
    if files is not None and token is not None:
        files = LiveFiles(places, files, directory / "spool")
        links = files.connected
    history = places.reads_history()
    total = 0

    def wrote(count):
        nonlocal total
        total += count
        text = f"Messages and changes written to Lalia: {total}"
        if not history or places.old_written.is_set():
            terminal.tell(text)
        elif known is None:
            terminal.progress(text)

    async def collect(notify):
        await gateway.collect(token, guild, {}, places, notify, tell=terminal.tell, places=places,
                              saved=known, links=links)

    try:
        driver = await Driver.start(binary, "run", directory, tell=terminal.tell,
                                    running=_Running(directory, terminal))
        try:
            await meet(places, driver)
            if token is not None:
                await places.sending.start(driver)
            await mirror(places, driver, collect, wrote, files)
        finally:
            await driver.close()
    finally:
        terminal.tell()
        places.close()


async def stoppable(work):
    """Whether it ran to its end. Stop in order on Ctrl+C, termination or hangup so
    the driver saves what it has."""
    task = asyncio.ensure_future(work)

    def stop_once():
        if not task.cancelling():
            task.cancel()

    for stop in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        if stop == signal.SIGHUP and signal.getsignal(stop) == signal.SIG_IGN:
            continue  # Keep the disposition inherited from nohup or a service manager.
        asyncio.get_running_loop().add_signal_handler(stop, stop_once)
    await asyncio.wait([task])
    if not task.cancelled():
        task.result()
    return not task.cancelled()


def say(what):
    print(SAID.get(what, what), flush=True)


def keep(path, text):
    with open(path, "x", opener=lambda p, f: os.open(p, f, 0o600)) as file:
        file.write(text)


def setup(directory, guild):
    keep(directory / "server", discord_id(guild))


def saved(directory, path):
    """The old messages come from this file, and from Discord only what is newer."""
    copy = Saved(path)
    copy.close()
    if not (directory / "server").exists():
        setup(directory, copy.guild)
    if private(directory / "server") != copy.guild:
        raise MirrorError("The saved copy is of another Discord server")
    if not (directory / "saved").exists():
        keep(directory / "saved", str(path.resolve()))
    elif private(directory / "saved") != str(path.resolve()):
        # What an older one lacks would count as deleted.
        raise MirrorError("This bridge has another saved copy already, and stays with it: "
                          f"{private(directory / 'saved')}")
    history(directory)


def files(directory, folder):
    """Already signed copies need their new absolute paths after a move."""
    if not SavedFiles(folder).lists():
        raise MirrorError("In this folder is no list of saved files")
    setting, path = directory / "files", str(folder.resolve())
    if not setting.exists() or private(setting) != path:
        if setting.exists():
            places = Places(directory / "spool", discord_id(private(directory / "server")))
            try:
                places.moved_files()
            finally:
                places.close()
        new = directory / "files.new"
        new.unlink(missing_ok=True)
        keep(new, path)
        new.replace(setting)
    say("Saved files stay where they are. With Discord the bridge adds new files and dated lists. "
        "Without Discord nothing is written there.")


def compare(directory):
    places = Places(directory / "spool", discord_id(private(directory / "server")))
    try:
        places.compare_again()
    finally:
        places.close()
    say("Everything is compared with Discord once more. A break loses nothing.")


def history(directory):
    """Start the walk back. It goes on in every run until all is there."""
    places = Places(directory / "spool", discord_id(private(directory / "server")))
    try:
        count = places.start_history()
    finally:
        places.close()
    known = f"{count} channels are known now. " if count else ""
    say(f"The old messages of all channels that can be read come too, the newest first. {known}"
        "A break loses nothing: this goes on at the next start.")


def lines(directory):
    """What the stop for a look is about. Only this shows where a message is."""
    places = Places(directory / "spool", discord_id(private(directory / "server")))
    try:
        print("\n".join([places.lines(), *places.look()]))
    finally:
        places.close()


def main(args):
    try:
        match args:
            case ["setup", directory]:
                setup(Path(directory), sys.stdin.read().strip())
            case ["history", directory]:
                history(Path(directory))
            case ["saved", directory, path]:
                saved(Path(directory), Path(path))
            case ["files", directory, folder]:
                files(Path(directory), Path(folder))
            case ["compare", directory]:
                compare(Path(directory))
            case ["lines", directory]:
                lines(Path(directory))
            case ["send", directory, channel]:
                send(Path(directory), channel, True)
            case ["send", directory, channel, "off"]:
                send(Path(directory), channel, False)
            case ["run", binary, directory]:
                terminal = _Terminal()
                if not asyncio.run(stoppable(run(binary, Path(directory), terminal))):
                    terminal.tell("Stopped. Nothing is lost: the next start goes on here.")
            case _:
                sys.exit("usage: mirror.py setup DIR | history DIR | saved DIR FILE | "
                         "files DIR FOLDER | compare DIR | lines DIR | send DIR CHANNEL|all [off] | "
                         "run DRIVER DIR")
    except* (MirrorError, gateway.GatewayError) as errors:
        sys.exit("\n".join(str(error) for error in errors.exceptions))
    except* Exception as errors:
        # The text of another error could hold a part of a message.
        while isinstance(errors, ExceptionGroup):
            errors = errors.exceptions[0]
        place = traceback.extract_tb(errors.__traceback__)[-1]
        sys.exit(f"{type(errors).__name__} in {Path(place.filename).name}, line {place.lineno}")


if __name__ == "__main__":
    os.umask(0o077)
    main(sys.argv[1:])
