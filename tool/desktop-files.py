#!/usr/bin/env python3
"""Paste, drop and choose synthetic files and pictures on Windows or macOS.

    python3 tool/desktop-files.py APP SOURCE OUT

APP is the program that "flutter build SYSTEM -t tool/files_check.dart" makes,
SOURCE the program of tool/files-source. OUT is a new folder: it gets the
screenshots and the logs. It moves the mouse, so it is for the machines of
GitHub. linux-files.py does the same on Linux.
"""
import hashlib
from importlib import import_module
from pathlib import Path
import struct
import subprocess
import sys
import time
import unicodedata
import zlib

copies = import_module("two-copies")


def png(width, height, rest=b""):
    """A red picture. What follows its end counts for nobody but belongs to the file."""
    def part(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + b"\xff\0\0" * width) * height
    return (b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b"") + rest)


def size_of(picture):
    """Width and height of a PNG or a bitmap whose pixels are all there, or None."""
    if picture[:2] == b"BM" and len(picture) == struct.unpack_from("<I", picture, 2)[0]:
        start, = struct.unpack_from("<I", picture, 10)
        width, height, _, bits = struct.unpack_from("<iiHH", picture, 18)
        if len(picture) - start >= (width * bits + 31) // 32 * 4 * abs(height):
            return width, abs(height)
    if picture.startswith(b"\x89PNG\r\n\x1a\n"):
        at, data = 8, b""
        while at < len(picture):
            length, kind = struct.unpack_from(">I4s", picture, at)
            if kind == b"IDAT":
                data += picture[at + 8:at + 8 + length]
            if kind == b"IEND":
                width, height = struct.unpack_from(">II", picture, 16)
                return (width, height) if len(zlib.decompress(data)) > width * height // 8 else None
            at += length + 12
    return None


class Windows(copies.Windows):
    def inside(self, window, process):
        area, corner = self.w.RECT(), self.w.POINT()
        self.u.GetClientRect(self.w.HWND(window), self.c.byref(area))
        self.u.ClientToScreen(self.w.HWND(window), self.c.byref(corner))
        return corner.x, corner.y, corner.x + area.right, corner.y + area.bottom

    def mouse(self, *steps):
        for what, x, y in steps:
            self.u.SetCursorPos(x, y)
            if what in ("down", "up"):
                self.u.mouse_event(2 if what == "down" else 4, 0, 0, 0, 0)
            time.sleep(0.2)

    def screen(self):
        return self.u.GetSystemMetrics(0), self.u.GetSystemMetrics(1)

    def clipboard(self):
        return f"{self.u.CountClipboardFormats()} formats"

    def asks(self, window, process):
        """Whether a dialog of the app is in front."""
        front, pid = self.u.GetForegroundWindow(), self.w.DWORD()
        self.u.GetWindowThreadProcessId(self.w.HWND(front), self.c.byref(pid))
        return front != window and pid.value == process.pid

    def cancel(self, window):
        self._send(0x1B, 0, 0)
        self._send(0x1B, 0, 2)

    def choose(self, window, path):
        for char in str(path):  # As characters, not as keys: 4.
            self._send(0, ord(char), 4)
            self._send(0, ord(char), 6)
        time.sleep(1)
        self._send(0x0D, 0x1C, 0)
        self._send(0x0D, 0x1C, 2)


class Mac(copies.Mac):
    def inside(self, window, process):
        (left, top, right, bottom), _ = self.places(window, process)
        return left, top + 28, right, bottom  # 28 is the title bar.

    def resize(self, window):
        self._do(window, "set position of window 1 to {0, 25}", "set size of window 1 to {1024, 680}")

    def mouse(self, *steps):
        words = [str(word) for step in steps for word in step]
        subprocess.run(["osascript", "-l", "JavaScript", "-e", """
            ObjC.import("CoreGraphics");
            function run(words) {
              const kinds = {move: $.kCGEventMouseMoved, down: $.kCGEventLeftMouseDown,
                             drag: $.kCGEventLeftMouseDragged, up: $.kCGEventLeftMouseUp};
              for (let i = 0; i < words.length; i += 3) {
                const at = {x: +words[i + 1], y: +words[i + 2]};
                $.CGEventPost($.kCGHIDEventTap, $.CGEventCreateMouseEvent(null, kinds[words[i]], at, 0));
                delay(0.2);
              }
            }""", *words], check=True)

    def screen(self):
        return None  # Its picture may have more pixels than the screen has points.

    def asks(self, window, process):
        return self._script(process, "return (count sheets of window 1) + (count windows)").stdout.strip() not in (
            "", "0", "1")

    def cancel(self, window):
        self._do(window, "key code 53")

    def choose(self, window, path):
        self._do(window, 'keystroke "g" using {command down, shift down}', "delay 2",
                 f'keystroke "{path}"', "delay 1", "key code 36", "delay 2", "key code 36")


def main(app, source, out):
    app, source, out = (Path(p).resolve() for p in (app, source, out))
    out.mkdir(parents=True)
    mac = sys.platform == "darwin"
    desk = Mac() if mac else Windows()
    data = out / "data"
    data.mkdir()

    def made(name, content):
        path = data / name
        path.write_bytes(content)
        return path

    one = made("ein Bild #1 été.png", png(3, 2))
    named = made("second.png", png(4, 2))
    big = made("big", png(3, 2, bytes(range(256)) * 30000))
    plain = made("plain file.txt", b"words")
    text = made("text", b"words")
    # Without a name a picture is only known by its bytes.
    bytes_of = {p: f"{p.stat().st_size} {hashlib.sha256(p.read_bytes()).hexdigest()}" for p in (one, named, big)}
    file = f"file {one}"
    both = [
        ("a file", [f"file={one}"], file),
        ("a file and its name", [f"text={text}", f"file={one}"], file),
        ("a picture without a file", [f"png={big}"], bytes_of[big]),
        ("a small picture without a file", [f"png={one}"], bytes_of[one]),
        ("a picture file with its picture", [f"png={big}", f"file={one}"], file),
    ]
    # That the text itself was pasted is only seen in end.png: "words" in the message field.
    copied = [("text with its picture", [f"text={text}", f"png={one}"], None)]
    dragged = []
    if mac:
        subprocess.run(["sips", "-s", "format", "tiff", str(one), "--out", str(data / "tiff")], check=True,
                       stdout=subprocess.DEVNULL)
        both.append(("a picture that is only there as TIFF", [f"tiff={data / 'tiff'}"], (3, 2)))
        both.append(("two pictures without files", [f"png={one}", "next", f"png={big}"],
                     [bytes_of[one], bytes_of[big]]))
        dragged.append(("a file that is only promised", [f"promise={one}"], f"{one.name} {bytes_of[one]}"))
        # Each brings a picture along. With several the promised files count, since they have names.
        # NOT CHECKED: a promise beside a picture that nobody promised, and the 64 MiB that several share.
        dragged.append(("two files that are only promised",
                        [f"promise={one}", f"png={one}", "next", f"promise={named}", f"png={one}"],
                        [f"{one.name} {bytes_of[one]}", f"{named.name} {bytes_of[named]}"]))
    else:
        rows = (b"\0\0\xff" * 3 + b"\0" * 3) * 2
        dib = made("dib", struct.pack("<IiiHHIIiiII", 40, 3, 2, 1, 24, 0, len(rows), 0, 0, 0, 0) + rows)
        both.append(("a picture that is only there as a bitmap", [f"dib={dib}"], (3, 2)))
    copied.append(("a picture of the screen", ["screen="], desk.screen() or "any"))

    log = data / "log"
    log.touch()
    red = []
    taken = 1  # Lines of the log that are done with; the first is "ready".

    def took(seconds=20):
        nonlocal taken
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            lines = log.read_text("utf-8").splitlines(keepends=True)
            if len(lines) > taken and lines[taken].endswith("\n"):
                taken += 1
                return lines[taken - 1].strip()
            time.sleep(0.2)
        return "nothing came"

    def same(line, expected):
        # A Mac may take a letter and its accent apart.
        line, wanted = (unicodedata.normalize("NFC", str(t)) for t in (line, expected))
        if line == wanted:
            return True
        if not line.startswith("picture "):
            return False
        if isinstance(expected, str) and expected != "any":
            return line.endswith(" " + wanted)
        size = size_of(log.with_name("log.picture").read_bytes())
        print(f"  its size: {size}", flush=True)
        return size == expected or expected == "any" and size is not None and min(size) > 400

    def judge(what, line, expected):
        good = same(line, expected)
        print(f"{'ok' if good else 'FAILED'}: {what}: {line}", flush=True)
        if not good:
            red.append(what)
            desk.picture(out / f"red-{len(red)}.png")

    process = None
    try:
        with open(out / "app.txt", "wb") as output:
            process = subprocess.Popen([str(app)], stdout=output, stderr=output,
                                       env={**copies.os.environ, "LALIA_FILES_LOG": str(log)})
        window = copies.until("window", lambda: desk.window(process))
        copies.until("ready", lambda: "ready" in log.read_text("utf-8"))
        time.sleep(2)  # The picture is for a person. Let the last frame arrive.
        desk.picture(out / "start.png")

        if mac:  # The paperclip is further right in a wide window.
            desk.resize(window)

        def hand_over(way, offers):
            """Copies or drags. Returns the program that has to live until the paste is done."""
            left, top, right, bottom = desk.inside(window, process)
            if way == "paste":
                owner = None
                if offers == ["screen="] and mac:
                    subprocess.run(["screencapture", "-c", "-x"], check=True)
                else:
                    owner = subprocess.Popen([source, "COPY", *offers], stdout=subprocess.PIPE, text=True)
                    said = owner.stdout.readline()
                    if said.strip() != "offered":
                        owner.kill()
                        owner.wait()
                        # What was copied before would be pasted, or nothing, and could pass for the case.
                        raise SystemExit(f"FAILED: this check could not copy {offers}: {said}")
                desk.show(window)
                desk.mouse(("move", left + 520, bottom - 36), ("down", left + 520, bottom - 36),
                           ("up", left + 520, bottom - 36))
                desk.paste(window)
                return owner
            owner = subprocess.Popen([source, "DRAG", *offers], stdout=subprocess.PIPE, text=True)
            try:
                owner.stdout.readline()
                time.sleep(1)
                to = left + 600, top + 200
                desk.mouse(("move", 50, 60), ("down", 50, 60), ("drag", 60, 70), ("drag", 80, 90),
                           ("drag", to[0] - 60, to[1] - 40), ("drag", to[0] - 20, to[1]), ("drag", *to), ("up", *to))
                said, _ = owner.communicate(timeout=30)
                print(f"  the source says: {said.strip()}", flush=True)
            except subprocess.TimeoutExpired:
                print("  the drag did not end", flush=True)
            finally:
                if owner.poll() is None:
                    owner.kill()
                    owner.wait()
            return None

        for way, cases in (("paste", both + copied), ("drag", both + dragged)):
            for what, offers, expected in cases:
                owner = hand_over(way, offers)
                if expected is None:
                    judge(f"{way} {what}, which is not taken", took(3), "nothing came")
                else:
                    *before, expected = expected if isinstance(expected, list) else [expected]
                    for each in before:
                        judge(f"{way} {what}", took(), each)
                    line = took()
                    judge(f"{way} {what}", line, expected)
                    if line == "nothing came" and way == "paste":
                        # Was there nothing to paste, or was the paste lost?
                        print(f"  the clipboard has {desk.clipboard()}", flush=True)
                        desk.paste(window)
                        print(f"  a second paste: {took()}", flush=True)
                while (more := took(1)) != "nothing came":
                    judge(f"{way} {what}: one too many", more, "nothing came")
                if owner:
                    owner.kill()
                    owner.wait()

        def paperclip():
            desk.show(window)
            left, _, _, bottom = desk.inside(window, process)
            desk.mouse(("move", left + 353, bottom - 36), ("down", left + 353, bottom - 36),
                       ("up", left + 353, bottom - 36))
            copies.until("dialog", lambda: desk.asks(window, process))
            time.sleep(1)

        paperclip()
        desk.picture(out / "dialog.png")
        desk.cancel(window)
        copies.until("closed dialog", lambda: not desk.asks(window, process))
        judge("paperclip, cancelled", took(2), "nothing came")
        paperclip()
        desk.choose(window, plain)
        judge("paperclip", took(), f"file {plain}")
        desk.picture(out / "end.png")
        if red:
            raise SystemExit(f"FAILED: {len(red)}: " + "; ".join(red))
        print("GREEN: every file and picture came as it should")
    except BaseException:
        desk.picture(out / "failed.png")
        raise
    finally:
        if process and process.poll() is None:
            process.kill()
            process.wait()
        (out / "log.txt").write_bytes(log.read_bytes())


if __name__ == "__main__":
    main(*sys.argv[1:])
