#!/usr/bin/env python3
"""The archives have the same rights on every machine, and a license text and a source for every part.
Nothing with the hooks for our tests is packed. The Linux download brings every library its build asks for."""
import gzip
import importlib.util
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest

path = Path(__file__).with_name("desktop-pack.py")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("desktop_pack", path)
packing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packing)


def rights(archive):
    with tarfile.open(archive) as tar:
        return {entry.name: entry.mode for entry in tar}


ROOT = Path(__file__).resolve().parent.parent
# Our own shell has every library. The download is built without it: who brings each one there?
UBUNTU, PLAYER, VOICE = ".github/workflows/native.yml", "tool/player-libs.sh", "tool/voice-libs.sh"
BROUGHT = {
    **dict.fromkeys(["gtk+-3.0", "glib-2.0", "gio-2.0", "wayland-client", "wayland-protocols"], (UBUNTU, " libgtk-3-dev ")),
    "libpulse": (UBUNTU, " libpulse-dev "),
    **{f"gstreamer-{part}-1.0": (PLAYER, "\nmeson_install gst-plugins-base-") for part in ("app", "video", "audio", "pbutils")},
    "rubberband": (PLAYER, "\nmeson_install rubberband-"),
    "webrtc-audio-processing-2": (VOICE, " setup webrtc webrtc-audio-processing-2"),
    "absl_base": (VOICE, "\nlibrary abseil-cpp-"),
    "rnnoise": (VOICE, "\nlibrary rnnoise-"),
    "opus": (VOICE, "\nlibrary opus-"),
}
# What Ubuntu brings to the build stays out of the app. So every desktop must have it.
LEFT_OUT = {"gtk+-3.0": "libgtk-3.so.0", "glib-2.0": "libglib-2.0.so.0", "gio-2.0": "libgio-2.0.so.0",
            "libpulse": "libpulse.so.0", "wayland-client": "libwayland-client.so.0",
            "wayland-protocols": None}  # only descriptions, no library


class Libraries(unittest.TestCase):
    def test_the_download_brings_what_the_build_asks_for(self):
        asked = set()
        for file in [*(ROOT / "app/linux").rglob("CMakeLists.txt"), *(ROOT / "app/linux").rglob("*.cmake")]:
            for call, words in re.findall(r"\b(pkg_\w+)\(([^)]*)\)", re.sub("#.*", "", file.read_text())):
                words = [w for w in words.split() if w not in ("REQUIRED", "IMPORTED_TARGET", "QUIET", "STATIC", "GLOBAL")]
                asked |= {re.split("[<>=]", w)[0] for w in (words[1:2] if call == "pkg_get_variable" else words[1:])}
        self.assertEqual(asked, set(BROUGHT), "say in BROUGHT who brings it, and let that one build it")
        for name, (file, text) in BROUGHT.items():
            self.assertIn(text, (ROOT / file).read_text(), name)
        self.assertEqual({name for name, (file, _) in BROUGHT.items() if file == UBUNTU}, set(LEFT_OUT))
        for library in filter(None, LEFT_OUT.values()):
            self.assertTrue(packing.SYSTEM.fullmatch(library), f"{library}: does every desktop have it? Then add it to SYSTEM")


class Names(unittest.TestCase):
    def test_the_rust_library_shows_only_names_that_may_be_shown(self):
        source = ROOT / "backend/api/src"
        # Only a build for tests has this module.
        self.assertIn('#[cfg(feature = "test-support")]\nmod observe;', (source / "api.rs").read_text())
        files = [file for file in source.rglob("*.rs") if file != source / "api/observe.rs"]
        shown = {name for file in files for name in re.findall(
            r"no_mangle\)\]\s+(?:#\[.*\]\s+)*[^{(]*\bfn (\w+)", file.read_text())}
        self.assertEqual(len(shown), sum(file.read_text().count("no_mangle)]") for file in files))
        self.assertTrue(shown, "found none, so the source writes them in another way now")
        self.assertEqual([name for name in sorted(shown) if not packing.SHOWN.fullmatch(name)], [],
                         "hide it, or add it to SHOWN in desktop-pack.py if the app takes it by this name")


def windows_program(at_start, later):
    """As much of a program for Windows as says which libraries it loads."""
    start = 0x1000  # Where its one section lies, in the file and in memory.
    data = bytearray(0x2000)

    def put(at, value, size=4):
        data[at:at + size] = value if isinstance(value, bytes) else value.to_bytes(size, "little")
    put(0x3C, 0x40)
    put(0x40, b"PE\0\0")
    put(0x46, 1, 2)
    put(0x54, 240, 2)
    put(0x58, 0x20B, 2)
    section = 0x58 + 240
    for field in (8, 12, 16, 20):  # The sizes and the places.
        put(section + field, start)
    text = start + 0x800
    for directory, size, name, libraries in ((1, 20, 12, at_start), (13, 32, 4, later)):
        table = start + 0x40 * directory
        put(0x58 + 112 + 8 * directory, table)
        for i, library in enumerate(libraries):
            put(table + i * size + name, text)
            put(text, library.encode() + b"\0", len(library) + 1)
            text += 0x40
    return bytes(data)


class TwoCopies(unittest.TestCase):
    def test_second_quit_must_be_refused_during_goodbye(self):
        check = importlib.import_module("two-copies").check_quits
        refused = "reply errn -128"
        closing, closed = b"1 app closing\n", b"2 app closed\n"

        def play(lines, first=refused, second=refused, during_second=b""):
            log = io.BytesIO()
            replies = []

            def append(line):
                position = log.tell()
                log.seek(0, io.SEEK_END)
                log.write(line)
                log.seek(position)

            def quit_app():
                if replies:
                    append(during_second)
                replies.append(first if not replies else second)
                return replies[-1]

            def more():
                self.assertEqual(replies, [first])
                if not lines:
                    return False
                append(lines.pop(0))
                return True

            check(quit_app, log, more)
            self.assertEqual(replies, [first, second])
            self.assertFalse(lines)

        play([b"1 rust event\n", closing])
        play([closing], first="error -128", second="error -128")
        for answer in ("yes", "reply without errn", "reply errn 0", "reply errn -1280", "error -600"):
            with self.subTest(answer=answer):
                with self.assertRaisesRegex(SystemExit, "first Cmd"):
                    play([closing], first=answer)
                with self.assertRaisesRegex(SystemExit, "no second"):
                    play([closing], second=answer)
        with self.assertRaisesRegex(SystemExit, "no start"):
            play([])
        with self.assertRaisesRegex(SystemExit, "already over"):
            play([closing + closed])
        with self.assertRaisesRegex(SystemExit, "no second"):
            play([closing], during_second=closed)


class WindowsDownload(unittest.TestCase):
    # The light pixels of the 20-pixel Download icon on Windows Server.
    arrow = (
        "    #####   ",
        "   ######   ",
        "   ######   ",
        "   ### ##   ",
        "   ### ##   ",
        " ##### #####",
        " ##### #####",
        "  ###  #### ",
        "   #######  ",
        "    #####   ",
        "     ##     ",
        "            ",
        "            ",
        "############",
        "############",
    )

    def picture(self, icons, scale=1):
        find = importlib.import_module("two-copies").Windows.download_button
        bright = {((x - 6) * scale + i, (y - 8 + offset) * scale + j)
                  for offset, rows in icons for y, row in enumerate(rows)
                  for x, pixel in enumerate(row) if pixel == '#'
                  for i in range(scale) for j in range(scale)}
        return find(lambda x, y: 209 if (x, y) in bright else 28, scale)

    def test_click_the_newest_download_with_or_without_a_warning(self):
        for scale in (1, 2):
            for offset in (0, -35, -48):
                with self.subTest(scale=scale, offset=offset):
                    point = self.picture([(offset - 95, self.arrow), (offset, self.arrow)], scale)
                    self.assertIsNotNone(point)
                    dx, dy = point
                    self.assertLessEqual(abs(dx), 3 * scale)
                    self.assertLessEqual(abs(dy - offset * scale), 3 * scale)

    def test_no_guess_when_the_button_is_missing(self):
        self.assertIsNone(self.picture([]))
        self.assertIsNone(self.picture([(-95, self.arrow)]))  # Only the earlier file.
        self.assertIsNone(self.picture([(0, self.arrow[:-2])]))  # No line under the arrow.
        self.assertIsNone(self.picture([(0, ['############'] * 15)]))


class Archive(unittest.TestCase):
    def test_rights(self):
        wanted = {"lalia": 0o755, "lalia/lalia": 0o755, "lalia/versions": 0o755, "lalia/versions/7": 0o755,
                  "lalia/versions/7/lalia-app": 0o755, "lalia/versions/7/start.sh": 0o644,
                  "lalia/versions/7.chosen": 0o644}
        for umask in (0o002, 0o022, 0o077):
            with self.subTest(umask=f"{umask:o}"), tempfile.TemporaryDirectory() as folder:
                here = Path(folder)
                before = os.umask(umask)
                try:
                    version = here / "built/versions/7"
                    version.mkdir(parents=True)
                    (version / "lalia").write_text("program")
                    (version / "lalia").chmod(0o777 & ~umask)
                    packing.add_start(here / "built", version)
                    archive = here / "lalia-linux.tar.gz"
                    packing.archive_linux(here / "built", archive)
                    packing.write_sum(archive)
                    self.assertEqual(rights(archive), wanted)
                    # As private-linux.py does: a new file, for nobody else, comes in.
                    packing.unpack(here, here / "app")
                    pack = here / "app/lalia/typefaces.pack"
                    pack.write_text("fonts")
                    pack.chmod(0o600)
                    packing.archive_linux(here / "app/lalia", archive)
                    self.assertEqual(rights(archive), wanted | {"lalia/typefaces.pack": 0o644})
                finally:
                    os.umask(before)

    def test_a_library_that_not_every_windows_has_is_refused(self):
        ours, other, below = "lalia_api.dll", "lalia.exe", "plugins/plugin.dll"
        for name, at_start, later, fits in [
                (other, ["KERNEL32.dll", "lalia_api.dll"], [], True), (other, ["plugin.dll"], [], False),
                (ours, [], ["mfplat.dll"], True), (ours, ["mfplat.dll"], [], False), (ours, [], ["mf.dll"], False),
                (other, [], ["mfplat.dll"], False), (below, ["KERNEL32.dll"], [], True), (below, [], ["mfplat.dll"], False),
                ("plugins/lalia_api.dll", [], ["mfplat.dll"], False)]:
            with self.subTest(name=name, at_start=at_start, later=later), tempfile.TemporaryDirectory() as folder:
                app = Path(folder)
                (app / "plugins").mkdir()
                for file in (ours, other, below, "vcruntime140.dll"):
                    (app / file).write_bytes(windows_program([], []))
                (app / name).write_bytes(windows_program(at_start, later))
                if fits:
                    packing.check_windows(app)
                else:
                    with self.assertRaisesRegex(SystemExit, "nor in every Windows"):
                        packing.check_windows(app)

    @unittest.skipUnless(sys.platform == "darwin", "needs the compiler of macOS")
    def test_a_library_for_a_newer_macos_is_refused(self):
        for oldest, fits in {"11.0": True, "14.0": True, "14.1": False, "15.0": False}.items():
            with self.subTest(oldest=oldest), tempfile.TemporaryDirectory() as folder:
                library = Path(folder, "libone.dylib")
                subprocess.run(["clang", "-dynamiclib", "-arch", "arm64", "-arch", "x86_64", "-xc", "/dev/null",
                                f"-mmacosx-version-min={oldest}", "-o", library], check=True)
                self.assertEqual(packing.oldest_macos(library) <= packing.MACOS, fits)

    def test_hooks(self):
        mark = packing.hook_check.mark()
        for place in ("none", "library", "tool"):
            with self.subTest(place=place), tempfile.TemporaryDirectory() as folder:
                app, tools = Path(folder, "app"), Path(folder, "tools")
                (app / "lib").mkdir(parents=True)
                tools.mkdir()
                (app / "lib/liblalia_api.so").write_bytes(b"code" + mark * (place == "library"))
                (tools / "lalia-profile").write_bytes(b"code" + mark * (place == "tool"))
                if place == "none":
                    packing.check_hooks(app, tools)
                else:
                    with self.assertRaises(SystemExit):
                        packing.check_hooks(app, tools)

    def test_every_part_has_its_license_and_source(self):
        notices = packing.desktop_notices
        bar = "=" * 70
        files = {
            "lalia": b"\x7fELF", "lalia-app": b"\x7fELF", "lib/liblalia_api.so": b"\x7fELF",
            "lib/libflutter_linux_gtk.so": b"\x7fELF", "lib/liburl_launcher_linux_plugin.so": b"\x7fELF",
            "LICENSE.txt": b"Lalia's terms", "RUST-LIBRARY.html": b"Rust's terms",
            "THIRD-PARTY.txt": f"Parts\n\n{bar}\nring 1.0\nLicense: ISC\nSource: here\n\n--- LICENSE\nring's terms\n"
                               f"\n{bar}\nGNU C library\nSource: here\n\n--- copyright\nglibc's terms\n".encode(),
            "data/NOTICES.Z": gzip.compress(f"flutter\nskia\n\nengine's terms\n{'-' * 80}\n"
                                            "url_launcher_linux\n\nlauncher's terms".encode()),
            "data/fonts/Mono-Bold.ttf": b"font",
            "data/fonts/Mono-LICENSE.txt": b"the font's terms",
            "SOURCES.txt": b"Lalia: a\nRust standard library: b\nFlutter engine: c\nGNU C library: d\n"
                           b"Dart package url_launcher_linux: e\nRust crate ring 1.0: f\n",
        }
        parts = {"Lalia": b"Lalia's terms", "Rust standard library": b"Rust's terms",
                 "Flutter engine": b"engine's terms", "GNU C library": b"glibc's terms",
                 "Dart package url_launcher_linux": b"launcher's terms",
                 "Rust crate ring 1.0": b"ring's terms"}

        def unnamed(changed):
            with tempfile.TemporaryDirectory() as folder:
                for name, content in changed.items():
                    path = Path(folder, name)
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(content)
                return notices.unnamed(Path(folder), ["Rust crate ring 1.0"])

        def without(words):
            return {name: gzip.compress(gzip.decompress(content).replace(words, b"")) if name.endswith(".Z")
                    else content.replace(words, b"") for name, content in files.items()}
        self.assertEqual(unnamed(files), [])
        for part, text in parts.items():
            with self.subTest(part):
                self.assertEqual(unnamed(without(text)), [f"{part}: no license text"])
                line, = [x for x in files["SOURCES.txt"].splitlines(True) if x.startswith(part.encode() + b": ")]
                self.assertEqual(unnamed(without(line)), [f"{part}: not in SOURCES.txt"])
        self.assertEqual(unnamed(without(b"the font's terms")), ["Mono-Bold.ttf: no license text"])
        # Without the name of a family it would count for every font.
        nameless = without(b"the font's terms") | {"data/fonts/-LICENSE.txt": b"some terms"}
        self.assertEqual(unnamed(nameless), ["Mono-Bold.ttf: no license text"])
        with self.assertRaises(SystemExit):
            unnamed(files | {"lib/libnew.so": b"\x7fELF"})

        # A crate without a text of its own needs the general one.
        texts = files["THIRD-PARTY.txt"].replace(b"--- LICENSE\nring's terms", notices.APACHE.encode())
        general = f"\n{bar}\nApache License\n\n--- Apache-2.0.txt\nApache's terms\n".encode()
        self.assertEqual(unnamed(files | {"THIRD-PARTY.txt": texts + general}), [])
        self.assertEqual(unnamed(files | {"THIRD-PARTY.txt": texts}), ["Rust crate ring 1.0: no license text"])


if __name__ == "__main__":
    unittest.main()
