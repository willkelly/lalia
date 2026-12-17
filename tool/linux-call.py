"""Two installed GTK runners, two installed peers and two isolated audio servers."""

from contextlib import ExitStack
from importlib import import_module
import json
from pathlib import Path
import signal
import socket
import struct
import subprocess

voice = import_module("linux-voice")
player = voice.player


def profiles(peer, root, env):
    def network(name, *args, code=None):
        return subprocess.check_output([peer, root / name, "network", *args], env=env, input=code)

    with ExitStack() as stack:
        def address():
            sock = stack.enter_context(socket.socket(type=socket.SOCK_DGRAM))
            sock.bind(("127.0.0.1", 0))
            return f"127.0.0.1:{sock.getsockname()[1]}"

        pin, request, invite = (root / name for name in ("pin", "request", "invite"))
        pin.write_bytes(network("alice", "create", address(), code=network("alice", "recovery-code")))
        request.write_bytes(network("bob", "request", address(), pin,
                                    code=network("bob", "recovery-code")))
        invite.write_bytes(network("alice", "invite", request))
        network("bob", "join", invite)


class View:
    def __init__(self, stack, bundle, env, name):
        self.name = name
        root = Path(env["TMPDIR"])
        self.audio = root / f"{name}-pulse"
        self.audio.mkdir(mode=0o700)
        self.env, _ = stack.enter_context(player.pulse_output(
            dict(env, TMPDIR=str(self.audio), LALIA_PROFILE=str(root / name)), voice=True))
        self.app = stack.enter_context(player.child([bundle / "lalia"], env=self.env,
                                                    stdin=subprocess.PIPE))
        self.seq = 0
        self.view = {}
        self.devices = {}
        self.applied = None
        self.send("snapshot")
        self.until(lambda: self.view["voice_runner"] == "connected")
        self.phase("idle")

    def until(self, predicate):
        while not predicate():
            line = self.app.stdout.readline()
            if not line:
                raise RuntimeError(f"{self.name}: view stopped")
            if line.startswith("voice_audio: "):
                self.devices = json.loads(line.removeprefix("voice_audio: "))
                continue
            if line.startswith("voice_applied: "):
                self.applied = json.loads(line.removeprefix("voice_applied: "))
                continue
            if not line.startswith("voice_check: "):
                continue
            self.view = json.loads(line.removeprefix("voice_check: "))
            if self.view["error"] or self.view["voice_runner"] == "unavailable":
                raise RuntimeError(f"{self.name}: {self.view}")

    def send(self, op, **fields):
        self.seq += 1
        self.app.stdin.write(json.dumps(dict(op=op, seq=self.seq, **fields)) + "\n")
        self.app.stdin.flush()
        if op == "applyAudio":
            self.until(lambda: self.applied and self.applied[0] == self.seq)
            return self.applied[1]
        self.until(lambda: self.view.get("seq") == self.seq)

    def phase(self, phase):
        self.until(lambda: self.view["voice_call"]["phase"] == phase)
        print(f"{self.name}: {phase}", flush=True)

    def action(self, action, phase, **fields):
        if action == "unmute":
            fields["interval"] = self.view["voice_call"]["interval"]
        self.send("voice", generation=self.view["voice_call"]["generation"],
                  action=action, **fields)
        self.phase(phase)

    def ready(self, expected=True, route="mono_aec"):
        self.until(lambda: self.view["voice_call"]["output"] and
                   any(m["ready"] for r in self.view["voice_rooms"] for m in r["members"])
                   == expected)
        if self.view["voice_call"]["route"] != route:
            raise RuntimeError(f"{self.name}: expected {route}")

    def select_audio(self, other, tone):
        def pulse(*args):
            return subprocess.check_output(["pactl", *args], env=self.env, text=True)

        self.until(lambda: self.devices)
        initial = self.devices
        if initial["inputs"] != [0xffffffff] or initial["stereo"]:
            raise RuntimeError("offered a monitor microphone or mono headphones")
        # Otherwise Pulse moves the test recorder from check.monitor to
        # the first non-monitor source as soon as we add it.
        pulse("set-default-source", "check.monitor")
        sink = pulse("load-module", "module-null-sink", "sink_name=phones",
                     "rate=48000", "channels=2").strip()
        pulse("load-module", "module-remap-source", "master=mic.monitor",
              "source_name=chosen")
        self.until(lambda: self.devices["stereo"] and len(self.devices["inputs"]) == 2)
        phones, = self.devices["stereo"]
        default, mic = self.devices["inputs"]
        before = self.view["voice_call"]
        revision = self.devices["revision"]
        if self.send("applyAudio", revision=initial["revision"], output=phones,
                     input=mic, headphones=True):
            raise RuntimeError("a stale device list could select a new output")
        if not self.send("applyAudio", revision=revision, output=phones,
                         input=mic, headphones=True):
            raise RuntimeError("cannot select stereo output and microphone")
        self.until(lambda: self.devices["output"] == phones)
        self.phase("listening")
        self.ready(route="headphones")
        call = self.view["voice_call"]
        if (call["root"] != before["root"] or call["generation"] != before["generation"]
                or self.devices["input"] != mic):
            raise RuntimeError("switch changed the call or forgot the microphone")
        if self.send("applyAudio", revision=revision, output=initial["output"],
                     input=default, headphones=False):
            raise RuntimeError("replayed switch was accepted")
        if not any(row.split()[1] == str(phones) and "2ch" in row
                   for row in pulse("list", "short", "sink-inputs").splitlines()):
            raise RuntimeError("no stereo stream on the selected output")
        if any(row.split()[1] == str(mic)
               for row in pulse("list", "short", "source-outputs").splitlines()):
            raise RuntimeError("selection opened the microphone before Unmute")
        selected = self.devices["revision"]
        pulse("set-sink-volume", "phones", "95%")
        pulse("set-source-volume", "chosen", "95%")
        other.hear(self, tone, audible=False)
        monitor = self.audio / "phones.raw"
        with player.child(["parec", "--device=phones.monitor", "--raw",
                           "--channels=2", "--rate=48000", "--format=s16le",
                           "--latency-msec=20", monitor], env=self.env):
            other.action("unmute", "talking")
            other.play(tone)
            other.action("mute", "listening")
        channels = list(struct.iter_unpack("<hh", monitor.read_bytes()[-192000:]))
        if any(sum(abs(pair[i]) > 256 for pair in channels) < 12000 for i in (0, 1)):
            raise RuntimeError("missing speech on a selected headphone channel")
        self.action("unmute", "talking")
        if self.devices["revision"] != selected:
            raise RuntimeError("volume or idle notifications invalidated the route")
        if not any(row.split()[1] == str(mic)
                   for row in pulse("list", "short", "source-outputs").splitlines()):
            raise RuntimeError("unmute did not use the selected source")
        other.hear(self, tone)
        pulse("unload-module", sink)
        self.until(lambda: self.devices["output"] == initial["output"])
        self.phase("listening")
        self.ready()
        if self.devices["input"] != default:
            raise RuntimeError("a choice survived route loss")
        other.hear(self, tone, audible=False)
        other.action("unmute", "talking")
        self.hear(other, tone)
        other.action("mute", "listening")
        print("Stereo switch, explicit mic, stale choice and unplug passed", flush=True)

    def interrupt(self):
        before = self.view["voice_call"]
        subprocess.run(["pactl", "suspend-sink", "check", "1"], env=self.env, check=True)
        self.phase("suspended")
        call = self.view["voice_call"]
        if call["output"] or call["route"] is not None or call["interval"] is not None:
            raise RuntimeError("interrupted output remained available")
        subprocess.run(["pactl", "suspend-sink", "check", "0"], env=self.env, check=True)
        self.phase("listening")
        self.ready()
        after = self.view["voice_call"]
        if (after["generation"] != before["generation"] or after["root"] != before["root"]
                or after["interval"] == before["interval"]):
            raise RuntimeError("recovery must retain the call but retire microphone consent")

    def change_mic_and_leave(self):
        current = self.devices
        default, mic = current["inputs"]
        before = self.view["voice_call"]
        if not self.send("applyAudio", revision=current["revision"], output=current["output"],
                         input=mic, headphones=False):
            raise RuntimeError("microphone-only switch refused")
        self.until(lambda: self.devices["input"] == mic and
                   self.view["voice_call"]["interval"] != before["interval"] and
                   self.view["voice_call"]["phase"] == "listening")
        revision = self.devices["revision"]
        self.action("leave", "idle")
        self.action("dial", "listening", target="#general")
        self.until(lambda: self.devices["revision"] > revision)
        if self.devices["input"] != default:
            raise RuntimeError("new call inherited the previous microphone")
        self.action("leave", "idle")

    def play(self, path):
        subprocess.run(voice.play("mic", path), env=self.env, check=True)

    def hear(self, sender, clip, audible=True):
        # Bound the observation by rendered samples, not process startup
        # time. Exclude queued sound preceding mute from the tail.
        monitor = self.audio / "monitor.raw"
        start = monitor.stat().st_size
        sender.play(clip)
        data = monitor.read_bytes()[start:]
        if len(data) < 96000:
            raise RuntimeError(f"{self.name}: speaker did not advance")
        loud = sum(abs(v) > 256 for v, in struct.iter_unpack("<h", data[-96000:]))
        if audible and loud < 12000 or not audible and loud != 0:
            raise RuntimeError(f"{self.name}: expected audible={audible}, got {loud} samples")
        print(f"{sender.name} -> {self.name}: {loud} loud samples in final second", flush=True)

    def revoke(self, sender, account, tone, silence):
        # Keep speaking right through revocation. The second playback on
        # the SAME mic clock is a sample barrier, not a wall-clock timer.
        monitor = self.audio / "monitor.raw"
        with player.child(voice.play("mic", tone), env=sender.env) as source:
            sender.play(silence)
            before = monitor.stat().st_size
            self.send("set_dm_block", account=account, blocked=True)
            start = monitor.stat().st_size
            self.ready(False)
            barrier = self.audio / "barrier.raw"
            barrier.write_bytes(bytes(120000))
            sender.play(barrier)
            observed = (monitor.stat().st_size - start) // 2
            if observed < 48000 or source.poll() is not None:
                raise RuntimeError("missing a full second under live microphone stimulus")
            if source.wait() != 0:
                raise RuntimeError("interrupted microphone stimulus")
        data = monitor.read_bytes()
        if sum(abs(v) > 256 for v, in struct.iter_unpack("<h", data[before-9600:before])) < 1200:
            raise RuntimeError("no live speech immediately before revocation")
        # At most the output stream's 80 ms maximum plus the 20 ms
        # monitor fragment. Check every sample after that, not only RMS.
        last = max((i for i, (v,) in enumerate(struct.iter_unpack("<h", data[start:]), 1)
                    if v != 0), default=0)
        if last > 4800:
            raise RuntimeError(f"revoked signal at {last / 48:.1f} ms")
        print(f"Revocation: {last / 48:.1f} ms to silence from reply; "
              f"{(len(data) - start) // 2 - last} exact zeros; "
              f"stimulus live through sample {observed}", flush=True)


def exercise(bundle, env):
    root = Path(env["TMPDIR"])
    env = dict(env, LALIA_RELAY="direct", G_DEBUG="fatal-criticals")
    profiles(bundle / "lalia-peer", root, env)
    tone = root / "voice.raw"
    tone.write_bytes(voice.voice_clip())
    silence = root / "silence.raw"
    silence.write_bytes(bytes(240000))
    with ExitStack() as stack:
        alice = View(stack, bundle, env, "alice")
        bob = View(stack, bundle, env, "bob")
        alice.action("dial", "listening", target="#general")
        room = alice.view["voice_call"]["root"]
        bob.until(lambda: any(r["root"] == room for r in bob.view["voice_rooms"]))
        sender = bob.view["voice_rooms"][0]["members"][0]["account"]
        bob.action("join", "listening", root=room)
        for view in (alice, bob):
            view.ready()
            stack.enter_context(player.child(voice.play("mic", "/dev/zero"), env=view.env))
            view.play(silence)
        alice.action("unmute", "talking")
        bob.hear(alice, tone)
        alice.action("mute", "listening")
        bob.hear(alice, tone, audible=False)
        bob.action("unmute", "talking")
        alice.hear(bob, tone)
        bob.select_audio(alice, tone)
        bob.action("unmute", "talking")
        bob.interrupt()
        alice.hear(bob, tone, audible=False)
        alice.action("unmute", "talking")
        bob.hear(alice, tone)
        bob.revoke(alice, sender, tone, silence)
        alice.send("snapshot")
        alice.phase("talking")
        bob.send("set_dm_block", account=sender, blocked=False, review=bob.view["block_review"])
        bob.ready()
        alice.ready()
        bob.hear(alice, tone)
        alice.action("leave", "idle")
        bob.ready(False)
        bob.change_mic_and_leave()
        for view in (alice, bob):
            view.app.stdin.close()
            if view.app.wait() != 0:
                raise RuntimeError(f"{view.name}: failed to close")
    print("Installed two-peer call: PASS", flush=True)


def check(bundle, env):
    previous = signal.signal(signal.SIGALRM, player.stalled)
    signal.alarm(120)
    try:
        exercise(bundle, env)
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)
