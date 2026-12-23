"""Bind the Linux release checks to the installed drivers, runner and Flutter runtime."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys


DRIVERS = ("lalia-core", "lalia-peer")
PROGRAMS = {*DRIVERS, "lalia"}
REQUIRED = PROGRAMS | {"lib/libapp.so", "lib/libflutter_linux_gtk.so", "data/icudtl.dat"}
STAMP = "data/lalia-build.txt"
CHECKS = b"mesa-cache signed-text safe-vectors general-vectors removal-vectors history roster folder-pages network-governance network-peers network-sync reaction-courier holder-upgrade block-import named-notes sqlcipher member-relay paired upgrade ui-properties bombadil voice voice-apm voice-opus voice-pulse native-stage playback\n"


def digest(file):
    return hashlib.file_digest(file, "sha256").hexdigest()


TRIAL = b"LALIA_STORAGE_TRIAL"
CRASH_TESTS = b"LALIA_CRASH_TESTS"


def release_digest(name, file):
    if Path(name).name in ("libhegel.so", "native_assets.json"):
        sys.exit(f"Test native asset in release bundle: {name}")
    if name not in (*DRIVERS, "lib/libapp.so"):
        return digest(file)
    # Include markers split across read boundaries in either installed
    # binaries or streamed archive members.
    overlap = max(len(TRIAL), len(CRASH_TESTS)) - 1
    sha = hashlib.sha256()
    tail = b""
    while chunk := file.read(1024 * 1024):
        sha.update(chunk)
        data = tail + chunk
        if TRIAL in data:
            sys.exit(f"Storage trial in release binary: {name}")
        if CRASH_TESTS in data:
            sys.exit(f"Crash tests in release binary: {name}")
        tail = data[-overlap:]
    return sha.hexdigest()


def manifest(hashes):
    missing = REQUIRED - hashes.keys()
    if missing:
        sys.exit(f"Missing release binaries: {sorted(missing)}")
    for name in hashes:
        if re.search(r"[\r\n\\]", name):
            sys.exit(f"Invalid binary name: {name!r}")
    return "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes)).encode()


def checked_build(stamp, revision, hashes):
    """Require the exact inventory, including every plugin, in canonical order."""
    provenance, _, checks = stamp.partition(b"\nchecks ")
    if checks != CHECKS:
        sys.exit("Missing release checks: build with release --check-playback")
    commit, _, record = provenance.partition(b"\n")
    if commit != f"revision {revision}".encode():
        sys.exit("Packed revision differs from the checkout")
    compiler, separator, evidence = record.partition(b"\nsha256\n")
    if not separator or evidence + b"\n" != manifest(hashes):
        sys.exit("Release binary SHA-256 inventory differs from the checked build")
    return compiler


def check_compiler(compiler):
    lines = compiler.splitlines()
    if len(lines) < 2 or not re.fullmatch(rb"rustc /gnu/store/[a-z0-9][^/\s]*/bin/rustc", lines[0]):
        sys.exit("Expected a Guix store compiler in the build stamp")


def prepare_driver(path):
    # Rust's RUNPATH can name the whole build profile. Resolve the actual
    # libraries now so Guix can package these exact bytes without the profile.
    original = Path(os.environ["CARGO_TARGET_DIR"]) / "release" / path.name
    with original.open("rb") as source, path.open("rb") as installed:
        if path.samefile(original) or digest(source) != digest(installed):
            sys.exit(f"Expected a copy of the shipping driver: {path}")
    loader = subprocess.check_output(["patchelf", "--print-interpreter", path], text=True).strip()
    libs = subprocess.check_output([loader, "--list", path], text=True)
    # Only the runner owns native codecs and devices. Check transitive
    # dependencies too, including any pulled in by workspace features.
    if re.search(r"\blib(?:pulse|opus|webrtc-audio-processing)[.-]", libs):
        sys.exit(f"Unexpected native voice library in {path.name}")
    directories = []
    for line in libs.splitlines():
        _, arrow, target = line.partition(" => ")
        if arrow:
            directory = Path(target.split()[0]).resolve(strict=True).parent
            if directory not in directories:
                directories.append(directory)
    if not directories:
        sys.exit(f"No runtime libraries found: {path}")
    subprocess.run(["patchelf", "--set-rpath", ":".join(map(str, directories)), path], check=True)
    subprocess.run([loader, "--list", path], stdout=subprocess.DEVNULL, check=True)


def check_paths(path):
    # Source locations can appear in Rust diagnostics and Dart's generated
    # registrant URI even when the dynamic loader paths are correct.
    roots = {Path.home(), Path.cwd(), Path(os.environ["CARGO_TARGET_DIR"])}
    for name in ("CARGO_HOME", "LALIA_CHECKOUT"):
        if os.environ.get(name):
            roots.add(Path(os.environ[name]))
    private = {os.fsencode(root) + b"/" for root in roots | {p.resolve() for p in roots}
               if root not in (Path("/opt/lalia"), Path("/opt/cargo"), Path("/"))}
    data = path.read_bytes()
    if path.name == "lalia" and b"LALIA_TEST_UNDERRUN" in data:
        sys.exit("Voice starvation test hook in release runner")
    if path.name == "lalia" and b"lalia-starved" in data:
        sys.exit("Player starvation test hook in release runner")
    if any(prefix in data for prefix in private):
        sys.exit(f"Builder path in {path.name}; use the stable mounts in doc/linux-playback.md")
    if data.startswith(b"\x7fELF"):
        rpath = subprocess.check_output(["patchelf", "--print-rpath", path], text=True).rstrip("\n")
        for entry in rpath.split(":") if rpath else ():
            if entry not in ("$ORIGIN", "$ORIGIN/lib") and not entry.startswith("/gnu/store/"):
                sys.exit(f"Unexpected runtime search path in {path.name}")


def installed_hashes(bundle, prepare=False, check_paths_for_release=False):
    hashes = {}
    paths = [bundle / name for name in PROGRAMS | {"data/icudtl.dat"}]
    for directory, dirs, files in os.walk(bundle / "lib", onerror=sys.exit):
        for name in dirs:
            if (Path(directory) / name).is_symlink():
                sys.exit(f"Linked library directory: {name}")
        paths.extend(Path(directory) / name for name in files)
    for path in paths:
        name = str(path.relative_to(bundle))
        if path.resolve() != path or not path.is_file() or not path.stat().st_size:
            sys.exit(f"Missing or linked bundle member: {name}")
        if name in PROGRAMS and not os.access(path, os.X_OK):
            sys.exit(f"Not executable: {name}")
        if prepare and name in DRIVERS:
            prepare_driver(path)
        if check_paths_for_release:
            check_paths(path)
        with path.open("rb") as file:
            hashes[name] = release_digest(name, file)
    if check_paths_for_release:
        for directory, dirs, files in os.walk(bundle / "data/flutter_assets", onerror=sys.exit):
            for name in dirs + files:
                path = Path(directory) / name
                if path.is_symlink():
                    sys.exit(f"Linked Flutter asset: {name}")
                if path.is_file():
                    check_paths(path)
    return hashes


class PackedBuild:
    """Collect evidence in one pass over either the original or the final tar."""

    def __init__(self):
        self.app = None
        self.stamp = b""
        self.hashes = {}

    def visit(self, tar, member, path):
        if len(path.parts) < 3 or path.parts[:2] != ("gnu", "store") or not path.parts[2].endswith("-lalia"):
            return
        app = path.parts[2]
        if self.app is not None and app != self.app:
            sys.exit("Expected a single packed app")
        self.app = app
        if ".." in path.parts:
            sys.exit(f"Invalid bundle member: {path}")
        if "private-fonts" in path.parts or path.name == "typefaces.pack":
            sys.exit("Private font input in Linux release")
        if path.parts[3:4] != ("bin",):
            return
        name = str(Path(*path.parts[4:]))
        if name not in REQUIRED | {STAMP} and not name.startswith("lib/"):
            if name in (".", "data", "lib") and not member.isdir():
                sys.exit(f"Invalid bundle directory: {path}")
            return
        if member.isdir() and name.startswith("lib/") and name not in REQUIRED:
            return
        if (not member.isfile() or not member.size or name in self.hashes
                or (name in PROGRAMS and not member.mode & 0o111)):
            sys.exit(f"Invalid bundle member: {path}")
        if name == STAMP:
            if self.stamp:
                sys.exit("Duplicate build stamp")
            self.stamp = tar.extractfile(member).read()
        else:
            self.hashes[name] = release_digest(name, tar.extractfile(member))

    def check(self, revision):
        return checked_build(self.stamp, revision, self.hashes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare", action="store_true")
    parser.add_argument("--check-paths", action="store_true")
    parser.add_argument("bundle", type=Path)
    args = parser.parse_args()
    sys.stdout.buffer.write(manifest(installed_hashes(args.bundle.resolve(), args.prepare, args.check_paths)))
