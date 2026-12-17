#!/usr/bin/env python3
"""Restore the channel, framework and assets from the verified Linux source kit."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import zipfile


tool = Path(__file__).resolve().parent
fixed = runpy.run_path(tool / "linux-fixed.py")
require = fixed["require"]


def check_tree(root, expected, work, *, flutter=False):
    """Compare the actual bytes, executable bits and symlinks to the Git tree."""
    if flutter:
        # GitHub's archive applies eol=crlf. Only undo the pinned transformations.
        scripts = [p for p in root.rglob("*") if p.suffix in (".bat", ".rc", ".ps1")]
        require(len(scripts) == 32, "Unexpected Flutter archive line endings")
        for path in scripts:
            require(not path.is_symlink() and path.is_file(), "Invalid Flutter script")
            data = path.read_bytes()
            lf = data.replace(b"\r\n", b"\n")
            require(data != lf and lf.replace(b"\n", b"\r\n") == data, "Mixed Flutter line endings")
            path.write_bytes(lf)

    repo = work / "git"
    env = dict(PATH=os.environ["PATH"], HOME=str(work), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, env=env, text=True).strip()

    git("init", "-q", "--bare", "--template=", str(repo))
    env.update(GIT_DIR=str(repo), GIT_WORK_TREE=str(root))
    # Don't let repository attributes apply additional checkout conversions.
    (repo / "info").mkdir(exist_ok=True)
    (repo / "info/attributes").write_text("* -text -filter -ident -working-tree-encoding\n")
    git("add", "--force", "--all")
    require(git("write-tree") == expected, "Restored source differs from pinned Git tree")


def restore_one(name, entry, download, dest, patch):
    if name == "Material Icons and Roboto":
        with zipfile.ZipFile(download) as archive:
            for filename in ("Roboto-Bold.ttf", "Roboto-Regular.ttf", "Roboto_LICENSE.txt",
                             "MaterialIcons-Regular.otf", "MaterialIcons_LICENSE.txt"):
                archive.extract(filename, dest / "fonts")
                data = (dest / "fonts" / filename).read_bytes()
                fonts = tool.parent / "app/fonts"
                if filename.endswith(".otf"):
                    digest = (fonts / "MaterialIcons.sha256").read_text().split()[0]
                    require(hashlib.sha256(data).hexdigest() == digest, "Wrong Material Icons")
                else:
                    require(data == (fonts / filename.replace("_LICENSE", "-LICENSE")).read_bytes(),
                            f"Wrong font or notice: {filename}")
        return

    folder = download.parent / "unpacked"
    with tarfile.open(download, "r|gz") as archive:
        archive.extractall(folder, filter="data")
    tree, = folder.iterdir()
    require(tree.is_dir() and not tree.is_symlink(), "Expected a single source directory")
    if name == "Emojibase Data 17.0.0":
        tree.rename(dest / "emojibase")
        return
    flutter = name == "Flutter framework and engine"
    check_tree(tree, entry["tree"], download.parent, flutter=flutter)
    if flutter and patch.stat().st_size:
        subprocess.run(["git", "apply", "--check", patch.resolve()], cwd=tree, check=True)
    tree.rename(dest / ("flutter" if flutter else "guix"))


def restore(root, output=None):
    require((root / "upstream.json").read_bytes() == (tool / "linux-upstream.json").read_bytes(),
            "Upstream source table differs from checkout")
    if output:
        require(not output.exists() and not output.is_symlink(), "Use a new upstream source directory")
    with tempfile.TemporaryDirectory(dir=output.parent if output else None) as tmp:
        dest = Path(tmp).resolve() / "sources"
        dest.mkdir()
        failures = 0
        for name, entry in fixed["read"](root / "upstream.json").items():
            with tempfile.TemporaryDirectory(dir=tmp) as work:
                download = Path(work).resolve() / "download"
                with download.open("xb") as file:
                    result = fixed["download"](entry["url"], entry["sha256"], file)
                if "error" not in result:
                    try:
                        restore_one(name, entry, download, dest, root / "flutter/sdk.patch")
                    except (OSError, ValueError, KeyError, tarfile.TarError, zipfile.BadZipFile,
                            subprocess.CalledProcessError) as exc:
                        result["error"] = str(exc)
                print(json.dumps(dict(result, name=name), sort_keys=True), flush=True)
                failures += "error" in result
        if failures:
            raise SystemExit(f"{failures} upstream source checks failed")
        if output:
            dest.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("materials", type=Path)
    parser.add_argument("--restore", type=Path, help="keep verified sources in a new directory")
    args = parser.parse_args()
    restore(args.materials, args.restore)
