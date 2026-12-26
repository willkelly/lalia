#!/usr/bin/env python3
"""The app has the program that shares a screen, and it starts and encodes.

    python3 tool/share-check.py FOLDER

FOLDER holds a built or unpacked app. The program gets an invented screen
instead of opening the desktop picker. How it talks is in
backend/screen/src/program.rs.
"""
import os
from pathlib import Path
import struct
import subprocess
import sys


def refuse(reason):
    raise SystemExit(f"FAILED: {reason}")


def check(folder):
    windows = sys.platform == "win32"
    name = "lalia-share.exe" if windows else "lalia-share"
    found = [path for path in Path(folder).rglob(name) if path.is_file()]
    if len(found) != 1:
        refuse(f"{folder} has {len(found)} programs lalia-share, so nobody can share a screen")
    apps = ("lalia.exe",) if windows else ("lalia", "lalia-app")
    if not any(found[0].with_name(app).is_file() for app in apps):
        refuse(f"{found[0]} is not beside the app, which looks for it there")
    env = {name: value for name, value in os.environ.items()
           if name not in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR")}
    program = subprocess.Popen([found[0].resolve(), "--drawn"], env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def answer():
        head = program.stdout.read(17)
        if len(head) != 17:
            refuse(f"lalia-share ended with {program.wait()}")
        kind, number, size = struct.unpack(">BQQ", head)
        return kind, number, program.stdout.read(size)

    def ask(groups):
        # Normal quality, and one more picture with which a viewer can begin.
        program.stdin.write(struct.pack(">BQ", 2, groups))
        program.stdin.flush()

    try:
        ask(1)
        if answer() != (0, 640 << 32 | 360, b""):
            refuse("lalia-share does not open its invented screen")
        for groups in (2, 3):
            while True:
                kind, _, data = answer()
                if kind not in (3, 4) or not data.startswith((b"\0\0\1", b"\0\0\0\1")):
                    refuse(f"no picture from lalia-share, but {kind}: {data[:200]!r}")
                if kind == 4:
                    break
            ask(groups)
        # The app is gone, which stops it, also with pictures that nobody reads.
        program.stdin.close()
        program.stdout.close()
        program.wait(60)
    except OSError as error:
        refuse(f"lalia-share does not listen: {error}")
    finally:
        program.kill()
        program.wait()
    print("lalia-share starts and encodes an invented screen")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    check(sys.argv[1])
