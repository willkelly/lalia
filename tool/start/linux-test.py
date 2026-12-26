#!/usr/bin/env python3
"""The starter of the Linux download, with small scripts as versions. The rules are in doc/design/releases.md.

    python3 tool/start/linux-test.py [--faults]

With --faults each rule is taken out once, in a copy, and a test must turn red.
"""
from concurrent.futures import ProcessPoolExecutor
import ctypes
import hashlib
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).parent
program = None  # The built starter.
PR_SET_PDEATHSIG = 1
PR_SET_CHILD_SUBREAPER = 36
libc = ctypes.CDLL(None, use_errno=True)


def build(source, out):
    subprocess.run(["cc", "-static", "-Os", "-Wall", "-Wextra", "-Werror", "-o", out, source], check=True)


def prctl(option, value):
    if libc.prctl(option, value, 0, 0, 0):
        raise OSError(ctypes.get_errno(), f"prctl({option})")


def stop(process, *, finished=False):
    # The leader is still ours (even if dead): don't reap it before killing its
    # private group. A version can hold the pipes open after the starter dies.
    if process.returncode is None:
        os.killpg(process.pid, signal.SIGKILL)
        _, error = process.communicate()
        adopted = []
        try:
            while True:
                adopted.append(os.waitpid(-process.pid, 0))
        except ChildProcessError:
            pass
        if finished and adopted:
            raise AssertionError(f"starter left children behind: {adopted}")
        return error.decode()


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
    @classmethod
    def setUpClass(cls):
        # A version outlives a killed starter. Reap it here, also in each pool worker.
        prctl(PR_SET_CHILD_SUBREAPER, 1)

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
        # Record an illegal repeat, then stop it before a faulty starter can
        # keep forking the same failing version. Each start has its own history.
        (folder / "start.sh").write_text(
            f'me=${{0%/start.sh}}\necho "{name}${{LALIA_OLDER:+ older}}${{LALIA_FAILED:+ after $LALIA_FAILED}}${{1:+ $*}}" >> "{self.log}"\n'
            f'case " $LALIA_FAILED" in *" {name}:"*) exit 0 ;; esac\n{body}\n')
        for mark in marks:
            self.path(name, mark).touch()

    def path(self, name, mark):
        return self.app / f"versions/{name}.{mark}"

    def marks(self):
        return sorted(p.name for p in (self.app / "versions").iterdir() if not p.is_dir())

    def begin(self, *args, link=None, ignore_child=False, **more):
        owner = os.getpid()

        def prepare():
            # If this worker dies there is no unittest cleanup. Its pipe writers
            # close (releasing blocked versions); the starter itself must die too.
            prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
            if os.getppid() != owner:
                os._exit(1)
            if ignore_child:
                signal.signal(signal.SIGCHLD, signal.SIG_IGN)

        # No window may open in a test.
        env = {key: value for key, value in os.environ.items() if "DISPLAY" not in key} | more.pop("env", {})
        process = subprocess.Popen([link or self.app / "lalia", *args], env=env, start_new_session=True, preexec_fn=prepare,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **more)
        self.addCleanup(stop, process)
        return process

    def ready(self, process):
        # Only the version writes to stdout, once it has set up its signal handling.
        if not select.select([process.stdout], [], [], 10)[0]:
            raise TimeoutError("version did not report ready")
        line = process.stdout.readline()
        self.assertTrue(line, self.ran())
        return int(line)

    def release(self, process):
        process.stdin.write(b"go\n")
        process.stdin.flush()

    def finish(self, process, *, sent_term=False):
        # Keep stdin open while waiting for SIGTERM. Keep the PID reserved
        # until stop(), also if the starter itself has died.
        fd = os.pidfd_open(process.pid)
        try:
            if not select.select([fd], [], [], 10)[0]:
                if sent_term:
                    self.fail("the version never received SIGTERM")
                raise TimeoutError("starter did not exit")
        finally:
            os.close(fd)
        self.said = stop(process, finished=True)
        return process.returncode

    def run_it(self, *args, **more):
        """The code, and the versions that ran."""
        before = len(self.ran())
        process = self.begin(*args, **more)
        code = self.finish(process)
        return code, self.ran()[before:]

    def ran(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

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
        self.assertEqual(self.finish(self.begin(link=self.top / "link")), 0)
        self.assertEqual(self.ran(), ["1"] * 3)

    def test_two_at_once(self):
        self.version(1, "", "opened")
        self.version(2, 'echo $$; read -r go; exit 1', "chosen")
        both = self.begin(), self.begin()
        for one in both:
            self.ready(one)
        self.assertEqual(self.ran(), ["2 older", "2 older"])
        for one in both:
            self.release(one)
        for one in both:
            self.assertEqual(self.finish(one), 0)
        self.assertEqual(sorted(self.ran()), ["1 after 2:1", "1 after 2:1", "2 older", "2 older"])

    def ends_with_sigterm(self, body, code):
        self.version(1, "", "opened")
        self.version(2, body + 'echo $$; read -r go', "chosen")
        one = self.begin()
        self.ready(one)
        self.assertEqual(self.ran(), ["2 older"])
        os.kill(one.pid, signal.SIGTERM)
        self.assertEqual((self.finish(one, sent_term=True), self.ran(), self.marks()), (code, ["2 older"], ["1.opened", "2.chosen"]))

    def test_sigterm_that_the_version_handles(self):
        self.ends_with_sigterm("trap 'exit 7' TERM; ", 7)

    def test_sigterm_that_ends_the_version(self):
        self.ends_with_sigterm("", 128 + signal.SIGTERM)

    def test_only_the_version_hears_sigterm(self):
        self.version(1, "", "opened")
        self.version(2, "kill -TERM $$", "chosen")
        self.assertEqual(self.run_it(), (128 + signal.SIGTERM, ["2 older"]))
        self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_the_starter_is_killed(self):
        self.version(1, "", "opened")
        self.version(2, f'echo $$; read -r go; echo end >> "{self.log}"; exit 1', "chosen")
        one = self.begin()
        child = self.ready(one)
        self.assertNotEqual(child, one.pid)
        self.assertEqual(self.ran(), ["2 older"])
        os.kill(one.pid, signal.SIGKILL)
        os.waitid(os.P_PID, one.pid, os.WEXITED | os.WNOWAIT)
        self.release(one)
        end = os.waitid(os.P_PID, child, os.WEXITED)
        self.assertEqual((end.si_code, end.si_status), (os.CLD_EXITED, 1))
        self.assertEqual(self.finish(one), -signal.SIGKILL)
        self.assertEqual(self.ran(), ["2 older", "end"])
        self.assertEqual(self.marks(), ["1.opened", "2.chosen"])

    def test_nobody_hands_on_an_ignored_signal(self):
        self.version(1, "", "opened")
        self.version(2, "echo $$; read -r go; exit 1", "chosen")
        one = self.begin(ignore_child=True)
        self.ready(one)
        ignored = Path(f"/proc/{one.pid}/status").read_text().split("SigIgn:")[1].split()[0]
        self.assertFalse(int(ignored, 16) & (1 << (signal.SIGCHLD - 1)))
        self.release(one)
        self.assertEqual((self.finish(one), self.ran()), (0, ["2 older", "1 after 2:1"]))

    def test_opened_leaves_no_starter(self):
        self.version(1, 'echo $$; read -r go', "opened")
        one = self.begin()
        self.assertEqual(self.ready(one), one.pid)
        self.assertEqual(self.ran(), ["1"])

    def test_cleanup_with_and_without_the_starter(self):
        # Abandon two blocked versions as an assertion failure would. One
        # starter is already dead; both groups must be gone, including zombies.
        self.version(1, "echo $$; read -r go", "chosen")
        both = self.begin(), self.begin()
        for one in both:
            self.assertNotEqual(self.ready(one), one.pid)
        os.kill(both[0].pid, signal.SIGKILL)
        os.waitid(os.P_PID, both[0].pid, os.WEXITED | os.WNOWAIT)
        self.doCleanups()
        for one in both:
            self.assertEqual(one.returncode, -signal.SIGKILL)
            with self.assertRaises(ChildProcessError):
                os.waitpid(-one.pid, os.WNOHANG)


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
    # Give the mutant a defined target when there is no older version.
    "it goes back to nothing": ("if (code == 0 || told || !back", "if (!back) older = version;\n    if (code == 0 || told"),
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
    if result.errors:
        raise RuntimeError(result.errors[0][1])
    return sorted({str(test).split()[0] for test, _ in result.failures})


def without(folder, number, old, new):
    """The tests that fail when NEW stands for OLD."""
    global program
    program = folder / f"fault-{number}"
    source = program.with_suffix(".c")
    source.write_text((HERE / "linux.c").read_text().replace(old, new))
    subprocess.run(["cc", "-static", "-Os", "-w", "-o", program, source], check=True)
    return hashlib.sha256(program.read_bytes()).hexdigest(), red()


def faults(folder):
    if red():
        raise SystemExit("FAILED: the tests are red without a fault")
    source, bad = (HERE / "linux.c").read_text(), 0
    for old, _ in FAULTS.values():
        if source.count(old) != 1:
            raise SystemExit(f"FAILED: not once in linux.c: {old}")
    # The last one has no fault. It must stay green under the same load.
    with ProcessPoolExecutor(len(FAULTS) + 1) as at_once:
        runs = [at_once.submit(without, folder, number, *fault) for number, fault in enumerate(FAULTS.values())]
        control = at_once.submit(without, folder, len(FAULTS), "", "")
        for name, run in zip(FAULTS, runs):
            digest, seen = run.result()
            print(f"{'red' if seen else 'NOT SEEN'}: {name}: {', '.join(seen)} ({digest})", flush=True)
            bad += not seen
        digest, seen = control.result()
        print(f"control: {digest}", flush=True)
        if seen:
            raise SystemExit(f"FAILED: red without a fault under load: {', '.join(seen)}")
    raise SystemExit(f"FAILED: {bad} faults were not seen" if bad else 0)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        program = Path(folder, "lalia")
        build(HERE / "linux.c", program)
        if sys.argv[1:] == ["--faults"]:
            faults(Path(folder))
        unittest.main()
