"""Opt-in, isolated Linux trial: python -m unittest -v bridge.move_checks."""

import asyncio
from contextlib import ExitStack, asynccontextmanager, closing, contextmanager
import errno
import os
from pathlib import Path
import pty
import re
import shutil
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
import unittest

import hegel
from hegel import generators as gs

from . import mirror, move, test_mirror as fake
from .test_attachments import Host, attachment


@contextmanager
def computer():
    with TemporaryDirectory() as directory:
        home = Path(directory) / "discord-bridge-lalia"
        home.mkdir(mode=0o700)
        yield move.Installation(home, os.environ["LALIA_BRIDGE"])


class Terminal:
    """A private terminal in memory; never include its contents in a failure."""

    def __init__(self, *, wrong=False):
        self.code = None
        self.wrong = wrong
        self.warnings = []

    def warn(self, text):
        self.warnings.append(text)

    def show_once(self, code):
        assert self.code is None and len(code) == 64
        self.code = code

    def ask_hidden(self):
        return "0" * 64 if self.wrong else self.code

    def answer(self, question):
        assert question == move.QUESTION
        return "yes" if self.wrong else "I never unpacked it"


def settings(home):
    mirror.setup(home, "1")
    mirror.keep(home / "token", "synthetic token for move only")
    mirror.keep(home / "joined", "")
    mirror.keep(home / "mark", "This folder was made by discord-bridge.sh. "
                "It has the key of the bridge: keep it.\n")


def sample(home):
    settings(home)
    for name in ("bridge", "spool"):
        (home / name).mkdir(mode=0o700)
    for name in (move.KEY, move.STORE, move.SPOOL, move.STORE + "-wal",
                 "spool/attachments-2-100.jsonl"):
        mirror.keep(home / name, "synthetic " + name)
    index = home / move.INDEX
    index.mkdir(mode=0o700)
    for name in ("checks", "temp", "data"):
        (index / name).mkdir(mode=0o700)
    mirror.keep(index / "blobs.db", "synthetic index")
    mirror.keep(index / "checks" / ("a" * 64), "synthetic check tree")


def contents(home):
    return {p.relative_to(home): p.read_bytes() for p in home.rglob("*")
            if p.is_file() and p.name not in ("mark", "managed", "closed", "bridge.pack.part",
                                              "mounts", "lalia.sqlite3.writer")
            and p.relative_to(home).parts[0] not in ("service", "person")}


def interrupted(action, at):
    """Exit with files open, without flushing, exception handlers or cleanups."""
    def cut(point):
        if point == at:
            os._exit(81)

    child = os.fork()
    if not child:
        try:
            action(cut)
        finally:
            os._exit(82)
    _, status = os.waitpid(child, 0)
    if os.waitstatus_to_exitcode(status) != 81:
        raise AssertionError("Did not reach " + at)


class Moves(unittest.TestCase):
    # The synthetic inventory includes the file index. Show which bytes
    # changed even when the rest of that inventory would hide the diff.
    maxDiff = None

    def launcher(self, machine, *words, reply=None, expected=0):
        """Use a fresh controlling terminal, with stdout/stderr kept separate."""
        script = Path(__file__).resolve().parents[1] / "tool/discord-bridge.sh"
        program = Path(os.environ["LALIA_BRIDGE"]).parent
        disk = str(machine.home.parent)
        master, slave = pty.openpty()
        # The helper makes the private tty controlling before exec, without
        # attaching the caller's own terminal or inheriting anything from it.
        helper = ("import os,sys; os.login_tty(int(sys.argv[1])); "
                  "os.dup2(int(sys.argv[2]), 1); os.dup2(1, 2); "
                  "os.execvp('bash', ['bash', *sys.argv[3:]])")
        read, log = os.pipe()
        process = subprocess.Popen(
            ["python3", "-IB", "-c", helper, str(slave), str(log), script, program, *words],
            env={"PATH": os.environ["PATH"], "HOME": disk, "XDG_DATA_HOME": disk},
            pass_fds=(slave, log))
        os.close(slave)
        os.close(log)
        code = None
        try:
            with os.fdopen(master, "rb", buffering=0) as terminal:
                while True:
                    try:
                        raw = terminal.readline()
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        break
                    if not raw:
                        break
                    line = raw.strip()
                    if re.fullmatch(b"[0-9a-f]{64}", line):
                        self.assertTrue(code is None)
                        code = line
                    if line == b"Code (not shown):":
                        os.write(master, (reply or code) + b"\n")
                    if line.startswith(b"To continue, type"):
                        os.write(master, reply + b"\n")
        finally:
            with os.fdopen(read, "rb") as logs:
                output = logs.read()
            process.wait()
        self.assertFalse((code and code in output) or (reply and reply in output))
        self.assertEqual(process.returncode, expected, output)
        return code, output

    def test_commands_in_a_terminal(self):
        with computer() as old, computer() as new:
            sample(old.home)
            expected = contents(old.home)
            self.launcher(old, "pack", reply=b"mistyped", expected=1)
            self.assertEqual(contents(old.home), expected)
            self.launcher(old, "pack")
            self.launcher(old, "run", expected=1)
            self.launcher(old, "take-back", reply=move.ANSWER.encode())
            self.assertEqual(contents(old.home), expected)
            code, _ = self.launcher(old, "pack")
            self.launcher(new, "unpack", old.pack, reply=b"0" * 64, expected=1)
            self.assertEqual(list(new.home.iterdir()), [])
            self.launcher(new, "unpack", old.pack, reply=code)
            self.assertEqual(contents(new.home), expected)
            self.launcher(old, "forget", reply=b"forget")
            self.assertFalse((old.home / move.PARKED).exists())
            self.stopped(old)

    def test_mount_missing_empty_or_different(self):
        with computer() as old, computer() as new:
            sample(old.home)
            history = old.home.parent / "saved history"
            history.write_bytes(b"original")
            folder = old.home.parent / "files"
            folder.mkdir()
            (folder / "manifest-2025-01-01.jsonl").write_bytes(b"earlier list")
            marker = folder / "manifest-2026-01-01.jsonl"
            marker.write_bytes(b"list one")
            mirror.keep(old.home / "saved", str(history))
            mirror.keep(old.home / "files", str(folder))
            terminal = Terminal()
            old.send(terminal)
            new.receive(old.pack, terminal)
            before = contents(new.home)
            marker.unlink()
            _, error = self.launcher(new, "run", expected=1)
            self.assertIn(os.fsencode(folder), error)
            (folder / "manifest-2025-01-01.jsonl").unlink()
            folder.rmdir()
            for change in (lambda: None, folder.mkdir, lambda: marker.write_bytes(b"list two")):
                change()
                _, error = self.launcher(new, "run", expected=1)
                self.assertIn(os.fsencode(folder), error)
                self.assertEqual(contents(new.home), before)
            marker.write_bytes(b"list one")
            history.write_bytes(b"different")
            with self.assertRaisesRegex(ValueError, "saved history"):
                new.ready()
            history.write_bytes(b"original")
            with new.start():
                new.ready()

    def stopped(self, computer):
        with self.assertRaisesRegex(ValueError, "moved"), computer.start():
            self.fail("Started a retired or unfinished bridge")
        self.assertFalse((computer.home / "mark").exists(), "Legacy launcher still enabled")
        script = Path(os.environ["LALIA_LEGACY_SCRIPT"])
        run = subprocess.run(["bash", script, Path(os.environ["LALIA_BRIDGE"]).parent],
                             env={"HOME": str(computer.home.parent), "XDG_DATA_HOME": str(computer.home.parent),
                                  "PATH": "/usr/bin:/bin"}, stdin=subprocess.DEVNULL,
                             capture_output=True)
        self.assertEqual(run.returncode, 1)
        self.assertIn(b"This folder was not made by this script", run.stderr)

    def test_interruptions(self):
        pack, unpack = [], []
        with computer() as source, computer() as target:
            sample(source.home)
            expected = contents(source.home)
            terminal = Terminal()
            source.send(terminal, pack.append)
            target.receive(source.pack, terminal, unpack.append)
            self.assertEqual(terminal.warnings, [move.WARNING] * 2)
            self.assertEqual(contents(target.home), expected)
            self.assertIn("restored " + move.INDEX + "/checks/" + "a" * 64, unpack)
            self.assertIn("flushed " + move.INDEX + "/data", unpack)
            for at in unpack:
                with self.subTest(unpack=at), computer() as other:
                    interrupted(lambda cut: other.receive(source.pack, terminal, cut), at)
                    if at != "installed":
                        self.stopped(other)
                        shutil.rmtree(other.home)
                        other.home.mkdir(mode=0o700)
                        other.receive(source.pack, terminal)
                    with other.start() as home:
                        self.assertEqual(contents(home), expected)
                    with self.assertRaises(FileExistsError):
                        other.receive(source.pack, terminal)
        for at in pack:
            with self.subTest(pack=at), computer() as old:
                sample(old.home)
                interrupted(lambda cut: old.send(Terminal(), cut), at)
                if at in ("retired", "finished", "published"):
                    self.stopped(old)
                    self.assertEqual((old.home / move.PARKED).stat().st_mode & 0o777, 0o600)
                    old.take_back(Terminal())
                else:
                    self.assertFalse(old.pack.exists())
                    if at != "adopted":
                        self.assertTrue((old.home / "mark").is_file())
                with old.start() as home:
                    self.assertEqual(contents(home), expected)
                old.send(Terminal())
                self.stopped(old)
        print(f"Interrupted {len(pack)} pack and {len(unpack)} unpack steps", flush=True)

    def test_large_index(self):
        with computer() as old, computer() as new:
            sample(old.home)
            index = old.home / move.INDEX
            for i in range(7000):
                mirror.keep(index / "checks" / f"{i:064x}", str(i))
            large = index / "checks" / ("b" * 64)
            large.write_bytes(b"x" * move.LIMIT + b"end")
            self.assertGreater(len(move.header(move.inventory(old.home))), move.LIMIT)
            expected = contents(old.home)
            terminal = Terminal()
            old.send(terminal)
            new.receive(old.pack, terminal)
            self.assertEqual(contents(new.home), expected)
            for path in (new.home / move.INDEX, *(new.home / move.INDEX).rglob("*")):
                self.assertEqual(path.stat().st_mode & 0o777, 0o700 if path.is_dir() else 0o600)
            for name in ("data", "temp"):
                self.assertEqual(list((new.home / move.INDEX / name).iterdir()), [])
            large.unlink()
            with self.assertRaises(ValueError):
                old.take_back(Terminal())
            self.stopped(old)

    def test_unsafe_index_or_missing_mount_keeps_old_launcher(self):
        with computer() as old:
            sample(old.home)
            index = old.home / move.INDEX
            extra = index / "data" / "unexpected"
            outside = old.home.parent / "outside"
            outside.write_bytes(b"keep private")
            for make in (lambda: extra.symlink_to(index), lambda: extra.hardlink_to(outside),
                         lambda: extra.symlink_to(old.home / move.KEY), lambda: os.mkfifo(extra)):
                make()
                with self.assertRaisesRegex(ValueError, "lalia.sqlite3-files/data/unexpected"):
                    old.send(Terminal())
                extra.unlink()
                self.assertTrue((old.home / "mark").is_file())
                self.assertFalse(old.pack.exists())
            unknown = old.home / "bridge" / "extra"
            unknown.mkdir()
            with self.assertRaisesRegex(ValueError, "bridge/extra.*unknown folder"):
                old.send(Terminal())
            unknown.rmdir()
            self.assertTrue((old.home / "mark").is_file())
            mirror.keep(old.home / "saved", str(old.home.parent / "absent"))
            with self.assertRaisesRegex(ValueError, "saved history"):
                old.send(Terminal())
            self.assertTrue((old.home / "mark").is_file())
            self.assertFalse((old.home / "mounts").exists())
            self.assertFalse(old.part.exists())
            self.assertTrue((old.home / move.KEY).is_file())
            for unsafe in ("../key", "/tmp", ".", "checks/../../key", "data//x", "data/..", "data/x\\y"):
                for directory in (True, False):
                    self.assertFalse(move.allowed(move.INDEX + "/" + unsafe, directory))

    def test_locked_or_changed(self):
        with computer() as old:
            sample(old.home)
            before = contents(old.home)
            with old.start(), self.assertRaises(BlockingIOError):
                old.send(Terminal())
            with self.assertRaises(ValueError):
                old.send(Terminal(wrong=True))
            self.assertTrue((old.home / "mark").exists())
            self.assertEqual(contents(old.home), before)
            old.send(Terminal())
            self.stopped(old)
            old.pack.unlink()  # Neither the pack nor the code is available.
            with self.assertRaisesRegex(ValueError, "Stay stopped"):
                old.take_back(Terminal(wrong=True))
            (old.home / move.SPOOL).write_bytes(b"changed")
            with self.assertRaises(ValueError):
                old.take_back(Terminal())
            self.stopped(old)
            (old.home / move.SPOOL).write_bytes(before[Path(move.SPOOL)])
            old.take_back(Terminal())
            self.assertEqual(contents(old.home), before)
            old.send(Terminal())
            old.forget()
            self.assertFalse((old.home / move.PARKED).exists())
            with self.assertRaises(ValueError):
                old.take_back(Terminal())
            self.stopped(old)

    def test_wrong_code_and_broken_copies(self):
        with computer() as old, computer() as new:
            sample(old.home)
            (old.home / move.STORE).write_bytes(b"a" * move.LIMIT + b"last")
            terminal = Terminal()
            old.send(terminal)
            with self.assertRaises(ValueError):
                new.receive(old.pack, Terminal(wrong=True))
            raw = old.pack.read_bytes()
            self.assertNotIn(b"synthetic", raw)
            self.assertFalse(terminal.code.encode() in raw or bytes.fromhex(terminal.code) in raw)
            chunks = []
            while raw:
                length = 4 + int.from_bytes(raw[:4])
                chunks.append(raw[:length])
                raw = raw[length:]
            a, b, c, *rest = chunks
            for bad in (chunks[:-1], [a, c, b, *rest], [a, b, b, c, *rest],
                        [a, c, *rest], [*chunks, b"x"], [*chunks[:-1], chunks[-1][:-1]],
                        [a, b[:-1] + bytes([b[-1] ^ 1]), c, *rest]):
                broken = new.home.parent / "broken"
                broken.write_bytes(b"".join(bad))
                with self.assertRaises(ValueError):
                    new.receive(broken, terminal)
                self.assertEqual(list(new.home.iterdir()), [])
            new.receive(old.pack, terminal)
            self.assertEqual((new.home / move.STORE).read_bytes(), (old.home / move.STORE).read_bytes())

    def test_no_publication_of_a_damaged_local_copy(self):
        with computer() as old, computer() as new:
            sample(old.home)
            terminal = Terminal()

            def damage(point):
                if point == "flushed":
                    with self.assertRaises(ValueError):
                        new.receive(old.part, terminal)
                    with old.part.open("r+b") as file:
                        file.truncate(8)

            with self.assertRaises(ValueError):
                old.send(terminal, damage)
            self.assertFalse(old.pack.exists())
            self.assertTrue((old.home / "mark").is_file())
            self.assertTrue((old.home / move.KEY).is_file())

    @hegel.test(test_cases=30, database=False, suppress_health_check=[hegel.HealthCheck.too_slow])
    def test_repeated_moves(self, tc):
        with ExitStack() as disks:
            first = disks.enter_context(computer())
            sample(first.home)
            expected = contents(first.home)
            here = first
            for _ in range(tc.draw(gs.integers(1, 5))):
                data = bytes(tc.draw(gs.lists(gs.integers(0, 255), max_size=128)))
                expected[Path(move.SPOOL)] = data
                with here.start() as home:
                    (home / move.SPOOL).write_bytes(data)
                terminal = Terminal()
                here.send(terminal)
                self.stopped(here)
                if tc.draw(gs.booleans()):
                    here.take_back(Terminal())
                else:
                    there = disks.enter_context(computer())
                    there.receive(here.pack, terminal)
                    here.forget()
                    self.stopped(here)
                    here = there
                with here.start() as home:
                    self.assertEqual(contents(home), expected)

    @asynccontextmanager
    async def bridge(self, computer, tell=lambda _: None):
        with computer.start() as home, ExitStack() as stack:
            computer.ready()
            places = stack.enter_context(closing(fake.Places(home / "spool", "1", tell=tell)))
            self.assertTrue((home / "service").is_dir())
            driver = await mirror.Driver.start(os.environ["LALIA_BRIDGE"], "run", home)
            try:
                await mirror.meet(places, driver)
                yield places, driver
            finally:
                await driver.close()
                self.assertEqual(driver.process.returncode, 0)

    async def deliver(self, places, driver):
        done = asyncio.Event()

        def written(count):
            if not places.pending():
                done.set()

        self.assertTrue(places.pending())
        async with asyncio.TaskGroup() as tasks:
            delivery = tasks.create_task(mirror.deliver(places, asyncio.Event(), driver, written))
            await done.wait()
            delivery.cancel()
        self.assertFalse(places.pending())

    def signed(self, computer):
        database = (computer.home / move.STORE).as_uri()
        with closing(sqlite3.connect(database + "?mode=ro", uri=True)) as db:
            return (db.execute("SELECT id, signer, author_seq FROM sync_records "
                               "WHERE kind = 0 ORDER BY record_no").fetchall(),
                    db.execute("SELECT * FROM author_block_counters ORDER BY 1, 2").fetchall())

    def transfer(self, old, new):
        expected = contents(old.home)
        terminal = Terminal()
        old.send(terminal)
        self.stopped(old)
        copy = new.home.parent / "copied"
        shutil.copyfile(old.pack, copy)
        new.receive(copy, terminal)
        self.assertEqual(contents(new.home), expected)
        self.assertFalse((new.home / "service").exists())
        # The fake network follows separately, solely for the local-only Rust driver.
        for name in ("service", "person"):
            (old.home / name).rename(new.home / name)
        copy.unlink()
        old.forget()
        self.stopped(old)

    def test_signed_messages_and_files(self):
        with computer() as old, computer() as new, computer() as back:
            fake.network(old.home)
            settings(old.home)
            # Like a real files mount: independent of the computers, outside
            # TMPDIR. in_place::lasting refuses to offer a temporary file.
            with TemporaryDirectory(dir=Path(__file__).resolve().parent) as external:
                asyncio.run(self.round_trip(old, new, back, Path(external)))

    async def round_trip(self, old, new, back, folder):
        discord = fake.Discord()
        channel = fake.CHANNEL
        marker = "manifest-2026-01-01.jsonl"
        (folder / marker).write_bytes(
            b'{"channel_id":"2","message_id":"1","attachment_id":"5","status":"failed"}\n')
        mirror.files(old.home, folder)
        async with self.bridge(old) as (places, driver):
            places.begin(discord.clock())
            places.listed([discord.known(discord.places[channel])], [])
            line = places.allowed(channel, discord.clock())
            await mirror.have(places, driver)
            first = discord.post("plain", "first", None)
            gone = discord.post("plain", "withdrawn later", None)
            reply = discord.post("plain", "answer", first)
            file = discord.post("file", "a file", None)
            places.catch_up(channel, list(discord.messages.values()))
            await self.deliver(places, driver)
            batch = fake.cdn.Batch(old.home / "spool", folder, marker, channel, file)
            batch.take(attachment("7", name="a"), Host(b"x"))
            # Let Rust commit, then lose the answer before mark or ack.
            last = discord.post("plain", "in flight", None)
            places.catch_up(channel, [discord.messages[last]])
            row, = places.pending()
            self.assertEqual(await driver.ask(mirror.line(row, channel, places)), [])
            before = await driver.ask("show 2")
            self.assertEqual(len(before), 5)
            store = await driver.ask("store")
        # An already running Rust writer without our outer lock must still win.
        driver = await mirror.Driver.start(os.environ["LALIA_BRIDGE"], "run", old.home)
        try:
            with self.assertRaises(BlockingIOError):
                old.send(Terminal())
        finally:
            await driver.close()
        signed = self.signed(old)
        self.assertTrue(signed[0] and signed[1])
        self.transfer(old, new)
        discord.edit(first, "edited")
        discord.delete(gone)
        fresh = discord.post("plain", "while moving", None)
        async with self.bridge(new) as (places, driver):
            self.assertEqual(places.line(channel), line)
            self.assertEqual(places.cursor(channel), last)
            self.assertEqual([row["message_id"] for row in places.pending()], [last])
            self.assertEqual(await driver.ask("store"), store)
            await self.deliver(places, driver)
            self.assertEqual(await driver.ask("show 2"), before)
        self.assertEqual(self.signed(new), signed)
        done = asyncio.Event()
        host = Host(b"xy")

        async def lookup(channel, message):
            self.assertEqual(message, fresh)
            return {"8": attachment("8", size=2, name="b")}

        async with self.bridge(new, lambda text: done.set() if "cannot come" in text else None) as (places, driver):
            discord.messages[fresh]["attachments"] = [dict(fake.FILE, id="8", size=2, filename="b")]
            places.catch_up(channel, list(discord.messages.values()))
            places.delete(channel, [gone])
            await self.deliver(places, driver)
            live = fake.live_files.LiveFiles(places, fake.files_module.SavedFiles(folder),
                                             new.home / "spool", connection=host)
            live.connected(lookup)
            async with asyncio.TaskGroup() as tasks:
                work = tasks.create_task(live.run(driver, lambda: mirror.noted(places, driver)))
                await done.wait()
                work.cancel()
            self.assertEqual({k: why for k, (_, why) in places.file_notes().items()}, {"7": None, "8": None})
            self.assertEqual(len(host.calls), 1)
            after = await driver.ask("show 2")
            rows = [row.split(" ") for row in after]
            self.assertEqual([int(row[1]) for row in rows],
                             list(map(fake.time_of, [first, gone, reply, file, last, fresh])))
            self.assertEqual(rows[0][2], "1")
            self.assertEqual(rows[1][3], "1")
            self.assertEqual(rows[2][4], rows[0][1])
            self.assertEqual([bytes.fromhex(r[5]).decode() for r in rows if r[3] == "0"],
                             ["edited", "answer", "a file", "in flight", "while moving"])
            origins = [fake.uncbor(bytes.fromhex(row[-1])) for row in rows if row[3] == "0"]
            self.assertEqual([r[0] for r in origins], list(map(int, [first, reply, file, last, fresh])))
            self.assertEqual([(f[0], f[2]) for r in origins for f in r.get(36, [])], [(7, 1), (8, 2)])
        final = self.signed(new)
        self.assertGreater(len(final[0]), len(signed[0]))
        # LiveFiles must publish a fresh list, leaving the pinned one alone.
        lists = fake.files_module.SavedFiles(folder).lists()
        self.assertGreater(len(lists), 1)
        self.assertEqual(lists[-1][1].name, marker)
        async with self.bridge(new) as (_, driver):
            self.assertEqual(await driver.ask("show 2"), after)
        outside = folder / "manifest-2099-01-01.jsonl"
        outside.write_bytes((folder / marker).read_bytes())
        async with self.bridge(new) as (_, driver):
            self.assertEqual(await driver.ask("show 2"), after)
        self.transfer(new, back)
        async with self.bridge(back) as (places, driver):
            self.assertEqual(await driver.ask("show 2"), after)
            self.assertEqual(places.cursor(channel), fresh)
            self.assertFalse(places.pending() or places.with_files())
        self.assertEqual(self.signed(back), final)
