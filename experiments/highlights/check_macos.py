"""Disposable Mac bundle and lifetime checks. No app profile or credentials."""
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import tempfile

from check_startup import timed_start


def installed(root, binary, example):
    contents = root / "Trial.app/Contents"
    host = contents / "MacOS/trial"
    worker = contents / "Helpers" / binary.name
    host.parent.mkdir(parents=True)
    worker.parent.mkdir()
    shutil.copy(example, host)
    # A perfectly good sibling, working directory and environment override
    # must never substitute for the fixed Helpers path or the embedded pin.
    sibling = host.with_name(binary.name)
    shutil.copy(binary, sibling)
    scratch = root / "scratch"
    scratch.mkdir()
    env = {"LALIA_HIGHLIGHT_WORKER": str(sibling), "LALIA_BUILD_WORKER_SHA256": "0" * 64,
           "TMPDIR": str(scratch)}

    def check(reason=None, verified=False, launcher=host):
        result = subprocess.run([launcher], cwd=host.parent, env=env, input=b"!",
                                capture_output=True, check=True, timeout=15)
        lines = ["Trial ready."]
        if verified:
            lines.append("Worker verified.")
        lines.append("Highlights unavailable. " + reason if reason else "Highlight received.")
        lines.append("Trial finished.")
        assert result.stdout == ("\n".join(lines) + "\n").encode(), (reason, result.stdout)
        assert not result.stderr and not list(scratch.iterdir()), reason

    check("The worker is missing or unreadable.")
    worker.symlink_to(sibling)
    check("The worker changed before startup.")
    worker.unlink()
    shutil.copy(host, worker)
    check("The worker does not match this build.")
    worker.unlink()
    shutil.copy(binary, worker)
    with worker.open("r+b") as stream:
        stream.seek(-1, os.SEEK_END)
        byte = stream.read(1)[0]
        stream.seek(-1, os.SEEK_END)
        stream.write(bytes([byte ^ 1]))
    check("The worker does not match this build.")
    worker.unlink()
    shutil.copy(binary, worker)
    (root / "known").write_bytes(b"K")
    subprocess.run([host, "control"], cwd=root, env=env, check=True, timeout=15)
    assert (root / "neighbour").is_file()
    (root / "neighbour").unlink()
    timed_start(host, host.parent, env)
    assert not list(scratch.iterdir())
    alias = root / "linked"
    alias.symlink_to(contents.parent, target_is_directory=True)
    check(verified=True, launcher=alias / "Contents/MacOS/trial")
    helpers = root / "elsewhere"
    worker.parent.rename(helpers)
    worker.parent.symlink_to(helpers, target_is_directory=True)
    check("The worker changed before startup.")
    print("Mac installed: fixed helper, missing, link, other build, changed byte, highlight and cleanup",
          flush=True)


def lifetime(root, binary, component, *, abort=False):
    # Keep stdin open throughout. EOF on a different inherited pipe proves
    # that the worker actually closed spare descriptors before saying A.
    read, write = os.pipe()
    extra, spare = os.pipe()
    with (
        os.fdopen(read, "rb") as life,
        os.fdopen(write, "wb") as owner,
        os.fdopen(extra, "rb", buffering=0) as closed,
        os.fdopen(spare, "wb") as leak,
        socket.socket() as listener,
    ):
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        (root / "known").write_bytes(b"K")
        args = [binary, str(read), root, str(listener.getsockname()[1])]
        with subprocess.Popen(args, cwd="/", env={}, pass_fds=(read, spare),
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as child:
            try:
                life.close()
                leak.close()
                assert select.select([child.stdout], [], [], 5)[0], "missing setup"
                assert child.stdout.read(1) == b"A", "setup refused"
                os.set_blocking(extra, False)
                assert closed.read(1) == b"", "inherited descriptor survived"
                assert not (root / "neighbour").exists()
                assert not select.select([listener], [], [], 0)[0], "unexpected connection"
                if abort:
                    # Keep the lifetime writer open. A handled signal exits
                    # normally with this code; an uncaught signal is negative.
                    child.send_signal(signal.SIGABRT)
                    assert child.wait(timeout=5) == 128 + signal.SIGABRT
                elif component:
                    # A second writer keeps the child alive after the first
                    # closes. Demand a reply as evidence, without sleeping.
                    with os.fdopen(os.dup(write), "wb"):
                        owner.close()
                        child.stdin.write(len(component).to_bytes(4, "little") + component)
                        child.stdin.flush()
                        assert select.select([child.stdout], [], [], 5)[0], "missing ready"
                        assert child.stdout.read(1) == b"S", "extra writer did not keep worker alive"
                else:
                    owner.close()
                if not abort:
                    assert child.wait(timeout=5) == 71, "lifetime EOF did not stop the worker"
                assert child.stdout.read() == child.stderr.read() == b""
            finally:
                if child.returncode is None:
                    child.kill()
    if abort:
        print("Mac worker handled SIGABRT after Seatbelt, silent exit", flush=True)
    else:
        print("Mac lifetime EOF:", "idle after compile" if component else "waiting for input", flush=True)


def unprotected(root, binary):
    """The same worker signed like any other program must send code 93, not A."""
    worker = shutil.copy(binary, root / "unprotected")
    subprocess.run(["codesign", "--force", "--sign", "-", worker], check=True)
    read, write = os.pipe()
    with os.fdopen(read, "rb"), os.fdopen(write, "wb"):
        result = subprocess.run([worker, str(read), root, "1"], cwd="/", env={}, pass_fds=(read,),
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=15)
    assert (result.returncode, result.stdout, result.stderr) == (93, bytes([93]), b""), result
    print("Mac worker without the hardened runtime: refused to start", flush=True)


def reports():
    found = set()
    for base in (Path.home(), Path("/")):
        folder = base / "Library/Logs/DiagnosticReports"
        try:
            for path in folder.iterdir():
                if path.name.startswith(("lalia-highlight", "lalia_highlight")):
                    found.add((path, path.stat().st_mtime_ns))
        except FileNotFoundError:
            pass
    return found


def check(binary, example):
    with tempfile.TemporaryDirectory(dir=binary.parent) as folder:
        root = Path(folder).resolve()
        github = os.environ.get("GITHUB_ACTIONS") == "true"
        if github:
            before = reports()
            lifetime(root, binary, b"", abort=True)
        installed(root, binary, example)
        unprotected(root, binary)
        lifetime(root, binary, b"")
        lifetime(root, binary, Path(__file__).with_name("friends.wat").read_bytes())
        if github:
            assert not reports() - before, "new Mac worker diagnostic report"
            print("No new worker report through the end of the Mac trial", flush=True)
