"""python3 tool/fetch.py FILE SHA256 URL [MIRROR | --cache COPY]

Only a complete, checked file may appear at FILE. The two URLs need not
end in the same name. The build records the first one in either case.
"""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def download(source, part):
    # Ignore .curlrc (including any retries). A stalled transfer must
    # give the second source a chance even on a slow link.
    command = ["curl", "-q", "-fsSL", "--proto", "=https", "--speed-limit", "1",
               "--speed-time", "60", "-o", str(part)]
    if source.startswith("https://api.github.com/"):
        command += ["-H", "Accept: application/vnd.github.raw+json"]
    return subprocess.run([*command, source]).returncode == 0


def fetch(file, expected, url, mirror=None, cache=None):
    sources = [url]
    if mirror:
        sources.append(mirror)
    if cache and cache.is_file():
        sources.insert(0, cache)
    for source in sources:
        with tempfile.TemporaryDirectory(dir=file.parent) as folder:
            part = Path(folder) / "part"
            if source == cache:
                shutil.copyfile(cache, part)
            elif not download(source, part):
                print(f"Download failed: {source}", file=sys.stderr)
                continue
            digest = hashlib.sha256()
            with part.open("rb") as data:
                while block := data.read(1024 * 1024):
                    digest.update(block)
            if digest.hexdigest() == expected:
                if cache and source != cache:
                    shutil.copyfile(part, cache)
                part.replace(file)
                return
            print(f"Wrong SHA-256 from {source}: {digest.hexdigest()}", file=sys.stderr)
    raise SystemExit(f"FAILED: could not get {file.name} with SHA-256 {expected}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("expected")
    parser.add_argument("url")
    other = parser.add_mutually_exclusive_group()
    other.add_argument("mirror", nargs="?")
    other.add_argument("--cache", type=Path)
    fetch(**vars(parser.parse_args()))
