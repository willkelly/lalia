"""Focused playback gate checks: synthetic transcripts and native queue samples."""

import contextlib
import io
import math
import os
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import unittest


tool = Path(__file__).resolve().parent
player = runpy.run_path(tool / "linux-player.py")
exercise = player["exercise"]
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
                            "-I", tool.parent / "app/player", tool / "card-delay-test.cc",
                            *shlex.split(flags), "-o", test], check=True)
            subprocess.run([test], check=True, env=dict(
                os.environ, GST_REGISTRY_1_0=f"{scratch}/registry.bin",
                GST_PLUGIN_SYSTEM_PATH_1_0="", GST_PLUGIN_PATH_1_0="", G_DEBUG="fatal-criticals"))


class FilmSocket(unittest.TestCase):
    def test_partial_header_close_and_replaced_pull(self):
        flags = subprocess.check_output(
            ["pkg-config", "--cflags", "--libs", "gstreamer-app-1.0"], text=True)
        with tempfile.TemporaryDirectory() as scratch:
            test = Path(scratch) / "film-socket-test"
            subprocess.run(["clang++", "-std=c++17", "-Wall", "-Werror",
                            "-I", tool.parent / "app", tool / "film-socket-test.cc",
                            *shlex.split(flags), "-o", test], check=True)
            subprocess.run([test], check=True, env=dict(
                os.environ, GST_REGISTRY_1_0=f"{scratch}/registry.bin",
                GST_PLUGIN_SYSTEM_PATH_1_0="", GST_PLUGIN_PATH_1_0="", G_DEBUG="fatal-criticals"))


class Voices(unittest.TestCase):
    def test_the_test_film_itself_must_have_all_channels(self):
        with tempfile.TemporaryDirectory() as scratch:
            film = Path(scratch) / "surround"
            player["surround_film"](film, "flac", "5.1")
            with self.assertRaisesRegex(RuntimeError, "could not make a 7.1 test film"):
                player["check_surround_film"](film, "7.1")
            film.write_bytes(b"broken")
            with self.assertRaisesRegex(RuntimeError, "could not make a 5.1 test film"):
                player["check_surround_film"](film, "5.1")

    def check(self, mix):
        tones = player["VOICES"]
        samples = [round(sum(mix[name] * math.sin(math.tau * tones[name] * n / 48000) for name in mix))
                   for n in range(24000)]
        with contextlib.redirect_stdout(io.StringIO()):
            player["check_voices"](samples, 1024, player["LAYOUTS"]["7.1"])

    def test_a_lost_channel_is_found(self):
        whole = dict.fromkeys(player["VOICES"], 3000)
        self.check(whole)
        self.check(whole | {"LFE": 0, "BL": 1500, "FC": 2100})
        for name, strength in ("BR", 0), ("SL", 300), ("FC", 1000):
            with self.assertRaisesRegex(RuntimeError, f"lost {name}:"):
                self.check(whole | {name: strength})


class Pitch(unittest.TestCase):
    def check(self, *parts, gap=.35):
        # Each part of the recording: how long it is, and where in the tone it
        # begins. Without a place it is silent.
        samples = [0 if at is None else round(20000 * math.sin(math.tau * 440 * (at + n / 48000)))
                   for seconds, at in parts for n in range(round(seconds * 48000))]
        with contextlib.redirect_stdout(io.StringIO()):
            player["check_pitch"](samples, 4096, gap=gap)

    def test_waits_pass_and_faults_do_not(self):
        whole = (.1, None), (2.6, 0), (.5, None)
        self.check(*whole)
        self.check((.1, None), (1, 0), (.15, None), (.8, 1.15), (.15, None), (.5, 2.1), (.5, None))
        # The longest wait that a busy machine explains is none on another one.
        with self.assertRaisesRegex(player["Late"], "silent for 0.02 s"):
            self.check((1, 0), (.02, None), (1.6, 1.02), gap=0)
        for seconds, gap in (2.61, .35), (2.63, 0):
            self.check((seconds, 0), (.5, None), gap=gap)
        with self.assertRaisesRegex(player["Late"], "takes 2.61 s"):
            self.check((2.61, 0), (.5, None), gap=0)
        for fault, parts in (
            ("silent for 0.40 s", [(1, 0), (.4, None), (1.2, 1.4)]),
            ("silent for 0.40 s", [(1, 0), (.2, None), (.5, 1.2), (.2, None), (1, 1.9)]),
            # Half a wave is lost.
            ("keep its pitch", [(1, 0), (1.6, 1 + .5 / 440)]),
            ("keep its pitch", [(.9, 0)]),
            ("takes 2.40 s", [(2.4, 0), (.5, None)]),
            ("takes 2.00 s", [(1, 0), (.2, None), (.8, 1.2)]),
            # Its start is played twice.
            ("takes 2.75 s", [(.04, 0), (.05, None), (2.66, 0)]),
        ):
            with self.subTest(parts=parts), self.assertRaisesRegex(RuntimeError, fault):
                self.check(*parts)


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
