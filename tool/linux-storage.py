"""Measure fresh Linux app launches against disposable synthetic profiles."""

import argparse
from contextlib import ExitStack
from hashlib import sha256
from importlib import import_module
import json
import mmap
import os
from pathlib import Path
import shutil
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
        result = dict(profile=source.name, cache="dropped" if cold else "warm", run=run)
        start = monotonic_ns()
        with child([bundle / "lalia"], stdin=subprocess.PIPE, env=settings) as app:
            stages = iter(["chat", "usable", "window", "older", "latest"])
            previous = start
            for line in app.stdout:
                if not line.startswith("storage: "):
                    continue
                now = monotonic_ns()
                stage = line.split()[1]
                if stage != next(stages):
                    raise RuntimeError("unexpected app progress")
                origin = start if stage in ("chat", "usable", "window") else previous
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


def search(bundle, env, source, count, run, oracle):
    chat = "#discord-987654321-123"
    prefix = "discord:987654321:123:"
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"]) as folder:
        profile = shutil.copytree(source, Path(folder) / "copy")
        prepare(profile, cold=False)
        with child([bundle / "lalia-peer", profile], stdin=subprocess.PIPE, env=env) as peer:
            def receive():
                view = json.loads(peer.stdout.readline())
                if view.get("error") or view.get("network_read_only"):
                    raise RuntimeError("synthetic history unavailable")
                return view

            seq = 0

            def request(op, **fields):
                nonlocal seq
                seq += 1
                print(json.dumps(dict(op=op, seq=seq, **fields)), file=peer.stdin, flush=True)
                while (view := receive()).get("seq") != seq:
                    pass
                return view

            view = request("snapshot", discord_channels=[])
            while view.get("discord_preparing"):
                view = receive()
            if view["discord_channels"][chat]["count"] != count:
                raise RuntimeError("wrong synthetic directory")
            for query, literal in (("hit", "the"), ("miss", "!")):
                digest = sha256()
                hits = checked = 0
                start = monotonic_ns()
                page = request("history-search", chat=chat, literal=literal)["history_search"]
                first = monotonic_ns()
                generation = page["generation"]
                while True:
                    if page["chat"] != chat or page["generation"] != generation or page["unavailable"]:
                        raise RuntimeError("search changed or lost coverage")
                    for key in page["hits"]:
                        if not key.startswith(prefix):
                            raise RuntimeError("hit in another channel")
                        digest.update(int(key[len(prefix):]).to_bytes(8, "big"))
                        hits += 1
                    if page["coverage"] == "complete":
                        break
                    if page["coverage"] != "more" or page["checked"] <= checked:
                        raise RuntimeError("search stopped advancing")
                    checked = page["checked"]
                    page = request("history-search", more=page["next"])["history_search"]
                elapsed = monotonic_ns() - start
                if page["checked"] != count or [digest.hexdigest(), hits] != oracle[query]:
                    raise RuntimeError("search diverged from synthetic generator")
                print(json.dumps(dict(profile=source.name, query=query, run=run,
                                      first_page_ms=round((first - start) / 1e6, 3),
                                      complete_ms=round(elapsed / 1e6, 3),
                                      peer=memory(peer.pid))), flush=True)
            peer.stdin.close()
            for line in peer.stdout:
                if json.loads(line).get("error"):
                    raise RuntimeError("peer failed on close")
            if peer.wait():
                raise RuntimeError("search failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("--oracle", type=Path,
                        help="also measure peer search against synthetic_search_oracle output")
    args = parser.parse_args()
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
                for run in range(1, 4):
                    for cold in (True, False):
                        measure(bundle, env, source, count, cold, run)
                if oracle is not None:
                    for run in range(1, 4):
                        search(bundle, env, source, count, run, oracle[name])


if __name__ == "__main__":
    main()
