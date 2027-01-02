#!/usr/bin/env python3
"""Do the tests notice a planted fault? One runner, for two kinds of faults.

Run it only in a copy of the source: it plants the faults in the tree in which
it stands. An ordinary end puts the source back, SIGTERM too; SIGKILL cannot.

planted.py --tree HASH DIR NAME...        faults written by hand, from the folder DIR
planted.py --tree HASH --find [--only RE] a fault at every place of the sync driver
planted.py --list                         names those places

HASH is `git rev-parse COMMIT^{tree}`. A copy without a repository can show
that it is this tree, but not which commit has it. With any other file in it,
or with a fault left by a run that was killed, the tool does not start.

By hand, a fault is up to five files. They stay outside the repository, since
a patch fits one tree only:
  NAME.patch  made with git diff. It says PLANTED. Without a patch the
              commands only have to be green.
  NAME.cmd    one command per line, run side by side in backend/
  NAME.red    what must be red: pieces of the output of one panic, one per
              line. "code: ..." is a piece of the code of the assertion itself,
              and each group needs one. An empty line starts another group.
  NAME.case   optional: cells of the main history that the fault needs
  NAME.at     optional: "SEED BATCH" where the main history showed it before
DIR/show.txt can hold words. Rows of the output with one of them are printed.

A command of the main history without LALIA_BATCH runs one batch at a time,
until one shows the fault. A line FOUND names that batch.

With --find all faults are in one binary, and MUTANT selects one. A run
without a fault writes down for each batch which places it came past, and a
place runs only in those batches, until one is red. Equal seeds do not always
come past the same places, so "not reached" speaks of one run only.
planted.accepted names the places whose change nobody could notice.

Whatever a test does, it has to be green without the fault. The time limit of
the test kit is no catch, since nobody can tell a lost step from a slow one;
only a NAME.red that asks for its text can have it. Good results are kept
beside the build, and so is all that is known of a run that was out of time:
its complete output and what each of its threads was waiting for. After
"STOPPED" the same command goes on from there.

Python standard library only.
"""

from __future__ import annotations

import argparse
import collections
import contextlib
import dataclasses
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ACCEPTED = Path(__file__).with_name("planted.accepted")
# A changed rule here makes every kept result void.
RULES = Path(__file__).read_text()
AT_ONCE = 8
# For each process. A changed loop can ask for memory without end.
MEMORY = 5 << 30
LIMIT = float(os.environ.get("PLANTED_LIMIT", 25 * 60))
WHOLE = 110 * 60
START = time.monotonic()
# Windows has no SIGHUP. Only the judge below runs there.
ENDINGS = tuple(getattr(signal, name) for name in ("SIGTERM", "SIGINT", "SIGHUP") if hasattr(signal, name))
HISTORY = "commands_loss_and_restart"
SEED = "145"
# The limit of the kit itself, in support/worker.rs.
STOOD_STILL = "no node moved for"
DRAWN = ", a batch that draws the case"
NO_OTHER = "\n  no other batch is tried"
SOURCES = Path("backend/node/src")
# The file that receives the switch, and the call that reaches it.
SWITCH_FILE = SOURCES / "sync.rs"
SWITCH = "crate::sync::mutation"
LEFT = ("PLANTED", "mod mutation {")
NEEDS = ("cargo", "git", "patch", "ps")
PEERS = Path("backend/node/tests/sync_peers.rs")
BUILD = "cargo test --offline --locked --release -p lalia-node --test sync_peers --no-run --message-format=json"

# --- running and judging, the same for both kinds ---


@dataclasses.dataclass
class Run:
    state: str  # green, red, stood still, crashed, out of time, no test ran, does not compile
    output: str
    panics: list[str]


def say(text: str):
    print(text, flush=True)


def lines(path: Path) -> list[str]:
    return [s for s in map(str.strip, path.read_text().splitlines()) if s] if path.exists() else []


def tests(output: str) -> int:
    return sum(int(n) for n in re.findall(r"^running (\d+) tests?$", output, re.M)) - sum(
        int(n) for n in re.findall(r"^test result:.* (\d+) ignored;", output, re.M)
    )


def assertion(root: Path, row: str) -> str:
    """The code of the assertion that this row of a panic names, from its line to its last bracket."""
    found = re.search(r"([\w/.-]+\.rs):(\d+)", row)
    files = [root / "backend" / found[1], root / found[1]] if found else []
    source = next((f for f in files if f.exists()), None)
    if source is None:
        return ""
    code, depth = [], 0
    for line in source.read_text().splitlines()[int(found[2]) - 1 :][:40]:
        code.append(line.strip())
        depth += sum(map(line.count, "([{")) - sum(map(line.count, ")]}"))
        if depth <= 0:
            break
    return " ".join(code)


def panics(root: Path, output: str) -> list[str]:
    """Each panic with the code of its assertion as the last row."""
    rows = output.splitlines()
    starts = [i for i, row in enumerate(rows) if re.search("panicked at|Panic at", row)]
    ends = [*starts[1:], len(rows)]
    texts = ["\n".join(rows[i : min(i + 15, end)]) for i, end in zip(starts, ends)]
    return [f"{text}\n  code: {assertion(root, rows[i])}" for text, i in zip(texts, starts)]


def short(panic: str) -> str:
    printed, code = panic.rsplit("\n  code: ", 1)
    return f"{printed[:30000]}\n  code: {code[:300]}"


def place(panic: str) -> str:
    found = re.search(r"[\w/.-]+\.rs:\d+", panic)
    return found[0] if found else "?"


def judged(root: Path, code: int | None, output: str) -> Run:
    seen = panics(root, output)
    if code is None:
        state = "out of time"
    elif re.search(r"^error(\[E\d+\])?: ", output, re.M) and "could not compile" in output:
        state = "does not compile"
    elif tests(output) == 0:
        state = "no test ran"
    elif code == 0:
        state = "green"
    elif not seen or re.search(r"^memory allocation of \d+ bytes failed", output, re.M):
        state = "crashed"
    # A real assertion can leave the other peer waiting, so the first counts.
    elif STOOD_STILL in seen[0]:
        state, seen = "stood still", seen[:1]
    else:
        state = "red"
    return Run(state, output, seen)


def check_copy(root: Path, tree: str):
    """Results are kept under the name of the tree, so the copy has to be that tree."""
    with tempfile.TemporaryDirectory() as folder:
        own = {"GIT_DIR": folder, "GIT_WORK_TREE": str(root), "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

        def git(*args: str, good=(0,)) -> str:
            run = subprocess.run(["git", *args], cwd=root, env=os.environ | own, stdout=subprocess.PIPE, text=True)
            if run.returncode not in good:
                sys.exit(f"git {args[0]} failed")
            return run.stdout.strip()

        git("init", "-q")
        git("add", "-A")
        words = [part for word in LEFT for part in ("-e", word)]
        if left := git("grep", "--cached", "-lF", *words, "--", "backend", "app", good=(0, 1)):
            sys.exit(f"a planted fault is still in the source, take a new copy: {left}")
        if (found := git("write-tree")) != tree:
            sys.exit(f"the copy is the tree {found}, not {tree}. One changed, added or missing file is enough.")


def played(root: Path) -> list[int]:
    """The batches of the main test, as it lays them out. Of the ranges of a
    loop only the first: the others repeat it when a rare case is missing."""
    text = (root / PEERS).read_text()
    calls = len(re.findall(r"(?<!fn )\bside_by_side\(", text))
    ranges = re.findall(r'(?<!fn )\bside_by_side\(\s*"[^"]*",\s*([\w:.]+)[,)]', text)
    batches: set[int] = set()
    for name in ranges:
        source, pattern = name, r"^(\d+)\.\.(\d+)$"
        if module := re.fullmatch(r"(\w+)::BATCHES", name):
            source = (root / PEERS.parent / f"support/sync_peer_{module[1]}.rs").read_text()
            pattern = r"\bconst BATCHES\b[^=]*= (\d+)\.\.(\d+);"
        elif name.isidentifier():
            source, pattern = text, rf"\bfor {name} in \[(\d+)\.\.(\d+)"
        if not (found := re.search(pattern, source)):
            sys.exit(f"{PEERS}: no numbers of batches in {name}")
        batches.update(range(int(found[1]), int(found[2])))
    if not calls or len(ranges) != calls:
        sys.exit(f"{PEERS}: the batches of {calls - len(ranges)} of {calls} calls of side_by_side are not readable")
    return sorted(batches)


class Runner:
    def __init__(self, root: Path, tree: str):
        if missing := [name for name in NEEDS if not shutil.which(name)]:
            sys.exit(f"not installed here: {' '.join(missing)}")
        check_copy(root, tree)
        self.root, self.tree, self.batches = root, tree, played(root)
        self.kept = Path(os.environ["CARGO_TARGET_DIR"]) / "plants-results"
        self.kept.mkdir(parents=True, exist_ok=True)
        self.longest = 0.0
        self.running: set[int] = set()
        self.ended = False

    def key(self, *parts: str) -> Path:
        return self.kept / hashlib.sha256("\0".join((RULES, str(LIMIT), self.tree, *parts)).encode()).hexdigest()[:24]

    def known(self, file: Path) -> bool:
        if file.exists():
            say(file.read_text() + "  (kept from an earlier run)")
        return file.exists()

    def keep(self, file: Path, result: str):
        part = file.with_suffix(".part")
        part.write_text(result)
        part.rename(file)

    def late(self) -> bool:
        return time.monotonic() - START + 1.5 * self.longest > WHOLE

    def end(self, number: int, _frame):
        """A signal ends the tool: first its tests, then all else in the usual way."""
        # A second one must not stop `restored` halfway.
        for ending in ENDINGS:
            signal.signal(ending, signal.SIG_IGN)
        self.ended = True
        for group in list(self.running):
            # It can have ended just now.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(group, signal.SIGKILL)
        sys.exit(128 + number)

    def cut(self, group: int, command: str, log: Path):
        """The end of a run that is out of time, and what it was doing."""
        show = ["ps", "-L", "-s", str(group), "-o", "pid,tid,stat,time,wchan:32,comm"]
        threads = subprocess.run(show, stdout=subprocess.PIPE, text=True).stdout
        with contextlib.suppress(ProcessLookupError):
            os.killpg(group, signal.SIGKILL)
        file = self.kept / f"out-of-time-{time.strftime('%m%d-%H%M%S')}-{group}.txt"
        rows = log.read_text(errors="replace")
        file.write_text(f"{self.tree}\n{command}\n{rows}\n--- threads ---\n{threads}")
        say(f"out of time: {command}\n{rows[-3000:]}\nall of it: {file}")

    def alone(self, command: str) -> Run | None:
        """None: too little time is left to start it, or a signal ended it."""
        if self.ended or self.late():
            return None
        with tempfile.TemporaryDirectory(prefix="planted-", ignore_cleanup_errors=True) as scratch:
            env = os.environ | {"HEGEL_DATABASE": "disabled", "RUST_BACKTRACE": "0", "TMPDIR": scratch}
            log = Path(scratch) / "planted-output"
            begun = time.monotonic()
            # timeout(1) leads a group of its own and ends all of it, even if
            # this tool is gone.
            guard = ["timeout", "--signal=KILL", str(LIMIT + 300), "prlimit", f"--data={MEMORY}"]
            with log.open("wb") as out:
                process = subprocess.Popen(
                    [*guard, "bash", "-c", command],
                    cwd=self.root / "backend", env=env, stdout=out, stderr=out, start_new_session=True,
                )
            self.running.add(process.pid)
            if self.ended:
                os.killpg(process.pid, signal.SIGKILL)
            cut = threading.Timer(LIMIT, self.cut, (process.pid, command, log))
            cut.daemon = True
            cut.start()
            # Its number stays taken until it is out of the list.
            os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
            self.running.discard(process.pid)
            cut.cancel()
            cut.join()
            code = process.wait()
            if self.ended:
                return None
            if code in (137, -signal.SIGKILL) and time.monotonic() - begun >= LIMIT:
                code = None
            self.longest = max(self.longest, time.monotonic() - begun)
            return judged(self.root, code, log.read_text(errors="replace"))

    def side_by_side(self, commands: list[str]) -> list[Run]:
        with ThreadPoolExecutor(AT_ONCE) as pool:
            runs = list(pool.map(self.alone, commands))
        if None in runs:
            stop()
        return runs

    @contextlib.contextmanager
    def restored(self, files):
        """Whatever happens to these files inside, they are as before afterwards."""
        before = {f: f.read_bytes() if f.exists() else None for f in (self.root / name for name in files)}
        try:
            yield
        finally:
            for f, content in before.items():
                if content is None:
                    f.unlink(missing_ok=True)
                else:
                    f.write_bytes(content)


def stop():
    say("STOPPED: not enough time for the next one. Start the same command again.")
    sys.exit(3)


# --- faults written by hand ---


def fits(piece: str, panic: str) -> bool:
    """`code: ...` must stand in the assertion itself, every other piece in what it printed."""
    printed, code = panic.rsplit("\n  code: ", 1)
    return piece[5:].strip() in code if piece.startswith("code:") else piece in printed


def is_open(command: str) -> bool:
    return HISTORY in command and "LALIA_BATCH" not in command


def in_batch(command: str, env: str) -> str:
    # A green test shows what it printed only with this.
    end = "" if "--nocapture" in command else " --nocapture"
    # Outside the f-string: Python before 3.12, as on a Mac, refuses a backslash there.
    command = re.sub(r"HEGEL_SEED=\d+ ?", "", command)
    return f"{env} {command}{end}"


class ByHand:
    def __init__(self, runner: Runner, folder: Path):
        self.runner, self.folder = runner, folder
        self.words = lines(folder / "show.txt")
        # What showed nothing is kept only until all are through: a run that
        # goes on after STOPPED does not begin with it again, a new one does.
        self.empty: list[Path] = []

    def file(self, name: str, end: str) -> Path:
        return self.folder / f"{name}.{end}"

    def asked(self, output: str) -> str:
        """Counts of drawn cases and other rows that an author has asked for."""
        wanted = [row.strip()[:3000] for row in output.splitlines() if any(w in row for w in self.words)]
        return "".join(f"\n  {row}" for row in wanted[:40])

    def controls(self, commands: list[str]) -> set[str]:
        """The commands that are not green without a fault. Four at a time."""
        r, bad = self.runner, set()
        new = [c for c in commands if not r.known(r.key("control", c))]
        for four in (new[i : i + 4] for i in range(0, len(new), 4)):
            for command, run in zip(four, r.side_by_side(four)):
                text = f"CONTROL {run.state}, {tests(run.output)} tests: {command}"
                if run.state == "green":
                    text += self.asked(run.output)
                    r.keep(r.key("control", command), text)
                else:
                    bad.add(command)
                    text += "\n" + "\n".join(list(map(short, run.panics[:2])) or [run.output[-1500:]])
                say(text)
        return bad

    def fault(self, name: str, commands: list[str], where: str = "") -> tuple[bool, bool]:
        """Whether the fault is shown, and whether another batch could still show it."""
        r = self.runner
        patch, red_text = self.file(name, "patch"), self.file(name, "red").read_text()
        text, case = patch.read_text(), lines(self.file(name, "case"))
        groups = [[p.strip() for p in g.split("\n")] for g in re.split(r"\n\s*\n", red_text.strip())]
        if "PLANTED" not in text or not all(any(p.startswith("code:") for p in g) for g in groups):
            say(f"NOT SHOWN {name}: no PLANTED in the patch, or no code of the assertion")
            return False, False
        file = r.key("fault", name, text, "\n".join(commands), red_text)
        if r.known(file):
            return self.verdict(file)
        with r.restored(set(re.findall(r"^(?:---|\+\+\+) [ab]/(\S+)", text, re.M))):
            tried = subprocess.run(
                ["patch", "-p1", "--fuzz=0", "--no-backup-if-mismatch", "-r", "-", "-i", str(patch)],
                cwd=r.root, capture_output=True, text=True,
            )
            if tried.returncode:
                say(f"NOT SHOWN {name}: the patch does not fit\n{tried.stdout}")
                return False, False
            runs = r.side_by_side(commands)
        red = [(run, p) for run in runs if run.state in ("red", "stood still") for p in run.panics]

        def hit(group):
            allowed = any(STOOD_STILL in piece for piece in group)
            some = (p for run, p in red if run.state == "red" or allowed)
            return next((p for p in some if all(fits(piece, p) for piece in group)), None)

        hits = list(map(hit, groups))
        states = [run.state for run in runs]
        head = f"{'SHOWN' if all(hits) else 'NOT SHOWN'} {name}{where}: {', '.join(states)}"
        # sync_peers.rs prints for each batch which cases it lacks.
        lacks = [row for run in runs for row in re.findall(r"^peer-history: batch .* lacks (.*)$", run.output, re.M)]
        drawn = bool(case and lacks) and not any(f'"{cell}"' in row for cell in case for row in lacks)
        if case and lacks:
            head += DRAWN if drawn else ", a batch without the case"
        seen = list(map(short, hits if all(hits) else [p for _, p in red][:3]))
        places = f"  red at: {', '.join(dict.fromkeys(place(p) for _, p in red))}"
        rows = "".join(self.asked(run.output) for run in runs)
        result = "\n".join([head, places, *(seen or [run.output[-1500:] for run in runs])]) + rows
        # With the case and still green, the check has a hole.
        hole = drawn and "green" in states
        if not all(hits) and (hole or {"does not compile", "no test ran", "out of time"} & set(states)):
            result += NO_OTHER
        say(result)
        r.keep(file, result)
        return self.verdict(file)

    def verdict(self, file: Path) -> tuple[bool, bool]:
        text = file.read_text()
        shown = text.startswith("SHOWN")
        self.empty += [] if shown else [file]
        return shown, not shown and NO_OTHER not in text

    def search(self, name: str, commands: list[str]) -> bool:
        """One batch after the other, first the one that showed the fault before."""
        r = self.runner
        old = [tuple(row.split()) for row in lines(self.file(name, "at"))]
        given = [found[1] for c in commands if is_open(c) and (found := re.search(r"HEGEL_SEED=(\d+)", c))]
        batches = list(dict.fromkeys([*old, *(((given or [SEED])[0], str(n)) for n in r.batches)]))
        parts = [self.file(name, end).read_text() for end in ("patch", "red")]
        empty = [r.key("empty", name, *parts, *commands, *at) for at in batches]
        for (seed, batch), nothing in zip(batches, empty):
            if r.known(nothing):
                self.empty.append(nothing)
                continue
            env = f"HEGEL_SEED={seed} LALIA_BATCH={batch}"
            here = [in_batch(c, env) if is_open(c) else c for c in commands]
            shown, more = self.fault(name, here, f" (seed {seed} batch {batch})")
            if shown:
                if self.controls(here):
                    say(f"NOT SHOWN {name}: its command is not green without the fault")
                    return False
                say(f"FOUND {name} {seed} {batch}")
                return True
            if not more:
                return False
            r.keep(nothing, f"{name}: nothing at seed {seed} batch {batch}")
            self.empty.append(nothing)
        say(f"NOT SHOWN {name}: in none of {len(batches)} batches")
        return False

    def run(self, names: list[str]) -> bool:
        commands = {name: lines(self.file(name, "cmd")) for name in names}
        if none := [name for name, c in commands.items() if not c]:
            sys.exit(f"no command in {self.folder}: {' '.join(none)}")
        # Without a patch it is a control alone, and runs as it stands.
        planted = {n for n in names if self.file(n, "patch").exists()}
        searched = {n for n in planted if any(map(is_open, commands[n]))}
        fixed = list(dict.fromkeys(c for n in names if n not in searched for c in commands[n]))
        say(f"tree {self.runner.tree}: {len(names)} faults, {len(fixed)} commands")
        bad = self.controls(fixed)
        other = []
        for name in names:
            if name in searched:
                good = self.search(name, commands[name])
            elif bad & set(commands[name]):
                say(f"NOT SHOWN {name}: its command is not green without the fault")
                good = False
            elif name not in planted:
                say(f"{name} has no fault. Its commands had to be green.")
                good = True
            else:
                good, _ = self.fault(name, commands[name])
            other += [] if good else [name]
        for file in self.empty:
            file.unlink(missing_ok=True)
        say(f"DONE: {len(names) - len(other)} shown, {len(other)} not: {' '.join(other)}")
        return not other


# --- faults found by machine ---

SWITCH_CODE = """
/// Only while tools/planted.py builds.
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
            # `select! { ... }` ends without a semicolon.
            if block := re.match(r"[\w:]+! \{", self.code[a:]):
                end = self.pair[a + block.end() - 1]
            else:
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
                # The condition of a pattern in `matches!` ends with its bracket.
                if self.code[end] in "{)" or self.code.startswith("=>", end):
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
        if path.name != "observe.rs" and not path.stem.endswith("_tests"):
            found += Finder(path.relative_to(root), path.read_text()).run()
    seen = collections.Counter()
    for m in found:
        seen[m.name] += 1
        if seen[m.name] > 1:
            m.name += f" #{seen[m.name]}"
    return found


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


def innermost(spans: dict[int, tuple[int, int]], a: int, b: int) -> int | None:
    around = [(y - x, n) for n, (x, y) in spans.items() if x <= a and b <= y]
    return min(around)[1] if around else None


def build(runner: Runner, mutants: list[Mutant]) -> tuple[Path, dict[int, str]]:
    """Compile, leaving out what the compiler rejects. Returns the binary and the rejects."""
    root, file = runner.root, runner.key("rejected")
    rejected = {int(n): why for n, why in json.loads(file.read_text()).items()} if file.exists() else {}
    by_file = collections.defaultdict(list)
    for n, m in enumerate(mutants, 1):
        by_file[m.file].append((n, m))
    source = {f: (root / f).read_text() for f in {SWITCH_FILE, *by_file}}
    def compiled(left_out) -> tuple[list[dict] | None, Path | None, dict]:
        """The errors, or the binary, and where each change stands."""
        spans = {}
        for f, text in source.items():
            text, where = rewrite(text, [(n, m) for n, m in by_file[f] if n not in left_out])
            if f == SWITCH_FILE:
                text += SWITCH_CODE.replace("COUNT", str(len(mutants) + 1))
            if (root / f).read_text() != text:
                (root / f).write_text(text)
            # The compiler counts bytes.
            spans[str(f)] = {n: (len(text[:a].encode()), len(text[:b].encode())) for n, (a, b) in where.items()}
        result = subprocess.run(BUILD.split(), cwd=root / "backend", stdout=subprocess.PIPE, text=True)
        messages = [json.loads(line) for line in result.stdout.splitlines() if line[:1] == "{"]
        if result.returncode == 0:
            return None, next(m["executable"] for m in messages if m.get("executable")), spans
        errors = [m["message"] for m in messages if m["reason"] == "compiler-message"]
        return [e for e in errors if e["level"] == "error" and e["spans"]], None, spans

    def between(error: dict, spans: dict) -> dict[int, str]:
        """A change can break code that names other lines, as a value that is not
        moved any more. Without the right one the same error is gone."""
        first = next(s for s in error["spans"] if s["is_primary"])
        here = [s for s in error["spans"] if s["file_name"] == first["file_name"]]
        a, b = min(s["byte_start"] for s in here), max(s["byte_end"] for s in here)
        for n, (x, y) in spans.get(first["file_name"], {}).items():
            if a <= x and y <= b:
                left, _, _ = compiled({*rejected, n})
                if not any(e["message"] == error["message"] for e in left or []):
                    return {n: error["message"].splitlines()[0]}
        return {}

    with runner.restored(source):
        while True:
            errors, made, spans = compiled(rejected)
            if made:
                runner.keep(file, json.dumps(rejected))
                binary = runner.kept / "sync_peers"
                shutil.copy2(made, binary)
                return binary, rejected
            blamed = {}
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
            if not blamed and errors:
                blamed = between(errors[0], spans)
            if not blamed:
                for error in errors:
                    say(error["rendered"])
                sys.exit("the build failed outside any place")
            rejected.update(blamed)
            say(f"build: left out {len(blamed)} that cannot compile")


def read_accepted(names: set[str]) -> dict[str, str]:
    accepted = {}
    for line in lines(ACCEPTED):
        if not line.startswith("#"):
            name, _, reason = line.partition(" -- ")
            if not reason:
                sys.exit(f"{ACCEPTED.name}: no reason given: {line}")
            if name not in names:
                say(f"{ACCEPTED.name}: no such place any more: {name}")
            accepted[name] = reason
    return accepted


def find(runner: Runner, only: str) -> bool:
    mutants = find_mutants(runner.root)
    accepted = read_accepted({m.name for m in mutants})
    binary, rejected = build(runner, mutants)
    say(f"tree {runner.tree}: {len(mutants)} places, {len(rejected)} cannot compile")
    say(f"seed {SEED}, batches {', '.join(map(str, runner.batches))}")

    def command(n: int, batch: int) -> str:
        env = f"MUTANT={n} HEGEL_SEED={SEED} LALIA_BATCH={batch} HEGEL_PHASES=generate"
        return f"{env} {binary} --exact {HISTORY} --nocapture"

    # As busy as the faults will be. Each batch writes down what it came past.
    reached = {b: runner.key("reached", str(b)) for b in runner.batches}
    new = [b for b in runner.batches if not reached[b].exists()]
    runs = runner.side_by_side([f"MUTANTS_REACHED={reached[b]}.part {command(0, b)}" for b in new])
    for b, run in zip(new, runs):
        if run.state != "green":
            sys.exit(f"batch {b} is {run.state} without a fault:\n" + "\n".join(map(short, run.panics)))
        # A batch that comes past no place leaves no file.
        part = Path(f"{reached[b]}.part")
        runner.keep(reached[b], part.read_text() if part.exists() else "")
    past = {b: {int(n) for n in file.read_text().split()} for b, file in reached.items()}

    def judge(n: int) -> tuple[str, str]:
        """The kind of the result, and where it was red or what else happened."""
        file = runner.key("found", mutants[n - 1].name)
        if file.exists():
            return tuple(json.loads(file.read_text()))
        result, notes = ("not reached", ""), []
        for b in (b for b in runner.batches if n in past[b]):
            run = runner.alone(command(n, b))
            if run is None:
                return "", ""
            if run.state == "red":
                result = "caught", f"batch {b}: {place(run.panics[0])}"
                break
            if run.state != "green":
                notes.append(f"batch {b} {run.state}")
            result = "survived", ", ".join(notes)
            # An endless loop would cost as long in every batch, so the place
            # stays open. The history can also hang by itself, and rarely
            # does it twice: cut() kept all there is to find that.
            if run.state == "out of time":
                break
        runner.keep(file, json.dumps(result))
        return result

    chosen = [n for n, m in enumerate(mutants, 1) if re.search(only, m.name)]
    with ThreadPoolExecutor(AT_ONCE) as pool:
        results = list(pool.map(lambda n: ("cannot compile", rejected[n]) if n in rejected else judge(n), chosen))
    if ("", "") in results:
        stop()
    counts = collections.Counter()
    for n, (kind, reason) in zip(chosen, results):
        m = mutants[n - 1]
        if m.name in accepted:
            if kind == "caught":
                say(f"accepted but caught: {m.name}")
            elif kind != "cannot compile":
                kind, reason = "accepted", f"{accepted[m.name]} {reason}"
        counts[kind] += 1
        say(f"{kind}\t{m.file}:{m.line}\t{m.name}\t{reason}")
    say("DONE: " + ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
    return not counts["survived"] + counts["not reached"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent, help="another copy")
    parser.add_argument("--tree", help="what is in the copy: results are kept for it, and only for it")
    parser.add_argument("--find", action="store_true")
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--only", default="", help="regular expression on the name of a place")
    parser.add_argument("folder", type=Path, nargs="?")
    parser.add_argument("names", nargs="*")
    args = parser.parse_args()
    if args.list:
        for m in find_mutants(args.root):
            say(f"{m.file}:{m.line}\t{m.name}")
        return
    if not args.tree:
        parser.error("--tree is required")
    runner = Runner(args.root.resolve(), args.tree)
    for number in ENDINGS:
        signal.signal(number, runner.end)
    if args.find:
        good = find(runner, args.only)
    elif args.folder and args.names:
        good = ByHand(runner, args.folder.resolve()).run(args.names)
    else:
        parser.error("DIR NAME..., --find or --list")
    sys.exit(not good)


if __name__ == "__main__":
    main()
