"""Run the real installed API separately from the disposable profile maker."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import passive
from silverblue import digest

HERE = Path(__file__).resolve().parent


def compile_caller(path, messages, prepare=False, source="installation.rs"):
    def library(name):
        archive, = (Path(file) for row in messages if row["reason"] == "compiler-artifact"
                    and row["target"]["name"] == name
                    for file in row["filenames"] if file.endswith(".rlib"))
        return archive

    api = library("lalia_api")
    command = ["rustc", "--edition=2024", "-Dwarnings", HERE / source,
               "-o", path, "--extern", f"lalia_api={api}", "-L", api.parent / "deps"]
    for row in messages:
        if row["reason"] == "build-script-executed":
            for link in row["linked_paths"]:
                command.extend(["-L", link])
    if prepare:
        command.extend(["--cfg", "prepare"])
    else:
        command.extend(["--extern", f"tokio={library('tokio')}"])
    if source == "visible.rs":
        for name in ("lalia_highlight_desktop", "lalia_release"):
            command.extend(["--extern", f"{name}={library(name)}"])
    subprocess.run(command, check=True)


def fixtures(folder):
    signed = (passive.ROOT / "backend/release/vectors/friends.txt").read_bytes()
    component = (HERE / "friends.wat").read_bytes()
    example = signed + component
    if hashlib.sha256(example).hexdigest() != "d837552fcd5af6b06b61ced5ca3bddee9a587b46e2af2cd1ce0271cd4d6ec08c":
        sys.exit("Review the signed example")
    (folder / "example.lalia").write_bytes(example)
    signed_list = (passive.ROOT / "backend/release/vectors/list.txt").read_bytes()
    (folder / "list.lalia").write_bytes(signed_list + (HERE / "list.wat").read_bytes())

    # Another disposable publisher signs the very same component. Neither
    # its package nor a mismatched signature may reach the launcher.
    with tempfile.TemporaryDirectory(dir=folder) as author:
        def keygen(*args):
            subprocess.run(["ssh-keygen", "-q", *args], cwd=author, check=True,
                           env={"PATH": os.environ["PATH"], "HOME": author},
                           stdin=subprocess.DEVNULL)

        keygen("-t", "ed25519", "-N", "", "-C", "", "-f", "publisher")
        key = (Path(author) / "publisher.pub").read_bytes().strip()
        header = key + b"\n" + b"".join(signed.splitlines(keepends=True)[1:6])
        (Path(author) / "header").write_bytes(header)
        keygen("-Y", "sign", "-n", "lalia-extension", "-f", "publisher", "header")
        signature = (Path(author) / "header.sig").read_bytes()
    (folder / "other.lalia").write_bytes(header + signature + component)
    original = b"".join(signed.splitlines(keepends=True)[:6])
    (folder / "invalid.lalia").write_bytes(original + signature + component)


def check(worker, pin):
    # The pinned caller gets only the installed feature. Cargo enables
    # test support for API dev targets, so link the ordinary rlib directly.
    with tempfile.TemporaryDirectory(dir=worker.parent) as directory:
        folder = Path(directory)
        setup = folder / "prepare"
        app = folder / "lalia-app"
        fixtures(folder)
        compile_caller(setup, passive.artifacts("test-support"), prepare=True)
        subprocess.run([setup, "--with-list"], cwd=folder, check=True)
        shutil.copy(worker, folder / "spare")
        if digest(folder / "spare") != pin:
            sys.exit("Worker changed since pinning")
        os.environ["LALIA_BUILD_WORKER_SHA256"] = pin
        compile_caller(app, passive.build(passive.INSTALLED))
        for mode in ("drawing", "reducing"):
            if mode == "reducing":
                # Exercise the second signed interface with its own publisher
                # and fresh profile. Keep the original drawing fixture intact.
                (folder / worker.name).unlink()
                (folder / "profile").rename(folder / "first-profile")
                (folder / "downloads").rename(folder / "first-downloads")
                header = passive.ROOT / "backend/release/vectors/reducing-list.txt"
                (folder / "list.lalia").write_bytes(
                    header.read_bytes() + (HERE / "reducing-list.wat").read_bytes())
                subprocess.run([setup, "--with-list"], cwd=folder, check=True)
            for action in ("install", "replace", "remove"):
                if action == "remove":
                    (folder / worker.name).unlink()
                subprocess.run([app, action, mode], cwd=folder, check=True)
                print(f"Saved example: {action} passed ({mode})", flush=True)


if __name__ == "__main__":
    passive.main(lambda: check(Path(sys.argv[1]).resolve(), sys.argv[2]))
