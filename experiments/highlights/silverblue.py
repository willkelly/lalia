"""Run the unpacked private trial as an ordinary user: python3 -I silverblue.py."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time


APP = "lalia-app"
WORKER = "lalia-highlight-worker"
FILES = (APP, WORKER, "LICENSE", "RUST-LIBRARY.html", "NOTICES.txt", "silverblue.py",
         "Cargo.lock", "friends.wat")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inventory(folder):
    return "".join(f"{digest(folder / name)}  {name}\n" for name in FILES)


def verify(folder):
    names = {*FILES, "SHA256SUMS"}
    if (set(p.name for p in folder.iterdir()) != names
            or any((folder / n).is_symlink() or not (folder / n).is_file() for n in names)
            or inventory(folder) != (folder / "SHA256SUMS").read_text()):
        raise ValueError("unexpected files or digest mismatch")


def policy():
    for name, file in (("SELinux", "/sys/fs/selinux/enforce"),
                       ("vm.memfd_noexec", "/proc/sys/vm/memfd_noexec")):
        try:
            value = Path(file).read_text().strip()
            if name == "SELinux":
                value = {"0": "permissive", "1": "enforcing"}.get(value, value)
        except OSError as error:
            value = f"unavailable ({error.strerror})"
        print(name, value)


def denials(start):
    # Only report denials mentioning this experiment. Do not dump the journal.
    try:
        log = subprocess.run(
            ["/usr/bin/journalctl", "--no-pager", "--quiet", "-o", "cat", "--since", f"@{start}",
             "--grep", "(?i)denied.*lalia-(app|highlight)|lalia-(app|highlight).*denied"],
            capture_output=True, text=True, errors="replace")
    except OSError as error:
        print("Journal unavailable:", error.strerror)
        return
    if log.returncode or log.stderr:
        print("Journal query returned", log.returncode, "(no matches or access limited)")
    if not log.stdout.strip():
        print("No trial denials visible")
    for line in log.stdout.splitlines():
        # Avoid copying guest paths, command lines or user identifiers into logs.
        fields = re.findall(r"\{[a-z_ ]+\}|tclass=[a-z_]+|permissive=[01]", line)
        print("Trial denial:", " ".join(fields) or "no operation details")


def check(folder, label, *expected):
    try:
        result = subprocess.run([folder / APP], cwd="/", env={}, input="!", text=True,
                                capture_output=True, timeout=15)
    except (OSError, subprocess.TimeoutExpired) as error:
        print("FAIL", label, error)
        return False
    lines = result.stdout.splitlines()
    if result.returncode or lines != ["Trial ready.", *expected, "Trial finished."]:
        print("FAIL", label, result.returncode, lines, result.stderr.strip())
        return False
    print("PASS", label)
    return True


def main(folder):
    if os.geteuid() == 0:
        sys.exit("FAIL run as an ordinary user")
    policy()
    try:
        verify(folder)
    except (OSError, ValueError) as error:
        sys.exit(f"FAIL inventory: {error}")
    print("PASS inventory", digest(folder / WORKER))
    start = int(time.time())
    try:
        results = [check(folder, "friends.wat: film", "Worker verified.", "Highlight received.")]
        with tempfile.TemporaryDirectory(dir=folder, prefix="Moved trial ") as tmp:
            other = Path(tmp)
            shutil.copy(folder / APP, other / APP)
            results.append(check(other, "missing worker",
                                 "Highlights unavailable. The worker is missing or unreadable."))
            worker = Path(shutil.copy(folder / WORKER, other / WORKER))
            with worker.open("r+b") as stream:
                stream.seek(-1, os.SEEK_END)
                last = stream.read(1)
                stream.seek(-1, os.SEEK_END)
                stream.write(bytes([last[0] ^ 1]))
            results.append(check(other, "changed worker",
                                 "Highlights unavailable. The worker does not match this build."))
    except OSError as error:
        sys.exit(f"FAIL preparing temporary installation: {error.strerror}")
    finally:
        denials(start)
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main(Path(__file__).resolve().parent))
