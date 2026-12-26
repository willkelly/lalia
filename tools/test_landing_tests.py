"""A new test is noticed, and so are a test fewer, a silent skip and a line that fits nothing."""
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import tomllib
import unittest

from landing_tests import LIST, counted, existing, known_red, problems, silent, verdict, written

TREE = {
    "Cargo.toml": '[workspace]\nmembers = ["one"]\n',
    "one/Cargo.toml": '[package]\nname = "one"\n[features]\ndefault = ["on"]\non = []\nhidden = []\n[[test]]\nname = "named"\n',
    "one/tests/new.rs": "#[test]\nfn cargo_finds_it() {}\n",
    "one/tests/folder/main.rs": "#[test]\nfn nobody_runs_it() {}\n",
    "one/tests/support/help.rs": "#[test]\nfn belongs_to_a_file() {}\n",
    "outside/lib.rs": "#[cfg(test)]\nmod tests {}\n",
    "outside/plain.rs": "fn main() {}\n",
    "tool/test_a.py": "", "tool/b-test.py": "", "tool/c.py": "",
    "web/d.test.mjs": "", "web/e.mjs": "", "native/f_test.cc": "", "app/test/g_test.dart": "",
}
FOUND = {"feature one/hidden", "file outside/lib.rs", "file tool/test_a.py", "file tool/b-test.py",
         "file web/d.test.mjs", "file native/f_test.cc", "file app/test/g_test.dart",
         "test in a manifest, no suite sees it: one named",
         "test in a folder, no suite sees it: one/tests/folder/main.rs"}
# Real lines of each runner, and what they mean.
OUTPUTS = {
    "test killed ... ignored, started by another\n"
    "test result: ok. 29 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.12s\n"
    "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n":
        (31, 1, {"started by another"}),
    "test_a (test_a.A.test_a) ... skipped 'X is needed'\ntest_b (test_a.A.test_b) ... ok\n"
    "Ran 2 tests in 16.671s\n\nOK (skipped=1)\n": (1, 1, {"X is needed"}),
    "ℹ tests 9\nℹ pass 9\nℹ fail 0\nℹ skipped 0\n": (9, 0, set()),
    "00:01 +1: a\n  Skip: Y is not set\n31:37 +1990 ~96: All tests passed!\n": (1990, 96, {"Y is not set"}),
    "00:09 +12: All tests passed!\n": (12, 0, set()),
}


class LandingTests(unittest.TestCase):
    def test_every_kind_is_found(self):
        with TemporaryDirectory() as folder:
            for name, text in TREE.items():
                path = Path(folder, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            self.assertEqual(existing(Path(folder), list(TREE)), FOUND)

    def test_nothing_is_forgotten_and_nothing_is_stale(self):
        self.assertEqual(problems(FOUND, list(FOUND)), [])
        for item in FOUND:
            self.assertEqual(problems(FOUND, list(FOUND - {item})), [f"in no list: {item}"])
            self.assertEqual(problems(FOUND - {item}, list(FOUND)), [f"fits nothing: {item}"])

    def test_a_select_without_a_row_needs_a_reason(self):
        # Two processes ran the same text, and only one of them got a row.
        lines = ["0\tSELECT a", "0\tSELECT b", "0\tWITH c AS (SELECT a) DELETE FROM a", "0\tSELECT a", "1\tSELECT a"]
        self.assertEqual(silent(lines, []), ["in no list: SELECT b"])
        self.assertEqual(silent(lines, ["SELECT b"]), [])
        self.assertEqual(silent(lines, ["SELECT b", "SELECT c"]), ["no longer needed: SELECT c"])
        # The reason is over once the text gives a row.
        self.assertEqual(silent(lines, ["SELECT a", "SELECT b"]), ["no longer needed: SELECT a"])
        self.assertEqual(silent([], []), ["no SELECT ran"])

    def test_only_the_exact_numbers_are_green(self):
        for output, (passed, skipped, reasons) in OUTPUTS.items():
            self.assertEqual(counted(output), (passed, skipped, reasons))
            suite, known = {"passed": passed, "skipped": skipped}, {f"skip {r}": "" for r in reasons}
            self.assertEqual(verdict(suite, 0, output, known), [])
            self.assertEqual(len(verdict(suite, 1, output, known)), 1)
            for word in suite:
                for by in (-1, 1):
                    self.assertEqual(len(verdict(suite | {word: suite[word] + by}, 0, output, known)), 1)
            self.assertEqual(len(verdict(suite, 0, output, {})), len(reasons))

    def test_a_known_fault_is_known_only_at_its_place(self):
        failure = "01:00 +1 -1: t [E]\n  Property failed. Origin: file:///x/app/test/n_test.dart:{}:9\n"
        end = "02:00 +41 -{}: Some tests failed.\n"
        suite = {"passed": 42, "skipped": 0, "known_red": {"app/test/n_test.dart:813": "old"}}
        self.assertEqual(verdict(suite, 1, failure.format(813) + end.format(1), {}), [])
        self.assertEqual(known_red(suite, failure.format(813) + end.format(1)), ["app/test/n_test.dart:813"])
        # Another place, a second failure that names none, a test fewer, another exit code, no such list.
        for places, count, code, changed in (([814], 1, 1, {}), ([813, 521], 2, 1, {}), ([813], 2, 1, {}),
                                             ([813], 1, 1, {"passed": 43}), ([813], 1, 137, {}), ([813], 1, 1, {"known_red": {}})):
            output = "".join(failure.format(place) for place in places) + end.format(count)
            self.assertNotEqual(verdict(suite | changed, code, output, {}), [], (places, count, code, changed))
        # One test with two places does not pay for another without any.
        two = failure.format(813) + failure.format(813).split("\n", 1)[1] + "01:01 +1 -2: u [E]\n"
        self.assertNotEqual(verdict(suite, 1, two + end.format(2), {}), [])

    def test_a_skip_without_a_reason_is_red(self):
        output = "test a ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured\n"
        self.assertEqual(verdict({"passed": 0, "skipped": 1}, 0, output, {}), ["skipped tests without a reason"])

    def test_sound_needs_every_case_and_a_successful_command(self):
        suite = tomllib.loads(LIST.read_text())["suite"]["sound"]
        files = [f"file {name}" for name in suite["files"]]
        apm = "file backend/voice/apm_test.cc"
        self.assertEqual(problems(set(files) - {apm}, files), [f"fits nothing: {apm}"])
        # A build can fail even after printing every pass. Exercise the command
        # in the list so a shell command that hides that exit fails here too.
        with TemporaryDirectory() as folder:
            cmake = Path(folder, "cmake")
            cmake.write_text("""#!/bin/sh
[ "$*" = "--build app/build/linux/x64/release --target check_voice" ] || exit 2
printf '%s' "$OUTPUT"
exit "$STATUS"
""")
            cmake.chmod(0o755)

            def result(output, code=0):
                env = dict(os.environ, PATH=f"{folder}:{os.environ['PATH']}", OUTPUT=output, STATUS=str(code))
                run = subprocess.run(["bash", "-c", suite["command"]], cwd=folder, env=env, text=True,
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                return verdict(suite, run.returncode, run.stdout, {})

            passed = "# pass 1\n"
            whole = passed * (19 + 6)
            self.assertEqual(result(whole), [])
            self.assertEqual(result(whole.removeprefix(passed)), ["24 passed, the list says 25"])
            self.assertEqual(result(whole, 1), ["exit 1"])
            unchecked = "apm_test: 1 case NOT CHECKED: strong_noise_suppression\n"
            self.assertEqual(result(whole + unchecked), ["output contains 'NOT CHECKED'"])

    def test_numbers_are_written_for_one_suite_only(self):
        text = LIST.read_text()
        before = tomllib.loads(text)
        for name in before["suite"]:
            after = tomllib.loads(written(text, name, 12345, 678))
            self.assertEqual((after["suite"][name].pop("passed"), after["suite"][name].pop("skipped")), (12345, 678))
            expected = tomllib.loads(text)
            del expected["suite"][name]["passed"], expected["suite"][name]["skipped"]
            self.assertEqual(after, expected)


if __name__ == "__main__":
    unittest.main()
