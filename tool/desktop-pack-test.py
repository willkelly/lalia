#!/usr/bin/env python3
"""The Linux archive has the same rights on every machine, and keeps them when it is packed again."""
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


if __name__ == "__main__":
    unittest.main()
