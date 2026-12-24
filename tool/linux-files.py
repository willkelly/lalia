#!/usr/bin/env python3
"""Choose, paste and drop synthetic files and pictures in the real Linux window.

linux-files.py BUNDLE OUT: BUNDLE is made with
"flutter build linux -t tool/files_check.dart", OUT gets a picture of the
window. It uses a virtual display only. Needs Xvfb, openbox, xdotool, import
and a C compiler with GTK 3.
"""
import hashlib
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import tempfile

TOOL = Path(__file__).resolve().parent
PNG = bytes.fromhex("89504e470d0a1a0a0000000d4948445200000001000000010100000000376ef924"
                    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082")


def main(bundle, out):
    work = Path(tempfile.mkdtemp())
    running = []

    def start(*command, wait=None, **kwargs):
        process = subprocess.Popen([str(c) for c in command], text=True, **kwargs)
        running.append(process)
        if wait:
            for line in process.stdout:
                if line.strip() == wait:
                    return process
                print(line, end="", flush=True)
            raise SystemExit(f"FAILED: {command[0]} ended early")
        return process

    try:
        read, write = os.pipe()
        start("Xvfb", "-displayfd", write, "-screen", "0", "1200x800x24", "-nolisten", "tcp",
              pass_fds=[write], stderr=subprocess.DEVNULL)
        os.close(write)
        with os.fdopen(read) as ready:
            display = f":{ready.readline().strip()}"
        env = {**os.environ, "DISPLAY": display, "GDK_BACKEND": "x11", "NO_AT_BRIDGE": "1",
               "HOME": str(work), "XDG_RUNTIME_DIR": str(work), "LIBGL_ALWAYS_SOFTWARE": "1",
               "DBUS_SESSION_BUS_ADDRESS": "unix:path=/nonexistent"}
        env.pop("WAYLAND_DISPLAY", None)
        flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk+-3.0"], text=True).split()
        source = work / "source"
        subprocess.run([shutil.which("clang") or "cc", "-w", TOOL / "gtk-source.c", "-o", source, *flags], check=True)

        def do(*args):
            subprocess.run(["xdotool", *map(str, args)], env=env, check=True, stdout=subprocess.DEVNULL)

        start("openbox", env=env)
        log = work / "log"
        log.touch()
        start(Path(bundle) / "lalia", env={**env, "LALIA_FILES_LOG": str(log)})
        lines = start("tail", "-n", "+1", "-f", log, wait="ready", stdout=subprocess.PIPE)
        do("search", "--sync", "--onlyvisible", "--name", "alia", "windowmove", "--sync", 80, 0)
        do("search", "--onlyvisible", "--name", "alia", "windowsize", "--sync", 1000, 720)

        name = work / "ein Bild #1 été.png"
        name.write_bytes(PNG)
        big = work / "big"
        big.write_bytes(PNG + bytes(range(256)) * 30000)  # Too large for one piece of X11.
        link, uri = work / "link", work / "uri"
        link.write_text("https://example.org/a.png\r\n")
        uri.write_text(name.as_uri() + "\r\n")
        text = work / "text"
        text.write_text("words")
        digest = {p: f"{p.stat().st_size} {hashlib.sha256(p.read_bytes()).hexdigest()}" for p in (name, big)}
        # Every case ends with a plain file, so that "nothing came" is seen too.
        cases = [
            ("a file", [f"text/uri-list={uri}"], f"file {name}"),
            ("a file and its name", [f"text/plain={text}", f"text/uri-list={uri}"], f"file {name}"),
            ("a picture without a file", [f"image/png={big}"], digest[big]),
            ("a picture from a browser", [f"text/uri-list={link}", f"image/png={name}"], digest[name]),
            ("a picture file with its picture", [f"image/png={big}", f"text/uri-list={uri}"], f"file {name}"),
            ("text with its picture", [f"UTF8_STRING={text}", f"image/png={name}"], None),
        ]
        end = [f"text/uri-list={uri}"]

        def hand_over(way, offers):
            if way == "COPY":
                owner = start(source, "COPY", *offers, wait="offered", env=env, stdout=subprocess.PIPE)
                do("mousemove", 600, 700, "click", 1)
                do("key", "ctrl+v")
                return owner
            owner = start(source, "DRAG", *offers, wait="offered", env=env, stdout=subprocess.PIPE)
            # A hand is slower: let go only after the window has said that it takes it.
            do("mousemove", 20, 20, "mousedown", 1, "mousemove", 45, 45, "sleep", 0.3,
               "mousemove", 600, 190, "sleep", 0.3, "mousemove", 610, 200, "sleep", 0.5, "mouseup", 1)
            return owner

        def picture():
            subprocess.run(["import", "-window", "root", Path(out) / "linux-files.png"], env=env, check=True)

        def took(seconds=20):
            if select.select([lines.stdout], [], [], seconds)[0]:
                return lines.stdout.readline().strip()
            return "nothing came"

        for way in ("COPY", "DRAG"):
            for what, offers, expected in cases:
                if way == "DRAG" and what == "text with its picture":
                    continue
                owners = [hand_over(way, offers)]
                if expected is None:
                    # Nothing is taken: the next line belongs to the plain file.
                    do("sleep", 1)
                    picture()
                    owners.append(hand_over(way, end))
                    expected = f"file {name}"
                line = took()
                for owner in owners:
                    if way == "COPY":
                        owner.terminate()
                    # A drag ends by itself. Until then it holds the mouse, and
                    # a click would be lost.
                    owner.wait()
                # Nobody is asked for a picture that is not taken.
                given = owners[0].stdout.read().split()
                ok = line == expected and not any(g.startswith("image/") for g in given) or (
                    line.startswith("picture Picture ") and line.endswith(expected))
                print(f"{'ok' if ok else 'FAILED'}: {way.lower()} {what}: {line}, given {given}", flush=True)
                if not ok:
                    picture()
                    raise SystemExit(1)
        def chooser():
            do("mousemove", 433, 704, "click", 1)
            do("search", "--sync", "--onlyvisible", "--name", "Choose files to share", "windowfocus", "--sync")

        plain = work / "plain file.txt"
        plain.write_text("words")
        chooser()
        do("key", "Escape")
        do("sleep", 1)
        chooser()
        # GTK opens its field for a path at the first slash.
        do("type", "--delay", 40, str(plain))
        do("sleep", 0.5, "key", "Return")
        line = took()
        ok = line == f"file {plain}"
        print(f"{'ok' if ok else 'FAILED'}: paperclip, cancelled and then used: {line}", flush=True)
        picture()
        if not ok:
            raise SystemExit(1)
        if (more := took(2)) != "nothing came":
            raise SystemExit(f"FAILED: one too many: {more}")
        print("GREEN: 12 of 12")
    finally:
        for process in reversed(running):
            if process.poll() is None:
                process.terminate()
                process.wait()
        shutil.rmtree(work)


main(*sys.argv[1:])
