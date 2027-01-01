"""The licenses that come with the desktop apps, for tool/desktop-pack.py.

Three places together name every part: THIRD-PARTY.txt from here, the notices
of the Rust project for its standard library, and the list that Flutter puts
into the app for its engine and every Dart package. SOURCES.txt says where the
source of each part is. check() looks for all of it in the finished archive.
"""
import gzip
import hashlib
import itertools
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SOURCE = "https://github.com/willkelly/lalia"
DTS_PATCH = "tool/parts/bluray-dts.patch"
EXTRA = ROOT / "tool/notice-supplements"
MAC = EXTRA / "macos"
MAC_GPL3 = EXTRA / "GPL-3.0.txt"
MAC_GPL3_SHA = "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"
# Each source digest in macos/ identifies an archive inside the source kit,
# except for GLib where we link to the kit itself. Cerbero distributes its
# build recipes and patches separately. Use share/versions.txt and those
# recipes for zlib 1.3.1 and the libffi Meson port 3.2.9999.5: their .pc
# files report 1.2.11 and 3.2.9999 respectively.
MAC_SDK_SOURCES = {
    "GStreamer 1.28.9 source archives": "https://gstreamer.freedesktop.org/data/pkg/src/1.28.9/cerbero-1.28.9.tar.xz "
                                       "SHA-256 42e900e79715aa224649cf031ffdf7da203bc2f96d02fa881dca1155fb18a595",
    "GStreamer 1.28.9 recipes and patches": "https://gitlab.freedesktop.org/gstreamer/cerbero/-/tree/1.28.9/recipes",
    "FFmpeg build recipe for GStreamer 1.28.9": "https://gitlab.freedesktop.org/gstreamer/cerbero/-/blob/1.28.9/recipes/ffmpeg.recipe",
}
FLUTTER = "Its license is in the app: Settings, Licenses and source."
APACHE = "The Apache License is at the end."
LALIA, RUST, ENGINE, GLIBC = "Lalia", "Rust standard library", "Flutter engine", "GNU C library"
GPL3 = Path("/usr/share/common-licenses/GPL-3")
BAND = "Library rubberband-4.0.0"
WINDOWS_GST = "Library GStreamer 1.28.9 source kit"
WINDOWS_GPL3 = EXTRA / "GPL-3.0.txt"
# The Windows kit's share/licenses omits Good and Libav. Both source
# archives contain LGPL 2.1 in COPYING. The kit's copy differs only in
# whitespace and “Franklin Street” for “Franklin St” in the FSF address.
LGPL21 = "ffmpeg/LGPL-2.1-or-later.txt"
LGPL21_SHA = "fc6926266b1023645b8fc4ec8709cbfed48e5bf8e3444519b4cc8fbeb8b69614"
KIT_LICENSES = """
    gstreamer-1.0/LGPL-2.0-or-later.txt gst-plugins-base-1.0/LGPL-2.0-or-later.txt
    gst-plugins-bad-1.0/LGPL-2.0-or-later.txt libvpx/LICENSE libvpx/PATENTS
    bzip2/LICENSE libffi/LICENSE glib/LGPL-2.0-or-later.txt proxy-libintl/LGPL-2.0-or-later.txt
    libogg/COPYING opus/COPYING orc/COPYING pcre2/LICENCE libtheora/COPYING
    libtheora/LICENSE libvorbis/COPYING zlib/README
""".split() + [LGPL21]
KIT_LIBRARIES = {
    "gstreamer-1.0": "gstreamer-1.0-0 gstbase-1.0-0",
    "gst-plugins-base-1.0": ("gstapp-1.0-0 gstaudio-1.0-0 gstpbutils-1.0-0 gstriff-1.0-0 "
                            "gstrtp-1.0-0 gsttag-1.0-0 gstvideo-1.0-0"),
    "ffmpeg": "avcodec-61 avfilter-10 avformat-61 avutil-59 swresample-5 swscale-8",
    "gst-plugins-bad-1.0": "gstcodecparsers-1.0-0 gstmpegts-1.0-0",
    "bzip2": "bz2", "libffi": "ffi-7", "glib": "glib-2.0-0 gmodule-2.0-0 gobject-2.0-0",
    "proxy-libintl": "intl-8", "libogg": "ogg-0", "opus": "opus-0", "orc": "orc-0.4-0",
    "pcre2": "pcre2-8-0", "libtheora": "theoradec-1 theoraenc-1",
    "libvorbis": "vorbis-0 vorbisenc-2", "zlib": "z-1",
}
KIT_PLUGINS = {
    "gstreamer-1.0": "coreelements",
    "gst-plugins-base-1.0": "app audioconvert audioresample ogg opus theora videoconvertscale volume vorbis",
    "gst-plugins-bad-1.0": "wasapi2 mpegtsdemux videoparsersbad",
    "gst-plugins-good-1.0": "audioparsers autodetect avi isomp4 matroska vpx",
    "gst-libav-1.0": "libav",
}
KIT_DLLS = {f"{name}.dll": part for part, names in KIT_LIBRARIES.items() for name in names.split()}
KIT_DLLS.update({f"gstreamer-1.0/gst{name}.dll": part for part, names in KIT_PLUGINS.items() for name in names.split()})
# Both SDKs omit the FreeType license we use. These texts include the
# archive names and digests inside Cerbero, and the component notices.
FONT_CREDIT = "Portions of this software are copyright © 2024 The FreeType Project (www.freetype.org). All rights reserved."
FONT_LIBS = {
    "Library freetype-2.13.3": ("freetype-6.dll", "libfreetype.6.dylib", "FTL and the component licenses below",
                               "5dec68aaa60b1664e86b1a06281b03d94f900cb9e2457c0c45f9577c067187ed"),
    "Library fribidi-1.0.16": ("fribidi-0.dll", "libfribidi.0.dylib", "LGPL-2.1-or-later",
                              "22289cd4c687271c942f7b2218771837fc93882f8f55aa8f3898565ef85e82d1"),
    "Library harfbuzz-10.4.0": ("harfbuzz.dll", "libharfbuzz.0.dylib", "Old MIT and MIT",
                               "d67584ae525fd26f35c43c9776e6c8b2197040cbb58412edf828e6e5455246c5"),
    "Library libpng-1.6.56": ("png16.dll", "libpng16.16.56.0.dylib", "PNG Reference Library License",
                             "9e1a1dd48fe14c6aebb333824b2da80357a867b2a40c0b686f43e77d58f5e3e4"),
}
SUBTITLE_SOURCES = {
    "Library libass-0.17.5": "https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz "
                             "SHA-256 2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc",
    "Library libunibreak-8.0.1": "https://github.com/adah1972/libunibreak/releases/download/libunibreak_8_0_1/libunibreak-8.0.1.tar.gz "
                                 "SHA-256 ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b",
}
FILM_SOURCES = {
    **SUBTITLE_SOURCES,
    "Library gst-plugins-bad-1.28.9": "https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-1.28.9.tar.xz "
                                     "SHA-256 4a4e0b7bf84f868378c48f143a7ac3a98923b488a5b74f1a35ba46bc3c43f6b1",
    BAND: "https://breakfastquay.com/files/releases/rubberband-4.0.0.tar.bz2 "
          "SHA-256 af050313ee63bc18b35b2e064e5dce05b276aaf6d1aa2b8a82ced1fe2f8028e9",
    # The source kit includes FFmpeg and GLib, but omits the recipes and patches.
    WINDOWS_GST: MAC_SDK_SOURCES["GStreamer 1.28.9 source archives"],
    "GStreamer 1.28.9 recipes and patches": "https://gitlab.freedesktop.org/gstreamer/cerbero/-/tree/1.28.9/recipes",
}
FILM_SOURCES.update(dict.fromkeys(FONT_LIBS, FILM_SOURCES[WINDOWS_GST]))
VOICE = ["Library abseil-cpp-20240722.0", "Library opus-1.6.1", "Library rnnoise-0.2",
         "Library webrtc-audio-processing-2.1", "Library DeepFilterNet3-model"]
NOTIFY = "Rust crate notify 8.2.2"
# A plug-in can contain a whole library. Name its source package as well as
# the libraries compiled into it. An unfamiliar libgst*.so needs review too.
BASE, GOOD = "gst-plugins-base-1.28.9", "gst-plugins-good-1.28.9"
GST = {
    r"libgst(?:reamer|base)-1\.0\.so\.0|libgstcoreelements\.so": ["gstreamer-1.28.9"],
    r"libgst(?:allocators|app|audio|pbutils|riff|rtp|tag|video)-1\.0\.so\.0": [BASE],
    r"libgst(?:app|audioconvert|audioresample|videoconvertscale|volume)\.so": [BASE],
    r"libgst(?:audioparsers|autodetect|avi|isomp4|matroska|pulseaudio)\.so": [GOOD],
    r"libgst(?:mpegtsdemux|videoparsersbad)\.so": ["gst-plugins-bad-1.28.9"],
    r"libgst(?:mpegts|codecparsers)-1\.0\.so\.0": ["gst-plugins-bad-1.28.9"],
    r"libgstlibav\.so": ["gst-libav-1.28.9"],
    r"libgstvpx\.so": [GOOD, "libvpx-1.17.0"],
    r"libgstogg\.so": [BASE, "libogg-1.3.6"],
    r"libgsttheora\.so": [BASE, "libtheora-1.2.0"],
    r"libgstvorbis\.so": [BASE, "libvorbis-1.3.7"],
    r"libgstopus\.so": [BASE, "opus-1.5.2"],
}
# Only the shared libraries actually reached from gst-libav go into the archive.
FFMPEG = {f"lib{name}-lalia.so.{major}": f"LALIA_LIB{name.upper()}_{major}"
          for name, major in (("avcodec", 62), ("avformat", 62), ("avutil", 60),
                              ("avfilter", 11), ("swresample", 6), ("swscale", 9))}
# Every program and library of the archives, where its licenses are, and the parts
# whose text and source the archive must hold for it.
PARTS = {
    r"(?:lib)?lalia_api\.(?:so|dll|dylib)": ("Lalia, with the Rust libraries below.", [LALIA, RUST]),
    r"lalia-app": ("Lalia, with Dart packages, Rubber Band and the libraries for voice below. "
                   "The licenses of the packages are in the app too.",
                   [LALIA, BAND, *VOICE]),
    r"lalia-share": ("The program that shares a screen, with Rust libraries and headers of PipeWire below.",
                     [LALIA, RUST, "Library pipewire-0.3.65"]),
    r"lalia-share\.exe": ("The program that shares a screen, with the Rust libraries below.", [LALIA, RUST]),
    r"lalia-mac-start": ("The macOS starter of Lalia, with the Rust standard library.", [LALIA, RUST]),
    r"lalia-highlight-worker(?:\.exe)?": ("The extension worker, with Wasmtime and the Rust libraries below.",
                                         [LALIA, RUST]),
    **{pattern: ("GStreamer: " + ", with ".join(names), [f"Library {name}" for name in names])
       for pattern, names in GST.items()},
    **{re.escape(name): ("FFmpeg 8.1.2", ["Library ffmpeg-8.1.2"]) for name in FFMPEG},
    r"lalia\.exe|Lalia|(?:lib)?app\.so|App": (
        "Lalia, with Dart packages. Their licenses are in the app too.", [LALIA]),
    r"libflutter_linux_gtk\.so|flutter_windows\.dll|FlutterMacOS": (f"The Flutter engine. {FLUTTER}", [ENGINE]),
    r"(?:lib)?((?:url_launcher|file_selector)_\w+?)(?:_plugin\.(?:so|dll))?": (
        f"A package of the Flutter project. {FLUTTER}", [r"Dart package \1"]),
    r"lalia": ("The start of Lalia, tool/start/linux.c in the source, with the GNU C library. Its license is below.",
               [LALIA, GLIBC]),
    # Without a source.
    r"(?:msvcp140|vcruntime140|concrt140)\w*\.dll": (
        "The Microsoft Visual C++ runtime, (c) Microsoft Corporation. "
        "Microsoft allows passing these files on with a program.", []),
}
# How programs and libraries of the three systems begin.
BINARY = (b"\x7fELF", b"MZ", b"\xca\xfe\xba\xbe", b"\xcf\xfa\xed\xfe")


def refuse(reason):
    raise SystemExit(f"FAILED: {reason}")


def output(*command):
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        refuse(done.stderr)
    return done.stdout


def programs(app):
    """The files of every program and library in the app."""
    for path in sorted(p for p in app.rglob("*") if p.is_file() and not p.is_symlink()):
        with path.open("rb") as file:
            if file.read(4).startswith(BINARY):
                yield path


def mac_player(folder=MAC):
    """Reviewed SDK components, including code compiled into another library.

    Files are relative to LaliaPlayer. Each line after the blank gives the
    SHA-256 and path of an upstream text in the pinned SDK's share/licenses.
    """
    for path in sorted(folder.glob("*.txt")):
        header, _, text = path.read_text("utf-8").partition("\n\n")
        entry = re.fullmatch(r"License: (.+)\nSource: (https://\S+ SHA-256 [0-9a-f]{64})\nFiles: (.+)", header)
        if not entry or not text.strip() or not entry[3].split():
            refuse(f"incomplete Mac player notice: {path}")
        notices = []
        for line in text.splitlines():
            match = re.fullmatch(r"([0-9a-f]{64}) (\w[\w.-]*/\w[\w.-]*)", line)
            if not match:
                refuse(f"invalid Mac SDK notice in {path}: {line}")
            notices.append(match.groups())
        yield library(path.with_suffix("")), entry[1], entry[2], entry[3].split(), notices


def mac_text(notices, folder=ROOT / "target/libs/player/share/licenses"):
    """Keep the SDK's attribution, whitespace and patent notices intact."""
    body = []
    for digest, name in notices:
        path = folder / name
        if not path.is_file():
            refuse(f"missing Mac SDK notice: {path}")
        data = path.read_bytes()
        if not data.strip() or hashlib.sha256(data).hexdigest() != digest:
            refuse(f"changed Mac SDK notice: {path}")
        body.append(f"\n--- share/licenses/{name}\n" + data.decode("utf-8"))
    return "".join(body)


def mac_sources():
    yield from MAC_SDK_SOURCES.items()
    yield from SUBTITLE_SOURCES.items()
    for part in FONT_LIBS:
        yield part, FILM_SOURCES[part]
    for part, _, address, _, _ in mac_player():
        yield part, address


def mac_parts(app, folder=MAC, gpl3=MAC_GPL3):
    runtime = app / "Contents/Frameworks/LaliaPlayer"
    mapped = {runtime / name: [part] for part, (_, name, _, _) in FONT_LIBS.items()}
    mapped[runtime / "liblalia_subtitles.dylib"] = [LALIA, *SUBTITLE_SOURCES]
    for part, _, _, files, _ in mac_player(folder):
        for name in files:
            mapped.setdefault(runtime / name, []).append(part)
    if different := sorted(set(programs(runtime)) ^ mapped.keys()):
        refuse("Mac player files and reviewed notices differ: " +
               ", ".join(str(path.relative_to(runtime)) for path in different))
    if not mapped or not gpl3.is_file() or hashlib.sha256(gpl3.read_bytes()).hexdigest() != MAC_GPL3_SHA:
        refuse("the Mac trial needs reviewed SDK notices and the GPL version 3 text for Rubber Band")
    return mapped


def about(path, player=None):
    """What a program or library is, and the parts in it."""
    if player and path in player:
        return "Mac player: " + ", with ".join(player[path]), player[path]
    if player and path.name == "Lalia":
        return "Lalia with the Rust voice engine, noise model and Rubber Band.", [LALIA, RUST, *VOICE, BAND]
    found = [(match, *part) for name, part in PARTS.items() if (match := re.fullmatch(name, path.name))]
    if len(found) != 1:
        refuse(f"{path.name} is in the app, but not in PARTS of tool/desktop_notices.py")
    (match, text, names), = found
    return text, [match.expand(name) for name in names]


def describe(path, app, player, mac=None):
    # Only files traced to the pinned kit by stage_player(), never an
    # arbitrary DLL with a similar name already in the app.
    name = path.relative_to(app).as_posix()
    if name == "lalia.exe" and (app / "versions").is_dir():
        return "The Windows starter of Lalia, with the Rust standard library.", [LALIA, RUST]
    name = re.sub(r"^versions/[0-9]+/", "", name)
    if name in player:
        if name == "lalia_player.dll":
            return "Lalia's film player, including Rubber Band.", [LALIA, BAND]
        if name == "lalia_subtitles.dll":
            return "Lalia's subtitle renderer, including libass and libunibreak.", [LALIA, *SUBTITLE_SOURCES]
        for part, (dll, _, _, _) in FONT_LIBS.items():
            if name == dll:
                return f"Subtitle renderer: {part}.", [part]
        if name not in KIT_DLLS:
            refuse(f"{name}: no reviewed GStreamer kit component")
        part = KIT_DLLS[name]
        text = f"GStreamer 1.28.9 for Windows: {part}."
        if part in ("gst-plugins-good-1.0", "gst-libav-1.0"):
            text += f" For the LGPL 2.1 in COPYING, see {LGPL21} below."
        if name == "gstreamer-1.0/gstvpx.dll":
            text += " Includes libvpx; see libvpx/LICENSE and libvpx/PATENTS below."
        return text, [WINDOWS_GST]
    return about(path, mac)


def parts(app, player=(), mac=None):
    """What each program and library in the app is."""
    for path in programs(app):
        yield f"{path.relative_to(app).as_posix()}\n    {describe(path, app, player, mac)[0]}\n"


def windows_has_voice(system):
    return system in ("windows-voice", "windows-films")


def crates(system):
    """Every Rust crate inside the app for this system."""
    films = system == "macos-media"
    trial = windows_has_voice(system) or films
    if trial:
        system = "macos" if films else "windows"
    targets = {"linux": ["x86_64-unknown-linux-gnu"], "windows": ["x86_64-pc-windows-msvc"],
               "macos": ["aarch64-apple-darwin", "x86_64-apple-darwin"]}[system]
    # Voice is in the app itself, and sharing a screen has a program of its own.
    api = "bundled-sqlite,installed-extensions"
    roots = [("backend/api", api + ",mac-films" if films else api),
             ("experiments/highlights", "installed")]
    if system == "linux" or trial:
        roots.append(("backend/voice", "opus,strong"))
    if system in ("linux", "windows"):
        roots.append(("backend/screen", "capture,drawn"))
    found = {}
    for target, (folder, features) in itertools.product(targets, roots):
        about = json.loads(output("cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", target,
                                  "--manifest-path", ROOT / folder / "Cargo.toml",
                                  "--no-default-features", "--features", features))
        packages = {p["id"]: p for p in about["packages"]}
        nodes = {n["id"]: n for n in about["resolve"]["nodes"]}
        # A crate can need more on one target than on the other, so each is walked in full.
        todo, seen = [about["resolve"]["root"]], set()
        while todo:
            if (node := todo.pop()) in seen:
                continue
            seen.add(node)
            package = packages[node]
            found[package["name"], package["version"]] = package
            # Tools for the build and the tests are not inside the library.
            todo += [d["pkg"] for d in nodes[node]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    engine, = [p for p in found.values() if p["name"] == "wasmtime"]
    for package in found.values():
        if package["license"] == "Apache-2.0 WITH LLVM-exception" and not any(
                re.match(r"(?i)licen[cs]e|copying|unlicense", path.name) for path in texts_of(package)):
            package["shared_license"] = engine_license(package, engine)
    # Our own crates have no source. A repaired copy in backend/vendor has none either, but is not ours.
    return [package for (name, _), package in sorted(found.items()) if package["source"] or not name.startswith("lalia-")]


def engine_license(package, engine):
    """Some Wasmtime crates share the root license at the same revision."""
    def revision(folder):
        return json.loads((folder / ".cargo_vcs_info.json").read_text("utf-8"))["git"]["sha1"]

    folder = Path(engine["manifest_path"]).parent
    shared = folder / "LICENSE"
    if (not package["name"].startswith(("wasmtime-", "cranelift-", "pulley-"))
            or revision(Path(package["manifest_path"]).parent) != revision(folder)
            or "LLVM Exceptions" not in shared.read_text("utf-8")):
        refuse(f"review the LLVM exception for {crate(package)}")
    return shared


def texts_of(package):
    """The license files of a crate, from the crate itself or added by us."""
    texts = [p for p in sorted(Path(package["manifest_path"]).parent.iterdir()) if p.is_file()
             and re.match(r"(?i)(licen[cs]e|copying|copyright|notice|unlicense)", p.name)]
    if "shared_license" in package:
        texts.append(package["shared_license"])
    return [*texts, *EXTRA.glob(f"cargo/{package['name']}-{package['version']}.txt")]


def apache(package):
    """Its text is the same for everybody. MIT and others ask for a line that only the package can name."""
    return "Apache-2.0" in re.split(r" OR |/", package["license"] or "")


def crate(package):
    return f"Rust crate {package['name']} {package['version']}"


def linux_licenses():
    """Reviewed SHA-256 of the upstream texts as packed by text_of(), package and terms."""
    reviewed = {}
    for line in (EXTRA / "linux.txt").read_text("utf-8").splitlines():
        digest, name, terms = line.split(" ", 2)
        if f"Library {name}" in reviewed or not re.fullmatch("[0-9a-f]{64}", digest):
            refuse(f"check the entry for {name} in linux.txt")
        reviewed[f"Library {name}"] = digest, terms
    return reviewed


def libraries(root=ROOT / "target/libs", *, voice_only=False, macos_media=False):
    """Every library that voice-libs.sh, noise-model.sh and player-libs.sh have
    left for the app: the folder with its license texts, and its source."""
    built = {}
    for sources in sorted(root.glob("*/licenses/SOURCES.txt")):
        places = dict(line.split(": ", 1) for line in sources.read_text("utf-8").splitlines())
        folders = {folder.name: folder for folder in sorted(sources.parent.iterdir()) if folder.is_dir()}
        if places.keys() != folders.keys():
            refuse(f"{sources} does not name the same libraries as the folders beside it")
        for name, folder in folders.items():
            if library(folder) in built:
                refuse(f"two copies of {name} in {root}")
            built[library(folder)] = folder, places[name]
    expected = set(VOICE) if voice_only else linux_licenses().keys()
    if macos_media:
        expected = {*VOICE, BAND}
    if different := sorted(built.keys() ^ expected):
        refuse("the libraries built and those in linux.txt differ: " + ", ".join(different))
    return built.values()


def library(folder):
    return f"Library {folder.name}"


def dart_packages():
    """Name, version and SHA-256 of every Dart package that is not from Flutter itself."""
    lock = (ROOT / "app/pubspec.lock").read_text()
    found = re.findall(r'(?m)^  (\w+):\n(?:    .*\n)*?      sha256: "?(\w+)"?\n      url: "https://pub\.dev"\n'
                       r'    source: hosted\n    version: "(.+)"', lock)
    # One from git or from a folder would be in no list of ours.
    if len(found) + lock.count("\n    source: sdk\n") != lock.count("\n    source: "):
        refuse("app/pubspec.lock has another form now, or a package from somewhere else than pub.dev")
    return [(name, version, sha256) for name, sha256, version in found]


def library_sources(system, root=ROOT / "target/libs"):
    if system == "linux" or windows_has_voice(system):
        for folder, address in libraries(root, voice_only=windows_has_voice(system)):
            yield library(folder), address
    if system == "windows-films":
        yield from FILM_SOURCES.items()


def sources(system):
    """Where the source of each part is, as (part, address)."""
    revision = f"{SOURCE}/tree/{os.environ.get('GITHUB_SHA', 'main')}"
    yield LALIA, revision
    yield RUST, "https://github.com/rust-lang/rust/tree/" + re.search(r"release: (.+)", output("rustc", "-vV"))[1]
    # On Windows it is flutter.bat, which only a full path starts.
    flutter = output(shutil.which("flutter"), "--version", "--machine")
    yield ENGINE, "https://github.com/flutter/flutter/tree/" + re.search(r'"frameworkRevision": "(\w+)"', flutter)[1]
    if system in ("linux", "windows-films", "macos-media"):
        yield DTS_PATCH, f"{revision}/{DTS_PATCH}"
    if system == "linux":
        version = output("dpkg-query", "--show", "--showformat=${source:Version}", "libc6-dev")
        yield GLIBC, f"https://launchpad.net/ubuntu/+source/glibc/{version}"
    yield from library_sources(system)
    if system == "macos-media":
        for folder, address in libraries(macos_media=True):
            yield library(folder), address
        yield from mac_sources()
    for name, version, sha256 in dart_packages():
        yield f"Dart package {name}", f"https://pub.dev/api/archives/{name}-{version}.tar.gz SHA-256 {sha256}"
    yield from crate_sources(crates(system), revision)


def crate_sources(packages, revision):
    # Without tomllib, which the Python of our oldest build system does not have.
    sums = {}
    for lock in (ROOT / "Cargo.lock", ROOT / "experiments/highlights/Cargo.lock"):
        for name, version, sha256 in re.findall(
                r'\nname = "(.+)"\nversion = "(.+)"\nsource = ".+"\nchecksum = "(\w+)"', lock.read_text()):
            if sums.setdefault((name, version), sha256) != sha256:
                refuse(f"conflicting checksums for {name} {version}")
    for package in packages:
        name, version = package["name"], package["version"]
        if package["source"] is None:
            path = Path(package["manifest_path"]).parent.relative_to(ROOT / "backend/vendor")
            yield crate(package), f"{revision}/backend/vendor/{path.as_posix()}"
        elif sha256 := sums.get((name, version)):
            yield crate(package), f"https://static.crates.io/crates/{name}/{name}-{version}.crate SHA-256 {sha256}"
        else:
            yield crate(package), package["source"]


def one(folder, name):
    found = list(folder.rglob(name))
    if len(found) != 1:
        refuse(f"the archive has {len(found)} files {name}")
    return found[0]


def check_notify(entry):
    # notify-types has different terms. Insist on notify's own CC0 text.
    text = entry.partition("\n--- LICENSE-CC0\n")[2].strip()
    cc0 = "3b9a96c5f74727eb1b07e68ded1a2e0b987579e0f2db18038614039f43e98046"
    if not entry.startswith("License: CC0-1.0\n") or hashlib.sha256(text.encode()).hexdigest() != cc0:
        refuse(f"{NOTIFY}: missing or changed CC0 notice")


def check_libraries(app, header, sections, reviewed, gpl3=None, player=(), *, mac=None):
    """Check the actual download even when an entire source folder was left out."""
    for path in programs(app):
        name = path.relative_to(app).as_posix()
        if f"\n{name}\n    {describe(path, app, player, mac)[0]}\n" not in header:
            refuse(f"{name}: missing entry in THIRD-PARTY.txt")
    for part, (digest, terms) in reviewed.items():
        label, _, text = sections.get(part, "").partition("\n")
        if label != f"License: {terms}":
            refuse(f"{part}: missing or wrong license entry")
        if part == BAND:
            if not text.endswith(gpl3):
                refuse(f"{part}: missing GPL version 3")
            text = text.removesuffix(gpl3)
        if hashlib.sha256(text.encode()).hexdigest() != digest:
            refuse(f"{part}: missing or changed upstream notices")


def texts_in(folder, system=None, *, player=(), sdk=None):
    """The license text of each part in an unpacked archive."""
    found = {LALIA: one(folder, "LICENSE.txt").read_text("utf-8"),
             RUST: one(folder, "RUST-LIBRARY.html").read_text("utf-8")}
    header, *sections = one(folder, "THIRD-PARTY.txt").read_text("utf-8").split(f"\n{'=' * 70}\n")
    entries = {}
    for title, _, text in (part.partition("\n") for part in sections):
        part = title if title == GLIBC or title.startswith("Library ") else f"Rust crate {title}"
        if part in entries:
            refuse(f"{part}: duplicate in THIRD-PARTY.txt")
        entries[part] = text
        found[part] = re.sub(r"(?m)^(License: |Source: |--- ).*", "", text)
    if system == "linux":
        check_notify(entries.get(NOTIFY, ""))
        check_libraries(folder / "lalia", header, entries, linux_licenses(), text_of(GPL3))
    elif windows_has_voice(system):
        reviewed = linux_licenses()
        check_libraries(folder / "Lalia", header, entries, {name: reviewed[name] for name in VOICE}, player=player)
    if system in ("windows-films", "macos-media"):
        if FONT_CREDIT not in header:
            refuse("missing FreeType credit")
        for part, (_, _, terms, digest) in FONT_LIBS.items():
            label, _, body = entries.get(part, "").partition("\n")
            if label != f"License: {terms}" or hashlib.sha256(body.encode()).hexdigest() != digest:
                refuse(f"{part}: missing or changed upstream notices")
        known = linux_licenses()
        extra = {part: known[part] for part in SUBTITLE_SOURCES}
    if system == "windows-films":
        terms, text = sdk_notices(sdk)
        lgpl = (sdk / "share/licenses" / LGPL21).read_text("utf-8").strip()
        if hashlib.sha256(lgpl.encode()).hexdigest() != LGPL21_SHA:
            refuse(f"{LGPL21}: changed LGPL 2.1 text")
        expected = {**extra, BAND: known[BAND], WINDOWS_GST: (hashlib.sha256(text.encode()).hexdigest(), terms)}
        check_libraries(folder / "Lalia", header, entries, expected, text_of(WINDOWS_GPL3), player)
    elif system == "macos-media":
        app = folder / "Lalia.app"
        reviewed = {name: known[name] for name in (*VOICE, BAND, *extra)}
        for part, terms, _, _, notices in mac_player():
            reviewed[part] = hashlib.sha256(mac_text(notices).encode()).hexdigest(), terms
        check_libraries(app, header, entries, reviewed, text_of(MAC_GPL3), mac=mac_parts(app))
    if not found.get("Rust crate Apache License", "").strip():
        found = {part: text for part, text in found.items() if APACHE not in text}
    notices = gzip.decompress(one(folder, "NOTICES.Z").read_bytes()).decode("utf-8")
    for names, _, text in (part.partition("\n\n") for part in notices.split(f"\n{'-' * 80}\n")):
        for name in names.split("\n"):
            found[ENGINE if name == "flutter" else f"Dart package {name}"] = text
    return found


def sources_in(folder, system):
    """Check each source address in the unpacked archive."""
    places = {}
    for line in one(folder, "SOURCES.txt").read_text("utf-8").splitlines():
        part, address = line.split(": ", 1)
        if part in places:
            refuse(f"{part}: duplicate in SOURCES.txt")
        if not re.fullmatch(r"https://[^/\s]+/\S+(?: SHA-256 [a-f0-9]{64})?", address):
            refuse(f"{part}: invalid source in SOURCES.txt")
        places[part] = address
    if system in ("linux", "windows-films", "macos-media") and places.get(DTS_PATCH) != f"{places.get(LALIA)}/{DTS_PATCH}":
        refuse(f"{DTS_PATCH}: missing or changed source in SOURCES.txt")
    if system == "windows-films":
        for part, address in FILM_SOURCES.items():
            if places.get(part) != address:
                refuse(f"{part}: missing or changed source in SOURCES.txt")
    if system == "macos-media":
        for part, address in mac_sources():
            if places.get(part) != address:
                refuse(f"{part}: missing or changed Mac player source")
    return places


def unnamed(folder, parts, system=None, *, player=(), sdk=None):
    """What an unpacked archive does not say about its programs, its libraries and these other parts."""
    parts = set(parts)
    mac = mac_parts(folder / "Lalia.app") if system == "macos-media" else None
    for path in programs(folder):
        parts.update(describe(path, folder / "Lalia" if player else folder, player, mac)[1])
    texts = texts_in(folder, system, player=player, sdk=sdk)
    places = sources_in(folder, system)
    fonts = {path.name.removesuffix("-LICENSE.txt"): path.read_text("utf-8") for path in folder.rglob("*-LICENSE.txt")}
    return [f"{part}: no license text" for part in sorted(parts) if not texts.get(part, "").strip()] + \
        [f"{part}: not in SOURCES.txt" for part in sorted(parts) if not places.get(part, "").strip()] + \
        [f"{path.name}: no license text" for path in sorted(folder.rglob("*.[ot]tf"))
         if not any(family and path.name.startswith(family) and text.strip() for family, text in fonts.items())]


def check(system, folder, *, player=(), sdk=None):
    parts = [*map(crate, crates(system)), *(f"Dart package {name}" for name, _, _ in dart_packages())]
    if system == "linux":
        parts += linux_licenses()
    elif windows_has_voice(system):
        parts += VOICE
    if system == "windows-films":
        # The kit's recipes are build instructions, not another library.
        parts += [BAND, WINDOWS_GST]
    if missing := unnamed(folder, parts, system, player=player, sdk=sdk):
        refuse("the finished archive is not complete:\n  " + "\n  ".join(missing))
    print("License text and source are there for each program and library, and for", len(parts), "parts inside them")


def unlicensed(packages):
    return [f"{EXTRA.relative_to(ROOT).as_posix()}/cargo/{p['name']}-{p['version']}.txt"
            for p in packages if not texts_of(p) and not apache(p)]


def section(title, *lines):
    return f"\n{'=' * 70}\n{title}\n" + "".join(f"{line}\n" for line in lines)


def text_of(path):
    return f"\n--- {path.name}\n{path.read_text('utf-8', 'replace').strip()}\n"


def rust_notices():
    return Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust"


def library_notices(built, gpl3=None):
    reviewed = linux_licenses()
    for folder, _ in built:
        name = library(folder)
        yield section(name, f"License: {reviewed[name][1]}")
        # The reviewed hashes use case-sensitive order, also on Windows.
        files = sorted((p for p in folder.rglob("*") if p.is_file()), key=lambda p: p.parts)
        yield from map(text_of, files)
        if name == BAND:
            yield text_of(gpl3)


def sdk_notices(sdk):
    """Keep the kit's full notices, including code linked into plug-ins.

    The Cerbero recipes identify the source archives and local patches.
    Linux's custom build and decoder list do not describe these binaries.
    """
    folder = sdk / "share/licenses"
    files = sorted((p for p in folder.rglob("*") if p.is_file()), key=lambda p: p.parts)
    notices = {}
    for path in files:
        if path.relative_to(folder).parts[0] == "freetype":
            # We supply FTL and the component notices from the source kit.
            continue
        text = path.read_text("utf-8", "replace").strip()
        if text:
            # Keep upstream rules of '=' characters apart from our section breaks.
            name = path.relative_to(folder).as_posix()
            notices[name] = f"\n--- {name}\n    " + text.replace("\n", "\n    ") + "\n"
    for name in KIT_LICENSES:
        if name not in notices:
            refuse(f"{folder}: missing GStreamer SDK notices for {name}")
    if "GNU LESSER GENERAL PUBLIC LICENSE" not in notices[LGPL21] or "Version 2.1, February 1999" not in notices[LGPL21]:
        refuse(f"{folder}: missing LGPL 2.1 in {LGPL21}")
    body = "".join(notices.values())
    return "GStreamer under the LGPL and accompanying libraries under the terms below.", body


def film_notices(sdk):
    yield section(BAND, f"License: {linux_licenses()[BAND][1]}")
    # The same pinned tarball and selection of upstream texts as on Linux.
    for file in sorted((sdk / "rubberband").iterdir(), key=lambda p: p.name):
        if file.is_file() and file.name.startswith(("LICENSE", "COPYING", "PATENTS", "AUTHORS")):
            yield text_of(file)
    yield text_of(WINDOWS_GPL3)
    terms, text = sdk_notices(sdk)
    yield section(WINDOWS_GST, f"License: {terms}")
    yield text


def subtitle_notices(sdk, folder=EXTRA / "subtitles"):
    for part, (_, _, terms, digest) in FONT_LIBS.items():
        path = folder / (part.removeprefix("Library ") + ".txt")
        if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            refuse(f"{part}: missing or changed source supplement")
        yield section(part, f"License: {terms}")
        yield path.read_text("utf-8")
    yield from library_notices((sdk / "subtitle-licenses" / part.removeprefix("Library "), address)
                               for part, address in SUBTITLE_SOURCES.items())


def third_party(system, app, *, player=(), sdk=None):
    commit = os.environ.get("GITHUB_SHA")
    yield f"The source code of Lalia: {SOURCE}{f'/tree/{commit}' if commit else ''}\n\n"
    yield "Where the source of every other part is: SOURCES.txt\n\nThe programs and libraries here:\n\n"
    yield from parts(app, player, mac_parts(app) if system == "macos-media" else None)
    if system in ("windows-films", "macos-media"):
        yield f"\n{FONT_CREDIT}\n"
        yield f"Lalia changes GStreamer's tsdemux to expose Blu-ray DTS. See {DTS_PATCH} in SOURCES.txt.\n"
    if windows_has_voice(system):
        yield "\nThe Windows trial includes the Rust voice engine, the voice libraries and the noise model below.\n"
    if system == "macos-media":
        yield ("\nFor the Mac player, see the GStreamer 1.28.9 source archives, recipes and patches in SOURCES.txt.\n"
               "GLib is in cerbero-1.28.9/sources/glib-2.82.4/glib-2.82.4.tar.xz\n"
               "(SHA-256 37dd0877fe964cd15e9a2710b044a1830fb1bd93652a6d0cb6b8b2dff187c709).\n"
               "Lalia rebuilds the applemedia plug-in with GL and without Vulkan (tool/parts/media-plugins.sh).\n"
               "The SDK has no separate license files for gst-plugins-good and gst-libav. Their COPYING files\n"
               "give LGPL 2.1. The LGPL 2.1 text below comes from the SDK's ffmpeg directory and also\n"
               "matches COPYING in gst-plugins-bad, the source of applemedia.\n")
    yield ("\nThe standard library of Rust is inside Lalia too, see RUST-LIBRARY.html.\n"
           "The fonts and their licenses are in the app as well.\n")
    general = False
    packages = crates(system)
    if missing := unlicensed(packages):
        refuse("crates without their license. Add\n  " + "\n  ".join(missing))
    for package in packages:
        name, version, terms = package["name"], package["version"], package["license"]
        yield section(f"{name} {version}", f"License: {terms or package['license_file']}",
                      f"Source: {package['repository'] or 'https://crates.io/crates/' + name}")
        texts = texts_of(package)
        yield from map(text_of, texts)
        if not texts:
            general = True
            yield f"By: {', '.join(package['authors']) or 'the authors named at the source'}. {APACHE}\n"
    if windows_has_voice(system):
        yield from library_notices(libraries(voice_only=True))
    if system in ("windows-films", "macos-media"):
        yield from subtitle_notices(sdk)
    if system == "windows-films":
        yield from film_notices(sdk)
    if system == "macos-media":
        yield from library_notices(libraries(macos_media=True), MAC_GPL3)
        for part, terms, _, _, notices in mac_player():
            yield section(part, f"License: {terms}")
            yield mac_text(notices)
    if system == "linux":
        yield f"\nLalia changes GStreamer's tsdemux to expose Blu-ray DTS. See {DTS_PATCH} in SOURCES.txt.\n"
        yield from library_notices(libraries(), GPL3)
        yield section("GNU C library", "License: LGPL-2.1-or-later", "Source: https://sourceware.org/glibc/")
        yield text_of(Path("/usr/share/doc/libc6-dev/copyright"))
        yield text_of(Path("/usr/share/common-licenses/LGPL-2.1"))
    if general:
        yield section("Apache License") + text_of(rust_notices() / "licenses/Apache-2.0.txt")
