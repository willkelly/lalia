#!/usr/bin/env python3
"""Check or restore Flutter's Git dependencies from a verified Linux source kit."""

import argparse
import datetime
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile


tool = Path(__file__).resolve().parent
materials = runpy.run_path(tool / "linux-materials.py")
require = materials["require"]


def fetch(repo, url, commit, tree, destination):
    env = {key: os.environ[key] for key in ("PATH", "SSL_CERT_DIR", "SSL_CERT_FILE", "GIT_SSL_CAINFO")
           if key in os.environ}
    env.update(HOME=str(repo.parent), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_NO_REPLACE_OBJECTS="1", GIT_ALLOW_PROTOCOL="https", GIT_TERMINAL_PROMPT="0")

    def git(*args):
        return subprocess.check_output(["git", "-c", "core.hooksPath=/dev/null", "-c",
                                        "http.followRedirects=false", *args],
                                       cwd=repo, env=env, text=True).strip()

    git("init", "-q", "--bare", "--template=")
    git("fetch", "-q", "--depth=1", "--no-tags", "--no-recurse-submodules",
        "--no-auto-maintenance", url, commit)
    require(git("rev-parse", "FETCH_HEAD^{commit}") == commit, "Wrong Flutter dependency commit")
    require(git("rev-parse", "FETCH_HEAD^{tree}") == tree, "Wrong Flutter dependency tree")
    git("fsck", "--strict", "--no-dangling", commit)
    if destination is not None:
        # A parent checkout may leave an empty directory at a gitlink.
        require(destination.resolve() == destination, "Linked Flutter checkout path")
        destination.mkdir(parents=True, exist_ok=True)
        require(not any(destination.iterdir()), "Overlapping Flutter checkout paths")
        git("read-tree", commit)
        git("--work-tree=" + str(destination), "checkout-index", "--all")


def restore(deps, index, work, destination):
    def collect(path, url, commit):
        pin = index.get(path)
        require(pin and (pin["url"], pin["commit"]) == (url, commit), f"Source differs from DEPS: {path}")
        repo = Path(tempfile.mkdtemp(dir=work))
        result = dict(path=path, url=url, commit=commit, tree=pin["tree"])
        try:
            fetch(repo, url, commit, pin["tree"], destination / path if destination else None)
        except (OSError, subprocess.CalledProcessError, SystemExit) as exc:
            result["error"] = str(exc)
            raise
        finally:
            result["checked"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
            print(json.dumps(result, sort_keys=True), flush=True)
        return repo

    actual = materials["flutter_index"](materials["engine_deps"](deps), collect)
    require(actual and actual == index, "Flutter sources differ from DEPS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("deps", type=Path, help="DEPS from the verified Flutter framework")
    parser.add_argument("index", type=Path, help="flutter/deps.json from the verified source kit")
    parser.add_argument("--restore", type=Path, help="write a new directory of checkout paths")
    args = parser.parse_args()
    index = materials["check_flutter_index"](args.index.read_bytes())
    output = args.restore
    if output:
        require(not output.exists() and not output.is_symlink(), "Use a new Flutter source directory")
    with tempfile.TemporaryDirectory(dir=output.parent if output else None) as tmp:
        work = Path(tmp).resolve()
        destination = work / "sources" if output else None
        restore(args.deps.read_text(), index, work, destination)
        if output:
            destination.rename(output)


if __name__ == "__main__":
    main()
