"""Opt-in Linux Flutter exercise using two normal libraries and a separate profile maker."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import installation
import passive
from silverblue import digest

BINDING = passive.ROOT / "app/lib/core/frb/api/extension_window.dart"


def prepare(folder):
    if sys.platform != "linux":
        sys.exit("The installed extension window requires Linux")
    folder.mkdir(mode=0o700)
    installation.fixtures(folder)
    installation.compile_caller(folder / "prepare", passive.artifacts("test-support"), prepare=True)
    command = ["cargo", "build", "--locked", "--offline", "--manifest-path",
               installation.HERE / "Cargo.toml", "--bin", "lalia-highlight-worker",
               "--message-format=json-render-diagnostics"]
    rows = map(json.loads, subprocess.check_output(command, cwd=passive.ROOT).splitlines())
    worker, = (row["executable"] for row in rows if row["reason"] == "compiler-artifact"
               and row["target"]["name"] == "lalia-highlight-worker")
    spare = Path(shutil.copy(worker, folder / "spare"))
    os.environ["LALIA_BUILD_WORKER_SHA256"] = digest(spare)
    for name, feature in [("ordinary", None), ("installed", passive.INSTALLED)]:
        api, = (f for row in passive.build(feature) if row["reason"] == "compiler-artifact"
                and row["target"]["name"] == "lalia_api" for f in row["filenames"]
                if f.endswith(".so"))
        shutil.copy(api, folder / f"{name}.so")
    sums = {p.name: digest(p) for p in sorted(folder.iterdir())}
    # FRB's content hash can stay the same when a unit enum grows.
    sums[BINDING.name] = digest(BINDING)
    if sums["ordinary.so"] == sums["installed.so"]:
        sys.exit("Expected two different libraries")
    (folder / "inventory.json").write_text(json.dumps(sums))
    print("Window inputs", sums, flush=True)


def seed(folder, originals):
    """Prepare the movable profiles separately from the host and worker."""
    sums = json.loads((folder / "inventory.json").read_text())
    for name in ("prepare", "example.lalia"):
        if digest(folder / name) != sums[name]:
            sys.exit(f"Changed window input: {name}")
    if sums[BINDING.name] != digest(BINDING):
        sys.exit("Prepare the libraries again for this extension interface")
    originals.mkdir(mode=0o700)
    shutil.copy(folder / "example.lalia", originals / "friends.lalia")
    subprocess.run([
        "/usr/bin/bwrap", "--die-with-parent", "--unshare-all",
        "--ro-bind", "/usr", "/usr", "--ro-bind", "/lib64", "/lib64",
        "--ro-bind-try", "/gnu/store", "/gnu/store", "--ro-bind", "/etc", "/etc",
        "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp",
        "--ro-bind", folder / "prepare", "/prepare",
        "--bind", originals, "/demo/profiles", "--chdir", "/demo/profiles",
        "--clearenv", "--setenv", "HOME", "/tmp", "--setenv", "TMPDIR", "/tmp",
        "/prepare", "--demo",
    ], check=True)
    if digest(originals / "downloads/friends.lalia") != sums["example.lalia"]:
        sys.exit("Wrong saved file")
    (originals / ".extension-demo").touch(exist_ok=False)
    print("Ada and Mira ready:", sums["example.lalia"], flush=True)


def exercise(folder, build):
    sums = json.loads((folder / "inventory.json").read_text())
    if sums[BINDING.name] != digest(BINDING):
        sys.exit("Prepare the libraries again for this extension interface")
    fixtures = ["example.lalia", "other.lalia", "invalid.lalia", "list.lalia", "spare"]
    for name in ["prepare", *fixtures, f"{build}.so"]:
        if digest(folder / name) != sums[name]:
            sys.exit(f"Changed window input: {name}")
    sdk = Path(os.environ["FLUTTER_ROOT"]) if "FLUTTER_ROOT" in os.environ else (
        Path(shutil.which("flutter")).resolve().parents[1])
    sdk = sdk.resolve(strict=True)
    if not (sdk / "bin/cache/flutter_tools.snapshot").is_file():
        sys.exit("Set FLUTTER_ROOT to the pinned SDK directory")
    with tempfile.TemporaryDirectory(prefix="window-") as tmp:
        root = Path(tmp)
        for name in fixtures:
            shutil.copy(folder / name, root)
        subprocess.run([folder / "prepare", "--message"], cwd=root, check=True)
        if build == "installed":
            # The offline sender of the highlighted message is an unknown
            # reader. Exercise signed writes on a separate, single-user channel.
            solo = root / "solo"
            solo.mkdir()
            for name in fixtures:
                if name.endswith(".lalia"):
                    shutil.copy(root / name, solo)
            subprocess.run([folder / "prepare", "--with-list"], cwd=solo, check=True)
        # The worker must sit beside the actual flutter_tester executable.
        # Never put anything in the SDK that another run uses.
        private = root / "sdk"
        # A newer pubspec.yaml than pubspec.lock makes Flutter try an online upgrade.
        subprocess.run(["cp", "-R", "--preserve=timestamps", "--reflink=auto", sdk, private], check=True)
        flutter = private / "bin/flutter"
        if not flutter.resolve(strict=True).is_relative_to(private):
            sys.exit("Expected a private Flutter executable")
        subprocess.run(["chmod", "-R", "u+w", private], check=True)
        app = passive.ROOT / "app"
        env = dict(os.environ, FLUTTER_ROOT=str(private), PATH=f"{private}/bin:{os.environ['PATH']}",
                   LALIA_WINDOW_FIXTURE=tmp, LALIA_WINDOW_BUILD=build,
                   LALIA_API_LIB=str(folder / f"{build}.so"))
        subprocess.run([flutter, "--no-version-check", "test", "--no-pub", "--reporter", "expanded",
                        "test/extension_window.dart"], cwd=app, env=env, check=True)
        if digest(root / "spare") != sums["spare"]:
            sys.exit("Worker changed during the exercise")
        print(f"Window {build}: passed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "ordinary", "installed", "seed"])
    parser.add_argument("folder", type=Path)
    parser.add_argument("--originals", type=Path)
    args = parser.parse_args()
    if (args.action == "seed") != (args.originals is not None):
        parser.error("Only seed requires --originals")
    if args.action == "seed":
        seed(args.folder.absolute(), args.originals.absolute())
    elif args.action == "prepare":
        prepare(args.folder.absolute())
    else:
        exercise(args.folder.absolute(), args.action)
