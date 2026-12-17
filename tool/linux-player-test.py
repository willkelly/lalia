"""Focused playback gate checks: synthetic transcripts and native queue samples."""

import contextlib
import io
import os
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import unittest


tool = Path(__file__).resolve().parent
exercise = runpy.run_path(tool / "linux-player.py")["exercise"]
frozen = "froze host preroll"
synced = "both in_sync"
control = "host delay control passed"
moving = "advancing late host first -> second; PTS 1200000000"


def failure(pts):
    return ("FAIL: Bad state: Displayed frame out of sync: "
            f"player 1 revision 2 PTS {pts} ns; diagnostic")


class NativeCardDelay(unittest.TestCase):
    def test_drops_clear_and_overflow(self):
        flags = subprocess.check_output(
            ["pkg-config", "--cflags", "--libs", "gstreamer-1.0"], text=True)
        with tempfile.TemporaryDirectory() as scratch:
            test = Path(scratch) / "card-delay-test"
            subprocess.run(["clang++", "-std=c++14", "-Wall", "-Werror",
                            "-I", tool.parent / "app/linux/runner", tool / "card-delay-test.cc",
                            *shlex.split(flags), "-o", test], check=True)
            subprocess.run([test], check=True, env=dict(
                os.environ, GST_REGISTRY_1_0=f"{scratch}/registry.bin",
                GST_PLUGIN_SYSTEM_PATH_1_0="", GST_PLUGIN_PATH_1_0="", G_DEBUG="fatal-criticals"))


class Transcript(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.runner = Path(root.name) / "runner"
        self.runner.write_text(f"""#!{sys.executable}
import os, sys
for line in os.environ["TRANSCRIPT"].splitlines():
    stream = sys.stderr if line.startswith("FAIL:") else sys.stdout
    print("watch_check: " + line, file=stream, flush=True)
sys.exit(int(os.environ["STATUS"]))
""")
        self.runner.chmod(0o700)

    def verify(self, fault, lines, status=1):
        env = dict(os.environ, LALIA_PLAYER_FIXTURE=str(self.runner),
                   TRANSCRIPT="\n".join(lines), STATUS=str(status))
        with contextlib.redirect_stdout(io.StringIO()):
            exercise(self.runner, env, "watch_check", None, fault=fault)

    def test_only_the_identified_host_failure_counts(self):
        for fault, evidence, error, wrong in [
            ("freeze", [frozen, synced], failure(0), [
                [synced, failure(0)], [frozen, failure(0)], [synced, frozen, failure(0)],
                [synced, control, moving, failure(1200000000)], [frozen, synced, failure(40)],
            ]),
            ("lag", [synced, control, moving], failure(1200000000), [
                [frozen, synced, failure(0)], [synced, control, moving, failure(0)],
                [synced, control, failure(1200000000)],
                [moving, synced, control, failure(1200000000)],
                [synced, control, moving.replace("1200", "1160"), failure(1200000000)],
                [synced, control, moving, failure(1240000000)],
                [control, synced, moving, failure(1200000000)],
                [synced, moving, failure(1200000000)],
                [synced, moving, control, failure(1200000000)],
            ]),
        ]:
            correct = [*evidence, error]
            self.verify(fault, correct)
            with self.subTest(fault=fault, status=0), self.assertRaises(RuntimeError):
                self.verify(fault, correct, status=0)
            for lines in [
                *wrong, [], [*correct, "PASS"], [*correct, error],
                [*evidence, error.replace("player 1", "player 2")],
                [*evidence, error.replace("revision 2", "revision 3")],
                [*evidence, "FAIL: Bad state: Missing displayed frame evidence"],
            ]:
                with self.subTest(fault=fault, lines=lines), self.assertRaises(RuntimeError):
                    self.verify(fault, lines)


if __name__ == "__main__":
    unittest.main()
