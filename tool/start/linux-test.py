#!/usr/bin/env python3
"""The starter of the Linux download, with small scripts as versions. The rules are in doc/design/releases.md.

    python3 tool/start/linux-test.py [--faults]

With --faults each rule is taken out once, in a copy, and a test must turn red.
"""
from concurrent.futures import ProcessPoolExecutor
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

HERE = Path(__file__).parent
program = None  # The built starter.


def build(source, out):
    subprocess.run(["cc", "-static", "-Os", "-Wall", "-Wextra", "-Werror", "-o", out, source], check=True)


class Profiles(unittest.TestCase):
    def test_private_directory(self):
        with tempfile.TemporaryDirectory(prefix="lälia start ") as home:
            script = Path(home, "start.sh")
            script.write_bytes((HERE / "linux.sh").read_bytes())
            data = Path(home, "data")
            profiles = data / "lalia-profiles"

            def start():
                # No app beside start.sh, so it must write its diagnostic.
                result = subprocess.run(["sh", script], umask=0, stderr=subprocess.PIPE,
                                        env={"HOME": home, "XDG_DATA_HOME": str(data), "PATH": os.environ["PATH"]})
                self.assertEqual(result.returncode, 1)
                self.assertIn("not started.", (profiles / "default-log.txt").read_text())
                self.assertEqual(profiles.stat().st_mode & 0o777, 0o700)

            start()
            other = profiles / "other-log.txt"
            other.write_text("old")
            other.chmod(0o644)
            profiles.chmod(0o755)
            start()
            self.assertEqual(other.stat().st_mode & 0o777, 0o644)
            self.assertEqual(other.read_text(), "old")


class Start(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory(prefix="lälia start ")
        self.addCleanup(self.folder.cleanup)
        self.top = Path(self.folder.name)
        self.app = self.top / "lalia"
        (self.app / "versions").mkdir(parents=True)
        (self.app / "lalia").write_bytes(program.read_bytes())
        (self.app / "lalia").chmod(0o755)
        self.log = self.top / "log"

    def version(self, name, body="", *marks):
        """A version that writes down its start and then does BODY. $me is its folder without a mark."""
        folder = self.app / "versions" / str(name)
        folder.mkdir()
        (folder / "start.sh").write_text(
            f'me=${{0%/start.sh}}\necho "{name}${{LALIA_OLDER:+ older}}${{LALIA_FAILED:+ after $LALIA_FAILED}}${{1:+ $*}}" >> "{self.log}"\n{body}\n')
        for mark in marks:
            self.path(name, mark).touch()

    def path(self, name, mark):
        return self.app / f"versions/{name}.{mark}"

    def marks(self):
        return sorted(p.name for p in (self.app / "versions").iterdir() if not p.is_dir())

    def begin(self, *args, **more):
        # No window may open in a test.
        env = {key: value for key, value in os.environ.items() if "DISPLAY" not in key} | more.pop("env", {})
        return subprocess.Popen([self.app / "lalia", *args], env=env, stderr=subprocess.PIPE, text=True, **more)

    def run_it(self, *args, **more):
        """The code, and the versions that ran."""
        before = len(self.ran())
        process = self.begin(*args, **more)
        self.said = process.communicate(timeout=10)[1]
        return process.returncode, self.ran()[before:]

    def ran(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def wait_for(self, *lines):
        end = time.monotonic() + 10
        while self.ran() != list(lines):
            self.assertLess(time.monotonic(), end, self.ran())
            time.sleep(0.01)

    def test_highest_with_a_mark(self):
        # The other tests install the oldest first. On tmpfs readdir then
        # happens to return the highest first, even without a comparison.
        self.version(10, "", "opened")
        self.version(9, "", "opened")
        self.version(11)
        self.version(12, "", "failed")
        self.assertEqual(self.run_it("a b", ""), (0, ["10 a b "]))

    def test_other_names_are_no_versions(self):
        self.version(1, "", "opened")
        for name in ("02", "3.part", "x", "+4", "-5", "18446744073709551616"):
            self.version(name, "", "opened", "chosen")
        (self.app / "versions/6").mkdir()  # Unpacking has stopped before its start.sh.
        self.path(6, "chosen").touch()
        self.path(7, "opened").touch()
        before = self.marks()
        self.assertEqual(self.run_it(), (0, ["1"]))
        self.assertEqual(self.marks(), before)

    def test_nothing_to_start(self):
        code, ran = self.run_it()
        self.assertEqual((code, ran), (1, []))
        self.assertIn("Lalia is not complete. Unpack the download again.", self.said)
        (self.app / "versions").rmdir()
        self.assertEqual(self.run_it(), (1, []))

    def test_without_marks_the_highest_folder(self):
        self.version(1, "", "failed")
        self.version(2, "exit 3", "failed")
        self.assertEqual(self.run_it(), (3, ["2"]))
        self.assertEqual(self.marks(), ["1.failed", "2.failed"])

    def test_end_in_order(self):
        self.version(1, "", "opened")
        self.version(2, "exit 0", "chosen")
        for _ in range(2):
            self.assertEqual(self.run_it(), (0, ["2 older"]))
        self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_goes_back(self):
        for end, code in {"exit 1": 1, "exit 75": 75, "kill -SEGV $$": 139, "kill -KILL $$": 137}.items():
            with self.subTest(end):
                self.setUp()
                self.version(1, "exit 4", "opened")
                self.version(2, end, "chosen")
                for _ in range(2):  # Only version 1 may put 2 aside.
                    self.assertEqual(self.run_it("x"), (4, ["2 older x", f"1 after 2:{code} x"]))
                self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_goes_back_over_several(self):
        self.version(1, "exit 1", "chosen")
        self.version(2, "exit 1", "chosen")
        self.version(3, "exit 1", "chosen")
        self.assertEqual(self.run_it(), (1, ["3 older", "2 older after 3:1", "1 after 3:1 2:1"]))

    def test_no_older_one(self):
        self.version(1, "exit 1")  # Never wanted, so nobody goes back to it.
        self.version(2, "exit 5", "chosen")
        self.assertEqual(self.run_it(env={"LALIA_OLDER": "1", "LALIA_FAILED": "9:1"}), (5, ["2"]))
        self.assertEqual(self.marks(), ["2.chosen"])

    def test_opened_ends_the_way_back(self):
        self.version(1, "", "opened")
        # It opens itself, or another copy of it does.
        self.version(2, 'touch "$me.opened"; exit 6', "chosen")
        self.assertEqual(self.run_it(), (6, ["2 older"]))
        self.assertEqual(self.run_it(), (6, ["2"]))
        self.assertEqual(self.marks(), ["1.opened", "2.chosen", "2.opened"])

    def test_failed_is_not_wanted(self):
        self.version(1, "", "opened")
        self.version(2, "", "failed")
        self.assertEqual(self.run_it(), (0, ["1"]))
        self.path(2, "chosen").touch()  # As an archive or "Try again" brings it.
        self.assertEqual(self.run_it(), (0, ["2 older"]))
        self.path(2, "chosen").unlink()  # The way out in READ ME.txt, for a version that hangs.
        self.assertEqual(self.run_it(), (0, ["1"]))

    def test_needs_no_right_to_write(self):
        self.version(1, "", "opened")
        self.version(2, "exit 1", "chosen")
        folder = self.app / "versions"
        folder.chmod(0o555)
        self.addCleanup(folder.chmod, 0o755)
        self.assertEqual(self.run_it(), (0, ["2 older", "1 after 2:1"]))

    def test_moved(self):
        self.version(1, "", "opened")
        self.assertEqual(self.run_it(), (0, ["1"]))
        self.app = self.app.rename(self.top / "another place's \"é\" $x")
        self.assertEqual(self.run_it(cwd="/"), (0, ["1"]))
        (self.top / "link").symlink_to(self.app / "lalia")
        self.assertEqual(subprocess.run([self.top / "link"]).returncode, 0)
        self.assertEqual(self.ran(), ["1"] * 3)

    def test_two_at_once(self):
        self.version(1, "", "opened")
        self.version(2, f'until [ -e "{self.top}/go" ]; do sleep 0.01; done; exit 1', "chosen")
        both = self.begin(), self.begin()
        self.wait_for("2 older", "2 older")
        (self.top / "go").touch()
        for one in both:
            one.communicate(timeout=10)
            self.assertEqual(one.returncode, 0)
        self.assertEqual(sorted(self.ran()), ["1 after 2:1", "1 after 2:1", "2 older", "2 older"])

    def ends_with_sigterm(self, body, code):
        self.version(1, "", "opened")
        self.version(2, body, "chosen")
        one = self.begin()
        self.wait_for("2 older")
        time.sleep(0.2)  # The line in the log comes before the body.
        one.send_signal(signal.SIGTERM)
        one.communicate(timeout=10)
        self.assertEqual((one.returncode, self.ran(), self.marks()), (code, ["2 older"], ["1.opened", "2.chosen"]))

    def test_sigterm_that_the_version_handles(self):
        self.ends_with_sigterm("trap 'exit 7' TERM; while :; do sleep 0.01; done", 7)

    def test_sigterm_that_ends_the_version(self):
        self.ends_with_sigterm("exec sleep 30", 128 + signal.SIGTERM)

    def test_only_the_version_hears_sigterm(self):
        self.version(1, "", "opened")
        self.version(2, "kill -TERM $$", "chosen")
        self.assertEqual(self.run_it(), (128 + signal.SIGTERM, ["2 older"]))
        self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_the_starter_is_killed(self):
        self.version(1, "", "opened")
        self.version(2, f'until [ -e "{self.top}/go" ]; do sleep 0.01; done; echo end >> "{self.log}"; exit 1', "chosen")
        one = self.begin()
        self.wait_for("2 older")
        one.kill()
        one.wait()
        (self.top / "go").touch()
        self.wait_for("2 older", "end")
        one.stderr.close()
        self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_nobody_hands_on_an_ignored_signal(self):
        self.version(1, "", "opened")
        self.version(2, "exit 1", "chosen")
        ignore = {"preexec_fn": lambda: signal.signal(signal.SIGCHLD, signal.SIG_IGN)}
        self.assertEqual(self.run_it(**ignore), (0, ["2 older", "1 after 2:1"]))

    def test_opened_leaves_no_starter(self):
        self.version(1, 'exec sleep 30', "opened")
        one = self.begin()
        self.wait_for("1")
        time.sleep(0.2)
        self.assertIn("sleep", Path(f"/proc/{one.pid}/cmdline").read_text())
        one.kill()
        one.communicate()


FAULTS = {
    "the first instead of the highest": ("(any && version < *found)", "any"),
    "the older one may be the same": ("version >= *limit", "version > *limit"),
    "a folder without start.sh counts": ('!has(version, "/start.sh") || ', ""),
    "opened is no mark": ('!has(version, ".opened") && !has(version, ".chosen")', '!has(version, ".chosen")'),
    "chosen is no mark": ('!has(version, ".opened") && !has(version, ".chosen")', '!has(version, ".opened")'),
    "arguments are lost": ("i < count; i++", "i < 1; i++"),
    "nobody hears of the older one": ("if (older) setenv", "if (0) setenv"),
    "the older one is always announced": ("if (older) setenv", "setenv"),
    "the variable comes from outside": ('unsetenv("LALIA_OLDER");', ""),
    "nobody hears which version failed": ('setenv("LALIA_FAILED", failed, 1);', ""),
    "the failed version comes from outside": ('unsetenv("LALIA_FAILED");', ""),
    "SIGTERM is not passed on": ("kill(child, SIGTERM);", ""),
    "it goes back after SIGTERM": (" || told", ""),
    "a version that SIGTERM ends has failed": ("WTERMSIG(status) == SIGTERM) *told = true", "0) *told = true"),
    "a signal is an end in order": ("128 + WTERMSIG(status)", "0"),
    "it goes back after an end in order": ("if (code == 0 || ", "if ("),
    "it goes back after opened": (' || has(version, ".opened")) return code', ") return code"),
    "it goes back to nothing": (" || !back", ""),
    "only the last one is named": ("size_t length = strlen(failed);", "size_t length = 0;"),
    "an opened version is watched": ('while (!has(version, ".opened"))', "while (1)"),
    "without marks nothing starts": (" || highest(NULL, false, &version)", ""),
    "SIGCHLD stays ignored": ("signal(SIGCHLD, SIG_DFL);", ""),
    "it looks where it was started": ('readlink("/proc/self/exe", versions, sizeof versions)',
                                      '(ssize_t)strlen(strcpy(versions, "./lalia"))'),
}


def red():
    """The tests that fail."""
    with open(os.devnull, "w") as nowhere:
        result = unittest.TextTestRunner(stream=nowhere).run(unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__]))
    return sorted({str(test).split()[0] for test, _ in result.failures + result.errors})


def without(folder, number, old, new):
    """The tests that fail when NEW stands for OLD."""
    global program
    program = folder / f"fault-{number}"
    source = program.with_suffix(".c")
    source.write_text((HERE / "linux.c").read_text().replace(old, new))
    subprocess.run(["cc", "-static", "-Os", "-w", "-o", program, source], check=True)
    return red()


def faults(folder):
    if red():
        raise SystemExit("FAILED: the tests are red without a fault")
    source, bad = (HERE / "linux.c").read_text(), 0
    for old, _ in FAULTS.values():
        if source.count(old) != 1:
            raise SystemExit(f"FAILED: not once in linux.c: {old}")
    # Side by side, because most faults are only seen after a time limit. The last
    # one is none: if it is red, the machine is too busy to say anything.
    with ProcessPoolExecutor(len(FAULTS) + 1) as at_once:
        runs = [at_once.submit(without, folder, number, *fault) for number, fault in enumerate(FAULTS.values())]
        control = at_once.submit(without, folder, len(FAULTS), "", "")
        for name, run in zip(FAULTS, runs):
            seen = run.result()
            print(f"{'red' if seen else 'NOT SEEN'}: {name}: {', '.join(seen)}", flush=True)
            bad += not seen
        if seen := control.result():
            raise SystemExit(f"FAILED: red without a fault under load: {', '.join(seen)}")
    raise SystemExit(f"FAILED: {bad} faults were not seen" if bad else 0)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        program = Path(folder, "lalia")
        build(HERE / "linux.c", program)
        if sys.argv[1:] == ["--faults"]:
            faults(Path(folder))
        unittest.main()
