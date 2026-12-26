#!/usr/bin/env python3
"""Try voice between two containers before a person tries it on two computers.

    python3 tool/voice-trial-check.py FOLDER OUT [MINUTES]

FOLDER holds lalia-anna.tar.gz and lalia-ben.tar.gz of two-computers.sh. Each is
unpacked in a container of its own, with its own address, screen and sound server.
The sound devices there are virtual. First both join as the app comes, sending when
someone speaks: Ben must hear a computer's voice from Anna, and nothing in its
pauses. Then both choose to hold a key, without noise suppression, and each
microphone plays a tone, a different one on each side. A side must hear the
other's tone while its talk key is held, and nothing soon after. Then Ben's app is killed in the middle of the call and joins
again. Both join anew and one talks at once, first Anna, then Ben. The microphones
deliver late, then nothing, 5 % of all packets are lost, and the network stalls.
Then Anna chooses another loudspeaker, leaves and joins, loses the loudspeaker
while talking, and closes the window: only a new press ever opens the microphone.
OUT gets pictures and logs. With MINUTES both sides then talk that long,
a tone every few seconds: each must be heard once, and as soon at the end as at
the start.
Needs Docker. With PIPEWIRE=1 in the environment the sound server is PipeWire, as on
most desktops today, instead of PulseAudio. With SILVERBLUE=45 both run in the
unchanged image of that Fedora Silverblue, with its own PipeWire.
No relay is asked, and no real sound device is touched.
"""
import array
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

NAME = "lalia-voice-check"
TONES = {"anna": 450, "ben": 700}
RATE = 48000
# The headphones above the chat, in a window of the usual size.
JOIN = "1128 67"
# In the picture of the screen: the bar's buttons, the list of sound devices with
# three loudspeakers, the window's own button, what the bar says of my microphone,
# who is in voice, and where the list of sound devices opens.
LEAVE, AUDIO, THIRD, APPLY = "1148 744", "1228 744", "1060 572", "1012 677"
# The voice settings, with their switch and their choice while it sends on speech.
SETTINGS, NOISE, HOLD = "1188 744", "1206 540", "1068 293"
STATUS, OTHER = "158x20+28+732", "200x84+44+310"
LIST = "300x220+930+420"
TALK = "F9"
HEARD = 1e-4
MINUTES = int(sys.argv[3]) if len(sys.argv) > 3 else 0
LIMIT = 90  # Seconds for any one step. Reaching it is a failure.
IMAGE = """FROM ubuntu:26.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \\
    dbus-x11 espeak-ng imagemagick iproute2 libegl1 libgl1 libgl1-mesa-dri libgles2 libgtk-3-0t64 \\
    libgstreamer-plugins-base1.0-0 libpulse0 openbox pipewire pipewire-pulse procps pulseaudio \\
    pulseaudio-utils python3 wireplumber xdotool xvfb
"""
SILVERBLUE = os.environ.get("SILVERBLUE")
if SILVERBLUE:
    # As in silverblue.sh, the check's own programs lie in a root of their own, so
    # the app sees only the libraries of the image.
    IMAGE = f"""FROM quay.io/fedora/fedora-silverblue:{SILVERBLUE}
RUN rpm -qa | sort > /tmp/before && dnf5 -y -q --installroot=/tools --use-host-config --setopt=install_weak_deps=False install \\
    xorg-x11-server-Xvfb xdotool openbox ImageMagick xkbcomp xkeyboard-config dbus-daemon espeak-ng iproute-tc
RUN bin=$(realpath -m /usr/local)/bin && mkdir -p $bin && for one in Xvfb xdotool openbox import dbus-daemon espeak-ng tc; do \\
    for at in bin sbin; do [ ! -e /tools/usr/$at/$one ] || real=/tools/usr/$at/$one; done; \\
    printf '#!/bin/sh\\nLD_LIBRARY_PATH=/tools/usr/lib64 ESPEAK_DATA_PATH=/tools/usr/share/espeak-ng-data XDG_CONFIG_DIRS=/tools/etc/xdg XDG_DATA_DIRS=/tools/usr/share exec %s "$@"\\n' $real > $bin/$one; \\
    done && printf '#!/bin/sh\\nexport DBUS_SESSION_BUS_ADDRESS=$(dbus-daemon --session --fork --print-address)\\nexec "$@"\\n' > $bin/dbus-run-session \\
    && chmod +x $bin/* && (command -v xkbcomp || ln -s /tools/usr/bin/xkbcomp /usr/bin/xkbcomp) && rpm -qa | sort | diff /tmp/before -
ENV PATH=/usr/local/bin:/usr/local/sbin:/usr/bin:/usr/sbin
ENTRYPOINT []
"""
# Bursts like speech, because the noise suppression removes a steady tone.
# The two sides have their own rhythm. In a common one the echo canceller learns that
# one side's tone follows from the other's, and removes it.
SETUP = f"""
import array, math
for name, pause in ("fast", 100), ("rare", 2500 + HZ // 5):
    sound, at = [], 0
    while len(sound) < 60 * {RATE}:
        burst, edge = {RATE} // 5, {RATE} // 100
        sound += [int(8000 * math.sin(math.tau * HZ * n / {RATE}) * min(1, n / edge, (burst - n) / edge)) for n in range(burst)]
        sound += [0] * ({RATE} * (pause + 37 * at % 150) // 1000)
        at += 1
    with open("/tmp/" + name, "wb") as file:
        array.array("h", sound).tofile(file)
"""
# Four seconds of a computer's voice, then as long nothing.
SPEECH = f"""
espeak-ng -w /tmp/speech.wav "The ships came into the harbour early in the morning, and nobody was awake to see them arrive."
python3 - <<'END'
import array, wave
with wave.open("/tmp/speech.wav") as file:
    rate, said = file.getframerate(), array.array("h", file.readframes(-1))
sound = [said[int(n * rate / {RATE})] if n * rate // {RATE} < len(said) else 0 for n in range(4 * {RATE})]
array.array("h", sound + [0] * (4 * {RATE})).tofile(open("/tmp/speech", "wb"))
array.array("h", sound).tofile(open("/tmp/talk", "wb"))
END
"""
# The microphone gives what plays in "mic", the loudspeaker is "ears".
START = """
export DISPLAY=:1 XDG_RUNTIME_DIR=/tmp/run
mkdir -m 700 -p $XDG_RUNTIME_DIR
Xvfb :1 -screen 0 1280x800x24 >/dev/null 2>&1 &
SOUND
until pactl info >/dev/null 2>&1; do sleep 0.1; done
pactl load-module module-null-sink sink_name=mic sink_properties=device.description=Mic
pactl load-module module-null-sink sink_name=ears sink_properties=device.description=Ears
pactl set-default-sink ears
pactl load-module module-remap-source source_name=microphone master=mic.monitor source_properties=device.description=Microphone
pactl set-default-source microphone
until xdotool getdisplaygeometry >/dev/null 2>&1; do sleep 0.1; done
openbox >/dev/null 2>&1 &
"""


# Prints when each fiftieth of a second with the tone HZ came out of DEVICE and how
# loud it was, by the clock that all containers of one computer share.
CLOCK = f"""
import array, math, subprocess, sys, time
device, hz, end = sys.argv[1], int(sys.argv[2]), time.monotonic() + float(sys.argv[3])
wave = [(math.cos(math.tau * hz * n / {RATE}), math.sin(math.tau * hz * n / {RATE})) for n in range({RATE} // 50)]
sound = subprocess.Popen(["parec", "--device=" + device, "--format=s16le", "--rate={RATE}", "--channels=1",
                          "--latency-msec=20"], stdout=subprocess.PIPE)
while time.monotonic() < end:
    block = array.array("h", sound.stdout.read(2 * len(wave)))
    now = sum(s * c for s, (c, _) in zip(block, wave)) ** 2 + sum(s * c for s, (_, c) in zip(block, wave)) ** 2
    now = 4 * now / (32768 * len(wave)) ** 2
    if now > {HEARD / 1000}:
        print(time.monotonic(), now, flush=True)
sound.kill()
"""


# The network holds everything back for a fifth of a second, then gives it all at
# once. The file gets the bytes and the number of packets held back each time.
STALLS = """
echo $$ > /tmp/stalls.pid
tc qdisc add dev eth0 root netem slot 0ms 0ms
while true; do
    sleep 3
    tc qdisc change dev eth0 root netem slot 1s 1s
    sleep 0.2
    tc -s qdisc show dev eth0 | sed -n 's/.*backlog \\([0-9KM]*\\)b \\([0-9]*\\)p .*/\\1 \\2/p' >> /tmp/stalls.txt
    tc qdisc change dev eth0 root netem slot 0ms 0ms
done
"""
PULSE = "pulseaudio --daemonize --exit-idle-time=-1 -n --load=module-native-protocol-unix"
PIPEWIRE = """
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
dbus-daemon --session --address=$DBUS_SESSION_BUS_ADDRESS --fork
pipewire >/tmp/pipewire.txt 2>&1 &
until [ -S $XDG_RUNTIME_DIR/pipewire-0 ]; do sleep 0.1; done
wireplumber >/tmp/wireplumber.txt 2>&1 &
pipewire-pulse >/tmp/pipewire-pulse.txt 2>&1 &
"""


def docker(*command, **more):
    return subprocess.run(["docker", *command], check=True, stdout=subprocess.PIPE, **more).stdout


def power(samples, hz):
    """The square of the amplitude of one tone, as in backend/voice/tests/two_nodes.rs."""
    re = im = 0.0
    for n, sample in enumerate(samples):
        fade = (1 - math.cos(math.tau * n / len(samples))) * sample / 32768
        re += fade * math.cos(math.tau * hz * n / RATE)
        im += fade * math.sin(math.tau * hz * n / RATE)
    return 4 * (re * re + im * im) / len(samples) ** 2


def bursts(recording, hz):
    """When each burst of this tone began, in seconds."""
    data = recording.communicate()[0]
    samples = array.array("h", data[:len(data) // 2 * 2])
    step, found, on = RATE // 50, [], False
    for at in range(0, len(samples) - 2 * step, step):
        now = power(samples[at:at + 2 * step], hz) > HEARD
        if now and not on:
            found.append(at / RATE)
        on = now
    return found


class Side:
    def __init__(self, name, folder, out):
        self.name, self.out, self.box = name, out, f"{NAME}-{name}"
        docker("run", "--detach", "--rm", "--init", "--cap-add=NET_ADMIN", "--shm-size=1g", f"--network={NAME}",
               f"--name={self.box}", NAME, "timeout", "-s", "KILL", str(1500 + 60 * MINUTES), "sleep", "infinity")
        self.address = docker("inspect", "--format={{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
                              self.box, text=True).strip()
        self.log = f"/tmp/lalia-{name}/profile-log.txt"
        docker("cp", folder / f"lalia-{name}.tar.gz", f"{self.box}:/tmp/app.tar.gz")
        self.do("tar xzf /tmp/app.tar.gz -C /tmp")
        # The network has no way out. The start script asks for that way to find the address.
        self.do("ip route add default dev eth0")
        docker("exec", "--interactive", self.box, "python3", "-", input=SETUP.replace("HZ", str(TONES[name])).encode())
        self.do(SPEECH)
        docker("exec", "--detach", self.box, "bash", "-c",
               START.replace("SOUND", PIPEWIRE if SILVERBLUE or os.environ.get("PIPEWIRE") else PULSE) + "wait")
        self.until("sound server and screen", "[ $(pactl get-default-source) = microphone ] && xdotool get_desktop")

    def do(self, text):
        return docker("exec", "--env=DISPLAY=:1", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box, "bash", "-c", text)

    def until(self, what, text):
        end = time.monotonic() + LIMIT
        while time.monotonic() < end:
            if not subprocess.run(["docker", "exec", "--env=DISPLAY=:1", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box,
                                   "bash", "-c", text], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
                return
            time.sleep(0.3)
        self.picture("failed")
        raise SystemExit(f"FAILED: {self.name}: no {what} within {LIMIT} s")

    def microphone(self, sound):
        """What the virtual microphone gives. "slow" is one that sends blocks of up to
        two seconds, "rare" has a tone only every few seconds, "speech" a voice with pauses, and "talk" one without."""
        self.do("pkill -x pacat || true")
        if sound != "silent":
            docker("exec", "--detach", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box, "bash", "-c",
                   f"while cat /tmp/{sound if sound in ('rare', 'speech', 'talk') else 'fast'}; do :; done | pacat --device=mic --format=s16le "
                   f"--rate={RATE} --channels=1 {'' if sound == 'slow' else '--latency-msec=20'}")
            self.until("sound for the microphone", "pactl list sink-inputs | grep -q pacat")

    def start(self, other):
        printed = self.do(f"/tmp/lalia-{self.name}/start").decode()
        if printed != f"Enter on the other computer:  lalia-{other.name}/start {self.address}\n":
            raise SystemExit(f"FAILED: start printed {printed!r}")
        self.do(f"cat {self.log} >> /tmp/earlier.txt; : > {self.log}")
        docker("exec", "--detach", "--env=DISPLAY=:1", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box, "bash", "-c",
               f"dbus-run-session /tmp/lalia-{self.name}/start {other.address} >> /tmp/app.txt 2>&1")
        self.until("window", "xdotool search --onlyvisible --name '^Lalia$'")

    def connected(self):
        self.until("direct connection", f"grep -q 'connected 1 direct 1' {self.log}")

    def picture(self, name):
        (self.out / f"{name}-{self.name}.png").write_bytes(self.do("import -window root png:-"))

    def click(self, place):
        self.do(f"xdotool mousemove {place} click 1")

    def memory(self):
        """What the app holds in memory, in MB."""
        return int(self.do("ps -o rss= -C lalia-app")) // 1024

    def uses(self, kind, device):
        """Whether Lalia has streams of this KIND, all on this DEVICE."""
        name, at = ("sinks", "sink") if kind == "sink-inputs" else ("sources", "source")
        names = {d["index"]: d["name"] for d in json.loads(self.do(f"pactl -f json list {name}"))}
        return {names[s[at]] for s in json.loads(self.do(f"pactl -f json list {kind}"))
                if s["properties"].get("application.name") == "Lalia"} == {device}

    def leave(self):
        self.click(LEAVE)
        self.until("end of the sound", "! pactl list sink-inputs | grep -q 'application.name = \"Lalia\"'")

    def part(self, place):
        """The pixels of one part of the screen."""
        return self.do(f"import -window root -crop {place} +repage rgb:-")

    def streams(self, kind):
        """The sound server's list of "sink-inputs" or "source-outputs" of Lalia."""
        return self.do(f"pactl list {kind} | grep -c 'application.name = \"Lalia\"' || true").strip() != b"0"

    def listen(self, seconds):
        """Records what the loudspeaker plays, while other things happen."""
        return subprocess.Popen(["docker", "exec", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box, "timeout", str(seconds),
                                 "parec", "--device=ears.monitor", "--format=s16le", f"--rate={RATE}", "--channels=1",
                                 "--latency-msec=20"], stdout=subprocess.PIPE)

    def clock(self, device, hz, seconds):
        meter = subprocess.Popen(["docker", "exec", "--interactive", "--env=XDG_RUNTIME_DIR=/tmp/run", self.box,
                                  "python3", "-", device, str(hz), str(seconds)],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        meter.stdin.write(CLOCK.encode())
        meter.stdin.close()
        return meter

    def join(self):
        self.do("xdotool search --onlyvisible --name '^Lalia$' windowactivate --sync "
                f"mousemove --window %1 {JOIN} click 1")
        self.until("sound of Lalia", "pactl list sink-inputs | grep -q 'application.name = \"Lalia\"'")

    def hold(self):
        """Chooses to hold a key. Without noise suppression, which would remove a tone."""
        for place in SETTINGS, NOISE, HOLD, SETTINGS:
            self.click(place)
            time.sleep(1)
        self.until("closed microphone", "! pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")


def first_words(speaker, listener):
    """How long after the press on Join the other side hears someone who speaks already."""
    speaker.microphone("talk")
    time.sleep(1)
    there = listener.listen(20)
    time.sleep(1)
    begin = time.monotonic()
    speaker.join()
    data = there.communicate()[0]
    end = time.monotonic()
    samples = array.array("h", data[:len(data) // 2 * 2])
    loud = [at / RATE for at in range(0, len(samples) - 480, 480) if max(map(abs, samples[at:at + 480])) > 300]
    expect(loud, f"{listener.name} hears nothing of the first words")
    # The recording ends with its program, so its last sample is about now.
    heard = end - len(samples) / RATE + loud[0] - begin
    print(f"first words: {listener.name} hears {speaker.name} {heard:.2f} s after the press on Join, give or take 0.2 s", flush=True)


def speech(speaker, listener):
    """As the app comes, it sends while someone speaks, and nothing in the pauses."""
    speaker.microphone("speech")
    listener.microphone("silent")
    time.sleep(8)  # The voice detection and the noise suppression begin.
    there, here = listener.listen(24), speaker.listen(24)
    time.sleep(1)
    speaker.picture("speech")
    step, loud = RATE // 10, []
    for recording in there, here:
        data = recording.communicate()[0]
        samples = array.array("h", data[:len(data) // 2 * 2])
        loud.append([max(map(abs, samples[at:at + step])) > 300 for at in range(0, len(samples) - step, step)])
    heard = "".join("x" if each else "." for each in loud[0])
    print(f"speech: {listener.name} heard, by tenths of a second: {heard}. {speaker.name} heard {sum(loud[1])} of its own.", flush=True)
    pauses = [part for part in heard.split("x") if len(part) >= 25]
    expect(0.25 < heard.count("x") / len(heard) < 0.75 and len(pauses) >= 2, "the voice and its pauses do not come over")
    expect(not any(loud[1]), f"{speaker.name} hears its own voice")


def talk(speaker, listener, what, late=0):
    """The talk key is held for 20 seconds. Only the other side hears it, and only then.

    LATE is how long the sound devices may sleep before the counting starts."""
    hz = TONES[speaker.name]
    speaker.do(f"xdotool keydown {TALK}")  # Activating the window again would let go.
    speaker.until("open microphone", "pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
    time.sleep(1 + late)
    there, here = listener.listen(20), speaker.listen(20)
    expect(speaker.uses("source-outputs", "microphone"), "the app listens to another microphone")
    expect(listener.uses("sink-inputs", "ears"), "the app plays on another loudspeaker")
    speaker.picture(what.replace(" ", "-"))
    heard, own = bursts(there, hz), bursts(here, hz)
    speaker.do(f"xdotool keyup {TALK}")
    time.sleep(1)
    after = bursts(listener.listen(3), hz)
    gap = max(b - a for a, b in zip([0, *heard], [*heard, 20]))
    print(f"{what}: {listener.name} heard {len(heard)} bursts of {speaker.name}, longest time between two "
          f"{gap:.2f} s, after the release {len(after)}. {speaker.name} heard {len(own)} of its own.", flush=True)
    if gap >= 1 or after or own:
        raise SystemExit("FAILED")
    return len(heard)


def expect(right, what):
    if not right:
        raise SystemExit(f"FAILED: {what}")


def quiet(speaker, listener, what):
    """The microphone is closed and the other side hears nothing."""
    expect(not speaker.streams("source-outputs"), f"{what}: the microphone is open")
    expect(not bursts(listener.listen(3), TONES[speaker.name]), f"{what}: {listener.name} still hears {speaker.name}")
    print(f"{what}: the microphone is closed and {listener.name} hears nothing", flush=True)


def own_steps(anna, ben):
    """What Anna does with the screen in a call."""
    muted = anna.part(STATUS)
    third = anna.do("pactl load-module module-null-sink sink_name=third sink_properties=device.description=Third").decode().strip()
    anna.do(f"xdotool keydown {TALK}")
    anna.until("open microphone", "pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
    time.sleep(1)
    expect(anna.part(STATUS) != muted, "the bar says how to talk while the microphone is open")
    anna.do(f"xdotool keyup {TALK}")
    closed = anna.part(LIST)
    anna.click(AUDIO)
    time.sleep(1)
    expect(anna.part(LIST) != closed, "the list of sound devices does not open")
    anna.picture("choice")
    anna.click(THIRD)
    time.sleep(1)
    anna.click(APPLY)
    time.sleep(2)
    expect(anna.uses("sink-inputs", "third"), "the sound does not play on the third loudspeaker")
    expect(anna.part(LIST) == closed, "the list of sound devices stays open")
    quiet(anna, ben, "another loudspeaker")
    talk(anna, ben, "after another loudspeaker", late=2)

    anna.do(f"xdotool keydown {TALK}")
    anna.until("open microphone", "pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
    anna.do(f"pactl unload-module {third}")
    anna.until("closed microphone", "! pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
    time.sleep(1)
    anna.picture("lost")
    expect(anna.part(STATUS) == muted, "the bar does not say how to talk after the loudspeaker is gone")
    quiet(anna, ben, "loudspeaker gone, key still held")
    anna.do(f"xdotool keyup {TALK}")
    talk(anna, ben, "after the lost loudspeaker", late=2)

    anna.leave()
    time.sleep(1)
    alone = ben.part(OTHER)
    anna.join()
    time.sleep(1)
    expect(anna.part(STATUS) == muted, "the bar does not say how to talk after joining again")
    quiet(anna, ben, "left and joined again")
    talk(anna, ben, "after joining again", late=2)

    ben.picture("before-close")
    expect(ben.part(OTHER) != alone, "Ben's list does not show Anna")
    anna.do(f"xdotool keydown {TALK}")
    anna.until("open microphone", "pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
    # openbox ignores the buttons of the title bar while a key is down.
    anna.do("xdotool key alt+F4")
    anna.until("end of the app", "! pgrep -x lalia-app && ! pactl list clients | grep -q 'application.name = \"Lalia\"'")
    time.sleep(1)
    expect(not bursts(ben.listen(3), TONES["anna"]), "Ben still hears Anna after her window closed")
    ben.picture("after-close")
    expect(ben.part(OTHER) == alone, "Ben's list still shows Anna")
    print("window closed while talking: the app and its sound streams are gone, and Ben sees it", flush=True)


def tones(lines):
    """When each tone of CLOCK's output began. A pause of a second separates two."""
    found, last = [], 0
    for at, loud in (map(float, line.split()) for line in lines):
        if loud > HEARD:
            if at - last > 1:
                found.append(at)
            last = at
    return found


def long_call(sides, out):
    """Both talk for MINUTES. Every tone is heard, and the delay does not grow."""
    for side in sides:
        side.microphone("rare")
        side.do(f"xdotool keydown {TALK}")
    time.sleep(5)
    before = [side.memory() for side in sides]
    pairs = [(speaker, listener) for speaker in sides for listener in sides if speaker is not listener]
    meters = [(listener.clock("ears.monitor", TONES[speaker.name], 60 * MINUTES + 4),
               speaker.clock("mic.monitor", TONES[speaker.name], 60 * MINUTES)) for speaker, listener in pairs]
    failed = False
    for (speaker, listener), (there, here) in zip(pairs, meters):
        lines = [meter.stdout.read().decode().splitlines() for meter in (here, there)]
        for name, one in zip(("said", "heard"), lines):
            (out / f"{name}-{speaker.name}.txt").write_text("\n".join(one))
        said, heard = map(tones, lines)
        found = [[1000 * (h - s) for h in heard if 0 <= h - s < 2] for s in said]
        delays = [each[0] for each in found if each]
        lost = len(found) - len(delays)
        print(f"{MINUTES} minutes: {speaker.name} gave {len(said)} tones, {listener.name} missed {lost}.")
        if len(delays) < 40:
            raise SystemExit("FAILED: too few tones to compare")
        start, end = statistics.median(delays[:20]), statistics.median(delays[-20:])
        print(f"  Delay in ms: first 20 tones {start:.0f}, last 20 {end:.0f}, "
              f"shortest {min(delays):.0f}, longest {max(delays):.0f}", flush=True)
        failed |= lost > 0 or abs(end - start) > 40
    for side in sides:
        side.do(f"xdotool keyup {TALK}")
    for side, start in zip(sides, before):
        print(f"{side.name}: memory {start} MB at the start, {side.memory()} MB at the end", flush=True)
    if failed:
        raise SystemExit("FAILED")


def main():
    folder, out = (Path(p).resolve() for p in sys.argv[1:3])
    out.mkdir(parents=True)
    boxes = [f"{NAME}-{name}" for name in TONES]
    # A run that was killed leaves them.
    subprocess.run(["docker", "rm", "--force", *boxes], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run(["docker", "network", "rm", NAME], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    docker("build", "--tag", NAME, "-", input=IMAGE.encode())
    docker("network", "create", "--internal", NAME)
    sides = []
    try:
        for name in TONES:
            sides.append(Side(name, folder, out))
        anna, ben = sides
        anna.start(ben)
        ben.start(anna)
        anna.connected()
        ben.connected()
        time.sleep(2)  # The picture is for a person. Let the last frame arrive.
        anna.picture("start")
        ben.join()
        first_words(anna, ben)
        anna.picture("joined")
        speech(anna, ben)
        for side in sides:
            side.hold()
            side.microphone("fast")
        anna.picture("hold")
        without = talk(anna, ben, "first call", late=2), talk(ben, anna, "first call", late=2)
        ben.do("pkill -KILL -x lalia-app")
        ben.start(anna)
        ben.connected()
        ben.join()
        talk(ben, anna, "after a restart", late=2)
        talk(anna, ben, "after a restart", late=2)
        for first, other in (anna, ben), (ben, anna):
            for side in sides:
                side.leave()
            for side in sides:
                side.join()
            talk(first, other, "right after joining", late=2)
            talk(other, first, "after that", late=0)
        for side in sides:
            side.microphone("slow")
        talk(anna, ben, "with a slow microphone", late=3)
        talk(ben, anna, "with a slow microphone", late=3)
        anna.microphone("silent")
        anna.do(f"xdotool keydown {TALK}")
        time.sleep(5)
        anna.do("pactl list source-outputs | grep -q 'application.name = \"Lalia\"'")
        anna.picture("silent")
        anna.do(f"xdotool keyup {TALK}")
        print("anna: a silent microphone stays open", flush=True)
        for side in sides:
            side.microphone("fast")
            side.do("tc qdisc add dev eth0 root netem loss 5%")
        lossy = talk(anna, ben, "with loss"), talk(ben, anna, "with loss")
        for side in sides:
            print(side.name, side.do("tc -s qdisc show dev eth0").decode().strip())
        if any(b < 0.9 * a for a, b in zip(without, lossy)):
            raise SystemExit("FAILED: more than a tenth of the bursts is lost")
        for side in sides:
            side.do("tc qdisc del dev eth0 root")
            docker("exec", "--detach", side.box, "bash", "-c", STALLS)
        time.sleep(1)
        talk(anna, ben, "with a network that stalls")
        talk(ben, anna, "with a network that stalls")
        for side in sides:
            side.do("kill $(cat /tmp/stalls.pid); tc qdisc del dev eth0 root")
            held = side.do("cat /tmp/stalls.txt").decode().splitlines()
            print(f"{side.name}: bytes and packets held back by each stall: {held}", flush=True)
            # Without voice it is less than half of that. This side talks for six stalls.
            expect(sum(int(line.split()[0]) > 1000 for line in held) >= 5, "the network did not stall while this side talked")
        if MINUTES:
            print("The short calls are good.", flush=True)
            long_call(sides, out)
            for side in sides:
                side.microphone("fast")
        own_steps(anna, ben)
        print("GREEN")
    finally:
        for side in sides:
            for name in ("/tmp/app.txt", "/tmp/earlier.txt", side.log):
                data = subprocess.run(["docker", "exec", side.box, "cat", name], stdout=subprocess.PIPE).stdout
                (out / f"{side.name}-{Path(name).name}").write_bytes(data)
        subprocess.run(["docker", "rm", "--force", *boxes], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["docker", "network", "rm", NAME], stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
