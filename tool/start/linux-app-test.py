#!/usr/bin/env python3
"""The packed Linux app under its starter: good and bad first runs of further versions.

    python3 tool/start/linux-app-test.py ARCHIVE PROFILE_TOOL OUT

It needs DISPLAY, openbox, xdotool, wmctrl and ImageMagick. ARCHIVE is lalia-linux.tar.gz.
OUT is a new folder: it gets the pictures and the output. The profiles are made
up here and local only, so nothing is contacted. linux-test.py has the rules of the starter alone.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time


class Trial:
    def __init__(self, archive, tool, out):
        out.mkdir(parents=True)
        self.archive, self.tool, self.out = archive, tool, out
        home = out / "home"
        home.mkdir()
        self.profile = home / ".local/share/lalia-profiles/default"
        # start.sh shows its window with this, and nobody is here to close a real one.
        self.said = home / "said"
        shown = home / "bin/zenity"
        shown.parent.mkdir()
        shown.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$HOME/said"\n')
        shown.chmod(0o755)
        self.env = {**os.environ, "PATH": f"{shown.parent}:{os.environ['PATH']}", "HOME": str(home), "XDG_DATA_HOME": "", "LALIA_V2_LOCAL_ONLY": "1"}
        self.versions = out / "a place/lalia/versions"
        self.unpack()

    def unpack(self):
        with tarfile.open(self.archive) as tar:
            tar.extractall(self.versions.parents[1], filter="data")

    def mark(self, version, name):
        return self.versions / f"{version}.{name}"

    def marks(self):
        # Version numbers have no leading zeroes. Count digits first so 9 precedes 10.
        names = (path.name for path in self.versions.iterdir() if path.is_file())
        return sorted(names, key=lambda name: (len(name.partition(".")[0]), name))

    def copy(self, old, new):
        """A further version that somebody has unpacked or loaded."""
        shutil.copytree(self.versions / str(old), self.versions / str(new))
        self.mark(new, "chosen").touch()

    def start(self, **env):
        with open(self.out / "output.txt", "ab") as output:
            return subprocess.Popen([self.versions.parent / "lalia"], env=self.env | env, stdout=output, stderr=output)

    def picture(self, name):
        subprocess.run(["import", "-window", "root", self.out / f"{name}.png"], check=True)

    def until(self, what, done):
        end = time.monotonic() + 60
        while not (found := done()):
            if time.monotonic() > end:
                self.picture("failure")
                raise SystemExit(f"FAILED: no {what} within 60 s. The marks: {self.marks()}")
            time.sleep(0.1)
        return found

    def join(self, profile):
        """A made-up network of one, so that the app opens its chats."""
        shutil.rmtree(profile, ignore_errors=True)
        profile.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run([self.tool, "create", profile, "Anna"], stdout=subprocess.DEVNULL, check=True)

    def full_disk(self):
        """/dev/shm, which is small in a container. None if filling it would take too much memory."""
        folder = Path(tempfile.mkdtemp(dir="/dev/shm"))
        self.join(folder / "lalia-profiles/default")
        room = os.statvfs(folder)
        if room.f_bavail * room.f_frsize > 1 << 30:
            shutil.rmtree(folder)
            return None
        with open(folder / "filler", "wb") as filler:
            os.posix_fallocate(filler.fileno(), 0, room.f_bavail * room.f_frsize)
        return folder

    def runs(self, version):
        wanted = self.versions / f"{version}/lalia-app"
        for process in Path("/proc").glob("[0-9]*"):
            try:
                if (process / "exe").resolve() == wanted.resolve():
                    return True
            except OSError:
                pass  # It has just ended, or belongs to somebody else.
        return False

    def windows(self):
        found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Lalia$"],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        return found.stdout.split()

    def close(self, version, name):
        window, = self.until(f"window of version {version}", lambda: self.runs(version) and self.windows())
        self.until(f"drawn window of version {version}", lambda: self.drawn(window))
        self.picture(name)
        subprocess.run(["wmctrl", "-i", "-c", window], check=True)
        self.until(f"end of version {version}", lambda: not self.runs(version))

    def drawn(self, window):
        colors = subprocess.run(["import", "-window", window, "-format", "%k", "info:"], stdout=subprocess.PIPE, text=True)
        return int(colors.stdout or 0) > 20


def same(what, found, wanted):
    if found != wanted:
        raise SystemExit(f"FAILED: {what}: {found} instead of {wanted}")
    print(f"{what}: {found}", flush=True)


def advises(trial, version, what, wanted, change, **env):
    """What start.sh says about a version after CHANGE, on the screen and in the log."""
    broken = trial.out / "broken"
    shutil.copytree(trial.versions / str(version), broken)
    change(broken)
    trial.said.write_text("")
    print(f"Trying {what}", flush=True)
    done = subprocess.run(["sh", broken / "start.sh"], cwd=trial.out, env=trial.env | env, stdout=subprocess.DEVNULL,
                          stderr=subprocess.PIPE, text=True, timeout=60)
    shutil.rmtree(broken)
    log = (trial.profile.parent / "default-log.txt").read_text()
    for place, text in (("window", trial.said.read_text()), ("output", done.stderr), ("log", log.rpartition("not started")[2])):
        if wanted not in text:
            raise SystemExit(f"FAILED: {what}: the {place} has not {wanted!r} but:\n{text}")
    same(f"{what} ends with", done.returncode, 1)


def without_gtk(app):
    """The loader looks for a GTK that no system has."""
    program = app / "lalia-app"
    code = program.read_bytes()
    assert b"libgtk-3.so.0\0" in code
    program.write_bytes(code.replace(b"libgtk-3.so.0\0", b"libgtk-9.so.0\0"))


def own_libraries(app):
    """Those that the loader finds in the app itself."""
    said = subprocess.run(["/lib64/ld-linux-x86-64.so.2", "--list", app / "lalia-app"], stdout=subprocess.PIPE, text=True, check=True)
    return sorted(Path(path).name for path in re.findall(r"=> (.+) \(0x", said.stdout) if path.startswith(f"{app}/"))


def cut_short(app):
    os.truncate(app / "lalia-app", 4096)


def refuses(trial, first, newer, what, folder):
    process = trial.start(XDG_DATA_HOME=str(folder))
    name = what.replace(" ", "-")
    trial.close(newer, f"{name}-new")
    trial.close(first, f"{name}-old")
    same(f"{what} ends with", process.wait(60), 75)


def main(trial):
    first, = [int(path.name) for path in trial.versions.iterdir() if path.is_dir()]
    second, third, fourth, fifth = range(first + 1, first + 5)
    same("a download brings", trial.marks(), [f"{first}.chosen"])
    process = trial.start()
    trial.until("mark of a good run", trial.mark(first, "opened").exists)
    trial.close(first, "first")
    same("the first run ends with", process.wait(60), 0)
    process = trial.start()
    trial.until("app in place of the starter", lambda: os.readlink(f"/proc/{process.pid}/exe").endswith("/lalia-app"))
    trial.close(first, "again")
    same("the second run ends with", process.wait(60), 0)

    trial.join(trial.profile)
    ours, system = "Lalia is not complete.", "sudo apt install libgtk-3-0"
    advises(trial, first, "no GTK 3", system, without_gtk)
    names = own_libraries(trial.versions / str(first))
    if not {"libflutter_linux_gtk.so", "libgstreamer-1.0.so.0"} <= {*names}:
        raise SystemExit(f"FAILED: the app needs other libraries of ours now: {names}")
    # Even libraries first opened later must be in the download.
    version = trial.versions / str(first)
    shipped = sorted(p.relative_to(version) for p in version.rglob("*.so*") if p.is_file())
    for path in shipped:
        advises(trial, first, f"no {path}", ours, lambda app: (app / path).unlink())
    # A system copy can stand in even when ours is present. Use another
    # file with the same name, so this works on a bare system too.
    other = trial.out / "other libraries"
    other.mkdir()
    plugin = "liburl_launcher_linux_plugin.so"
    shutil.copy(version / "lib" / plugin, other)
    advises(trial, first, f"another {plugin}", ours, lambda app: None, LD_LIBRARY_PATH=str(other))
    advises(trial, first, "relative library path", ours, lambda app: None,
            LD_LIBRARY_PATH=other.name)
    # A preload can satisfy a dependency by its SONAME alone. LD_PRELOAD
    # splits on spaces, so use a relative name in the controlled test folder.
    alias = trial.out / "another-name.so"
    shutil.copy(version / "lib/libgstreamer-1.0.so.0", alias)
    advises(trial, first, "renamed preload", ours, lambda app: shutil.copy(alias, app),
            LD_PRELOAD="./another-name.so")
    advises(trial, first, "neither GTK 3 nor Flutter", ours,
            lambda app: (without_gtk(app), (app / "lib/libflutter_linux_gtk.so").unlink()))
    advises(trial, first, "a program cut short", ours, cut_short)
    advises(trial, first, "the Rust library cut short", ours,
            lambda app: os.truncate(app / "lib/liblalia_api.so", 16))
    trial.said.unlink()

    trial.copy(first, second)
    code = trial.versions / f"{second}/lib/libapp.so"
    code.write_bytes(code.read_bytes()[:4096])
    process = trial.start()
    trial.close(first, "after-a-crash")
    same("a crash leads back, which ends with", process.wait(60), 0)

    trial.copy(first, third)
    library = trial.versions / f"{third}/lib/libflutter_linux_gtk.so"
    library.unlink()
    process = trial.start()
    trial.close(first, "without-a-library")
    same("a missing library leads back, which ends with", process.wait(60), 0)
    same("windows about it", trial.said.read_text().count("Lalia is not complete."), 1)

    trial.copy(first, fourth)
    shutil.rmtree(trial.profile)
    trial.profile.write_text("not a folder")
    process = trial.start()
    trial.close(fourth, "no-profile-new")
    trial.close(first, "no-profile-old")
    same("a profile that nobody can open ends with", process.wait(60), 1)
    trial.profile.unlink()
    process = trial.start(DISPLAY=":4711", WAYLAND_DISPLAY="")
    same("no display ends with", process.wait(60), 1)
    # What only the system refuses is no fault of either: both end with 75, "try me again".
    # In /sys nobody can make a folder, root in a container neither.
    refuses(trial, first, fourth, "no right to write", Path("/sys"))
    if full := trial.full_disk():
        refuses(trial, first, fourth, "a full disk", full)
        shutil.rmtree(full)
    else:
        print("NOT CHECKED: a full disk, because /dev/shm is too large here", flush=True)
    trial.join(trial.profile)
    (trial.versions / f"{fourth}/start.sh").write_text("kill -KILL $$")
    process = trial.start()
    trial.close(first, "after-kill")
    same("a kill leads back, which ends with", process.wait(60), 0)
    # The first two were at fault. For the other ends nobody puts a version aside.
    failed = [f"{version}.failed" for version in (second, third)]
    same("marks", trial.marks(), [f"{first}.chosen", f"{first}.opened", *failed, f"{fourth}.chosen"])
    trial.mark(fourth, "chosen").unlink()

    trial.copy(first, fifth)
    process = trial.start()
    trial.until("mark of a good run", trial.mark(fifth, "opened").exists)
    process.terminate()
    same("SIGTERM to the starter ends with", process.wait(60), 0)
    same("the app is still there", trial.runs(fifth), False)
    print("GREEN: the packed app under its starter")


if __name__ == "__main__":
    manager = subprocess.Popen(["openbox"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    trial = Trial(*(Path(word).resolve() for word in sys.argv[1:]))
    try:
        main(trial)
    finally:
        manager.kill()
        manager.wait()
        # Only the pictures and the output are for people.
        shutil.rmtree(trial.versions.parents[1])
        shutil.rmtree(trial.env["HOME"])
