"""What tool/discord-trial.sh deletes, and what it never does. Made-up folders only."""

import os
from pathlib import Path
import subprocess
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

    def test_a_running_trial_and_unknown_words_change_nothing(self):
        self.begin()
        self.ports('UNCONN 0 0 127.0.0.1:41011 users:(("lalia",pid=7,fd=3))')
        for words in ((), ("forget",)):
            code, said = self.script(*words, answers="forget\n")
            self.assertNotEqual(code, 0)
            self.assertIn("taken (lalia, process 7)", said)
        self.ports("")
        self.assertNotEqual(self.script("delete", answers="forget\n")[0], 0)
        self.assertTrue((self.trial / "mark").exists())


if __name__ == "__main__":
    unittest.main()
