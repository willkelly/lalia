#!/usr/bin/env python3
"""Refuse every program or library that was built with the hooks for our tests.

    python3 tool/hook_check.py FILE...

One hook ends the process, another makes every key known. Whatever leaves our
machines goes through this check.
"""
from pathlib import Path
import re
import sys

FAULT = Path(__file__).resolve().parents[1] / "backend/core/src/fault.rs"


def mark():
    return re.search(r'TEST_SUPPORT: &str = "(.+)"', FAULT.read_text())[1].encode()


def marked(files):
    """The names of the files that hold the mark."""
    return [path.name for path in map(Path, files) if mark() in path.read_bytes()]


if __name__ == "__main__":
    if not sys.argv[1:]:
        raise SystemExit(__doc__)
    if found := marked(sys.argv[1:]):
        raise SystemExit(f"FAILED: built with the feature test-support: {', '.join(found)}")
