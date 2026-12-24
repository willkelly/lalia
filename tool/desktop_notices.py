"""The licenses that come with the desktop apps, for tool/desktop-pack.py.

Three places together name every part: THIRD-PARTY.txt from here, the notices
of the Rust project for its standard library, and the list that Flutter puts
into the app for its engine and every Dart package.
"""
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SOURCE = "https://github.com/willkelly/lalia"
EXTRA = ROOT / "tool/notice-supplements"
FLUTTER = "Its license is in the app: Settings, Licenses and source."
# Every program and library of the archives, and where its licenses are.
PARTS = {
    r"(lib)?lalia_api\.(so|dll|dylib)": "Lalia, with the Rust libraries below.",
    r"lalia-app|lalia\.exe|Lalia|(lib)?app\.so|App": "Lalia, with Dart packages. Their licenses are in the app too.",
    r"libflutter_linux_gtk\.so|flutter_windows\.dll|FlutterMacOS": f"The Flutter engine. {FLUTTER}",
    r"(lib)?(url_launcher|file_selector)_\w+?(_plugin\.(so|dll))?": f"A package of the Flutter project. {FLUTTER}",
    r"lalia": "The start of Lalia, tool/start/linux.c in the source, with the GNU C library. Its license is below.",
    r"(msvcp140|vcruntime140|concrt140)\w*\.dll": "The Microsoft Visual C++ runtime, (c) Microsoft Corporation. "
                                                   "Microsoft allows passing these files on with a program.",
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


def parts(app):
    """What each program and library in the app is."""
    for path in programs(app):
        about = [text for name, text in PARTS.items() if re.fullmatch(name, path.name)]
        if len(about) != 1:
            refuse(f"{path.name} is in the app, but not in PARTS of tool/desktop_notices.py")
        yield f"{path.relative_to(app).as_posix()}\n    {about[0]}\n"


def crates(system):
    """Every Rust crate inside the library of this system."""
    targets = {"linux": ["x86_64-unknown-linux-gnu"], "windows": ["x86_64-pc-windows-msvc"],
               "macos": ["aarch64-apple-darwin", "x86_64-apple-darwin"]}[system]
    found = {}
    for target in targets:
        about = json.loads(output("cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", target,
                                  "--manifest-path", ROOT / "backend/api/Cargo.toml",
                                  "--no-default-features", "--features", "bundled-sqlite"))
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
    return [package for _, package in sorted(found.items()) if package["source"]]


def texts_of(package):
    """The license files of a crate, from the crate itself or added by us."""
    texts = [p for p in sorted(Path(package["manifest_path"]).parent.iterdir()) if p.is_file()
             and re.match(r"(?i)(licen[cs]e|copying|copyright|notice|unlicense)", p.name)]
    return [*texts, *EXTRA.glob(f"cargo/{package['name']}-{package['version']}.txt")]


def apache(package):
    """Its text is the same for everybody. MIT and others ask for a line that only the package can name."""
    return "Apache-2.0" in re.split(r" OR |/", package["license"] or "")


def unlicensed(packages):
    return [f"{EXTRA.relative_to(ROOT).as_posix()}/cargo/{p['name']}-{p['version']}.txt"
            for p in packages if not texts_of(p) and not apache(p)]


def section(title, *lines):
    return f"\n{'=' * 70}\n{title}\n" + "".join(f"{line}\n" for line in lines)


def text_of(path):
    return f"\n--- {path.name}\n{path.read_text('utf-8', 'replace').strip()}\n"


def rust_notices():
    return Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust"


def third_party(system, app):
    commit = os.environ.get("GITHUB_SHA")
    yield f"The source code of Lalia: {SOURCE}{f'/tree/{commit}' if commit else ''}\n\nThe programs and libraries here:\n\n"
    yield from parts(app)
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
            yield f"By: {', '.join(package['authors']) or 'the authors named at the source'}. The Apache License is at the end.\n"
    if system == "linux":
        yield section("GNU C library", "License: LGPL-2.1-or-later", "Source: https://sourceware.org/glibc/")
        yield text_of(Path("/usr/share/doc/libc6-dev/copyright"))
        yield text_of(Path("/usr/share/common-licenses/LGPL-2.1"))
    if general:
        yield section("Apache License") + text_of(rust_notices() / "licenses/Apache-2.0.txt")
