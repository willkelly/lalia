#!/usr/bin/env python3
"""A landing runs its tests through this list and through nothing else.

    python3 tools/landing_tests.py check                is every test run, or named with a reason?
    python3 tools/landing_tests.py run SUITE...         run suites and compare their numbers
    python3 tools/landing_tests.py selects FILE         did every SELECT of those runs give a row once?
    python3 tools/landing_tests.py write SUITE < LOG    take the numbers of a finished run
"""
from fnmatch import fnmatchcase
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
LIST = Path(__file__).with_name("landing-tests.toml")
TEST_FILE = re.compile(
    r"(^|/)test[-_][^/]*\.py$|(^|/)(test|[^/]*[-_.]test)\.(py|m?js|ts|cc|cpp|c|sh|dart|swift|kt)$"
    r"|(^|/)(integration_test|RunnerTests)/")
RUST_TEST = re.compile(r"#\[(?:\w+::)*test\b|#\[cfg\((?:all\(|any\()?test\b")
# How the runners of Rust, Python, node and Flutter count, and how they name a skipped test.
PASSED = [r"^test result: \w+\. (\d+) passed", r"^Ran (\d+) tests? in", r"^(?:#|ℹ) pass (\d+)",
          r"^\d+:\d+ \+(\d+)(?: ~\d+)?: All tests passed!"]
SKIPPED = [r"^test result: .* (\d+) ignored", r"^OK \(.*?skipped=(\d+)", r"^(?:#|ℹ) skipped (\d+)",
           r"^\d+:\d+ \+\d+ ~(\d+): All tests passed!"]
# A Flutter run that failed: passed, failed, skipped. And where in app/test a property failed.
FAILED = re.compile(r"^\d+:\d+ \+(\d+)(?: ~(\d+))? -(\d+): Some tests failed\.", re.M)
PLACE = re.compile(r"^\s+Property failed\. Origin: \S*/(app/test/\S+:\d+):\d+$", re.M)
REASONS = [r"^test .* \.\.\. ignored, (.+)$", r" \.\.\. skipped ['\"](.+)['\"]$", r"^\s+Skip: (.+)$", r"^. .* # SKIP (.+)$"]


def existing(root, files):
    """Features that are off by default, and test files. Cargo finds the test files of the workspace itself."""
    members = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["members"]
    found = set()
    for member in members:
        crate = tomllib.loads((root / member / "Cargo.toml").read_text())
        features = crate.get("features", {})
        hidden = set(features) - {"default", *features.get("default", [])}
        found |= {f"feature {crate['package']['name']}/{name}" for name in hidden}
        # The suites name the files of lalia-node one by one, by their file name.
        found |= {f"test in a manifest, no suite sees it: {member} {test.get('name')}" for test in crate.get("test", [])}
    for file in files:
        if file.endswith(".rs"):
            if re.search(r"/tests/[^/]+/main\.rs$", file):
                found.add(f"test in a folder, no suite sees it: {file}")
            elif not file.startswith(tuple(f"{m}/" for m in members)) and RUST_TEST.search((root / file).read_text()):
                found.add(f"file {file}")
        elif TEST_FILE.search(file):
            found.add(f"file {file}")
    return found


def problems(found, listed):
    """What nobody named, and names that fit nothing any more."""
    missing = [f"in no list: {item}" for item in sorted(found) if not any(fnmatchcase(item, p) for p in listed)]
    return missing + [f"fits nothing: {p}" for p in listed if not any(fnmatchcase(item, p) for item in found)]


def silent(lines, listed):
    """SELECTs that ran and never gave a row, though nobody said why, and names without such a SELECT."""
    gave = {}
    for line in lines:
        row, text = line.rstrip("\n").split("\t", 1)
        # A text that begins with WITH can write as well.
        if re.match(r"SELECT\b|WITH\b(?!.*\b(INSERT|UPDATE|DELETE)\b)", text):
            gave[text] = gave.get(text, False) or row == "1"
    if not gave:
        return ["no SELECT ran"]
    never = {text for text, row in gave.items() if not row}
    return [p.replace("fits nothing", "no longer needed") for p in problems(never, listed)]


def counted(output):
    """Passed, skipped, and the reasons of the skipped ones."""
    total = lambda patterns: sum(int(n) for p in patterns for n in re.findall(p, output, re.M))
    skipped = total(SKIPPED)
    # Python counts a skipped test as run.
    python = sum(int(n) for n in re.findall(SKIPPED[1], output, re.M))
    return total(PASSED) - python, skipped, {r for p in REASONS for r in re.findall(p, output, re.M)}


def known_red(suite, output):
    """The places of a run that failed, if every one of them is a known fault of the suite."""
    # What each failed test printed: exactly one place.
    end, places = FAILED.search(output), [PLACE.findall(test) for test in re.split(r"\[E\]$", output, flags=re.M)[1:]]
    known = suite.get("known_red", {})
    good = end and int(end[3]) == len(places) and all(len(p) == 1 and p[0] in known for p in places)
    return [p[0] for p in places] if good else []


def verdict(suite, code, output, not_run):
    """Everything that is wrong with a finished run, but for its known faults."""
    passed, skipped, reasons = counted(output)
    known = known_red(suite, output)
    if known:
        end = FAILED.search(output)
        passed, skipped = passed + int(end[1]) + len(known), skipped + int(end[2] or 0)
    wrong = [f"exit {code}"] if code != (1 if known else 0) else []
    wrong += [f"output contains {text!r}" for text in suite.get("reject", []) if text in output]
    for word, number in (("passed", passed), ("skipped", skipped)):
        if number != suite[word]:
            wrong.append(f"{number} {word}, the list says {suite[word]}")
    if skipped and not reasons:
        wrong.append("skipped tests without a reason")
    return wrong + [f"in no list: skip {r}" for r in sorted(reasons) if f"skip {r}" not in not_run]


def run(name, suite, not_run):
    print(f"SUITE {name}: {suite['command']}", flush=True)
    child = subprocess.Popen(["bash", "-c", suite["command"]], cwd=ROOT, text=True, errors="replace",
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    lines = []
    for line in child.stdout:
        print(line, end="", flush=True)
        lines.append(line)
    output = "".join(lines)
    wrong = verdict(suite, child.wait(), output, not_run)
    # A known fault is still red: the landing names it.
    known = [f"{place} = {suite['known_red'][place]}" for place in known_red(suite, output)]
    print(f"SUITE {name} " + ("RED: " + "; ".join(wrong) if wrong else "KNOWN RED: " + "; ".join(known) if known else "GREEN"),
          flush=True)
    return not wrong and not known


def written(text, name, passed, skipped):
    """The list with new numbers for one suite."""
    head = rf"(^\[suite\.{re.escape(name)}\]$(?:\n(?!\[).*)*?\npassed = )\d+(\nskipped = )\d+$"
    new, n = re.subn(head, rf"\g<1>{passed}\g<2>{skipped}", text, flags=re.M)
    if n != 1:
        raise SystemExit(f"no numbers for {name}")
    return new


def check(listed):
    """False if a test is missing, None where git does not know the files."""
    git = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT, text=True,
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    if git.returncode:
        print("NOT CHECKED here whether a test is in no list: this is a copy without git")
        return None
    files = [f for f in git.stdout.split("\0") if f and (ROOT / f).is_file()]
    wrong = problems(existing(ROOT, files), listed)
    print("\n".join(wrong) or "every test is run, or named with a reason")
    return not wrong


def main(arguments):
    text = LIST.read_text()
    data = tomllib.loads(text)
    suites, not_run = data["suite"], data["not_run"]
    listed = [f"file {p}" for suite in suites.values() for p in suite.get("files", [])]
    # A known fault goes with its test file.
    listed += [f"file {place.rpartition(':')[0]}" for suite in suites.values() for place in suite.get("known_red", {})]
    listed += [f"feature {p}" for p in data["features"]] + [p for p in not_run if not p.startswith("skip ")]
    match arguments:
        case ["check"]:
            good = check(listed)
            for item, reason in not_run.items():
                if reason.startswith("OPEN"):
                    print(f"not run: {item} = {reason}")
            return 0 if good else 1
        case ["run", *names] if names and set(names) <= set(suites):
            good = check(listed) is not False
            return 0 if all([run(name, suites[name], not_run) for name in names]) and good else 1
        case ["selects", file]:
            wrong = silent(Path(file).read_text().splitlines(), data["never_a_row"])
            print("\n".join(wrong) or "every SELECT gave a row, or is named with a reason")
            return 1 if wrong else 0
        case ["write", name] if name in suites:
            output = sys.stdin.read()
            passed, skipped, _ = counted(output)
            expected = {"passed": passed, "skipped": skipped, "reject": suites[name].get("reject", [])}
            wrong = verdict(expected, 0, output, not_run)
            if wrong or not re.search(rf"^SUITE {re.escape(name)} (GREEN|RED: (?!exit ))", output, re.M):
                print("; ".join(wrong) or f"this is no finished run of {name} that ended with exit 0")
                return 1
            LIST.write_text(written(text, name, passed, skipped))
            print(f"{name}: passed {suites[name]['passed']} -> {passed}, skipped {suites[name]['skipped']} -> {skipped}")
            return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
