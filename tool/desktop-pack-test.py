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
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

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
    **dict.fromkeys(["gtk+-3.0", "glib-2.0", "gio-2.0", "epoxy", "wayland-client", "wayland-protocols",
                     "fontconfig", "freetype2", "fribidi", "harfbuzz"],
                    (UBUNTU, " libgtk-3-dev ")),
    "libpulse": (UBUNTU, " libpulse-dev "),
    **{f"gstreamer-{part}-1.0": (PLAYER, "\nmeson_install gst-plugins-base-")
       for part in ("app", "video", "audio", "pbutils", "tag")},
    "rubberband": (PLAYER, "\nmeson_install rubberband-"),
    "libass": (PLAYER, "\nmeson_install libass-"),
    "libunibreak": (PLAYER, "\n(cd libunibreak-"),
    "libavcodec": (PLAYER, "-lavcodec-lalia"),
    "libavutil": (PLAYER, "-lavutil-lalia"),
    "webrtc-audio-processing-2": (VOICE, " setup webrtc webrtc-audio-processing-2"),
    "absl_base": (VOICE, "\nlibrary abseil-cpp-"),
    "rnnoise": (VOICE, "\nlibrary rnnoise-"),
    "opus": (VOICE, "\nlibrary opus-"),
}
# What Ubuntu brings to the build stays out of the app. So every desktop must have it.
LEFT_OUT = {"gtk+-3.0": "libgtk-3.so.0", "glib-2.0": "libglib-2.0.so.0", "gio-2.0": "libgio-2.0.so.0",
            "fontconfig": "libfontconfig.so.1", "freetype2": "libfreetype.so.6",
            "fribidi": "libfribidi.so.0", "harfbuzz": "libharfbuzz.so.0",
            "libpulse": "libpulse.so.0", "epoxy": "libepoxy.so.0", "wayland-client": "libwayland-client.so.0",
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
            with self.assertRaisesRegex(FileNotFoundError, "liblalia_subtitles"):
                self.mac_player().embed(sdk, runner, contents / "Frameworks", modules)
            subprocess.run([*clang, "-dynamiclib", main, library, "-o", root / "liblalia_subtitles.dylib"], check=True)
            self.mac_player().embed(sdk, runner, contents / "Frameworks", modules)
            rights = ROOT / "app/macos/Runner/VoiceRelease.entitlements"
            subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", "--entitlements", rights, app],
                           check=True)
            subprocess.run(["codesign", "--verify", "--deep", "--strict", "--all-architectures", app], check=True)
            # The pack asks for the same rights, after an hour of building.
            for arch in ("arm64", "x86_64"):
                self.assertEqual(packing.mac_entitlements(runner, arch), plistlib.loads(rights.read_bytes()))
            self.assertEqual(packing.mac_entitlements(library, "arm64"), {})

    def test_mac_runner_needs_frameworks_in_each_slice_with_rpath_loads(self):
        player = self.mac_player()
        check = player.check_runner_rpaths
        tag = "libgsttag-1.0.0.dylib"
        for prefix in ("@rpath/", player.FROM_RUNNER, "/sdk/lib/"):
            self.assertEqual(player.dependency(prefix + tag, "Lalia", player.FROM_RUNNER, {"/sdk/lib"}), tag)
        for name in ("libgsttag-1x0.0.dylib", "libgsttag-1.1.0.dylib", "libgstriff-1.0.0.dylib"):
            with self.subTest(name=name), self.assertRaisesRegex(SystemExit, "unexpected load path"):
                player.dependency("@rpath/" + name, "Lalia", player.FROM_RUNNER, set())
        core = ("LC_LOAD_DYLIB", "@rpath/liblalia_api.dylib")
        frameworks = ("LC_RPATH", "@executable_path/../Frameworks")
        swift = ("LC_RPATH", "/usr/lib/swift")
        direct = ("LC_LOAD_DYLIB", "@executable_path/../Frameworks/LaliaPlayer/libgstreamer-1.0.dylib")
        for arch in ("arm64", "x86_64"):
            check("Lalia", arch, [direct])
            check("Lalia", arch, [direct, swift])
            check("Lalia", arch, [core, frameworks])
            check("Lalia", arch, [swift, frameworks, core])
            for loads in ([core], [direct, swift, core]):
                with self.subTest(arch=arch, loads=loads), self.assertRaisesRegex(
                        SystemExit, rf"{arch}.*liblalia_api.*@executable_path/\.\./Frameworks"):
                    check("Lalia", arch, loads)

    def test_mac_media_needs_all_connections(self):
        check = self.mac_player().check_endpoints
        takes = ["lalia_take_voice", "lalia_take_film_stream", "lalia_take_picked_sound",
                 "lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd"]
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
            for name in ("liblalia_subtitles.dylib", "libfreetype.6.dylib", "libharfbuzz.0.dylib",
                         "libfribidi.0.dylib", "libpng16.16.56.0.dylib"):
                (runtime / name).write_bytes(plugin.read_bytes())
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
        self.assertEqual(len(files), 55)
        plugins = (ROOT / "app/linux/runner/gst-plugins.txt").read_text().splitlines()
        expected = {name.replace("pulseaudio", "osxaudio").replace(".so", ".dylib") for name in plugins}
        expected.add("libgstapplemedia.dylib")
        self.assertTrue({"libgstmpegtsdemux.dylib", "libgstvideoparsersbad.dylib"} <= expected)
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
        self.assertEqual(notices.about(Path("libgstlibav.so"))[1], ["Library gst-libav-1.28.9"])
        for name in ("mpegts", "codecparsers"):
            self.assertEqual(notices.about(Path(f"libgst{name}-1.0.so.0"))[1], ["Library gst-plugins-bad-1.28.9"])
        self.assertTrue((ROOT / notices.DTS_PATCH).is_file())
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp, "SOURCES.txt")
            revision = "https://example.org/tree/one"
            manifest.write_text(f"Lalia: {revision}\n{notices.DTS_PATCH}: {revision}/{notices.DTS_PATCH}\n")
            notices.sources_in(Path(tmp), "linux")
            manifest.write_text(f"Lalia: {revision}\n")
            with self.assertRaisesRegex(SystemExit, "missing or changed source"):
                notices.sources_in(Path(tmp), "linux")
        self.assertEqual(packages["Library libass-0.17.5"][1], "ISC")
        self.assertEqual(packages["Library libunibreak-8.0.1"][1], "Zlib")
        for name in notices.FFMPEG:
            self.assertEqual(notices.about(Path(name))[1], ["Library ffmpeg-8.1.2"])
        with self.assertRaisesRegex(SystemExit, "libavcodec.so.62.*not in PARTS"):
            notices.about(Path("libavcodec.so.62"))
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

    def test_both_windows_trials_require_the_voice_and_model_notices(self):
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
            voice = {f"Library {name}": f"https://example.org/{name}" for name in names}
            self.assertEqual(dict(notices.library_sources("windows", root)), {})
            self.assertEqual(dict(notices.library_sources("windows-voice", root)), voice)
            places = dict(notices.library_sources("windows-films", root))
            self.assertEqual(places, voice | notices.FILM_SOURCES)
            app = root / "unpacked/Lalia"
            app.mkdir(parents=True)
            self.check_kit_sources(app, places)
            (app / "LICENSE.txt").write_text("Lalia")
            (app / "RUST-LIBRARY.html").write_text("Rust")
            missing = notices.VOICE[0]
            (app / "THIRD-PARTY.txt").write_text("".join(
                notices.section(part) + entry for part, entry in entries.items() if part != missing))
            for edition in ("windows-voice", "windows-films"):
                with self.subTest(edition), self.assertRaisesRegex(SystemExit, f"{missing}: missing or wrong license"):
                    notices.texts_in(app.parent, edition)
            (root / "noise").rename(root / "voice/omitted")
            with self.assertRaisesRegex(SystemExit, "DeepFilterNet3-model"):
                notices.libraries(root, voice_only=True)

    def check_kit_sources(self, app, places):
        notices = packing.desktop_notices
        revision = "https://example.org/tree/one"
        places = {**places, notices.LALIA: revision, notices.DTS_PATCH: f"{revision}/{notices.DTS_PATCH}"}
        kit = "Library GStreamer 1.28.9 source kit"
        recipes = "GStreamer 1.28.9 recipes and patches"
        self.assertTrue(places[kit].endswith("cerbero-1.28.9.tar.xz SHA-256 "
                                            "42e900e79715aa224649cf031ffdf7da203bc2f96d02fa881dca1155fb18a595"))
        self.assertTrue(places[recipes].endswith("/cerbero/-/tree/1.28.9/recipes"))
        sources = app / "SOURCES.txt"
        lines = {name: f"{name}: {address}\n" for name, address in places.items()}
        whole = "".join(lines.values())
        sources.write_text(whole)
        self.assertEqual(notices.sources_in(app.parent, "windows-films"), places)
        for part in (kit, recipes, notices.DTS_PATCH, *notices.FONT_LIBS, *notices.SUBTITLE_SOURCES):
            for replacement, reason in (("", "missing"), (f"{part}: https://example.org/wrong\n", "changed"),
                                        (lines[part] * 2, "duplicate")):
                sources.write_text(whole.replace(lines[part], replacement))
                with self.subTest(part, reason=reason), self.assertRaisesRegex(SystemExit, reason):
                    notices.sources_in(app.parent, "windows-films")
        sources.write_text(whole)

    def test_the_download_brings_what_the_build_asks_for(self):
        asked = set()
        for file in [*(ROOT / "app/linux").rglob("CMakeLists.txt"), *(ROOT / "app/linux").rglob("*.cmake")]:
            for call, words in re.findall(r"\b(pkg_\w+)\(([^)]*)\)", re.sub("#.*", "", file.read_text())):
                words = [w for w in words.split() if w not in ("REQUIRED", "IMPORTED_TARGET", "QUIET", "STATIC", "GLOBAL")]
                asked |= {re.split("[<>=]", w)[0] for w in (words[1:2] if call == "pkg_get_variable" else words[1:])}
        self.assertEqual(asked, set(BROUGHT), "say in BROUGHT who brings it, and let that one build it")
        # The plug-ins can bring some of the runner's own links transitively.
        # Check the initial list too, before following their dependencies.
        libs, = re.findall(r"todo=\(libgst\{([^}]+)\}-1\.0\.so\.0\)", (ROOT / PLAYER).read_text())
        self.assertEqual({f"gstreamer-{name}-1.0" for name in libs.split(",")},
                         {name for name in asked if name.startswith("gstreamer-")})
        for name, (file, text) in BROUGHT.items():
            self.assertIn(text, (ROOT / file).read_text(), name)
        self.assertEqual({name for name, (file, _) in BROUGHT.items() if file == UBUNTU}, set(LEFT_OUT))
        for library in filter(None, LEFT_OUT.values()):
            self.assertTrue(packing.SYSTEM.fullmatch(library), f"{library}: does every desktop have it? Then add it to SYSTEM")


class Names(unittest.TestCase):
    def test_only_private_ffmpeg_exports_its_own_versioned_symbols(self):
        codec = "libavcodec-lalia.so.62"
        symbol = "avcodec_find_decoder_by_name"
        private = symbol + "@@LALIA_LIBAVCODEC_62"
        self.assertTrue(packing.allowed_export(codec, private))
        self.assertTrue(packing.allowed_export(codec, "LALIA_LIBAVCODEC_62"))
        for other in ("libavcodec.so.62", "libavutil-lalia.so.60", "libgstlibav.so"):
            self.assertFalse(packing.allowed_export(other, private))
        for other in (symbol, symbol + "@@LIBAVCODEC_62", "other@@LALIA_LIBAVCODEC_62"):
            self.assertFalse(packing.allowed_export(codec, other))

    def test_mac_exports_do_not_replace_the_list_of_programs(self):
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder) / "Lalia.app"
            contents = app / "Contents"
            contents.mkdir(parents=True)
            version, build = packing.app_version((ROOT / "app/pubspec.yaml").read_text("utf-8"))
            info = {"CFBundleShortVersionString": version, "CFBundleVersion": build, "CFBundleExecutable": "Lalia"}
            (contents / "Info.plist").write_bytes(plistlib.dumps(info))
            runner, core = contents / "MacOS/Lalia", contents / "liblalia_api.dylib"
            runner.parent.mkdir()
            for path in (runner, core):
                path.write_bytes(b"\xca\xfe\xba\xbe")
            checked, slices = [], []

            def inspect(tool, *args):
                if tool == "lipo":
                    self.assertEqual(args[0], "-archs")
                    checked.append(args[1])
                    return "arm64 x86_64"
                self.assertEqual(tool, "nm")
                self.assertEqual(args, ("-arch", args[1], "-gUj", core))
                slices.append(args[1])
                return "_lalia_take_voice\n_lalia_take_app_sound\n"

            def verify(command, *, check):
                self.assertTrue(check)
                self.assertEqual(command, ["codesign", "--verify", "--deep", "--strict", app])

            self.assertEqual(packing.check_macos(app, inspect=inspect, oldest=lambda _: (14, 0), run=verify), info)
            self.assertEqual(checked, [runner, core])
            self.assertCountEqual(slices, ["arm64", "x86_64"])
            for key in info:
                (contents / "Info.plist").write_bytes(plistlib.dumps(info | {key: "wrong"}))
                with self.assertRaisesRegex(SystemExit, "Info.plist"):
                    packing.check_macos(app, inspect=inspect, oldest=lambda _: (14, 0), run=verify)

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
        self.assertIn('#[cfg(any(unix, all(windows, feature = "windows-films")))]\nmod film;',
                      (source / "lib.rs").read_text())
        for file, name in (("sound.rs", "lalia_log_microphone"), ("log.rs", "lalia_log_other_notification"),
                           ("log.rs", "lalia_log_notification_setup")):
            self.assertIn(f'#[cfg(windows)]\n#[unsafe(no_mangle)]\npub extern "C" fn {name}(',
                          (source / file).read_text())
            shown.remove(name)
        self.assertIn("#[cfg(windows)]\nmod diagnostics;", (source / "sound.rs").read_text())
        self.assertIn('#[unsafe(no_mangle)]\nextern "C" fn lalia_log_voice(',
                      (source / "sound/diagnostics.rs").read_text())
        shown.remove("lalia_log_voice")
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
        bindings = (ROOT / "app/lib/core/frb/frb_generated.io.dart").read_text()
        for operation in ("increment", "decrement"):
            for handle in ("MovingPicture", "Updates"):
                name = (f"frbgen_lalia_rust_arc_{operation}_strong_count_RustOpaque_"
                        f"flutter_rust_bridgefor_generatedRustAutoOpaqueInner{handle}")
                self.assertIn(name, shown)
                self.assertIn(f"'{name}'", bindings)
                self.assertIsNone(packing.SHOWN.fullmatch(name + "_extra"))
                self.assertIsNone(packing.SHOWN.fullmatch(name.replace(handle, "Picture")))
                self.assertIsNone(packing.SHOWN.fullmatch(name.replace(operation, "reset")))
        self.assertEqual([name for name in sorted(shown) if not packing.SHOWN.fullmatch(name)], [],
                         "hide it, or add it to SHOWN in desktop-pack.py if the app takes it by this name")

    def test_only_windows_exports_all_four_diagnostics(self):
        logs = {"lalia_log_microphone", "lalia_log_voice", "lalia_log_other_notification",
                "lalia_log_notification_setup"}
        common = {"lalia_take_voice", "lalia_take_app_sound", "lalia_take_frame",
                  "lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd"}
        self.assertIsNotNone(packing.SHOWN.fullmatch("lalia_take_frame"))
        self.assertIsNotNone(packing.SHOWN.fullmatch("lalia_subtitle_file"))
        self.assertIsNotNone(packing.SHOWN.fullmatch("lalia_subtitle_dvd"))
        self.assertIsNone(packing.SHOWN.fullmatch("lalia_subtitle_dvd_extra"))
        self.assertIsNone(packing.SHOWN.fullmatch("lalia_subtitle_file_extra"))
        with tempfile.TemporaryDirectory() as folder:
            dll = Path(folder) / "lalia_api.dll"
            dll.write_bytes(windows_program([], [], exports=sorted(common | logs)) + b"lalia_log_extra\0")
            self.assertEqual(set(packing.windows_exports(dll)), common | logs)
        for system in ("windows", "linux", "macos"):
            valid = common | logs if system == "windows" else common
            packing.check_diagnostics(system, valid)
            for name in logs | {"lalia_log_extra"}:
                with self.subTest(system=system, name=name), self.assertRaisesRegex(SystemExit, name):
                    packing.check_diagnostics(system, valid ^ {name})


def windows_program(at_start, later, machine=0x8664, exports=()):
    """The import and export names of a Windows program."""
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
    if exports:
        table, names = start + 0x600, start + 0x700
        put(0x58 + 112, table)
        put(table + 24, len(exports))
        put(table + 32, names)
        for i, name in enumerate(exports):
            put(names + 4 * i, text)
            put(text, name.encode() + b"\0", len(name) + 1)
            text += len(name) + 1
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
                return len(replies), replies[-1]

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
        play([closing], during_second=b"3 app closed\n")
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
        for end in (b"1 app closed\n", closed):
            with self.assertRaisesRegex(SystemExit, "already over"):
                play([closing], during_second=end)


class WindowsDownload(unittest.TestCase):
    def test_capture_excludes_the_warp_fixture(self):
        def video(*features):
            return {"reason": "compiler-artifact", "target": {"name": "moq_video"},
                    "features": features}

        capture = video("capture", "openh264")
        packing.check_capture([capture, {"reason": "build-finished"}])
        for bad in ([], [video("openh264")], [video("capture", "lalia-test")], [capture, capture]):
            with self.assertRaisesRegex(SystemExit, "moq-video"):
                packing.check_capture(bad)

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
    @unittest.skipUnless((ROOT / "tool/private-macos.py").is_file(), "only in the private checkout")
    def test_update_keeps_the_signed_mac_bundle_and_internal_links(self):
        mac = importlib.import_module("private-macos")
        keys, commit = b"synthetic public list\n", "c" * 40
        library = f"lalia release build 4 0.0.4 {commit}\n".encode() + keys + b"end of release build\n"
        mac.release(library, "4", "0.0.4", commit, keys)
        self.assertIn("Drag Lalia onto Applications", mac.readme("0.0.4"))
        def universal(a, b, offset):
            return (struct.pack(">12I", 0xcafebabe, 2, 0x01000007, 0, 48, len(a), 0,
                                0x0100000c, 0, offset, len(b), 0) + a + b)
        self.assertEqual(list(mac.slices(universal(library, b"other", 48 + len(library)))), [library, b"other"])
        with self.assertRaisesRegex(ValueError, "offsets"):
            list(mac.slices(universal(library, library, 48)))
        for wrong in (library * 2, library + b"LALIA-UPDATE-TRIAL", library.replace(b"0.0.4", b"0.0.5")):
            with self.assertRaises(ValueError):
                mac.release(wrong, "4", "0.0.4", commit, keys)
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            app = root / "Lalia.app"
            helper = app / mac.HELPER
            helper.parent.mkdir(parents=True)
            helper.write_bytes(b"synthetic")
            helper.chmod(0o755)
            (app / "Contents/start").symlink_to("Helpers/lalia-mac-start")
            with zipfile.ZipFile(root / "app.zip", "x") as archive:
                link = zipfile.ZipInfo("Lalia.app/Contents/start")
                link.external_attr = 0o120777 << 16
                archive.writestr(link, "Helpers/lalia-mac-start")
                archive.write(helper, "Lalia.app/" + mac.HELPER)
            mac.unzip(root / "app.zip", root / "unpacked")
            self.assertEqual(mac.contents(root / "unpacked/Lalia.app"), mac.contents(app))
            copy = mac.archive(app, "4", root / "test.tar.gz", root / "check")
            self.assertEqual(mac.contents(copy), mac.contents(app))
            (copy / mac.HELPER).chmod(0o644)
            self.assertNotEqual(mac.contents(copy), mac.contents(app))
            (copy / "outside").symlink_to(root)
            with self.assertRaisesRegex(ValueError, "leaves the app"):
                mac.contents(copy)
            with self.assertRaisesRegex(ValueError, "fingerprint"):
                mac.sign(app, "-", root)

    @unittest.skipUnless((ROOT / "tool/private-windows.py").is_file(), "only in the private checkout")
    def test_the_windows_starter_is_independent_and_both_archives_hold_the_same_app(self):
        private = importlib.import_module("private-windows")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            app = out / "Lalia"
            version = app / "versions/4"
            version.mkdir(parents=True)
            (version / "lalia.exe").write_bytes(b"the window")
            (version / "lalia-release-number").write_bytes(b"4\n")
            (version / "typefaces.pack").write_bytes(b"synthetic")
            version.with_suffix(".chosen").touch()
            starter = app / "lalia.exe"
            starter.write_bytes(windows_program([], ["vcruntime140.dll"]))
            with self.assertRaisesRegex(SystemExit, "non-system"):
                packing.check_windows_start(app, "4")
            data = bytearray(windows_program(["user32.dll"], []))
            starter.write_bytes(data)
            with self.assertRaisesRegex(SystemExit, "console"):
                packing.check_windows_start(app, "4")
            data[0x58 + 68] = 2
            data[0x58 + 112 + 16:0x58 + 112 + 20] = (0x1500).to_bytes(4, "little")
            data[0x1500 + 14] = 3
            for i, kind in enumerate([3, 14, 16]):
                data[0x1500 + 16 + i * 8] = kind
            starter.write_bytes(data)
            packing.check_windows_start(app, "4")
            (version / "lalia-release-number").write_bytes(b"9\n")
            with self.assertRaisesRegex(SystemExit, "chosen"):
                packing.check_windows_start(app, "4")
            (version / "lalia-release-number").write_bytes(b"4\n")
            with self.assertRaisesRegex(SystemExit, "chosen"):
                packing.check_windows_start(app, "5")
            commit, keys = "d" * 40, b"synthetic public list\n"
            library = f"lalia release build 4 0.0.4 {commit}\n".encode() + keys + b"end of release build\n"
            private.release(library, "4", "0.0.4", commit, keys)
            for other in [library + b"LALIA-UPDATE-TRIAL", library * 2, b"developer"]:
                with self.assertRaisesRegex(ValueError, "Wrong release"):
                    private.release(other, "4", "0.0.4", commit, keys)
            (version / "lalia_api.dll").write_bytes(library)
            update = private.archives(app, "4", "0.0.4", out)
            with tarfile.open(update) as archive:
                self.assertEqual({item.name for item in archive if item.isfile()},
                                 {"lalia/versions/4/" + p.name for p in version.iterdir()})
            with tarfile.open(update, "w:gz") as archive:
                archive.add(version / "lalia.exe", "lalia/versions/4/lalia.exe")
            with self.assertRaisesRegex(ValueError, "Incomplete Windows update"):
                private.compare(out / "Lalia-Windows-0.0.4.zip", update, app, "4")

    def test_the_pack_refuses_either_trial_forwarder_and_a_repeated_id(self):
        a, b = "a1" * 32, "b2" * 32
        packing.forwarder_ids(f"{a}\n{b}\n")
        for pins in [[a], [a, a], [a, b, a], [a, b[:-1]],
                     [a, "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c"],
                     ["8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394", b]]:
            with self.subTest(pins=pins), self.assertRaisesRegex(SystemExit, "forwarder IDs"):
                packing.forwarder_ids("\n".join(pins))

    def test_the_release_matches_both_parts_of_the_app_version(self):
        pubspec = "name: lalia\nversion: 0.3.0+7\n"
        self.assertEqual(packing.app_version(pubspec, ["7", "0.3.0"]), ("0.3.0", "7"))
        for other in [["8", "0.3.0"], ["7", "0.3.1"]]:
            with self.assertRaisesRegex(SystemExit, "pubspec.yaml"):
                packing.app_version(pubspec, other)
        for bad in [pubspec * 2, "version: ../other+7", "version: 0.3.0"]:
            with self.assertRaisesRegex(SystemExit, "pubspec.yaml"):
                packing.app_version(bad)

    def test_windows_worker_runs_without_the_apps_dlls(self):
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder)
            worker = app / "lalia-highlight-worker.exe"
            runtime = app / "vcruntime140.dll"
            runtime.write_bytes(windows_program([], []))
            worker.write_bytes(windows_program(["kernel32.dll"], ["user32.dll"]))
            packing.check_worker(app, "windows", packing.digest(worker))
            for early, late in [([runtime.name], []), ([], [runtime.name])]:
                with self.subTest(early=early, late=late):
                    worker.write_bytes(windows_program(early, late))
                    with self.assertRaisesRegex(SystemExit, "vcruntime140.dll"):
                        packing.check_worker(app, "windows", packing.digest(worker))

    def test_the_mac_worker_alone_needs_the_hardened_runtime(self):
        def shown(flags, signature="Signature=adhoc"):
            return f"CodeDirectory v=20500 size=26514 flags={flags} hashes=822+2 location=embedded\n{signature}\n"
        check, hardened = packing.check_mac_signature, shown("0x10002(adhoc,runtime)")
        check(packing.WORKER, hardened, {})
        check("Lalia", shown("0x2(adhoc)"), {"com.apple.security.device.audio-input": True})
        for text, rights in [(shown("0x2(adhoc)"), {}), (shown("0x20002(adhoc,linker-signed)"), {}),
                             (hardened, {"com.apple.security.cs.allow-jit": True})]:
            with self.subTest(text=text, rights=rights), self.assertRaisesRegex(SystemExit, "hardened runtime"):
                check(packing.WORKER, text, rights)
        for name in (packing.WORKER, "Lalia"):
            with self.subTest(name=name), self.assertRaisesRegex(SystemExit, "ad hoc"):
                check(name, shown("0x10000(runtime)", "Authority=Someone"), {})

    def test_worker_moves_only_with_the_matching_build(self):
        for system, name in [("linux", "lalia-highlight-worker"), ("windows", "lalia-highlight-worker.exe"),
                             ("macos", "Contents/Helpers/lalia-highlight-worker")]:
            with self.subTest(system=system), tempfile.TemporaryDirectory() as folder:
                app = Path(folder, "app")
                helper = app / name
                helper.parent.mkdir(parents=True)
                first = windows_program([], []) if system == "windows" else b"first"
                pin = hashlib.sha256(first).hexdigest()
                with self.assertRaisesRegex(SystemExit, "missing"):
                    packing.check_worker(app, system, pin)
                if system == "windows":
                    helper.write_bytes(windows_program([], [], machine=0xAA64))
                    with self.assertRaisesRegex(SystemExit, "x64"):
                        packing.check_worker(app, system, packing.digest(helper))
                helper.write_bytes(first)
                helper.chmod(0o755)
                target = Path(folder, "target")
                release = target / "release"
                release.mkdir(parents=True)
                shutil.copy(helper, release / helper.name)
                if system == "macos":
                    libraries = [target / t / "release/liblalia_api.dylib" for t in packing.MAC_TARGETS]
                else:
                    libraries = [release / ("liblalia_api.so" if system == "linux" else "lalia_api.dll")]
                clean = b"library" + pin.encode("ascii")
                for library in libraries:
                    library.parent.mkdir(parents=True, exist_ok=True)
                    library.write_bytes(clean)
                for library in libraries:
                    library.write_bytes(b"wrong worker")
                    with self.assertRaisesRegex(SystemExit, "no pin"):
                        packing.worker_pair(target, system, pin, save=True)
                    for marker in (b"inspection only for this component", b"Install cleanup:"):
                        library.write_bytes(clean + marker)
                        with self.assertRaisesRegex(SystemExit, "trial code"):
                            packing.worker_pair(target, system, pin, save=True)
                    library.write_bytes(clean + b"LALIA-UPDATE-TRIAL")
                    with self.assertRaisesRegex(SystemExit, "update trial key"):
                        packing.worker_pair(target, system, pin, save=True)
                    for fixture in ("34f0615e55a0f7569f57656344ee293af06d938243579dbf41cb3a9933a1f1aa",
                                    "5793cdf1e9ac657d69a45ddf3d41dfab2329e790fa379a835fb713b79a2c7675",
                                    "8f846ade45f6514267f8bbcde387165d9b2e9bd4061a10716328feee4a31c98b",
                                    "9d76a10133db30787f12101c2390dec4318d505542cdc2ab2350bbcfdec8cf67",
                                    "1eff02c58ce2dd760425f010b3d189ff8f34801f259297c9f69d49c4e633fb0d"):
                        for encoded in (fixture.encode("ascii"), bytes.fromhex(fixture)):
                            library.write_bytes(clean + encoded)
                            with self.assertRaisesRegex(SystemExit, "stale package pin"):
                                packing.worker_pair(target, system, pin, save=True)
                            # A cached build can have a matching manifest and an obsolete pin.
                            pins = [pin, *map(packing.digest, libraries)]
                            (release / (packing.WORKER + ".sha256")).write_text("\n".join(pins) + "\n")
                            with self.assertRaisesRegex(SystemExit, "stale package pin"):
                                packing.worker_pair(target, system, pin)
                    library.write_bytes(clean)
                packing.worker_pair(target, system, pin, save=True)
                packing.worker_pair(target, system, pin)
                for library in libraries:
                    library.write_bytes(b"stale")
                    with self.assertRaisesRegex(SystemExit, "different builds"):
                        packing.worker_pair(target, system, pin)
                    library.write_bytes(clean)
                if system == "macos":
                    staged = app / "Contents/Frameworks/liblalia_api.dylib"
                    staged.parent.mkdir()
                    staged.write_bytes(clean + b"signed")
                    (release / (helper.name + ".embedded")).write_text(f"{pin}\n{packing.digest(staged)}\n")
                else:
                    staged = app / ("lib/liblalia_api.so" if system == "linux" else "lalia_api.dll")
                    staged.parent.mkdir(exist_ok=True)
                    shutil.copy(libraries[0], staged)
                packing.worker_pair(target, system, pin, stage=app)
                staged.write_bytes(b"stale")
                with self.assertRaisesRegex(SystemExit, "library"):
                    packing.worker_pair(target, system, pin, stage=app)
                staged.unlink()
                self.assertEqual(packing.desktop_notices.about(helper)[1], ["Lalia", "Rust standard library"])
                packing.check_worker(app, system, pin)
                moved = app.rename(Path(folder, "a different folder"))
                helper = moved / name
                packing.check_worker(moved, system, pin)
                extra = moved / "old" / helper.name
                extra.parent.mkdir()
                shutil.copy(helper, extra)
                with self.assertRaisesRegex(SystemExit, "extra copy"):
                    packing.check_worker(moved, system, pin)
                extra.unlink()
                if system != "windows" and os.name != "nt":
                    helper.chmod(0o644)
                    with self.assertRaisesRegex(SystemExit, "executable bit"):
                        packing.check_worker(moved, system, pin)
                    helper.chmod(0o755)
                helper.write_bytes(first + b"changed")
                with self.assertRaisesRegex(SystemExit, "changed"):
                    packing.check_worker(moved, system, pin)
                second = packing.digest(helper)
                packing.check_worker(moved, system, second)
                helper.write_bytes(first)
                with self.assertRaisesRegex(SystemExit, "changed"):
                    packing.check_worker(moved, system, second)
                packing.check_worker(moved, system, pin)
                link = Path(folder, "another name")
                link.hardlink_to(helper)
                with self.assertRaisesRegex(SystemExit, "linked"):
                    packing.check_worker(moved, system, pin)
                link.unlink()
                if os.name != "nt":
                    helper.symlink_to(helper.rename(Path(folder, "elsewhere")))
                    with self.assertRaisesRegex(SystemExit, "linked"):
                        packing.check_worker(moved, system, pin)

    def test_windows_leaves_build_files_behind(self):
        with tempfile.TemporaryDirectory() as tmp:
            build, app = Path(tmp, "Release"), Path(tmp, "app")
            (build / "data").mkdir(parents=True)
            for name in ("lalia.exe", "lalia_api.dll", "lalia-share.exe", "vcruntime140.dll"):
                (build / name).write_bytes(windows_program([], []))
            extra = ("lalia.lib", "lalia.exp", "voice_worker.lib", "data/symbols.PDB")
            for name in extra:
                (build / name).write_bytes(b"build output")
            shutil.copytree(build, app, ignore=packing.windows_build_files)
            packing.check_windows(app)
            for name in extra:
                with self.subTest(name=name):
                    self.assertFalse((app / name).exists())
                    shutil.copyfile(build / name, app / name)
                    with self.assertRaisesRegex(SystemExit, "Windows build file"):
                        packing.check_windows(app)
                    (app / name).unlink()

    def test_windows_films_ship_only_the_listed_plugins_and_their_imports(self):
        with tempfile.TemporaryDirectory() as tmp:
            app, sdk, player = (Path(tmp, name) for name in ("lalia", "sdk", "player"))
            plugins = sdk / "lib/gstreamer-1.0"
            for folder in (app, player, plugins, sdk / "bin", sdk / "lib/pkgconfig"):
                folder.mkdir(parents=True)
            (sdk / "lib/pkgconfig/gstreamer-1.0.pc").write_text("Version: 1.28.9\n")
            exports = ["lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd"]
            (app / "lalia.exe").write_bytes(windows_program(["lalia_player.dll"], []) +
                                            b"".join(name.encode() + b"\0" for name in exports))
            (app / "lalia_api.dll").write_bytes(windows_program([], [], exports=exports))
            for name in ("lalia-share.exe", "vcruntime140.dll"):
                (app / name).write_bytes(windows_program([], []))
            (player / "lalia_player.dll").write_bytes(windows_program(["GST.dll", "vcruntime140.dll"], []))
            (sdk / "bin/gst.dll").write_bytes(windows_program(["kernel32.dll"], []))
            (sdk / "bin/unused.dll").write_bytes(b"unused")
            (plugins / "gstother.dll").write_bytes(b"unlisted")
            names = {line[3:-3] + ".dll" for line in packing.PLUGINS.read_text().splitlines()}
            names.remove("gstpulseaudio.dll")
            names.add("gstwasapi2.dll")
            for name in names - {"gstlibav.dll"}:
                (plugins / name).write_bytes(windows_program([], []))
            with self.assertRaisesRegex(SystemExit, "missing lalia_subtitles"):
                packing.stage_player(app, sdk, player)
            fonts = {"freetype-6.dll", "harfbuzz.dll", "fribidi-0.dll", "png16.dll"}
            (player / "lalia_subtitles.dll").write_bytes(windows_program(sorted(fonts), []))
            with self.assertRaisesRegex(SystemExit, "missing plug-in gstlibav"):
                packing.stage_player(app, sdk, player)
            (plugins / "gstlibav.dll").write_bytes(windows_program([], ["codec.dll"]))
            rebuilt = sdk / "lib/lalia-plugins"
            rebuilt.mkdir()
            for name in ("gstmpegtsdemux.dll", "gstvideoparsersbad.dll"):
                with self.assertRaisesRegex(SystemExit, f"missing plug-in {name}"):
                    packing.stage_player(app, sdk, player)
                (rebuilt / name).write_bytes(windows_program([], []) + b"rebuilt")
            (sdk / "bin/codec.dll").write_bytes(windows_program(["helper.dll"], []))
            with self.assertRaisesRegex(SystemExit, "codec.dll needs helper.dll"):
                packing.stage_player(app, sdk, player)
            helper = sdk / "bin/helper.dll"
            helper.write_bytes(windows_program([], ["mfplat.dll"]))
            with self.assertRaisesRegex(SystemExit, "mfplat.dll"):
                packing.stage_player(app, sdk, player)
            helper.write_bytes(windows_program(["codec.dll"], []))
            for name in sorted(fonts):
                with self.assertRaisesRegex(SystemExit, f"needs {name}, missing"):
                    packing.stage_player(app, sdk, player)
                (sdk / "bin" / name).write_bytes(windows_program([], []))
            duplicate = app / "GsT.dll"
            duplicate.write_bytes(b"other")
            with self.assertRaisesRegex(SystemExit, "duplicate DLL"):
                packing.stage_player(app, sdk, player)
            duplicate.unlink()
            files = packing.stage_player(app, sdk, player)
            self.assertEqual(set(files), {"lalia_player.dll", "lalia_subtitles.dll", "gst.dll", "codec.dll", "helper.dll"} | fonts |
                             {"gstreamer-1.0/" + name for name in names})
            for name in packing.TRANSPORT:
                self.assertEqual(files["gstreamer-1.0/" + name], rebuilt / name)
            self.assertFalse((app / "unused.dll").exists())
            packing.check_windows(app, files)
            packing.check_player(app, files)
            for name in exports:
                (app / "lalia_api.dll").write_bytes(windows_program([], [], exports=sorted(set(exports) - {name})))
                with self.assertRaisesRegex(SystemExit, f"missing {name}"):
                    packing.check_player(app, files)
            (app / "lalia_api.dll").write_bytes(windows_program([], [], exports=exports))
            (app / "helper.dll").write_bytes(b"changed")
            with self.assertRaisesRegex(SystemExit, "changed player file: helper"):
                packing.check_player(app, files)

    def test_windows_film_notices_are_from_the_kit(self):
        notices = packing.desktop_notices
        with tempfile.TemporaryDirectory() as tmp:
            sdk = Path(tmp)
            (sdk / "rubberband").mkdir()
            (sdk / "rubberband/COPYING").write_text("Rubber Band terms")
            licenses = sdk / "share/licenses"
            licenses.mkdir(parents=True)
            for name in notices.KIT_LICENSES:
                path = licenses / name
                path.parent.mkdir(exist_ok=True)
                path.write_text(f"Terms of {name}")
            with self.assertRaisesRegex(SystemExit, "missing LGPL 2.1"):
                notices.sdk_notices(sdk)
            (licenses / notices.LGPL21).write_text("GNU LESSER GENERAL PUBLIC LICENSE\nVersion 2.1, February 1999")
            # A name in another notice cannot replace the actual text.
            (licenses / "README").write_text("GNU Lesser General Public License\n" + "\n".join(notices.KIT_LICENSES))
            for name in ("ffmpeg/LGPL-2.1-or-later.txt", "libvpx/LICENSE", "libvpx/PATENTS",
                         "libtheora/LICENSE", "proxy-libintl/LGPL-2.0-or-later.txt", "pcre2/LICENCE"):
                with self.subTest(name=name):
                    path = licenses / name
                    terms = path.read_text()
                    path.write_text("  \n")
                    with self.assertRaisesRegex(SystemExit, f"missing GStreamer SDK notices for {name}"):
                        notices.sdk_notices(sdk)
                    path.write_text(terms)
            text = "".join(notices.film_notices(sdk))
            self.assertIn("Rubber Band terms", text)
            self.assertIn("Version 3, 29 June 2007", text)
            self.assertIn("--- ffmpeg/LGPL-2.1-or-later.txt\n    GNU LESSER GENERAL PUBLIC LICENSE", text)
            self.assertNotIn("Decoders:", text)
            extra = "".join(notices.subtitle_notices(sdk))
            for part, (dll, _, _, _) in notices.FONT_LIBS.items():
                self.assertIn(part, extra)
                self.assertEqual(notices.describe(Path(dll), Path("."), {dll})[1], [part])
                self.assertEqual(dict(notices.mac_sources())[part], notices.FILM_SOURCES[part])
            for name in ("docs/FTL.TXT", "src/bdf/README", "src/pcf/README", "src/base/fthash.c", "src/autofit/ft-hb.c"):
                self.assertIn(name, extra)
            (sdk / "freetype-2.13.3.txt").write_text("other terms")
            with self.assertRaisesRegex(SystemExit, "freetype.*changed source supplement"):
                list(notices.subtitle_notices(sdk, sdk))

    def test_windows_names_the_plugins_without_their_own_kit_notice(self):
        notices = packing.desktop_notices
        app = Path("app")
        plugins = {"gstreamer-1.0/" + name for name in packing.player_plugins()}
        for name in plugins:
            text, sources = notices.describe(app / name, app, plugins)
            self.assertEqual(sources, [notices.WINDOWS_GST])
            if Path(name).stem in ("gstaudioparsers", "gstautodetect", "gstavi", "gstisomp4",
                                   "gstmatroska", "gstvpx", "gstlibav"):
                self.assertIn("gst-libav" if name.endswith("gstlibav.dll") else "gst-plugins-good", text)
                self.assertIn("ffmpeg/LGPL-2.1-or-later.txt", text)
            if name.endswith("gstvpx.dll"):
                self.assertIn("libvpx/LICENSE", text)
                self.assertIn("libvpx/PATENTS", text)
        for name in ("other.dll", "gstreamer-1.0/gstother.dll", "gstvpx.dll", "avcodec-62.dll"):
            with self.assertRaisesRegex(SystemExit, "no reviewed GStreamer kit component"):
                notices.describe(app / name, app, {name})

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
            for edition in ("windows-voice", "windows-films"):
                packing.check_windows_voice(app, model, edition)
            for part in list(bundled.iterdir()):
                part.write_bytes(b"changed")
                with self.assertRaisesRegex(SystemExit, part.name):
                    packing.check_windows_voice(app, model)
                part.unlink()
                packing.check_windows_voice(app, model, "windows")
                for edition in ("windows-voice", "windows-films"):
                    with self.subTest(edition, weight=part.name), self.assertRaisesRegex(SystemExit, part.name):
                        packing.check_windows_voice(app, model, edition)
                part.write_text(part.name)

    @unittest.skipUnless((ROOT / "tool/private-linux.py").is_file(), "only in the private checkout")
    def test_late_failure_keeps_the_archive_unchecked(self):
        private = importlib.import_module("private-linux")
        for release in [False, True]:
            default = "lalia-linux.tar.gz" if release else "lalia-linux-trial.tar.gz"
            for version, name in [(None, default), ("0.3.0", "lalia-linux-0.3.0.tar.gz")]:
                with tempfile.TemporaryDirectory() as folder:
                    unchecked = Path(folder) / "not-checked.tar.gz"
                    unchecked.write_bytes(b"sample")
                    checksum = packing.digest(unchecked)
                    archive = private.finish_archive(packing, unchecked, release, None, version)
                    self.assertEqual(archive.name, name)
                    self.assertEqual((Path(folder) / (name + ".sha256")).read_text(), f"{checksum}  {name}\n")
        for failed in [None, *sorted(private.BESIDE)]:
            script = ["set -eo pipefail", "exec 3>&1 >&2"]
            for name in sorted(private.BESIDE):
                test = "false | cat" if name == failed else "true"
                script += private.beside_step(name, ["(", test, "echo finished", ")"])
            result = subprocess.run(["bash", "-c", "\n".join(script)], capture_output=True, text=True)
            self.assertEqual(result.returncode, int(failed is not None), result)
            self.assertEqual(result.stdout, f"{failed}\n" if failed else "")
        for release, failed in [(True, ""), (False, ""), *((False, name) for name in private.BESIDE)]:
            with self.subTest(release=release, failed=failed), tempfile.TemporaryDirectory() as folder:
                unchecked = Path(folder) / "not-checked.tar.gz"
                unchecked.write_bytes(b"sample")
                with self.assertRaises(SystemExit) as refused:
                    private.finish_archive(packing, unchecked, release, failed)
                message = str(refused.exception)
                self.assertIn(str(unchecked), message)
                self.assertEqual(list(Path(folder).iterdir()), [unchecked])
                if failed:
                    self.assertIn("a test beside", message)
                else:
                    kind = "release" if release else "trial"
                    self.assertIn(f"{kind} build process failed after returning the archive", message)
                for test in private.BESIDE:
                    self.assertEqual(test in message, test == failed, message)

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
