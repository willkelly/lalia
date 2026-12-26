#!/usr/bin/env python3
"""Try the packed Linux app in an unchanged official image of Fedora Silverblue.

    guix shell python python-pyyaml -- \\
        python3 tool/silverblue.py NUMBER NEW OUT [--old OLD] [--docker "COMMAND"]

NUMBER is that of the Fedora. NEW is a folder with lalia-linux.tar.gz, its .sha256
and tools/lalia-profile, as private-linux.py builds them. With --old an app of an
earlier version, a folder of the same kind, writes the profiles first (see
two-copies.py). OUT is a new folder for pictures and logs. Everything starts from
the home folder of an ordinary user, and nothing is installed in the image.

A container shows neither SELinux nor a graphics card nor a real desktop.
"""
import argparse
import importlib.util
from pathlib import Path
import shlex

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("private_linux", ROOT / "tool/private-linux.py")
packing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packing)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("number", type=int)
    parser.add_argument("new", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--old", type=Path)
    parser.add_argument("--docker", type=shlex.split, default=["docker"])
    args = parser.parse_args()
    if args.out.exists():
        raise SystemExit(f"{args.out} exists already")
    files = {"job.sh": ROOT / "tool/silverblue.sh", "tool/two-copies.py": ROOT / "tool/two-copies.py"}
    for name, folder in {"new": args.new, "old": args.old}.items():
        if folder:
            for file in ("lalia-linux.tar.gz", "lalia-linux.tar.gz.sha256", "tools/lalia-profile"):
                files[f"got/{name}/{Path(file).name}"] = folder / file
    image = f"quay.io/fedora/fedora-silverblue:{args.number}"
    with packing.run(args.docker, f"lalia-silverblue-{args.number}", image, packing.bundle(files), "result",
                     "--entrypoint=") as (code, result, _):
        if result:
            packing.unpack(result, args.out)
    raise SystemExit(code)


if __name__ == "__main__":
    main()
