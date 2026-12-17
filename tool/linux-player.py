#!/usr/bin/env python3
"""Run installed Flutter playback and voice checks on a private display."""

import argparse
from contextlib import contextmanager, nullcontext
import os
from pathlib import Path
import resource
import shutil
import signal
import struct
import subprocess
import sys
import tempfile


@contextmanager
def child(command, **kwargs):
    with subprocess.Popen(command, stdout=subprocess.PIPE,
                          text=True, **kwargs) as proc:
        try:
            yield proc
        finally:
            if proc.returncode is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


def stalled(_signum, _frame):
    raise RuntimeError("player did not finish within the smoke-test watchdog")


@contextmanager
def pulse_output(env, *, voice=False):
    # No default script (hardware discovery, restore modules, network),
    # no inherited PulseAudio configuration and no shared session daemon.
    scratch = env["TMPDIR"]
    private = dict(PATH=env["PATH"], HOME=scratch, TMPDIR=scratch,
                   XDG_RUNTIME_DIR=scratch, PULSE_RUNTIME_PATH=scratch,
                   DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={scratch}/no-system-bus")
    server = f"unix:{scratch}/native"
    capture = Path(scratch) / "monitor.raw"
    with child(["pulseaudio", "-n", "-C", "--daemonize=no", "--exit-idle-time=-1",
                "--high-priority=no", "--realtime=no", "--disable-shm",
                "--log-target=stderr", "--log-level=error",
                "-L", "module-null-sink sink_name=check rate=48000 channels=1",
                *(["-L", "module-null-sink sink_name=mic rate=48000 channels=1 format=float32le",
                   "-L", "module-suspend-on-idle timeout=1"]
                  if voice else []),
                "-L", "module-native-protocol-unix"],
               env=private, stdin=subprocess.PIPE) as daemon:
        # A CLI reply means startup completed and the socket is listening.
        daemon.stdin.write("list-sinks\n")
        daemon.stdin.flush()
        if not daemon.stdout.readline().startswith("2 " if voice else "1 "):
            raise RuntimeError("private PulseAudio sink failed to start")
        with child(["parec", "--server", server, "--device=check.monitor", "--raw",
                    "--channels=1", "--rate=48000", "--format=s16le",
                    "--latency-msec=20", capture], env=private) as monitor:
            active = dict(env, PULSE_SERVER=server, LALIA_EXPECT_AUDIO="available")
            if voice:
                yield dict(active, PULSE_SOURCE="mic.monitor", PULSE_SINK="check"), daemon
            else:
                yield active
            if monitor.poll() is not None:
                raise RuntimeError("PulseAudio monitor stopped during playback")
    # A device open or a pulsesink probe alone isn't playback. Require a
    # second's worth of signal, not dither or a click. The processed
    # voice tone passes through gain control, compression and centre pan.
    samples = struct.iter_unpack("<h", capture.read_bytes())
    threshold = 256 if voice else 4096
    loud = sum(abs(value) > threshold for value, in samples)
    if loud < 48000:
        raise RuntimeError(f"missing PulseAudio test tone: {loud} samples above threshold")
    print(f"PulseAudio null sink: {loud} samples above threshold", flush=True)


def generate(path, command):
    # Use the build shell's GStreamer modules but a scratch profile and
    # registry for the fixture generators too.
    env = dict(PATH=os.environ["PATH"], HOME=str(path.parent), TMPDIR=str(path.parent))
    for key in ("GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0"):
        if key in os.environ:
            env[key] = os.environ[key]
    subprocess.run(command, check=True, env=env)


def fixture(path, audio, frames, *, black_intro=False, wave="silence"):
    caps = "video/x-raw,framerate=25/1,width=160,height=90"
    # The paused readback must see both textures advance beyond preroll.
    video = ["videotestsrc", f"num-buffers={frames}", "!", caps]
    if black_intro:
        video = [
            "videotestsrc", "num-buffers=5", "pattern=black", "!", caps, "!", "join.",
            "videotestsrc", f"num-buffers={frames - 5}", "!", caps, "!", "join.",
            "concat", "name=join", "!", "identity", "single-segment=true",
        ]
    pipeline = [
        "gst-launch-1.0", "-q", "webmmux", "name=mux", "!", "filesink", f"location={path}",
        *video,
        "!", "vp8enc", "deadline=1", "!", "queue", "!", "mux.",
    ]
    if audio:
        pipeline.extend([
            "audiotestsrc", f"wave={wave}", "samplesperbuffer=480", f"num-buffers={audio}",
            "!", "audio/x-raw,rate=48000", "!", "vorbisenc", "!", "queue", "!", "mux.",
        ])
    generate(path, pipeline)


def skewed_fixture(path):
    # More than 10 MiB of compressed video before the first audio sample.
    # A paused video sink cannot drain the queue to let audio preroll.
    generate(path, [
        "gst-launch-1.0", "-q", "webmmux", "name=mux", "!", "filesink", f"location={path}",
        "videotestsrc", "num-buffers=75", "pattern=snow", "!",
        "video/x-raw,framerate=25/1,width=1280,height=720",
        "!", "vp8enc", "deadline=1", "target-bitrate=90000000", "threads=2",
        "!", "queue", "!", "mux.",
        "audiotestsrc", "timestamp-offset=2500000000", "wave=silence", "samplesperbuffer=480",
        "num-buffers=50", "!", "audio/x-raw,rate=48000", "!", "vorbisenc", "!", "queue", "!", "mux.",
    ])
    return str(path)


def codec_fixtures(root):
    for name, video, audio, extra in (
        ("H264-AAC.mp4", "libx264", "aac", []),
        ("HEVC-AC3.mkv", "libx265", "ac3",
         ["-x265-params", "pools=none:frame-threads=1:log-level=error"]),
        ("H264-EAC3.mkv", "libx264", "eac3", []),
        ("H264-FLAC.mkv", "libx264", "flac", []),
        ("MPEG4-MP3.avi", "mpeg4", "libmp3lame", []),
    ):
        path = root / name
        generate(path, [
            "ffmpeg", "-nostdin", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=25:duration=4",
            "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=4",
            "-c:v", video, "-threads", "2", *extra, "-c:a", audio, str(path),
        ])
        yield path


def lossless_fixture(path, source):
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", source,
        "-c:v", "libx264", "-threads", "2", "-crf", "0", str(path),
    ])


def border_fixture(path):
    # Every decoded 160x90 centre crop is identical, even though
    # testsrc2 keeps moving around the three colour bars.
    lossless_fixture(
        path,
        "testsrc2=size=320x180:rate=25:duration=4,"
        "drawbox=64:32:64:116:red:fill,drawbox=128:32:64:116:lime:fill,"
        "drawbox=192:32:64:116:blue:fill",
    )


def launch_probe(scratch, env, *, inherited):
    # Only this private handler knows the test scheme. No browser, desktop
    # session bus or user preferences are involved.
    root = Path(scratch)
    apps = root / "applications"
    apps.mkdir(exist_ok=True)
    env.update(XDG_DATA_HOME=scratch, XDG_CONFIG_HOME=scratch,
               LALIA_LAUNCH_PROBE="1")
    # Every wrapper override must be present even when the host had none.
    # Use an empty input method cache and keep the build shell's data paths.
    keys = Path(__file__).resolve().parents[1] / "app/linux/runner/launch-keys.txt"
    cache = root / "empty.cache"
    cache.touch()
    env["LALIA_PACKED"] = "1"
    expected = {}
    for key in keys.read_text().splitlines():
        if key in ("GUIX_LOCPATH", "XDG_DATA_DIRS"):
            env[key] = os.pathsep.join(filter(None, (env.get(key), scratch)))
        elif key == "GDK_PIXBUF_MODULE_FILE":
            env[key] = env.get("GUIX_GDK_PIXBUF_MODULE_FILES", "").split(":")[0] or str(cache)
        else:
            env[key] = str(cache)
        saved = "LALIA_HOST_" + key
        env.pop(saved, None)
        expected[key] = None
        if inherited:
            env[saved] = expected[key] = "" if key == "GUIX_LOCPATH" else f"host {key}"
        expected[saved] = None
    expected["LALIA_PACKED"] = None
    for key, value in (("IBUS_ENABLE_SYNC_MODE", "0"), ("IBUS_DISABLE_SNOOPER", "")):
        if inherited:
            env[key] = value
        else:
            env.pop(key, None)
        expected[key] = env.get(key)
    handler = root / "handler.py"
    handler.write_text(
        "import os, pathlib, sys\n"
        "if sys.argv[1:] == ['lalia-check:open'] and "
        f"all(os.getenv(k) == v for k, v in {expected!r}.items()):\n"
        "    pathlib.Path(__file__).with_name('launched').touch()\n"
        "else:\n"
        "    pathlib.Path(__file__).with_name('wrong-launch').touch()\n")
    (apps / "check.desktop").write_text(
        "[Desktop Entry]\nType=Application\nName=Lalia test\n"
        f'Exec="{sys.executable}" "{handler}" %u\n'
        "MimeType=x-scheme-handler/lalia-check;\n")
    (root / "mimeapps.list").write_text(
        "[Default Applications]\nx-scheme-handler/lalia-check=check.desktop;\n")


def check_pixels(env, paired=False, previous=None):
    # Sample the test card during playback. Mounting a Texture alone won't
    # notice a black surface, missing frames or a broken raster callback.
    data = subprocess.check_output(["xwd", "-silent", "-root"], env=env)
    # XWD header and palette followed by BGRX pixels.
    header = struct.unpack_from(">25I", data)
    if header[11] != 32 or header[7] != 0:
        raise RuntimeError("expected a 32-bit little-endian framebuffer")
    pixels = data[header[0] + 12 * header[19]:]
    def picture(x, y, width, height):
        start = y * header[12] + x * 4
        rows = range(start, start + height * header[12], header[12])
        return b"".join(pixels[i:i + width * 4] for i in rows)

    centre = header[4] // 2
    top = (header[5] - (270 if paired else 90)) // 2
    card = picture(centre - (240 if paired else 80), top, 160, 90)
    recording = paired and env.get("LALIA_CHECK_RECORDING") == "1"
    if paired:
        other = picture(centre + 80, top, 160, 90)
        # Compare the unscaled crops at rest, but measure motion across
        # the entire rendered scene, including action outside the centre.
        views = [picture(x, top + 90, 320, 180) for x in (centre - 320, centre)]
        if previous is not None:
            # The moving pictures need not be simultaneous, but each must
            # have advanced beyond their own previous picture.
            for player, (before, now) in enumerate(zip(previous, views), 1):
                if before == now:
                    raise RuntimeError(f"player {player}'s resumed picture is frozen")
            if not recording:
                check_colors(other)
        elif card != other:
            delta = [abs(a - b) for a, b in zip(card, other)]
            raise RuntimeError(f"different paused pictures: {sum(d != 0 for d in delta)} "
                               f"components differ, maximum delta {max(delta)}")
    if recording:
        if previous is None and card == card[:4] * (len(card) // 4):
            raise RuntimeError("uniform mid-point picture: cannot verify rendering")
    else:
        check_colors(card)
    return views if paired else card


def check_colors(card):
    counts = [0, 0, 0]
    for b, g, r in struct.iter_unpack("BBBx", card):
        if max(b, g, r) > 180 and b + g + r - max(b, g, r) < 100:
            counts[(b, g, r).index(max(b, g, r))] += 1
    if min(counts) < 100:
        raise RuntimeError(f"missing test card colors: {counts}")


def exercise(executable, env, check="player_check", capture="playing", *, fault=None):
    if fault:
        env = {**env, f"LALIA_CHECK_{fault.upper()}_HOST": "1"}
    with child([executable], env=dict(env, G_DEBUG="fatal-criticals"),
               stderr=subprocess.STDOUT if fault else None) as app:
        # Fail a silent runner even when no child exits to wake the reader.
        # Never use the watchdog to drive playback or establish progress.
        previous = signal.signal(signal.SIGALRM, stalled)
        # Additional transfer allowance for real recordings (one second
        # per MiB), independent of the playback and teardown watchdog.
        size = Path(env["LALIA_PLAYER_FIXTURE"]).stat().st_size
        signal.alarm(120 + (size >> 20))
        try:
            rendered = capture is None
            pictures = None
            next_capture = "resumed"
            passed = False
            expected_pts = None
            synced = controlled = stale = False
            resumed, ready = [], []
            for line in app.stdout:
                print(line, end="")
                if line.strip() == "watch_check: downloaded":
                    signal.alarm(120)
                if line.startswith(("player_check:", "watch_check:", "host_check:")) and not line.startswith(check):
                    raise RuntimeError(f"expected bundle built with -t tool/{check}.dart")
                if fault:
                    if fault == "freeze" and line.strip() == "watch_check: froze host preroll":
                        expected_pts = 0
                    if line.strip() == "watch_check: both in_sync":
                        synced = fault == "lag" or expected_pts == 0
                    if fault == "lag" and line.strip() == "watch_check: host delay control passed":
                        controlled = synced
                    if fault == "lag" and line.startswith("watch_check: advancing late host "):
                        expected_pts = int(line.split()[-1])
                        if not controlled or expected_pts <= 0:
                            raise RuntimeError("expected advancing host after passing delay control")
                    if line.startswith("watch_check: FAIL:"):
                        expected = ("watch_check: FAIL: Bad state: Displayed frame out of sync: "
                                    f"player 1 revision 2 PTS {expected_pts} ns; ")
                        if not synced or stale or expected_pts is None or not line.startswith(expected):
                            raise RuntimeError(f"unexpected {fault} failure")
                        stale = True
                    if line.strip() == "watch_check: paused":
                        raise RuntimeError(f"{fault} passed the first playback check")
                if capture is not None and line.strip() == f"{check}: {capture}":
                    paired = check == "watch_check"
                    pictures = check_pixels(env, paired=paired)
                    suffix = ".paused" if paired else ".checked"
                    Path(env["LALIA_PLAYER_FIXTURE"] + suffix).touch(exist_ok=False)
                    # Recordings can legitimately show a still. The watch
                    # check verifies copied frame timestamps during playback.
                    rendered = not paired or env.get("LALIA_CHECK_RECORDING") == "1"
                if line.startswith("host_check: native resume "):
                    resumed.append(int(line.split()[-1]))
                if line.startswith("host_check: playing ready "):
                    ready.append(int(line.split()[-1]))
                if line.strip() == f"watch_check: {next_capture}":
                    if pictures is None:
                        raise RuntimeError("resume without a paused test card")
                    pictures = check_pixels(env, paired=True, previous=pictures)
                    Path(env["LALIA_PLAYER_FIXTURE"] + "." + next_capture).touch(exist_ok=False)
                    rendered = next_capture == "advancing"
                    next_capture = "advancing"
                if line.strip() == f"{check}: PASS":
                    passed = True
            status = app.wait()
            if fault:
                if status != 1 or passed or not stale:
                    raise RuntimeError("expected stale host picture after both in_sync")
                return
            if status or not rendered or not passed:
                raise RuntimeError(f"{check} failed")
            if check == "host_check" and (len(set(ready)) != 2 or resumed != ready):
                raise RuntimeError(f"host preroll revisions {resumed}, ready {ready}")
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, previous)


def check_primary(executable, env):
    @contextmanager
    def owner(role):
        with child([executable], stdin=subprocess.PIPE,
                   env=dict(env, G_DEBUG="fatal-criticals", LALIA_PRIMARY_CHECK=role)) as client:
            for line in client.stdout:
                if line.strip() == "primary: ready":
                    yield client
                    return
            raise RuntimeError(f"PRIMARY: {role} client failed to claim")

    previous = signal.signal(signal.SIGALRM, stalled)
    signal.alarm(120)
    try:
        with owner("first") as first, owner("second") as second:
            for client in (first, second):
                client.communicate("check\n")
                if client.returncode:
                    raise RuntimeError("PRIMARY ownership check failed")
        print("GTK PRIMARY: pane replacement, release, double-click, composer paste "
              "and reread, external takeover and CLIPBOARD independence passed", flush=True)
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)


def main(bundle, watch, *, host=False, voice=False, media=()):
    with tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"]) as scratch:
        env = dict(os.environ, TMPDIR=scratch, HOME=scratch, XDG_RUNTIME_DIR=scratch,
                   GSETTINGS_BACKEND="memory", GDK_BACKEND="x11", GDK_SCALE="1",
                   LIBGL_ALWAYS_SOFTWARE="1", GST_REGISTRY=f"{scratch}/registry.bin")
        for key in list(env):
            if key.startswith("PULSE_"):
                del env[key]
        # Never probe the user's audio devices, even for codec preroll or
        # supplied recordings. Only the tone fixture gets a live socket.
        env.update(PULSE_SERVER=f"unix:{scratch}/no-pulse", ALSA_CONFIG_PATH="/dev/null",
                   GST_PLUGIN_FEATURE_RANK="oss4sink:NONE,osssink:NONE,pipewiresink:NONE,"
                   "jackaudiosink:NONE,openalsink:NONE,alsasink:NONE")
        for key in ("DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "NO_AT_BRIDGE",
                    "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME",
                    "LALIA_PRIMARY_CHECK", "LALIA_CHECK_RECORDING", "LALIA_CHECK_FREEZE_HOST",
                    "LALIA_CHECK_LAG_HOST",
                    "WAYLAND_DISPLAY", "XAUTHORITY", "GST_PLUGIN_SYSTEM_PATH", "GST_REGISTRY_1_0",
                    "GST_PLUGIN_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_PATH_1_0"):
            env.pop(key, None)
        with child(["Xvfb", "-displayfd", "1", "-screen", "0", "1280x720x24",
                    "-nolisten", "tcp"], env=env) as server:
            with server.stdout:
                display = server.stdout.readline().strip()
            if not display.isdecimal():
                raise RuntimeError("private display failed to start")
            env["DISPLAY"] = f":{display}"
            # Flutter embeds an AtkPlug. Require AT-SPI on this display's
            # own bus: without the bridge GTK gives Flutter a null plug ID.
            with child(["dbus-daemon", "--session", "--nofork", "--print-address",
                        f"--address=unix:dir={scratch}"],
                       env=env) as bus:
                env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
                if not env["DBUS_SESSION_BUS_ADDRESS"]:
                    raise RuntimeError("private session bus failed to start")
                env["AT_SPI_BUS_ADDRESS"] = subprocess.check_output([
                    "dbus-send", "--session", "--print-reply=literal", "--dest=org.a11y.Bus",
                    "/org/a11y/bus", "org.a11y.Bus.GetAddress",
                ], env=env, text=True).strip()
                if voice:
                    from importlib import import_module
                    import_module("linux-call").check(bundle, env)
                    return
                if watch or host:
                    path = Path(scratch) / "card.webm"
                    fixture(path, 0, 100, black_intro=True)
                    if host:
                        exercise(bundle / "lalia", dict(env, LALIA_PLAYER_FIXTURE=str(path)),
                                 "host_check", None)
                        return
                    exercise(bundle / "lalia", dict(env, LALIA_PLAYER_FIXTURE=str(path)),
                             "watch_check", "paused")
                    for fault in ("freeze", "lag"):
                        print(f"host {fault} (expect out-of-sync failure)", flush=True)
                        exercise(bundle / "lalia", dict(env, LALIA_PLAYER_FIXTURE=str(path)),
                                 "watch_check", None, fault=fault)
                    path = Path(scratch) / "border.mp4"
                    border_fixture(path)
                    exercise(bundle / "lalia", dict(env, LALIA_PLAYER_FIXTURE=str(path)),
                             "watch_check", "paused")
                    # Exercise the recording path even without private media:
                    # identical pictures must pass with advancing timestamps.
                    still = Path(scratch) / "still.mp4"
                    lossless_fixture(still, "smptebars=size=320x180:rate=25:duration=8")
                    for number, source in enumerate((still, *media)):
                        print(f"recording {number}" if number else "still fixture", flush=True)
                        # Keep the offer name, scratch handshake and both
                        # peer profiles independent of the original path.
                        with tempfile.TemporaryDirectory(dir=scratch) as folder:
                            path = Path(folder) / "recording"
                            shutil.copyfile(source, path)
                            exercise(bundle / "lalia", dict(
                                env, LALIA_PLAYER_FIXTURE=str(path), LALIA_CHECK_RECORDING="1"),
                                "watch_check", "paused")
                    return
                check_primary(bundle / "lalia", env)
                video = dict(env, LALIA_EXPECT_AUDIO="none",
                             LALIA_CODECS="\n".join(p.name for p in codec_fixtures(Path(scratch))),
                             LALIA_SKEW_FIXTURE=skewed_fixture(Path(scratch) / "skew"))
                silent = dict(env, LALIA_EXPECT_AUDIO="silent")
                for name, audio, frames, run_env in (
                    ("video", 0, 100, video),
                    ("av", 400, 100, env),
                    ("audio-tail", 400, 50, dict(silent, LALIA_TAIL_MS="2500")),
                    ("long-tail", 800, 50, dict(silent, LALIA_TAIL_MS="2500",
                                               LALIA_LATE_MS="6000", LALIA_DURATION_MS="8000")),
                    ("video-tail", 100, 100, dict(silent, LALIA_TAIL_MS="3000")),
                ):
                    path = Path(scratch) / name
                    fixture(path, audio, frames, wave="sine" if name == "av" else "silence")
                    if name in ("video", "av"):
                        run_env = run_env.copy()
                        launch_probe(scratch, run_env, inherited=name == "av")
                    print(f"fixture: {name}", flush=True)
                    output = pulse_output(run_env) if name == "av" else nullcontext(run_env)
                    with output as player_env:
                        if name == "av":
                            player_env = dict(player_env, LALIA_MIX_CHECK=str(
                                Path(__file__).resolve().with_name("linux-voice.py")))
                        exercise(bundle / "lalia", dict(player_env, LALIA_PLAYER_FIXTURE=str(path),
                                                        GST_PLUGIN_PATH_1_0=f"{scratch}/host-plugins",
                                                        GST_REGISTRY_1_0=f"{scratch}/host-registry"))
                    if (Path(scratch) / "host-registry").exists():
                        raise RuntimeError("player wrote the host registry")
                    if name in ("video", "av"):
                        (Path(scratch) / "launched").unlink()


def gate(bundle, flutter, media):
    subprocess.run([sys.executable, Path(__file__).with_name("linux-player-test.py"), "-v"],
                   check=True)
    # Never install a smoke entry point over the distributable chat app.
    # Keep Flutter's relative paths (including the test support imports).
    with tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"]) as scratch:
        app = Path(scratch) / "app"
        # The runner now builds its Rust audio engine in the same frozen
        # workspace as the shipping app. CMake writes to its own target dir.
        (Path(scratch) / "backend").symlink_to(Path("backend").resolve())
        shutil.copytree("app", app, symlinks=True,
                        ignore=shutil.ignore_patterns("build", ".dart_tool", "ephemeral",
                                                      ".flutter-plugins-dependencies"))
        env = os.environ.copy()
        # CMake installs the drivers from $CARGO_TARGET_DIR/release. Exercise
        # the same bytes as the chat app, including the final runtime paths.
        target = Path(scratch) / "target"
        target.mkdir()
        (target / "release").symlink_to(bundle.resolve())
        env["CARGO_TARGET_DIR"] = str(target)
        sdk = [flutter, "--no-version-check", "--suppress-analytics"]
        subprocess.run([*sdk, "pub", "get", "--offline", "--enforce-lockfile"],
                       cwd=app, env=env, check=True)
        test_bundle = Path(scratch) / bundle
        build = [*sdk, "build", "linux", "--release", "--no-pub", "-t"]
        subprocess.run([*build, "tool/player_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, False)
        subprocess.run([*build, "tool/voice_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, False, voice=True)
        subprocess.run([*build, "tool/watch_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, True, media=media)
        subprocess.run([*build, "tool/host_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, False, host=True)


if __name__ == "__main__":
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    entry = parser.add_mutually_exclusive_group()
    entry.add_argument("--watch", action="store_true", help="run tool/watch_check.dart")
    entry.add_argument("--host", action="store_true", help="run tool/host_check.dart")
    entry.add_argument("--voice", action="store_true", help="run tool/voice_check.dart")
    entry.add_argument("--gate", metavar="FLUTTER", help="build and run all checks")
    parser.add_argument("--media", type=Path, nargs="*", default=(),
                        help="also check local recordings with --watch or --gate")
    args = parser.parse_args()
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupted)
    if args.gate:
        gate(args.bundle, args.gate, args.media)
    else:
        if args.media and not args.watch:
            parser.error("--media requires --watch or --gate")
        main(args.bundle, args.watch, host=args.host, voice=args.voice, media=args.media)
