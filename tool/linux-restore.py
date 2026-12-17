#!/usr/bin/env python3
"""Prepare private Cargo and pub caches from a verified Linux source set."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import tarfile
import tempfile
from urllib.parse import urlsplit


def download_sources(materials, destination):
    """Restore from a verified companion, without using a registry cache."""
    fixed = runpy.run_path(Path(__file__).with_name("linux-fixed.py"))
    links = fixed["read"](materials / "registry-links.json")
    hosts = {"cargo": "static.crates.io", "pub": "pub.dev", "npm": "registry.npmjs.org"}
    shutil.copytree(materials / "cargo/index", destination / "cargo/index")
    for path, link in links.items():
        kind, _, name = path.partition("/")
        algorithm = "sha512" if kind == "npm" else "sha256"
        if (kind not in hosts or not re.fullmatch(r"[A-Za-z0-9_+.-]+", name)
                or name in (".", "..") or urlsplit(link["url"]).hostname != hosts[kind]):
            raise SystemExit("Invalid registry download")
        file = destination / path
        file.parent.mkdir(exist_ok=True)
        with file.open("xb") as sink:
            result = fixed["download"](link["url"], link[algorithm], sink, algorithm=algorithm)
        print(json.dumps(result, sort_keys=True), flush=True)
        if "error" in result:
            raise SystemExit(f"Failed to restore {path}: {result['error']}")


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("materials", type=Path)
parser.add_argument("destination", type=Path)
parser.add_argument("--download", action="store_true", help="fetch the locked archives from registry-links.json")
args = parser.parse_args()
targets = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
if (platform.system() != "Linux" or f"{platform.machine()}-unknown-linux-gnu" not in targets
        or os.environ.get("CARGO_BUILD_TARGET", targets[0]) not in targets):
    parser.error("Linux sources support x86_64 and aarch64 GNU/Linux only; "
                 "use the full Git checkout and cargo fetch --locked for other targets")
if args.destination.exists() or args.destination.is_symlink():
    parser.error("use a new destination for the restored caches")
base = args.destination.resolve()
with tempfile.TemporaryDirectory(dir=base.parent) as tmp:
    staging = Path(tmp)
    sources = args.materials.resolve()
    if args.download:
        sources = staging / "sources"
        download_sources(args.materials, sources)
    registry = sources / "cargo"
    packages = sorted((sources / "pub").glob("*.tar.gz"))
    if not (registry / "index").is_dir() or not any(registry.glob("*.crate")) or not packages:
        parser.error("expected a local Cargo registry and pub/ in the Linux source set")
    hashes = staging / "pub/hosted-hashes/pub.dev"
    hashes.mkdir(parents=True)
    for archive in packages:
        package = archive.name.removesuffix(".tar.gz")
        with tarfile.open(archive) as tar:
            tar.extractall(staging / "pub/hosted/pub.dev" / package, filter="data")
        with archive.open("rb") as f:
            (hashes / f"{package}.sha256").write_text(hashlib.file_digest(f, "sha256").hexdigest())

    # Cargo needs the final path, not the temporary download directory.
    if args.download:
        registry = base / "sources/cargo"
    (staging / "cargo").mkdir()
    (staging / "cargo/config.toml").write_text(f"""
[source.crates-io]
replace-with = "linux-sources"
[source.linux-sources]
local-registry = {json.dumps(str(registry))}
""")
    staging.rename(base)
