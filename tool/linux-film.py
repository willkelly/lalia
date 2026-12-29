#!/usr/bin/env python3
"""A real player beside a real call, on a private display and sound server.

Two copies of the app, built with -t tool/film_check.dart, are in one network.
One plays a film and joins a call, the other one is the friend in it. The
friend's voice, the film and my own voice have tones of their own, and my
microphone hears my loudspeaker. Both switch echo removal on, which is off
until a person does so: without it the friend hears my film."""

from contextlib import ExitStack
from importlib import import_module
from array import array
import math
import os
import random
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import tempfile

child = import_module("linux-player").child
RATE = 48000
FILM, OTHER, FRIEND, MINE = 310, 410, 230, 170
SECONDS = 60


def tone(pitch, seconds):
    # Like a voice: harmonics that swell four times a second. A steady tone
    # is taken for noise and removed.
    turn = [sum(math.sin(math.tau * pitch * k * i / RATE) / k for k in range(1, 9))
            * max(0, math.sin(math.tau * 4 * i / RATE)) ** 1.5 for i in range(RATE)]
    second = struct.pack(f"<{RATE}h", *(int(v * .18 * 32767) for v in turn))
    return second * seconds


def speech(pitch, seconds):
    """Syllables and pauses of uneven length, unlike the even film. A
    canceller may take a voice with the film's own rhythm for its echo."""
    draw = random.Random(1)
    waves = [sum(math.sin(math.tau * pitch * k * i / RATE) / k for k in range(1, 9))
             for i in range(RATE // 10)]
    samples = array("h")
    while len(samples) < seconds * RATE:
        long, loud = int(draw.uniform(.08, .3) * RATE), draw.uniform(.1, .25) * 32767
        # The length grows while the samples are added.
        start = len(samples)
        samples.extend(int(waves[(start + i) % len(waves)] * loud * math.sin(math.pi * i / long))
                       for i in range(long))
        samples.extend([0] * int(draw.choice((.02, .05, .1, .3)) * RATE))
    return samples.tobytes()


def film(path, scratch, env):
    def track(pitch):
        raw = scratch / f"film-{pitch}.raw"
        raw.write_bytes(tone(pitch, SECONDS))
        return [
            "filesrc", f"location={raw}", "!",
            "rawaudioparse", "format=pcm", "pcm-format=s16le", f"sample-rate={RATE}",
            "num-channels=1", "!", "audioconvert", "!", "vorbisenc", "!", "queue", "!", "mux.",
        ]

    subprocess.run([
        "gst-launch-1.0", "-q", "webmmux", "name=mux", "!", "filesink", f"location={path}",
        "videotestsrc", f"num-buffers={SECONDS * 25}", "pattern=ball", "!",
        "video/x-raw,framerate=25/1,width=320,height=180", "!",
        "vp8enc", "deadline=1", "keyframe-max-dist=50", "!", "queue", "!", "mux.",
        *track(FILM), *track(OTHER),
    ], check=True, env=env)


class Recording:
    """What a loudspeaker plays."""

    def __init__(self, path):
        self.path = path

    def now(self):
        return self.path.stat().st_size // 2

    def samples(self, start, end):
        with self.path.open("rb") as file:
            file.seek(start * 2)
            data = file.read((end - start) * 2)
        return struct.unpack(f"<{len(data) // 2}h", data)

    def level(self, pitch, start, end):
        """How loud the first two harmonics of a tone are."""
        block = self.samples(start, end)[::4]
        total = 0
        for f in (pitch, pitch * 2):
            turn = math.tau * f * 4 / RATE
            a = sum(v * math.cos(turn * i) for i, v in enumerate(block))
            b = sum(v * math.sin(turn * i) for i, v in enumerate(block))
            total += 2 * math.hypot(a, b) / max(1, len(block))
        return total

    def longest_gap(self, start, end):
        """In ms. The tones themselves are quiet for 0.13 s in each swell."""
        block, longest, quiet = RATE // 100, 0, 0
        data = self.samples(start, end)
        for i in range(0, len(data) - block, block):
            quiet = quiet + 10 if max(map(abs, data[i:i + block])) < 200 else 0
            longest = max(longest, quiet)
        return longest


class Logind:
    """Just enough of the system's bus to say that the computer sleeps."""

    def __init__(self, stack, env):
        bus = stack.enter_context(child(
            ["dbus-daemon", "--session", "--nofork", "--print-address",
             f"--address=unix:path={env['TMPDIR']}/bus"], env=env))
        bus.stdout.readline()
        self.socket = stack.enter_context(socket.socket(socket.AF_UNIX))
        self.socket.connect(f"{env['TMPDIR']}/bus")
        self.socket.sendall(b"\0AUTH EXTERNAL " + str(os.getuid()).encode().hex().encode() + b"\r\n")
        if not self.socket.recv(100).startswith(b"OK"):
            raise RuntimeError("the private bus refused us")
        self.socket.sendall(b"BEGIN\r\n")
        self.serial = 0
        self.bus("Hello")
        name = b"org.freedesktop.login1\0"
        self.bus("RequestName", "su", struct.pack("<I24sI", len(name) - 1, name, 0))

    def bus(self, method, signature="", body=b""):
        self.send(1, body, (1, "o", "/org/freedesktop/DBus"), (2, "s", "org.freedesktop.DBus"),
                  (3, "s", method), (6, "s", "org.freedesktop.DBus"), (8, "g", signature))

    def sleeps(self):
        self.send(4, struct.pack("<I", 1), (1, "o", "/org/freedesktop/login1"),
                  (2, "s", "org.freedesktop.login1.Manager"), (3, "s", "PrepareForSleep"),
                  (8, "g", "b"))

    def send(self, kind, body, *fields):
        header = b""
        for code, signature, value in fields:
            header += bytes(-len(header) % 8) + struct.pack("<BB2s", code, 1, signature.encode())
            size = struct.pack("<B" if signature == "g" else "<I", len(value))
            header += size + value.encode() + b"\0"
        self.serial += 1
        self.socket.sendall(
            struct.pack("<cBBBIII", b"l", kind, 0, 1, len(body), self.serial, len(header))
            + header + bytes(-len(header) % 8) + body)


class App:
    def __init__(self, stack, bundle, env, role):
        self.role = role
        self.proc = stack.enter_context(child(
            [bundle / "lalia"], stdin=subprocess.PIPE, env=dict(env, LALIA_FILM_CHECK=role)))

    def reaches(self, what):
        for line in self.proc.stdout:
            print(f"{self.role}: {line}", end="", flush=True)
            if line.strip() == f"film_check: {what}":
                return
            if line.startswith("film_check: FAIL"):
                break
        raise RuntimeError(f"{self.role} did not reach {what!r}")

    def on(self):
        self.proc.stdin.write("on\n")
        self.proc.stdin.flush()

    def passes(self):
        self.reaches("PASS")
        if self.proc.wait():
            raise RuntimeError(f"{self.role} failed at its end")


def expect(ok, what):
    print(("ok: " if ok else "WRONG: ") + what, flush=True)
    if not ok:
        raise RuntimeError(what)


def outputs(env, app):
    """The app's own streams to its loudspeaker."""
    listed = subprocess.check_output(["pactl", "list", "sink-inputs"], env=env, text=True)
    return listed.count(f'application.process.id = "{app.proc.pid}"')


def call(stack, bundle, scratch, env, picture):
    path = scratch / "film.webm"
    film(path, scratch, env)
    # Another player would open the film that this one names.
    Path(f"{path}.list.mp4").write_text(f"#EXTM3U\n#EXTINF:{SECONDS},film\n{path}\n")
    env = dict(env, LALIA_FILM=str(path), LALIA_FILM_PROFILES=str(scratch / "profiles"),
               LALIA_V2_LOCAL_ONLY="1", LALIA_API_LIB=str(bundle / "lib/liblalia_api.so"))
    (scratch / "profiles").mkdir()
    App(stack, bundle, env, "prepare").passes()

    sinks = ("ada", "bob", "adamic", "bobmic")
    server = f"unix:{scratch}/native"
    env["PULSE_SERVER"] = server
    modules = [f"module-null-sink sink_name={name} rate={RATE} channels=2" for name in sinks]
    # My microphone stands before my loudspeaker.
    modules.append("module-loopback source=ada.monitor sink=adamic latency_msec=30")
    modules.append(f"module-native-protocol-unix socket={scratch}/native auth-anonymous=1")
    daemon = stack.enter_context(child(
        ["pulseaudio", "-n", "-C", "--daemonize=no", "--exit-idle-time=-1",
         "--high-priority=no", "--realtime=no", "--disable-shm", "--log-level=error",
         *(part for module in modules for part in ("-L", module))],
        env=env, stdin=subprocess.PIPE))
    # An answer means that the socket listens.
    daemon.stdin.write("list-sinks\n")
    daemon.stdin.flush()
    if not daemon.stdout.readline().startswith("4 "):
        raise RuntimeError("the private sound server did not start")
    mine_said = speech(MINE, 60)
    heard = {}
    for name in ("ada", "bob", "adamic"):
        file = scratch / f"{name}.raw"
        file.touch()
        stack.enter_context(child(
            ["parec", f"--device={name}.monitor", "--raw", "--channels=1",
             f"--rate={RATE}", "--format=s16le", "--latency-msec=20", file], env=env))
        heard[name] = Recording(file)

    def talks(name, sound):
        voice = scratch / f"{name}.voice"
        voice.write_bytes(sound)
        stack.enter_context(child(
            ["pacat", f"--device={name}", "--raw", "--channels=1", f"--rate={RATE}",
             "--format=s16le", "--latency-msec=20", voice], env=env))

    talks("bobmic", tone(FRIEND, 300))

    env["DBUS_SYSTEM_BUS_ADDRESS"] = f"unix:path={scratch}/bus"
    logind = Logind(stack, env)

    def app(role, port, other):
        return App(stack, bundle, dict(
            env, LALIA_V2_PORT=str(port), LALIA_V2_PEER_PORTS=str(other), PULSE_SINK=role,
            PULSE_SOURCE=f"{role}mic.monitor"), role)

    bob = app("bob", 41011, 41012)
    bob.reaches("friend is in")
    ada, mine = app("ada", 41012, 41011), heard["ada"]

    def levels(name, since):
        now = heard[name].now()
        found = {who: round(heard[name].level(pitch, since, now))
                 for who, pitch in (("film", FILM), ("other", OTHER), ("friend", FRIEND), ("me", MINE))}
        print(f"{name}: {found}", flush=True)
        return found

    def step(what, streams, *, sound=True, other=False):
        start = mine.now()
        ada.reaches(what)
        found = outputs(env, ada)
        expect(found == streams, f"{what}: {found} streams to the sound server, not {streams}")
        # The last second only: before that the wish was under way.
        level = levels("ada", max(start, mine.now() - RATE))
        if sound is not None:
            for name, wanted in (("film", sound and not other), ("other", sound and other)):
                expect((level[name] > 300) == wanted, f"{what}: {name} is {'' if wanted else 'not '}heard")
        if picture:
            subprocess.run(["import", "-window", "root", f"{picture}/{what.replace(' ', '-')}.png"],
                           env=env, check=True)
        return start

    step("refused", 0, sound=False)
    ada.on()
    step("alone", 1)
    ada.on()
    start = step("together", 1)
    gap = mine.longest_gap(start, mine.now())
    expect(gap < 1000, f"the film was silent for {gap} ms when the call began")
    bob.on()
    bob.reaches("friend talks")
    ada.on()
    ada.reaches("heard")
    both = levels("ada", mine.now() - RATE)
    expect(both["film"] > 100 and both["friend"] > 100, "the film and the friend are heard together")
    bob.on()
    bob.reaches("friend is quiet")
    ada.on()
    ada.reaches("microphone")
    # The echo alone, before I say anything. This is a perfect loop: it shows
    # that the canceller knows the film, not how well it does in a room. That
    # the microphone sent all the while shows below, where the same press
    # carries my voice.
    echo = levels("bob", heard["bob"].now() - 2 * RATE)
    raw = levels("adamic", heard["adamic"].now() - 2 * RATE)
    # The call plays everything softer while my microphone is open.
    expect(raw["film"] > 300, "my microphone hears the film")
    expect(echo["film"] * 30 < raw["film"], "with echo removal on, the friend does not hear my film")
    talks("adamic", mine_said)
    presses = {}
    for press in ("I talk", "I talk again"):
        ada.on()
        ada.reaches(press)
        raw = levels("adamic", heard["adamic"].now() - 2 * RATE)
        expect(raw["me"] > 500, f"{press}: my microphone hears me")
        presses[press] = levels("bob", heard["bob"].now() - 2 * RATE)
    # Both are measured before either is judged.
    for press, voice in presses.items():
        expect(voice["me"] > 40, f"{press}: the friend hears me beside my film")
        expect(voice["film"] < voice["me"], f"{press}: the friend hears me louder than my film")
    ada.on()
    ada.reaches("paused")
    ada.on()
    ada.reaches("jumped")
    ada.on()
    step("muted", 1, sound=False)
    ada.on()
    step("changed sound", 1, other=True)
    ada.on()
    ada.reaches("end")
    ada.on()
    step("left", 1, other=True)
    bob.on()
    bob.reaches("deleted")
    ada.on()
    ada.reaches("closed")
    ada.on()
    step("opened in a call", 1)
    ada.on()
    logind.sleeps()
    step("asleep", 0, sound=None)
    ada.on()
    ada.passes()
    bob.on()
    bob.passes()


def stalled(_signum, _frame):
    raise RuntimeError("the check did not come to its end")


def main(bundle, picture=None):
    # Only against standing still for ever. Nothing is measured by it.
    signal.signal(signal.SIGALRM, stalled)
    signal.alarm(240)
    with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as folder, ExitStack() as stack:
        scratch = Path(folder)
        # Neither the user's sound, display, session nor profile.
        keep = ("PATH", "GUIX_ENVIRONMENT", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0",
                "GUIX_LOCPATH", "XDG_DATA_DIRS", "FONTCONFIG_FILE", "LANG", "LD_LIBRARY_PATH")
        env = {key: os.environ[key] for key in keep if key in os.environ}
        env.update(HOME=folder, TMPDIR=folder, XDG_RUNTIME_DIR=folder, PULSE_RUNTIME_PATH=folder,
                   GSETTINGS_BACKEND="memory", GDK_BACKEND="x11", LIBGL_ALWAYS_SOFTWARE="1",
                   NO_AT_BRIDGE="1", ALSA_CONFIG_PATH="/dev/null",
                   DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={folder}/no-system-bus",
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={folder}/no-session-bus",
                   GST_REGISTRY=f"{folder}/registry.bin",
                   GST_PLUGIN_FEATURE_RANK="oss4sink:NONE,osssink:NONE,pipewiresink:NONE,"
                   "jackaudiosink:NONE,openalsink:NONE,alsasink:NONE")
        server = stack.enter_context(child(
            ["Xvfb", "-displayfd", "1", "-screen", "0", "1280x800x24", "-nolisten", "tcp"], env=env))
        env["DISPLAY"] = ":" + server.stdout.readline().strip()
        call(stack, bundle.resolve(), scratch, env, picture)
    print("GREEN: a film beside a call", flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:3])
