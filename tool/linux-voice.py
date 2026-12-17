"""Route real worker encodes back through a synthetic remote account."""

from importlib import import_module
import math
import os
from pathlib import Path
import select
import shutil
import socket
import struct
import subprocess
import sys
import tempfile

player = import_module("linux-player")


def send(lane, tag, body=b"", generation=1):
    lane.sendall(struct.pack(">HBQ", len(body) + 9, tag, generation) + body)


def read(lane, tag, generation=1):
    length, actual, epoch = struct.unpack(">HBQ", lane.recv(11, socket.MSG_WAITALL))
    data = lane.recv(length - 9, socket.MSG_WAITALL) if length > 9 else b""
    if (actual, epoch, len(data)) != (tag, generation, length - 9):
        raise RuntimeError(f"expected {tag}/{generation}, got {actual}/{epoch} ({len(data)} bytes)")
    return data


def prepare(control, request):
    send(control, 2, struct.pack(">Q", request))
    if read(control, 17) != struct.pack(">QB", request, 1):
        raise RuntimeError(f"synthetic microphone {request} unavailable")


def capture(control, media, request, count, *, loop=False, remote=None, suspend=None):
    send(control, 3, struct.pack(">QB", request, 1))
    previous = None
    encoded = []
    while len(encoded) < count:
        ready, _, _ = select.select([control, media], [], [])
        if control in ready:
            raise RuntimeError(
                f"gate {request} interrupted after {len(encoded)} packets: {control.recv(100).hex()}")
        data = read(media, 33)
        serial, sequence = struct.unpack_from(">QI", data)
        if serial < request:
            # A partial packet can finish after mute on the other lane.
            continue
        if (len(data) != 92 or serial != request or
                previous is not None and sequence != previous + 1):
            raise RuntimeError(f"bad encode: {len(data)}, {serial}, {sequence}")
        previous = sequence
        encoded.append(data[12:])
        if loop or remote is not None:
            payload = data[12:] if loop else remote[len(encoded) - 1]
            stream = 2 if len(encoded) > count // 2 else 1
            send(media, 32, struct.pack(">QQI", stream, sequence * 20000, sequence) + payload)
            if len(encoded) == count // 2:
                send(control, 5, struct.pack(">Q", 1))
                send(control, 4, struct.pack(">Q32sB", 2, b"synthetic", 1))
    if suspend is not None:
        suspend.stdin.write("suspend-sink mic 1\n")
        suspend.stdin.flush()
        if read(control, 17) != struct.pack(">QB", request, 0):
            raise RuntimeError("running microphone suspension did not retire the gate")
        suspend.stdin.write("suspend-sink mic 0\n")
        suspend.stdin.flush()
    else:
        send(control, 3, struct.pack(">QB", request, 0))
    return encoded


def play(device, path):
    return ["parec", "-p", f"--device={device}", "--format=s16le", "--channels=1",
            "--rate=48000", "--latency-msec=20", "--raw", path]


def idle(env, daemon):
    # Advance the speaker by 2.5 seconds of samples while the input is
    # idle. Check the actual daemon state rather than sleeping or polling.
    silence = Path(env["TMPDIR"]) / "silence.raw"
    silence.write_bytes(bytes(240000))
    subprocess.run(play("check", silence), env=env, check=True)
    daemon.stdin.write("list-sources\nlist-clients\n")
    daemon.stdin.flush()
    sources = []
    for line in daemon.stdout:
        if line.startswith("2 source"):
            sources = []
        elif "client(s) logged in" in line:
            break
        sources.append(line)
    _, found, info = "".join(sources).partition("name: <mic.monitor>")
    mic = info.split("name: <", 1)[0]
    if not found or "state: SUSPENDED" not in mic:
        raise RuntimeError(f"synthetic microphone did not suspend: {mic}")
    print("Muted join: synthetic microphone suspended.", flush=True)


def voice_clip():
    # A synthetic vowel: changing pitch, two formants, a glottal rolloff
    # and syllable envelopes. Update harmonic weights once per ms.
    phase = 0
    clip = bytearray()
    for i in range(216000):
        t = i / 48000
        pitch = 160 + 30 * math.sin(7 * t)
        phase += math.tau * pitch / 48000
        if i % 48 == 0:
            weights = [
                1 / h + 0.5 * math.exp(-((pitch * h - 650) / 180) ** 2)
                + 0.3 * math.exp(-((pitch * h - 1650) / 270) ** 2)
                for h in range(1, 30)
            ]
        env = 0.6 + 0.4 * math.sin(19 * t)
        sample = sum(w * math.sin(h * phase) for h, w in enumerate(weights, 1))
        clip.extend(struct.pack("<h", round(5000 * env * sample)))
    return clip


def echo(worker, env, control, media, audio):
    # The mic is now the speaker's own monitor. Compare decoded return
    # to the actual signal on that monitor, including the second directly
    # following a mid-call flush and new stream binding.
    monitor = Path(env["TMPDIR"]) / "monitor.raw"

    def decode(packets):
        return subprocess.check_output([worker, "--decode"], input=b"".join(packets), env=env)

    def power(data):
        return sum(x * x for x, in struct.iter_unpack("<h", data)) / (len(data) // 2)

    def reduction(recorded, decoded):
        reference = power(recorded)
        if reference < 256 ** 2:
            raise RuntimeError("missing echo stimulus")
        return 10 * math.log10(reference / max(power(decoded), 1))

    def measure(request, count, remote=None):
        start = monitor.stat().st_size
        residual = capture(control, media, request, count, remote=remote)
        recorded = monitor.read_bytes()[start:]
        decoded = decode(residual)
        if len(decoded) != count * 1920 or len(recorded) < 288000:
            raise RuntimeError("short echo recording")
        if remote is not None:
            assert count == 200  # 100 packets before flush, 50 per second
            before = reduction(recorded[-288000:-192000], decoded[-288000:-192000])
            after = reduction(recorded[-192000:-96000], decoded[-192000:-96000])
            tail = slice(-192000, -192000 + 19200)
            immediate = reduction(recorded[tail], decoded[tail])
            print(f"PulseAudio echo reduction before/after flush: "
                  f"{before:.1f}/{after:.1f} dB, first 200 ms: {immediate:.1f} dB", flush=True)
            if min(before, after) < 30:
                raise RuntimeError("echo leaked across flush")
        return reduction(recorded[-96000:], decoded[-96000:])

    # Negative control: play the same voice outside Lalia. APM still
    # applies noise suppression and gain, but has no far-end reference.
    external = Path(env["TMPDIR"]) / "external.raw"
    external.write_bytes(decode(audio))
    prepare(control, 1)
    with player.child(play("check", external), env=env) as source:
        baseline = measure(1, len(audio) - 25)
        if source.wait() != 0:
            raise RuntimeError("external playback failed")
    send(control, 4, struct.pack(">Q32sB", 1, b"synthetic", 1))
    prepare(control, 2)
    attenuation = measure(2, len(audio), audio)
    print(f"PulseAudio echo reduction: {attenuation:.1f} dB, "
          f"without reference: {baseline:.1f} dB", flush=True)
    if attenuation < 30 or baseline >= 10:
        raise RuntimeError("insufficient echo cancellation")


def interrupt(daemon, control):
    daemon.stdin.write("suspend-sink check 1\n")
    daemon.stdin.flush()
    loss, = struct.unpack(">Q", read(control, 18))
    if not loss:
        raise RuntimeError("missing running output loss")
    daemon.stdin.write("suspend-sink check 0\n")
    daemon.stdin.flush()
    token = struct.pack(">QQ", loss, 4)
    send(control, 8, token)
    if read(control, 16) != token + b"\x02":
        raise RuntimeError("output resumed without matching barrier")


def exercise(worker, env, daemon=None, remote=None, *, long_buffer=False, underrun=False):
    control, commands = socket.socketpair()
    media, packets = socket.socketpair()
    with control, commands, media, packets, subprocess.Popen(
        [worker], stdin=commands, stdout=packets,
        env=dict(env, LALIA_TEST_UNDERRUN="1") if underrun else env,
        stderr=subprocess.PIPE if underrun else None,
    ) as child:
        commands.close()
        packets.close()
        try:
            send(control, 1, bytes(range(64)))
            if daemon is None:
                read(control, 19)
                send(control, 1, bytes(range(64)), 2)
                read(control, 19, 2)
                print("Unavailable server: two explicit joins failed closed.", flush=True)
                return
            if read(control, 16) != bytes(16) + b"\x02":
                raise RuntimeError("expected mono AEC route")
            if underrun:
                prepare(control, 1)
                send(control, 3, struct.pack(">QB", 1, 1))
                sequences = []
                while len(sequences) < 30:
                    ready, _, _ = select.select([control, media], [], [])
                    if control in ready:
                        raise RuntimeError(f"rebuffer lost its gate: {control.recv(100).hex()}")
                    data = read(media, 33)
                    request, seq = struct.unpack_from(">QI", data)
                    if request != 1 or len(data) != 92:
                        raise RuntimeError("capture request changed across underrun")
                    sequences.append(seq)
                send(control, 9)
                read(control, 19)
                if sequences[10] <= sequences[9] + 1 or sequences[11:] != list(
                        range(sequences[10] + 1, sequences[10] + 20)):
                    raise RuntimeError(f"missing fresh priming gap or recovery: {sequences}")
                print("Playback underrun: same gate, fresh timing and 20 new packets.", flush=True)
                return
            if long_buffer:
                # A corked input ready reply proves the output has run.
                # A volume notification must not be treated as a route
                # change. The second prepare must succeed without a loss.
                send(control, 4, struct.pack(">Q32sB", 1, b"synthetic", 1))
                prepare(control, 1)
                for value in ("90%", "100%"):
                    subprocess.run(["pactl", "set-sink-volume", "check", value],
                                   env=env, check=True)
                send(control, 3, struct.pack(">QB", 1, 0))
                send(control, 5, struct.pack(">Q", 1))
                prepare(control, 2)
                send(control, 9)
                read(control, 19)
                print("Long playback buffer: flush preserved output.", flush=True)
                return
            if remote is not None:
                echo(worker, env, control, media, remote)
                return
            idle(env, daemon)
            prepare(control, 1)
            # Wake the idle monitor after preparation and keep its clock
            # running between gates, including after each tone drains.
            with player.child(play("mic", "/dev/zero"), env=env):
                # A resumed null sink initially schedules at its default
                # two-second period. Drain one clip before opening the gate.
                subprocess.run(play("mic", Path(env["TMPDIR"]) / "silence.raw"),
                               env=env, check=True)
                silence = capture(control, media, 1, 12)
                tone = Path(env["TMPDIR"]) / "tone.raw"
                clip = voice_clip()
                tone.write_bytes(clip)
                # The two monitor sources are independent: the only path from
                # the test tone to check.monitor is through the worker and Opus.
                with player.child(play("mic", tone), env=env) as source:
                    send(control, 4, struct.pack(">Q32sB", 1, b"synthetic", 1))
                    prepare(control, 2)
                    audio = capture(control, media, 2, 200, loop=True)
                    if source.wait() != 0 or len(set(audio)) < 10:
                        raise RuntimeError("missing synthetic microphone signal")
                prepare(control, 3)
                # Force both notification edges on an existing corked
                # stream, even on servers that wake it during creation.
                daemon.stdin.write("suspend-sink mic 1\nsuspend-sink mic 0\n")
                daemon.stdin.flush()
                tone.write_bytes(clip[:48000])
                subprocess.run(play("mic", tone), env=env, check=True)
                if capture(control, media, 3, len(silence), suspend=daemon) != silence:
                    raise RuntimeError("old gate or corked input escaped mute")
            send(control, 5, struct.pack(">Q", 2))
            interrupt(daemon, control)
            send(control, 9)
            read(control, 19)
            print("Synthetic mono AEC: 200 looped packets, identical silence across gates.", flush=True)
            return audio
        finally:
            control.close()
            media.close()
            if child.wait() != 0:
                raise RuntimeError("worker exited abnormally")
            if underrun and b"Pulse underrun\n" not in child.stderr.read():
                raise RuntimeError("private server did not report the forced underrun")


def switch_failure(worker, env, when):
    def pulse(*args):
        return subprocess.check_output(["pactl", *args], env=env, text=True).strip()

    options = dict(env)
    if when in ("list", "default"):
        options["LALIA_TEST_LIST_FAILURE"] = "1"
    if when != "list":
        module = pulse("load-module", "module-null-sink", "sink_name=choice",
                       "rate=48000", "channels=2")
        options["LALIA_TEST_SWITCH"] = "1"
        if when == "after":
            options["LALIA_TEST_UNPLUG"] = module
    control, commands = socket.socketpair()
    media, packets = socket.socketpair()
    with control, commands, media, packets, subprocess.Popen(
        [worker], stdin=commands, stdout=packets, stderr=subprocess.PIPE, env=options,
    ) as child:
        commands.close()
        packets.close()
        try:
            send(control, 1, bytes(range(64)))
            if when == "list":
                read(control, 19)
                if child.stderr.readline() != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error")
                return
            if read(control, 16) != bytes(16) + b"\x02":
                raise RuntimeError("missing initial system output")
            loss, = struct.unpack(">Q", read(control, 18))
            if when in ("before", "default"):
                pulse("unload-module", module)
                if child.stderr.readline() != b"Selection lost\n":
                    raise RuntimeError("selection survived unplug before revalidation")
                if when == "default" and child.stderr.readline() != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error during switch")
            token = struct.pack(">QQ", loss, 4)
            send(control, 8, token)
            if when == "default":
                read(control, 19)
                if child.stderr.readline() != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error on default")
                print("Failed enumeration on selection and default: notice and close.", flush=True)
                return
            if read(control, 16) != token + b"\x02":
                raise RuntimeError("fallback changed recovery token or enabled spatial audio")
            if when == "after" and child.stderr.readline() != b"Selection lost\n":
                raise RuntimeError("selection survived unplug after revalidation")
            if child.stderr.readline() != b"Default restored\n":
                raise RuntimeError("missing default output notice")
            send(control, 9)
            read(control, 19)
            if media in select.select([media], [], [], 0)[0]:
                raise RuntimeError("fallback opened the microphone")
            print(f"Unplug {when} revalidation: one loss, muted default, notice.", flush=True)
        finally:
            control.close()
            media.close()
            if child.wait() != 0:
                raise RuntimeError(f"switch worker failed: {child.stderr.read()!r}")


def no_autospawn(worker, env):
    # An explicit PULSE_SERVER would suppress autospawn even without the
    # flag. Prove this private default-server lookup really would spawn.
    root = Path(env["TMPDIR"])
    attempt = root / "spawned"
    daemon = root / "test-daemon"
    daemon.write_text(f'#!{shutil.which("sh")}\n: > "$TMPDIR/spawned"\nexit 1\n')
    daemon.chmod(0o700)
    config = root / "client.conf"
    config.write_text(f"autospawn = yes\ndaemon-binary = {daemon}\n")
    private = dict(env, PULSE_CLIENTCONFIG=str(config))
    probe = subprocess.run(["pactl", "info"], env=private, capture_output=True)
    if not probe.returncode or not attempt.exists():
        raise RuntimeError(f"autospawn control failed: {probe.stderr!r}")
    attempt.unlink()
    exercise(worker, private)
    if attempt.exists():
        raise RuntimeError("voice tried to start a PulseAudio server")
    print("Autospawn enabled: pactl attempted startup; voice did not.", flush=True)


def player_peer(name):
    # A synthetic, muted peer for the player_check Flutter entry point.
    # Use its real authenticated worker and the private null sink.
    if input() != "join":
        raise RuntimeError("expected join")
    with socket.socket(socket.AF_UNIX) as control, socket.socket(socket.AF_UNIX) as media:
        control.connect(f"\0lalia.voice.{name}.control")
        media.connect(f"\0lalia.voice.{name}.media")
        send(control, 1, bytes(range(64)))
        if read(control, 16) != bytes(16) + b"\x02":
            raise RuntimeError("missing playback route")
        monitor = Path(os.environ["TMPDIR"]) / "monitor.raw"
        start = monitor.stat().st_size
        print("ready", flush=True)
        if input() != "both":
            raise RuntimeError("expected concurrent playback")
        sinks = subprocess.check_output(["pactl", "list", "short", "sink-inputs"])
        recorded = monitor.read_bytes()[start:]
        loud = sum(abs(s) > 4096 for s, in struct.iter_unpack("<h", recorded))
        if len(sinks.splitlines()) != 1 or loud < 12000:
            raise RuntimeError(f"expected one active mixed tone: {sinks!r}, {loud} samples")
        print("one output", flush=True)
        if input() != "leave":
            raise RuntimeError("expected leave")
        if select.select([media], [], [], 0)[0]:
            raise RuntimeError("media reached muted encoder")
        send(control, 9)
        read(control, 19)
        print(f"mixed {loud}", flush=True)


if __name__ == "__main__" and sys.argv[1] == "--player":
    player_peer(sys.argv[2])
elif __name__ == "__main__":
    worker = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as scratch:
        env = dict(PATH=os.environ["PATH"], HOME=scratch, TMPDIR=scratch,
                   XDG_RUNTIME_DIR=scratch, PULSE_RUNTIME_PATH=scratch,
                   DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={scratch}/no-system-bus")
        no_autospawn(worker, env)
        with player.pulse_output(env, voice=True) as (pulse, daemon):
            for when in ("list", "before", "after", "default"):
                switch_failure(worker, pulse, when)
            exercise(worker, dict(pulse, PULSE_LATENCY_MSEC="240"), daemon, long_buffer=True)
            audio = exercise(worker, pulse, daemon)
            exercise(worker, dict(pulse, PULSE_SOURCE="check.monitor"), daemon, underrun=True)
            exercise(worker, dict(pulse, PULSE_SOURCE="check.monitor"), daemon, audio)
