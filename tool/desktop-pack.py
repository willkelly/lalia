#!/usr/bin/env python3
"""Pack a finished desktop app for download, or unpack one to test it.

    python3 tool/desktop-pack.py linux|windows|macos OUT
    python3 tool/desktop-pack.py --unpack FOLDER OUT

OUT gets the archive, its .sha256 and, in OUT/tools, lalia-profile.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
# What a Linux desktop with GTK 3 has. Everything else must be in the bundle.
SYSTEM = re.compile(r"(ld-linux-x86-64|lib(c|m|dl|pthread|rt|gcc_s|stdc\+\+|gtk-3|gdk-3|gdk_pixbuf-2\.0"
                    r"|glib-2\.0|gobject-2\.0|gio-2\.0|gmodule-2\.0|cairo|cairo-gobject|pango-1\.0"
                    r"|pangocairo-1\.0|harfbuzz|atk-1\.0|epoxy|fontconfig))\.so[.0-9]*")
GLIBC = (2, 35)
# Part of every Windows 10 and 11.
WINDOWS = re.compile(r"(api-ms-win-.*|kernel32|kernelbase|ntdll|user32|gdi32|shell32|ole32|oleaut32"
                     r"|advapi32|ws2_32|iphlpapi|crypt32|bcrypt|bcryptprimitives|dwmapi|dwrite|d3d9|d3d11"
                     r"|d3d12|dxgi|dxva2|d3dcompiler_47|imm32|psapi|rpcrt4|secur32|setupapi|shlwapi|winmm|version"
                     r"|uiautomationcore|propsys|powrprof|userenv|ncrypt|comctl32|dbghelp|oleacc"
                     r"|uxtheme|usp10|opengl32|combase|ktmw32)\.dll", re.I)


def refuse(reason):
    raise SystemExit(f"FAILED: {reason}")


def output(*command):
    # readelf warns thousands of times about debug details that it does not know.
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        refuse(done.stderr)
    return done.stdout


def check_linux(app):
    libraries = [path for path in app.rglob("*.so*") if path.is_file()]
    shipped = {path.name for path in libraries}
    if "liblalia_api.so" not in shipped:
        refuse("the Rust library is missing")
    newest, missing = (0,), []
    for path in [app / "lalia", *libraries]:
        about = output("readelf", "--wide", "--dynamic", "--version-info", path)
        needed = re.findall(r"\(NEEDED\).*\[(.+)\]", about)
        missing += [f"{path.name}: {n}" for n in needed if n not in shipped and not SYSTEM.fullmatch(n)]
        for version in re.findall(r"\bGLIBC_([0-9.]+)", about):
            newest = max(newest, tuple(map(int, version.split("."))))
    if missing:
        refuse("libraries that are neither in the app nor in the system: " + ", ".join(missing))
    print("Needs glibc", ".".join(map(str, newest)))
    if newest > GLIBC:
        refuse("that is newer than promised")


def imports(path):
    """The names of the libraries that a 64-bit Windows program loads."""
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
            yield data[text:data.index(b"\0", text)].decode("ascii")
            at += size


def check_windows(app):
    files = [*app.glob("*.exe"), *app.glob("*.dll")]
    shipped = {path.name.lower() for path in files}
    if "lalia_api.dll" not in shipped or "vcruntime140.dll" not in shipped:
        refuse("the Rust library or the Visual C++ runtime is missing")
    missing = [f"{path.name}: {name}" for path in files for name in imports(path)
               if name.lower() not in shipped and not WINDOWS.fullmatch(name)]
    if missing:
        refuse("libraries that are neither in the app nor in the system: " + ", ".join(missing))


def check_macos(app):
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    for name in ("MacOS/Lalia", "Frameworks/liblalia_api.dylib"):
        if set(output("lipo", "-archs", app / "Contents" / name).split()) != {"arm64", "x86_64"}:
            refuse(f"{name} is not for both processors")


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


def notices(system):
    """The licenses of every Rust crate inside the library of this system."""
    targets = {"linux": ["x86_64-unknown-linux-gnu"], "windows": ["x86_64-pc-windows-msvc"],
               "macos": ["aarch64-apple-darwin", "x86_64-apple-darwin"]}[system]
    found = {}
    for target in targets:
        about = json.loads(output("cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", target,
                                  "--manifest-path", ROOT / "backend/api/Cargo.toml",
                                  "--no-default-features", "--features", "bundled-sqlite"))
        packages = {p["id"]: p for p in about["packages"]}
        nodes = {n["id"]: n for n in about["resolve"]["nodes"]}
        todo = [about["resolve"]["root"]]
        while todo:
            package = packages[todo.pop()]
            if (package["name"], package["version"]) in found:
                continue
            found[package["name"], package["version"]] = package
            # Tools for the build and the tests are not inside the library.
            todo += [d["pkg"] for d in nodes[package["id"]]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    yield "The Rust libraries inside Lalia and their licenses. The other parts are listed in the app.\n"
    for (name, version), package in sorted(found.items()):
        if package["source"] is None:
            continue
        yield (f"\n{'=' * 70}\n{name} {version}\nLicense: {package['license'] or package['license_file']}\n"
               f"Source: {package['repository'] or 'https://crates.io/crates/' + name}\n")
        home = Path(package["manifest_path"]).parent
        texts = [p for p in sorted(home.iterdir()) if p.is_file()
                 and re.match(r"(?i)(licen[cs]e|copying|copyright|notice|unlicense)", p.name)]
        extra = ROOT / f"tool/notice-supplements/cargo/{name}-{version}.txt"
        if extra.exists():
            texts.append(extra)
        if not texts:
            if not package["license"]:
                refuse(f"{name} {version} names no license")
            yield f"By: {', '.join(package['authors']) or 'the authors named at the source'}. It comes without a text.\n"
        for text in texts:
            yield f"\n--- {text.name}\n{text.read_text('utf-8', 'replace').strip()}\n"


def check_hooks(app):
    """No library with the hooks for our tests: one of them ends the process."""
    mark = re.search(r'TEST_SUPPORT: &str = "(.+)"', (ROOT / "backend/core/src/lib.rs").read_text())[1]
    library, = [p for p in app.rglob("*lalia_api.*") if p.suffix in (".so", ".dll", ".dylib")]
    if mark.encode() in library.read_bytes():
        refuse(f"{library.name} was built with the feature test-support")


def add_start(app):
    """`lalia` looks what the system has, and then becomes `lalia-app`."""
    (app / "lalia").rename(app / "lalia-app")
    subprocess.run(["cc", "-static", "-Os", "-s", "-Wall", "-Werror", "-o", app / "lalia", ROOT / "tool/start/linux.c"],
                   check=True)
    shutil.copy(ROOT / "tool/start/linux.sh", app / "lib/start.sh")


def archive_linux(app, archive):
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(app, "lalia", filter=lambda m: m.replace(uid=0, gid=0, uname="", gname="", deep=False))


def write_sum(archive):
    line = f"{digest(archive)}  {archive.name}\n"
    archive.with_name(archive.name + ".sha256").write_text(line, newline="\n")
    print(line, end="")


def pack(system, out):
    build, check, suffix = {
        "linux": ("app/build/linux/x64/release/bundle", check_linux, ".tar.gz"),
        "windows": ("app/build/windows/x64/runner/Release", check_windows, ".zip"),
        "macos": ("app/build/macos/Build/Products/Release/Lalia.app", check_macos, ".zip"),
    }[system]
    tools = out / "tools"
    tools.mkdir(parents=True)
    stage = out / "stage"
    app = stage / ("Lalia.app" if system == "macos" else "lalia")
    # macOS bundles are full of links. Copy them as links.
    shutil.copytree(ROOT / build, app, symlinks=True)
    check_fonts(app)
    check_hooks(app)
    check(app)
    if system == "linux":
        add_start(app)
    beside = stage if system == "macos" else app
    shutil.copy(ROOT / f"tool/start/{system}.txt", beside / "READ ME.txt")
    shutil.copy(ROOT / "LICENSE", beside / "LICENSE.txt")
    (beside / "THIRD-PARTY.txt").write_text("".join(notices(system)), "utf-8")
    archive = out / f"lalia-{system}{suffix}"
    if system == "linux":
        archive_linux(app, archive)
    elif system == "macos":
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", stage, archive], check=True)
        subprocess.run(["lipo", "-create", "-output", tools / "lalia-profile", *(
            TARGET / f"{arch}-apple-darwin/release/lalia-profile" for arch in ("aarch64", "x86_64"))], check=True)
    else:
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as target:
            for path in sorted(p for p in stage.rglob("*") if p.is_file()):
                target.write(path, path.relative_to(stage).as_posix())
    if system != "macos":
        name = "lalia-profile" + (".exe" if system == "windows" else "")
        shutil.copy(TARGET / "release" / name, tools / name)
    shutil.rmtree(stage)
    write_sum(archive)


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
        case [system, out] if system in ("linux", "windows", "macos"):
            pack(system, Path(out).resolve())
        case _:
            sys.exit(__doc__)
