#!/usr/bin/env python3
"""Does the peer history notice faults in the sync driver?

Changes the driver in one place at a time and runs one test against each
change. A mutant that the test does not notice shows where the history is
too narrow. All mutants are compiled into one test binary, in a scratch copy
of the source, and an environment variable selects one of them. The product
source is never touched.

A run without any mutant also writes down which mutants it came past. One
that no run came past behaves like the original, so it is reported as "not
reached" and is not run.

The history decides. What it does not catch by a message also runs against
the other tests of the same targets. "elsewhere" names the one that failed:
the history still has a gap there. A hang is no catch either, since nobody
can tell a lost step from a slow one. Its output is kept and printed.

    python3 tools/mutate_sync.py --work ../mutated --report ../report.tsv

Python standard library only. See `--help`; the list of accepted mutants is
mutate_sync.accepted, next to this file.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures
import dataclasses
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ACCEPTED = Path(__file__).with_name("mutate_sync.accepted")
SOURCES = Path("backend/node/src")
SKIPPED_FILES = {"observe.rs"}
# The file that receives the switch, and the call that reaches it.
SWITCH_FILE = SOURCES / "sync.rs"
SWITCH = "crate::sync::mutation"
HARNESS = Path("backend/node/tests/support/sync_evidence.rs")
# One batch with the given draws and the seed of the run, in place of all.
HARNESS_LINE = '    let only = std::env::var("LALIA_BATCH").ok();\n'
HISTORY = Path("backend/node/tests/sync_peers.rs")
# Few draws do not reach every command of every feature.
HISTORY_LINE = "    seen.check();\n"
TARGETS = ("sync_peers", "sync_dispatch", "sync_fanout")
TEST = ["-p", "lalia-node", *(word for t in TARGETS for word in ("--test", t))]
TEST_NAME = "commands_loss_and_restart"
MEMORY = 40 << 30
# A test that used no processor time for this long waits for something lost.
# One that waits for its turn on a full machine still gains some.
IDLE = 120

SWITCH_CODE = """
/// Only in the scratch copy that tools/mutate_sync.py builds.
#[allow(warnings)]
pub(crate) mod mutation {
    use std::io::Write;
    use std::sync::{LazyLock, Mutex, atomic::{AtomicBool, Ordering::Relaxed}};
    static ACTIVE: LazyLock<usize> =
        LazyLock::new(|| std::env::var("MUTANT").map_or(0, |v| v.parse().unwrap()));
    static LOG: LazyLock<Option<Mutex<std::fs::File>>> = LazyLock::new(|| {
        std::env::var_os("MUTANTS_REACHED").map(|p| Mutex::new(std::fs::File::create(p).unwrap()))
    });
    static SEEN: [AtomicBool; COUNT] = [const { AtomicBool::new(false) }; COUNT];
    fn reached(n: usize) {
        if !SEEN[n].load(Relaxed) && !SEEN[n].swap(true, Relaxed) {
            if let Some(log) = &*LOG {
                writeln!(log.lock().unwrap(), "{n}").unwrap();
            }
        }
    }
    pub fn on(n: usize) -> bool {
        reached(n);
        *ACTIVE == n
    }
    /// The changed boundary matters only where both sides are equal.
    pub fn less<T: PartialOrd + ?Sized>(n: usize, strict: bool, a: &T, b: &T) -> bool {
        if a == b {
            reached(n);
            return strict == (*ACTIVE == n);
        }
        a < b
    }
}
"""

# --- finding the places ---

OPEN, CLOSE = "([{", ")]}"
NOT_A_CALL = set(
    "let if else for while loop match return break continue use pub fn struct enum impl mod const "
    "static type async unsafe trait where extern move".split()
)
OBSERVING = re.compile(r"tracing::|\bobserver\b")
PREDICATES = "filter|find|retain|any|all|is_some_and|is_none_or|take_while|skip_while"


def mask(text: str) -> str:
    """Blank out comments and literals, keeping every offset."""
    token = re.compile(
        r"//[^\n]*|/\*.*?\*/|b?r(#*)\".*?\"\1|b?\"(?:\\.|[^\"\\])*\"|b?'(?:\\[^\n]{1,8}?|[^'\\\n])'",
        re.S,
    )
    return token.sub(lambda m: re.sub(r"[^\n]", " ", m[0]) if m[0][0] == "/" else "_" * len(m[0]), text)


@dataclasses.dataclass
class Mutant:
    file: Path
    start: int
    end: int
    kind: str
    line: int
    name: str = ""
    # (offset, length to replace, text); text may contain {n} for the number.
    edits: list = dataclasses.field(default_factory=list)


class Finder:
    def __init__(self, file: Path, text: str):
        self.file, self.text = file, text
        self.code = mask(text)
        self.pair = {}
        stack = []
        for i, c in enumerate(self.code):
            if c in OPEN:
                stack.append(i)
            elif c in CLOSE:
                j = stack.pop()
                self.pair[i], self.pair[j] = j, i
        self.mutants: list[Mutant] = []
        self.functions = self.find_functions()
        self.excluded = [
            (m.start(), self.pair[m.end() - 1])
            for m in re.finditer(r"#\[cfg\(not\(any\(test[^\n]*\n\s*mod \w+ \{", self.code)
        ]

    def find_functions(self):
        found = []
        for m in re.finditer(r"\bfn (\w+)", self.code):
            brace = self.until(m.end(), "{;")
            if self.code[brace] == "{":
                found.append((brace, self.pair[brace], m[1]))
        return found

    def until(self, i: int, stops: str) -> int:
        """The next of `stops` outside nested brackets, or the closing bracket."""
        while i < len(self.code):
            c = self.code[i]
            if c in stops or c in CLOSE:
                return i
            i = self.pair[i] + 1 if c in OPEN else i + 1
        return i

    def trim(self, a: int, b: int) -> tuple[int, int]:
        while a < b and self.code[a].isspace():
            a += 1
        while a < b and self.code[b - 1].isspace():
            b -= 1
        return a, b

    def split(self, a: int, b: int, separator: str) -> list[tuple[int, int]]:
        parts, i = [], a
        while i < b:
            if self.code[i] in OPEN:
                i = self.pair[i] + 1
            elif self.code.startswith(separator, i):
                parts.append((a, i))
                i = a = i + len(separator)
            else:
                i += 1
        return [self.trim(*p) for p in parts + [(a, b)]]

    def add(self, kind, a, b, edits):
        function = [f for f in self.functions if f[0] < a and b <= f[1]]
        if not function or any(x <= a < y for x, y in self.excluded):
            return
        if OBSERVING.search(self.code[a:b]) and len(self.code[a:b]) < 200:
            return
        shown = " ".join(self.text[a:b].split())
        shown = shown if len(shown) <= 90 else shown[:90].rstrip() + "…"
        name = f"{self.file.stem}::{function[-1][2]} {kind} `{shown}`"
        line = self.text.count("\n", 0, a) + 1
        self.mutants.append(Mutant(self.file, a, b, kind, line, name, edits))

    def statements(self):
        for m in re.finditer(r"[{};]\s*(?=[\w*])", self.code):
            a = m.end()
            word = re.match(r"\w*", self.code[a:])[0]
            if word in NOT_A_CALL:
                continue
            end = self.until(a, ";,")
            if end >= len(self.code) or self.code[end] != ";":
                continue
            body = self.code[a:end]
            assigns = re.match(r"[\w.*\[\]&]+\s*[-+]?= ", body)
            if not assigns and "(" not in body:
                continue
            if re.match(r"(ensure|bail|assert\w*)!", body) or OBSERVING.search(body.split("(")[0]):
                continue
            if re.match(r"\w+\s*\.\s*observer|state\s*\.\s*observer", body):
                continue
            if assigns and re.search(rf"\blet {word};", self.code[:a]):
                continue  # The compiler requires this value.
            wrap = [(a, 0, f"if !{SWITCH}::on({{n}}) {{ "), (end + 1, 0, " }")]
            self.add("delete", a, end + 1, wrap)

    def condition(self, a: int, b: int):
        """Negate every operand of && and ||."""
        a, b = self.trim(a, b)
        if a >= b:
            return
        for separator in ("&&", "||"):
            parts = self.split(a, b, separator)
            if len(parts) > 1:
                for part in parts:
                    self.condition(*part)
                return
        if self.code.startswith("let ", a):
            return
        if self.code[a] == "(" and self.pair[a] == b - 1:
            return self.condition(a + 1, b - 1)
        self.add("negate", a, b, [(a, 0, f"({SWITCH}::on({{n}}) ^ ("), (b, 0, "))")])

    def conditions(self):
        for m in re.finditer(r"\b(if|while) ", self.code):
            end = m.end()
            while True:
                end = self.until(end, "{=")
                if self.code[end] == "{" or self.code.startswith("=>", end):
                    break
                end += 2 if self.code[end : end + 2] == "==" else 1
            self.condition(m.end(), end)
        for m in re.finditer(r"\bensure!\(", self.code):
            self.condition(m.end(), self.until(m.end(), ","))
        for m in re.finditer(rf"\.(?:{PREDICATES})\((?:move )?\|", self.code):
            a = self.code.index("|", m.end()) + 1
            a, b = self.trim(a, self.pair[self.code.index("(", m.start())])
            if self.code[a] == "{":
                a, b = self.trim(a + 1, self.pair[a])
            if ";" not in self.code[a:b]:
                self.condition(a, b)
        # A condition with a name, or one that selects a value.
        for m in re.finditer(r"\blet \w+ = (?!if |match )", self.code):
            end = self.until(m.end(), ";")
            if len(self.split(m.end(), end, "&&")) > 1 or len(self.split(m.end(), end, "||")) > 1:
                self.condition(m.end(), end)
        for m in re.finditer(r"\)\s*\.then(_some)?\(", self.code):
            if re.search(r"[\s=]$", self.code[: self.pair[m.start()]]):
                self.condition(self.pair[m.start()], m.start() + 1)

    def boundaries(self):
        for m in re.finditer(r" (<=?|>=?) ", self.code):
            a, b = m.start(), m.end()
            while True:
                c = self.code[a - 1]
                if c in CLOSE:
                    a = self.pair[a - 1]
                elif c in OPEN + ",;|&!" or self.code[a - 2 : a] in ("= ",):
                    break
                elif re.search(r"\b(if|while|return)\s$", self.code[a - 8 : a]):
                    break
                else:
                    a -= 1
            while b < len(self.code):
                if self.code[b] in CLOSE + ",;{" or self.code[b : b + 2] in ("&&", "||"):
                    break
                b = self.pair[b] + 1 if self.code[b] in OPEN else b + 1
            a, b = self.trim(a, b)
            op = m[1]
            # a > b is !(a <= b); a >= b is !(a < b).
            sign = "!" if op[0] == ">" else ""
            strict = "true" if op in ("<", ">=") else "false"
            edits = [
                (a, 0, f"({sign}{SWITCH}::less({{n}}, {strict}, &("),
                (m.start(), len(m[0]), "), &("),
                (b, 0, ")))"),
            ]
            self.add("boundary", a, b, edits)

    def loops(self):
        for m in re.finditer(r"\bfor (?!<)[^;{}]*? in ", self.code):
            body = self.until(m.end(), "{")
            edits = [
                (m.start(), 0, "let mut first_{n} = true; "),
                (body + 1, 0, f" if std::mem::take(&mut first_{{n}}) && {SWITCH}::on({{n}}) {{ continue; }} "),
            ]
            self.add("skip first of", m.start(), body, edits)

    def arms(self):
        for m in re.finditer(r"\bmatch ", self.code):
            brace = self.until(m.end(), "{")
            i, end = brace + 1, self.pair[brace]
            while self.trim(i, end)[0] < end:
                while not self.code.startswith("=>", i):
                    i = self.pair[i] + 1 if self.code[i] in OPEN else i + 1
                pattern = self.trim(i + 2, end)[0]
                a = pattern
                if self.code[a] == "{":
                    b = i = self.pair[a] + 1
                    if self.code[self.trim(i, end)[0]] == ",":
                        i = self.trim(i, end)[0] + 1
                else:
                    b = self.until(a, ",")
                    i = b + 1
                    a, b = self.trim(a, b)
                if re.fullmatch(r"\{\s*\}|\(\)", self.code[a:b]):
                    continue
                self.add("empty arm", a, b, [(a, 0, f"{{ if {SWITCH}::on({{n}}) {{}} else {{ "), (b, 0, " } }")])

    def run(self) -> list[Mutant]:
        for find in (self.statements, self.conditions, self.boundaries, self.loops, self.arms):
            find()
        # A negation goes around a changed boundary, whose edit splits the text.
        self.mutants.sort(key=lambda m: (m.start, -m.end, m.kind != "negate", m.kind))
        return self.mutants


def find_mutants(root: Path) -> list[Mutant]:
    base = root / SOURCES
    files = [base / "sync.rs", *sorted((base / "sync").glob("*.rs"))]
    found = []
    for path in files:
        if path.name not in SKIPPED_FILES:
            found += Finder(path.relative_to(root), path.read_text()).run()
    seen = collections.Counter()
    for m in found:
        seen[m.name] += 1
        if seen[m.name] > 1:
            m.name += f" #{seen[m.name]}"
    return found


# --- one binary with all of them ---


def rewrite(text: str, mutants: list[tuple[int, Mutant]]):
    """Apply all edits. Returns the text and where each mutant ended up."""
    edits = []
    for n, m in mutants:
        for k, (at, length, new) in enumerate(m.edits):
            # At one offset, close inner constructs first and open outer ones first.
            closes = k > 0 and k == len(m.edits) - 1 and at >= m.end
            order = (0, -m.start, -n) if closes else (1, -m.end, n)
            edits.append((at, order, length, new.replace("{n}", str(n))))
    edits.sort()
    out, done, spans, size = [], 0, {}, 0
    marks = []
    for at, _, length, new in edits:
        out += [text[done:at], new]
        marks.append((at, len(new) - length))
        done = at + length
    out.append(text[done:])
    for n, m in mutants:
        first = sum(d for at, d in marks if at < m.start)
        last = sum(d for at, d in marks if at <= m.end)
        spans[n] = (m.start + first, m.end + last)
    return "".join(out), spans


def replace_file(path: Path, text: str):
    if not path.exists() or path.read_text() != text:
        path.write_text(text)


def innermost(spans: dict[int, tuple[int, int]], a: int, b: int) -> int | None:
    around = [(y - x, n) for n, (x, y) in spans.items() if x <= a and b <= y]
    return min(around)[1] if around else None


def build(work: Path, mutants: list[Mutant]) -> tuple[list[Path], dict[int, str]]:
    """Compile, leaving out what the compiler rejects. Returns the binaries and the rejects."""
    ignored = shutil.ignore_patterns(".git", "target", "app")
    work.mkdir(parents=True, exist_ok=True)
    for entry in ROOT.iterdir():
        if entry.is_dir() and entry.name in ("backend", "vendor"):
            shutil.copytree(entry, work / entry.name, ignore=ignored, dirs_exist_ok=True)
        elif entry.name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy2(entry, work / entry.name)
    harness = (ROOT / HARNESS).read_text()
    if HARNESS_LINE not in harness:
        sys.exit(f"{HARNESS}: side_by_side() has changed; adapt HARNESS_LINE")
    draws = (
        '    let given = std::env::var("MUTATE_DRAWS").ok().map(|v| v.parse().unwrap());\n'
        "    let (batches, draws) = given.map_or((batches, draws), |n| (1, n));\n"
    )
    replace_file(work / HARNESS, harness.replace(HARNESS_LINE, draws + HARNESS_LINE))
    history = (ROOT / HISTORY).read_text()
    if HISTORY_LINE not in history:
        sys.exit(f"{HISTORY}: the final check has changed; adapt HISTORY_LINE")
    unless = '    if std::env::var_os("MUTATE_DRAWS").is_none() {\n        seen.check();\n    }\n'
    replace_file(work / HISTORY, history.replace(HISTORY_LINE, unless))

    rejected: dict[int, str] = {}
    by_file = collections.defaultdict(list)
    for n, m in enumerate(mutants, 1):
        by_file[m.file].append((n, m))
    while True:
        spans = {}
        for file, inside in by_file.items():
            text, where = rewrite(
                (ROOT / file).read_text(), [(n, m) for n, m in inside if n not in rejected]
            )
            if file == SWITCH_FILE:
                text += SWITCH_CODE.replace("COUNT", str(len(mutants) + 1))
            replace_file(work / file, text)
            # The compiler counts bytes.
            spans[str(file)] = {
                n: (len(text[:a].encode()), len(text[:b].encode())) for n, (a, b) in where.items()
            }
        command = ["cargo", "test", "--offline", "--locked", "--release", *TEST, "--no-run"]
        result = subprocess.run(
            [*command, "--message-format=json"], cwd=work, stdout=subprocess.PIPE, text=True
        )
        messages = [json.loads(line) for line in result.stdout.splitlines() if line[:1] == "{"]
        if result.returncode == 0:
            built = {m["target"]["name"]: Path(m["executable"]) for m in messages if m.get("executable")}
            return [built[t] for t in TARGETS], rejected
        blamed = {}
        errors = [m["message"] for m in messages if m["reason"] == "compiler-message"]
        errors = [e for e in errors if e["level"] == "error" and e["spans"]]
        for error in errors:
            # The error can lie in an intact match arm, next to emptied ones.
            for primary in (True, False):
                found = [
                    innermost(spans.get(s["file_name"], {}), s["byte_start"], s["byte_end"])
                    for s in error["spans"]
                    if s["is_primary"] == primary
                ]
                if any(found):
                    blamed |= {n: error["message"].splitlines()[0] for n in found if n}
                    break
        if not blamed:
            for error in errors:
                print(error["rendered"], file=sys.stderr)
            sys.exit("the build failed outside any mutant")
        rejected.update(blamed)
        print(f"build: left out {len(blamed)} that cannot compile", flush=True)


# --- running ---


@dataclasses.dataclass
class Outcome:
    result: str  # passed, failed, crashed or hung
    seconds: float
    reason: str = ""
    output: str = ""


@dataclasses.dataclass
class Suite:
    """The history alone, with fewer draws, or all other tests of one target."""

    binary: Path
    draws: int | None = None

    def command(self) -> list:
        which = ["--exact", TEST_NAME] if self.draws else ["--skip", TEST_NAME]
        return [self.binary, *which, "--test-threads=1", "--nocapture"]

    def __str__(self):
        return f"{self.draws} draws" if self.draws else f"the other tests of {self.binary.name.rpartition('-')[0]}"


def used_time(group: int) -> int:
    """Processor time of a process group so far, with children that ended."""
    used = 0
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            # The name comes before the last bracket and can hold spaces.
            fields = stat.read_text().rpartition(")")[2].split()
        except (FileNotFoundError, ProcessLookupError):
            continue
        if int(fields[2]) == group:
            used += sum(map(int, fields[11:15]))
    return used


def wait(test: subprocess.Popen) -> int:
    used, since = -1, time.monotonic()
    while True:
        try:
            return test.wait(5)
        except subprocess.TimeoutExpired:
            now = used_time(test.pid)
        if now != used:
            used, since = now, time.monotonic()
        elif time.monotonic() - since > IDLE:
            os.killpg(test.pid, signal.SIGKILL)
            return test.wait()


class Runner:
    def __init__(self, args, scratch: Path):
        self.args, self.scratch = args, scratch
        self.pool = concurrent.futures.ThreadPoolExecutor(args.jobs)

    def one(self, suite: Suite, mutant: int, seed: int, limit: float, log: Path | None = None) -> Outcome:
        with tempfile.TemporaryDirectory(dir=self.scratch) as tmp:
            env = os.environ | {
                "TMPDIR": tmp,
                "MUTANT": str(mutant),
                "HEGEL_PHASES": "generate",
                "HEGEL_DATABASE": "disabled",
                "HEGEL_SEED": str(seed),
            }
            if suite.draws:
                env["MUTATE_DRAWS"] = str(suite.draws)
            if log:
                env["MUTANTS_REACHED"] = str(log)
            memory = MEMORY // self.args.jobs
            # timeout(1) leads a group of its own and ends all of it, even if
            # this script is gone.
            command = ["prlimit", f"--data={memory}", "timeout", "--signal=KILL", str(limit), *suite.command()]
            output = Path(tmp) / "output"
            start = time.monotonic()
            with output.open("wb") as out:
                code = wait(subprocess.Popen(command, env=env, cwd=tmp, stdout=out, stderr=out))
            seconds = time.monotonic() - start
            if code == 0:
                return Outcome("passed", seconds)
            text = output.read_text(errors="replace")
        killed = code in (137, -9)
        # One test runs at a time. An earlier one can have passed with a panic.
        name, last = (["no test", text] + re.split(r"^test (\S+) \.\.\. ", text, flags=re.M)[1:])[-2:]
        panic = re.search(r"panicked at ([^\n]*):\n([^\n]*)", last if killed else text)
        if panic:
            # It can leave the other peer waiting. Ending it then only cleans up.
            result, reason = "failed", f"{panic[1]}: {panic[2][:140]}"
        elif killed:
            result, reason = "hung", ""
        elif "environment changed between executions" in text:
            # Hegel repeats a failing draw. This one depends on timing.
            result, reason = "failed", "failed once, but not when repeated"
        else:
            # Such as running out of memory.
            result, reason = "crashed", " ".join(text[-200:].split())
        if not suite.draws:
            failures = re.search(r"\nfailures:\n((?:    \S+\n)+)", text)
            reason = f"{', '.join(failures[1].split()) if failures else name}. {reason}"
        return Outcome(result, seconds, reason, text)

    def all(self, tasks: list[tuple]) -> list[Outcome]:
        return list(self.pool.map(lambda task: self.one(*task), tasks))


def read_accepted(names: set[str]) -> dict[str, str]:
    accepted = {}
    for line in ACCEPTED.read_text().splitlines() if ACCEPTED.exists() else []:
        if line.strip() and not line.startswith("#"):
            name, _, reason = line.partition(" -- ")
            if not reason:
                sys.exit(f"{ACCEPTED.name}: no reason given: {line}")
            if name not in names:
                print(f"{ACCEPTED.name}: no such mutant any more: {name}")
            accepted[name] = reason
    return accepted


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("--list", action="store_true", help="print the mutants and stop")
    parser.add_argument("--work", type=Path, help="scratch copy of the source (kept between runs)")
    parser.add_argument("--scratch", type=Path, default=Path(tempfile.gettempdir()), help="for test data")
    parser.add_argument("--cpus", help="processors to run the tests on, such as 16-31")
    parser.add_argument("--jobs", type=int, default=16)
    parser.add_argument("--draws", type=int, nargs=2, default=(10, 100), help="first pass, survivors")
    parser.add_argument("--seeds", type=int, nargs="+", default=(145, 274, 1093))
    parser.add_argument("--only", default="", help="regular expression on the name")
    parser.add_argument("--report", type=Path, help="write every result here as tab separated values")
    args = parser.parse_args()

    mutants = find_mutants(ROOT)
    accepted = read_accepted({m.name for m in mutants})
    if args.list:
        for m in mutants:
            print(f"{m.file}:{m.line}\t{m.name}")
        return
    if not args.work:
        parser.error("--work is required")
    begun = time.monotonic()
    work = args.work.resolve()
    binaries, rejected = build(work, mutants)
    print(f"{len(mutants)} mutants, {len(rejected)} cannot compile; built in {time.monotonic() - begun:.0f} s", flush=True)
    if args.cpus:
        low, _, high = args.cpus.partition("-")
        os.sched_setaffinity(0, range(int(low), int(high or low) + 1))
    history = [Suite(binaries[0], draws) for draws in args.draws]
    others = [Suite(binary) for binary in binaries]
    kept = work / "output"
    shutil.rmtree(kept, ignore_errors=True)
    kept.mkdir()

    with tempfile.TemporaryDirectory(prefix="mutate-sync-", dir=args.scratch) as scratch:
        runner = Runner(args, Path(scratch))
        # The original, as busy as the mutants will be: how long does it take,
        # does it ever fail by itself, and what does it come past?
        limits, reached = {}, {}
        for k, suite in enumerate([*history, *others]):
            logs = [Path(scratch) / f"reached-{k}-{i}" for i in range(args.jobs)]
            seeds = [args.seeds[i % len(args.seeds)] for i in range(args.jobs)]
            runs = runner.all([(suite, 0, s, 3600, log) for s, log in zip(seeds, logs)])
            for run in runs:
                if run.result != "passed":
                    (kept / "original").write_text(run.output)
                    sys.exit(f"the original {run.result} with {suite}: {run.reason}\nsee {kept}/original")
            slowest = max(run.seconds for run in runs)
            limits[str(suite)] = 5 * slowest
            # A run that comes past no mutant leaves no file.
            logs = [log.read_text() for log in logs if log.exists()]
            reached[str(suite)] = {int(n) for log in logs for n in log.split()}
            print(f"original: {args.jobs} runs of {suite} pass, slowest {slowest:.1f} s", flush=True)

        seed = args.seeds[0]
        passes = [(history[0], seed)] + [(history[1], s) for s in args.seeds]

        def judge(n: int, passes: list) -> Outcome:
            verdict = Outcome("not reached", 0)
            seconds = 0
            for suite, seed in passes:
                if not any(n in reached[str(s)] for s in (history if suite.draws else [suite])):
                    continue
                verdict = runner.one(suite, n, seed, limits[str(suite)])
                seconds += verdict.seconds
                if verdict.result != "passed":
                    verdict.reason = f"{suite}, seed {seed}. {verdict.reason}"
                    (kept / f"{n}{'' if suite.draws else '-elsewhere'}").write_text(verdict.output)
                    break
            verdict.seconds = seconds
            return verdict

        def both(n: int) -> tuple[Outcome, Outcome | None]:
            first = judge(n, passes)
            if first.result in ("failed", "crashed"):
                return first, None
            return first, judge(n, [(suite, seed) for suite in others])

        waiting = [n for n, m in enumerate(mutants, 1) if n not in rejected and re.search(args.only, m.name)]
        results = dict(zip(waiting, runner.pool.map(both, waiting)))

    shown = {"failed": "assertion", "hung": "hang", "crashed": "crash", "passed": "survived"}
    counts = collections.Counter()
    rows, surprises = [], 0
    for n, m in enumerate(mutants, 1):
        if n in rejected:
            r, other = Outcome("cannot compile", 0, rejected[n]), None
        elif n in results:
            r, other = results[n]
        else:
            continue
        kind = shown.get(r.result, r.result)
        reason = r.reason
        if other and other.result in ("failed", "crashed"):
            reason = f"{kind} in the history. {other.reason}"
            kind = "elsewhere"
        elif m.name in accepted and kind in ("survived", "not reached"):
            reason = accepted[m.name]
            kind = "open" if reason.startswith("open: ") else "accepted"
        elif other and other.result == "hung":
            reason = f"{reason} hang: {other.reason}".strip()
        counts[kind] += 1
        rows.append((kind, f"{m.file}:{m.line}", m.name, f"{r.seconds:.1f}", reason))
        if kind in ("survived", "not reached", "hang", "elsewhere"):
            surprises += 1
            print(f"{kind}\t{m.file}:{m.line}\t{m.name}\t{reason}")
        if kind == "hang":
            print(f"    its output is in {kept}/{n} and ends with")
            print("".join(f"    {line[:200]}\n" for line in r.output.splitlines()[-15:]), end="")
        if m.name in accepted and kind not in ("accepted", "open", "cannot compile"):
            print(f"accepted but {kind}: {m.name}")
    if args.report:
        args.report.write_text("".join("\t".join(row) + "\n" for row in rows))
    print(", ".join(f"{k} {v}" for k, v in sorted(counts.items())), f"in {time.monotonic() - begun:.0f} s")
    sys.exit(1 if surprises else 0)


if __name__ == "__main__":
    main()
