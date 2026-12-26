#!/usr/bin/env python3
"""Clippy over all targets, red on any finding that clippy-known.txt does not hold.

clippy_new.py          run and compare
clippy_new.py write    run and write the list anew

The list has the count of each lint in each file, so moved lines change nothing.
A finding that is gone is red too, until its line is out of the list. Once the
list is empty, `-- -D warnings` replaces this program. The copies in
backend/vendor do not count: they are other people's code, with at most a small
repair of ours (see LALIA.md there).
"""
import collections
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
KNOWN = ROOT / "tools/clippy-known.txt"
VENDOR = "backend/vendor/"
COMMAND = (
    "cargo clippy --offline --locked --release --workspace --all-targets"
    " --message-format=json"
).split()


def findings(lines):
    """Each place once, although a library is also compiled as its own test."""
    places = set()
    for line in lines:
        message = json.loads(line).get("message") if line.startswith("{") else None
        if not isinstance(message, dict) or message["level"] not in ("warning", "error"):
            continue
        for span in message["spans"]:
            if span["is_primary"] and not span["file_name"].startswith(VENDOR):
                lint = (message["code"] or {"code": "rustc"})["code"]
                places.add((lint, span["file_name"], span["byte_start"]))
    return collections.Counter(place[:2] for place in places)


def errors(lines):
    """What the compiler says to each error. It is only in the messages."""
    messages = [json.loads(line).get("message") for line in lines if line.startswith("{")]
    return [m["rendered"] for m in messages if isinstance(m, dict) and m["level"] == "error"]


def text(counts):
    return "".join(f"{n} {lint} {file}\n" for (lint, file), n in sorted(counts.items()))


def differences(known, found):
    """The lines that only one of the two has, `+` for what is new."""
    old, new = set(known.splitlines()), set(found.splitlines())
    return [f"- {x}" for x in sorted(old - new)] + [f"+ {x}" for x in sorted(new - old)]


def main():
    run = subprocess.run(COMMAND, cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if run.returncode != 0:
        print("\n".join(errors(run.stdout.splitlines())))
        sys.exit("CLIPPY RED: it did not compile, or a lint is an error")
    found = text(findings(run.stdout.splitlines()))
    if sys.argv[1:] == ["write"]:
        KNOWN.write_text(found)
    elif changed := differences(KNOWN.read_text(), found):
        print("\n".join(changed))
        sys.exit("CLIPPY RED: not the findings of clippy-known.txt")
    print("CLIPPY GREEN")


if __name__ == "__main__":
    main()
