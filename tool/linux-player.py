#!/usr/bin/env python3
"""Run installed Flutter playback checks on a private display."""

import argparse
import cmath
from contextlib import contextmanager, nullcontext
import json
import math
import operator
import os
from pathlib import Path
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile

import player_films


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
def listening(path, command, env):
    # The socket is there before its server, as with systemd: whoever connects
    # early waits for the answer, and nobody has to ask again and again.
    path.parent.mkdir(exist_ok=True)
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(str(path))
        server.listen(32)
        fd = server.fileno()
        script = f'exec 3<&{fd}; export LISTEN_PID=$$ LISTEN_FDS=1; exec "$@"'
        with child(["bash", "-c", script, "bash", *command], env=env, pass_fds=[fd],
                   stdin=subprocess.DEVNULL) as proc:
            yield proc


@contextmanager
def pipewire_output(env):
    # PipeWire with its own answers to PulseAudio's programs, which is what most
    # desktops run. No hardware, no session bus and nothing of the person's own
    # configuration: two virtual speakers, and the usual rules for streams.
    scratch = Path(env["TMPDIR"])
    private = dict(PATH=env["PATH"], HOME=str(scratch), TMPDIR=str(scratch),
                   XDG_RUNTIME_DIR=str(scratch), XDG_CONFIG_HOME=str(scratch / "config"),
                   XDG_STATE_HOME=str(scratch / "state"),
                   # They miss the session bus and real-time rights, and say so.
                   PIPEWIRE_DEBUG="0", WIREPLUMBER_DEBUG="0",
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={scratch}/no-session-bus",
                   DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={scratch}/no-system-bus")
    sinks = "\n".join(f"""
        {{ factory = adapter args = {{
            factory.name = support.null-audio-sink node.name = {name}
            media.class = Audio/Sink audio.rate = 48000 audio.position = [ MONO ]
            monitor.channel-volumes = true
            session.suspend-timeout-seconds = 1 object.linger = true
        }} }}""" for name in ("check", "mic"))
    config = scratch / "pipewire.conf"
    config.write_text(f"""
        context.properties = {{ core.daemon = true core.name = pipewire-0 }}
        context.spa-libs = {{
            audio.convert.* = audioconvert/libspa-audioconvert
            support.* = support/libspa-support
        }}
        context.modules = [
            {{ name = libpipewire-module-protocol-native }}
            {{ name = libpipewire-module-metadata }}
            {{ name = libpipewire-module-spa-node-factory }}
            {{ name = libpipewire-module-client-node }}
            {{ name = libpipewire-module-access }}
            {{ name = libpipewire-module-adapter }}
            {{ name = libpipewire-module-link-factory }}
            {{ name = libpipewire-module-session-manager }}
        ]
        context.objects = [
            {{ factory = spa-node-factory args = {{
                factory.name = support.node.driver node.name = Dummy-Driver
                node.group = pipewire.dummy priority.driver = 20000
            }} }}{sinks}
        ]""")
    native = scratch / "pulse" / "native"
    with (listening(scratch / "pipewire-0", ["pipewire", "-c", config], private) as server,
          child(["wireplumber", "-p", "policy"], env=private,
                stdin=subprocess.DEVNULL) as manager,
          listening(native, ["pipewire-pulse"], private) as pulse):
        active = dict(env, PULSE_SERVER=f"unix:{native}", LALIA_EXPECT_AUDIO="available",
                      PULSE_SOURCE="mic.monitor", PULSE_SINK="check")
        info = subprocess.check_output(["pactl", "info"], env=active, text=True)
        if "PipeWire" not in info:
            raise RuntimeError(f"not a private PipeWire: {info}")
        with recorded(active, "PipeWire", threshold=256):
            yield active
        for name, proc in (("PipeWire", server), ("WirePlumber", manager), ("its PulseAudio", pulse)):
            if proc.poll() is not None:
                raise RuntimeError(f"{name} stopped during the test")


@contextmanager
def recorded(env, name, *, threshold, pitch=False, voices=()):
    # All that the speaker plays, in monitor.raw.
    slow = pitch and busy()
    capture = Path(env["TMPDIR"]) / "monitor.raw"
    with child(["parec", "--device=check.monitor", "--raw", "--channels=1", "--rate=48000",
                "--format=s16le", "--latency-msec=20", capture], env=env) as monitor:
        if pitch:
            # Give the private sink a stream before the film starts. Otherwise
            # the recording can begin part way through the first tone.
            subprocess.run(["parec", "--playback", "--device=check", "--raw", "--channels=1",
                            "--rate=48000", "--format=s16le"], input=bytes(9600), env=env, check=True)
            if not capture.stat().st_size:
                raise RuntimeError(f"{name}: the monitor missed the opening silence")
        yield
        if monitor.poll() is not None:
            raise RuntimeError(f"{name}: the recording stopped during playback")
    slow = pitch and busy() or slow
    # A device open or a pulsesink probe alone isn't playback. Require a
    # second's worth of signal, not dither or a click. The processed
    # voice tone passes through gain control, compression and centre pan.
    samples = [value for value, in struct.iter_unpack("<h", capture.read_bytes())]
    loud = sum(abs(value) > threshold for value in samples)
    if loud < 48000:
        raise RuntimeError(f"{name}: missing test tone: {loud} samples above threshold")
    print(f"{name} null sink: {loud} samples above threshold", flush=True)
    if voices:
        check_voices(samples, threshold, voices)
    elif pitch:
        try:
            check_pitch(samples, threshold, gap=.35 if slow else 0)
        except Late as late:
            if slow:
                raise NotChecked(str(late)) from late
            raise


@contextmanager
def pulse_output(env, *, voice=False, voices=()):
    # No default script (hardware discovery, restore modules, network),
    # no inherited PulseAudio configuration and no shared session daemon.
    scratch = env["TMPDIR"]
    private = dict(PATH=env["PATH"], HOME=scratch, TMPDIR=scratch,
                   XDG_RUNTIME_DIR=scratch, PULSE_RUNTIME_PATH=scratch,
                   DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={scratch}/no-system-bus")
    server = f"unix:{scratch}/native"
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
        active = dict(env, PULSE_SERVER=server, LALIA_EXPECT_AUDIO="available")
        if voice:
            active.update(PULSE_SOURCE="mic.monitor", PULSE_SINK="check")
        with recorded(active, "PulseAudio", threshold=256 if voice else 1024 if voices else 4096,
                      pitch=not voice, voices=voices):
            yield active


class Late(RuntimeError):
    """A piece of the tone is missing, or came at the wrong time."""


class NotChecked(RuntimeError):
    """The machine was too busy to blame the player."""


def busy():
    """Whether more wants to run than there are processors. Then nobody knows
    why a sound came late."""
    load = os.getloadavg()[0]
    print(f"load {load:.0f} on {os.cpu_count()} processors", flush=True)
    return load > os.cpu_count()


def check_pitch(samples, threshold, tone=440, rate=48000, gap=0):
    # The tone keeps its pitch, although the film plays partly at 1.5x. A
    # stretch of sound ends where 10 ms are silent. Within it look at the
    # length of every wave: a lost or a doubled piece shows as one that is off.
    # The sound server holds about 0.1 s of the film. On a busy machine the
    # player can wait longer than that for its turn, and the tone is silent
    # until then: 0.49 s in all was the most. So there `gap` seconds are let
    # pass, and more says nothing. On any other machine a gap is a fault.
    # What comes late is lost, and the rest is in time. So from its first to its
    # last sound the tone takes as long as a whole play, 2.65 to 2.68 s. One
    # that takes longer was played again in part.
    part, edge = rate // 100, rate // 20
    loud = [max(map(abs, samples[n:n + part])) > threshold for n in range(0, len(samples), part)]
    waves, middle, silent = 0, [], 0
    first = start = end = None
    for n, sound in enumerate([*loud, False]):
        if sound and start is None:
            start = n
            silent += n - end if end is not None else 0
            first = n if first is None else first
        if sound or start is None:
            continue
        end = n
        piece, at, start = samples[start * part:n * part], start * part, None
        ups = [i + a / (a - b) for i, (a, b) in enumerate(zip(piece, piece[1:])) if a < 0 <= b]
        off = [(i, rate / (b - i)) for i, b in zip(ups, ups[1:]) if abs((b - i) * tone / rate - 1) > .05]
        # Where the sound begins and ends the stretcher fills and empties.
        inside = [(i, pitch) for i, pitch in off if edge < i < len(piece) - edge]
        waves += len(ups)
        middle += inside
        print(f"tone from {at / rate:.3f} s for {len(piece) / rate:.3f} s: {len(ups)} waves, "
              f"{len(off) - len(inside)} off at its edges, off in the middle: "
              f"{[(round(i / rate, 4), round(pitch)) for i, pitch in inside][:20]}", flush=True)
    long = (end - first) * part / rate if end else 0
    print(f"tone in all: {waves} waves in {long:.2f} s", flush=True)
    if waves < tone or middle:
        raise RuntimeError("the tone does not keep its pitch")
    if silent * part > gap * rate:
        raise Late(f"the tone is silent for {silent * part / rate:.2f} s in its middle")
    # The recording begins with the sound and loses about 0.02 s of it: a tone
    # of 2.65 s measured 2.63 s without the player.
    if not (2.5 if gap else 2.62) <= long <= 2.72:
        raise Late(f"the tone takes {long:.2f} s")


# Each channel of a cinema sound track with a tone of its own. The deep one is
# for a loudspeaker that most people do not have, and may be left out.
VOICES = {"FL": 300, "FR": 500, "FC": 700, "LFE": 60, "BL": 900, "BR": 1100, "SL": 1300, "SR": 1700}
LAYOUTS = {"5.1": ("FL", "FR", "FC", "LFE", "BL", "BR"), "7.1": tuple(VOICES)}


def check_voices(samples, threshold, voices, rate=48000, part=4800):
    """Whether every channel in VOICES is heard in the one that the speaker has:
    speech, which is in the middle, not much weaker than the rest."""
    def strength(frequency):
        turn = [cmath.exp(-2j * math.pi * frequency * n / rate) for n in range(part)]
        heard = [abs(sum(map(operator.mul, samples[at:at + part], turn))) * 2 / part
                 for at in range(0, len(samples) - part + 1, part)
                 if max(map(abs, samples[at:at + part])) > threshold]
        return sum(heard) / len(heard)
    strong = {name: strength(VOICES[name]) for name in voices if name != "LFE"}
    print("each channel in the mix:", {name: round(n) for name, n in strong.items()}, flush=True)
    if weak := [name for name, n in strong.items() if n < max(strong.values()) / (2 if name == "FC" else 5)]:
        raise RuntimeError(f"the mix has lost {', '.join(weak)}: {strong}")
    if (other := strength(2300)) > max(strong.values()) / 20:
        raise RuntimeError(f"the mix has a tone that no channel has: {other}")


def check_surround_film(path, layout):
    # FFmpeg 4.4 can finish successfully with an unreadable TrueHD 5.1
    # track. Count channels in decoded frames, not in the container header.
    probe = subprocess.run([
        "ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "frame=channels",
        "-of", "json", str(path),
    ], text=True, capture_output=True)
    frames = [] if probe.returncode else json.loads(probe.stdout).get("frames", [])
    channels = {frame.get("channels") for frame in frames}
    if probe.stderr or channels != {len(LAYOUTS[layout])}:
        raise RuntimeError(f"could not make a {layout} test film: {path.name}; "
                           f"channels: {channels}. Check the FFmpeg encoder. {probe.stderr[:500].strip()}")


def surround_film(path, codec, layout):
    tones = "|".join(f"0.5*sin({VOICES[name]}*2*PI*t)" for name in LAYOUTS[layout])
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error",
        "-f", "lavfi", "-i", "smptebars=size=160x90:rate=25:duration=4",
        "-f", "lavfi", "-i", f"aevalsrc={tones}:c={layout}:s=48000:d=4",
        "-c:v", "mpeg4", "-g", "1", "-threads", "2", *player_films.TRY, "-c:a", codec,
        "-f", "matroska", str(path),
    ])
    check_surround_film(path, layout)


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


def skewed_fixture(path, fps):
    # Matroska fills a gap longer than three seconds. Keep it at 2.5 s
    # and vary the bytes before the first sound: over 10 and over 64 MiB.
    generate(path, [
        "gst-launch-1.0", "-q", "webmmux", "name=mux", "!", "filesink", f"location={path}",
        "videotestsrc", f"num-buffers={fps * 3}", "pattern=snow", "!",
        f"video/x-raw,framerate={fps}/1,width=1280,height=720",
        "!", "vp8enc", "deadline=1", f"target-bitrate={fps * 3600000}", "threads=2",
        "!", "queue", "!", "mux.",
        "audiotestsrc", "timestamp-offset=2500000000", "wave=silence", "samplesperbuffer=480",
        "num-buffers=50", "!", "audio/x-raw,rate=48000", "!", "vorbisenc", "!", "queue", "!", "mux.",
    ])
    return str(path)


def codec_fixtures(root, transport):
    for name, *kind in (*player_films.FORMATS, *player_films.LINUX):
        path = root / name
        generate(path, player_films.command(path, *kind, "anullsrc=r=48000:cl=stereo"))
        yield path
    if not transport:
        return
    for name, sounds in (("AC3", ["ac3"]), ("EAC3", ["eac3"]), ("DTS", ["dca"]),
                         ("AC3-DTS", ["ac3", "dca"])):
        path = root / f"H264-{name}.m2ts"
        generate(path, player_films.bluray(path, *sounds))
        yield path
        if name == "AC3":
            tagged = root / "H264-AC3-tagged.m2ts"
            player_films.with_descriptor(path, tagged)
            yield tagged


def sound_fixture(root, *codecs):
    """A film with a sound track in each of the codecs. We have no decoder for ALAC."""
    # qtdemux identifies ALAC. Some matroskademux versions give only
    # audio/x-unknown, so the check could not ask for its name.
    path = root / f"{'-'.join(codecs)}.mov"
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error",
        "-f", "lavfi", "-i", "smptebars=size=160x90:rate=25:duration=4",
        "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=4",
        "-map", "0", *(["-map", "1"] * len(codecs)), "-c:v", "libx264", "-threads", "2",
        *(part for track, codec in enumerate(codecs) for part in (f"-c:a:{track}", codec)), str(path),
    ])
    return path.name


def track_fixture(root, extension, *, uhd=False):
    path = root / ("uhd.mp4" if uhd else f"tracks.{extension}")
    seconds = 2 if uhd else 4
    video = f"smptebars=size=160x90:rate=25:duration={seconds}"
    options = []
    if uhd:
        # Put a large key frame before all three sound tracks. Only the
        # first picture needs noise; B frames give it an earlier DTS.
        video = (f"color=blue:size=3840x2160:rate=8:duration={seconds},"
                 "noise=c0s=100:c0f=t+u:all_seed=67:enable='eq(n,0)'")
        options = ["-preset", "ultrafast", "-bf", "2", "-sc_threshold", "0", "-qp", "16"]
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error", "-filter_threads", "1",
        "-f", "lavfi", "-i", video,
        *(arg for hz in (440, 660, 880) for arg in
          ("-f", "lavfi", "-i", f"sine=frequency={hz}:sample_rate=48000:duration={seconds}")),
        "-map", "0", "-map", "1", "-map", "2", "-map", "3",
        "-c:v", "libx264", "-threads", "2", *options,
        "-c:a:0", "aac", "-c:a:1", "ac3", "-c:a:2", "eac3",
        "-metadata:s:a:0", "language=eng", "-metadata:s:a:0", "title=Commentary",
        "-metadata:s:a:1", "language=fra", "-metadata:s:a:2", "language=jpn",
        "-disposition:a:0", "0", "-disposition:a:1", "default",
        "-disposition:a:2", "0", str(path),
    ])
    if uhd:
        probe = subprocess.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=stream_index,size,flags",
            "-read_intervals", "%+#1", "-of", "json", str(path),
        ])
        first, = json.loads(probe)["packets"]
        if (first["stream_index"] != 0 or "K" not in first["flags"] or
                not 2 * 1024**2 < int(first["size"]) < 16 * 1024**2):
            raise RuntimeError(f"expected a large video key frame first: {first}")
    return path.name


def tone_film(path, codec, container, rate=192_000):
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error",
        "-f", "lavfi", "-i", "smptebars=size=160x90:rate=25:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=4,volume=6",
        "-c:v", "mpeg4", "-g", "1", "-threads", "2", *player_films.TRY,
        "-c:a", codec, "-ac", "2", "-b:a", str(rate),
        "-f", container, str(path),
    ])


def old_avi(path, codec, rate=192_000, piece=1000):
    """An AVI as old programs wrote it: its sound comes in pieces of a fixed
    size, which do not end where a frame of the codec ends."""
    tone_film(path, codec, "avi", rate)

    def chunks(data):
        while data:
            tag, size = struct.unpack_from("<4sI", data)
            yield tag, data[8:8 + size]
            data = data[8 + size + size % 2:]

    def chunk(tag, data):
        return tag + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)

    def head(data):
        parts = dict(chunks(data[4:]))
        if data[:4] != b"strl" or parts[b"strh"][:4] != b"auds":
            return data
        header, form = bytearray(parts[b"strh"]), bytearray(parts[b"strf"])
        # Counted in bytes, not in frames.
        struct.pack_into("<IIII", header, 20, 1, rate // 8, 0, len(sound))
        struct.pack_into("<III", header, 36, piece, 0xffffffff, 1)
        struct.pack_into("<IH", form, 8, rate // 8, 1)
        return b"strl" + chunk(b"strh", header) + chunk(b"strf", form)

    lists = {data[:4]: data[4:] for tag, data in chunks(path.read_bytes()[12:]) if tag == b"LIST"}
    movie = list(chunks(lists[b"movi"]))
    sound = b"".join(data for tag, data in movie if tag == b"01wb")
    pictures = [data for tag, data in movie if tag == b"00dc"]
    movi, index = b"movi", b""
    for number, picture in enumerate(pictures):
        start, end = (-(-len(sound) * n // len(pictures) // piece) * piece
                      for n in (number, number + 1))
        for tag, data in ((b"00dc", picture), *((b"01wb", sound[at:at + piece])
                                                for at in range(start, end, piece))):
            # Bit 4: one can begin here, and at every picture of this film.
            index += tag + struct.pack("<III", 16, len(movi), len(data))
            movi += chunk(tag, data)
    hdrl = b"hdrl" + b"".join(chunk(tag, head(data) if tag == b"LIST" else data)
                              for tag, data in chunks(lists[b"hdrl"]))
    path.write_bytes(chunk(b"RIFF", b"AVI " + chunk(b"LIST", hdrl) + chunk(b"LIST", movi)
                           + chunk(b"idx1", index)))


def refused_fixture(root):
    path = root / "AV1.mkv"
    generate(path, [
        "ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", "smptebars=size=160x90:rate=25:duration=0.4",
        "-c:v", "libaom-av1", "-cpu-used", "8", "-threads", "2", str(path),
    ])
    return path.name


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
    # XWD header and palette, then rows of pixels: BGR, or BGRX in older
    # versions of xwd.
    header = struct.unpack_from(">25I", data)
    if header[11] not in (24, 32) or header[7] != 0:
        raise RuntimeError("expected a little-endian framebuffer of 24 or 32 bits")
    size = header[11] // 8
    pixels = data[header[0] + 12 * header[19]:]
    def picture(x, y, width, height):
        start = y * header[12] + x * size
        rows = range(start, start + height * header[12], header[12])
        found = bytearray().join(pixels[i:i + width * size] for i in rows)
        if size == 4:
            del found[3::4]
        return bytes(found)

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
    for b, g, r in struct.iter_unpack("BBB", card):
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
            for line in app.stdout:
                print(line, end="")
                if line.strip() == "watch_check: downloaded":
                    signal.alarm(120)
                if line.startswith(("player_check:", "watch_check:")) and not line.startswith(check):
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
                if line.strip() == "player_check: playing" and (
                        executable.parent / "lib/gstreamer-1.0").is_dir():
                    found = foreign(Path(f"/proc/{app.pid}/maps").read_text(),
                                    executable.parent.resolve())
                    if found:
                        raise RuntimeError(f"the package uses the system's {found}")
                    print("package: no media library of the system", flush=True)
                if line.startswith("player_check: shows "):
                    check_pixels(env)
                    name = line.strip().removeprefix("player_check: shows ")
                    (Path(env["TMPDIR"]) / f"{name}.checked").touch(exist_ok=False)
                if capture is not None and line.strip() == f"{check}: {capture}":
                    paired = check == "watch_check"
                    pictures = check_pixels(env, paired=paired)
                    suffix = ".paused" if paired else ".checked"
                    Path(env["LALIA_PLAYER_FIXTURE"] + suffix).touch(exist_ok=False)
                    # Recordings can legitimately show a still. The watch
                    # check verifies copied frame timestamps during playback.
                    rendered = not paired or env.get("LALIA_CHECK_RECORDING") == "1"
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
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, previous)


def foreign(maps, folder):
    """The media libraries of a running player that are neither its package's
    nor, in a Guix build, from the store: the system's. The system's libpulse
    brings opus, vorbis and ogg of its own through libsndfile."""
    media = ("libav", "libsw", "libgst", "libvpx", "libtheora")
    files = {Path(line.split(maxsplit=5)[5]) for line in maps.splitlines() if "/" in line}
    libraries = {file for file in files if file.name.startswith(media)}
    if not libraries:
        raise RuntimeError("the player has no media libraries")
    return sorted(str(file) for file in libraries
                  if not file.is_relative_to(folder) and not file.is_relative_to("/gnu/store"))


def beside(bundle, scratch, env):
    """A package with its own modules works from any folder. If one is
    missing, it says so and does not take the system's."""
    whole, broken = scratch / "any folder", scratch / "broken folder"
    for folder in whole, broken:
        shutil.copytree(bundle, folder, symlinks=True)
    (broken / "lib/gstreamer-1.0/libgstlibav.so").unlink()
    path = scratch / "incomplete"
    fixture(path, 0, 25)
    system = {key: os.environ[key] for key in
              ("GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0") if key in os.environ}
    if not system:
        raise RuntimeError("no system modules to refuse")
    print("package without a module", flush=True)
    exercise(broken / "lalia", dict(env, **system, LALIA_PLAYER_FIXTURE=str(path),
                                    LALIA_INCOMPLETE="1"), capture=None)
    return whole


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


def serve_prefix(reader, orders, prefix, size):
    cancelled = 0
    with reader.makefile("rb") as requests:
        try:
            while request := requests.read(12):
                offset, length = struct.unpack("<QI", request)
                if not 0 < length <= 1 << 20 or offset + length > size:
                    raise RuntimeError(f"bad film read: {offset}, {length}")
                if offset + length <= len(prefix):
                    reader.sendall(prefix[offset:offset + length])
                    continue
                if cancelled == 2:
                    # A paused player may read ahead to the hole again.
                    if offset > size // 2 or requests.read(12):
                        raise RuntimeError(f"unexpected further jump: {offset}")
                    break
                split = size * 3 // 4
                low, high = (size // 2, split) if cancelled == 0 else (split, size)
                if not low < offset < high:
                    raise RuntimeError(f"wrong blocked read: {offset}")
                print(f"waiting for cancellation at {offset}", flush=True)
                orders.write("!")
                orders.flush()
                if requests.read(12) != bytes(12):
                    raise RuntimeError(f"did not cancel read at {offset}")
                reader.sendall(bytes(length))
                cancelled += 1
        except (BrokenPipeError, ConnectionResetError):
            # Close can race a read ahead after the last jump.
            if cancelled != 2:
                raise
    if cancelled != 2:
        raise RuntimeError(f"expected two cancellations, got {cancelled}")


def stream_check(executable, env):
    root = Path(env["TMPDIR"])
    path = root / "partial.mp4"
    generate(path, [
        "ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
        "smptebars=size=160x90:rate=25:duration=48", "-f", "lavfi", "-i",
        "anullsrc=r=48000:cl=stereo:d=48", "-c:v", "libx264", "-g", "25",
        "-bf", "0", "-threads", "2", "-c:a", "dca", "-strict", "experimental",
        "-b:a", "768000", "-movflags", "+faststart", str(path),
    ])
    size = path.stat().st_size
    with path.open("rb") as film:
        prefix = film.read(384 << 10)
    reader, player = socket.socketpair()
    with reader, player:
        # The only core entry point used by the player hands it the socket.
        # Load the stand-in from scratch, leaving the bundle untouched.
        take = f"""#include <stdint.h>
int lalia_take_film(uint64_t session, uint32_t id) {{
    return session == 1 && id == 1 ? {player.fileno()} : -1;
}}
"""
        subprocess.run([
            "clang", "-shared", "-fPIC", "-Wl,-soname,liblalia_api.so",
            "-x", "c", "-", "-o", root / "liblalia_api.so",
        ], input=take, text=True, check=True)
        test = dict(env, LALIA_CHECK_STREAM="1", LALIA_PLAYER_FIXTURE=str(path),
                    DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={root}/no-system-bus",
                    G_DEBUG="fatal-criticals")
        with child([executable], env=test, stdin=subprocess.PIPE,
                   pass_fds=(player.fileno(),)) as app:
            player.close()
            serve_prefix(reader, app.stdin, prefix, size)
            output = app.stdout.read()
            print(output, end="")
            if app.wait() or "player_check: PASS" not in output.splitlines():
                raise RuntimeError("stream seek replacement failed")


def main(bundle, watch, *, media=(), stream=False):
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
                    "LALIA_CHECK_LAG_HOST", "LALIA_CHECK_STREAM",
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
                if stream:
                    return stream_check(bundle / "lalia", env)
                if watch:
                    path = Path(scratch) / "card.webm"
                    fixture(path, 0, 100, black_intro=True)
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
                beside_app = (bundle / "lib/gstreamer-1.0").is_dir()
                if beside_app:
                    bundle = beside(bundle, Path(scratch), env)
                check_primary(bundle / "lalia", env)
                for args in player_films.dolby(Path(scratch)):
                    generate(Path(args[-1]), args)
                video = dict(env, LALIA_EXPECT_AUDIO="none",
                             LALIA_CODECS="\n".join([
                                 *(p.name for p in codec_fixtures(Path(scratch), beside_app)),
                                 sound_fixture(Path(scratch), "alac", "aac")]),
                             LALIA_REFUSED_SOUND=sound_fixture(Path(scratch), "alac"),
                             LALIA_TRACKS="\n".join([
                                 track_fixture(Path(scratch), "mkv"),
                                 track_fixture(Path(scratch), "mp4"),
                                 track_fixture(Path(scratch), "mp4", uhd=True)]),
                             LALIA_REFUSED=refused_fixture(Path(scratch)),
                             LALIA_LATE_SOUND=skewed_fixture(Path(scratch) / "late", 25),
                             LALIA_SKEW_FIXTURE=skewed_fixture(Path(scratch) / "skew", 100))
                path = Path(scratch) / "H264-AC3.m2ts"
                if beside_app:
                    refused = Path(scratch) / "VC1-AC3.m2ts"
                    player_films.announce_vc1(path, refused)
                    video["LALIA_REFUSED_VC1"] = refused.name
                else:
                    generate(path, player_films.bluray(path, "ac3"))
                    video["LALIA_REFUSED_TRANSPORT"] = path.name
                silent = dict(env, LALIA_EXPECT_AUDIO="silent")
                unclear = []
                for name, audio, frames, run_env in (
                    ("video", 0, 100, video),
                    ("av", 400, 100, env),
                    ("libmp3lame", 0, 0, env),
                    ("ac3", 0, 0, env),
                    ("eac3", 0, 0, env),
                    ("mp2", 0, 0, env),
                    ("dca", 0, 0, env),
                    ("truehd", 0, 0, env),
                    ("pcm_s24le", 0, 0, env),
                    ("truehd 5.1", 0, 0, env),
                    ("dca 5.1", 0, 0, env),
                    # FFmpeg makes no TrueHD with more than six channels.
                    ("flac 7.1", 0, 0, env),
                    ("audio-tail", 400, 50, dict(silent, LALIA_TAIL_MS="2500")),
                    ("long-tail", 800, 50, dict(silent, LALIA_TAIL_MS="2500",
                                               LALIA_LATE_MS="6000", LALIA_DURATION_MS="8000")),
                    ("video-tail", 100, 100, dict(silent, LALIA_TAIL_MS="3000")),
                ):
                    path = Path(scratch) / name
                    codec, _, layout = name.partition(" ")
                    if layout:
                        surround_film(path, codec, layout)
                    elif frames:
                        fixture(path, audio, frames, wave="sine" if name == "av" else "silence")
                    elif name in ("eac3", "truehd", "pcm_s24le"):
                        # Old AVI never had them.
                        tone_film(path, name, "matroska")
                    elif name == "dca":
                        # DTS has no rate as low as the others.
                        old_avi(path, name, rate=768_000)
                    else:
                        old_avi(path, name)
                    if name in ("video", "av"):
                        run_env = run_env.copy()
                        launch_probe(scratch, run_env, inherited=name == "av")
                    print(f"fixture: {name}", flush=True)
                    output = nullcontext(run_env) if run_env.get("LALIA_EXPECT_AUDIO") else pulse_output(
                        run_env, voices=LAYOUTS.get(layout, ()))
                    try:
                        with output as player_env:
                            exercise(bundle / "lalia", dict(player_env, LALIA_PLAYER_FIXTURE=str(path),
                                                            GST_PLUGIN_PATH_1_0=f"{scratch}/host-plugins",
                                                            GST_REGISTRY_1_0=f"{scratch}/host-registry"))
                    except NotChecked as why:
                        unclear.append(f"{name}: {why}")
                    if (Path(scratch) / "host-registry").exists():
                        raise RuntimeError("player wrote the host registry")
                    if name in ("video", "av"):
                        (Path(scratch) / "launched").unlink()
                if unclear:
                    print("NOT CHECKED, the machine is too busy:", *unclear, sep="\n", flush=True)
                    sys.exit(75)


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
        # CMake takes liblalia_api.so from $CARGO_TARGET_DIR/release.
        # Use the copy installed in the chat app's lib directory.
        target = Path(scratch) / "target"
        target.mkdir()
        (target / "release").symlink_to(bundle.resolve() / "lib")
        env["CARGO_TARGET_DIR"] = str(target)
        sdk = [flutter, "--no-version-check", "--suppress-analytics"]
        subprocess.run([*sdk, "pub", "get", "--offline", "--enforce-lockfile"],
                       cwd=app, env=env, check=True)
        test_bundle = Path(scratch) / bundle
        build = [*sdk, "build", "linux", "--release", "--no-pub", "-t"]
        subprocess.run([*build, "tool/player_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, False)
        subprocess.run([*build, "tool/watch_check.dart"], cwd=app, env=env, check=True)
        main(test_bundle, True, media=media)


if __name__ == "__main__":
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    entry = parser.add_mutually_exclusive_group()
    entry.add_argument("--watch", action="store_true", help="run tool/watch_check.dart")
    entry.add_argument("--stream", action="store_true", help="check blocked seeks in player_check")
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
        main(args.bundle, args.watch, media=args.media, stream=args.stream)
