"""Measure fresh Linux app launches against disposable synthetic profiles."""

import argparse
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from time import monotonic_ns

child = import_module("linux-player").child


def prepare(profile, cold):
    files = [p for p in profile.rglob("*") if p.is_file() and p.stat().st_size]
    for path in files:
        with path.open("rb") as src:
            os.fsync(src.fileno())
            if cold:
                os.posix_fadvise(src.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            else:
                while src.read(1024 * 1024):
                    pass
    pages = int(os.sysconf("SC_PAGE_SIZE"))
    total = sum((p.stat().st_size + pages - 1) // pages for p in files)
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


def peer_pid(parent, binary):
    children = set()
    for path in Path(f"/proc/{parent}/task").glob("*/children"):
        try:
            children.update(path.read_text().split())
        except FileNotFoundError:
            pass
    peer, = [pid for pid in children if Path(f"/proc/{pid}/exe").resolve() == binary]
    return peer


def measure(bundle, env, source, count, cold, run):
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"]) as folder:
        profile = Path(folder) / "copy"
        shutil.copytree(source, profile)
        prepare(profile, cold)
        settings = dict(env, LALIA_STORAGE_COPY=str(profile), LALIA_STORAGE_ROWS=str(count))
        result = dict(profile=source.name, cache="dropped" if cold else "warm", run=run,
                      mode=env.get("LALIA_STORAGE_TRIAL", "replay"))
        start = monotonic_ns()
        with child([bundle / "lalia"], stdin=subprocess.PIPE, env=settings) as app:
            stages = iter(["usable", "window", "older", "latest"])
            previous = start
            for line in app.stdout:
                if not line.startswith("storage: "):
                    continue
                now = monotonic_ns()
                stage = line.split()[1]
                if stage != next(stages):
                    raise RuntimeError("unexpected app progress")
                origin = start if stage in ("usable", "window") else previous
                result[stage + "_ms"] = round((now - origin) / 1e6, 3)
                previous = now
                if stage == "latest":
                    result["peer"] = memory(peer_pid(app.pid, bundle / "lalia-peer"))
                    result["flutter"] = memory(app.pid)
                    app.stdin.write("sampled\n")
                    app.stdin.flush()
            if app.wait() or "peer" not in result:
                raise RuntimeError("incomplete app measurement")
        print(json.dumps(result), flush=True)


def checkpoint(bundle, env, source):
    # Preparation can itself be expensive. Measure this peer's high water
    # mark in isolation, not the maximum of all previous app launches.
    peer = bundle / "lalia-peer"
    settings = dict(env, LALIA_STORAGE_TRIAL="prepare", LALIA_STORAGE_COPY=str(source))
    with tempfile.TemporaryFile(dir=env["TMPDIR"]) as output:
        start = monotonic_ns()
        pid = os.posix_spawn(peer, [peer, source], settings,
                             file_actions=[(os.POSIX_SPAWN_DUP2, output.fileno(), 1)])
        _, status, usage = os.wait4(pid, 0)
        elapsed = (monotonic_ns() - start) / 1e6
        if os.waitstatus_to_exitcode(status):
            raise RuntimeError("checkpoint preparation failed")
        output.seek(0)
        sizes = json.load(output)
    if source.name == "intermediate":
        sizes = {}
    print(json.dumps(dict(sizes, profile=source.name, prepare_ms=round(elapsed, 3),
                          prepare_peak_kib=usage.ru_maxrss)), flush=True)


def search(bundle, env, source, count, run, oracle):
    expected = []
    for mode in ("scan-replay", "scan"):
        prepare(source, cold=False)
        settings = dict(env, LALIA_STORAGE_COPY=str(source), LALIA_STORAGE_TRIAL=mode)
        with child([bundle / "lalia-peer", source], stdin=subprocess.PIPE, env=settings) as peer:
            for i, query in enumerate(("hit", "miss")):
                data = json.loads(peer.stdout.readline())
                data["peer"] = memory(peer.pid)
                peer.stdin.write("sampled\n")
                peer.stdin.flush()
                if data.pop("candidates") != count:
                    raise RuntimeError("incomplete search coverage")
                evidence = (data.pop("digest"), data["hits"], data["body_bytes"])
                if oracle is not None and list(evidence) != oracle[query]:
                    raise RuntimeError("search diverged from synthetic generator")
                if mode == "scan-replay":
                    expected.append(evidence)
                elif expected[i] != evidence:
                    raise RuntimeError("search diverged from full replay")
                if source.name == "intermediate":
                    for key in ("hits", "body_bytes", "decoded_bytes"):
                        del data[key]
                print(json.dumps(dict(data, profile=source.name, mode=mode, query=query,
                                      run=run)), flush=True)
            if peer.wait():
                raise RuntimeError("search failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("--checkpoint", action="store_true",
                        help="prepare and measure a read-only storage-trial build")
    parser.add_argument("--search", action="store_true",
                        help="compare warm literal scans after checkpoint timings")
    parser.add_argument("--oracle", type=Path,
                        help="also verify both scans against synthetic_search_oracle output")
    args = parser.parse_args()
    if args.search and not args.checkpoint:
        parser.error("--search requires --checkpoint")
    if args.oracle and not args.search:
        parser.error("--oracle requires --search")
    oracle = json.loads(args.oracle.read_bytes()) if args.oracle else None
    bundle = args.bundle.resolve()
    # Warm only this private benchmark bundle. Library and OS caches
    # outside it are left to the host.
    prepare(bundle, cold=False)
    targets = {"million": 1_000_000}
    if "LALIA_STORAGE_SMOKE" in os.environ:
        targets = {"smoke": 1000}
    elif "LALIA_STORAGE_INTERMEDIATE" in os.environ:
        targets["intermediate"] = int(os.environ["LALIA_STORAGE_INTERMEDIATE"])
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
            for name, count in targets.items():
                source = args.fixtures / name
                if args.checkpoint:
                    source = shutil.copytree(source, Path(root, name))
                    checkpoint(bundle, env, source)
                    env["LALIA_STORAGE_TRIAL"] = "browse"
                for run in range(1, 4):
                    for cold in (True, False):
                        measure(bundle, env, source, count, cold, run)
                if args.search:
                    for run in range(1, 4):
                        search(bundle, env, source, count, run,
                               oracle[name] if oracle is not None else None)


if __name__ == "__main__":
    main()
