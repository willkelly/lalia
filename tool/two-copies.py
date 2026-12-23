#!/usr/bin/env python3
"""Start a finished app twice on this machine and let the copies talk.

    python3 tool/two-copies.py APP PROFILE_TOOL OUT

APP is the program of the app, PROFILE_TOOL the matching lalia-profile. OUT is
a new folder: it gets the screenshots, the logs and result.json. Everything in
the profiles is synthetic, and the copies only use 127.0.0.1.

On Linux this needs DISPLAY, xdotool, wmctrl, ImageMagick and openbox. A
program that ends in .exe is started there with Wine. On Windows and macOS it
needs a desktop session, as the machines of GitHub have one.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

LIMIT = 120  # Seconds for any one step. Reaching it is a failure.


def until(what, ready):
    end = time.monotonic() + LIMIT
    while time.monotonic() < end:
        if found := ready():
            return found
        time.sleep(0.2)
    raise SystemExit(f"FAILED: no {what} within {LIMIT} s")


class X11:
    """Linux, and Windows programs under Wine."""

    def __init__(self):
        # Closing a window like a person does needs a window manager.
        self.manager = None
        if not self._managed():
            self.manager = subprocess.Popen(["openbox"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            until("window manager", self._managed)

    def _managed(self):
        return subprocess.run(["xdotool", "get_desktop"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL).returncode == 0

    def end(self):
        if self.manager:
            self.manager.kill()
            self.manager.wait()

    def _windows(self):
        found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^lalia$"],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        return set(found.stdout.split())

    def before(self):
        self.old = self._windows()

    def window(self, process):
        return next(iter(self._windows() - self.old), None)

    def type(self, window, text):
        subprocess.run(["xdotool", "windowactivate", "--sync", window], check=True)
        subprocess.run(["xdotool", "type", "--delay", "30", text], check=True)
        subprocess.run(["xdotool", "key", "Return"], check=True)

    def show(self, window):
        subprocess.run(["xdotool", "windowactivate", "--sync", window], check=True)

    def picture(self, path):
        subprocess.run(["import", "-window", "root", path], check=True)

    def close(self, window, process):
        # Ask as the close button does. xdotool can only destroy it.
        subprocess.run(["wmctrl", "-i", "-c", window], check=True)


class Windows:
    def __init__(self):
        import ctypes
        from ctypes import wintypes
        self.c, self.w, self.u = ctypes, wintypes, ctypes.WinDLL("user32", use_last_error=True)

        class Key(ctypes.Structure):
            _fields_ = [("vk", wintypes.WORD), ("scan", wintypes.WORD), ("flags", wintypes.DWORD),
                        ("time", wintypes.DWORD), ("extra", ctypes.c_size_t)]

        class Input(ctypes.Structure):
            # The union with the larger mouse event sets the size.
            _fields_ = [("type", wintypes.DWORD), ("key", Key), ("rest", ctypes.c_byte * 8)]
        self.Key, self.Input = Key, Input
        self.u.SetProcessDPIAware()

    def before(self):
        pass

    def end(self):
        pass

    def window(self, process):
        found = []
        kind = self.c.WINFUNCTYPE(self.w.BOOL, self.w.HWND, self.w.LPARAM)

        def look(handle, _):
            pid = self.w.DWORD()
            self.u.GetWindowThreadProcessId(self.w.HWND(handle), self.c.byref(pid))
            if pid.value == process.pid and self.u.IsWindowVisible(self.w.HWND(handle)):
                found.append(handle)
            return True
        self.u.EnumWindows(kind(look), 0)
        return next(iter(found), None)

    def _send(self, vk, scan, flags):
        event = self.Input(1, self.Key(vk, scan, flags, 0, 0))
        if self.u.SendInput(1, self.c.byref(event), self.c.sizeof(event)) != 1:
            raise self.c.WinError(self.c.get_last_error())

    def show(self, window):
        # A process may take the foreground just after a key press.
        self._send(0x12, 0, 0)
        self._send(0x12, 0, 2)
        self.u.SetForegroundWindow(self.w.HWND(window))
        until("foreground window", lambda: self.u.GetForegroundWindow() == window)

    def type(self, window, text):
        self.show(window)
        time.sleep(1)  # The text field takes the focus after the window has it.
        for char in text.upper() + "\r":
            # Letters and space have the same number as key and as character.
            scan = self.u.MapVirtualKeyW(ord(char), 0)
            self._send(ord(char), scan, 0)
            self._send(ord(char), scan, 2)
            time.sleep(0.03)

    def picture(self, path):
        subprocess.run(["powershell", "-NoProfile", "-Command", """
            Add-Type -AssemblyName System.Windows.Forms, System.Drawing
            $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
            $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
            [System.Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
            $i.Save($env:PICTURE)"""], check=True, env={**os.environ, "PICTURE": str(path)})

    def close(self, window, process):
        self.u.PostMessageW(self.w.HWND(window), 0x10, 0, 0)  # WM_CLOSE


class Mac:
    def _script(self, process, *lines):
        text = "\n".join(["on run argv", 'tell application "System Events"',
                          "tell (first process whose unix id is (item 1 of argv as integer))",
                          *lines, "end tell", "end tell", "end run"])
        return subprocess.run(["osascript", "-e", text, str(process.pid)], text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def before(self):
        pass

    def end(self):
        pass

    def window(self, process):
        return process if self._script(process, "count windows").stdout.strip() not in ("", "0") else None

    def _do(self, window, *lines):
        result = self._script(window, *lines)
        if result.returncode:
            raise SystemExit("FAILED: " + result.stderr)

    def show(self, window):
        self._do(window, "set frontmost to true")

    def type(self, window, text):
        self._do(window, "set frontmost to true", "delay 1", f'keystroke "{text}"', "key code 36")

    def picture(self, path):
        subprocess.run(["screencapture", "-x", path], check=True)

    def close(self, window, process):
        self._do(window, "set frontmost to true", 'keystroke "q" using command down')


class Copy:
    def __init__(self, desk, app, out, name, env, profile):
        self.desk, self.app, self.out, self.name = desk, app, out, name
        self.env, self.profile = {**os.environ, **env}, profile
        self.runs = 0
        self.process = None

    def log(self):
        path = self.profile.with_name(self.profile.name + "-log.txt")
        return path.read_text("utf-8", "replace") if path.exists() else ""

    def start(self):
        self.runs += 1
        self.seen = len(self.log())
        self.desk.before()
        with open(self.out / f"{self.name}-{self.runs}.txt", "wb") as output:
            self.process = subprocess.Popen([*self.app], env=self.env, stdout=output, stderr=output)
        self.window = until(f"window of {self.name}", lambda: self._alive() and self.desk.window(self.process))

    def _alive(self):
        if self.process.poll() is not None:
            raise SystemExit(f"FAILED: {self.name} ended with {self.process.returncode}")
        return True

    def logged(self, text):
        until(f"{text!r} in the log of {self.name}",
              lambda: self._alive() and text in self.log()[self.seen:])

    def texts(self):
        path = self.profile / "lalia.sqlite3"
        if not path.exists():
            return []
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as store:
            return sorted(row[0] for row in store.execute("SELECT text FROM item_texts"))

    def stop(self):
        self.desk.close(self.window, self.process)
        until(f"end of {self.name}", lambda: self.process.poll() is not None)
        if self.process.returncode:
            raise SystemExit(f"FAILED: {self.name} closed with {self.process.returncode}")
        self.process = None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("app", type=lambda p: Path(p).resolve())
    parser.add_argument("tool", type=lambda p: Path(p).resolve())
    parser.add_argument("out", type=lambda p: Path(p).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    wine = ["wine"] if sys.platform == "linux" and args.app.suffix == ".exe" else []
    desk = {"linux": X11, "win32": Windows, "darwin": Mac}[sys.platform]()
    data = args.out / "data"
    data.mkdir()

    def native(path):
        # Wine shows the whole file system as drive Z:.
        return "Z:" + str(path).replace("/", "\\") if wine else str(path)

    # Without a profile the app opens no connection. This holds even if that changes.
    clean = {"LALIA_V2_LOCAL_ONLY": "1", "HOME": str(data), "XDG_DATA_HOME": str(data / "share"), "LOCALAPPDATA": native(data)}
    if wine or sys.platform == "win32":
        del clean["HOME"], clean["XDG_DATA_HOME"]
        plain = data / "Lalia/profile"
    elif sys.platform == "darwin":
        (data / "Library/Application Support").mkdir(parents=True)
        plain = data / "Library/Application Support/Lalia/profile"
    else:
        plain = data / "share/lalia/profile"

    copies = []
    try:
        # What a person sees who only unpacks and starts it.
        first = Copy(desk, [*wine, str(args.app)], args.out, "first", clean, plain)
        copies.append(first)
        first.start()
        first.logged("not opened")
        time.sleep(2)  # The picture is for a person. Let the last frame arrive.
        desk.picture(args.out / "first-start.png")
        first.stop()

        def tool(*words):
            done = subprocess.run([*wine, str(args.tool), *words], stdout=subprocess.PIPE, text=True)
            if done.returncode:
                raise SystemExit(f"FAILED: lalia-profile {words[0]} ended with {done.returncode}")
            return done.stdout.strip()

        base = data / "two-copies"
        base.mkdir()
        anna, ben = base / "anna", base / "ben"
        network = tool("create", native(anna), "Anna")
        request = tool("prepare", native(ben), "Ben", network)
        tool("join", native(ben), tool("admit", native(anna), request))

        ports = {"anna": 47811, "ben": 47812}
        for path in (anna, ben):
            others = ",".join(str(p) for name, p in ports.items() if name != path.name)
            env = {**clean, "LALIA_V2_PROFILE": native(path),
                   "LALIA_V2_PORT": str(ports[path.name]), "LALIA_V2_PEER_PORTS": others}
            copies.append(Copy(desk, [*wine, str(args.app)], args.out, path.name, env, path))
        pair = copies[1:]
        said = {"anna": "hello from the first copy", "ben": "hello from the second copy"}
        for run in (1, 2):
            for copy in pair:
                copy.start()
            for copy in pair:
                copy.logged("connected 1 direct 1")
            if run == 1:
                for copy in pair:
                    desk.type(copy.window, said[copy.name])
                    wanted = sorted(text for name, text in said.items() if name <= copy.name)
                    for side in pair:
                        until(f"{wanted} at {side.name}, only {side.texts()}", lambda: side.texts() == wanted)
            for copy in pair:
                if copy.texts() != sorted(said.values()):
                    raise SystemExit(f"FAILED: {copy.name} has {copy.texts()} in run {run}")
                desk.show(copy.window)
                time.sleep(2)
                desk.picture(args.out / f"run{run}-{copy.name}.png")
            for copy in pair:
                copy.stop()
        for copy in copies:
            text = copy.log()
            if any(words in text for words in (*said.values(), "Anna", "Ben", str(anna), str(ben))):
                raise SystemExit(f"FAILED: the log of {copy.name} holds a text, a name or a path")
        (args.out / "result.json").write_text(json.dumps({"texts": pair[0].texts(), "result": "GREEN"}))
        print("GREEN: two copies exchanged messages, and both kept them over a restart")
    except BaseException:
        with contextlib.suppress(Exception):
            desk.picture(args.out / "failure.png")
        raise
    finally:
        for copy in copies:
            if copy.process and copy.process.poll() is None:
                copy.process.kill()
                copy.process.wait()
            (args.out / f"{copy.name}-log.txt").write_text(copy.log(), "utf-8")
        desk.end()


if __name__ == "__main__":
    main()
