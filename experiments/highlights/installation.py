"""Run the real installed API separately from the disposable profile maker."""
import base64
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


def library(messages, name):
    archive, = (Path(file) for row in messages if row["reason"] == "compiler-artifact"
                and row["target"]["name"] == name
                for file in row["filenames"] if file.endswith(".rlib"))
    return archive


def compile_caller(path, messages, prepare=False, source="installation.rs", test_api=None):
    installed = library(messages, "lalia_api")
    api = test_api or installed
    command = ["rustc", "--edition=2024", "-Dwarnings", HERE / source,
               "-o", path, "--extern", f"lalia_api={api}", "-L", installed.parent / "deps"]
    for row in messages:
        if row["reason"] == "build-script-executed":
            for link in row["linked_paths"]:
                command.extend(["-L", link])
    if prepare:
        command.extend(["--cfg", "prepare"])
        for name in ("lalia_node", "hex"):
            command.extend(["--extern", f"{name}={library(messages, name)}"])
    else:
        command.extend(["--extern", f"tokio={library(messages, 'tokio')}"])
    if source in ("visible.rs", "parallel.rs"):
        for name in ("lalia_highlight_desktop", "lalia_release"):
            command.extend(["--extern", f"{name}={library(messages, name)}"])
    subprocess.run(command, check=True)


def fixtures(folder):
    signed = (passive.ROOT / "backend/release/vectors/friends.txt").read_bytes()
    component = (HERE / "friends.wat").read_bytes()
    example = signed + component
    if hashlib.sha256(example).hexdigest() != "34f0615e55a0f7569f57656344ee293af06d938243579dbf41cb3a9933a1f1aa":
        sys.exit("Review the signed example")
    (folder / "example.lalia").write_bytes(example)
    signed_list = (passive.ROOT / "backend/release/vectors/list.txt").read_bytes()
    (folder / "list.lalia").write_bytes(signed_list + (HERE / "reducing-list.wat").read_bytes())
    reducing = (passive.ROOT / "backend/release/vectors/reducing-list.txt").read_bytes()
    (folder / "collision.lalia").write_bytes(reducing + (HERE / "reducing-list.wat").read_bytes())

    # Another publisher signs the same component. It cannot replace the
    # first publisher. A mismatched signature must fail at inspection.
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
        future = bytes((1 << 20) + 8193)
        text = b"\n".join([key, b"future", b"beside", b"shown-text mark",
                            str(len(future)).encode(), hashlib.sha256(future).hexdigest().encode()]) + b"\n"
        (Path(author) / "future").write_bytes(text)
        keygen("-Y", "sign", "-n", "lalia-extension", "-f", "publisher", "future")
        (folder / "future.lalia").write_bytes(text + (Path(author) / "future.sig").read_bytes() + future)
    (folder / "other.lalia").write_bytes(header + signature + component)
    original = b"".join(signed.splitlines(keepends=True)[:6])
    (folder / "invalid.lalia").write_bytes(original + signature + component)


def signed(folder, name, declarations, rights, component):
    """Sign a new request without sharing any key with the installed host."""
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        def keygen(*args):
            subprocess.run(["ssh-keygen", "-q", *args], cwd=tmp, check=True,
                           env={"PATH": os.environ["PATH"], "HOME": tmp},
                           stdin=subprocess.DEVNULL)

        keygen("-t", "ed25519", "-N", "", "-C", "", "-f", "publisher")
        key = (Path(tmp) / "publisher.pub").read_text().strip()
        header = "\n".join([key, name, declarations, rights, str(len(component)),
                            hashlib.sha256(component).hexdigest(), ""]).encode()
        (Path(tmp) / "header").write_bytes(header)
        keygen("-Y", "sign", "-n", "lalia-extension", "-f", "publisher", "header")
        (folder / (name + ".lalia")).write_bytes(header + (Path(tmp) / "header.sig").read_bytes() + component)
        return base64.b64decode(key.split()[1], validate=True)[-32:].hex()


def mirror():
    # At offset 13, CBOR text "!" is 0x61 0x21. Only that argument traps.
    echo = (HERE / "echo.wat").read_bytes()
    assert echo.count(b"(memory.copy") == 1
    return echo.replace(b"(memory.copy", b"""
              (if (i32.eq (i32.load16_u offset=13 (local.get $p)) (i32.const 0x2161))
                (then unreachable))
              (memory.copy""")


def interruptions(folder, app, worker):
    """Reopen each file state in a fresh process, including before directory sync.

    Both replacements of friends have identical signed bytes. Until
    the record rename the old pair must work. Also substitute another
    signed publisher, damaged bytes and a different profile's record.
    """
    shutil.copy(worker, folder)
    subprocess.run([app, "records"], cwd=folder, check=True)
    library = folder / "profile/extensions"
    slot = library / "filter-friends.lalia"
    record = slot.with_suffix(".permissions")
    staging = library / ".tmp-cut"
    package, other, old, new = [
        (folder / name).read_bytes()
        for name in ("example.lalia", "other.lalia", "old-record", "new-record")]
    assert old != new

    def restart(expected, copy, saved, pending=None):
        for path, data in ((slot, copy), (record, saved), (staging, pending)):
            if data is None:
                path.unlink(missing_ok=True)
            else:
                path.write_bytes(data)
        subprocess.run([app, "cut-" + expected], cwd=folder, check=True)

    for current, saved, before, after in [
            (None, None, "absent", "review"),
            (package, old, "old", "old")]:
        restart(before, current, saved)
        for temporary in (b"", package[:32], package):
            # A leftover temp alone is unexpected, never a verified slot.
            restart("damaged" if current is None else before, current, saved, temporary)
        restart(after, package, saved)
        for temporary in (b"", new[:32], new):
            restart(after, package, saved, temporary)
        restart("new", package, new)
    for saved in (None, old[:32], old + b"x", old[:-1] + bytes([old[-1] ^ 1]), b"x" * 4097):
        restart("review", package, saved)
    restart("review", other, old)
    restart("damaged", package[:-1], old)
    foreign = folder / "first-record"
    if foreign.exists():
        restart("review", package, foreign.read_bytes())
    else:
        foreign.write_bytes(old)
    for remove in (False, True):
        restart("old", package, old)
        restart("review", package, None)
        if remove:
            restart("absent", None, None)
    (folder / worker.name).unlink()
    print("Restart after install, replace, revoke and removal boundaries passed", flush=True)


def check(worker, pin):
    # Cargo enables test support for API dev targets, so link the ordinary rlib directly.
    with tempfile.TemporaryDirectory(dir=worker.parent) as directory:
        folder = Path(directory)
        setup = folder / "prepare"
        app = folder / "lalia-app"
        fixtures(folder)
        compile_caller(setup, passive.artifacts("test-support"), prepare=True)
        subprocess.run([setup, "--collision"], cwd=folder, check=True)
        shutil.copy(worker, folder / "spare")
        if digest(folder / "spare") != pin:
            sys.exit("Worker changed since pinning")
        os.environ["LALIA_BUILD_WORKER_SHA256"] = pin
        compile_caller(app, passive.build(passive.INSTALLED))
        for mode in ("drawing", "reducing", "fresh"):
            if mode == "fresh":
                (folder / worker.name).unlink()
                (folder / "profile").rename(folder / "second-profile")
                (folder / "downloads").rename(folder / "second-downloads")
                publisher = signed(folder, "list", "pane:home format:3:1,2,3 cleanup", "read-own save-on-press",
                                   (HERE / "reducing-list.wat").read_bytes())
                (folder / "publisher").write_text(publisher)
                # This filter looks for "book", so a film-specific oracle would refuse it.
                body = (HERE / "friends.wat").read_bytes()
                assert body.count(b"0x6d6c6966") == 1
                signed(folder, "friends", "beside", "shown-text mark", body.replace(b"0x6d6c6966", b"0x6b6f6f62"))
                (folder / "friends.lalia").replace(folder / "example.lalia")
                subprocess.run([setup, "--collision"], cwd=folder, check=True)
            if mode == "reducing":
                # The second publisher also exercises an offline reader.
                (folder / worker.name).unlink()
                (folder / "profile").rename(folder / "first-profile")
                (folder / "downloads").rename(folder / "first-downloads")
                (folder / "list.lalia").rename(folder / "drawing.lalia")
                (folder / "collision.lalia").rename(folder / "list.lalia")
                (folder / "drawing.lalia").rename(folder / "collision.lalia")
                subprocess.run([setup, "--collision-with-reader"], cwd=folder, check=True)
            interruptions(folder, app, worker)
            for action in ("install", "replace", "remove"):
                if action == "remove":
                    (folder / worker.name).unlink()
                subprocess.run([app, action, mode], cwd=folder, check=True)
                print(f"Saved example: {action} passed ({mode})", flush=True)
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            cases = Path(tmp)
            shutil.copy(worker, cases)
            for name, rights in [("people", "people"), ("channels", "channels"),
                                 ("both", "people presence channels unread")]:
                signed(cases, name, "pane:home", rights, (HERE / "directory.wat").read_bytes())
            signed(cases, "dates", "pane:home format:2:0,1,2", "read-own local-date save-on-press",
                   (HERE / "reducing-list.wat").read_bytes())
            signed(cases, "cards", "card", "read-card share", (HERE / "friends.wat").read_bytes())
            signed(cases, "units", "answer command:units", "argument post", (HERE / "units.wat").read_bytes())
            signed(cases, "dice", "answer command:roll", "argument random post", (HERE / "dice.wat").read_bytes())
            signed(cases, "mirror", "answer command:mirror", "argument", mirror())
            subprocess.run([setup, "--requests"], cwd=cases, check=True)
            for mode in ("requests", "reopen"):
                subprocess.run([app, mode], cwd=cases, check=True)


if __name__ == "__main__":
    passive.main(lambda: check(Path(sys.argv[1]).resolve(), sys.argv[2]))
