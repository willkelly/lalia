"""Check the kernel's view of the Linux worker before sending a post."""
import fcntl
import itertools
import os
from pathlib import Path
import resource
import select
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

from check_startup import timed_start
from silverblue import FILES, digest, inventory, verify


def status(proc):
    return dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())


class LinuxWorker(unittest.TestCase):
    def check_confined(self, pid, parent):
        self.assertFalse(int(parent["CapEff"], 16) & (1 << 19),
                         "run this test without CAP_SYS_PTRACE")
        proc = Path("/proc") / str(pid)
        ready = status(proc)
        self.assertEqual(int(ready["Threads"]), 1)
        self.assertEqual(int(ready["NoNewPrivs"]), 1)
        self.assertEqual(int(ready["Seccomp"]), 2)
        # A filter inherited from the test runner doesn't count.
        self.assertGreater(int(ready["Seccomp_filters"]), int(parent["Seccomp_filters"]))
        self.assertEqual(resource.prlimit(pid, resource.RLIMIT_CORE), (0, 0))
        self.assertEqual(resource.prlimit(pid, resource.RLIMIT_AS), (256 << 20, 256 << 20))
        # An ordinary parent loses this access when the child disables dumps.
        with self.assertRaises(PermissionError):
            (proc / "exe").readlink()

    def check_image(self, host, worker, binary):
        # Inspect the host's sealed descriptor while it waits to launch.
        image, = (fd for fd in (host / "fd").iterdir()
                  if str(fd.readlink()).startswith("/memfd:lalia-highlight-worker "))
        self.assertFalse(image.samefile(worker))
        self.assertEqual(digest(image), digest(binary))
        # F_SEAL_EXEC is absent from older Python headers.
        required = (fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK
                    | fcntl.F_SEAL_SEAL | getattr(fcntl, "F_SEAL_EXEC", 0x20))
        with image.open("rb") as file:
            self.assertEqual(fcntl.fcntl(file, fcntl.F_GET_SEALS) & required, required)

    def test_folder_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for name in FILES:
                (folder / name).write_text(name)
            sums = folder / "SHA256SUMS"
            sums.write_text(inventory(folder))
            verify(folder)
            for name in (*FILES, sums.name):
                with self.subTest(name=name):
                    path = folder / name
                    original = path.read_bytes()
                    path.unlink()
                    with self.assertRaises(ValueError):
                        verify(folder)
                    path.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
                    with self.assertRaises(ValueError):
                        verify(folder)
                    path.write_bytes(original)
            extra = folder / "unexpected"
            extra.touch()
            with self.assertRaises(ValueError):
                verify(folder)
            extra.unlink()
            verify(folder)

    def test_installed_worker(self):
        binary = Path(os.environ["LALIA_HIGHLIGHT_WORKER"])
        # Use the build volume: TMPDIR can be mounted noexec.
        temp = tempfile.TemporaryDirectory(dir=binary.parent)
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        version = root / "lalia/versions/7"
        version.mkdir(parents=True)
        shutil.copy(os.environ["LALIA_TRIAL_APP"], version / "lalia-app")
        moved = root / "Moved folder"
        (root / "lalia").rename(moved)
        app = moved / "versions/7/lalia-app"
        worker = app.with_name(binary.name)
        other = root / binary.name
        shutil.copy(binary, other)
        env = dict(PATH=str(root), LALIA_HIGHLIGHT_WORKER=str(other),
                   LALIA_BUILD_WORKER_SHA256="0" * 64)

        def check(reason=None, *, command=None):
            result = subprocess.run(command or [app], cwd=root, env=env,
                                    input="!", text=True, capture_output=True, timeout=15)
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = ["Highlights unavailable. " + reason] if reason else [
                "Worker verified.", "Highlight received."]
            self.assertEqual(result.stdout.splitlines(), ["Trial ready.", *lines, "Trial finished."])

        missing = "The worker is missing or unreadable."
        damaged = "The worker does not match this build."
        check(missing)
        worker.symlink_to(other)
        check(missing)
        worker.unlink()
        os.mkfifo(worker)
        check(damaged)
        worker.unlink()
        worker.mkdir()
        check(damaged)
        worker.rmdir()
        shutil.copy(binary, worker)
        worker.chmod(0o600)
        check("The worker is not executable.")
        worker.chmod(0o700)
        with worker.open("r+b") as file:
            file.seek(-1, os.SEEK_END)
            last = file.read(1)
            file.seek(-1, os.SEEK_END)
            file.write(bytes([last[0] ^ 1]))
        check(damaged)
        with worker.open("r+b") as file:
            file.truncate(1)
        check(damaged)
        shutil.copy(binary, worker)
        # Leave room for the installed file but no descriptor for the
        # sealed copy. A direct launch of the original would be a failure.
        limit = ("import os,resource,sys; resource.setrlimit(resource.RLIMIT_NOFILE,(4,4)); "
                 "os.execv(sys.argv[1],sys.argv[1:])")
        check("Linux could not prepare a sealed executable.",
              command=[sys.executable, "-I", "-c", limit, app])
        timed_start(app, root, {})
        check()

        # Use two installations of this build. Only a change to the
        # running version cancels startup, even on a return to version 7.
        newer = moved / "versions/8/lalia-app"
        newer.parent.mkdir()
        shutil.copy(app, newer)
        check(missing, command=[newer])
        shutil.copy(binary, newer.with_name(binary.name))
        changes = ("replace", "remove", "cancel", "other", "stop")
        for host, change in itertools.product((newer, app), changes):
            with self.subTest(version=host.parent.name, change=change):
                neighbor = newer if host == app else app
                self.check_change(host, neighbor, binary, change, root, env)

    def check_change(self, host, neighbor, binary, change, root, env):
        worker = host.with_name(binary.name)
        with subprocess.Popen([host], cwd=root, env=env, bufsize=0, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as child:
            def expect(line):
                deadline = time.monotonic() + 15
                seen = b""
                while len(seen) < len(line):
                    left = deadline - time.monotonic()
                    self.assertGreater(left, 0, line)
                    self.assertTrue(select.select([child.stdout], [], [], left)[0], line)
                    part = child.stdout.read(len(line) - len(seen))
                    self.assertTrue(part, line)
                    seen += part
                    self.assertEqual(seen, line[:len(seen)])

            try:
                expect(b"Trial ready.\n")
                expect(b"Worker verified.\n")
                if change == "remove":
                    worker.unlink()
                elif change in ("replace", "other"):
                    # The replacement has identical bytes but a new identity.
                    replacement = root / "replacement"
                    shutil.copy(binary, replacement)
                    target = host if change == "replace" else neighbor
                    replacement.replace(target.with_name(binary.name))
                if change in ("other", "stop"):
                    proc = Path("/proc") / str(child.pid)
                    children = proc / "task" / str(child.pid) / "children"
                    self.check_image(proc, worker, binary)
                    # Linux refuses exec of a file open for writing. The
                    # worker must start from its sealed copy instead.
                    with worker.open("r+b"):
                        child.stdin.write(b"?")
                        expect(b"Worker ready.\n")
                    pid, = children.read_text().split()
                    self.check_confined(int(pid), status(proc))
                    worker.unlink()
                    child.stdin.write(b"!" if change == "other" else b".")
                    expect(b"Worker dropped.\n")
                    # Check before the parent exits: exit would close any
                    # leaked pipes and orphan a child it forgot to reap.
                    self.assertEqual(children.read_text().strip(), "", "worker not reaped")
                    self.assertEqual(set(os.listdir(proc / "fd")), {"0", "1", "2"})
                    end = (b"Highlight received.\n" if change == "other" else
                           b"Highlights unavailable. Cancelled.\n") + b"Trial finished.\n"
                else:
                    end = (b"Highlights unavailable. The worker changed before startup.\n"
                           b"Trial finished.\n")
                output, _ = child.communicate(b"." if change == "cancel" else b"!", timeout=15)
                self.assertEqual(child.returncode, 0)
                self.assertEqual(output, end)
            finally:
                if child.returncode is None:
                    child.kill()
                if not worker.exists():
                    shutil.copy(binary, worker)

    def test_ready_worker(self):
        component = Path(__file__).with_name("friends.wat").read_bytes()
        packet = len(component).to_bytes(4, "little") + component
        binary = os.environ["LALIA_HIGHLIGHT_WORKER"]
        parent = status(Path("/proc/self"))
        self.assertFalse(int(parent["CapEff"], 16) & (1 << 24),
                         "run this test without CAP_SYS_RESOURCE")
        # This child cannot raise its inherited hard address-space limit
        # to the worker's required value. The file description is shared:
        # its offset tells us whether even the length was read on failure.
        limit = ("import os,resource,sys; limit=255<<20; "
                 "resource.setrlimit(resource.RLIMIT_AS,(limit,limit)); "
                 "os.execv(sys.argv[1],sys.argv[1:])")
        with tempfile.TemporaryFile(buffering=0) as data:
            data.write(packet)
            data.seek(0)
            result = subprocess.run([sys.executable, "-I", "-c", limit, binary],
                                    env={}, cwd="/", stdin=data, capture_output=True, timeout=5)
            self.assertEqual(result.returncode, 1)
            self.assertEqual((result.stdout, result.stderr), (b"", b""))
            self.assertEqual(data.tell(), 0, "read input before confinement")

        # One atomic write fits even if the worker never reads its input.
        self.assertLessEqual(len(packet), select.PIPE_BUF)
        # Deliberately pass an extra descriptor across exec. A normal
        # close-on-exec pipe wouldn't exercise the worker's close_range.
        read, write = os.pipe()
        with (
            os.fdopen(read, "rb", buffering=0) as closed,
            os.fdopen(write, "wb") as extra,
            subprocess.Popen([binary], env={}, cwd="/", stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                             pass_fds=(extra.fileno(),), bufsize=0) as child,
        ):
            try:
                extra.close()
                self.assertTrue(select.select([child.stdout], [], [], 5)[0], "no confinement acknowledgement")
                self.assertEqual(child.stdout.read(1), b"A")
                self.check_confined(child.pid, parent)
                self.assertEqual(child.stdin.write(packet), len(packet))
                self.assertTrue(select.select([child.stdout], [], [], 5)[0], "no handshake")
                self.assertEqual(child.stdout.read(1), b"S")
                os.set_blocking(closed.fileno(), False)
                self.assertEqual(closed.read(1), b"", "worker kept an inherited descriptor")
                self.check_confined(child.pid, parent)
                draw = bytes.fromhex("8b 60 00 00 00 f4 81 04 80 01 40 80 83 64") + b"film\xf4\xf4"
                reduce = bytes.fromhex("82 01 81 84 01 41 f6 01 f4")
                turns = (len(draw).to_bytes(4, "little") + draw
                         + (0x40000000 | len(reduce)).to_bytes(4, "little") + reduce)
                output, _ = child.communicate(turns, timeout=5)
                self.assertEqual(output, bytes.fromhex(
                    "08 00 00 00 83 81 81 81 81 04 40 f6 03 00 00 00 82 80 80"))
                self.assertEqual(child.returncode, 0)
            finally:
                if child.returncode is None:
                    child.kill()


if __name__ == "__main__":
    unittest.main()
