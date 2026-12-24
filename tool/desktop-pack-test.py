#!/usr/bin/env python3
"""The archives have the same rights on every machine, and a license text and a source for every part."""
import gzip
import importlib.util
import os
from pathlib import Path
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


class Archive(unittest.TestCase):
    def test_rights(self):
        wanted = {"lalia": 0o755, "lalia/lib": 0o755, "lalia/lalia": 0o755, "lalia/lib/start.sh": 0o644}
        for umask in (0o002, 0o022, 0o077):
            with self.subTest(umask=f"{umask:o}"), tempfile.TemporaryDirectory() as folder:
                here = Path(folder)
                before = os.umask(umask)
                try:
                    (here / "built/lib").mkdir(parents=True)
                    (here / "built/lib/start.sh").write_text("start")
                    (here / "built/lalia").write_text("program")
                    (here / "built/lalia").chmod(0o777 & ~umask)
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
        with self.assertRaises(SystemExit):
            unnamed(files | {"lib/libnew.so": b"\x7fELF"})

        # A crate without a text of its own needs the general one.
        texts = files["THIRD-PARTY.txt"].replace(b"--- LICENSE\nring's terms", notices.APACHE.encode())
        general = f"\n{bar}\nApache License\n\n--- Apache-2.0.txt\nApache's terms\n".encode()
        self.assertEqual(unnamed(files | {"THIRD-PARTY.txt": texts + general}), [])
        self.assertEqual(unnamed(files | {"THIRD-PARTY.txt": texts}), ["Rust crate ring 1.0: no license text"])


if __name__ == "__main__":
    unittest.main()
