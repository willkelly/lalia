"""Exercise the download boundary offline. The release jobs need no network for this check."""
import hashlib
import itertools
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


FETCH = Path(__file__).resolve().with_name("fetch.py")
GOOD = b"the pinned bytes"
PIN = hashlib.sha256(GOOD).hexdigest()

# Even a transfer that wrote all the right bytes can report failure.
CURL = """#!/bin/sh
set -eu
while [ "$1" != -o ]; do shift; done
file=$2
for url do :; done
echo "$url" >> calls
case ${url##*/} in
    good) printf 'the pinned bytes' > "$file" ;;
    missing) exit 22 ;;
    wrong) printf 'something else' > "$file" ;;
    failed) printf 'the pinned bytes' > "$file"; exit 18 ;;
    *) exit 99 ;;
esac
"""


class Download(unittest.TestCase):
    def run_fetch(self, root, file, *sources):
        curl = root / "curl"
        curl.write_text(CURL)
        curl.chmod(0o755)
        log = root / "calls"
        log.write_text("")
        result = subprocess.run([sys.executable, FETCH, file, PIN, *sources], cwd=root,
                                env={**os.environ, "PATH": str(root)}, capture_output=True, text=True)
        return result, log.read_text().splitlines()

    def test_only_a_complete_matching_copy_is_installed(self):
        replies = ("good", "missing", "wrong", "failed")
        for a, b in itertools.product(replies, (*replies, None)):
            with self.subTest(first=a, second=b), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                target = root / "build folder"
                target.mkdir()
                file = target / "our name"
                urls = [f"https://upstream.invalid/{a}"]
                if b:
                    urls.append(f"https://mirror.invalid/{b}")
                result, calls = self.run_fetch(root, file, *urls)
                self.assertEqual(calls, urls[:1] if a == "good" else urls, "one request per source")
                if "good" in (a, b):
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(file.read_bytes(), GOOD)
                else:
                    self.assertNotEqual(result.returncode, 0, "no verified copy")
                    self.assertIn(PIN, result.stderr)
                self.assertEqual(list(target.iterdir()), [file] if "good" in (a, b) else [])

    def test_installer_across_builds_and_damage_to_the_cache(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache, file = root / "kept", root / "installer.exe"
            for reply, damaged in [("good", False), ("missing", False), ("wrong", True), ("good", False)]:
                if damaged:
                    cache.write_bytes(b"damaged")
                url = f"https://upstream.invalid/{reply}"
                kept = cache.exists() and cache.read_bytes() == GOOD
                result, calls = self.run_fetch(root, file, url, "--cache", cache)
                self.assertEqual(calls, [] if kept else [url], result.stderr)
                if kept or reply == "good":
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(cache.read_bytes(), GOOD)
                    self.assertEqual(file.read_bytes(), GOOD)
                    file.unlink()
                else:
                    self.assertNotEqual(result.returncode, 0, "damaged cache and bad download")
                    self.assertFalse(file.exists())


if __name__ == "__main__":
    unittest.main()
