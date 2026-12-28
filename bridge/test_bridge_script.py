"""What tool/discord-bridge.sh asks before it starts anything. Made-up folders and programs
only: no Discord, no service, and a stand-in for `pass`."""

from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


HERE = Path(__file__).resolve().parent
SCRIPT = Path("repo/tool/discord-bridge.sh")
NETWORK = "network-synthetic"

# It knows its keys, a line for each, and says every command to a file.
PROGRAM = f'''#!/bin/sh
echo "$@" >> "$ASKED"
keys="$2/bridge/identity.cbor"
case $1 in
prepare)
    [ -e "$keys" ] || {{ mkdir -p "$2/bridge" && echo "synthetic key" > "$keys"; }}
    [ "$BREAK" != made ] || kill -KILL 0
    echo "bridge-$(sha256sum < "$keys" | cut -c1-64)" ;;
join) [ "$3" = {NETWORK} ] || {{ echo "This is not the whole line." >&2; exit 1; }} ;;
devices) printf 'abcd-efgh-jkmn Ada\\nbcde-fghj-kmnp A Friend\\n' ;;
esac
'''

PASS = '''#!/bin/sh
for last; do :; done
file="$PASSWORD_STORE_DIR/$last.gpg"
case "$1" in
insert)
    [ "$BREAK" != unsaved ] || kill -KILL 0
    [ "$FAULT" != insert ] || exit 1
    mkdir -p "$(dirname "$file")" && cat > "$file"
    [ "$BREAK" != saved ] || kill -KILL 0 ;;
show)
    [ "$BREAK" != read ] || kill -KILL 0
    [ -z "$FAULT" ] && cat "$file" ;;
esac
'''

# Nothing is installed, and the bridge itself is only named.
PYTHON = f'''#!/bin/sh
case "$*" in
*" venv "*) mkdir -p "$4/bin" && cp "$0" "$4/bin/python" ;;
*"import websockets"*) [ -e "${{0%/bin/*}}/installed" ] ;;
*" pip "*) case "$*" in *--version) exit 1 ;; esac; touch "${{0%/bin/*}}/installed" ;;
*" run "*) echo "the bridge runs" ;;
*) exec {sys.executable} "$@" ;;
esac
'''

# Hold the store question open until the bridge stops. For either failure
# wait for the signal once the bridge has begun closing.
DRIVER = r'''
import pathlib, signal, socket, sqlite3, sys
said = socket.socket(socket.AF_UNIX)
said.connect(sys.argv[2] + "/said")
def note(what):
    said.sendall(what.encode() + b"\n")
signal.signal(signal.SIGINT, lambda *_: note("interrupted"))
note("begins")
folder = pathlib.Path(sys.argv[2])
failure = (folder / "failure").read_text()
for line in sys.stdin:
    if line == "store\n":
        note("is up")
        if not failure:
            continue
        if failure == "empty":
            print("ok", flush=True)
            continue
        with sqlite3.connect(folder / "spool/spool.sqlite3") as db:
            db.execute("CREATE TRIGGER IF NOT EXISTS fail BEFORE INSERT ON store "
                       "BEGIN SELECT RAISE(ABORT, 'full'); END")
        print("store synthetic 0\nok", flush=True)
    else:
        print("room 100\nok" if line == "room\n" else "ok", flush=True)
if failure:
    note("closing")
    assert said.recv(1) == b"x"
note("ends in order")
'''


class BridgeScript(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.data = self.root / "data"
        self.folder = self.data / "discord-bridge-lalia"
        self.programs = self.root / "programs"
        self.programs.mkdir()
        (self.root / "repo").symlink_to(HERE.parent, target_is_directory=True)
        # A shell search path must not redirect either relative path.
        self.other = self.root / "other"
        (self.other / "repo" / "tool").mkdir(parents=True)
        (self.other / "programs").mkdir()
        self.asked = self.root / "asked"
        (self.root / "memory").mkdir()
        for name, text in (("lalia-bridge", PROGRAM), ("pass", PASS), ("python3", PYTHON)):
            self.program(name, text)

    def program(self, name, text):
        path = self.programs / name
        path.write_text(text)
        path.chmod(0o700)
        return path

    def script(self, *words, answers="", fault="", broken="", absolute=False):
        """broken: at this moment everything is killed, as when the computer stops."""
        done = subprocess.run(
            # As IMPORT.md says it, from the folder above.
            ["bash", SCRIPT, self.programs if absolute else self.programs.name, *words],
            input=answers, text=True, cwd=self.root,
            capture_output=True, timeout=60, start_new_session=True,
            env={**os.environ, "CDPATH": str(self.other), "XDG_DATA_HOME": str(self.data), "ASKED": str(self.asked),
                 "XDG_RUNTIME_DIR": str(self.root / "memory"), "FAULT": fault, "BREAK": broken,
                 "PASSWORD_STORE_DIR": str(self.root / "store"), "GNUPGHOME": str(self.root / "gpg"),
                 "PATH": f"{self.programs}:{os.environ['PATH']}"})
        said = done.stdout + done.stderr
        self.assertNotIn("synthetic", said.replace(NETWORK, ""))
        self.assertNotIn(b"synthetic key".hex(), said)
        return done.returncode, said

    def begin(self):
        code, said = self.script(answers=f"123\nsynthetic-token\n{NETWORK}\n")
        self.assertEqual(code, 0, said)
        self.assertIn("the bridge runs", said)
        return said

    def test_the_first_start_can_be_repeated_at_any_question(self):
        self.assertIn("Start the bridge once without a word", self.script("history")[1])
        self.assertFalse(self.folder.exists())
        for answers in ("", "123\n", "123\nsynthetic-token\n",
                        "123\nsynthetic-token\nnetwork-half\n"):
            code, said = self.script(answers=answers)
            self.assertNotEqual(code, 0)
            self.assertNotIn("the bridge runs", said)
            self.assertFalse((self.folder / "joined").exists())
        # The server and the token are saved by now. The keys were made once.
        code, said = self.script(answers=f"{NETWORK}\n")
        self.assertEqual(code, 0, said)
        self.assertIn("founder.mjs --bridge bridge-", said)
        self.assertIn("the bridge runs", said)
        self.assertEqual(self.folder.stat().st_mode & 0o777, 0o700)
        self.assertEqual((self.folder / "token").stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.folder / "server").read_text(), "123")
        # An existing bridge keeps working with its previous launcher
        # until the operator deliberately packs it.
        (self.folder / "managed").rename(self.folder / "mark")
        # Later it asks for nothing, also with the full path.
        code, said = self.script(absolute=True)
        self.assertEqual(code, 0, said)
        self.assertTrue((self.folder / "mark").is_file())
        self.assertNotIn("founder.mjs", said)
        self.assertIn("the bridge runs", said)

    def test_no_break_loses_the_key_or_shows_the_line_before_the_key_is_kept(self):
        answers = f"123\nsynthetic-token\n{NETWORK}\n"
        breaks = [{"broken": when} for when in ("made", "unsaved", "saved", "read")]
        faults = [{"fault": what} for what in ("insert", "show")]
        for index, trouble in enumerate([*breaks, *faults, {"answers": answers[:20]}]):
            with self.subTest(**trouble):
                self.data, self.folder = (self.root / str(index), self.root / str(index) / "discord-bridge-lalia")
                shutil.rmtree(self.root / "store", ignore_errors=True)
                kept = self.root / "store" / "lalia" / "bridge-key.gpg"
                code, said = self.script(**{"answers": answers, **trouble})
                self.assertNotEqual(code, 0)
                self.assertNotIn("the bridge runs", said)
                key = (self.folder / "bridge" / "identity.cbor").read_bytes()
                self.assertEqual("--bridge bridge-" in said, "answers" in trouble)
                if "answers" in trouble or trouble in ({"broken": "saved"}, {"broken": "read"}, {"fault": "show"}):
                    self.assertEqual(kept.read_text().strip(), key.hex())
                else:
                    self.assertFalse(kept.exists())
                if "fault" in trouble:
                    self.assertIn("The bridge can't be let in without that copy", said)
                    self.assertNotIn("pass rm", said)
                    # As when the touch came too late: the start below is enough.
                    self.assertEqual("touch came too late, run the same command again" in said,
                                     trouble["fault"] == "show")
                # Again: the server and the token are there already.
                code, said = self.script(answers=f"{NETWORK}\n")
                self.assertEqual(code, 0, said)
                self.assertIn("--bridge bridge-", said)
                self.assertIn("the bridge runs", said)
                self.assertEqual((self.folder / "bridge" / "identity.cbor").read_bytes(), key)
                self.assertEqual(kept.read_text().strip(), key.hex())

    def test_a_folder_of_something_else_is_not_used(self):
        def unmarked():
            self.folder.mkdir()

        def trial():
            self.folder.mkdir()
            (self.folder / "mark").write_text(
                "This folder was made by discord-trial.sh, which may delete it.\n")

        def link():
            self.folder.symlink_to(self.root / "programs")

        def throwaway():
            self.begin()
            (self.folder / "service").mkdir()

        self.data.mkdir()
        for make in (unmarked, trial, link, throwaway):
            with self.subTest(make=make.__name__):
                make()
                self.asked.unlink(missing_ok=True)
                before = sorted(self.data.rglob("*"))
                for words in ((), ("history",), ("lines",)):
                    code, said = self.script(*words, answers="1\n2\n3\n")
                    self.assertNotEqual(code, 0)
                    self.assertIn(f"it is not used: {self.folder}", said)
                self.assertEqual(sorted(self.data.rglob("*")), before)
                self.assertFalse(self.asked.exists())
                self.folder.rename(self.root / make.__name__)

    def test_old_messages_need_a_copy_of_the_key_and_a_yes(self):
        self.begin()
        spool = self.folder / "spool" / "spool.sqlite3"
        kept = self.root / "store" / "lalia" / "bridge-key.gpg"
        for fault, answers in (("yes", "yes\n"), ("", ""), ("", "no\n")):
            code, said = self.script("history", answers=answers, fault=fault)
            self.assertNotEqual(code, 0)
            self.assertNotIn("the bridge runs", said)
            self.assertFalse(spool.exists())
            if fault:
                self.assertIn("do not come without that copy", said)
                self.assertNotIn("version unknown", said)
        self.assertIn("Ada  abcd-efgh-jkmn  version unknown", said)
        self.assertIn("A Friend  bcde-fghj-kmnp  version unknown", said)
        code, said = self.script("history", answers="yes\n")
        self.assertEqual(code, 0, said)
        self.assertIn("The old messages of all channels that can be read come too", said)
        self.assertIn("the bridge runs", said)
        self.assertTrue(spool.exists())
        # The whole folder is lost. The next one gets the same key, or none.
        self.folder.rename(self.root / "lost")
        code, said = self.script(answers=f"123\nsynthetic-token\n{NETWORK}\n", fault="yes")
        self.assertNotEqual(code, 0)
        self.assertIn("touch came too late, start again", said)
        self.assertIn("there can be only one", said)
        self.assertFalse((self.folder / "bridge").exists())
        self.assertIn("came back from", self.script(answers=f"{NETWORK}\n")[1])
        key = Path("bridge/identity.cbor")
        self.assertEqual((self.folder / key).read_text(), (self.root / "lost" / key).read_text())
        # The copy is of this key, or nothing comes.
        kept.write_text(b"synthetic other key".hex())
        code, said = self.script("history", answers="yes\n")
        self.assertNotEqual(code, 0)
        self.assertIn("do not come without that copy", said)

    def test_a_missing_saved_history_is_named_and_starts_nothing(self):
        self.begin()
        python = self.folder / "python" / "bin" / "python"
        python.write_text(f'#!/bin/sh\nexec {sys.executable} "$@"\n')
        copy, other = self.root / "copy.sqlite3", self.root / "other.sqlite3"
        for name in (copy, other):
            self.history(name, guild="123")
        copy.rename(self.root / "away")
        (self.folder / "saved").write_text(str(copy))
        (self.folder / "saved").chmod(0o600)
        self.asked.unlink()
        code, said = self.script()
        self.assertEqual(code, 1)
        self.assertEqual(said.splitlines()[-1], f"The saved history is not at {copy}. Put it back or "
                         "mount its disk, then start again. Nothing is lost.")
        self.assertNotIn("Error", said)
        self.assertFalse(self.asked.exists())
        self.assertFalse((self.folder / "spool").exists())
        code, said = self.script("saved", other, answers="yes\n")
        self.assertEqual(code, 1)
        self.assertEqual(said.splitlines()[-1],
                         f"This bridge has another saved copy already, and stays with it: {copy}")

    def history(self, path, guild):
        """A saved history with one empty channel."""
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("CREATE TABLE channels(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE messages(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE histories(id TEXT PRIMARY KEY, status TEXT NOT NULL)")
            db.execute("INSERT INTO channels VALUES ('5', ?)", (json.dumps({
                "id": "5", "guild_id": guild, "type": 0, "name": "general", "parent_id": None,
                "flags": 0, "last_message_id": None, "permission_overwrites": []}),))

    def test_the_bridge_stops_in_order_and_goes_on(self):
        self.stop_bridge()

    def test_a_stop_while_closing_does_not_hide_a_store_failure(self):
        self.stop_bridge("write")

    def test_a_missing_store_answer_is_explained(self):
        self.stop_bridge("empty")

    def stop_bridge(self, failure=""):
        directory = self.root / "bridge"
        directory.mkdir(mode=0o700)
        copy = self.root / "copy.sqlite3"
        self.history(copy, guild="1")
        (directory / "failure").write_text(failure)
        # Without a token it never asks Discord.
        for name, text in (("server", "1"), ("saved", str(copy))):
            (directory / name).write_text(text)
            (directory / name).chmod(0o600)
        driver = self.program("driver", f"#!{sys.executable}\n{DRIVER}")
        with socket.socket(socket.AF_UNIX) as listener:
            # A driver that never comes is a red test, and hangs nothing.
            listener.settimeout(30)
            listener.bind(str(directory / "said"))
            listener.listen()
            for sent in (signal.SIGINT, signal.SIGTERM):
                running = subprocess.Popen(
                    [sys.executable, "-B", HERE / "mirror.py", "run", driver, directory],
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                    start_new_session=True)
                try:
                    connection = listener.accept()[0]
                    self.addCleanup(connection.close)
                    connection.settimeout(30)
                    lines = connection.makefile()
                    self.assertEqual([next(lines), next(lines)], ["begins\n", "is up\n"])
                    if failure:
                        self.assertEqual(next(lines), "closing\n")
                    # As the terminal does it: to every process of the group.
                    os.killpg(running.pid, sent)
                    if failure:
                        connection.sendall(b"x")
                    out, errors = running.communicate(timeout=30)
                except BaseException:
                    running.kill()
                    self.fail("".join(running.communicate()))
                if failure:
                    self.assertEqual(running.returncode, 1, (out, errors))
                    if failure == "empty":
                        self.assertEqual(errors, "Lalia did not say which store it has. "
                                         "The bridge cannot start.\n")
                    else:
                        self.assertRegex(errors, r"^IntegrityError in places.py, line \d+\n\Z")
                    self.assertNotIn("Stopped. Nothing is lost", out)
                else:
                    self.assertEqual((running.returncode, errors), (0, ""))
                    self.assertIn("Stopped. Nothing is lost", out)
                self.assertEqual(lines.read(), "ends in order\n")


if __name__ == "__main__":
    unittest.main()
