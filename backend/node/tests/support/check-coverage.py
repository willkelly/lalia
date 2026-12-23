"""Check saved_history logs named SEED.log, optionally against an unsharded reference."""

import argparse
import ast
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
import sys


def require(condition, message):
    if not condition:
        raise ValueError(message)


# Enumerate concrete histories of two identities. Each can Create itself
# or wait on either identity. Departure leaves a mark until the next return.
def status(history, key, slots):
    present = any(dest is not None and dest % 2 == key for dest, _ in history)
    shown = slots or history[key][0] == 2 + key
    mark = any(key in marks for _, marks in history)
    if not present:
        return "marks" if mark else "new"
    return ("shown" if shown else "waiting") + ("+marks" if mark else "")


def transitions(slots=False):
    work = [((None, frozenset()),) * 2]
    seen = set(work)
    pairs = set()
    while work:
        before = work.pop()
        for i, (old, marks) in enumerate(before):
            if old is not None:
                marks = marks | {old % 2}
            # Either writer can fill either Slot. A Create, in contrast,
            # can only supply the key of the creating identity.
            for target in ((0, 1) if slots else (0, 1, 2 + i)):
                change = (target, marks - {target % 2})
                after = before[:i] + (change,) + before[i + 1:]
                if after not in seen:
                    seen.add(after)
                    work.append(after)
                for key in (0, 1):
                    a, b = status(before, key, slots), status(after, key, slots)
                    if b != "new":
                        for tag in ("", "busy:"):
                            pairs.add(f"{tag}{a}->{tag}{b}")
                            pairs.add(f"{tag}{b}->{'' if tag else 'busy:'}{b}")
    return pairs


def bits(label):
    state = label.removeprefix("busy:")
    flags = (state.startswith(("waiting", "shown")), state.startswith("shown"),
             state.endswith("marks"), state != label)
    return "".join(str(int(flag)) for flag in flags)


PAIRS = transitions()
SLOT_PAIRS = transitions(slots=True)
require(len(SLOT_PAIRS) == 26 and len(PAIRS - SLOT_PAIRS) == 34
        and SLOT_PAIRS == {p for p in PAIRS if "waiting" not in p}, "Slot domain changed")
REACHABLE = {"->".join(map(bits, pair.split("->"))) for pair in PAIRS}
EXCLUDED = {f"{a:04b}->{b:04b}" for a in range(16) for b in range(16)} - REACHABLE
BUILD = "ready preparing stalled"
TABLES = {
    "T1": (BUILD, "reopen receive post command mark version timer"),
    "T1 worker": ("preparing", "chunk fold finish fail"),
    "T1 access": (BUILD, "deny"),
    "T1 resume": ("ready preparing", "allow"),
    "T2": ("command", "write retry conflict denied preparing missing future gone "
           "fingerprint deleted creator save concurrent draft"),
    "T3": ("row", "mark global damage unknown waiting valid"),
    "T4": ("fold", "create on slot move return duplicate repair winner"),
}
DOMAINS = {name: {f"{s}:{e}" for s in states.split() for e in events.split()}
           for name, (states, events) in TABLES.items()}
CELLS = set.union(*DOMAINS.values())
PROBES = {"probe:destination", "probe:tail"}
PUBLISH = {f"publish:{event}" for event in ("fresh", "retry", "repeated", "clear", "reopen")}
AUTOMATIC = {"automatic:preparing", "automatic:crossed", "automatic:ready"}
READS = {f"read:{event}" for event in ("repeat", "conflict", "missing", "denied",
                                      "personal-busy", "non-advancing", "overflow")}
HERE = Path(__file__).parent
DEFENSIVE = json.loads((HERE / "defensive-cells.json").read_text())


def one(text, pattern):
    matches = re.findall(pattern, text, re.M)
    require(len(matches) == 1, f"expected one report for {pattern}, got {len(matches)}")
    return matches[0]


def check_slots(text, name, hits, real):
    personal = set(ast.literal_eval(one(text, rf"^{name}: Personal pairs (.*)$")))
    excluded = set(ast.literal_eval(one(text, rf"^{name}: Slot never waits (.*)$")))
    require(excluded == PAIRS - SLOT_PAIRS, f"{name}: incorrect Slot exclusions")
    require(personal <= hits, f"{name}: Personal pair absent from verified traces")
    require(personal <= SLOT_PAIRS, f"{name}: impossible Personal pair")
    actual = set()
    if name == "node":
        actual = set(ast.literal_eval(one(text, r"^node: real Personal pairs (.*)$")))
        require(actual <= real & personal, "unverified real Personal pairs")
    return personal, actual


def manifest(blocks, text, seed):
    declarations = None
    shards = set()
    completed = Counter()
    shutdowns = re.findall(r"^P1 shutdown: (\d+) Run .*shutdowns: (\d+), .*failed: false \}$",
                           text, re.M)
    processes = dict(shutdowns)
    require(text.count("P1 shutdown:") == len(shutdowns) == len(processes) == len(blocks),
            "failed, missing or duplicate leak baseline")
    for block in blocks:
        part, pid, records = one(block, rf'^node: manifest "{seed}" (\w+) (\d+) (.*)$')
        require(part not in shards and pid in processes, f"unexpected process {part} {pid}")
        shards.add(part)
        shutdown_count = int(processes.pop(pid))
        require(shutdown_count >= 1024, f"{part}: only {shutdown_count} shutdowns")
        rows = ast.literal_eval(records)
        current = [(feature, label, budget) for feature, label, budget, _ in rows]
        require(declarations is None or declarations == current, "different shard manifests")
        declarations = current
        require(len({(f, label) for f, label, _ in current}) == len(current),
                "duplicate property declaration")
        for feature, label, budget, n in rows:
            selected = part in ("all", feature)
            require(type(budget) is int and budget > 0 and type(n) is int
                    and (n > 0 if selected else n == 0),
                    f"{part}: incorrect partition or no verified traces for {feature} {label}")
            completed[feature, label] += n
        verified = int(one(block, r"^node: (\d+) verified traces;"))
        require(verified == sum(r[-1] for r in rows), f"{part}: manifest count mismatch")
        print(seed, part, verified, "traces,", shutdown_count, "shutdowns")
    features = {f for f, _, _ in declarations}
    require(features == {"Chat", "Personal", "Counter"}, f"unexpected features {features}")
    require(shards in (features, {"all"}), f"incomplete or overlapping node shards {shards}")
    return declarations, completed, shards


def check(text, seed, *, node_only=False):
    # Serial libtest prints the test name without a newline. The first
    # diagnostic may be either the exclusions header or a device report.
    text = re.sub(r"^test [\w:]+ \.\.\. ", "", text, flags=re.M)
    # Store, node and twins each enumerate all exclusions, including
    # when the three schedules run in separate libtest processes.
    header = "Fixed extraction: excluded pairs (member,row,mark,rebuilding)\n"
    blocks = text.split(header)
    row = r"^([01]{4}->[01]{4}): (.+)$"
    require(not re.search(row, blocks[0], re.M), "exclusion outside report")
    reference = None
    groups = defaultdict(list)
    for block in blocks[1:]:
        name = one(block, r"^(store|node|twins): \d+ verified traces;")
        groups[name].append(block)
        rows = re.findall(row, block, re.M)
        keys = {pair for pair, _ in rows}
        require(len(rows) == len(EXCLUDED) and keys == EXCLUDED,
                f"{len(rows)} exclusions, incorrect impossible pairs: {keys ^ EXCLUDED}")
        require(reference is None or rows == reference, "inconsistent exclusion reports")
        reference = rows
    require("node" in groups, "no node report")
    if not node_only:
        require(len(groups["store"]) == len(groups["twins"]) == 1, "expected store and twins")
    declarations, completed, shards = manifest(groups["node"], text, seed)
    failures = []
    for name, parts in groups.items():
        events, transitions = Counter(), Counter()
        real, pairs, personal, actual = set(), set(), set(), set()
        verified = 0
        for part in parts:
            n, counts, hit_counts = report(name, part)
            verified += n
            events.update(counts)
            transitions.update(hit_counts)
            observed = {f"{s}:{e}" for s, e in counts}
            hits = set(hit_counts)
            publish = {cell for cell in observed if cell.startswith("publish:")}
            if publish != (PUBLISH if name == "node" else set()):
                failures.append(f"{name}: unexpected publish coverage {publish}")
            real_pairs = set()
            if name == "node":
                real_cells = set(ast.literal_eval(one(part, r"^node: real cells (.*)$")))
                real_pairs = set(ast.literal_eval(one(part, r"^node: real pairs (.*)$")))
                require(real_cells <= observed and real_pairs <= hits, "unverified real node evidence")
                require(PUBLISH <= real_cells, f"missing real publish events {PUBLISH - real_cells}")
                brackets = {cell for cell in observed if cell.startswith("automatic:")}
                require(brackets <= AUTOMATIC & real_cells, "invalid automatic readiness evidence")
                attempts = sum(v for (s, _), v in counts.items() if s == "automatic")
                # Every feature races two commands, regardless of which side wins.
                require(attempts == (6 if shards == {"all"} else 2),
                        f"unexpected number of automatic command attempts: {attempts}")
                real.update(real_cells)
                pairs.update(real_pairs)
            if name != "twins":
                slots, real_slots = check_slots(part, name, hits, real_pairs)
                personal.update(slots)
                actual.update(real_slots)
        cells = {f"{s}:{e}" for s, e in events} & CELLS
        hits = set(transitions)
        print(seed, name, verified, "verified traces,", f"{len(cells)}/{len(CELLS)} cells,",
              f"{len(hits)}/{len(PAIRS)} pairs")
        expected = CELLS - ({"command:concurrent"} if name == "store" else set())
        probes = {f"{s}:{e}" for s, e in events if s == "probe"}
        require(probes == PROBES, f"{name}: unexpected probe coverage {probes}")
        print(seed, name, "probes:", {e: n for (s, e), n in events.items() if s == "probe"})
        if hits != PAIRS or cells != expected:
            failures.append(f"{name}: cell differences {cells ^ expected}, missing pairs {PAIRS - hits}")
        if name != "twins":
            observed = {f"{s}:{e}" for s, e in events}
            require(READS <= observed, f"{name}: missing read checks {READS - observed}")
            print(seed, name, "Personal:", f"{len(personal)}/{len(SLOT_PAIRS)} pairs")
            require(personal == SLOT_PAIRS, f"{name}: missing Personal pairs {SLOT_PAIRS - personal}")
        if name == "node":
            require(PROBES <= real, f"missing real probe hits {PROBES - real}")
            require(READS <= real, f"missing real read checks {READS - real}")
            require(actual == SLOT_PAIRS, f"missing real Personal pairs {SLOT_PAIRS - actual}")
            missing = (CELLS - real) | (PAIRS - pairs)
            print(seed, "node real inputs:", f"{len(real & CELLS)}/{len(CELLS)} cells,",
                  f"{len(pairs)}/{len(PAIRS)} pairs; defensive only:", sorted(missing))
            if missing != DEFENSIVE.keys():
                failures.append(f"unreachable {missing - DEFENSIVE.keys()}, "
                                f"obsolete exclusions {DEFENSIVE.keys() - missing}")
            print(seed, "node counts:", dict(sorted(events.items())))
            print(seed, "node pair counts:", dict(sorted(transitions.items())))
            signature = declarations, completed, cells, hits, real & CELLS, pairs, personal, actual
    if "test result: FAILED" in text or "coverage complete:" in text:
        failures.append("failed tests")
    require(re.search(r"^test result: ok\.", text, re.M) and not failures,
            "; ".join(failures) or "unfinished run")
    return shards, signature


def report(name, text):
    n, count, gaps, rows = one(
        text, rf"^{name}: (\d+) verified traces; pairs (\d+)/{len(PAIRS)} missing (.*)\n"
              r"((?:  [^\n]+->.+: \d+\n)*)")
    hit_counts = {label: int(times) for label, times in re.findall(r"  (.*->.*): (\d+)", rows)
                  if int(times)}
    hits = set(hit_counts)
    require(int(n) > 0, f"{name}: no verified traces")
    require(hits <= PAIRS and len(hits) == int(count) == len(rows.splitlines())
            and set(ast.literal_eval(gaps)) == PAIRS - hits, f"{name}: inconsistent pairs")
    counts = ast.literal_eval(one(text, rf"^{name}: counts (.*)$"))
    require(all(type(v) is int and v > 0 for v in counts.values()), f"{name}: invalid counts")
    cells = {f"{s}:{e}" for s, e in counts} & CELLS
    tables = re.findall(rf"^{name}: (T\d(?: \w+)?) (\d+)/(\d+) missing (.*)$", text, re.M)
    require(len(tables) == len(DOMAINS) and {t[0] for t in tables} == DOMAINS.keys(),
            f"{name}: unexpected table list")
    for table, reached, total, missing in tables:
        domain = DOMAINS[table]
        require(len(domain) == int(total) and len(domain & cells) == int(reached)
                and set(ast.literal_eval(missing)) == domain - cells,
                f"{name} {table}: inconsistent cells or changed table")
    one(text, rf"^{name}: cells {len(cells)}/{len(CELLS)}$")
    return int(n), counts, hit_counts


def main(directories, reference=None):
    require(directories, "expected a directory of seed logs")
    for cell, detail in DEFENSIVE.items():
        require(cell in CELLS | PAIRS and detail["reason"].strip()
                and detail["generator"].startswith("saved_driver::"),
                f"{cell}: missing defensive rationale or core generator")
        print(cell, detail["generator"], detail["reason"])
    failed = False
    for directory in directories:
        logs = [p for p in sorted(Path(directory).glob("*.log")) if p.stem.isdecimal()]
        require(logs, f"{directory}: no seed logs")
        for path in logs:
            try:
                parts, result = check(path.read_text(), path.stem)
                if reference:
                    original, expected = check((reference / path.name).read_text(), path.stem,
                                               node_only=True)
                    require(original == {"all"} and parts != original and result == expected,
                            f"{path.stem}: different split and unsharded schedules")
                    print(path.stem, "split matches unsharded schedule")
            except (ValueError, SyntaxError) as error:
                print(path, error, file=sys.stderr)
                failed = True
    return int(failed)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, help="unsharded same-seed node logs")
    parser.add_argument("directories", nargs="+")
    args = parser.parse_args()
    sys.exit(main(args.directories, args.reference))
