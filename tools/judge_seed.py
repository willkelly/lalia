"""Check one split run of the seed suite, including its two whole-run coverage tables."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import tomllib


def check(ok, reason):
    if not ok:
        raise SystemExit(reason)


def one(text, prefix):
    lines = [line.removeprefix(prefix) for line in text.splitlines() if line.startswith(prefix)]
    check(len(lines) == 1, f"expected one {prefix}record, found {len(lines)}")
    return lines[0]


def names(text, prefix):
    values = json.loads(one(text, prefix))
    check(isinstance(values, list) and values and all(isinstance(v, str) and v for v in values)
          and len(values) == len(set(values)), f"invalid or duplicate {prefix}names")
    return values


def coverage(logs, label, declaration):
    required = names(logs["0"], declaration)
    totals = Counter()
    for key, text in logs.items():
        check(names(text, declaration) == required, f"batch {key}: different {declaration}names")
        rows = re.findall(rf"^{label} (\d+) (.+)$", text, re.M)
        counts = {name: int(value) for value, name in rows}
        check(len(counts) == len(rows), f"batch {key}: duplicate {label} row")
        if label == "peer-bridge":
            check(counts.keys() == set(required), f"batch {key}: missing or extra bridge row")
        totals.update(counts)
    missing = [name for name in required if not totals[name]]
    check(not missing, f"{label} missing or zero: {missing}")
    print(label, len(required), "required rows reached")


def wave(folder, seed, limit, kind, pin, tests, reducers):
    path = folder / f"{seed}-{kind}"
    log = (path / "runner.log").read_text()
    head, tree, base, part, raw = one(log, "pin ").split(" ", 4)
    bins = json.loads(raw)
    check([head, tree, bins["sync_peers"][1], bins["sync_reducers"][1]] == pin
          and (base, part) == (seed, kind), f"{kind}: wrong pin")
    check(names(log, "tests ") == tests, "different test lists")
    cores, mem, load, free, requested, admitted = one(log, "resources ").split()
    cap = 4 if int(mem) < 60 or float(load) >= 32 else limit
    allowed = min(limit, int(cores), int(free), (int(mem) - 16) // 3, cap)
    check(int(requested) == limit and 1 <= int(admitted) == allowed, f"{kind}: bad worker admission")
    main = "commands_loss_and_restart"
    if kind == "batches":
        expected = {str(i): ("sync_peers", main) for i in range(20)}
    else:
        expected = {t.replace(":", "_"): ("sync_peers", t) for t in tests if t != main}
        expected["reducers"] = ("sync_reducers", "all")
        check(len(expected) == len(tests), "test filename collision")
    active, logs, peak = set(), {}, 0
    events = [line for line in log.splitlines() if line.startswith("P47 ")]
    check(events and events.pop() == f"P47 END {seed} {kind} 0", f"{kind}: missing or bad END")
    for line in events:
        _, event, key, *fields = line.split()
        check(key in expected and key not in logs, f"{kind}: unexpected or repeated {key}")
        binary, test = expected[key]
        if event == "START":
            check(key not in active and fields[1:] == [binary, test], f"bad start: {line}")
            active.add(key)
            peak = max(peak, len(active))
            check(peak <= allowed, f"{kind}: worker limit exceeded")
            continue
        check(event == "RESULT" and key in active and len(fields) == 4, f"bad result: {line}")
        active.remove(key)
        check((path / f"{key}.log").is_file(), f"{kind} missing: {key}.log")
        check(fields[:2] == [seed, "0"] and (path / f"{key}.exit").read_text() == "0\n", line)
        data = (path / f"{key}.log").read_bytes()
        check(hashlib.sha256(data).hexdigest() == fields[-1], f"{key}: wrong digest")
        text = logs[key] = data.decode()
        check("panicked at " not in text and "FIRST FAILURE WRITE ERROR" not in text, f"{key}: failure")
        passed, filtered = (reducers, 0) if binary == "sync_reducers" else (1, len(tests) - 1)
        summary = f"ok. {passed} passed; 0 failed; 0 ignored; 0 measured; {filtered} filtered out;"
        check(one(text, "test result: ").startswith(summary), f"{key}: wrong counts")
        if binary == "sync_peers":
            check(f"test {test} ... ok" in text.splitlines(), f"{key}: missing test {test}")
        if kind == "batches":
            check(re.findall(r"^peer-\w+: LALIA_BATCH=(\d+) ended$", text, re.M) == [key],
                  f"incomplete batch {key}")
    check(logs.keys() == expected.keys(), f"{kind} missing: {sorted(expected.keys() - logs.keys())}")
    check({p.stem for p in path.glob("*.log")} == expected.keys() | {"runner"}, f"{kind}: extra log")
    check({p.stem for p in path.glob("*.exit")} == expected.keys(), f"{kind}: wrong exits")
    check((path / "exit").read_text() == "0\n" and not list(path.glob("first*")), f"{kind}: failure")
    print(kind, len(logs), "programs passed, peak workers", peak)
    return logs


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("folder", type=Path)
parser.add_argument("seed")
parser.add_argument("max_workers", type=int)
parser.add_argument("--batches-only", action="store_true")
args = parser.parse_args()
suite = tomllib.loads(Path(__file__).with_name("landing-tests.toml").read_text())["suite"]["seeds"]
total, remainder = divmod(suite["passed"], len(suite["command"].split()) - 1)
pin = (args.folder / f"{args.seed}.pin").read_text().split()
workers = int((args.folder / f"{args.seed}.workers").read_text())
check(1 <= workers == args.max_workers <= 12, "wrong worker pin")
tests = names((args.folder / f"{args.seed}-batches/runner.log").read_text(), "tests ")
check("commands_loss_and_restart" in tests and not remainder and total > len(tests), "seed inventory")
for kind in ["batches"] if args.batches_only else ["batches", "singles"]:
    logs = wave(args.folder, args.seed, args.max_workers, kind, pin, tests, total - len(tests))
    if kind == "batches":
        coverage(logs, "peer-seen", "peer-required ")
        coverage(logs, "peer-bridge", "peer-bridge-required ")
