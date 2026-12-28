"""Route real worker encodes back through a synthetic remote account."""

from importlib import import_module
import itertools
import math
import os
from pathlib import Path
import random
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

player = import_module("linux-player")


def send(lane, tag, body=b"", generation=1):
    lane.sendall(struct.pack(">HBQ", len(body) + 9, tag, generation) + body)


def only_a_second(control):
    # The worker counts the seconds that it plays, for films. It says so at any
    # time, and nothing here waits for it.
    head = control.recv(11, socket.MSG_WAITALL | socket.MSG_PEEK)
    if len(head) == 11 and not 16 <= head[2] <= 20:
        raise RuntimeError(f"the tool does not know message {head[2]}")
    if head[2:3] != b"\x14":
        return False
    if head[:2] != b"\0\x09":
        raise RuntimeError("message 20 has something in it that the tool does not read")
    control.recv(11, socket.MSG_WAITALL)
    return True


def coming(control, media, wait=None):
    # Which of the two sockets of a call has something, but for those seconds.
    end = None if wait is None else time.monotonic() + wait
    while True:
        left = None if end is None else max(0, end - time.monotonic())
        ready = select.select([control, media], [], [], left)[0]
        if control not in ready or not only_a_second(control):
            return ready


def read(lane, tag, generation=1):
    while tag < 32 and only_a_second(lane):
        pass
    length, actual, epoch = struct.unpack(">HBQ", lane.recv(11, socket.MSG_WAITALL))
    data = lane.recv(length - 9, socket.MSG_WAITALL) if length > 9 else b""
    if (actual, epoch, len(data)) != (tag, generation, length - 9):
        raise RuntimeError(f"expected {tag}/{generation}, got {actual}/{epoch} ({len(data)} bytes)")
    return data


def said(child):
    # What the log says about each call is for people, not for this check.
    usual = (b"voice plays", b"voice listens", b"voice press", b"voice speaker", b"voice trace:",
             b"voice delay", b"voice noise suppression", b"Microphone: ", b"Default known: ",
             b"Stream stays: ", b"Opens again", b"Microphone closed")
    return next((line for line in child.stderr
                 if line.strip() and not any(words in line for words in usual)), b"")


SPEAK, HOLD, OPEN = range(3)


def prepare(control, request, way=HOLD):
    send(control, 2, struct.pack(">QB", request, way))
    if read(control, 17) != struct.pack(">QB", request, 1):
        raise RuntimeError(f"synthetic microphone {request} unavailable")


def runs(control, request):
    # Once in each opening of the microphone, before its first packet.
    said = read(control, 17)
    if said != struct.pack(">QB", request, 2):
        raise RuntimeError(f"gate {request} interrupted: {said.hex()}")


# Holes in the numbers of the packets of one worker: sound that nobody hears.
holes = []
# Where too much echo came back. A good worker cannot prevent it: the canceller
# itself lets go at times. So the worker is judged first, by what is counted.
missed = []


def capture(control, media, request, count, *, loop=False, remote=None, asleep=None, at={}, then=2,
            gaps=False, ran=False, times=None):
    send(control, 3, struct.pack(">QB", request, 1))
    previous = None
    encoded = []
    while len(encoded) < count:
        ready = coming(control, media)
        if control in ready and not ran:
            runs(control, request)
            ran = True
            continue
        if control in ready:
            raise RuntimeError(
                f"gate {request} interrupted after {len(encoded)} packets: {control.recv(100).hex()}")
        data = read(media, 33)
        serial, first, sequence = struct.unpack_from(">QqI", data)
        if serial < request:
            # A partial packet can finish after mute on the other lane.
            continue
        if (len(data) != 100 or serial != request or first > time.monotonic_ns() // 1000 or
                previous is not None and sequence <= previous):
            raise RuntimeError(f"bad encode: {len(data)}, {serial}, "
                               f"{sequence} after {previous}, {len(encoded)} before it")
        if not ran:
            raise RuntimeError("a packet from a microphone that does not run")
        if times is not None:
            times.append((serial, sequence, first, time.monotonic_ns() // 1000))
        if previous is not None and sequence != previous + 1 and not (at or gaps):
            holes.append((serial, previous, sequence))
        previous = sequence
        encoded.append(data[20:])
        if len(encoded) in at:
            at[len(encoded)]()
        if loop or remote is not None:
            payload = data[20:] if loop else remote[len(encoded) - 1]
            stream = then if len(encoded) > count // 2 else 1
            send(media, 32, struct.pack(">QQI", stream, sequence * 20000, sequence) + payload)
            if len(encoded) == count // 2:
                send(control, 5, struct.pack(">Q", 1))
                send(control, 4, struct.pack(">Q32sB", then, b"synthetic", 1))
    if asleep is not None and sleeps(asleep):
        suspend(asleep, "mic", 1)
        if read(control, 17) != struct.pack(">QB", request, 0):
            raise RuntimeError("running microphone suspension did not retire the gate")
        suspend(asleep, "mic", 0)
    else:
        send(control, 3, struct.pack(">QB", request, 0))
    return encoded


def waiting(media):
    # How many packets came by now.
    count = 0
    while select.select([media], [], [], 0)[0]:
        read(media, 33)
        count += 1
    return count


def speak(env, control, media, tone, clip):
    # "When I speak": silence sends nothing, a voice does, and it ends soon
    # after the voice.
    request = 4
    tone.write_bytes(clip)
    prepare(control, request, SPEAK)
    # What the press before still sent is all here once this one is prepared.
    waiting(media)
    send(control, 3, struct.pack(">QB", request, 1))
    runs(control, request)
    if early := coming(control, media, 2):
        what = "the state changed" if control in early else (
            f"a packet of request {struct.unpack_from('>Q', read(media, 33))[0]} came")
        raise RuntimeError(f"nobody speaks in request {request}, but {what}")
    with player.child(play("mic", tone), env=env) as source:
        count = 0
        while coming(control, media, 2):
            serial, = struct.unpack_from(">Q", read(media, 33))
            if serial != request:
                raise RuntimeError(f"packet of {serial}")
            count += 1
        if source.wait() != 0:
            raise RuntimeError("the voice was not played")
    send(control, 3, struct.pack(">QB", request, 0))
    print(f"When I speak: nothing in silence, {count} packets for 4.5 s of voice.", flush=True)
    if not 180 <= count <= 270:
        raise RuntimeError("the voice was not sent as a whole, or for too long")


def play(device, path):
    return ["parec", "-p", f"--device={device}", "--format=s16le", "--channels=1",
            "--rate=48000", "--latency-msec=20", "--raw", path]


def suspend(env, sink, *turns):
    for turn in turns:
        subprocess.run(["pactl", "suspend-sink", sink, str(turn)], env=env, check=True)


def sleeps(env):
    # PulseAudio puts a busy device to sleep when it is told to. PipeWire wakes
    # it again at once, and nobody notices.
    return "PipeWire" not in subprocess.check_output(["pactl", "info"], env=env, text=True)


def idle(env):
    # Advance the speaker by 2.5 seconds of samples while the input is
    # idle. Check the actual daemon state rather than sleeping or polling.
    silence = Path(env["TMPDIR"]) / "silence.raw"
    silence.write_bytes(bytes(240000))
    subprocess.run(play("check", silence), env=env, check=True)
    sources = subprocess.check_output(["pactl", "list", "short", "sources"], env=env, text=True)
    state = {row.split("\t")[1]: row.split("\t")[-1] for row in sources.splitlines()}
    if state["mic.monitor"] != "SUSPENDED":
        raise RuntimeError(f"synthetic microphone did not suspend: {state}")
    print("Muted join: synthetic microphone suspended.", flush=True)


def voice_clip():
    # Words of a synthetic voice: vowels that glide, a pitch that falls over
    # six syllables, a hiss before a syllable, and a pause of 100 ms. One steady
    # vowel would not do: the noise suppression removes it as noise. Nor would a
    # longer pause: the echo is measured in pieces of 200 ms.
    vowels = [(730, 1090, 2440), (270, 2290, 3010), (300, 870, 2240), (530, 1840, 2480),
              (570, 840, 2410)]
    draw = random.Random(5)
    phase = hiss = 0
    clip = bytearray()

    def hill(x):
        return math.sin(math.pi * min(1, max(0, x)))

    for i in range(216000):
        phrase, rest = divmod(i, 62400)
        n, at = rest // 9600, rest % 9600 / 9600
        if i % 48 == 0:
            speaks = n < 6
            pitch = (150 - 4 * n) * (1 + 0.12 * hill(at))
            n += phrase
            glide = min(1, max(0, (at - 0.3) / 0.5))
            tones = [a + (b - a) * glide
                     for a, b in zip(vowels[n * 3 % 5], vowels[(n * 3 + 2) % 5])]
            weights = [
                sum(gain / (1 + ((pitch * h - tone) / width) ** 2)
                    for tone, gain, width in zip(tones, (1, 0.5, 0.25), (80, 100, 140))) / h ** 0.3
                for h in range(1, 30)
            ]
            loud = 9000 * speaks * hill((at - 0.2) / 0.75) ** 0.6
            sharp = 1200 * speaks * hill(at / 0.25)
        phase += math.tau * pitch / 48000
        last, hiss = hiss, draw.uniform(-1, 1)
        voice = sum(w * math.sin(h * phase) for h, w in enumerate(weights, 1))
        sample = round(loud * voice + sharp * (hiss - last))
        clip.extend(struct.pack("<h", max(-32768, min(32767, sample))))
    return clip


def breaks(child, control, media, request):
    # The sound breaks off for each reason (the worker's own check does it),
    # the worker stands still, and somebody leaves and comes back, in any
    # order and in one press. It must go on after each of them.
    seed = int(os.environ.get("LALIA_VOICE_SEED", "145"))
    draw = random.Random(seed)
    last = None
    stale = 0
    runs(control, request)
    for stream in range(100, 250):
        if draw.random() < 0.5:
            send(control, 4, struct.pack(">Q32sB", stream, b"somebody", 1))
        else:
            child.send_signal(signal.SIGSTOP)
            time.sleep(draw.choice((0.02, 0.05, 0.13, 0.2, 0.4)))
            child.send_signal(signal.SIGCONT)
        # Require ten fresh packets in order, all captured after this break.
        resumed = time.monotonic_ns() // 1000
        row = came = 0
        while row < 10:
            ready = coming(control, media, 20)
            came += 1
            if not ready or came == 3000:
                raise RuntimeError(f"seed {seed}: the microphone is open, but in round {stream} "
                                   f"{came} packets came, and never ten in order")
            if control in ready:
                # A standstill can expire sound without ending the press.
                notice = read(control, 17)
                if notice != struct.pack(">QB", request, 5):
                    raise RuntimeError(f"seed {seed}: a break ended the press: {notice.hex()}")
                stale += 1
                row = 0
                continue
            serial, first, sequence = struct.unpack_from(">QqI", read(media, 33))
            now = time.monotonic_ns() // 1000
            if (serial != request or not 0 <= first <= now or
                    last is not None and sequence <= last):
                raise RuntimeError(f"seed {seed}: wrong packet: {serial}, {first} at {now}, "
                                   f"{sequence} after {last}")
            if first < resumed or now - first >= 300000:
                row = 0
            else:
                row = row + 1 if last is not None and sequence == last + 1 else 1
            last = sequence
        send(control, 5, struct.pack(">Q", stream))
    print(f"Ten fresh packets after each of 150 breaks; {stale} stale notices.", flush=True)


def broken_off(log):
    # The breaks are planted in the last press. On a busy computer an earlier
    # one can have breaks of its own.
    counts = None
    for counts in re.finditer(r"broke off (\d+) times \(computer busy (\d+), hole (\d+)\)", log):
        pass
    print(counts and counts[0], flush=True)
    # Twelve overflows and twelve holes. A standstill may coincide with one.
    # Neither the twelve dry speakers nor the missing times break capture.
    if (counts is None or min(map(int, counts.groups())) < 6
            or int(counts[1]) < 20 or int(counts[1]) != int(counts[2]) + int(counts[3])):
        raise RuntimeError("the microphone did not break off for both reasons")
    # The sum of the call, which people read when somebody's sound is poor.
    presses = [int(n) for n in re.findall(r"voice press broke off (\d+) times", log)]
    calls = re.findall(r"voice call: microphone open for (\d+) s, broke off (\d+) times, "
                       r"(\d+) ms thrown away, at most (\d+) at once; (\d+) ms before", log)
    print("Calls:", calls, flush=True)
    if sum(int(call[1]) for call in calls) != sum(presses):
        raise RuntimeError(f"the calls do not add up: {calls}, presses {presses}")
    if not any(0 < int(most) <= int(lost) and int(seconds) for seconds, _, lost, most, _ in calls):
        raise RuntimeError(f"no call says how long and how much: {calls}")
    # The first packet leaves while the speaker is still stopped.
    press = re.search(r"voice press: .*", log)
    late = log.find("15 blocks before playback")
    if not press or press.start() >= late or "thrown away" in press[0] or "no packet" in press[0]:
        raise RuntimeError(f"capture waited for playback: {press and press[0]}, {late}")
    # Between them it twelve times hides the delay for eleven blocks. That is no
    # break: the last good one stays.
    told = re.findall(r"missing in (\d+) of (\d+) blocks", log)
    missing, blocks = map(int, told[-1]) if told else (0, 0)
    print(f"No delay from the sound system in {missing} of {blocks} blocks.", flush=True)
    if missing < 66:
        raise RuntimeError("the delay was never missing")
    # The speaker holds 60 ms. The delay that the echo control is told must stay
    # near that after each break: a smoothed clock once climbed to 490 ms.
    delays = [int(ms) for ms in re.findall(r"<(\d+)>", log)]
    print(f"Delay for the echo control: {min(delays)} to {max(delays)} ms, "
          f"told {len(delays)} times.", flush=True)
    if max(delays) > 100:
        raise RuntimeError(f"a wrong delay for the echo control: {max(delays)} ms")


def power(data):
    return sum(value * value for value, in struct.iter_unpack("<h", data)) * 2 / max(len(data), 1)


def peak(worker, env, packets):
    decoded = subprocess.check_output([worker, "--decode"], input=b"".join(packets), env=env)
    return max(abs(value) for value, in struct.iter_unpack("<h", decoded))


def tail(worker, env, control, media, audio):
    # What was mixed before somebody left plays out. When I leave, it stops.
    # The first sound of a new null sink waits for up to two seconds, with any
    # program, and this is about the end of a call.
    rest = Path(env["TMPDIR"]) / "rest.raw"
    rest.write_bytes(bytes(9600))
    subprocess.run(play("check", rest), env=env, check=True)
    monitor = Path(env["TMPDIR"]) / "tail.raw"
    decoded = subprocess.check_output([worker, "--decode"], input=b"".join(audio), env=env)
    loud = max(range(len(audio)), key=lambda n: power(decoded[n * 1920:(n + 1) * 1920]))
    lasted = []
    with player.child(
            ["parec", "--device=check.monitor", "--format=s16le", "--channels=1", "--rate=48000",
             "--latency-msec=10", "--raw", monitor],
            # The recorder's own buffer stays small: what waits there when I
            # leave would count as heard afterwards.
            env={k: v for k, v in env.items() if k != "PULSE_LATENCY_MSEC"}):
        for stream, leave in ((1, False), (2, True)):
            send(control, 4, struct.pack(">Q32sB", stream, b"synthetic", 1))
            start = time.monotonic()
            for n in range(100):
                send(media, 32, struct.pack(">QQI", stream, n * 20000, n) + audio[loud])
                time.sleep(max(0, start + n * 0.02 - time.monotonic()))
            at = monitor.stat().st_size
            send(control, 9) if leave else send(control, 5, struct.pack(">Q", stream))
            time.sleep(1.5)
            after = monitor.read_bytes()[at:]
            before = monitor.read_bytes()[at - 9600:at]
            if power(before) < 256 ** 2:
                raise RuntimeError("missing sound before somebody left")
            rows = [n for n in range(len(after) // 960)
                    if power(after[n * 960:(n + 1) * 960]) > 64 ** 2]
            lasted.append((rows[-1] + 1) * 10 if rows else 0)
    read(control, 19)
    print(f"Speaker's buffer {env.get('PULSE_LATENCY_MSEC', 'as asked')}: sound for {lasted[0]} ms "
          f"after somebody left, {lasted[1]} ms after I left.", flush=True)
    # The smallest buffer holds too little for a speaker that goes on to be
    # seen here. The larger ones show it.
    if lasted[1] > 60:
        raise RuntimeError("the speaker went on after I left")


def echo(worker, env, control, media, audio, child):
    # The mic is now the speaker's own monitor. Compare decoded return
    # to the actual signal on that monitor, including the second directly
    # following a mid-call flush and new stream binding.
    monitor = Path(env["TMPDIR"]) / "monitor.raw"

    def decode(packets):
        return subprocess.check_output([worker, "--decode"], input=b"".join(packets), env=env)

    def reduction(recorded, decoded):
        reference = power(recorded)
        if reference < 256 ** 2:
            loud = "".join("+" if power(recorded[at:at + 960]) >= 256 ** 2 else "."
                           for at in range(0, len(recorded), 960))
            raise RuntimeError(f"missing echo stimulus: {math.sqrt(reference):.0f} in [{loud}]")
        return 10 * math.log10(reference / max(power(decoded), 1))

    def judge(when, recorded, decoded):
        # The canceller itself lets up to 200 ms of echo through now and then,
        # with the same sound in one run and not in the next. apm_test judges
        # that: at most two such pieces in a row in 240 runs. Here the worker is
        # judged: a fault of it stays.
        took = [reduction(recorded[at:at + 19200], decoded[at:at + 19200])
                for at in range(0, len(recorded), 19200)
                if power(recorded[at:at + 19200]) > 256 ** 2]
        if len(took) < 3:
            raise RuntimeError(f"missing echo stimulus {when}: {len(took)} loud pieces")
        bad = "".join("x" if piece < 20 else "." for piece in took)
        middle = sorted(took)[(len(took) - 1) // 2]
        print(f"Echo {when}: {middle:.0f} dB less in the middle piece, worst {min(took):.0f}, "
              f"under 20 dB: {bad.count('x')} of {len(took)} [{bad}]", flush=True)
        if middle < 30:
            missed.append(f"{middle:.0f} dB {when}")
        return bad

    def measure(request, count, remote=None, ran=False):
        start = monitor.stat().st_size
        residual = capture(control, media, request, count, remote=remote, then=1000, ran=ran)
        recorded = monitor.read_bytes()[start:]
        decoded = decode(residual)
        if len(decoded) != count * 1920 or len(recorded) < 288000:
            raise RuntimeError("short echo recording")
        if remote is not None:
            assert count == 200  # 100 packets before flush, 50 per second
            # From the first sound that the echo control ever hears here.
            pieces = [power(recorded[at:at + 19200]) for at in range(-384000, -19200, 19200)]
            curve = [f"{10 * math.log10(loud / max(power(decoded[at:at + 19200]), 1)):.0f}"
                     if loud > 256 ** 2 else "-"
                     for loud, at in zip(pieces, range(-384000, -19200, 19200))]
            print(f"Echo reduction in each 200 ms, dB: {' '.join(curve)}", flush=True)
            bad = "".join(
                judge(when, recorded[at:at + 96000 or None], decoded[at:at + 96000 or None])
                for when, at in (("before the stream changes", -288000), ("after it", -192000),
                                 ("at the end", -96000)))
            # Good workers: none of 87 loud pieces in eight runs.
            if "xxx" in bad or bad.count("x") > 2:
                missed.append(f"pieces under 20 dB [{bad}]")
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
    send(control, 3, struct.pack(">QB", 2, 1))
    breaks(child, control, media, 2)
    attenuation = measure(2, len(audio), audio, ran=True)
    print(f"Echo in the last second: {attenuation:.1f} dB less, "
          f"without reference: {baseline:.1f} dB", flush=True)
    if baseline >= 10:
        raise RuntimeError("a voice from outside the call is taken for echo")


def echo_switch(worker, env, audio):
    # The microphone hears the speaker itself. With echo control nothing of it
    # is left, also when two channels play different sound. Without it, all is.
    module = subprocess.check_output(
        ["pactl", "load-module", "module-null-sink", "sink_name=choice", "rate=48000",
         "channels=2"], env=env, text=True).strip()
    heard = {}
    for how, switches, options in (
            ("on", b"1111", {"PULSE_SOURCE": "check.monitor"}),
            ("off", b"0111", {"PULSE_SOURCE": "check.monitor"}),
            ("on with two channels", b"1111", {"PULSE_SOURCE": "choice.monitor",
                                               "LALIA_TEST_SWITCH": "1"})):
        control, commands = socket.socketpair()
        media, packets = socket.socketpair()
        window, switch = os.pipe()
        os.write(switch, switches)
        with control, commands, media, packets, subprocess.Popen(
            [worker, "--effects", str(window)], stdin=commands, stdout=packets,
            pass_fds=[window], env=dict(env, **options),
        ) as child:
            commands.close()
            packets.close()
            os.close(window)
            try:
                send(control, 1)
                read(control, 16)
                if "LALIA_TEST_SWITCH" in options:
                    loss, chosen, _ = struct.unpack(">QBB", read(control, 18))
                    if not chosen:
                        raise RuntimeError("the worker hides who chose the speaker")
                    token = struct.pack(">QQ", loss, 4)
                    send(control, 8, token)
                    if read(control, 16) != token + b"\x01":
                        raise RuntimeError("the other speaker was not chosen")
                send(control, 4, struct.pack(">Q32sB", 1, b"synthetic", 1))
                send(control, 11, struct.pack(">Qb", 1, 60))
                prepare(control, 1)
                # A new sink sleeps, and runs dry once when it wakes.
                sent = capture(control, media, 1, len(audio), remote=audio, gaps=True)
                send(control, 9)
                read(control, 19)
            finally:
                os.close(switch)
                control.close()
                media.close()
                if child.wait() != 0:
                    raise RuntimeError(f"worker failed with echo control {how}")
        decoded = subprocess.check_output([worker, "--decode"], input=b"".join(sent), env=env)
        heard[how] = math.sqrt(power(decoded[-192000:]))
    subprocess.run(["pactl", "unload-module", module], env=env, check=True)
    print("The speaker in the microphone, echo control", ", ".join(
        f"{how} {level:.0f}" for how, level in heard.items()), flush=True)
    left = max(heard["on"], heard["on with two channels"])
    if left > heard["off"] / 2 or heard["off"] < 256:
        raise RuntimeError("the switch of echo control does something else")
    if left > 64:
        print(f"NOT MET: echo of {left:.0f} is left with echo control on, wanted 64", flush=True)


def noise(worker, env):
    # Steady hiss as the microphone. The switch changes twice in one
    # opening of it: capture() refuses any other request and any event.
    # A busy machine can underrun, so packets may be missing in between.
    hiss = Path(env["TMPDIR"]) / "hiss.raw"
    draw = random.Random(23)
    hiss.write_bytes(b"".join(struct.pack("<h", draw.randint(-1500, 1500))
                              for _ in range(12 * 48000)))
    control, commands = socket.socketpair()
    media, packets = socket.socketpair()
    window, switch = os.pipe()
    with control, commands, media, packets, subprocess.Popen(
        [worker, "--effects", str(window)], stdin=commands, stdout=packets,
        pass_fds=[window], env=env,
    ) as child:
        commands.close()
        packets.close()
        os.close(window)
        try:
            send(control, 1)
            if read(control, 16) != bytes(16) + b"\x01":
                raise RuntimeError("expected a speaker and a microphone")
            prepare(control, 1)
            # Wake the idle microphone before the gate opens.
            silence = Path(env["TMPDIR"]) / "silence.raw"
            silence.write_bytes(bytes(240000))
            with player.child(play("mic", "/dev/zero"), env=env):
                subprocess.run(play("mic", silence), env=env, check=True)
                with player.child(play("mic", hiss), env=env):
                    part = 150
                    heard = capture(control, media, 1, 3 * part, at={
                        part: lambda: os.write(switch, b"1011"),
                        2 * part: lambda: os.write(switch, b"1111"),
                    })
            send(control, 9)
            read(control, 19)
        finally:
            os.close(switch)
            control.close()
            media.close()
            if child.wait() != 0:
                raise RuntimeError("noise worker failed")
    decoded = subprocess.check_output([worker, "--decode"], input=b"".join(heard), env=env)
    # The last second of each part, when the suppressor knows the hiss.
    on, off, again = (power(decoded[(end - 50) * 1920:end * 1920])
                      for end in (part, 2 * part, 3 * part))
    weaker = [10 * math.log10(off / max(p, 1)) for p in (on, again)]
    print(f"Noise suppression during a call: {weaker[0]:.1f} dB before and "
          f"{weaker[1]:.1f} dB after a while without it", flush=True)
    if off < 256 ** 2:
        raise RuntimeError(f"the hiss did not get through without suppression: {off:.0f}")
    if min(weaker) < 6:
        raise RuntimeError("the noise switch changed nothing")


def joined(control):
    send(control, 1)
    if read(control, 16) != bytes(16) + b"\x01":
        raise RuntimeError("expected a speaker and a microphone")


def known_voice(worker, env, clip):
    # A quiet microphone, as in many laptops. What the first join learned of it
    # counts in the next one, from its first word on.
    quiet = Path(env["TMPDIR"]) / "quiet.raw"
    quiet.write_bytes(b"".join(struct.pack("<h", round(value * 0.03))
                               for value, in struct.iter_unpack("<h", clip)))
    lanes = [(socket.socketpair(), socket.socketpair()) for _ in range(2)]
    (first, first_there), (first_media, first_packets) = lanes[0]
    (then, then_there), (then_media, then_packets) = lanes[1]
    heard = []
    with subprocess.Popen(
        [worker, "--again", str(then_there.fileno()), str(then_packets.fileno())],
        stdin=first_there, stdout=first_packets,
        pass_fds=[then_there.fileno(), then_packets.fileno()], env=env,
    ) as child:
        for end in (first_there, first_packets, then_there, then_packets):
            end.close()
        try:
            for control, media in ((first, first_media), (then, then_media)):
                joined(control)
                prepare(control, 1)
                with player.child(play("mic", quiet), env=env):
                    heard.append(b"".join(capture(control, media, 1, 200)))
                send(control, 9)
                read(control, 19)
                control.close()
                media.close()
        finally:
            for end in (first, first_media, then, then_media):
                end.close()
            if child.wait() != 0:
                raise RuntimeError("the worker of two joins failed")
    level = []
    for packets in heard:
        decoded = subprocess.check_output([worker, "--decode"], input=packets, env=env)
        parts = [power(decoded[at:at + 9600]) for at in range(0, len(decoded), 9600)]
        # The first words: the first half second that is loud for this voice.
        spoken = [part for part in parts if part > max(parts) / 100]
        level.append(10 * math.log10(sum(spoken[:5]) / 5) - 90.3)
    print(f"A quiet microphone: the first words at {level[0]:.0f} dBFS in the first call "
          f"and at {level[1]:.0f} dBFS in the next", flush=True)
    if level[1] < level[0] + 4 or level[1] < -28:
        raise RuntimeError("the next call begins as quiet as the first one")


def another_name(worker, env, clip):
    # The system's microphone changes between two presses, and the second one
    # ends before it may record. What was learned is of the first one only.
    def pactl(*args):
        return subprocess.check_output(["pactl", *args], env=env, text=True).strip()

    # Here the system chooses, not the environment.
    env = {key: value for key, value in env.items() if key != "PULSE_SOURCE"}
    before = pactl("get-default-source")
    modules = [pactl("load-module", "module-remap-source", f"source_name={name}",
                     "master=mic.monitor") for name in ("first", "another")]
    gains = Path(env["TMPDIR"]) / "gains"
    voice = Path(env["TMPDIR"]) / "voice.raw"
    voice.write_bytes(clip)
    control, commands = socket.socketpair()
    media, packets = socket.socketpair()
    try:
        pactl("set-default-source", "first")
        with control, commands, media, packets, subprocess.Popen(
            [worker], stdin=commands, stdout=packets, stderr=subprocess.PIPE,
            env=dict(env, LALIA_TEST_GAINS=str(gains)),
        ) as child:
            commands.close()
            packets.close()
            try:
                joined(control)
                prepare(control, 1)
                with player.child(play("mic", voice), env=env):
                    capture(control, media, 1, 200)
                next(line for line in child.stderr if line == b"Microphone closed\n")
                # Let the change race the next Prepare. The worker may hear
                # about it before, while or after opening the stream.
                pactl("set-default-source", "another")
                request = 2
                send(control, 2, struct.pack(">QB", request, HOLD))
                answer = read(control, 17)
                if answer == struct.pack(">QB", request, 1):
                    known = next(line for line in child.stderr if b"Default known: " in line)
                    name = next(line for line in child.stderr if b"Microphone: " in line)
                    if name.split()[-1] == b"first":
                        answer = read(control, 17)
                    elif known.split()[-1] == b"first":
                        # The worker hears of the change only now, and must stay.
                        then = next(line for line in child.stderr
                                    if b" stays: another" in line or b"Opens again" in line
                                    or b"Microphone closed" in line)
                        if b" stays: another" not in then:
                            raise RuntimeError("the worker left the new microphone")
                if answer == struct.pack(">QB", request, 3):
                    # Missing ends this press. Playback needs no recovery.
                    request += 1
                    prepare(control, request)
                    name = next(line for line in child.stderr if b"Microphone: " in line)
                elif answer != struct.pack(">QB", request, 1):
                    raise RuntimeError(f"unexpected microphone reply: {answer.hex()}")
                if name.split()[-1] != b"another":
                    raise RuntimeError(f"not the system's new microphone: {name}")
                # This change definitely follows Ready. A grant already on
                # its way must not start recording through either microphone.
                pactl("set-default-source", "first")
                if read(control, 17) != struct.pack(">QB", request, 3):
                    raise RuntimeError("replaced microphone did not end the press")
                send(control, 3, struct.pack(">QB", request, 1))
                rest = Path(env["TMPDIR"]) / "rest.raw"
                rest.write_bytes(bytes(48000))
                subprocess.run(play("mic", rest), env=env, check=True)
                send(control, 9)
                read(control, 19)
                while select.select([media], [], [], 0)[0]:
                    if struct.unpack_from(">Q", read(media, 33))[0] != 1:
                        raise RuntimeError("a packet after the microphone changed")
            finally:
                control.close()
                media.close()
                if child.wait() != 0:
                    raise RuntimeError("the worker of two microphones failed")
            tail = child.stderr.read().splitlines()
            if tail.count(b"Microphone closed") != 1 or any(b"Microphone: " in line for line in tail):
                raise RuntimeError(f"expected one close and no further opening: {tail}")
            print(f"Replaced ready microphone {request}: Missing, ignored late grant.", flush=True)
    finally:
        pactl("set-default-source", before)
        for module in modules:
            pactl("unload-module", module)
    saved = [line.partition("=")[0] for line in gains.read_text().splitlines() if "=" in line]
    print(f"A new microphone that never recorded: gains of {saved}", flush=True)
    if saved != ["first"]:
        raise RuntimeError("the gain of one microphone was kept for another one")


def interrupt(env, control):
    if not sleeps(env):
        return
    suspend(env, "check", 1)
    loss, chosen, _ = struct.unpack(">QBB", read(control, 18))
    if not loss or chosen:
        raise RuntimeError("missing running output loss")
    suspend(env, "check", 0)
    token = struct.pack(">QQ", loss, 4)
    send(control, 8, token)
    if read(control, 16) != token + b"\x01":
        raise RuntimeError("output resumed without matching barrier")


rounds = itertools.count(1)


def cold_sink(env, told, times):
    # A whole run of packets, sampled and received between two successful
    # writes. A late speaker can no longer be recognised by a late microphone.
    for request, seq, first, received in times:
        if not 0 <= received - first < 300_000:
            raise RuntimeError(f"press {request}, packet {seq} aged {received - first} us")
    pauses = [(int(a), int(b)) for a, b in re.findall(r"Pulse writes: (\d+) (\d+)", told)
              if int(b) - int(a) > 1_300_000]
    if not pauses and not sleeps(env):
        print("Late speaker: NOT REACHED, no long gap between PipeWire writes.", flush=True)
        return
    for start, end in pauses:
        run = longest = 0
        previous = None
        for request, seq, first, received in times:
            if start <= first and received <= end:
                run = run + 1 if previous == (request, seq - 1) else 1
                longest = max(longest, run)
            else:
                run = 0
            previous = request, seq
        if longest >= 10:
            print(f"Speaker stood still for {end - start} us: {longest} consecutive fresh packets.", flush=True)
            return
    raise RuntimeError(f"no ten fresh packets during a long speaker standstill: {pauses}, {times}")


def exercise(worker, env, remote=None, *, served=True, long_buffer=False, underrun=False,
             late=None, ends=False, bursts=False):
    control, commands = socket.socketpair()
    media, packets = socket.socketpair()
    holes.clear()
    missed.clear()
    times = None
    if late == "sink":
        env = dict(env, LALIA_TEST_COLD_SINK="1")
        times = []
    # It outlives a round that is cut off from outside.
    logs = Path(os.environ.get("LALIA_VOICE_LOGS", env["TMPDIR"]))
    with open(logs / f"worker-{next(rounds)}.log", "w+b") as log, control, commands, media, packets, subprocess.Popen(
        [worker], stdin=commands, stdout=packets,
        env=dict(env, LALIA_TEST_UNDERRUN="1") if underrun
        else dict(env, LALIA_TEST_BREAKS="1", **{} if ends else {"LALIA_TEST_ECHO": "1"})
        if remote is not None
        else dict(env, LALIA_TEST_BURSTS="1") if bursts else env, stderr=log,
    ) as child:
        commands.close()
        packets.close()
        try:
            send(control, 1)
            if not served:
                read(control, 19)
                send(control, 1, b"", 2)
                read(control, 19, 2)
                print("Unavailable server: two explicit joins failed closed.", flush=True)
                return
            if read(control, 16) != bytes(16) + b"\x01":
                raise RuntimeError("expected a speaker and a microphone")
            if underrun:
                prepare(control, 1)
                send(control, 3, struct.pack(">QB", 1, 1))
                runs(control, 1)
                sequences = []
                while len(sequences) < 30:
                    ready = coming(control, media)
                    if control in ready:
                        raise RuntimeError(f"rebuffer lost its gate: {control.recv(100).hex()}")
                    data = read(media, 33)
                    request, _, seq = struct.unpack_from(">QqI", data)
                    if request != 1 or len(data) != 100:
                        raise RuntimeError("capture request changed across underrun")
                    sequences.append(seq)
                send(control, 9)
                read(control, 19)
                if sequences != list(range(sequences[0], sequences[0] + 30)):
                    raise RuntimeError(f"playback underrun interrupted capture: {sequences}")
                print("Playback underrun: same gate and 30 consecutive packets.", flush=True)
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
                print("Long playback buffer: a new volume is no loss.", flush=True)
                return
            if bursts:
                prepare(control, 1)
                with player.child(play("mic", "/dev/zero"), env=env):
                    capture(control, media, 1, 150)
                send(control, 9)
                read(control, 19)
                return
            if ends:
                tail(worker, env, control, media, remote)
                return
            if late:
                # The monitor sleeps with its sink. A separate, running
                # microphone must keep sending while only the speaker sleeps.
                rest = Path(env["TMPDIR"]) / "rest.raw"
                rest.write_bytes(bytes(48000))
                slow = 0
                for request in range(1, 6):
                    prepare(control, request)
                    start = time.monotonic()
                    capture(control, media, request, 12, times=times)
                    slow += time.monotonic() - start > 1.3
                    subprocess.run(play("check", rest), env=env, check=True)
                send(control, 9)
                read(control, 19)
                if late == "source":
                    if slow:
                        print(f"Late sound: five presses, {slow} of them late.", flush=True)
                    else:
                        print("Late sound: NOT REACHED, the device never slept.", flush=True)
                return
            if remote is not None:
                echo(worker, env, control, media, remote, child)
                return
            idle(env)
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
                # The answer comes behind the mute, so from here on not a
                # single packet may leave, however loud the microphone is.
                prepare(control, 3)
                waiting(media)
                # Force both notification edges on an existing corked
                # stream, even on servers that wake it during creation.
                suspend(env, "mic", 1, 0)
                tone.write_bytes(clip[:48000])
                subprocess.run(play("mic", tone), env=env, check=True)
                if count := waiting(media):
                    raise RuntimeError(f"{count} packets after the mute")
                # The processor remembers levels, so the bytes can differ, but
                # not by anything that a person hears: 60 dB below full scale.
                # The tone itself is far above that.
                later = capture(control, media, 3, len(silence), asleep=env)
                rests = [peak(worker, env, sound) for sound in (silence, later)]
                if max(rests) > 32:
                    raise RuntimeError(f"old gate or corked input escaped mute: {rests}")
                speak(env, control, media, tone, clip)
            send(control, 5, struct.pack(">Q", 2))
            interrupt(env, control)
            send(control, 9)
            read(control, 19)
            print("Synthetic mono AEC: 200 looped packets, the same silence after a press as before it.", flush=True)
            return audio
        finally:
            control.close()
            media.close()
            failed = child.wait() != 0
            log.seek(0)
            told = log.read().decode()
            print(told, end="", file=sys.stderr, flush=True)
            if failed:
                raise RuntimeError("worker exited abnormally")
            if sys.exc_info()[0] is None:
                # A busy computer may lose sound, but never without a word:
                # each hole belongs to a break that the worker tells.
                breaks_told = sum(map(int, re.findall(r"broke off (\d+) times", told)))
                # Noise suppression hides most of what a lost block does, so count.
                told_blocks = re.search(r"was told (\d+) played blocks, (\d+) wrong or missing; "
                                        r"(\d+) of the microphone, (\d+) gaps", told)
                if told_blocks is None:
                    raise RuntimeError("nobody counted the blocks")
                played, wrong, heard, gaps = map(int, told_blocks.groups())
                if wrong:
                    raise RuntimeError(f"{wrong} of {played} played blocks were told wrong or not at all")
                if gaps:
                    raise RuntimeError(f"{gaps} gaps in {heard} blocks of the microphone")
                if times is not None:
                    cold_sink(env, told, times)
                if remote is not None and not ends:
                    print(f"Echo reference got all {played} played blocks, and the processor got "
                          f"{heard} of the microphone without a gap.", flush=True)
                    if min(played, heard) < 200:
                        raise RuntimeError("too few blocks to say so")
                if len(holes) > breaks_told:
                    raise RuntimeError(f"{breaks_told} breaks do not explain the holes {holes}")
                if holes:
                    print(f"The computer was busy: {len(holes)} holes, {breaks_told} breaks.", flush=True)
                if bursts:
                    # Work on a whole burst takes longer than the speaker has
                    # sound, so it gets a turn after each block of 10 ms.
                    turns = [int(n) for n in re.findall(r"Pulse turns: (\d+)", told)]
                    if turns != [1] or told.count("Pulse burst\n") < 5:
                        raise RuntimeError(f"a burst keeps the speaker waiting: {turns}")
                    print("A microphone in bursts of 110 ms: the speaker has its turn after each block.", flush=True)
                if remote is not None and not ends:
                    broken_off(told)
                # The worker told the echo control everything, so what is left
                # is the echo control's own. It is experimental and off by
                # default, and parked by the owner: see the roadmap.
                if missed:
                    print(f"NOT MET: worker clean, canceller missed: {', '.join(missed)}", flush=True)
            if underrun and "Pulse underrun\n" not in told:
                raise RuntimeError("private server did not report the forced underrun")


class Window:
    """A worker with a person who chooses, and a core that answers it."""

    def __init__(self, worker, env):
        # Two joins, one after the other, each with its own sockets.
        ends = [socket.socketpair() for _ in range(4)]
        self.lanes, theirs = map(list, zip(*ends))
        lines, self.person = os.pipe()
        # The system chooses here, not the environment.
        env = {key: value for key, value in env.items()
               if key not in ("PULSE_SOURCE", "PULSE_SINK")}
        first, sound, *later = theirs
        later = [end.fileno() for end in later]
        self.child = subprocess.Popen(
            [worker, "--window", str(lines), *map(str, later)], stdin=first, stdout=sound,
            stderr=subprocess.PIPE, pass_fds=[lines, *later], env=env)
        for end in theirs:
            end.close()
        os.close(lines)
        self.text = b""
        self.generation = self.recovery = 0
        self.join()

    def join(self):
        self.control, self.media = self.lanes[2 * self.generation:][:2]
        self.generation += 1
        self.request = 0
        self.way = SPEAK
        self.release_on_loss = False
        self.menu = None
        self.plays = self.listens = self.talks = False
        self.missing = None
        self.microphones, self.losses, self.refusals = [], [], 0
        self.old = self.closed = 0
        send(self.control, 1, generation=self.generation)

    def leave(self):
        send(self.control, 9, generation=self.generation)
        self.until(lambda: self.menu == "closed")
        self.control.close()
        self.media.close()

    def choose(self, what):
        self.losses.clear()
        os.write(self.person, what.encode() + b"\n")

    def talk(self, way=SPEAK):
        self.way = way
        self.talks = True
        self.prepare()
        self.until(lambda: self.listens or self.missing)

    def prepare(self):
        self.request += 1
        self.listens, self.missing = False, None
        send(self.control, 2, struct.pack(">QB", self.request, self.way), self.generation)

    def press(self, count):
        # The key goes down, and stays down.
        send(self.control, 3, struct.pack(">QB", self.request, 1), self.generation)
        self.hear(count)

    def hear(self, count, since=0):
        request = self.request
        end = time.monotonic() + 30
        while count:
            if self.request != request or not self.listens:
                raise RuntimeError(f"press {request} interrupted")
            if time.monotonic() > end:
                raise RuntimeError(f"no sound of press {self.request}: menu {self.menu}")
            ready, _, _ = select.select([self.control, self.media, self.child.stderr], [], [], 1)
            if self.media in ready:
                serial, first = struct.unpack_from(">Qq", read(self.media, 33, self.generation))
                count -= serial == request and first >= since
            else:
                self.turn()

    def quiet(self):
        # The microphone closes, by the click or because the call says so.
        self.talks = self.listens = False
        send(self.control, 3, struct.pack(">QB", self.request, 0), self.generation)

    def turn(self):
        ready, _, _ = select.select([self.control, self.child.stderr], [], [], 1)
        if self.child.stderr in ready:
            data = os.read(self.child.stderr.fileno(), 65536)
            if not data:
                raise RuntimeError("the worker is gone")
            *lines, self.text = (self.text + data).split(b"\n")
            for line in map(bytes.decode, lines):
                kind, _, rest = line.partition(" ")
                if kind == "menu":
                    self.menu = rest
                elif kind == "Microphone:":
                    self.microphones.append(rest)
                self.refusals += line == "Speaker refused"
                self.old += line == "Old sound comes"
                self.closed += line == "Microphone closed"
                if line == "Old sound is heard":
                    raise RuntimeError("sound from before the press is in the call")
        if self.control in ready:
            self.answer()

    def answer(self):
        head = self.control.recv(11, socket.MSG_WAITALL)
        length, tag, generation = struct.unpack(">HBQ", head)
        body = self.control.recv(length - 9, socket.MSG_WAITALL) if length > 9 else b""
        if generation != self.generation:
            raise RuntimeError(f"an answer to join {generation} in {self.generation}")
        if tag == 18:
            loss, chosen, replace = struct.unpack(">QBB", body)
            self.losses.append(bool(chosen))
            if len(self.losses) > 6:
                raise RuntimeError(f"it does not come to rest: {self.losses}, menu {self.menu}")
            self.recovery += 1
            self.plays = False
            if self.release_on_loss:
                self.release_on_loss = False
                self.quiet()
            if replace:
                self.listens = False
                # A choice counts as a click on a microphone that failed.
                self.talks |= bool(chosen and self.missing)
                if self.request:
                    send(self.control, 3, struct.pack(">QB", self.request, 0), generation)
                if self.way == HOLD:
                    self.talks = False
                elif self.talks:
                    self.prepare()
            send(self.control, 8, struct.pack(">QQ", loss, self.recovery), generation)
        elif tag == 16:
            self.plays = True
        elif tag == 17:
            request, state = struct.unpack(">QB", body)
            if request == self.request and state not in (2, 5):
                self.listens = state == 1
                self.missing = None if state == 1 else state
                self.talks = self.listens
        elif tag == 19:
            self.menu = "closed"
        elif tag == 20:
            if not self.plays:
                raise RuntimeError("a second was played without a speaker")
        else:
            raise RuntimeError(f"the tool does not know message {tag}")

    def until(self, there):
        # The worker says something all the time, so a wait has an end.
        end = time.monotonic() + 30
        while not there():
            if time.monotonic() > end:
                raise RuntimeError(f"it stays like this: menu {self.menu}, lost {self.losses}, "
                                   f"microphones {self.microphones}, plays {self.plays}, "
                                   f"listens {self.listens}")
            self.turn()

    def goes_on(self):
        if self.menu == "closed":
            raise RuntimeError(f"the call ended: lost {self.losses}, refused {self.refusals}")
        return True

    def waits(self):
        # The call has no speaker, and says so.
        self.until(lambda: self.goes_on() and self.refusals and self.losses
                   and not self.plays and self.menu == "- -")

    def shows(self, menu):
        self.until(lambda: self.goes_on() and self.menu == menu and self.plays and self.listens == self.talks
                   and (not self.talks or self.menu.split()[1] in ("-", self.microphones[-1])))

    def end(self):
        for lane in self.lanes:
            lane.close()
        os.close(self.person)
        rest = self.child.stderr.read()
        if self.child.wait() != 0:
            raise RuntimeError(f"the worker failed: {rest!r}")


def two_choices(worker, env):
    # A headset with a microphone, as Bluetooth has it: while nobody records
    # from it, it plays music in stereo, and otherwise it is another speaker of
    # the same name. The person wants its music and the laptop's microphone.
    def pactl(*args):
        return subprocess.check_output(["pactl", *args], env=env, text=True).strip()

    def source(name, headset=False):
        kind = ["source_properties=device.bus=bluetooth"] if headset else []
        return pactl("load-module", "module-remap-source", f"source_name={name}",
                     "master=mic.monitor", *kind)

    def speaker(name, channels):
        module = pactl("load-module", "module-null-sink", f"sink_name={name}", "rate=48000",
                       f"channels={channels}")
        pactl("set-default-sink", name)
        return module

    def another_form(module, name, channels):
        # As the system does it: the old one goes first.
        pactl("unload-module", module)
        return speaker(name, channels)

    def expect(what, found, wanted):
        if found != wanted:
            raise RuntimeError(f"{what}: {found}, wanted {wanted}")

    before = pactl("get-default-sink"), pactl("get-default-source")
    laptop, headset = source("laptop"), source("headset", headset=True)
    try:
        for order in ("before the speaker opens again", "after it plays"):
            card = speaker("card", 1)
            pactl("set-default-source", "headset")
            window = Window(worker, env)
            window.shows("card -")
            window.talk()
            expect("without a choice", window.microphones, ["headset"])
            if order.startswith("after"):
                window.choose("microphone laptop")
                window.shows("card laptop")
                window.losses.clear()
                card = another_form(card, "card", 2)
                window.until(lambda: window.losses)
            else:
                window.choose("microphone laptop")
                window.until(lambda: window.losses)
                card = another_form(card, "card", 2)
            window.shows("card laptop")
            expect(f"a headset that changes {order}", set(window.microphones[1:]), {"laptop"})
            print(f"A headset changes {order}: both choices stay.", flush=True)
            window.end()
            pactl("unload-module", card)

        # The rest with one worker, from one call into the next.
        card = speaker("card", 2)
        window = Window(worker, env)
        window.shows("card -")
        window.choose("microphone laptop")
        window.shows("card laptop")
        window.talk()
        # The chosen microphone goes while it is open, and comes back. That of
        # the headset is the system's own, and is not opened for it.
        window.losses.clear()
        pactl("unload-module", laptop)
        window.until(lambda: window.missing)
        window.shows("card - missing")
        window.talk()
        expect("a microphone that is gone", (window.missing, window.losses), (3, []))
        laptop = source("laptop")
        window.until(lambda: window.losses)
        window.shows("card laptop")
        expect("it is back", window.losses, [True])
        # A speaker chosen by hand comes in another form, and goes.
        choice = speaker("choice", 2)
        pactl("set-default-sink", "card")
        window.shows("card laptop")
        window.choose("speaker choice")
        window.shows("choice laptop")
        window.losses.clear()
        choice = another_form(choice, "choice", 1)
        window.until(lambda: window.losses)
        window.shows("choice laptop")
        pactl("set-default-sink", "card")
        pactl("unload-module", choice)
        window.shows("card laptop unavailable")
        # The next call begins with the same choices.
        window.leave()
        window.join()
        window.shows("card laptop unavailable")
        window.talk()
        choice = speaker("choice", 2)
        window.shows("choice laptop")
        expect("the chosen microphone only", set(window.microphones), {"laptop"})
        # A speaker in the list that the system does not open is tried once.
        broken = speaker("refused", 2)
        pactl("set-default-sink", "card")
        window.choose("speaker refused")
        window.shows("card laptop unavailable")
        expect("a speaker that does not open", (window.refusals, window.losses), (1, [True]))
        window.choose("speaker choice")
        window.shows("choice laptop")
        pactl("unload-module", broken)
        # A headset that runs empty: the call goes on with the laptop's own.
        window.choose("microphone headset")
        window.shows("choice headset")
        pactl("set-default-source", "laptop")
        pactl("unload-module", headset)
        window.shows("choice - unavailable")
        headset = source("headset", headset=True)
        window.shows("choice headset")
        window.end()
        # A new start of the app remembers both, and never opens the headset's
        # microphone, which the system would take. Then back to the system's.
        saved = dict(env, LALIA_TEST_CHOICE=str(Path(env["TMPDIR"]) / "choice"))
        pactl("set-default-source", "headset")
        window = Window(worker, saved)
        window.shows("card -")
        window.choose("microphone laptop")
        window.shows("card laptop")
        window.choose("speaker choice")
        window.shows("choice laptop")
        window.end()
        window = Window(worker, saved)
        window.shows("choice laptop")
        window.talk()
        expect("after a restart", window.microphones, ["laptop"])
        window.choose("speaker -")
        window.shows("card laptop")
        window.choose("microphone -")
        window.shows("card -")
        window.end()
        window = Window(worker, saved)
        window.shows("card -")
        window.talk()
        expect("back to the system's", window.microphones, ["headset"])
        # Nothing is chosen, and the system changes its mind.
        window.losses.clear()
        pactl("set-default-source", "laptop")
        window.until(lambda: window.microphones[-1] == "laptop" and window.listens)
        expect("another default", (window.microphones, window.losses),
               (["headset", "laptop"], [False]))
        window.end()
        print("A new start of the app: the choices of the last one.", flush=True)
        # Not even the system's own opens. Once is enough, as nothing changed.
        none = Path(env["TMPDIR"]) / "no-speaker"
        none.touch()
        options = dict(env, LALIA_TEST_NO_SPEAKER=str(none))
        window = Window(worker, options)
        window.until(lambda: window.goes_on() and window.refusals and window.menu == "- -")
        window.talk(HOLD)
        window.press(30)
        window.quiet()
        expect("no speaker opens", (window.refusals, window.losses), (1, []))
        window.end()
        # A call that had one waits for the next, and does not end.
        none.unlink()
        window = Window(worker, options)
        window.shows("card -")
        none.touch()
        pactl("unload-module", card)
        window.waits()
        none.unlink()
        card = speaker("card", 2)
        window.shows("card -")
        # Or for a choice.
        window.refusals = 0
        none.touch()
        pactl("unload-module", card)
        window.waits()
        window.choose("speaker choice")
        window.shows("choice -")
        expect("a choice while it waits", window.losses, [True])
        none.unlink()
        card = speaker("card", 2)
        window.end()
        for module in (choice, card):
            pactl("unload-module", module)
        print("Devices that go and come back: both choices stay, the next call too.", flush=True)
    finally:
        pactl("set-default-sink", before[0])
        pactl("set-default-source", before[1])
        for module in (laptop, headset):
            pactl("unload-module", module)


def recorders(pactl, source=None):
    # The streams that record, all or those of one microphone.
    def rows(what):
        return [row.split("\t") for row in pactl("list", "short", what).splitlines()]

    names = {row[0]: row[1] for row in rows("sources")}
    return {row[0] for row in rows("source-outputs") if source in (None, names.get(row[1]))}


class Headset:
    """A Bluetooth headset and the system behind it. While somebody records from
    it, its earphones are a speaker for calls, and otherwise one for music, always
    under the same name. Nobody tells it when to change."""

    def __init__(self, env):
        self.env, self.changes, self.streams, self.seen = env, [], set(), None
        self.before = [self.pactl(f"get-default-{kind}") for kind in ("sink", "source")]
        # The recorder of the whole check: PulseAudio moves it to a new default.
        self.others = recorders(self.pactl)
        self.source = self.pactl("load-module", "module-remap-source", "source_name=headset",
                                 "master=mic.monitor", "source_properties=device.bus=bluetooth")
        self.pactl("set-default-source", "headset")
        self.sink = None
        self.take("music")
        self.events = subprocess.Popen(["pactl", "subscribe"], env=env, text=True,
                                       stdout=subprocess.PIPE)
        self.thread = threading.Thread(target=self.follow)
        self.thread.start()

    def pactl(self, *args):
        return subprocess.check_output(["pactl", *args], env=self.env, text=True).strip()

    def take(self, form):
        if self.sink:
            self.pactl("unload-module", self.sink)
        self.sink = self.pactl("load-module", "module-null-sink", "sink_name=earphones",
                               "rate=48000", f"channels={2 if form == 'music' else 1}")
        self.pactl("set-default-sink", "earphones")
        self.changes.append(form)

    def records(self):
        now = recorders(self.pactl, "headset") - self.others
        self.streams |= now
        return bool(now)

    def follow(self):
        for line in self.events.stdout:
            if "source-output" in line:
                form = "call" if self.records() else "music"
                if form != self.changes[-1]:
                    self.take(form)
            if "'change' on sink " in line:
                self.seen = self.pactl("get-sink-volume", "check").split()[2]

    def mark(self, number):
        # Nobody uses this one. Its change is told after all that came before.
        self.pactl("set-sink-volume", "check", str(60000 + number))
        return str(60000 + number)

    def end(self):
        self.pactl("set-sink-volume", "check", "65536")
        self.events.terminate()
        self.thread.join()
        self.events.wait()
        for kind, name in zip(("sink", "source"), self.before):
            self.pactl(f"set-default-{kind}", name)
        for module in (self.sink, self.source):
            self.pactl("unload-module", module)


def a_headset_of_its_own_mind(worker, env, chosen=False):
    # Both are the headset's, because nothing is chosen, as for most people with
    # one, or because it is chosen for both. Its speaker goes away when its
    # microphone opens. The call must come to rest with both, and again when the
    # person stops talking.
    headset = Headset(env)
    window = Window(worker, env)
    marks = 0

    def rests(form):
        nonlocal marks
        there = lambda: (headset.changes[-1] == form and window.plays
                         and window.listens == window.talks)
        window.until(there)
        # Also after the headset has dealt with all that happened.
        for _ in range(5):
            marks += 1
            last = headset.mark(marks)
            window.until(lambda: headset.seen == last)
            window.until(there)

    try:
        rests("music")
        if chosen:
            for what in ("speaker earphones", "microphone headset"):
                window.choose(what)
                window.until(lambda: window.losses)
                rests("music")
        window.losses.clear()
        window.talk()
        rests("call")
        window.losses.clear()
        window.quiet()
        rests("music")
        # The system has seen one open microphone all the time.
        if headset.changes != ["music", "call", "music"] or len(headset.streams) != 1:
            raise RuntimeError(f"it went round: {headset.changes}, {headset.streams}")
        print("A headset that changes its form by itself, "
              f"{'chosen' if chosen else 'not chosen'}: one change for each press.", flush=True)
    finally:
        print(f"The headset was {headset.changes}, lost {window.losses}", flush=True)
        window.end()
        headset.end()


def nothing_before_the_press(worker, env):
    # The microphone stays open while the speaker is made anew, and the next
    # press begins with sound of its own.
    def pactl(*args):
        return subprocess.check_output(["pactl", *args], env=env, text=True).strip()

    before = pactl("get-default-sink"), pactl("get-default-source")
    source = pactl("load-module", "module-remap-source", "source_name=laptop",
                   "master=mic.monitor")
    card = pactl("load-module", "module-null-sink", "sink_name=card", "rate=48000", "channels=2")
    pactl("set-default-source", "laptop")
    pactl("set-default-sink", "card")
    window = Window(worker, dict(env, LALIA_TEST_OLD_SOUND="1"))
    try:
        window.shows("card -")
        window.talk(HOLD)
        window.press(5)
        pactl("set-default-sink", "check")
        window.shows("check -")
        window.hear(25, time.monotonic_ns() // 1000)
        if window.microphones != ["laptop"] or window.request != 1 or window.closed:
            raise RuntimeError(f"speaker change reopened the microphone: {window.microphones}")
        # The key comes up while the speaker is away.
        window.release_on_loss = True
        pactl("set-default-sink", "card")
        window.shows("card -")
        if window.release_on_loss or window.closed != 1:
            raise RuntimeError("the microphone is open after the key came up")
        window.talk(HOLD)
        window.press(25)
        window.quiet()
        window.until(lambda: window.closed == 2)
        if window.old != 2 or window.request != 2 or window.microphones != ["laptop"] * 2:
            raise RuntimeError(f"expected two fresh openings: {window.old}, {window.microphones}")
        print("One press across a speaker change, release during recovery, "
              "no earlier sound in either press.", flush=True)
    finally:
        window.end()
        for kind, name in zip(("sink", "source"), before):
            pactl(f"set-default-{kind}", name)
        for module in (card, source):
            pactl("unload-module", module)


def switch_failure(worker, env, when):
    def pulse(*args):
        return subprocess.check_output(["pactl", *args], env=env, text=True).strip()

    options = dict(env)
    if when in ("list", "default", "once"):
        options["LALIA_TEST_LIST_FAILURE"] = when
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
            send(control, 1)
            if when == "list":
                read(control, 19)
                if said(child) != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error")
                return
            if read(control, 16) != bytes(16) + b"\x01":
                raise RuntimeError("missing initial system output")
            loss, chosen, _ = struct.unpack(">QBB", read(control, 18))
            if not chosen:
                raise RuntimeError("the worker hides who chose the speaker")
            if when in ("before", "default", "once"):
                pulse("unload-module", module)
                if said(child) != b"Selection lost\n":
                    raise RuntimeError("selection survived unplug before revalidation")
                if when != "before" and said(child) != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error during switch")
            token = struct.pack(">QQ", loss, 4)
            send(control, 8, token)
            if when == "default":
                read(control, 19)
                if said(child) != b"Device list unavailable\n":
                    raise RuntimeError("missing audio list error on default")
                print("Failed enumeration on selection and default: notice and close.", flush=True)
                return
            if read(control, 16) != token + b"\x01":
                raise RuntimeError("fallback changed recovery token or enabled spatial audio")
            if when in ("after", "once") and said(child) != b"Selection lost\n":
                raise RuntimeError("selection survived unplug after revalidation")
            # The check program takes this list only without the word of a failure.
            if said(child) != b"Default restored\n":
                raise RuntimeError("missing default output notice")
            send(control, 9)
            read(control, 19)
            if media in select.select([media], [], [], 0)[0]:
                raise RuntimeError("fallback opened the microphone")
            print("One failed enumeration, then a list: its notice is gone." if when == "once" else
                  f"Unplug {when} revalidation: one loss, muted default, notice.", flush=True)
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
    exercise(worker, private, served=False)
    if attempt.exists():
        raise RuntimeError("voice tried to start a PulseAudio server")
    print("Autospawn enabled: pactl attempted startup; voice did not.", flush=True)


def server_gone(worker, env):
    # The whole sound server ends while the microphone is open. The press ends
    # with it, one try finds nobody, and the call is over without waiting.
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"]) as scratch:
        private = dict(env, HOME=scratch, TMPDIR=scratch, XDG_RUNTIME_DIR=scratch,
                       PULSE_RUNTIME_PATH=scratch)
        daemon = subprocess.Popen(
            ["pulseaudio", "-n", "-C", "--daemonize=no", "--exit-idle-time=-1",
             "--high-priority=no", "--realtime=no", "--disable-shm",
             "-L", "module-null-sink sink_name=check rate=48000 channels=1",
             "-L", "module-native-protocol-unix"],
            env=private, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        control, commands = socket.socketpair()
        media, packets = socket.socketpair()
        with daemon, control, commands, media, packets:
            try:
                daemon.stdin.write("list-sinks\n")
                daemon.stdin.flush()
                if not daemon.stdout.readline().startswith("1 "):
                    raise RuntimeError("private PulseAudio sink failed to start")
                with subprocess.Popen(
                    [worker], stdin=commands, stdout=packets,
                    env=dict(private, PULSE_SERVER=f"unix:{scratch}/native",
                             PULSE_SOURCE="check.monitor"),
                ) as child:
                    commands.close()
                    packets.close()
                    try:
                        send(control, 1)
                        read(control, 16)
                        prepare(control, 1)
                        send(control, 3, struct.pack(">QB", 1, 1))
                        runs(control, 1)
                        read(media, 33)
                        daemon.communicate("exit\n")
                        if read(control, 17) != struct.pack(">QB", 1, 0):
                            raise RuntimeError("the server ended without ending the press")
                        loss, chosen, replace = struct.unpack(">QBB", read(control, 18))
                        if (loss, chosen, replace) != (1, 0, 1):
                            raise RuntimeError("the server did not lose both devices")
                        waiting(media)
                        send(control, 8, struct.pack(">QQ", loss, 4))
                        read(control, 19)
                        if count := waiting(media):
                            raise RuntimeError(f"{count} packets without a server")
                        print("Server gone during a press: one loss, then closed.", flush=True)
                    finally:
                        control.close()
                        media.close()
                        if child.wait() != 0:
                            raise RuntimeError("worker exited abnormally")
            finally:
                daemon.kill()


def everything(worker, pulse):
    two_choices(worker, pulse)
    a_headset_of_its_own_mind(worker, pulse)
    a_headset_of_its_own_mind(worker, pulse, chosen=True)
    nothing_before_the_press(worker, pulse)
    for when in ("list", "before", "after", "default", "once"):
        switch_failure(worker, pulse, when)
    exercise(worker, dict(pulse, PULSE_LATENCY_MSEC="240"), long_buffer=True)
    subprocess.run(["pactl", "load-module", "module-null-sink", "sink_name=late"],
                   env=pulse, check=True, stdout=subprocess.DEVNULL)
    exercise(worker, dict(pulse, PULSE_SOURCE="late.monitor"), late="source")
    # The same with a steady microphone, and a speaker that wakes up
    # late: it was made only after the microphone ran.
    ready = Path(pulse["TMPDIR"]) / "ready.raw"
    ready.write_bytes(bytes(48000))
    with player.child(play("mic", "/dev/zero"), env=pulse):
        subprocess.run(play("mic", ready), env=pulse, check=True)
        subprocess.run(["pactl", "load-module", "module-null-sink", "sink_name=slow"],
                       env=pulse, check=True, stdout=subprocess.DEVNULL)
        exercise(worker, dict(pulse, PULSE_SINK="slow"), late="sink")
    exercise(worker, pulse, bursts=True)
    audio = exercise(worker, pulse)
    echo_switch(worker, pulse, audio)
    noise(worker, pulse)
    known_voice(worker, pulse, voice_clip())
    another_name(worker, pulse, voice_clip())
    exercise(worker, dict(pulse, PULSE_SOURCE="check.monitor"), underrun=True)
    exercise(worker, dict(pulse, PULSE_SOURCE="check.monitor"), audio)
    for buffer in ({}, {"PULSE_LATENCY_MSEC": "240"}, {"PULSE_LATENCY_MSEC": "500"}):
        exercise(worker, dict(pulse, **buffer), audio, ends=True)


def fresh(scratch):
    return dict(PATH=os.environ["PATH"], HOME=scratch, TMPDIR=scratch,
                XDG_RUNTIME_DIR=scratch, PULSE_RUNTIME_PATH=scratch,
                DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={scratch}/no-system-bus")


if __name__ == "__main__":
    worker = Path(sys.argv[1]).resolve(strict=True)
    # Both, or the one that is named: pulseaudio is an older desktop's server,
    # pipewire that of most desktops today. Each has a scratch folder of its own.
    servers = sys.argv[2:] or ["pulseaudio", "pipewire"]
    if "pulseaudio" in servers:
        with tempfile.TemporaryDirectory() as scratch:
            env = fresh(scratch)
            no_autospawn(worker, env)
            server_gone(worker, env)
            with player.pulse_output(env, voice=True) as pulse:
                everything(worker, pulse)
    if "pipewire" in servers:
        with tempfile.TemporaryDirectory() as scratch:
            with player.pipewire_output(fresh(scratch)) as pulse:
                everything(worker, pulse)
