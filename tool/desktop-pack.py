#!/usr/bin/env python3
"""Pack a finished desktop app for download, or unpack one to test it.

    python3 tool/desktop-pack.py linux|windows|windows-voice|macos|macos-media OUT
    python3 tool/desktop-pack.py --unpack FOLDER OUT

OUT gets the archive, its .sha256 and, in OUT/tools, lalia-profile.
"""
import hashlib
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
# What a Linux desktop with GTK 3 and sound has. Everything else must be in the bundle.
SYSTEM = re.compile(r"(ld-linux-x86-64|lib(c|m|dl|pthread|rt|gcc_s|stdc\+\+|gtk-3|gdk-3|gdk_pixbuf-2\.0"
                    r"|glib-2\.0|gobject-2\.0|gio-2\.0|gmodule-2\.0|cairo|cairo-gobject|pango-1\.0"
                    r"|pangocairo-1\.0|harfbuzz|atk-1\.0|epoxy|fontconfig|wayland-client"
                    r"|pulse|z|mvec))\.so[.0-9]*")
# The app itself must start without PipeWire.
SHARING = re.compile(r"libpipewire-0\.3\.so\.0")
# Names that our files show to every library in the process. Any others, as of a
# C library inside them, would take the place of the same names of the system.
SHOWN = re.compile(r"_Z(T[ISV])?N?K?St\w+|main|_end|_edata|__bss_start|_kDart\w+|url_launcher_\w+"
                   r"|frb_\w+|free_zero_copy_buffer_\w+|store_dart_post_cobject"
                   # Flutter's engine, with the memory functions of C++.
                   r"|fl_\w+|InternalFlutter\w+|_Z(n[wa]|d[la])\w+|__(start|stop)___lcxx_override"
                   # GStreamer comes with the app, for the player and voice.
                   r"|_?gst_\w+|GST_\w+"
                   # What the runner takes from the Rust library, by these names.
                   r"|lalia_take_(film|voice|app_sound)")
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


def number(text):
    return tuple(map(int, text.split(".")))


def refuse(reason):
    raise SystemExit(f"FAILED: {reason}")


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
    libraries = linux_libraries(app)
    shipped = {path.name for path in libraries}
    if "liblalia_api.so" not in shipped:
        refuse("the Rust library is missing")
    if not (share := app / "lalia-share").is_file():
        refuse("lalia-share is missing, the program that shares a screen")
    newest, missing = (0,), []
    needs = {}
    for path in [app / "lalia", share, *libraries]:
        about = output("readelf", "--wide", "--dynamic", "--version-info", path)
        needed = re.findall(r"\(NEEDED\).*\[(.+)\]", about)
        if path.name in needs:
            refuse(f"ambiguous library name: {path.name}")
        needs[path.name] = needed
        missing += [f"{path.name}: {n}" for n in needed if n not in shipped and not SYSTEM.fullmatch(n)
                    and not (path == share and SHARING.fullmatch(n))]
        for version in re.findall(r"\bGLIBC_([0-9.]+)", about):
            newest = max(newest, tuple(map(int, version.split("."))))
        table = output("readelf", "--wide", "--dyn-syms", path)
        names = re.findall(r"(?m)^ *\d+: .* (?:GLOBAL|WEAK|UNIQUE) +\w+ +(?!UND)\w+ +([^@\s]+)", table)
        # lalia-share shows none, and only uses those of others.
        if not names and (path != share or not re.search(r"(?m)^ *\d+: .* UND +\w", table)):
            refuse(f"no names found in {path.name}, so readelf writes them in another form now")
        if foreign := sorted({name for name in names if not SHOWN.fullmatch(name)}):
            refuse(f"{path.name} shows names to the system's libraries: {', '.join(foreign[:20])}\n"
                   "Hide them in the build (--exclude-libs for a static C library), or add them to SHOWN if they "
                   "are ours and meant for others")
    if missing:
        refuse("libraries that are neither in the app nor in the system: " + ", ".join(missing))
    print("Needs glibc", ".".join(map(str, newest)))
    if newest > GLIBC:
        refuse("that is newer than promised")
    return startup_libraries(needs)


def imports(path):
    """The names of the libraries that a 64-bit Windows program loads, and whether only at their first use."""
    data = path.read_bytes()

    def number(at, size=4):
        return int.from_bytes(data[at:at + size], "little")
    header = number(0x3C)
    if data[header:header + 4] != b"PE\0\0" or number(header + 24, 2) != 0x20B:
        refuse(f"{path.name} is not a 64-bit Windows program")
    first = header + 24 + number(header + 20, 2)
    sections = [first + 40 * i for i in range(number(header + 6, 2))]

    def offset(address):
        for at in sections:
            if number(at + 12) <= address < number(at + 12) + max(number(at + 8), number(at + 16)):
                return address - number(at + 12) + number(at + 20)
        refuse(f"{path.name} has a broken import table")
    # The ordinary imports have 20 bytes each and the name at 12, the
    # delayed ones have 32 and the name at 4.
    for directory, size, name in ((1, 20, 12), (13, 32, 4)):
        table = number(header + 24 + 112 + 8 * directory)
        at = offset(table) if table else None
        while at is not None and number(at + name):
            text = offset(number(at + name))
            yield data[text:data.index(b"\0", text)].decode("ascii").lower(), directory == 13
            at += size


def check_windows(app):
    files = [path for path in app.rglob("*") if path.suffix.lower() in (".exe", ".dll")]
    # Windows looks beside the program, not in the folders below it.
    shipped = {path.name.lower() for path in files if path.parent == app and path.suffix.lower() == ".dll"}
    if "lalia_api.dll" not in shipped or "vcruntime140.dll" not in shipped:
        refuse("the Rust library or the Visual C++ runtime is missing")
    if not (app / "lalia-share.exe").is_file():
        refuse("lalia-share.exe is missing beside the app")
    foreign = [(path.relative_to(app).as_posix(), name, later) for path in files for name, later in imports(path)
               if name not in shipped and not WINDOWS.fullmatch(name)]
    for path, name, later in foreign:
        print(f"Not in every Windows: {path} loads {name}{' at its first use' if later else ''}")
    if missing := [f"{path}: {name}" for path, name, later in foreign if not (later and (path.lower(), name) in LATER)]:
        refuse("libraries that are neither in the app nor in every Windows: " + ", ".join(missing))


def check_windows_voice(app, model):
    """Check the unpacked runner, not just the existence of a CMake target."""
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


def check_macos(app):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    if "LSFileQuarantineEnabled" in info:
        refuse("omit LSFileQuarantineEnabled: Lalia marks its own downloads")
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    names = []
    for path in desktop_notices.programs(app):
        if set(output("lipo", "-archs", path).split()) != {"arm64", "x86_64"}:
            refuse(f"{path.name} is not for both processors")
        if oldest_macos(path) > MACOS:
            refuse(f"{path.name} needs a newer macOS than {'.'.join(map(str, MACOS))}")
        names.append(path.name)
    if missing := {"Lalia", "liblalia_api.dylib"}.difference(names):
        refuse(f"not in the app: {', '.join(missing)}")
    print("For Apple and Intel processors:", ", ".join(names))
    return info


def mac_entitlements(program, arch):
    # Without --xml codesign writes a list for people, not a property list.
    data = subprocess.check_output(["codesign", "-d", "--arch", arch, "--entitlements", "-", "--xml", program])
    return plistlib.loads(data) if data else {}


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
            if "Signature=adhoc" not in signed.stderr.splitlines():
                refuse(f"{path} ({arch}): expected an ad hoc signature")
    for arch in ("arm64", "x86_64"):
        entitlements = mac_entitlements(runner, arch)
        if entitlements != {"com.apple.security.device.audio-input": True}:
            refuse(f"unexpected Mac trial entitlements: {entitlements}")
    subprocess.run([sys.executable, "-B", ROOT / "app/macos/Runner/embed-player.py", "--verify", app], check=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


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


def add_windows_share(app):
    """A separate build keeps capture out of the Rust library loaded at startup."""
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", "lalia-screen",
                    "--bin", "lalia-share", "--features", "capture,drawn"], cwd=ROOT, check=True)
    shutil.copy(TARGET / "release/lalia-share.exe", app / "lalia-share.exe")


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


def pack(edition, out):
    system = {"windows-voice": "windows", "macos-media": "macos"}.get(edition, edition)
    if edition == "macos-media" and (os.environ.get("LALIA_RELEASE") or os.environ.get("LALIA_FONT_PACK")):
        refuse("the Mac media trial requires a public build without updates")
    build, check, suffix = {
        "linux": ("app/build/linux/x64/release/bundle", check_linux, ".tar.gz"),
        "windows": ("app/build/windows/x64/runner/Release", check_windows, ".zip"),
        "macos": ("app/build/macos/Build/Products/Release/Lalia.app", check_macos, ".zip"),
    }[system]
    tools = out / "tools"
    tools.mkdir(parents=True)
    stage = out / "stage"
    app = stage / ("Lalia.app" if system == "macos" else "lalia")
    # Several versions stand beside each other on Linux. A build for developers is 0.
    number = os.environ.get("LALIA_RELEASE", "0").split()[0]
    inner = app / "versions" / number if system == "linux" else app
    # macOS bundles are full of links. Copy them as links.
    shutil.copytree(ROOT / build, inner, symlinks=True)
    check_fonts(app)
    if system == "macos":
        subprocess.run(["lipo", "-create", "-output", tools / "lalia-profile", *(
            TARGET / f"{arch}-apple-darwin/release/lalia-profile" for arch in ("aarch64", "x86_64"))], check=True)
    else:
        name = "lalia-profile" + (".exe" if system == "windows" else "")
        shutil.copy(TARGET / "release" / name, tools / name)
    if system == "windows":
        add_windows_share(inner)
    check_hooks(app, tools)
    startup = check_macos_media(inner) if edition == "macos-media" else check(inner)
    if system == "windows":
        subprocess.run([sys.executable, "-B", ROOT / "tool/share-check.py", inner], check=True)
    if system == "linux":
        add_start(app, inner, startup)
    shutil.copy(ROOT / f"tool/start/{system}.txt", (stage if system == "macos" else app) / "READ ME.txt")
    beside = stage if system == "macos" else inner
    shutil.copy(ROOT / "LICENSE", beside / "LICENSE.txt")
    shutil.copy(desktop_notices.rust_notices() / "COPYRIGHT-library.html", beside / "RUST-LIBRARY.html")
    (beside / "THIRD-PARTY.txt").write_text("".join(desktop_notices.third_party(edition, app)), "utf-8")
    (beside / "SOURCES.txt").write_text(
        "".join(f"{part}: {address}\n" for part, address in desktop_notices.sources(edition)), "utf-8")
    archive = out / f"lalia-{edition}{suffix}"
    if system == "linux":
        archive_linux(app, archive)
    elif system == "macos":
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", stage, archive], check=True)
    else:
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as target:
            for path in sorted(p for p in stage.rglob("*") if p.is_file()):
                target.write(path, path.relative_to(stage).as_posix())
    shutil.rmtree(stage)
    write_sum(archive)
    with tempfile.TemporaryDirectory() as folder:
        unpacked = Path(folder) / "unpacked"
        unpack(out, unpacked)
        if edition == "windows-voice":
            check_windows_voice(unpacked / "lalia", ROOT / "target/libs/noise/noise")
        elif edition == "macos-media":
            check_fonts(unpacked / "Lalia.app")
            check_macos_media(unpacked / "Lalia.app")
        desktop_notices.check(edition, unpacked)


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
    match sys.argv[1:]:
        case ["--unpack", folder, out]:
            unpack(Path(folder), Path(out))
        case [system, out] if system in ("linux", "windows", "windows-voice", "macos", "macos-media"):
            pack(system, Path(out).resolve())
        case _:
            sys.exit(__doc__)
