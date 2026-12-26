#!/usr/bin/env python3
"""Record made-up apps on private sound servers, as a share does with one."""

from importlib import import_module
import math
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time

player = import_module("linux-player")
voice = import_module("linux-voice")

# What each app plays, in Hz. The voices of friends come from the Lalia that
# shares, on the same speaker.
TONES = dict(Game=440, Radio=1000, Voices=1720)
LOUD = 0.25
# The recording has 10 ms at once. Shorter than this no tone can be told.
PIECE = 4800


def level(sound, hz):
    # `sound` has the samples of one ear.
    if not sound:
        return 0
    turns = [(v, math.tau * hz * i / 48000) for i, v in enumerate(sound)]
    return 2 * math.hypot(sum(v * math.cos(a) for v, a in turns),
                          sum(v * math.sin(a) for v, a in turns)) / len(sound)


def pactl(env, *words):
    return subprocess.check_output(["pactl", *words], env=env, text=True)


def streams(env):
    # The number of each stream, its app and its speaker.
    found = {}
    for part in pactl(env, "list", "sink-inputs").split("Sink Input #")[1:]:
        lines = [line.strip() for line in part.splitlines()]
        name = next(line.split('"')[1] for line in lines
                    if line.startswith("application.name = "))
        sink = next(line.split(": ")[1] for line in lines if line.startswith("Sink: "))
        found[int(lines[0])] = (name, sink)
    return found


class Server:
    """What a test does on one server, and what the server says of it."""

    def __init__(self, env, tones, checks):
        self.env, self.tones, self.checks = env, tones, checks
        self.apps, self.records = [], []
        self.sinks = {row.split("\t")[1]: row.split("\t")[0]
                      for row in pactl(env, "list", "short", "sinks").splitlines()}
        # It says when something has changed, so nobody has to ask in turns.
        self.news = subprocess.Popen(["pactl", "subscribe"], env=env, text=True,
                                     stdout=subprocess.PIPE)
        self.told = threading.Condition()
        self.count = 0
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        for _ in self.news.stdout:
            with self.told:
                self.count += 1
                self.told.notify_all()

    def until(self, true, what):
        end = time.monotonic() + 20
        while True:
            with self.told:
                seen = self.count
            if (now := true(streams(self.env))):
                return now
            with self.told:
                if not self.told.wait_for(lambda: self.count > seen, end - time.monotonic()):
                    raise RuntimeError(f"{what}: never happened")

    def play(self, name, *more, ear=None, program="pacat", env=None, feed=None):
        # `feed` brings the sound instead of the tone.
        before = set(streams(self.env))
        tone = self.tones[TONES.get(name, 440), ear]
        app = subprocess.Popen(
            [program, "-p", f"--client-name={name}", "--stream-name=sound", "--format=float32le",
             "--rate=48000", "--channels=2", "--latency-msec=200", "--raw", *more,
             *([] if feed else [str(tone)])], stdin=feed,
            env=env or self.env, stderr=subprocess.DEVNULL)
        self.apps.append(app)
        new = self.until(lambda now: set(now) - before, f"{name} plays")
        return app, new.pop()

    def clear(self, keep=0):
        # What a scene that went wrong has left.
        while len(self.apps) > keep:
            app = self.apps.pop()
            app.kill()
            app.wait()
        for record in self.records:
            record.process.kill()
            record.process.wait()

    def close(self):
        self.clear()
        self.news.kill()
        self.news.wait()


class Recording:
    """The check program, and all that it wrote down so far."""

    def __init__(self, server, app="Game", program="pacat", end=None):
        self.env = server.env
        env = dict(server.env, **({"LALIA_TEST_END": end} if end else {}))
        self.process = subprocess.Popen([server.checks, app, program], env=env,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE)
        # The left and the right ear of each stream, when it rested, and what
        # was said of the app.
        server.records.append(self)
        self.sound, self.rests, self.plays, self.over = {}, [], [], False
        self.changed = threading.Condition()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        pipe = self.process.stdout
        while len(head := pipe.read(24)) == 24:
            kind, stream, count, _, _ = struct.unpack("<IIIIQ", head)
            data = struct.unpack(f"<{2 * count}f", pipe.read(8 * count))
            with self.changed:
                if kind == 0:
                    ears = self.sound.setdefault(stream, ([], []))
                    ears[0].extend(data[::2])
                    ears[1].extend(data[1::2])
                elif kind == 1:
                    self.rests.append(stream)
                else:
                    self.plays.append(bool(stream))
                self.changed.notify_all()
        with self.changed:
            self.over = True
            self.changed.notify_all()

    def wait(self, true, what):
        with self.changed:
            if not self.changed.wait_for(true, 20):
                raise RuntimeError(f"{what}: never happened ({self.state()})")

    def state(self):
        sizes = {stream: len(ears[0]) for stream, ears in self.sound.items()}
        return f"sound {sizes}, rests {self.rests}, plays {self.plays}, over {self.over}"

    def more(self, stream, count=24000):
        # Wait for so many samples from now on.
        with self.changed:
            start = len(self.sound.get(stream, ([], []))[0])
        self.wait(lambda: len(self.sound.get(stream, ([], []))[0]) >= start + count,
                  f"sound of {stream}")

    def end(self, only=None):
        # With several apps chosen, only the streams of the made-up one.
        with self.changed:
            over = self.over
        self.process.stdin.close()
        self.process.wait(20)
        self.wait(lambda: self.over, "the end")
        log = self.process.stderr.read().decode()
        # At no moment anything but the chosen app.
        for stream, ears in self.sound.items():
            if only is not None and stream not in only:
                continue
            for ear in ears:
                # The last piece whole too. In a short one the tones are harder
                # to tell apart.
                starts = [*range(0, len(ear) - PIECE + 1, PIECE), max(len(ear) - PIECE, 0)]
                bar = LOUD / 50 if len(ear) >= PIECE else LOUD / 5
                for at in starts:
                    piece = ear[at:at + PIECE]
                    for name in ("Radio", "Voices"):
                        if (heard := level(piece, TONES[name])) > bar:
                            raise RuntimeError(
                                f"{name} is heard in the recording of stream {stream}, "
                                f"{at / 48000:.1f} s after its start: {heard:.3f}")
        return over, log


def steady(record, stream, ears=(LOUD, LOUD)):
    # The app is heard for half a second without a hole. On a busy computer the
    # sound server has holes of its own, so it may take some time.
    end = time.monotonic() + 20
    while True:
        record.more(stream)
        with record.changed:
            sound = [ear[-24000:] for ear in record.sound[stream]]
        levels = [[level(ear[at:at + PIECE], TONES["Game"]) for at in range(0, 24000, PIECE)]
                  for ear in sound]
        if all(abs(v - wanted) < LOUD / 50 for ear, wanted in zip(levels, ears) for v in ear):
            return
        if time.monotonic() > end:
            raise RuntimeError(f"the app is not heard: {[[round(v, 3) for v in ear] for ear in levels]}"
                               f", on {streams(record.env).get(stream)}, {record.state()}")


def chosen(server):
    # Two streams of the app, the second one later and only in the right ear.
    app, first = server.play("Game")
    record = Recording(server)
    steady(record, first)
    second_app, second = server.play("Game", ear=1)
    steady(record, second, (0, LOUD))
    steady(record, first)
    if record.plays != [True]:
        raise RuntimeError(f"it plays: {record.plays}")
    # One ends while it is recorded. The other one goes on.
    second_app.kill()
    record.wait(lambda: second in record.rests, "the end of the second stream")
    steady(record, first)
    app.kill()
    record.wait(lambda: record.plays == [True, False], "the end of the app")
    # It comes again without a click.
    app, third = server.play("Game")
    steady(record, third)
    if record.plays != [True, False, True]:
        raise RuntimeError(f"it plays: {record.plays}")
    record.end()
    app.kill()


def all_apps(server):
    # Every app, also one that comes later, but no Lalia: not what this program
    # has started, and not what another version in another folder has.
    app, first = server.play("Game")
    others = {s for s, (name, _) in streams(server.env).items() if name != "Game"}
    record = Recording(server, "", "")
    steady(record, first)
    for stream in others:
        record.more(stream)
    tone = server.tones[TONES["Voices"], None]
    with tempfile.TemporaryDirectory() as folder:
        other = Path(folder) / "lalia-app"
        shutil.copy(server.checks, other)
        before = set(streams(server.env))
        lalia = subprocess.Popen(
            [other, f"echo $$ >&2; exec pacat -p --client-name=Film --format=float32le "
                    f"--rate=48000 --channels=2 --raw {tone} 2>/dev/null"],
            env=server.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        process = int(lalia.stderr.readline())
        try:
            film = server.until(lambda now: set(now) - before, "the film of the other Lalia").pop()
            # A sound that comes after it was looked at too, so the film was.
            late, second = server.play("Game")
            steady(record, second)
            steady(record, first)
            if set(record.sound) != {first, second, *others}:
                raise RuntimeError(f"the film {film} of a Lalia, or a wrong one: {record.state()}")
        finally:
            os.kill(process, signal.SIGKILL)
            lalia.communicate(b"\n")
    server.until(lambda now: film not in now, "the end of the film")
    if record.plays != [True]:
        raise RuntimeError(f"they play: {record.plays}")
    record.end(only={first, second})
    app.kill()
    late.kill()


def moves(server):
    # The person sends the app to another speaker, and back.
    app, stream = server.play("Game")
    record = Recording(server)
    record.more(stream)
    for sink in ("second", "first") * 5:
        end = time.monotonic() + 20
        # PipeWire forgets one of ten moves, with a recording and without.
        while streams(server.env)[stream][1] != server.sinks[sink]:
            if time.monotonic() > end:
                raise RuntimeError("the move never happened")
            pactl(server.env, "move-sink-input", str(stream), sink)
            time.sleep(0.2)
        steady(record, stream)
    record.end()
    app.kill()


def another_default(server):
    # Another speaker is the default one now, as when a headset comes. An app
    # without a choice of its own goes there, and the recording follows it or
    # stays.
    env = {k: v for k, v in server.env.items() if k != "PULSE_SINK"}
    pactl(server.env, "set-default-sink", "first")
    app, stream = server.play("Game", env=env)
    record = Recording(server)
    record.more(stream)
    pactl(server.env, "set-default-sink", "second")
    record.more(stream, 48000)
    steady(record, stream)
    pactl(server.env, "set-default-sink", "first")
    record.more(stream, 48000)
    steady(record, stream)
    record.end()
    app.kill()


def pauses(server):
    app, stream = server.play("Game")
    record = Recording(server)
    record.more(stream)
    pactl(server.env, "set-sink-input-mute", str(stream), "1")
    record.more(stream, 48000)
    if level(record.sound[stream][0][-9600:], TONES["Game"]) > 0.005:
        raise RuntimeError("a muted app is heard")
    pactl(server.env, "set-sink-input-mute", str(stream), "0")
    steady(record, stream)
    record.end()
    app.kill()


def paused_pages(server):
    # A browser whose video plays while two pages from before are paused.
    # PipeWire 1.4 never gets the recording of a paused stream ready.
    browser = subprocess.Popen([server.checks, "--pages", "Game"], env=server.env, text=True,
                               stdin=subprocess.PIPE)
    server.apps.append(browser)

    def tell(word):
        browser.stdin.write(f"{word}\n")
        browser.stdin.flush()

    def recordings():
        return pactl(server.env, "list", "short", "source-outputs").count("\n")

    def listed():
        return subprocess.check_output([server.checks], env=server.env, text=True).splitlines()

    pages = []
    for _ in range(3):
        before = set(streams(server.env))
        tell("+")
        pages.append(server.until(lambda now: set(now) - before, "a page").pop())
    others = ["Radio\tpacat\tplays", "Voices\tpacat\tplays"]
    if (apps := listed()) != [*others, "Game\tbrowser\tpaused"]:
        raise RuntimeError(f"while all is paused the apps are {apps}")
    before = recordings()
    tell(0)
    record = Recording(server, program="browser")
    steady(record, pages[0])
    if (opened := recordings() - before) != 1:
        raise RuntimeError(f"{opened} recordings for one page that plays")
    if (apps := listed()) != ["Game\tbrowser\tplays", *others]:
        raise RuntimeError(f"while a page plays the apps are {apps}")
    tell(0)
    record.wait(lambda: record.plays == [True, False], "the pause of the only page")
    # Another page, and then the first one again.
    tell(2)
    steady(record, pages[2])
    tell(0)
    steady(record, pages[0])
    if record.plays != [True, False, True] or pages[1] in record.sound:
        raise RuntimeError(f"after the pause: {record.state()}")
    record.end()
    browser.kill()


def volumes(server):
    # That of the app counts, that of my speakers does not.
    app, stream = server.play("Game")
    record = Recording(server)
    pactl(server.env, "set-sink-input-volume", str(stream), "-6.0206dB")
    steady(record, stream, (LOUD / 2, LOUD / 2))
    pactl(server.env, "set-sink-volume", "first", "-20dB")
    try:
        record.more(stream, 48000)
        steady(record, stream, (LOUD / 2, LOUD / 2))
    finally:
        pactl(server.env, "set-sink-volume", "first", "0dB")
    pactl(server.env, "set-sink-input-volume", str(stream), "0dB")
    record.end()
    app.kill()


def recording_ends(server):
    # The server ends only the recording. The app plays on, and is heard again.
    app = subprocess.Popen([server.checks, "--pages", "Game"], env=server.env, text=True,
                           stdin=subprocess.PIPE)
    server.apps.append(app)

    def tell(word):
        app.stdin.write(f"{word}\n")
        app.stdin.flush()

    before = set(streams(server.env))
    tell("+")
    stream = server.until(lambda now: set(now) - before, "a page").pop()
    tell(0)
    record = Recording(server, program="browser")
    steady(record, stream)
    ours = [part.splitlines()[0]
            for part in pactl(server.env, "list", "source-outputs").split("Source Output #")[1:]
            if 'media.name = "Shared app"' in part]
    if len(ours) != 1:
        raise RuntimeError(f"the recordings are {ours}")
    tell(f"x{ours[0]}")
    record.wait(lambda: stream in record.rests, "the end of the recording")
    steady(record, stream)
    record.end()
    app.kill()


def recording_is_refused(server):
    # Nobody hears a stream that cannot be recorded, so the app counts as one
    # that plays only as long as another stream of it is heard.
    app, first = server.play("Game")
    record = Recording(server, end="refused")
    other, second = server.play("Game")
    steady(record, second)
    other.kill()
    record.wait(lambda: record.plays == [True, False], "the end of the one that is heard")
    if first in record.sound:
        raise RuntimeError("a refused stream is heard")
    record.end()
    app.kill()


def runs_dry(server):
    # An app that has nothing more to play, but keeps its stream. The end of
    # its sound must not wait for the next one.
    app, stream = server.play("Game", feed=subprocess.PIPE)
    record = Recording(server)
    second = server.tones[TONES["Game"], None].read_bytes()[:8 * 48000]
    for _ in range(3):
        app.stdin.write(second)
        app.stdin.flush()
        record.wait(lambda: any(level(record.sound[stream][0][-PIECE:], TONES["Game"]) > LOUD / 2
                                for _ in [0] if stream in record.sound), "the sound")
        rested = len(record.rests)
        record.wait(lambda: len(record.rests) > rested or
                    max(map(abs, record.sound[stream][0][-9600:])) < 0.001,
                    "silence or a rest after the sound")
    record.end()
    app.kill()


def ends_while_opening(server, when):
    # The stream ends while its recording opens. Then the server could give
    # the sound of the whole speaker instead.
    app, stream = server.play("Game")
    record = Recording(server, end=when)
    record.wait(lambda: False in record.plays or record.plays == [] and record.over,
                "the end of the app")
    # Everything that could still come: another app speaks for a second.
    app.wait(20)
    again, second = server.play("Game")
    steady(record, second)
    _, log = record.end()
    if when != "sure" and stream in record.sound:
        raise RuntimeError(f"sound of a stream that ended {when}")
    if f"ended {when}" not in log:
        raise RuntimeError(f"the stream did not end {when}: {log}")
    again.kill()


def is_listed(server):
    app, _ = server.play("Game")
    # Nobody can say whose this is.
    unknown, _ = server.play("Unknown", "--property=application.process.id=")
    # A Lalia in a box, with a number of the box.
    boxed, _ = server.play("Boxed", "--property=application.process.id=1",
                           "--property=application.process.binary=lalia-app")
    listed = subprocess.check_output([server.checks], env=server.env, text=True).splitlines()
    if listed != ["Game\tpacat\tplays", "Radio\tpacat\tplays", "Voices\tpacat\tplays"]:
        raise RuntimeError(f"the apps are {listed}")
    # What this program has started belongs to it, whatever its name is.
    tone = server.tones[TONES["Game"], None]
    film = (f"exec pacat -p --client-name=Film --format=float32le --rate=48000 "
            f"--channels=2 --raw {tone} 2>/dev/null")
    child = subprocess.Popen([server.checks, f"echo $$ >&2; {film}"], env=server.env, text=True,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    process = int(child.stderr.readline())
    try:
        plays = lambda now: any(name == "Film" for name, _ in now.values())
        server.until(plays, "the film plays")
        other = subprocess.check_output([server.checks], env=server.env, text=True).splitlines()
        own = child.communicate("\n")[0].splitlines()
    finally:
        os.kill(process, signal.SIGKILL)
    if own != listed:
        raise RuntimeError(f"with a film of its own the apps are {own}")
    if other != listed:
        raise RuntimeError(f"with a film of another Lalia the apps are {other}")
    server.until(lambda now: not plays(now), "the end of the film")
    app.kill()
    unknown.kill()
    boxed.kill()


def of_a_window(server):
    # Whose app is marked for the process that has the picked window.
    def marked(process):
        rows = subprocess.check_output([server.checks, "--window", str(process)],
                                       env=server.env, text=True).splitlines()
        return [row.split("\t")[0] for row in rows if row.endswith("\twindow")]

    def expect(what, process, names):
        if (apps := marked(process)) != names:
            raise RuntimeError(f"{what}: marked {apps}, not {names}")

    game, _ = server.play("Game")
    expect("a program with its own sound", game.pid, ["Game"])
    expect("a window without any sound", os.getppid(), [])
    # A terminal has started all of these, and one cannot know which it shows.
    expect("a program that started others", os.getpid(), [])
    expect("a process that is gone", 2 ** 22 + 1, [])
    game.kill()
    with tempfile.TemporaryDirectory() as folder:
        browser = shutil.copy(server.checks, Path(folder) / "browser")
        boxes = ["unshare", "--user", "--map-current-user", "--pid", "--fork", "--kill-child"]

        def start(name, *words):
            before = set(streams(server.env))
            app = subprocess.Popen([*words, name], env=server.env, text=True,
                                   stdin=subprocess.PIPE)
            server.apps.append(app)
            # A paused stream tells as much.
            app.stdin.write("+\n")
            app.stdin.flush()
            server.until(lambda now: set(now) - before, f"the stream of {name}")
            return app

        def child(app):
            path = Path(f"/proc/{app.pid}/task/{app.pid}/children")
            return int(path.read_text().split()[0])

        forks = start("Web", browser, "--forks")
        expect("a browser with a process for the sound", forks.pid, ["Web"])
        expect("another window beside it", server.apps[0].pid, ["Radio"])
        one = start("Boxed", *boxes, browser, "--pages")
        expect("an app in a box", child(one), ["Boxed"])
        expect("the browser beside the box", forks.pid, ["Web"])
        # Both tell the number 1 and the same program.
        two = start("Other", *boxes, browser, "--pages")
        expect("one of two boxes", child(one), [])
        expect("the other of two boxes", child(two), [])
        for app in (one, two, forks):
            app.stdin.close()
            app.wait(20)
        server.until(lambda now: not {"Web", "Boxed", "Other"} & {n for n, _ in now.values()},
                     "the end of the browsers")


def opened_by_a_link(server):
    # A link in a chat starts the browser. What that plays is no Lalia's.
    tone = server.tones[TONES["Game"], None]
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        browser = folder / "browser"
        browser.write_text(
            f"#!/bin/sh\necho $$ > {folder}/process\nexec pacat -p --client-name=Browser "
            f"--format=float32le --rate=48000 --channels=2 --raw {tone}\n")
        browser.chmod(0o755)
        (folder / "applications").mkdir()
        (folder / "applications/browser.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName=Browser\nExec={browser} %u\n"
            "MimeType=x-scheme-handler/https;\n")
        (folder / "mimeapps.list").write_text(
            "[Default Applications]\nx-scheme-handler/https=browser.desktop\n")
        lalia = subprocess.Popen(
            [server.checks, "https://film.example/"], text=True, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            env=dict(server.env, XDG_DATA_HOME=str(folder), XDG_CONFIG_HOME=str(folder)))
        plays = lambda now: any(name == "Browser" for name, _ in now.values())
        try:
            server.until(plays, "the browser plays")
            lalia.stdin.write("\n")
            lalia.stdin.close()
            lalia.wait(20)
        finally:
            lalia.kill()
            if (folder / "process").exists():
                os.kill(int((folder / "process").read_text()), signal.SIGKILL)
        # The browser had the same pipe, so it ends only now.
        listed = lalia.stdout.read().splitlines()
        if "Browser\tpacat\tplays" not in listed:
            raise RuntimeError(f"the Lalia that opened the browser lists {listed}")
        server.until(lambda now: not plays(now), "the end of the browser")


def numbers_grow(server):
    # The number of a stream that ended is never given to another one.
    seen = []
    for _ in range(8):
        app, stream = server.play("Game")
        seen.append(stream)
        app.kill()
        server.until(lambda now, stream=stream: stream not in now, "the end")
    if len(set(seen)) != len(seen):
        raise RuntimeError(f"numbers come again: {seen}")
    print("numbers of streams, one after the other:", seen, flush=True)


SCENES = dict(
    chosen=chosen, all_apps=all_apps, moves=moves, another_default=another_default, pauses=pauses,
    paused_pages=paused_pages, recording_ends=recording_ends,
    recording_is_refused=recording_is_refused, runs_dry=runs_dry, volumes=volumes,
    ends_before_it_opens=lambda server: ends_while_opening(server, "before"),
    ends_when_it_is_open=lambda server: ends_while_opening(server, "ready"),
    ends_when_it_was_found=lambda server: ends_while_opening(server, "sure"),
    is_listed=is_listed, of_a_window=of_a_window, opened_by_a_link=opened_by_a_link, numbers_grow=numbers_grow)


def main(checks, names):
    wrong = []
    with tempfile.TemporaryDirectory() as folder:
        tones = {}
        for hz in TONES.values():
            for ear in (None, 1):
                path = tones[hz, ear] = Path(folder) / f"{hz}-{ear}"
                second = b"".join(
                    struct.pack("<ff", 0 if ear == 1 else v, v)
                    for v in (LOUD * math.sin(math.tau * hz * i / 48000) for i in range(48000)))
                path.write_bytes(second * 600)
        for kind in ("pulseaudio", "pipewire"):
            with tempfile.TemporaryDirectory() as scratch:
                env = voice.fresh(scratch)
                output = (player.pulse_output(env, voice=True) if kind == "pulseaudio"
                          else player.pipewire_output(env))
                with output as active:
                    # Two speakers in stereo. What the first one plays is also in
                    # the sound that the server's own check looks at.
                    for sink in ("first", "second"):
                        pactl(active, "load-module", "module-null-sink", f"sink_name={sink}",
                              "channels=2", "rate=48000")
                    server = Server(dict(active, PULSE_SINK="first"), tones, checks)
                    try:
                        # They speak through all of it.
                        server.play("Radio")
                        server.play("Voices")
                        server.play("Radio", env=active)
                        rest = set(streams(active))
                        for name in [n for n in names or SCENES if n != "server_ends"]:
                            try:
                                SCENES[name](server)
                                print(f"{kind}: {name} ok", flush=True)
                            except (RuntimeError, subprocess.SubprocessError, KeyError) as error:
                                wrong.append(f"{kind}: {name}: {error}")
                                print("WRONG", wrong[-1], flush=True)
                                # The next scene begins without this one's app.
                                server.clear(keep=3)
                                server.until(lambda now: set(now) == rest, "the end of the app")
                        if not names or "server_ends" in names:
                            app, stream = server.play("Game")
                            record = Recording(server)
                            record.more(stream)
                    finally:
                        if sys.exc_info()[0]:
                            server.close()
                # The server is gone. The recording ends by itself.
                if not names or "server_ends" in names:
                    record.wait(lambda: record.over, "the end with the server")
                    record.end()
                    listed = subprocess.run([checks], env=active, stdout=subprocess.PIPE)
                    if listed.returncode != 3 or listed.stdout:
                        raise RuntimeError(f"a list without a server: {listed}")
                    print(f"{kind}: server_ends ok", flush=True)
                server.close()
    if wrong:
        raise SystemExit("\n".join(wrong))


if __name__ == "__main__":
    main(str(Path(sys.argv[1]).resolve(strict=True)), sys.argv[2:])
