"""What tool/discord-trial.sh deletes, and what it never does. Made-up folders only."""

from contextlib import closing
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


SCRIPT = Path(__file__).resolve().parent.parent / "tool" / "discord-trial.sh"


class TrialScript(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.data = Path(temporary.name) / "data"
        self.trial = self.data / "discord-trial-lalia"
        self.programs = Path(temporary.name) / "programs"
        self.programs.mkdir()
        self.ports("")
        # The history that nobody may delete stands beside it.
        self.history = self.data / "lalia" / "history"
        self.history.parent.mkdir(parents=True)
        self.history.write_text("kept")

    def ports(self, held):
        ss = self.programs / "ss"
        ss.write_text(f"#!/bin/sh\necho '{held}'\n" if held else "#!/bin/sh\n")
        ss.chmod(0o700)

    def script(self, *words, answers=""):
        done = subprocess.run(
            ["bash", SCRIPT, self.programs, self.programs, *words], input=answers, text=True,
            capture_output=True, timeout=60,
            env={**os.environ, "XDG_DATA_HOME": str(self.data),
                 "PATH": f"{self.programs}:{os.environ['PATH']}"})
        self.assertEqual(self.history.read_text(), "kept")
        return done.returncode, done.stdout + done.stderr

    def begin(self):
        """A first start that ends at its first question."""
        self.assertNotEqual(self.script()[0], 0)
        self.assertEqual(self.trial.stat().st_mode & 0o777, 0o700)

    def test_forget_deletes_its_own_folder_after_a_yes(self):
        self.assertIn("Nothing is saved", self.script("forget")[1])
        self.begin()
        (self.trial / "person").mkdir()
        (self.trial / "token").write_text("made up")
        (self.trial / "link").symlink_to(self.history.parent)
        for answer in ("", "\n", "no\n", "yes\n"):
            code, said = self.script("forget", answers=answer)
            self.assertNotEqual(code, 0)
            self.assertIn(str(self.trial), said)
            self.assertTrue((self.trial / "token").exists())
        self.assertEqual(self.script("forget", answers="forget\n")[0], 0)
        self.assertFalse(self.trial.exists())

    def test_a_folder_of_somebody_else_is_neither_used_nor_deleted(self):
        self.begin()
        mark = (self.trial / "mark").read_text()
        self.trial.rename(self.data / "elsewhere")

        def link():
            self.trial.symlink_to(self.data / "elsewhere")

        def unmarked():
            self.trial.mkdir()

        def other_mark():
            self.trial.mkdir()
            (self.trial / "mark").write_text("something else\n")

        def linked_mark():
            self.trial.mkdir()
            (self.trial / "mark").symlink_to(self.data / "elsewhere" / "mark")

        for make in (link, unmarked, other_mark, linked_mark):
            with self.subTest(make=make.__name__):
                make()
                before = sorted(self.data.rglob("*"))
                for words in ((), ("token",), ("forget",)):
                    code, said = self.script(*words, answers="forget\n")
                    self.assertNotEqual(code, 0)
                    self.assertIn("This script did not make it", said)
                    self.assertIn(f"delete it by hand, and then start again: {self.trial}", said)
                self.assertEqual(sorted(self.data.rglob("*")), before)
                self.trial.rename(self.data / make.__name__)
        self.assertEqual((self.data / "elsewhere" / "mark").read_text(), mark)

    def test_a_trial_of_an_earlier_version_is_told_and_kept(self):
        self.begin()
        for name in ("ready", "source", "token"):
            (self.trial / name).write_text("made up")
        before = sorted(self.data.rglob("*"))
        code, said = self.script()
        self.assertNotEqual(code, 0)
        self.assertIn('the word "forget"', said)
        self.assertEqual(sorted(self.data.rglob("*")), before)

    def test_old_messages_come_only_when_they_are_asked_for(self):
        self.begin()
        for name in ("ready", "token"):
            (self.trial / name).write_text("made up")
        (self.trial / "server").write_text("1")
        (self.trial / "server").chmod(0o600)
        python = self.trial / "python" / "bin" / "python"
        python.parent.mkdir(parents=True)
        # The bridge itself is not started here.
        python.write_text(f'#!/bin/sh\ncase "$*" in *" run "*) exit 1; esac\n'
                          f'exec {sys.executable} "$@"\n')
        python.chmod(0o700)
        lalia = self.programs / "lalia"
        lalia.write_text("#!/bin/sh\nexit 0\n")
        lalia.chmod(0o700)
        started = "The old messages of all channels that can be read come too"
        self.assertNotIn(started, self.script()[1])
        self.assertFalse((self.trial / "spool").exists())
        self.assertIn(started, self.script("history")[1])
        self.assertTrue((self.trial / "spool" / "spool.sqlite3").exists())
        code, said = self.script("lines")
        self.assertEqual(code, 0)
        self.assertIn("Of 0 messages, 0 are", said)
        (self.trial / "ready").unlink()
        self.assertIn("Nothing is saved yet.", self.script("lines")[1])

    def test_a_saved_copy_asks_for_nothing_and_is_not_changed(self):
        copy = self.data / "lalia" / "copy.sqlite3"
        with closing(sqlite3.connect(copy)) as db, db:
            db.execute("CREATE TABLE channels(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE messages(id TEXT PRIMARY KEY, data TEXT NOT NULL)")
            db.execute("CREATE TABLE histories(id TEXT PRIMARY KEY, status TEXT NOT NULL)")
            db.execute("""INSERT INTO channels VALUES ('5', '{"id": "5", "guild_id": "1"}')""")
        before = copy.read_bytes(), copy.stat().st_mtime_ns
        for name, text in (("lalia", "exit 0"), ("lalia-bridge", 'mkdir "$2/person"')):
            (self.programs / name).write_text(f"#!/bin/sh\n{text}\n")
            (self.programs / name).chmod(0o700)
        # Nothing is installed here, and the bridge itself is not started.
        python = self.programs / "python3"
        python.write_text(f'''#!/bin/sh
case "$*" in
*" venv "*) mkdir -p "$4/bin" && cp "$0" "$4/bin/python" ;;
*" pip "*) case "$*" in *--version) exit 1 ;; esac ;;
*" run "*) exit 1 ;;
*) exec {sys.executable} "$@" ;;
esac
''')
        python.chmod(0o700)
        self.assertIn("There is none: nowhere", self.script("saved", "nowhere")[1])
        self.assertFalse(self.trial.exists())
        said = self.script("saved", copy)[1]
        self.assertIn(f"All of it is in {self.trial}", said)
        self.assertNotIn("Bot token (not shown)", said)
        self.assertIn("Without Discord: everything comes from the saved file.", said)
        self.assertEqual((self.trial / "server").read_text(), "1")
        self.assertEqual((self.trial / "saved").read_text(), str(copy))
        self.assertTrue((self.trial / "ready").exists(), said)
        self.assertEqual(self.trial.stat().st_mode & 0o777, 0o700)
        self.assertFalse((self.trial / "token").exists())
        self.assertNotIn("Bot token (not shown)", self.script()[1])  # Later neither.
        self.assertIn("once more", self.script("compare")[1])
        folder = self.data / "grabs"
        self.assertIn(f"There is none: {folder}", self.script("files", folder)[1])
        folder.mkdir()
        self.assertIn("no list of saved files", self.script("files", folder)[1])
        self.assertFalse((self.trial / "files").exists())
        (folder / "manifest-2026-01-01.jsonl").write_text("")
        self.assertIn("nothing is written there", self.script("files", folder)[1])
        self.assertEqual((self.trial / "files").read_text(), str(folder))
        other = self.data / "other.sqlite3"
        other.write_bytes(before[0])
        self.assertIn("another saved copy already", self.script("saved", other)[1])
        self.assertEqual((self.trial / "saved").read_text(), str(copy))
        (self.trial / "token").write_text("made up")
        self.assertIn("with the token that is saved", self.script()[1])
        self.assertEqual((copy.read_bytes(), copy.stat().st_mtime_ns), before)
        self.assertEqual(self.script("forget", answers="forget\n")[0], 0)
        self.assertFalse(self.trial.exists())
        self.assertTrue(copy.exists())

    def test_a_running_trial_and_unknown_words_change_nothing(self):
        self.begin()
        self.ports('UNCONN 0 0 127.0.0.1:41011 users:(("lalia",pid=7,fd=3))')
        for words in ((), ("lines",), ("forget",)):
            code, said = self.script(*words, answers="forget\n")
            self.assertNotEqual(code, 0)
            self.assertIn("taken (lalia, process 7)", said)
        self.ports("")
        self.assertNotEqual(self.script("delete", answers="forget\n")[0], 0)
        self.assertTrue((self.trial / "mark").exists())


if __name__ == "__main__":
    unittest.main()
