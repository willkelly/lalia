#!/usr/bin/env python3
"""Pack a finished desktop app for download, or unpack one to test it.

    python3 tool/desktop-pack.py linux|windows|windows-voice|macos|macos-media OUT
    python3 tool/desktop-pack.py windows-films OUT [SDK]
    python3 tool/desktop-pack.py --build-worker | --pair-worker | --cached-worker
    python3 tool/desktop-pack.py --unpack FOLDER OUT

OUT gets the archive, its .sha256 and, in OUT/tools, lalia-profile.
Outside Actions, export the printed LALIA_BUILD_WORKER_SHA256 before
building the library, then run --pair-worker. On Mac also pass it in the build's
XCODE_XCCONFIG_FILE, as in native.yml.
"""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

import desktop_notices
import hook_check

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
PLAYER = ROOT / "target/player/bin"
PLUGINS = ROOT / "app/linux/runner/gst-plugins.txt"
TRANSPORT = {"gstmpegtsdemux.dll", "gstvideoparsersbad.dll"}
SUBTITLE_EXPORTS = ("lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd")
# What a Linux desktop with GTK 3 and sound has. Everything else must be in the bundle.
SYSTEM = re.compile(r"(ld-linux-x86-64|lib(c|m|dl|pthread|rt|gcc_s|stdc\+\+|gtk-3|gdk-3|gdk_pixbuf-2\.0"
                    r"|glib-2\.0|gobject-2\.0|gio-2\.0|gmodule-2\.0|cairo|cairo-gobject|pango-1\.0"
                    r"|pangocairo-1\.0|harfbuzz|fribidi|freetype|atk-1\.0|epoxy|fontconfig|wayland-client"
                    r"|pulse|z|mvec))\.so[.0-9]*")
# The app itself must start without PipeWire.
SHARING = re.compile(r"libpipewire-0\.3\.so\.0")
# Names that our files show to every library in the process. Any others, as of a
# C library inside them, would take the place of the same names of the system.
SHOWN = re.compile(r"_Z(T[ISV])?N?K?St\w+|main|_end|_edata|__bss_start|_kDart\w+|url_launcher_\w+"
                   r"|frb_\w+|free_zero_copy_buffer_\w+|store_dart_post_cobject"
                   # Dart retains and releases these opaque handles by name.
                   r"|frbgen_lalia_rust_arc_(?:increment|decrement)_strong_count_RustOpaque_"
                   r"flutter_rust_bridgefor_generatedRustAutoOpaqueInner(?:MovingPicture|Updates)"
                   # Flutter's engine, with the memory functions of C++.
                   r"|fl_\w+|InternalFlutter\w+|_Z(n[wa]|d[la])\w+|__(start|stop)___lcxx_override"
                   # GStreamer comes with the app, for the player and voice.
                   r"|_?gst_\w+|GST_\w+"
                   # What the runner takes from the Rust library, by these names.
                   r"|lalia_take_(film|voice|app_sound|frame)|lalia_film_subtitles_through|lalia_subtitle_(file|dvd)")
GLIBC = (2, 35)
MACOS = (14, 0)
# Part of every Windows 10 and 11, also of Windows N, which has no Media
# Foundation: mf, mfplat, mfreadwrite, evr and the like must not come in here.
WINDOWS = re.compile(r"(api-ms-win-.*|kernel32|kernelbase|ntdll|user32|gdi32|shell32|ole32|oleaut32"
                     r"|advapi32|ws2_32|iphlpapi|crypt32|bcrypt|bcryptprimitives|dwmapi|dwrite|d3d9|d3d11"
                     r"|d3d12|dxgi|dxva2|d3dcompiler_47|imm32|psapi|rpcrt4|secur32|setupapi|shlwapi|winmm|version"
                     r"|uiautomationcore|propsys|powrprof|userenv|ncrypt|comctl32|dbghelp|oleacc"
                     r"|uxtheme|usp10|opengl32|combase|ktmw32)\.dll", re.I)
# Loaded only at its first use, and our Rust library asks before that whether it
# is there: see ComGuard in backend/vendor/moq-video/src/mf.rs.
LATER = {("lalia_api.dll", "mfplat.dll"), ("lalia-share.exe", "mfplat.dll")}
# Additional Windows components used by the MSVC build of GStreamer and GLib.
# Keep the ordinary app's checks separate, including the Windows N rule above.
PLAYER_SYSTEM = re.compile(r"(avrt|cfgmgr32|dnsapi|msvcrt|ucrtbase|normaliz|shcore|winhttp|wininet"
                           r"|wsock32|wtsapi32|netapi32|mswsock|wintrust|cryptbase|mmdevapi)\.dll", re.I)


def number(text):
    return tuple(map(int, text.split(".")))


def refuse(reason):
    raise SystemExit(f"FAILED: {reason}")


def forwarder_ids(text):
    ids = text.splitlines()
    fixtures = {
        "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c",
        "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394",
    }
    if (len(ids) != 2 or len(set(ids)) != 2 or fixtures.intersection(ids)
            or not all(re.fullmatch("[0-9a-f]{64}", key) for key in ids)):
        refuse("need two distinct installed call forwarder IDs before packing")


def app_version(pubspec, release=None):
    versions = re.findall(r"^version: ([0-9]+\.[0-9]+\.[0-9]+)\+([1-9][0-9]*)$", pubspec, re.M)
    if len(versions) != 1:
        refuse("app/pubspec.yaml needs one version like 0.3.0+7")
    version, build = versions[0]
    if release is not None and list(release) != [build, version]:
        refuse(f"the release must match app/pubspec.yaml: {build} {version}")
    return version, build


def output(*command):
    # readelf warns thousands of times about debug details that it does not know.
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        refuse(done.stderr)
    return done.stdout


def linux_libraries(app):
    return sorted(path for path in app.rglob("*.so*") if path.is_file())


def startup_libraries(needs):
    """Shipped libraries reached by the starter, excluding later dlopen calls."""
    seen = set()
    todo = ["lalia", "liblalia_api.so"]
    while todo:
        name = todo.pop()
        if name not in seen:
            seen.add(name)
            todo.extend(n for n in needs[name] if n in needs)
    return sorted(seen - {"lalia"})


def check_linux(app):
    share = app / "lalia-share"
    if not share.is_file():
        refuse("lalia-share is missing, the program that shares a screen")
    return check_linux_files(app, share, app / WORKER)


def allowed_export(library, symbol):
    # FFmpeg's own version scripts, with our private prefix. No other
    # library (including the plug-in) may export these names.
    if version := desktop_notices.FFMPEG.get(library):
        return symbol == version or bool(re.fullmatch(r"(?:av|sw)\w+@@" + version, symbol))
    return bool(SHOWN.fullmatch(symbol.partition("@")[0]))


def check_linux_files(app, *helpers):
    libraries = linux_libraries(app)
    shipped = {path.name for path in libraries}
    if "liblalia_api.so" not in shipped:
        refuse("the Rust library is missing")
    newest, missing = (0,), []
    needs = {}
    for path in [app / "lalia", *helpers, *libraries]:
        about = output("readelf", "--wide", "--dynamic", "--version-info", path)
        needed = re.findall(r"\(NEEDED\).*\[(.+)\]", about)
        if path.name in needs:
            refuse(f"ambiguous library name: {path.name}")
        needs[path.name] = needed
        missing += [f"{path.name}: {n}" for n in needed if n not in shipped and not SYSTEM.fullmatch(n)
                    and not (path == app / "lalia-share" and SHARING.fullmatch(n))]
        for version in re.findall(r"\bGLIBC_([0-9.]+)", about):
            newest = max(newest, tuple(map(int, version.split("."))))
        table = output("readelf", "--wide", "--dyn-syms", path)
        symbols = re.findall(r"(?m)^ *\d+: .* (?:GLOBAL|WEAK|UNIQUE) +\w+ +(?!UND)\w+ +(\S+)", table)
        # A helper may use only the names of others.
        if not symbols and (path not in helpers or not re.search(r"(?m)^ *\d+: .* UND +\w", table)):
            refuse(f"no names found in {path.name}, so readelf writes them in another form now")
        if path.name == "liblalia_api.so":
            check_diagnostics("linux", [s.partition("@")[0] for s in symbols])
        if foreign := sorted({s for s in symbols if not allowed_export(path.name, s)}):
            refuse(f"{path.name} shows names to the system's libraries: {', '.join(foreign[:20])}\n"
                   "Hide them in the build (--exclude-libs for a static C library), or add them to SHOWN if they "
                   "are ours and meant for others")
    if missing:
        refuse("libraries that are neither in the app nor in the system: " + ", ".join(missing))
    print("Needs glibc", ".".join(map(str, newest)))
    if newest > GLIBC:
        refuse("that is newer than promised")
    return startup_libraries(needs)


def pe_tables(path, x64=False):
    """Read a PE32+ directory and translate its addresses to file offsets."""
    data = path.read_bytes()

    def number(at, size=4):
        return int.from_bytes(data[at:at + size], "little")
    header = number(0x3C)
    if data[header:header + 4] != b"PE\0\0" or number(header + 24, 2) != 0x20B:
        refuse(f"{path.name} is not a 64-bit Windows program")
    if x64 and number(header + 4, 2) != 0x8664:
        refuse(f"{path.name} is not for x64")
    first = header + 24 + number(header + 20, 2)
    sections = [first + 40 * i for i in range(number(header + 6, 2))]

    def offset(address):
        for at in sections:
            if number(at + 12) <= address < number(at + 12) + max(number(at + 8), number(at + 16)):
                return address - number(at + 12) + number(at + 20)
        refuse(f"{path.name} has a broken address in a PE table")

    return data, number, offset, header + 24 + 112


def imports(path, *, x64=False):
    """The names of the libraries that a 64-bit Windows program loads, and whether only at their first use."""
    data, number, offset, directories = pe_tables(path, x64)
    # The ordinary imports have 20 bytes each and the name at 12, the
    # delayed ones have 32 and the name at 4.
    for directory, size, name in ((1, 20, 12), (13, 32, 4)):
        table = number(directories + 8 * directory)
        at = offset(table) if table else None
        while at is not None and number(at + name):
            text = offset(number(at + name))
            yield data[text:data.index(b"\0", text)].decode("ascii").lower(), directory == 13
            at += size


WINDOWS_LOGS = {"lalia_log_microphone", "lalia_log_voice", "lalia_log_other_notification",
                "lalia_log_notification_setup"}


def windows_exports(path):
    data, number, offset, directories = pe_tables(path)
    table = offset(number(directories))
    count = number(table + 24)
    names = offset(number(table + 32))
    if not count or names + 4 * count > len(data):
        refuse(f"{path.name}: invalid export name table")
    for i in range(count):
        at = offset(number(names + 4 * i))
        yield data[at:data.index(b"\0", at)].decode("ascii")


def check_diagnostics(system, exports):
    """Only the Windows runner sends these four events to the core."""
    names = set(exports)
    if "lalia_take_voice" not in names:
        refuse(f"{system}: cannot find lalia_take_voice in the core exports")
    expected = WINDOWS_LOGS if system == "windows" else set()
    ordinary = {"lalia_take_voice", "lalia_take_app_sound", "lalia_take_film", "lalia_take_film_stream",
                "lalia_take_picked_sound", "lalia_take_frame", "lalia_private_profiles",
                "lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd"}
    actual = {name for name in names if name.startswith("lalia_")} - ordinary
    if different := sorted(actual ^ expected):
        refuse(f"{system}: wrong diagnostic exports: {', '.join(different)}")


def player_plugins():
    """The same list and Windows names as tool/parts/player/probe.cc."""
    names = []
    for line in PLUGINS.read_text().splitlines():
        if not re.fullmatch(r"libgst[a-z0-9]+\.so", line):
            refuse(f"unexpected plug-in name: {line}")
        name = "gstwasapi2.dll" if line == "libgstpulseaudio.so" else line[3:-3] + ".dll"
        if name in names:
            refuse(f"duplicate plug-in: {name}")
        names.append(name)
    if not names:
        refuse("empty player plug-in list")
    return names


def dlls(paths):
    found = {}
    for path in paths:
        if path.suffix.lower() == ".dll" and path.is_file():
            name = path.name.lower()
            if name in found:
                refuse(f"duplicate DLL: {found[name]} and {path}")
            found[name] = path
    return found


def stage_player(app, sdk, player=PLAYER):
    """Resolve both regular and delayed imports without loading any DLL."""
    pc = sdk / "lib/pkgconfig/gstreamer-1.0.pc"
    if not re.search(r"(?m)^Version:\s*1\.28\.9\s*$", pc.read_text("utf-8")):
        refuse(f"{sdk}: expected GStreamer 1.28.9 from tool/parts/player-libs.sh")
    existing = dlls(app.rglob("*"))
    libraries = dlls((sdk / "bin").iterdir())
    plugins = dlls((sdk / "lib/gstreamer-1.0").iterdir())
    rebuilt = dlls((sdk / "lib/lalia-plugins").glob("*.dll"))
    files = {}
    for name in ("lalia_player.dll", "lalia_subtitles.dll"):
        if not (player / name).is_file():
            refuse(f"{player}: missing {name}")
        files[name] = player / name
    for name in player_plugins():
        source = rebuilt if name in TRANSPORT else plugins
        if name not in source:
            refuse(f"{sdk}: missing plug-in {name}")
        files[f"gstreamer-1.0/{name}"] = source[name]
    todo = list(files.values())
    while todo:
        path = todo.pop()
        for name, _ in imports(path, x64=True):
            if name in files or WINDOWS.fullmatch(name) or PLAYER_SYSTEM.fullmatch(name):
                continue
            # CMake already supplied the app's Visual C++ runtime.
            if name in existing and existing[name].parent == app and (
                    name == "lalia_api.dll" or re.fullmatch(r"(msvcp140|vcruntime140|concrt140)\w*\.dll", name)):
                continue
            if name not in libraries:
                refuse(f"{path.name} needs {name}, missing from {sdk / 'bin'}")
            files[name] = libraries[name]
            todo.append(libraries[name])
    for dll, _, _, _ in desktop_notices.FONT_LIBS.values():
        if dll not in files:
            refuse(f"subtitle renderer is missing {dll}")
    dlls([*existing.values(), *files.values()])
    if (app / "gstreamer-1.0").exists():
        refuse(f"{app}: player plug-in folder already exists")
    (app / "gstreamer-1.0").mkdir()
    for name, source in files.items():
        shutil.copyfile(source, app / name)
    return files


def check_player(app, files):
    """Require the same DLLs at the same paths after unpacking."""
    dlls(app.rglob("*"))
    for name, source in files.items():
        if not (app / name).is_file() or digest(app / name) != digest(source):
            refuse(f"missing or changed player file: {name}")
    if {p.name for p in (app / "gstreamer-1.0").iterdir()} != set(player_plugins()):
        refuse("unexpected player plug-ins")
    runner = (app / "lalia.exe").read_bytes().lower()
    if b"lalia_player.dll" not in runner and "lalia_player.dll".encode("utf-16-le") not in runner:
        refuse("lalia.exe does not name lalia_player.dll")
    exports = set(windows_exports(app / "lalia_api.dll"))
    for name in SUBTITLE_EXPORTS:
        if name not in exports or name.encode() + b"\0" not in runner:
            refuse(f"missing {name} in the core or runner")


WINDOWS_BUILD_FILES = (".lib", ".exp", ".pdb")


def windows_build_files(folder, names):
    return [name for name in names if name.lower().endswith(WINDOWS_BUILD_FILES)]


def check_windows(app, player=()):
    files = []
    for path in app.rglob("*"):
        if path.suffix.lower() in WINDOWS_BUILD_FILES:
            refuse(f"Windows build file in the app: {path.relative_to(app)}")
        if path.suffix.lower() in (".exe", ".dll"):
            files.append(path)
    # Windows looks beside the program, not in the folders below it.
    shipped = {path.name.lower() for path in files if path.parent == app and path.suffix.lower() == ".dll"}
    if "lalia_api.dll" not in shipped or "vcruntime140.dll" not in shipped:
        refuse("the Rust library or the Visual C++ runtime is missing")
    if not (app / "lalia-share.exe").is_file():
        refuse("lalia-share.exe is missing beside the app")
    foreign = [(path.relative_to(app).as_posix(), name, later) for path in files
               for name, later in imports(path, x64=bool(player))
               if name not in shipped and not WINDOWS.fullmatch(name)
               and not (path.relative_to(app).as_posix() in player and PLAYER_SYSTEM.fullmatch(name))]
    for path, name, later in foreign:
        print(f"Not in every Windows: {path} loads {name}{' at its first use' if later else ''}")
    if missing := [f"{path}: {name}" for path, name, later in foreign if not (later and (path.lower(), name) in LATER)]:
        refuse("libraries that are neither in the app nor in every Windows: " + ", ".join(missing))


def check_windows_voice(app, model, edition="windows-voice"):
    """Check the unpacked runner, not just the existence of a CMake target."""
    if not desktop_notices.windows_has_voice(edition):
        return
    runner = (app / "lalia.exe").read_bytes()
    # imports() already checked PE32+. That includes ARM64 as well as x64.
    header = int.from_bytes(runner[0x3C:0x40], "little")
    if int.from_bytes(runner[header + 4:header + 6], "little") != 0x8664:
        refuse("the Windows voice trial needs an x64 runner")
    # The channel looks up this symbol at run time. The microphone opens
    # only after the WASAPI backend has asked WinRT for this class.
    if b"lalia_take_voice\0" not in runner:
        refuse("the Windows voice channel is missing from lalia.exe")
    if b"lalia_take_voice\0" not in (app / "lalia_api.dll").read_bytes():
        refuse("lalia_take_voice is missing from lalia_api.dll")
    if "Windows.Devices.Enumeration.DeviceAccessInformation".encode("utf-16-le") not in runner:
        refuse("the WASAPI microphone access check is missing from lalia.exe")
    check_noise(app / "data/noise", model)


def check_noise(folder, model):
    for name in ("enc.onnx", "erb_dec.onnx", "df_dec.onnx"):
        part = folder / name
        if not part.is_file() or not part.stat().st_size or digest(part) != digest(model / name):
            refuse(f"missing or changed noise model: {name}")


def oldest_macos(path):
    """The macOS that a program or library asks for, the newest one of its processors."""
    asked = re.findall(r"^ *minos ([\d.]+)$|LC_VERSION_MIN_MACOSX\n *cmdsize \d+\n *version ([\d.]+)$",
                       output("vtool", "-show-build", path), re.M)
    if not asked:
        refuse(f"{path.name} does not say which macOS it needs")
    return max(number(new or old) for new, old in asked)


def check_macos(app, *, inspect=output, oldest=oldest_macos, run=subprocess.run):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    if info.get("CFBundleExecutable") != "Lalia" or not (app / "Contents/MacOS/Lalia").is_file():
        refuse("the program in Info.plist must be Contents/MacOS/Lalia for updates")
    if (info.get("CFBundleShortVersionString"), info.get("CFBundleVersion")) != app_version(
            (ROOT / "app/pubspec.yaml").read_text("utf-8")):
        refuse("the version in Info.plist differs from app/pubspec.yaml")
    if "LSFileQuarantineEnabled" in info:
        refuse("omit LSFileQuarantineEnabled: Lalia marks its own downloads")
    run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    names = []
    for path in desktop_notices.programs(app):
        if set(inspect("lipo", "-archs", path).split()) != {"arm64", "x86_64"}:
            refuse(f"{path.name} is not for both processors")
        if oldest(path) > MACOS:
            refuse(f"{path.name} needs a newer macOS than {'.'.join(map(str, MACOS))}")
        if path.name == "liblalia_api.dylib":
            for arch in ("arm64", "x86_64"):
                exported = inspect("nm", "-arch", arch, "-gUj", path).split()
                check_diagnostics("macos", (name.removeprefix("_") for name in exported))
        names.append(path.name)
    if missing := {"Lalia", "liblalia_api.dylib"}.difference(names):
        refuse(f"not in the app: {', '.join(missing)}")
    print("For Apple and Intel processors:", ", ".join(names))
    return info


def mac_entitlements(program, arch):
    # Without --xml codesign writes a list for people, not a property list.
    data = subprocess.check_output(["codesign", "-d", "--arch", arch, "--entitlements", "-", "--xml", program])
    return plistlib.loads(data) if data else {}


def sign_mac_worker(program):
    """With the hardened runtime and no entitlements the worker cannot run machine code of its own.

    Not for the rest of the app: without an identity it would refuse our libraries.
    Nothing may sign the worker again later, because our library knows its exact bytes.
    """
    subprocess.run(["codesign", "--force", "--sign", "-", "--options", "runtime", program], check=True)


def check_mac_signature(name, shown, entitlements):
    """`shown` is the text of codesign -dv."""
    flags = re.search(r"^CodeDirectory .* flags=0x[0-9a-f]+\((.+?)\)", shown, re.MULTILINE)
    if "Signature=adhoc" not in shown.splitlines() or not flags:
        refuse(f"{name}: expected an ad hoc signature")
    if name == WORKER and ("runtime" not in flags[1].split(",") or entitlements):
        refuse(f"{name}: expected the hardened runtime without entitlements")


def check_macos_media(app):
    info = check_macos(app)
    contents = app / "Contents"
    if info["LSMinimumSystemVersion"] not in ("14.0", "14.0.0") or not info.get("NSMicrophoneUsageDescription"):
        refuse("expected macOS 14.0 and a microphone usage description")
    if os.readlink(contents / "MacOS/data") != "../Resources":
        refuse("the Mac voice engine must find the bundled noise model")
    check_noise(contents / "MacOS/data/noise", ROOT / "target/libs/noise/noise")
    runner = contents / "MacOS/Lalia"
    for path in desktop_notices.programs(app):
        subprocess.run(["codesign", "--verify", "--strict", "--all-architectures", path], check=True)
        for arch in ("arm64", "x86_64"):
            signed = subprocess.run(["codesign", "-dv", "--arch", arch, path], check=True,
                                    stderr=subprocess.PIPE, text=True)
            check_mac_signature(path.name, signed.stderr, mac_entitlements(path, arch))
    for arch in ("arm64", "x86_64"):
        entitlements = mac_entitlements(runner, arch)
        if entitlements != {"com.apple.security.device.audio-input": True}:
            refuse(f"unexpected Mac trial entitlements: {entitlements}")
    subprocess.run([sys.executable, "-B", ROOT / "app/macos/Runner/embed-player.py", "--verify", app], check=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


WORKER = "lalia-highlight-worker"
MAC_TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin"]
BUILD_SYSTEM = {"linux": "linux", "darwin": "macos", "win32": "windows"}


def check_pins(library, pin):
    """Require the installed launcher and reject stale builds with test code or package pins."""
    contents = library.read_bytes()
    if pin.encode("ascii") not in contents:
        refuse(f"{library} has no pin for this worker")
    if b"inspection only for this component" in contents or b"Install cleanup:" in contents:
        refuse(f"{library} includes extension trial code")
    if b"LALIA-UPDATE-TRIAL" in contents:
        refuse(f"{library} contains a disposable update trial key")
    fixtures = {"picnic": "9d76a10133db30787f12101c2390dec4318d505542cdc2ab2350bbcfdec8cf67",
                "picnic-only": "1eff02c58ce2dd760425f010b3d189ff8f34801f259297c9f69d49c4e633fb0d"}
    for header, body in [("friends", "friends"), ("list", "reducing-list"), ("reducing-list", "reducing-list")]:
        signed = (ROOT / f"backend/release/vectors/{header}.txt").read_bytes()
        component = (ROOT / f"experiments/highlights/{body}.wat").read_bytes()
        fixtures[header] = hashlib.sha256(signed + component).hexdigest()
    for header, fixture in fixtures.items():
        if fixture.encode("ascii") in contents or bytes.fromhex(fixture) in contents:
            refuse(f"{library} contains a stale package pin for {header}")


def worker_pair(target, system, pin, *, save=False, stage=None):
    """The cache must restore the exact libraries built with this worker."""
    mac = system == "macos"
    folder = target / "release"
    worker = folder / (WORKER + ".exe" if system == "windows" else WORKER)
    if mac:
        libraries = [target / t / "release/liblalia_api.dylib" for t in MAC_TARGETS]
    elif system == "linux":
        libraries = [(stage / "lib" if stage else folder) / "liblalia_api.so"]
    else:
        libraries = [(stage or folder) / "lalia_api.dll"]
    if digest(worker) != pin:
        refuse("the worker differs from its build digest")
    manifest = folder / (WORKER + ".sha256")
    text = "\n".join([pin, *map(digest, libraries)]) + "\n"
    if not save and manifest.read_text("ascii") != text:
        refuse("the worker and library are from different builds")
    for library in libraries:
        check_pins(library, pin)
    if save:
        manifest.write_text(text, "ascii")
    if mac and stage:
        embedded = stage / "Contents/Frameworks/liblalia_api.dylib"
        signed = digest(embedded)
        if (folder / (WORKER + ".embedded")).read_text("ascii") != f"{pin}\n{signed}\n":
            refuse("the signed library differs from the one embedded with this worker")
        check_pins(embedded, pin)


def build_worker(cached):
    """Finish the executable before giving its digest to the Rust library build."""
    system = BUILD_SYSTEM.get(sys.platform)
    if not system:
        refuse("build the worker on the system that will pack it")
    mac = system == "macos"
    binary = TARGET / "release" / (WORKER + ".exe" if system == "windows" else WORKER)
    pin = binary.with_suffix(".sha256")
    if not cached:
        command = ["cargo", "build", "--release", "--locked", "--manifest-path",
                   ROOT / "experiments/highlights/Cargo.toml", "--target-dir", TARGET,
                   "--bin", WORKER, "--features", "installed"]
        targets = MAC_TARGETS if mac else []
        for target in targets:
            command.extend(["--target", target])
        if system == "windows":
            # Append to .cargo/config.toml for this target only. Host build
            # scripts and proc macros must keep their usual runtime.
            msvc = "x86_64-pc-windows-msvc"
            command.extend(["--target", msvc, "--config",
                            f'target.{msvc}.rustflags=["-C", "target-feature=+crt-static"]'])
        subprocess.run(command, check=True)
        if mac or system == "windows":
            binary.parent.mkdir(parents=True, exist_ok=True)
        if system == "windows":
            binary.unlink(missing_ok=True)  # An earlier Cargo build may have hard-linked it.
            shutil.copyfile(TARGET / msvc / "release" / binary.name, binary)
        elif mac:
            subprocess.run(["lipo", "-create", "-output", binary,
                            *(TARGET / t / "release" / WORKER for t in targets)], check=True)
            sign_mac_worker(binary)
        expected = digest(binary)
    else:
        expected = pin.read_text("ascii").splitlines()[0]
        worker_pair(TARGET, system, expected)
    if mac:
        binary.with_suffix(".embedded").unlink(missing_ok=True)
        subprocess.run(["codesign", "--verify", "--strict", binary], check=True)
    setting = f"LALIA_BUILD_WORKER_SHA256={expected}"
    print(setting)
    if path := os.environ.get("GITHUB_ENV"):
        with open(path, "a", encoding="utf-8") as env:
            print(setting, file=env)


def check_worker(app, system, pin):
    """Check both the stage and the extracted copy, without starting either."""
    worker = app / {"linux": WORKER, "windows": WORKER + ".exe", "macos": "Contents/Helpers/" + WORKER}[system]
    if (not worker.is_file() or worker.is_symlink() or worker.parent.is_symlink()
            or worker.stat().st_nlink != 1 or not 0 < worker.stat().st_size <= 128 << 20
            or digest(worker) != pin):
        refuse("missing, linked or changed extension worker")
    if system != "windows" and not os.access(worker, os.X_OK):
        refuse("extension worker lost its executable bit")
    if system == "windows":
        # The worker runs alone in its protected folder, without the app's DLLs.
        for name, _ in imports(worker, x64=True):
            if not WINDOWS.fullmatch(name):
                refuse(f"the extension worker needs a non-system DLL: {name}")
    if list(app.rglob(worker.name)) != [worker]:
        refuse("extra copy of the extension worker")


def check_fonts(app):
    """The same font files as in the source, and no private ones."""
    folder, = [p for p in app.rglob("flutter_assets") if p.is_dir()]
    if (folder / "typefaces.pack").exists() or (folder / "private-fonts").exists():
        refuse("private fonts")
    sums = {path.name: digest(path) for path in (ROOT / "app/fonts").glob("*.ttf")}
    icons, name = (ROOT / "app/fonts/MaterialIcons.sha256").read_text().split()
    sums[name] = icons
    found = {path.name: digest(path) for path in folder.rglob("*") if path.suffix in (".ttf", ".otf")}
    if found != sums:
        refuse(f"other fonts than in the source: {sorted(found.items() ^ sums.items())}")


def check_hooks(app, tools):
    library, = [p for p in app.rglob("*lalia_api.*") if p.suffix in (".so", ".dll", ".dylib")]
    programs = [p for p in tools.iterdir() if p.is_file()]
    if (helper := app / "lalia-share.exe").is_file():
        programs.append(helper)
    programs.extend(app.rglob(WORKER + "*"))
    if found := hook_check.marked([library, *programs]):
        refuse(f"built with the feature test-support: {', '.join(found)}")


def linux_start(version, startup):
    """Keep the names in the script itself: a separate list could go missing too."""
    paths = [p.relative_to(version).as_posix() for p in linux_libraries(version)]
    for path in paths:
        if not re.fullmatch(r"lib/[\w.+/-]+", path, re.ASCII):
            refuse(f"unexpected library path: {path}")
    script = (ROOT / "tool/start/linux.sh").read_text()
    if script.count("@LIBRARIES@") != 1 or script.count("@STARTUP@") != 1:
        refuse("no single place for the library list in start.sh")
    return script.replace("@LIBRARIES@", " ".join(paths)).replace("@STARTUP@", " ".join(startup))


def add_start(app, version, startup):
    """`lalia` in APP starts the finished VERSION, see doc/design/releases.md."""
    (version / "lalia").rename(version / "lalia-app")
    (version / "start.sh").write_text(linux_start(version, startup))
    # Whoever unpacks a download wants it.
    version.with_name(version.name + ".chosen").touch()
    subprocess.run(["cc", "-static", "-Os", "-s", "-Wall", "-Wextra", "-Werror", "-o", app / "lalia",
                    ROOT / "tool/start/linux.c"], check=True)


def check_capture(messages):
    """Check the features of the actual library that Cargo built or reused."""
    video = [item["features"] for item in messages if item["reason"] == "compiler-artifact"
             and item["target"]["name"] == "moq_video"]
    if len(video) != 1 or "capture" not in video[0] or "lalia-test" in video[0]:
        refuse(f"unexpected moq-video features for lalia-share: {video}")
    print("lalia-share: moq-video features:", ", ".join(video[0]))


def add_windows_share(app):
    """A separate build keeps capture out of the Rust library loaded at startup."""
    built = subprocess.check_output(["cargo", "build", "--release", "--locked", "-p", "lalia-screen",
                                     "--bin", "lalia-share", "--features", "capture,drawn",
                                     "--message-format=json-render-diagnostics"], cwd=ROOT)
    check_capture(map(json.loads, built.splitlines()))
    shutil.copy(TARGET / "release/lalia-share.exe", app / "lalia-share.exe")


def check_windows_start(app, number):
    """The outer program needs no installed runtime, even on Windows N."""
    starter = app / "lalia.exe"
    for name, _ in imports(starter, x64=True):
        if not WINDOWS.fullmatch(name):
            refuse(f"the Windows starter needs a non-system DLL: {name}")
    _, number_at, offset, directories = pe_tables(starter)
    if number_at(directories - 112 + 68, 2) != 2:
        refuse("the Windows starter must not open a console")
    resources = offset(number_at(directories + 16))
    count = number_at(resources + 12, 2) + number_at(resources + 14, 2)
    kinds = {number_at(resources + 16 + 8 * i) for i in range(count)}
    if not {3, 14, 16} <= kinds:  # RT_ICON, RT_GROUP_ICON, RT_VERSION
        refuse("the Windows starter needs the runner's icon and version")
    folder = app / "versions"
    if (not (folder / number / "lalia.exe").is_file() or
            not (folder / number / "lalia-release-number").is_file() or
            (folder / number / "lalia-release-number").read_bytes() != f"{number}\n".encode() or
            {p.name for p in folder.iterdir()} != {number, f"{number}.chosen"} or
            (folder / f"{number}.chosen").read_bytes()):
        refuse("expected the chosen Windows version alone")


def add_windows_start(app, version):
    # Reuse the runner's compiled Runner.rc: exactly its icon and version.
    resource, = (ROOT / "app/build/windows/x64/runner").rglob("Release/Runner.res")
    msvc = "x86_64-pc-windows-msvc"
    subprocess.run(["cargo", "rustc", "--locked", "--release", "--target", msvc,
                    "--config", f'target.{msvc}.rustflags=["-C", "target-feature=+crt-static"]',
                    "-p", "lalia-start", "--bin", "lalia-start", "--", "-C", f"link-arg={resource}"],
                   cwd=ROOT, check=True)
    shutil.copyfile(TARGET / msvc / "release/lalia-start.exe", app / "lalia.exe")
    (version / "lalia-release-number").write_bytes(f"{version.name}\n".encode())
    version.with_suffix(".chosen").touch()
    check_windows_start(app, version.name)


def archive_windows(app, archive):
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as target:
        for path in sorted(app.rglob("*")):
            if path.is_symlink():
                refuse("a Windows download cannot contain a link")
            if path.is_file():
                target.write(path, path.relative_to(app.parent).as_posix())


def anyone(entry):
    """The same owner and rights on every machine, whatever its umask is."""
    mode = 0o755 if entry.isdir() or entry.mode & 0o111 else 0o644
    return entry.replace(uid=0, gid=0, uname="", gname="", mode=mode, deep=False)


def archive_linux(app, archive):
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(app, "lalia", filter=anyone)


def write_sum(archive):
    line = f"{digest(archive)}  {archive.name}\n"
    archive.with_name(archive.name + ".sha256").write_text(line, newline="\n")
    print(line, end="")


def pack(edition, out, sdk=ROOT / "target/libs/player"):
    if os.environ.get("LALIA_RELEASE"):
        forwarder_ids((ROOT / "backend/node/src/voice/forward/operators.txt").read_text("ascii"))
    system = "windows" if desktop_notices.windows_has_voice(edition) else edition
    if edition == "macos-media":
        system = "macos"
        if os.environ.get("LALIA_FONT_PACK"):
            refuse("the Mac build must have only the public fonts")
    build, check, suffix = {
        "linux": ("app/build/linux/x64/release/bundle", check_linux, ".tar.gz"),
        "windows": ("app/build/windows/x64/runner/Release", check_windows, ".zip"),
        "macos": ("app/build/macos/Build/Products/Release/Lalia.app", check_macos, ".zip"),
    }[system]
    tools = out / "tools"
    tools.mkdir(parents=True)
    stage = out / "stage"
    app = stage / {"macos": "Lalia.app", "windows": "Lalia", "linux": "lalia"}[system]
    # Several versions stand beside each other. A build for developers is 0.
    number = os.environ.get("LALIA_RELEASE", "0").split()[0]
    inner = app / "versions" / number if system != "macos" else app
    # macOS bundles are full of links. Copy them as links.
    shutil.copytree(ROOT / build, inner, symlinks=True,
                    ignore=windows_build_files if system == "windows" else None)
    check_fonts(app)
    if system == "macos":
        if number != "0":
            starter = app / "Contents/Helpers/lalia-mac-start"
            if (not starter.is_file() or starter.is_symlink() or not os.access(starter, os.X_OK)
                    or (app / "Contents/Resources/lalia-release-number").read_text() != number + "\n"
                    or number != app_version((ROOT / "app/pubspec.yaml").read_text("utf-8"))[1]):
                refuse("missing macOS starter or wrong release number")
        subprocess.run(["lipo", "-create", "-output", tools / "lalia-profile", *(
            TARGET / f"{arch}-apple-darwin/release/lalia-profile" for arch in ("aarch64", "x86_64"))], check=True)
    else:
        name = "lalia-profile" + (".exe" if system == "windows" else "")
        shutil.copy(TARGET / "release" / name, tools / name)
    if system == "windows":
        add_windows_share(inner)
        shutil.copy(TARGET / "release" / (WORKER + ".exe"), inner)
        check_diagnostics(system, windows_exports(inner / "lalia_api.dll"))
    elif system == "linux":
        shutil.copy(TARGET / "release" / WORKER, inner)
    pin = os.environ.get("LALIA_BUILD_WORKER_SHA256")
    worker_pair(TARGET, system, pin, stage=inner)
    check_worker(inner, system, pin)
    player = stage_player(inner, sdk) if edition == "windows-films" else {}
    check_hooks(inner, tools)
    if edition == "macos-media":
        check = check_macos_media
    startup = check(inner, player) if system == "windows" else check(inner)
    if system == "windows":
        subprocess.run([sys.executable, "-B", ROOT / "tool/share-check.py", inner], check=True)
        add_windows_start(app, inner)
    if system == "linux":
        add_start(app, inner, startup)
    shutil.copy(ROOT / f"tool/start/{system}.txt", (stage if system == "macos" else app) / "READ ME.txt")
    beside = stage if system == "macos" else inner
    shutil.copy(ROOT / "LICENSE", beside / "LICENSE.txt")
    shutil.copy(desktop_notices.rust_notices() / "COPYRIGHT-library.html", beside / "RUST-LIBRARY.html")
    notices = desktop_notices.third_party(edition, app, player=player, sdk=sdk)
    (beside / "THIRD-PARTY.txt").write_text("".join(notices), "utf-8")
    (beside / "SOURCES.txt").write_text(
        "".join(f"{part}: {address}\n" for part, address in desktop_notices.sources(edition)), "utf-8")
    archive = out / f"lalia-{edition}{suffix}"
    if system == "linux":
        archive_linux(app, archive)
    elif system == "macos":
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", stage, archive], check=True)
    else:
        archive_windows(app, archive)
    shutil.rmtree(stage)
    write_sum(archive)
    with tempfile.TemporaryDirectory() as folder:
        unpacked = Path(folder) / "unpacked"
        unpack(out, unpacked)
        extracted = unpacked / inner.relative_to(stage)
        worker_pair(TARGET, system, pin, stage=extracted)
        check_worker(extracted, system, pin)
        if system == "windows":
            check_windows_start(unpacked / "Lalia", number)
            subprocess.run(["cargo", "test", "--locked", "--release", "-p", "lalia-start",
                            "--bin", "lalia-start"], cwd=ROOT, check=True)
            subprocess.run(["cargo", "test", "--locked", "--release", "-p", "lalia-release",
                            "--lib", "windows_marks_and_receipt"], cwd=ROOT, check=True)
            subprocess.run([sys.executable, "-B", ROOT / "tool/start/windows-test.py",
                            unpacked / "Lalia/lalia.exe"], check=True)
            moved = unpacked / "Lalia/app"
            extracted.rename(moved)
            check_worker(moved, system, pin)
            moved.rename(extracted)
            check_windows_voice(extracted, ROOT / "target/libs/noise/noise", edition)
        if edition == "windows-films":
            check_player(extracted, player)
            check_windows(extracted, player)
            subprocess.run([sys.executable, "-B", ROOT / "tool/windows-player.py", extracted], check=True)
        elif edition == "macos-media":
            import player_checks
            check_fonts(unpacked / "Lalia.app")
            check_macos_media(unpacked / "Lalia.app")
            player_checks.mac(unpacked / "Lalia.app", PLAYER, sdk=sdk, archive=tools / "player-checks.tar")
        desktop_notices.check(edition, unpacked, player=player, sdk=sdk)


def unpack(folder, out):
    sums, = folder.glob("*.sha256")
    wanted, name = sums.read_text().split()
    archive = folder / name
    if digest(archive) != wanted:
        refuse(f"{name} differs from its SHA-256")
    out.mkdir()
    if name.endswith(".tar.gz"):
        with tarfile.open(archive) as tar:
            tar.extractall(out, filter="data")
    elif sys.platform == "darwin":
        subprocess.run(["ditto", "-x", "-k", archive, out], check=True)
    else:
        with zipfile.ZipFile(archive) as source:
            source.extractall(out)


if __name__ == "__main__":
    if release := os.environ.get("LALIA_RELEASE"):
        app_version((ROOT / "app/pubspec.yaml").read_text("utf-8"), release.split()[:2])
    match sys.argv[1:]:
        case ["--build-worker" | "--cached-worker" as mode]:
            build_worker(mode == "--cached-worker")
        case ["--pair-worker"]:
            worker_pair(TARGET, BUILD_SYSTEM[sys.platform],
                        os.environ["LALIA_BUILD_WORKER_SHA256"], save=True)
        case ["--unpack", folder, out]:
            unpack(Path(folder), Path(out))
        case ["windows-films", out, sdk]:
            pack("windows-films", Path(out).resolve(), Path(sdk).resolve())
        case [system, out] if system in ("linux", "windows", "macos", "macos-media") or desktop_notices.windows_has_voice(system):
            pack(system, Path(out).resolve())
        case _:
            sys.exit(__doc__)
