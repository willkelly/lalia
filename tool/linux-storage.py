"""Measure what a person waits for in the Linux app, on copies of a made-up profile."""

import argparse
from contextlib import ExitStack, closing
from datetime import date
from importlib import import_module
import json
import mmap
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
from time import monotonic_ns

child = import_module("linux-player").child


def prepare(profile, cold):
    files = [p for p in profile.rglob("*") if p.is_file() and p.stat().st_size]
    pages = int(os.sysconf("SC_PAGE_SIZE"))
    total = sum((p.stat().st_size + pages - 1) // pages for p in files)
    with ExitStack() as mappings:
        for path in files:
            with path.open("rb") as src:
                os.fsync(src.fileno())
                if cold:
                    os.posix_fadvise(src.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
                else:
                    # Fault every page into the process before checking the
                    # whole copy. Release all mappings before starting a timer.
                    data = mappings.enter_context(mmap.mmap(src.fileno(), 0, access=mmap.ACCESS_READ))
                    data[::pages]
        counts = subprocess.check_output(
            ["fincore", "-nr", "-o", "PAGES", *files], text=True)
    cached = sum(map(int, counts.split()))
    if cached != (0 if cold else total):
        raise ValueError(f"unexpected cache residency: {cached}/{total} pages")


def memory(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        name, _, value = line.partition(":")
        if name in ("VmRSS", "VmHWM"):
            size, unit = value.split()
            assert unit == "kB"
            fields[name] = int(size)
    return dict(rss_kib=fields["VmRSS"], peak_kib=fields["VmHWM"])


def measure(bundle, env, source, rebuild):
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"]) as folder:
        profile = Path(folder) / "copy"
        shutil.copytree(source, profile)
        if rebuild:
            # As after an update that shows entries in another way.
            with closing(sqlite3.connect(profile / "lalia.sqlite3")) as db, db:
                db.execute("UPDATE chats SET version=1")
        prepare(profile, cold=True)
        start = monotonic_ns()
        with child([bundle / "lalia"], env=dict(env, LALIA_STORAGE_COPY=str(profile))) as app:
            for line in app.stdout:
                if line.startswith("storage: lines"):
                    lines = (monotonic_ns() - start) // 1000
                elif line.startswith("storage: {"):
                    result = json.loads(line.removeprefix("storage: "))
                    result["memory"] = memory(app.pid)
                else:
                    print(line, end="", flush=True)
            if app.wait():
                raise RuntimeError("the measurement failed")
    if result["preparing"] and not rebuild:
        raise RuntimeError("the chats were prepared without being asked for")
    result["waits"]["start"] = [lines]
    return result


def summary(times):
    """Median, worst hundredth and worst, in milliseconds."""
    times = sorted(times)
    at = lambda part: round(times[min(int(len(times) * part), len(times) - 1)] / 1000, 1)
    return dict(n=len(times), median=at(0.5), p99=at(0.99), worst=at(1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("profile", type=Path, help="the reader that long_history made")
    parser.add_argument("results", type=Path, help="gets one line more")
    parser.add_argument("--commit", required=True)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--busy", action="store_true", help="measure although other work runs")
    args = parser.parse_args()
    load = os.getloadavg()[0]
    if load > 1 and not args.busy:
        parser.error(f"the computer is not quiet: load {load}")
    bundle = args.bundle.resolve()
    # Warm only this bundle. Other libraries are left to the host.
    prepare(bundle, cold=False)
    with closing(sqlite3.connect(args.profile / "lalia.sqlite3")) as db:
        entries, = db.execute("SELECT count(*) FROM entries").fetchone()
    cpu = next(line.partition(": ")[2].strip() for line in open("/proc/cpuinfo")
               if line.startswith("model name"))
    row = dict(date=date.today().isoformat(), commit=args.commit, cpu=cpu,
               load=load, entries=entries)
    with tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"]) as root:
        env = dict(os.environ, TMPDIR=root, HOME=root, XDG_RUNTIME_DIR=root,
                   GSETTINGS_BACKEND="memory", GDK_BACKEND="x11", GDK_SCALE="1",
                   LIBGL_ALWAYS_SOFTWARE="1", PULSE_SERVER=f"unix:{root}/no-pulse",
                   LALIA_RELAY="direct")
        with child(["Xvfb", "-displayfd", "1", "-screen", "0", "1280x720x24",
                    "-nolisten", "tcp"], env=env) as display, child(
                ["dbus-daemon", "--session", "--nofork", "--print-address",
                 f"--address=unix:dir={root}"], env=env) as bus:
            env["DISPLAY"] = ":" + display.stdout.readline().strip()
            env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
            env["AT_SPI_BUS_ADDRESS"] = subprocess.check_output([
                "dbus-send", "--session", "--print-reply=literal", "--dest=org.a11y.Bus",
                "/org/a11y/bus", "org.a11y.Bus.GetAddress",
            ], env=env, text=True).strip()
            for name, rebuild in ("rest", False), ("rebuild", True):
                runs = [measure(bundle, env, args.profile, rebuild) for _ in range(args.runs)]
                waits = {what: summary([t for run in runs for t in run["waits"][what]])
                         for what in runs[0]["waits"]}
                row[name] = dict(waits=waits, memory=[run["memory"] for run in runs])
                if rebuild:
                    row[name]["all_ready_s"] = [round(run["ready_us"] / 1e6, 1) for run in runs]
                    # If not, part of the waits belongs to a quiet app.
                    row[name]["outlasted_the_rest"] = [run["preparing"] for run in runs]
    line = json.dumps(row, ensure_ascii=False)
    print(line)
    with args.results.open("a") as results:
        print(line, file=results)


if __name__ == "__main__":
    main()
