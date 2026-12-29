"""Offscreen Linux sink comparison, only in an authorised quiet slot.

Build the release CMake target video_probe and, with the pinned toolchain,
cargo build --frozen --release -p lalia-screen --features drawn --example gpu_replay
Pass the executable, target/release/examples/libgpu_replay.so and an empty
scratch directory. Redirect stdout to JSONL. EGL uses the system driver.

The legacy case reproduces eager RGBA before the film clock / share feed.
Both cases call the real texture callback at up to 60 Hz without Flutter
composition or audio. Upload counts are submissions, not display scanout.
VmHWM includes setup. DRM figures are sampled per memory region, where the
driver reports them. Optional energy is the specified domain, not app power.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import time


def fixtures(folder, cases):
    for name, size, codec, fmt in (
        ("avc", "1920x1080", "libx264", "yuv420p"),
        ("avc4k", "3840x2160", "libx264", "yuv420p"),
        ("hevc10", "1920x1080", "libx265", "yuv420p10le"),
        ("uhd10", "3840x2160", "libx265", "yuv420p10le"),
    ):
        if name not in cases:
            continue
        clip, film = folder / f"{name}-clip.mp4", folder / f"{name}.mp4"
        ffmpeg = ["ffmpeg", "-nostdin", "-v", "error", "-n"]
        options = (["-x265-params", "pools=none:frame-threads=4:log-level=error"]
                   if codec == "libx265" else ["-threads", "4"])
        subprocess.run([*ffmpeg, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=30",
                        "-t", "3", "-pix_fmt", fmt, "-c:v", codec, "-preset", "fast",
                        *options, "-colorspace", "bt709", "-color_range", "tv", clip], check=True)
        subprocess.run([*ffmpeg, "-stream_loop", "23", "-i", clip, "-c", "copy", film],
                       check=True)
        yield name, film


def drm_bytes(root, node):
    """Only this process's DRM clients. Dup'd handles share a client ID."""
    totals = {}
    clients = set()
    units = {"B": 1, "KiB": 1024, "MiB": 1024 ** 2}
    try:
        for fd in (root / "fd").iterdir():
            try:
                if os.readlink(fd) != node:
                    continue
                info = (root / "fdinfo" / fd.name).read_text()
            except FileNotFoundError:
                continue
            client = re.search(r"^drm-client-id:\s*(\d+)", info, re.M)
            if not client or client[1] in clients:
                continue
            clients.add(client[1])
            for label, count, unit in re.findall(
                    r"^drm-((?:memory|resident)-[\w-]+):\s*(\d+) (B|KiB|MiB)$", info, re.M):
                totals[label] = totals.get(label, 0) + int(count) * units[unit]
    except OSError:
        return None
    return totals or None


def cpu(stat):
    name, rest = stat.split("(", 1)[1].rsplit(")", 1)
    fields = rest.split()
    return name, int(fields[11]) + int(fields[12])


def snapshot(pid, energy):
    root = Path(f"/proc/{pid}")
    now = time.monotonic()
    _, total = cpu((root / "stat").read_text())
    threads = {}
    for thread in (root / "task").iterdir():
        try:
            name, ticks = cpu((thread / "stat").read_text())
        except FileNotFoundError:
            continue
        threads[f"{thread.name}:{name}"] = ticks
    peak = int((root / "status").read_text().split("VmHWM:")[1].split()[0])
    try:
        joules = int(energy.read_text()) / 1e6 if energy else None
    except OSError:
        joules = None
    return now, total, threads, peak, joules


def measure(args, case, media, mode, view):
    command = [args.probe, "--offscreen", case, mode, view, media]
    env = dict(os.environ, LALIA_RENDER_NODE=args.render_node, GST_REGISTRY_1_0=str(args.work / "gst"))
    with subprocess.Popen(command, stdout=subprocess.PIPE, stdin=subprocess.PIPE,
                          env=env, text=True) as child:
        try:
            gpu_peak = {}

            def marker():
                values = [int(s) for s in child.stdout.readline().split()]
                if len(values) != 4:
                    raise RuntimeError(f"missing probe counters: {command}")
                return values

            def memory():
                regions = drm_bytes(Path(f"/proc/{child.pid}"), args.render_node)
                for region, size in (regions or {}).items():
                    gpu_peak[region] = max(gpu_peak.get(region, 0), size)

            first = marker()
            start, ticks0, before, _, e0 = snapshot(child.pid, args.energy_uj)
            memory()
            for _ in range(5):
                marker()
                memory()
            last = marker()
            end, ticks1, after, peak, e1 = snapshot(child.pid, args.energy_uj)
            memory()
            child.stdin.write("\n")
            child.stdin.flush()
            if child.wait():
                raise RuntimeError(f"probe failed: {command}")
        finally:
            if child.returncode is None:
                child.kill()
    seconds = end - start
    delivered, dropped, uploads, planes = [a - b for a, b in zip(last, first)]
    if not delivered or not 59 <= seconds <= 61:
        raise RuntimeError("incomplete measurement")
    if (view == "hidden" and uploads) or (view == "visible" and not uploads):
        raise RuntimeError("wrong visibility")
    if view == "visible" and (planes != (uploads if mode == "planes" else 0)):
        raise RuntimeError(f"unexpected conversion path: {planes} of {uploads}")
    ticks = os.sysconf("SC_CLK_TCK")
    thread_seconds = {key: (count - before.get(key, 0)) / ticks
                      for key, count in after.items()}
    return dict(case=case, mode=mode, view=view, node=args.render_node,
                seconds=seconds, peak_rss_kib=peak, sampled_peak_drm_bytes=gpu_peak or None,
                delivered=delivered, sink_drops=dropped if case != "share" else None,
                due_minus_delivered=60 * (60 if case == "share" else 30) - delivered,
                uploads=uploads, plane_draws=planes, delivered_minus_uploads=delivered - uploads,
                process_cpu_seconds=(ticks1 - ticks0) / ticks, cpu_seconds=thread_seconds,
                cpu_percent={key: 100 * value / seconds for key, value in thread_seconds.items()},
                lost_threads=sorted(before.keys() - after.keys()),
                watts=(e1 - e0) / seconds if None not in (e0, e1) and e1 >= e0 else None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quiet-slot-confirmed", required=True, action="store_true")
    parser.add_argument("--render-node", required=True)
    parser.add_argument("--case", action="append", choices=["avc", "avc4k", "hevc10", "uhd10", "share"])
    parser.add_argument("--energy-uj", type=Path, help="authorised energy counter, if available")
    for name in ("probe", "replay", "work"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    if not re.fullmatch(r"/dev/dri/renderD[0-9]+", args.render_node):
        parser.error("expected the assigned /dev/dri/renderD… path")
    if list(Path("/dev/dri").glob("renderD*")) != [Path(args.render_node)]:
        parser.error("expose only the assigned render node in this namespace")
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "PULSE_SERVER"):
        os.environ.pop(key, None)
    args.work = args.work.resolve()
    args.work.mkdir(exist_ok=True)
    if any(args.work.iterdir()):
        parser.error("work must be empty")
    subprocess.run([args.probe, "--bars"], check=True,
                   env=dict(os.environ, LALIA_RENDER_NODE=args.render_node,
                            GST_REGISTRY_1_0=str(args.work / "gst")))
    selected = args.case or ["avc", "avc4k", "hevc10", "uhd10", "share"]
    cases = list(fixtures(args.work, selected))
    if "share" in selected:
        cases.append(("share", args.replay.resolve()))
    for run in range(3):
        for name, media in cases:
            for view in ("visible", "hidden"):
                for mode in (("planes", "rgba") if run % 2 else ("rgba", "planes")):
                    print(json.dumps(dict(run=run + 1, **measure(args, name, media, mode, view))),
                          flush=True)


if __name__ == "__main__":
    main()
