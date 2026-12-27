#!/usr/bin/env python3
"""The archives have the same rights on every machine, and a license text and a source for every part.
Nothing with the hooks for our tests is packed. The Linux download brings every library its build asks for."""
import gzip
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import plistlib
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
    @staticmethod
    def mac_player():
        script = ROOT / "app/macos/Runner/embed-player.py"
        spec = importlib.util.spec_from_file_location("embed_player", script)
        player = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(player)
        return player

    @unittest.skipUnless(sys.platform == "darwin", "needs the compiler of macOS")
    def test_mac_player_signs_inside_the_app(self):
        # Signing the individual libraries misses a folder that codesign
        # mistakes for a nested bundle. Never start the app or load a plugin.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            sdk, app = root / "sdk", root / "Lalia.app"
            lib = sdk / "lib"
            plugins = lib / "gstreamer-1.0"
            plugins.mkdir(parents=True)
            (lib / "pkgconfig").mkdir()
            (lib / "pkgconfig/gstreamer-1.0.pc").write_text("Version: 1.28.9\n")
            modules = root / "modules.txt"
            modules.write_text("libgstapp.dylib\n")
            contents = app / "Contents"
            runner = contents / "MacOS/Lalia"
            runner.parent.mkdir(parents=True)
            (contents / "Info.plist").write_bytes(plistlib.dumps({
                "CFBundleExecutable": "Lalia", "CFBundleIdentifier": "org.example.player",
                "CFBundlePackageType": "APPL", "CFBundleVersion": "1",
            }))
            clang = ["clang", "-arch", "arm64", "-arch", "x86_64", "-mmacosx-version-min=14.0",
                     "-Wl,-headerpad_max_install_names"]
            library = lib / "libgstreamer-1.0.dylib"
            stub = root / "stub.c"
            stub.write_text("int stub(void) { return 0; }\n")
            subprocess.run([*clang, "-dynamiclib", stub, "-o", library], check=True)
            main = root / "main.c"
            main.write_text("int stub(void); int main(void) { return stub(); }\n")
            subprocess.run([*clang, "-dynamiclib", main, library, "-o", plugins / "libgstapp.dylib"], check=True)
            subprocess.run([*clang, main, library, "-o", runner], check=True)
            self.mac_player().embed(sdk, runner, contents / "Frameworks", modules)
            rights = ROOT / "app/macos/Runner/VoiceRelease.entitlements"
            subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", "--entitlements", rights, app],
                           check=True)
            subprocess.run(["codesign", "--verify", "--deep", "--strict", "--all-architectures", app], check=True)
            # The pack asks for the same rights, after an hour of building.
            for arch in ("arm64", "x86_64"):
                self.assertEqual(packing.mac_entitlements(runner, arch), plistlib.loads(rights.read_bytes()))
            self.assertEqual(packing.mac_entitlements(library, "arm64"), {})

    def test_mac_media_needs_all_four_connections(self):
        check = self.mac_player().check_endpoints
        takes = ["lalia_take_voice", "lalia_take_film_stream", "lalia_take_picked_sound"]
        exports = {"_" + name for name in takes} | {"_frb_pde_ffi_dispatcher_sync"}
        channels = [name.encode() + b"\0" for name in takes] + [b"lalia/pictures\0"]
        runner = b"".join(channels)
        core = b"stream_feed"
        for arch in ("arm64", "x86_64"):
            check(arch, exports, core, runner)
            for missing in exports:
                with self.subTest(missing=missing), self.assertRaisesRegex(SystemExit, arch):
                    check(arch, exports - {missing}, core, runner)
            for missing in channels:
                with self.subTest(missing=missing), self.assertRaisesRegex(SystemExit, arch):
                    check(arch, exports, core, runner.replace(missing, b""))
            with self.assertRaisesRegex(SystemExit, "picture feed"):
                check(arch, exports, b"do_share_screen", runner)

    def test_mac_player_refuses_vulkan_before_and_after_relocation(self):
        player = self.mac_player()
        for base in ("@loader_path/../", "@loader_path/", player.FROM_RUNNER):
            for prefix in ("@rpath/", base, "/usr/lib/"):
                for name in ("libMoltenVK.dylib", "libvulkan.1.dylib", "libgstvulkan-1.0.0.dylib"):
                    with self.subTest(base=base, load=prefix + name), self.assertRaisesRegex(
                            SystemExit, "unexpected Vulkan dependency"):
                        player.dependency(prefix + name, "player", base, set())
        gl = "libgstgl-1.0.0.dylib"
        self.assertEqual(player.dependency("@rpath/" + gl, "applemedia", "@loader_path/../", set()), gl)

    def test_mac_player_needs_reviewed_notices_for_the_exact_runtime(self):
        notices = packing.desktop_notices
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Lalia.app"
            runtime = app / "Contents/Frameworks/LaliaPlayer"
            plugin = runtime / "plugins/libgstapp.dylib"
            plugin.parent.mkdir(parents=True)
            plugin.write_bytes(b"\xca\xfe\xba\xbe")
            folder = Path(tmp) / "notices"
            folder.mkdir()
            with self.assertRaisesRegex(SystemExit, "libgstapp"):
                notices.mac_parts(app, folder)
            for part in ("player", "inside"):
                (folder / f"{part}.txt").write_text(
                    f"License: MIT\nSource: https://example.org/{part} SHA-256 {'a' * 64}\n"
                    f"Files: plugins/libgstapp.dylib\n\n{'b' * 64} {part}/LICENSE\n")
            gpl = folder / "GPL-3"
            with self.assertRaisesRegex(SystemExit, "GPL version 3"):
                notices.mac_parts(app, folder, gpl)
            gpl.write_text("Terms of version three")
            with self.assertRaisesRegex(SystemExit, "GPL version 3"):
                notices.mac_parts(app, folder, gpl)
            player = notices.mac_parts(app, folder)
            self.assertEqual(notices.about(plugin, player)[1], ["Library inside", "Library player"])
            with self.assertRaisesRegex(SystemExit, "not in PARTS"):
                notices.about(plugin)
            (runtime / "libother.dylib").write_bytes(plugin.read_bytes())
            with self.assertRaisesRegex(SystemExit, "libother"):
                notices.mac_parts(app, folder)
            plugin.unlink()
            with self.assertRaisesRegex(SystemExit, "libgstapp"):
                notices.mac_parts(app, folder)

    def test_mac_sdk_notices_keep_the_reviewed_texts(self):
        notices = packing.desktop_notices
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "part").mkdir()
            reviewed = []
            for name, data in (("LICENSE", b"\n  terms  \n\n"), ("PATENTS", b"patent grant\n")):
                path = folder / "part" / name
                path.write_bytes(data)
                reviewed.append((hashlib.sha256(data).hexdigest(), f"part/{name}"))
            self.assertEqual(notices.mac_text(reviewed, folder),
                             "\n--- share/licenses/part/LICENSE\n\n  terms  \n\n"
                             "\n--- share/licenses/part/PATENTS\npatent grant\n")
            patents = folder / "part/PATENTS"
            patents.write_bytes(b"other terms")
            with self.assertRaisesRegex(SystemExit, "changed Mac SDK notice.*PATENTS"):
                notices.mac_text(reviewed, folder)
            patents.unlink()
            with self.assertRaisesRegex(SystemExit, "missing Mac SDK notice.*PATENTS"):
                notices.mac_text(reviewed, folder)

    def test_mac_notices_cover_the_player_with_the_rebuilt_applemedia(self):
        notices = packing.desktop_notices
        files = {}
        texts = {}
        sources = dict(notices.mac_sources())
        for part, _, address, paths, licenses in notices.mac_player():
            self.assertEqual(sources[part], address)
            texts[part] = {name for _, name in licenses}
            for name in paths:
                files.setdefault(name, []).append(part)
        self.assertEqual(len(texts), 18)
        self.assertEqual(len(files), 53)
        plugins = (ROOT / "app/linux/runner/gst-plugins.txt").read_text().splitlines()
        expected = {name.replace("pulseaudio", "osxaudio").replace(".so", ".dylib") for name in plugins}
        expected.update(("libgstapplemedia.dylib", "libgstvideoparsersbad.dylib"))
        self.assertEqual({name for name in files if "/" in name}, {f"plugins/{name}" for name in expected})
        self.assertEqual(files["plugins/libgstapplemedia.dylib"], ["Library gst-plugins-bad-1.28.9"])
        self.assertIn("libgstgl-1.0.0.dylib", files)
        self.assertNotIn("libgstvulkan-1.0.0.dylib", files)
        self.assertNotIn("libMoltenVK.dylib", files)
        self.assertEqual(files["libopus.0.dylib"], ["Library opus-1.5.2"])
        self.assertEqual(files["libz.1.dylib"], ["Library zlib-1.3.1"])
        self.assertEqual(files["libffi.7.dylib"], ["Library libffi-3.2.9999.5"])
        for part in ("gst-plugins-good", "gst-libav", "gst-plugins-bad"):
            self.assertIn("ffmpeg/LGPL-2.1-or-later.txt", texts[f"Library {part}-1.28.9"])
        self.assertEqual(texts["Library libvpx-1.14.1"], {"libvpx/LICENSE", "libvpx/PATENTS"})
        self.assertLessEqual(texts["Library libvpx-1.14.1"], texts["Library gst-plugins-bad-1.28.9"])
        self.assertEqual(texts["Library libtheora-1.1.1"], {"libtheora/COPYING", "libtheora/LICENSE"})
        self.assertIn("cerbero-1.28.9.tar.xz SHA-256 ", sources["GStreamer 1.28.9 source archives"])
        self.assertTrue(sources["GStreamer 1.28.9 recipes and patches"].endswith("/tree/1.28.9/recipes"))

    def test_linux_licenses_follow_the_player(self):
        notices = packing.desktop_notices
        packages = notices.linux_licenses()
        plugins = (ROOT / "app/linux/runner/gst-plugins.txt").read_text().splitlines()
        for plugin in plugins:
            with self.subTest(plugin):
                _, parts = notices.about(Path(plugin))
                self.assertTrue(parts)
                self.assertLessEqual(set(parts), packages.keys())
        self.assertEqual(notices.about(Path("libgstlibav.so"))[1],
                         ["Library gst-libav-1.28.9", "Library ffmpeg-8.1.2"])
        with self.assertRaisesRegex(SystemExit, "libgstnew.so.*not in PARTS"):
            notices.about(Path("libgstnew.so"))
        decoders, = re.findall(r"--enable-decoder=(\S+)", (ROOT / PLAYER).read_text())
        terms = packages["Library ffmpeg-8.1.2"][1]
        self.assertEqual(terms.split("Decoders: ")[1].split(", "), decoders.split(","))
        self.assertIn("GPL-2.0-or-later, used under GPL version 3", packages[notices.BAND][1])

    def test_linux_archive_checks_every_library_even_if_the_build_forgot_it(self):
        notices = packing.desktop_notices
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp, "lalia")
            app.mkdir()
            (app / "libgstlibav.so").write_bytes(b"\x7fELF")
            header = "Programs:\n" + "".join(notices.parts(app))
            gpl = Path(tmp, "GPL-3")
            gpl.write_text("Terms of version three")
            root = Path(tmp, "build")
            licenses = root / "player/licenses"
            reviewed = {}
            sources = {}
            for part, (_, terms) in notices.linux_licenses().items():
                name = part.removeprefix("Library ")
                folder = licenses / name
                folder.mkdir(parents=True)
                (folder / "AUTHORS").write_text("An author")
                (folder / "COPYING").write_text(f"{name}'s terms")
                sources[name] = f"{name}: https://example.org/{name}\n"
                expected = f"\n--- AUTHORS\nAn author\n\n--- COPYING\n{name}'s terms\n"
                reviewed[part] = hashlib.sha256(expected.encode()).hexdigest(), terms
            manifest = licenses / "SOURCES.txt"
            manifest.write_text("".join(sources.values()))
            text = "".join(notices.library_notices(notices.libraries(root), gpl))
            entries = dict(piece.split("\n", 1) for piece in text.split(f"\n{'=' * 70}\n")[1:])

            def check(changed, listing=header):
                notices.check_libraries(app, listing, changed, reviewed, notices.text_of(gpl))
            check(entries)
            with self.assertRaisesRegex(SystemExit, "libgstlibav.so: missing entry"):
                check(entries, "")
            for part, entry in entries.items():
                with self.subTest(part):
                    with self.assertRaisesRegex(SystemExit, f"{part}: missing or wrong license"):
                        check({name: value for name, value in entries.items() if name != part})
                    with self.assertRaisesRegex(SystemExit, f"{part}: missing or changed upstream"):
                        check(entries | {part: entry.replace("'s terms", "")})
            band = notices.BAND
            with self.assertRaisesRegex(SystemExit, "rubberband.*missing GPL version 3"):
                check(entries | {band: entries[band].replace("Terms of version three", "")})
            # No orphan in either direction: the builder lost both the source and its folder.
            (licenses / "rubberband-4.0.0").rename(root / "left-out")
            del sources["rubberband-4.0.0"]
            manifest.write_text("".join(sources.values()))
            with self.assertRaisesRegex(SystemExit, "linux.txt differ: Library rubberband-4.0.0"):
                notices.libraries(root)

    def test_windows_voice_requires_just_the_voice_and_model_notices(self):
        notices = packing.desktop_notices
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            names = ["abseil-cpp-20240722.0", "opus-1.6.1", "rnnoise-0.2",
                     "webrtc-audio-processing-2.1", "DeepFilterNet3-model"]
            for part, members in (("voice", names[:-1]), ("noise", names[-1:])):
                folder = root / part / "licenses"
                for name in members:
                    (folder / name).mkdir(parents=True)
                    (folder / name / "LICENSE").write_text(f"Terms of {name}")
                (folder / "SOURCES.txt").write_text("".join(f"{n}: https://example.org/{n}\n" for n in members))
            text = "".join(notices.library_notices(notices.libraries(root, voice_only=True)))
            for name in names:
                self.assertIn(f"Terms of {name}", text)
            entries = dict(piece.split("\n", 1) for piece in text.split(f"\n{'=' * 70}\n")[1:])
            reviewed = notices.linux_licenses()
            with self.assertRaisesRegex(SystemExit, "changed upstream notices"):
                notices.check_libraries(root, "", entries, {name: reviewed[name] for name in notices.VOICE})
            (root / "noise").rename(root / "voice/omitted")
            with self.assertRaisesRegex(SystemExit, "DeepFilterNet3-model"):
                notices.libraries(root, voice_only=True)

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
        # This scan also sees entry points absent from the Linux app.
        self.assertIn("#[cfg(windows)]\nmod windows_profiles;", (source / "lib.rs").read_text())
        self.assertIn('#[unsafe(no_mangle)]\nunsafe extern "C" fn lalia_private_profiles(',
                      (source / "windows_profiles.rs").read_text())
        self.assertIn('#[cfg(any(windows, all(target_os = "macos", feature = "mac-films")))]\n'
                      '#[unsafe(no_mangle)]\npub extern "C" fn lalia_take_film_stream(',
                      (source / "film/stream.rs").read_text())
        self.assertIn('#[cfg(any(test, all(target_os = "macos", feature = "mac-films")))]\nmod picked;',
                      (source / "sound.rs").read_text())
        self.assertRegex((source / "sound/picked.rs").read_text(),
                         r'#\[unsafe\(no_mangle\)\]\s+(?:pub )?(?:unsafe )?extern "C" fn lalia_take_picked_sound\(')
        shown.remove("lalia_private_profiles")
        shown.remove("lalia_take_film_stream")
        shown.remove("lalia_take_picked_sound")
        self.assertEqual([name for name in sorted(shown) if not packing.SHOWN.fullmatch(name)], [],
                         "hide it, or add it to SHOWN in desktop-pack.py if the app takes it by this name")


def windows_program(at_start, later, machine=0x8664):
    """As much of a program for Windows as says which libraries it loads."""
    start = 0x1000  # Where its one section lies, in the file and in memory.
    data = bytearray(0x2000)

    def put(at, value, size=4):
        data[at:at + size] = value if isinstance(value, bytes) else value.to_bytes(size, "little")
    put(0x3C, 0x40)
    put(0x40, b"PE\0\0")
    put(0x44, machine, 2)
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
    def test_windows_voice_requires_the_linked_runner_and_all_three_weights(self):
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp, "lalia")
            model = Path(tmp, "model")
            bundled = app / "data/noise"
            model.mkdir()
            bundled.mkdir(parents=True)
            for name in ("enc.onnx", "erb_dec.onnx", "df_dec.onnx"):
                (model / name).write_text(name)
                (bundled / name).write_text(name)
            runner = app / "lalia.exe"
            api = app / "lalia_api.dll"
            channel = b"lalia_take_voice\0"
            access = "Windows.Devices.Enumeration.DeviceAccessInformation".encode("utf-16-le")
            program = windows_program(["ole32.dll", "combase.dll"], [])
            api.write_bytes(windows_program([], []))
            runner.write_bytes(program + channel + access)
            with self.assertRaisesRegex(SystemExit, "lalia_api.dll"):
                packing.check_windows_voice(app, model)
            api.write_bytes(windows_program([], []) + channel)
            runner.write_bytes(windows_program([], [], machine=0xAA64) + channel + access)
            with self.assertRaisesRegex(SystemExit, "x64"):
                packing.check_windows_voice(app, model)
            for data, error in ((access, "voice channel"), (channel, "WASAPI")):
                runner.write_bytes(program + data)
                with self.assertRaisesRegex(SystemExit, error):
                    packing.check_windows_voice(app, model)
            runner.write_bytes(program + channel + access)
            packing.check_windows_voice(app, model)
            for part in list(bundled.iterdir()):
                part.write_bytes(b"changed")
                with self.assertRaisesRegex(SystemExit, part.name):
                    packing.check_windows_voice(app, model)
                part.unlink()
                with self.assertRaisesRegex(SystemExit, part.name):
                    packing.check_windows_voice(app, model)
                part.write_text(part.name)

    @unittest.skipUnless((ROOT / "tool/private-linux.py").is_file(), "only in the private checkout")
    def test_late_failure_keeps_the_archive_unchecked(self):
        private = importlib.import_module("private-linux")
        for release in (True, False):
            with self.subTest(release=release), tempfile.TemporaryDirectory() as folder:
                unchecked = Path(folder) / "not-checked.tar.gz"
                unchecked.write_bytes(b"sample")
                with self.assertRaises(SystemExit) as refused:
                    private.finish_archive(packing, unchecked, release, build_ok=False)
                message = str(refused.exception)
                self.assertIn(str(unchecked), message)
                self.assertEqual(list(Path(folder).iterdir()), [unchecked])
                if release:
                    self.assertIn("release build process failed after returning the archive", message)
                    self.assertNotIn("a test beside", message)
                else:
                    self.assertIn("a test beside", message)
                    self.assertNotIn("release build", message)
                for test in private.BESIDE:
                    self.assertEqual(test in message, not release, message)

    def test_marks_after_falling_back_across_9_and_10(self):
        starter = importlib.import_module("start.linux-app-test")
        with tempfile.TemporaryDirectory() as folder:
            here = Path(folder)
            archive = here / "lalia-linux.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                for name in ("10.chosen", "9.failed", "8.failed", "7.opened", "7.chosen"):
                    tar.addfile(tarfile.TarInfo("lalia/versions/" + name))
            trial = starter.Trial(archive, None, here / "check")
            wanted = ["7.chosen", "7.opened", "8.failed", "9.failed", "10.chosen"]
            self.assertEqual(trial.marks(), wanted)
            trial.mark(10, "chosen").rename(trial.mark(10, "failed"))
            self.assertEqual(trial.marks(), wanted[:-1] + ["10.failed"])
            trial.mark(10, "chosen").touch()
            self.assertEqual(trial.marks(), wanted + ["10.failed"])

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
                    packing.add_start(here / "built", version, [])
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
        share = "lalia-share.exe"
        for name, at_start, later, fits in [
                (other, ["KERNEL32.dll", "lalia_api.dll"], [], True), (other, ["plugin.dll"], [], False),
                (ours, [], ["mfplat.dll"], True), (ours, ["mfplat.dll"], [], False), (ours, [], ["mf.dll"], False),
                (share, ["d3d11.dll", "combase.dll"], ["mfplat.dll"], True), (share, ["mfplat.dll"], [], False),
                (share, ["mfreadwrite.dll"], [], False), (share, [], ["mf.dll"], False),
                ("plugins/lalia-share.exe", [], ["mfplat.dll"], False), (other, [share], [], False),
                (other, [], ["mfplat.dll"], False), (below, ["KERNEL32.dll"], [], True), (below, [], ["mfplat.dll"], False),
                ("plugins/lalia_api.dll", [], ["mfplat.dll"], False)]:
            with self.subTest(name=name, at_start=at_start, later=later), tempfile.TemporaryDirectory() as folder:
                app = Path(folder)
                (app / "plugins").mkdir()
                for file in (ours, other, below, share, "vcruntime140.dll"):
                    (app / file).write_bytes(windows_program([], []))
                (app / name).write_bytes(windows_program(at_start, later))
                if fits:
                    packing.check_windows(app)
                else:
                    with self.assertRaisesRegex(SystemExit, "nor in every Windows"):
                        packing.check_windows(app)

    def test_windows_shares_with_a_program_beside_the_app(self):
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder)
            (app / "plugins").mkdir()
            for file in ("lalia.exe", "lalia_api.dll", "vcruntime140.dll", "plugins/lalia-share.exe"):
                (app / file).write_bytes(windows_program([], []))
            with self.assertRaisesRegex(SystemExit, "lalia-share.exe is missing"):
                packing.check_windows(app)
            share = app / "lalia-share.exe"
            (app / "plugins/lalia-share.exe").rename(share)
            packing.check_windows(app)
            self.assertEqual(packing.desktop_notices.about(share)[1], ["Lalia", "Rust standard library"])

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
        for place in ("none", "library", "tool", "helper"):
            with self.subTest(place=place), tempfile.TemporaryDirectory() as folder:
                app, tools = Path(folder, "app"), Path(folder, "tools")
                (app / "lib").mkdir(parents=True)
                tools.mkdir()
                (app / "lib/liblalia_api.so").write_bytes(b"code" + mark * (place == "library"))
                (app / "lalia-share.exe").write_bytes(b"code" + mark * (place == "helper"))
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
            "SOURCES.txt": b"",
        }
        parts = {"Lalia": b"Lalia's terms", "Rust standard library": b"Rust's terms",
                 "Flutter engine": b"engine's terms", "GNU C library": b"glibc's terms",
                 "Dart package url_launcher_linux": b"launcher's terms",
                 "Rust crate ring 1.0": b"ring's terms"}
        for part in ("Library rubberband-4.0.0", "Library abseil-cpp-20240722.0", "Library opus-1.6.1",
                     "Library rnnoise-0.2", "Library webrtc-audio-processing-2.1", "Library DeepFilterNet3-model"):
            parts[part] = f"terms of {part}".encode()
            files["THIRD-PARTY.txt"] += f"\n{bar}\n{part}\n--- COPYING\n".encode() + parts[part] + b"\n"
        files["SOURCES.txt"] = "".join(f"{part}: https://example.org/{i}\n"
                                        for i, part in enumerate(parts)).encode()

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
        with self.assertRaisesRegex(SystemExit, "Rust crate ring 1.0: invalid source"):
            unnamed(files | {"SOURCES.txt": files["SOURCES.txt"].replace(b"https://example.org/5\n", b"None\n")})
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
