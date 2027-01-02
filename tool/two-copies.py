#!/usr/bin/env python3
"""Start a finished app twice on this machine and let the copies talk.

    python3 tool/two-copies.py APP PROFILE_TOOL OUT [--old APP PROFILE_TOOL]

APP is the program of the app, PROFILE_TOOL the matching lalia-profile. OUT is
a new folder: it gets the screenshots, the logs and result.json. Everything in
the profiles is synthetic, and the copies only use 127.0.0.1.

With --old an older app and its tool make the profiles and write in them first.
Then one copy is new and talks to the old one, and at the end both are new. Each
new app must open the profile of the old one and have all its messages. Only the
first copy proves that by itself: nobody who could send them again runs then. Its
new app starts while the old one still runs.

With --close-series on Windows, check only closing the first window at different
times. Each start gets a new, unjoined profile.

On Linux this needs DISPLAY, xdotool, xclip, wmctrl, ImageMagick and openbox. A
program that ends in .exe is started there with Wine. On Windows and macOS it
needs a desktop session, as the machines of GitHub have one.
"""
import argparse
import contextlib
import itertools
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

LIMIT = 120  # Seconds for any one step. Reaching it is a failure.


def until(what, ready):
    """WHAT names it in the failure. A function gives the state of that moment."""
    end = time.monotonic() + LIMIT
    while time.monotonic() < end:
        if found := ready():
            return found
        time.sleep(0.2)
    raise SystemExit(f"FAILED: no {what() if callable(what) else what} within {LIMIT} s")


class X11:
    """Linux, and Windows programs under Wine."""

    def __init__(self):
        # Closing a window like a person does needs a window manager.
        self.manager = None
        if not self._managed():
            self.manager = subprocess.Popen(["openbox"], stdout=subprocess.DEVNULL)  # Its errors are for the log.
            until("window manager", self._managed)

    def _managed(self):
        if self.manager and self.manager.poll() is not None:
            raise SystemExit(f"FAILED: openbox ended with {self.manager.returncode}")
        return subprocess.run(["xdotool", "get_desktop"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL).returncode == 0

    def end(self):
        if self.manager:
            self.manager.kill()
            self.manager.wait()

    def _windows(self):
        found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Lalia$"],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        return set(found.stdout.split())

    def before(self):
        self.old = self._windows()

    def window(self, process):
        return next(iter(self._windows() - self.old), None)

    def shown(self, window, process):
        return window in self._windows()

    def places(self, window, process):
        # Without the frame of the window manager, which knows the screen itself.
        def ask(*words):
            return subprocess.run(["xdotool", *words], stdout=subprocess.PIPE, text=True, check=True).stdout
        place = dict(line.split("=") for line in ask("getwindowgeometry", "--shell", window).split())
        x, y, width, height = (int(place[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))
        return (x, y, x + width, y + height), (0, 0, *map(int, ask("getdisplaygeometry").split()))

    def type(self, window, text):
        subprocess.run(["xdotool", "windowactivate", "--sync", window], check=True)
        subprocess.run(["xdotool", "type", "--delay", "30", text], check=True)
        subprocess.run(["xdotool", "key", "Return"], check=True)

    def copy_file(self, path):
        # It stays in the background until something else is copied. Wine makes a Windows path of it.
        subprocess.run(["xclip", "-selection", "clipboard", "-t", "text/uri-list"], check=True,
                       input=path.as_uri().encode() + b"\r\n", stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def paste(self, window):
        subprocess.run(["xdotool", "windowactivate", "--sync", window, "key", "ctrl+v"], check=True)

    def click(self, window, process, right, bottom):
        area, _ = self.places(window, process)
        # The place on the screen would count the title bar twice.
        subprocess.run(["xdotool", "windowactivate", "--sync", window, "mousemove", "--window", window,
                        str(area[2] - area[0] - right), str(area[3] - area[1] - bottom), "click", "1"], check=True)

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

    def shown(self, window, process):
        return bool(self.u.IsWindowVisible(self.w.HWND(window)))

    def places(self, window, process):
        place, area = self.w.RECT(), self.w.RECT()
        if not (self.u.GetWindowRect(self.w.HWND(window), self.c.byref(place))
                and self.u.SystemParametersInfoW(0x30, 0, self.c.byref(area), 0)):  # SPI_GETWORKAREA
            raise self.c.WinError(self.c.get_last_error())
        return tuple((r.left, r.top, r.right, r.bottom) for r in (place, area))

    def _send(self, vk, scan, flags):
        event = self.Input(1, self.Key(vk, scan, flags, 0, 0))
        if self.u.SendInput(1, self.c.byref(event), self.c.sizeof(event)) != 1:
            raise self.c.WinError(self.c.get_last_error())

    def show(self, window):
        # In front already, it would take the key below for the way to its menu
        # and lose the first letter.
        if self.u.GetForegroundWindow() == window:
            return
        # A process may take the foreground just after a key press.
        self._send(0x12, 0, 0)
        self._send(0x12, 0, 2)
        self.u.SetForegroundWindow(self.w.HWND(window))
        until("foreground window", lambda: self.u.GetForegroundWindow() == window)

    def end_session(self, window, ends):
        """Sends what Windows sends when somebody logs off, and what follows if another program says no."""
        for message, value, wanted in ((0x11, 0, 1), (0x16, ends, 0)):  # WM_QUERYENDSESSION, WM_ENDSESSION
            answer = self.c.c_size_t()
            # The window has the five seconds that Windows gives. The last value says "log off".
            if not self.u.SendMessageTimeoutW(self.w.HWND(window), message, self.w.WPARAM(value),
                                              self.w.LPARAM(-0x80000000), 0, 5000, self.c.byref(answer)):
                raise SystemExit(f"FAILED: no answer to the message {message:#x}")
            if answer.value != wanted:
                raise SystemExit(f"FAILED: {answer.value} is the answer to the message {message:#x}")

    def type(self, window, text, end="\r"):
        self.show(window)
        time.sleep(1)  # The text field takes the focus after the window has it.
        for char in text.upper() + end:
            # Letters and space have the same number as key and as character.
            scan = self.u.MapVirtualKeyW(ord(char), 0)
            self._send(ord(char), scan, 0)
            self._send(ord(char), scan, 2)
            time.sleep(0.03)

    def copy_file(self, path):
        subprocess.run(["powershell", "-NoProfile", "-Command", "Set-Clipboard -LiteralPath $env:FILE"],
                       check=True, env={**os.environ, "FILE": str(path)})

    def paste(self, window):
        self.show(window)
        time.sleep(1)
        for vk, flags in ((0x11, 0), (0x56, 0), (0x56, 2), (0x11, 2)):  # Ctrl and V
            self._send(vk, self.u.MapVirtualKeyW(vk, 0), flags)

    def click(self, window, process, right, bottom):
        self.show(window)
        area, corner = self.w.RECT(), self.w.POINT()
        handle = self.w.HWND(window)
        dpi = self.u.GetDpiForWindow(handle)
        if not (dpi and self.u.GetClientRect(handle, self.c.byref(area))
                and self.u.ClientToScreen(handle, self.c.byref(corner))):
            raise self.c.WinError(self.c.get_last_error())
        scale = dpi / 96
        x = corner.x + area.right - round(right * scale)
        y = corner.y + area.bottom - round(bottom * scale)
        # The other copy can still be on the screen just after the foreground changes.
        if self.c.WinDLL("dwmapi").DwmFlush() != 0:
            raise SystemExit("FAILED: Windows could not finish drawing the foreground window")
        with self._pixels(x, y, scale) as green:
            target = self.download_button(green, scale)
        if target is None:
            raise SystemExit(f"FAILED: no Download arrow on the newest message near ({x}, {y})")
        dx, dy = target
        if self.u.GetForegroundWindow() != window or not self.u.SetCursorPos(x + dx, y + dy):
            raise SystemExit("FAILED: could not point at Download in the foreground window")
        print(f"Download: clicking ({x + dx}, {y + dy}) near ({x}, {y})", flush=True)
        self.u.mouse_event(2, 0, 0, 0, 0)  # The left button goes down and up.
        self.u.mouse_event(4, 0, 0, 0, 0)

    @contextlib.contextmanager
    def _pixels(self, x, y, scale):
        """Take the strip once. Reading each pixel from the screen itself is slow."""
        g = self.c.WinDLL("gdi32", use_last_error=True)
        self.u.GetDC.restype = g.CreateCompatibleDC.restype = self.w.HDC
        g.CreateCompatibleBitmap.restype = self.w.HBITMAP
        g.SelectObject.restype = self.w.HGDIOBJ
        with contextlib.ExitStack() as stack:
            def take(kind, value, release):
                if not value:
                    raise self.c.WinError(self.c.get_last_error())
                handle = kind(value)
                stack.callback(release, handle)
                return handle

            screen = take(self.w.HDC, self.u.GetDC(None), lambda dc: self.u.ReleaseDC(None, dc))
            copy = take(self.w.HDC, g.CreateCompatibleDC(screen), g.DeleteDC)
            left, top = round(16 * scale), round(80 * scale)
            width, height = 2 * left, top + round(40 * scale)
            bitmap = take(self.w.HBITMAP, g.CreateCompatibleBitmap(screen, width, height), g.DeleteObject)
            take(self.w.HGDIOBJ, g.SelectObject(copy, bitmap), lambda old: g.SelectObject(copy, old))
            if not g.BitBlt(copy, 0, 0, width, height, screen, x - left, y - top, 0x00CC0020):  # SRCCOPY
                raise self.c.WinError(self.c.get_last_error())
            yield lambda dx, dy: (g.GetPixel(copy, left + dx, top + dy) >> 8) & 255

    @staticmethod
    def download_button(green, scale):
        """Find the arrow relative to its usual place. A warning below the
        composer moves the whole chat up. Stay within the newest file row:
        an older message can have a Download button too."""
        for dy in range(round(24 * scale), -round(64 * scale) - 1, -1):
            for dx in range(-round(4 * scale), round(4 * scale) + 1):
                def lit(x, y):
                    return green(dx + round(x * scale), dy + round(y * scale)) >= 128

                # A line, a gap, the point, the two wings and a narrow stem.
                if (all(lit(x, 5) for x in (-4, 0, 4))
                        and not any(lit(x, 3) for x in (-4, 0, 4))
                        and lit(0, 1) and lit(-4, -2) and lit(3, -2)
                        and lit(-2, -5) and lit(1, -5)
                        and not lit(-5, -5) and not lit(4, -5)):
                    return dx, dy
        return None

    def picture(self, path):
        subprocess.run(["powershell", "-NoProfile", "-Command", """
            Add-Type -AssemblyName System.Windows.Forms, System.Drawing
            $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
            $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
            [System.Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
            $i.Save($env:PICTURE)"""], check=True, env={**os.environ, "PICTURE": str(path)})

    def close(self, window, process):
        if not self.u.PostMessageW(self.w.HWND(window), 0x10, 0, 0):  # WM_CLOSE
            raise self.c.WinError(self.c.get_last_error())

    def stacks(self, process, out):
        """Only the unjoined copy started by the close check."""
        import msvcrt

        cdb = Path(os.environ["ProgramFiles(x86)"]) / "Windows Kits/10/Debuggers/x64/cdb.exe"
        if cdb.is_file():
            with (out / "threads.txt").open("x+b") as log:
                with contextlib.suppress(OSError, subprocess.TimeoutExpired):
                    done = subprocess.run([cdb, "-pv", "-p", str(process.pid), "-c", "~* kb; q"],
                                          stdout=log, stderr=subprocess.STDOUT, timeout=60)
                    log.seek(0)
                    if not done.returncode and b"Child-SP" in log.read():
                        return
        # MiniDumpNormal includes the thread stacks and loaded modules.
        kernel = self.c.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = self.w.HANDLE
        dbg = self.c.WinDLL("dbghelp", use_last_error=True)
        handle = kernel.OpenProcess(0x0400 | 0x0010, False, process.pid)  # QUERY_INFORMATION | VM_READ
        if not handle:
            raise self.c.WinError(self.c.get_last_error())
        try:
            with (out / "close.dmp").open("xb") as dump:
                file = self.w.HANDLE(msvcrt.get_osfhandle(dump.fileno()))
                if not dbg.MiniDumpWriteDump(self.w.HANDLE(handle), process.pid, file, 0, None, None, None):
                    raise self.c.WinError(self.c.get_last_error())
        finally:
            kernel.CloseHandle(self.w.HANDLE(handle))


class Mac:
    ways = itertools.cycle(['keystroke "q" using command down',
                            'click (first button of window 1 whose subrole is "AXCloseButton")'])

    owner = None

    def __init__(self):
        # Before anything is timed. The folder goes with this object.
        self.folder = tempfile.TemporaryDirectory()
        subprocess.run(["swiftc", "-O", Path(__file__).with_name("quit-event.swift"),
                        "-o", Path(self.folder.name, "quit-event")], check=True)

    def _script(self, process, *lines):
        text = "\n".join(["on run argv", 'tell application "System Events"',
                          "tell (first process whose unix id is (item 1 of argv as integer))",
                          *lines, "end tell", "end tell", "end run"])
        return subprocess.run(["osascript", "-e", text, str(process.pid)], text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def before(self):
        pass

    def end(self):
        if self.owner:
            self.owner.kill()
            self.owner.wait()

    def window(self, process):
        return process if self._script(process, "count windows").stdout.strip() not in ("", "0") else None

    def shown(self, window, process):
        return self.window(process) is not None

    def places(self, window, process):
        place = self._script(process, "get {position, size} of window 1").stdout
        x, y, width, height = (int(n) for n in place.split(","))
        # macOS counts from the lower edge of the screen, the line above from the upper one.
        area = subprocess.check_output(["osascript", "-l", "JavaScript", "-e", """
            ObjC.import("AppKit"); const s = $.NSScreen.mainScreen, v = s.visibleFrame, top = s.frame.size.height;
            JSON.stringify([v.origin.x, top - v.origin.y - v.size.height,
                            v.origin.x + v.size.width, top - v.origin.y])"""], text=True)
        return (x, y, x + width, y + height), tuple(json.loads(area))

    def _do(self, window, *lines):
        result = self._script(window, *lines)
        if result.returncode:
            raise SystemExit("FAILED: " + result.stderr)

    def show(self, window):
        self._do(window, "set frontmost to true")

    def end_session(self, window, ends):
        _, reply = self.quit(window, "rlgo")
        if reply != "reply errn 0":
            raise SystemExit(f"FAILED: expected reply errn 0 to the log off, got {reply!r}")

    def quit(self, window, *reason):
        """Send Cmd+Q, or with a reason the quit event of a log off."""
        done = subprocess.run([Path(self.folder.name, "quit-event"), str(window.pid), *reason],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        print(f"The quit event {reason}: {done.stdout.strip()}, its sender ended with {done.returncode}", flush=True)
        if done.returncode or not done.stdout.strip() or "-1743" in done.stdout:
            raise SystemExit("FAILED: this machine did not let the check send the event, so this is NOT CHECKED")
        sent, reply = done.stdout.strip().split(" ", 1)
        return int(sent), reply

    def quit_twice(self, process, path):
        # The goodbye can be shorter than a query to System Events. Watch
        # only new log lines, starting before the first Cmd+Q.
        with path.open("rb") as log, contextlib.closing(select.kqueue()) as events:
            log.seek(0, os.SEEK_END)
            events.control([
                select.kevent(log.fileno(), filter=select.KQ_FILTER_VNODE, flags=select.KQ_EV_ADD | select.KQ_EV_CLEAR,
                              fflags=select.KQ_NOTE_WRITE),
                select.kevent(process.pid, filter=select.KQ_FILTER_PROC, flags=select.KQ_EV_ADD,
                              fflags=select.KQ_NOTE_EXIT),
            ], 0)
            def more():
                return process.poll() is None and events.control(None, 1, LIMIT)

            check_quits(lambda: self.quit(process), log, more)

    def type(self, window, text, end="\r"):
        self._do(window, "set frontmost to true", "delay 1", f'keystroke "{text}"', *["key code 36"] * bool(end))

    def copy_file(self, path):
        # A file can be gone from the clipboard when the program that copied it has
        # ended. Finder does not end, so this waits until the next file or the end.
        self.end()
        self.owner = subprocess.Popen(["osascript", "-e", "on run argv", "-e",
                                       "set the clipboard to POSIX file (item 1 of argv)", "-e", 'log "copied"',
                                       "-e", "delay 3600", "-e", "end run", str(path)], stderr=subprocess.PIPE)
        said, has = self.owner.stderr.readline(), self.clipboard()
        print(f"The clipboard has {has}", flush=True)
        if "furl" not in has:
            raise SystemExit(f"FAILED: this check could not copy {path}: {said}")

    def clipboard(self):
        """The kinds and sizes of what was copied. A paste that does nothing says no reason."""
        return subprocess.run(["osascript", "-e", "clipboard info"], text=True, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT).stdout.strip()

    def paste(self, window):
        self._do(window, "set frontmost to true", "delay 1", 'keystroke "v" using command down')

    def click(self, window, process, right, bottom):
        self.show(window)
        area, _ = self.places(window, process)
        subprocess.run(["osascript", "-l", "JavaScript", "-e", """
            ObjC.import("CoreGraphics");
            function run(at) {
              for (const what of [$.kCGEventMouseMoved, $.kCGEventLeftMouseDown, $.kCGEventLeftMouseUp]) {
                $.CGEventPost($.kCGHIDEventTap, $.CGEventCreateMouseEvent(null, what, {x: +at[0], y: +at[1]}, 0));
                delay(0.1);
              }
            }""", str(area[2] - right), str(area[3] - bottom)], check=True)

    def picture(self, path):
        subprocess.run(["screencapture", "-x", path], check=True)

    def close(self, window, process):
        self._do(window, "set frontmost to true", next(self.ways))


def check_quits(quit_app, log, more):
    # Lalia cancels Cmd+Q and ends itself once Dart has saved and said goodbye.
    user_canceled_err = ("reply errn -128", "error -128")
    _, first = quit_app()
    if first not in user_canceled_err:
        raise SystemExit("FAILED: expected userCanceledErr (-128) for the first Cmd+Q")
    while b" app closing\n" not in (lines := log.read()):
        if b" app closed\n" in lines or not more():
            raise SystemExit("FAILED: no start of the goodbye after Cmd+Q")
    if b" app closed\n" in lines:
        raise SystemExit("FAILED: goodbye already over before the second Cmd+Q")
    sent, second = quit_app()
    if second not in user_canceled_err:
        raise SystemExit("FAILED: no second Cmd+Q cancellation (expected userCanceledErr, -128)")
    # The goodbye can end while we wait for the sender to report the reply.
    # In the same millisecond we cannot prove which came first.
    for line in log:
        if line.endswith(b" app closed\n") and int(line.split()[0]) <= sent:
            raise SystemExit("FAILED: goodbye already over at the second Cmd+Q")


SAID = {"anna": "hello from the first copy", "ben": "hello from the second copy"}
WRITTEN = list(SAID.values())  # and what is written beside the files
CHAT = 0  # the tag of the feature


def windows_app(app, data):
    """Run the unpacked directory intact from a path outside the ANSI code page."""
    folder = data / "Lalia 東京"
    if folder.is_relative_to(app.parent):
        raise SystemExit("FAILED: put OUT outside the app directory")
    shutil.copytree(app.parent, folder)
    if (folder / "versions").is_dir():
        # The window checks need the process that owns the HWND. The starter
        # has its own trial and exits at once for a proven version.
        chosen, = (folder / "versions").glob("*.chosen")
        chosen.with_suffix("").rename(folder / "app")
        return folder / "app" / app.name
    return folder / app.name


def check_zone(saved):
    """The final name on NTFS must carry the Internet mark and no peer address."""
    try:
        mark = Path(f"{saved}:Zone.Identifier:$DATA").read_bytes()
    except OSError as error:
        raise SystemExit(f"FAILED: cannot read the Internet zone of {saved.name}: {error}") from error
    if mark != b"[ZoneTransfer]\r\nZoneId=3\r\n":
        raise SystemExit(f"FAILED: wrong Internet zone on {saved.name}")


def local_env(environment):
    # In particular, never pick up a profile or a library from another run.
    return {key: value for key, value in environment.items() if not key.upper().startswith("LALIA_")} | {
        "LALIA_V2_LOCAL_ONLY": "1",
    }


class Copy:
    def __init__(self, desk, app, out, name, env, profile):
        self.desk, self.app, self.out, self.name = desk, app, out, name
        self.env, self.profile = {**local_env(os.environ), **env}, profile
        self.runs = 0
        self.process = None

    @property
    def log_path(self):
        return self.profile.with_name(self.profile.name + "-log.txt")

    def log(self):
        path = self.log_path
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

    def bodies(self):
        """What the store holds. An own message is readable once the other copy has it."""
        path = self.profile / "lalia.sqlite3"
        if not path.exists():
            return []
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as store:
            return [row[0] for row in store.execute(
                "SELECT ifnull(body,X'') FROM entries JOIN sync_records ON record_no=record"
                " WHERE entries.feature=? AND mark=0", (CHAT,))]

    def texts(self):
        return sorted(next((t for t in WRITTEN if t.encode() in body), "another message") for body in self.bodies())

    def download_state(self, name):
        """Only for a failed download. Each test file has a different name and content."""
        path = self.profile / "lalia.sqlite3"
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as store:
            row = store.execute(
                "SELECT folder IS NOT NULL, target, saved, size, reached, whole"
                " FROM files LEFT JOIN file_bytes USING(hash,chat)"
                " WHERE feature=? AND item<>X'' AND name=?", (CHAT, name)).fetchone()
        if row is None:
            return "no download request recorded"
        folder, target, saved, size, reached, whole = row
        if folder and target and saved:
            return f"Lalia reports the file saved as {target!r}"
        request = "save requested" if folder else "no save requested"
        if whole and reached == size:
            return f"{request}, downloaded but not saved"
        return f"{request}, reached {reached or 0} of {size} bytes without a complete copy"

    def drafts(self):
        path = self.profile / "lalia.sqlite3"
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as store:
            return [row[0] for row in store.execute("SELECT text FROM drafts WHERE feature=?", (CHAT,))]

    def check_saved(self, messages, drafts):
        # Read before restarting. Sync could otherwise repair a loss.
        if (found := self.texts()) != sorted(messages):
            raise SystemExit(f"FAILED: {self.name} kept {found}, expected {sorted(messages)}")
        if (found := self.drafts()) != drafts:
            raise SystemExit(f"FAILED: {self.name} kept drafts {found}, expected {drafts}")

    def leave(self):
        """Asks the copy to close and returns its process once the window is gone."""
        asked = time.time()
        self.desk.close(self.window, self.process)
        sent = time.time()
        until(f"closed window of {self.name}", lambda: self.process.poll() is not None
              or not self.desk.shown(self.window, self.process))
        print(f"{self.name}: asked to close at {asked * 1000:.0f}, asking took {sent - asked:.1f} s, "
              f"window gone after {time.time() - sent:.1f} s", flush=True)
        return self.process

    def end(self, process):
        start = time.time()
        until(f"end of {self.name}", lambda: process.poll() is not None)
        # The app says goodbye to the other copy after its window has closed.
        print(f"{self.name}: the process ended {time.time() - start:.1f} s later", flush=True)
        if process.returncode:
            raise SystemExit(f"FAILED: {self.name} closed with {process.returncode}")

    def stop(self, impatient=False):
        if impatient:
            process = self.process
            self.desk.quit_twice(process, self.log_path)
        else:
            process = self.leave()
        self.end(process)
        self.process = None
        # Without a new start nothing may cut the goodbye short.
        if "app open" in self.log()[self.seen:] and not self.log().endswith("app closed\n"):
            raise SystemExit(f"FAILED: {self.name} ended before its goodbye was over")


def log_off(copy, peer):
    """Somebody logs off with a message sent and a text in the field, while the other copy is connected."""
    windows = sys.platform == "win32"

    def has_all():
        until(lambda: f"{sorted(WRITTEN)} at {copy.name}, only {copy.texts()}", lambda: copy.texts() == sorted(WRITTEN))

    def ends():
        if not windows:
            # The previous copy can log its goodbye after this one starts.
            before = len(copy.log())
        asked = time.monotonic()
        copy.desk.end_session(copy.window, 1)
        copy.end(copy.process)  # A crash would show in the exit code.
        if windows:
            return
        if (took := time.monotonic() - asked) > 5:
            raise SystemExit(f"FAILED: Lalia held up the log off for {took:.1f} s")
        if re.search(r"^\d+ app (closing|closed)\n", copy.log()[before:], re.MULTILINE):
            raise SystemExit("FAILED: Lalia said goodbye during the log off")

    if windows:
        copy.desk.end_session(copy.window, 0)
        time.sleep(2)
        if not copy._alive() or not copy.desk.shown(copy.window, copy.process):
            raise SystemExit("FAILED: another program stopped the log off, but Lalia closes")
    WRITTEN.append("sent before the end")
    copy.desk.type(copy.window, WRITTEN[-1])
    has_all()
    draft = "words before the end"
    copy.desk.type(copy.window, draft, end="")
    if windows:
        until("saved draft before log off", lambda: copy._alive() and copy.drafts() == [draft])
        copy.desk.end_session(copy.window, 1)
        copy.process.kill()  # Windows may do that now.
        copy.process.wait()
        copy.check_saved(WRITTEN, [draft])
    else:
        time.sleep(2)
        ends()
    copy.start()
    copy.logged("connected 1 direct 1")
    time.sleep(2)
    copy.desk.type(copy.window, "")
    WRITTEN.append(draft)
    has_all()
    if windows:
        until(f"restored draft at {peer.name}", lambda: peer.texts() == sorted(WRITTEN))
    # An update of a program ends no process on Windows, so this one has to end by itself.
    ends()
    copy.process = None
    if windows:
        copy.check_saved(WRITTEN, [])
    print("The log off kept the message and the words", flush=True)


def close_series(desk, app, out):
    for i in range(40):
        name = f"close-{i + 1}"
        home = out / "data" / name
        home.mkdir()
        copy = Copy(desk, [str(app)], out, name, {"LOCALAPPDATA": str(home), "USERPROFILE": str(home)},
                    home / "lalia-profiles/default")
        try:
            copy.start()
            visible = time.monotonic()
            time.sleep(3 * i / 39)  # Sweep from immediate close to three seconds after discovery.
            start = time.monotonic()
            print(f"{name}: closing after {start - visible:.3f} s, pid {copy.process.pid}", flush=True)
            desk.close(copy.window, copy.process)
            try:
                code = copy.process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                print(f"FAILED: {name} still running after 20 s", flush=True)
                desk.stacks(copy.process, out)
                raise
            print(f"{name}: exit {code} after {time.monotonic() - start:.3f} s", flush=True)
            if code or "app open" in copy.log():
                raise SystemExit(f"FAILED: {name} opened a profile or did not exit cleanly")
        finally:
            if copy.process and copy.process.poll() is None:
                copy.process.kill()
                copy.process.wait()
            (out / f"{name}-log.txt").write_text(copy.log(), "utf-8")
    print("GREEN: all 40 first windows closed and their processes ended")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("app", type=lambda p: Path(p).resolve())
    parser.add_argument("tool", type=lambda p: Path(p).resolve())
    parser.add_argument("out", type=lambda p: Path(p).resolve())
    parser.add_argument("--old", nargs=2, type=lambda p: Path(p).resolve(), metavar=("APP", "PROFILE_TOOL"))
    parser.add_argument("--close-series", action="store_true")
    args = parser.parse_args()
    if args.close_series and (sys.platform != "win32" or args.old):
        parser.error("--close-series requires Windows and a single app")
    args.out.mkdir(parents=True)
    wine = ["wine"] if sys.platform == "linux" and args.app.suffix == ".exe" else []
    desk = {"linux": X11, "win32": Windows, "darwin": Mac}[sys.platform]()
    data = args.out / "data"
    data.mkdir()
    if sys.platform == "win32":
        args.app = windows_app(args.app, data)
        print(f"Testing {args.app}", flush=True)
        if args.close_series:
            return close_series(desk, args.app, args.out)

    def native(path):
        # Wine shows the whole file system as drive Z:.
        return "Z:" + str(path).replace("/", "\\") if wine else str(path)

    # Without a profile the app opens no connection. This holds even if that changes.
    clean = {"HOME": str(data), "XDG_DATA_HOME": str(data / "share"), "LOCALAPPDATA": native(data)}
    home = data
    if wine or sys.platform == "win32":
        del clean["HOME"], clean["XDG_DATA_HOME"]
        clean["USERPROFILE"] = native(data)
        plain = data / "lalia-profiles/default"
        if wine:  # It always sets these folders itself.
            def folder(name):
                path = subprocess.check_output(["wine", "cmd", "/c", f"echo %{name}%"], text=True).strip()
                return Path(subprocess.check_output(["winepath", "-u", path], text=True).strip())
            home, plain = folder("USERPROFILE"), folder("LOCALAPPDATA") / "lalia-profiles/default"
    elif sys.platform == "darwin":
        (data / "Library/Application Support").mkdir(parents=True)
        plain = data / "Library/Application Support/lalia-profiles/default"
    else:
        plain = data / "share/lalia-profiles/default"

    copies = []
    try:
        # What a person sees who only unpacks and starts it.
        first = Copy(desk, [*wine, str(args.app)], args.out, "first", clean, plain)
        copies.append(first)
        first.start()
        first.logged("app not joined")
        time.sleep(2)  # The picture is for a person. Let the last frame arrive.
        desk.picture(args.out / "first-start.png")
        window, area = desk.places(first.window, first.process)
        print(f"The window is at {window}, the screen has room at {area}", flush=True)
        if window[0] < area[0] or window[1] < area[1] or window[2] > area[2] or window[3] > area[3]:
            raise SystemExit("FAILED: the window is not fully on the screen")
        first.stop()

        old_app, old_tool = args.old or (args.app, args.tool)

        def tool(*words):
            done = subprocess.run([*wine, str(old_tool), *words], env={**local_env(os.environ), **clean},
                                  stdout=subprocess.PIPE, text=True)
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
        homes = {}
        for path in (anna, ben):
            others = ",".join(str(p) for name, p in ports.items() if name != path.name)
            env = {**clean, "LALIA_V2_PROFILE": native(path),
                   "LALIA_V2_PORT": str(ports[path.name]), "LALIA_V2_PEER_PORTS": others}
            homes[path.name] = home
            if sys.platform == "win32":
                homes[path.name] = data / f"{path.name} 私用"
                homes[path.name].mkdir()
                env["USERPROFILE"] = str(homes[path.name])
            copies.append(Copy(desk, [*wine, str(old_app)], args.out, path.name, env, path))
        pair = copies[1:]
        names = []

        def exchange_files(run):
            """Each copy pastes a file into its message field, and the other one downloads it."""
            files = {}
            # Both first: a copy that has once received a file could offer files only because of that.
            for giver in pair:
                files[giver] = file = data / f"{giver.name} {run}.bin"
                file.write_bytes(bytes(range(256)) * 2000 + file.name.encode())
                desk.copy_file(file)
                desk.paste(giver.window)
                time.sleep(3)  # Nothing outside the window says when the file waits in the field.
                desk.picture(args.out / f"files{run}-{giver.name}.png")
            # The second one's own file still waits above its message field, and moves the chat up.
            for (giver, taker), waits in ((pair, 71), (pair[::-1], 0)):
                file = files[giver]
                names.append(file.name)
                caption = f"{('first', 'second')[run - 1]} file from {giver.name}"
                WRITTEN.append(caption)
                desk.type(giver.window, caption)
                paste = f"files{run}-{giver.name}.png"
                until(lambda: f"{caption!r} at {taker.name}, only {taker.texts()}; see {paste}",
                      lambda: taker.texts() == sorted(WRITTEN))
                # A failed paste can still send the caption. The generated
                # file name appears only in the attachment, never in the text.
                if not any(caption.encode() in b and file.name.encode() in b for b in taker.bodies()):
                    raise SystemExit(f"FAILED: {taker.name} got {caption!r} without {file.name!r}; "
                                     f"see {giver.name}'s message field in {paste} and failure-{giver.name}.png")
                time.sleep(2)
                # The button of the last message. It is found by its place, so a new layout moves it.
                # The newest message stands at the bottom, in a short chat too.
                saved = homes[taker.name] / "Downloads/Lalia" / file.name
                try:
                    desk.click(taker.window, taker.process, 49, 120 + waits)
                    until(f"a byte-for-byte copy of {file.name!r} in the downloads of {taker.name}",
                          lambda: saved.exists() and saved.read_bytes() == file.read_bytes())
                except (Exception, SystemExit):
                    print(f"{taker.name} received the attachment. See failure-{taker.name}.png "
                          f"and failure-{giver.name}.png for the file cards.", flush=True)
                    try:
                        print(f"{file.name!r}: {taker.download_state(file.name)}", flush=True)
                    except sqlite3.Error as error:
                        print(f"Could not read the download state: {error}", flush=True)
                    raise
                if sys.platform == "win32" and taker.app == [str(args.app)]:
                    check_zone(saved)
                print(f"{taker.name}: downloaded {file.name!r}", flush=True)

        for run in (1, 2):
            for copy in pair:
                copy.start()
            for copy in pair:
                copy.logged("connected 1 direct 1")
            if run == 1:
                for copy in pair:
                    desk.type(copy.window, SAID[copy.name])
                    wanted = sorted(text for name, text in SAID.items() if name <= copy.name)
                    for side in pair:
                        until(lambda: f"{wanted} at {side.name}, only {side.texts()}", lambda: side.texts() == wanted)
            exchange_files(run)
            for copy in pair:
                if copy.texts() != sorted(WRITTEN):
                    raise SystemExit(f"FAILED: {copy.name} has {copy.texts()} in run {run}")
                desk.show(copy.window)
                time.sleep(2)
                desk.picture(args.out / f"run{run}-{copy.name}.png")
            if run == 1:
                for copy in pair:
                    copy.stop()
                if sys.platform == "win32":
                    for copy in pair:
                        copy.check_saved(WRITTEN, [])
            pair[1].app = [*wine, str(args.app)]
        # A second start of a profile waits, and opens it when the first has ended. The other
        # copy is away: it would send again what the new app lost, before anybody could look.
        pair[1].stop()
        first_app = pair[0].process
        pair[0].app = [*wine, str(args.app)]
        try:
            pair[0].start()
            pair[0].logged("app start")
            time.sleep(3)
            if "app open" in pair[0].log()[pair[0].seen:]:
                raise SystemExit("FAILED: two apps have the same profile open")
        finally:
            if first_app.poll() is None:
                first_app.kill()
                first_app.wait()
        pair[0].logged("app open")
        until(lambda: f"{sorted(WRITTEN)} in the profile that anna took over, only {pair[0].texts()}",
              lambda: pair[0].texts() == sorted(WRITTEN))
        time.sleep(2)  # Nothing says when the picture shows the messages. It is only for people.
        desk.show(pair[0].window)
        desk.picture(args.out / "taken-over-anna.png")
        pair[1].start()
        for copy in pair:
            copy.logged("connected 1 direct 1")
        # The other copy vanishes, so the goodbye to it takes long. Meanwhile
        # the person starts the app again.
        stays, vanishes = pair
        vanishes.process.kill()
        vanishes.process.wait()
        vanishes.process = None
        leaving = stays.leave()
        try:
            stays.start()
            stays.logged("app open")
            stays.end(leaving)
        finally:
            if leaving.poll() is None:
                leaving.kill()
                leaving.wait()
        if sys.platform in ("win32", "darwin"):
            vanishes.start()
            for copy in pair:
                copy.logged("connected 1 direct 1")
            if sys.platform == "darwin":
                # A frozen copy does not answer, so the goodbye takes longer.
                stays.process.send_signal(signal.SIGSTOP)
                try:
                    vanishes.stop(impatient=True)
                finally:
                    stays.process.send_signal(signal.SIGCONT)
                vanishes.start()
                vanishes.logged("connected 1 direct 1")
            log_off(stays, vanishes)
            vanishes.stop()
        else:
            stays.stop()
        for copy in copies:
            text = copy.log()
            if any(words in text for words in (*WRITTEN, *names, "Anna", "Ben", str(anna), str(ben))):
                raise SystemExit(f"FAILED: the log of {copy.name} holds a text, a name or a path")
            if broken := [line for line in text.splitlines() if not re.match(r"\d{13} (app|rust|updates) ", line)]:
                raise SystemExit(f"FAILED: the log of {copy.name} has a damaged line: {broken[0]!r}")
        (args.out / "result.json").write_text(json.dumps({"texts": pair[0].texts(), "result": "GREEN"}))
        print("GREEN: two copies exchanged messages and files, and both kept the messages over a restart")
    except BaseException:
        # First the screen as it is, then every window that is still there.
        with contextlib.suppress(Exception, SystemExit):
            desk.picture(args.out / "failure.png")
        for copy in copies:
            if copy.process and copy.process.poll() is None:
                with contextlib.suppress(Exception, SystemExit):
                    desk.show(copy.window)
                    time.sleep(1)
                    desk.picture(args.out / f"failure-{copy.name}.png")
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
