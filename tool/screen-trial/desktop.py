#!/usr/bin/env python3
"""The desktop's half of a trial: the dialog that asks which screen or window to
share, and a screen or window of one colour (screen.c). The test answers the dialog through stdin, and
hears on stdout what the desktop was asked: the kinds, and for how long the
permission stays. The argument is the kinds that this desktop has. Only for the private session that
run.sh starts: the real portal of the system talks to this program instead of
to a desktop. It answers as niri does too, about the process of the window.
"""
import json
import os
from pathlib import Path
import shlex
import socketserver
import subprocess
import sys
import tempfile
import threading

from gi.repository import Gio, GLib

PORTAL = """<node><interface name="org.freedesktop.impl.portal.ScreenCast">
<method name="CreateSession">
 <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="s" direction="in"/>
 <arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
</method>
<method name="SelectSources">
 <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="s" direction="in"/>
 <arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
</method>
<method name="Start">
 <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="s" direction="in"/>
 <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
 <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
</method>
<property name="AvailableSourceTypes" type="u" access="read"/>
<property name="AvailableCursorModes" type="u" access="read"/>
<property name="version" type="u" access="read"/>
</interface>
<interface name="org.freedesktop.impl.portal.Request"><method name="Close"/></interface>
<interface name="org.freedesktop.impl.portal.Session"><method name="Close"/><signal name="Closed"/>
<property name="version" type="u" access="read"/></interface></node>"""
SCREENCAST, REQUEST, SESSION = Gio.DBusNodeInfo.new_for_xml(PORTAL).interfaces
PORTALS = ("/usr/libexec/xdg-desktop-portal", "/usr/lib/xdg-desktop-portal")


# What this niri says of whoever has the window that is shared.
PROCESS = 4242


def say(what):
    print(what, flush=True)


class Desktop:
    def __init__(self, bus, program):
        self.bus = bus
        self.program = program
        self.asked = None
        self.screen = None
        self.node = None
        bus.register_object(
            "/org/freedesktop/portal/desktop", SCREENCAST, self.portal, self.property, None
        )

    def property(self, _bus, _sender, _path, _interface, name):
        return GLib.Variant("u", {"AvailableSourceTypes": int(sys.argv[1]), "AvailableCursorModes": 7}.get(name, 4))

    def portal(self, _bus, _sender, _path, _interface, method, args, call):
        if method == "CreateSession":
            path = args[1]

            def session(_bus, _sender, _path, _interface, _method, _args, call):
                self.bus.unregister_object(number)
                self.vanish()
                self.asked = None
                call.return_value(None)
                say("closed")

            number = self.bus.register_object(path, SESSION, session, self.property, None)
        if method == "SelectSources":
            self.kinds = args[3]["types"], args[3].get("persist_mode", 0)
        if method == "Start":
            self.asked = call
            say("asked {} {}".format(*self.kinds))
        else:
            call.return_value(GLib.Variant("(ua{sv})", (0, {})))

    def answer(self, code, results):
        self.asked.return_value(GLib.Variant("(ua{sv})", (code, results)))
        self.asked = None

    def vanish(self):
        if self.screen:
            self.screen.stdin.close()
            self.screen.wait()
            self.screen = None

    def tell(self, *words):
        self.screen.stdin.write(" ".join(words) + "\n")

    def grant(self, kind, width, height, *colour):
        self.screen = subprocess.Popen(
            [self.program, width, height, *colour],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
        )
        node = self.node = int(self.screen.stdout.readline())
        stream = {
            "source_type": GLib.Variant("u", int(kind)),
            "size": GLib.Variant("(ii)", (int(width), int(height))),
        }
        self.answer(0, {"streams": GLib.Variant("a(ua{sv})", [(node, stream)])})

    def do(self, line):
        what, *args = line.split()
        if what == "refuse":
            self.answer(1, {})
        elif what == "break":
            self.answer(2, {})
        elif what in ("paint", "resize"):
            self.tell(what, *args)
        else:
            getattr(self, what)(*args)
        return GLib.SOURCE_REMOVE


def niri(desktop):
    cast = dict(session_id=1, kind="PipeWire", is_dynamic_target=False, is_active=True, pid=None)
    window = dict(title="", app_id="", workspace_id=1, is_floating=False, is_urgent=False)

    class Answer(socketserver.StreamRequestHandler):
        def handle(self):
            what = json.loads(self.rfile.readline())
            told = {
                # Another cast and another window, which has the focus.
                "Casts": [
                    dict(cast, stream_id=1, target={"Window": {"id": 1}}, pw_node_id=desktop.node + 1000),
                    dict(cast, stream_id=2, target={"Window": {"id": 2}}, pw_node_id=desktop.node),
                ],
                "Windows": [
                    dict(window, id=1, pid=PROCESS + 1, is_focused=True),
                    dict(window, id=2, pid=PROCESS, is_focused=False),
                ],
            }[what]
            self.wfile.write(json.dumps({"Ok": {what: told}}).encode() + b"\n")

    path = Path(os.environ["NIRI_SOCKET"])
    path.unlink(missing_ok=True)
    server = socketserver.ThreadingUnixStreamServer(str(path), Answer)
    threading.Thread(target=server.serve_forever, daemon=True).start()


def built(folder):
    program = Path(folder) / "screen"
    flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "libpipewire-0.3"], text=True)
    source = Path(__file__).with_name("screen.c")
    subprocess.run(["cc", "-o", program, source, *shlex.split(flags)], check=True)
    return program


def main(folder):
    loop = GLib.MainLoop()
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    desktop = Desktop(bus, built(folder))
    niri(desktop)
    portal = None
    ending = False

    # D-Bus would start another portal in its place, which outlives this program
    # and answers the next one's questions.
    def watch():
        code = portal.wait()
        if not ending:
            say(f"the portal ended with {code}")

    def listen():
        for line in sys.stdin:
            GLib.idle_add(desktop.do, line)
        GLib.idle_add(loop.quit)

    def ready(*_):
        say("ready")
        threading.Thread(target=listen, daemon=True).start()

    # The portal asks once, when it starts, what the desktop can do. An
    # earlier desktop gives its name away only after its portal has ended.
    def present(*_):
        nonlocal portal
        path = next(path for path in PORTALS if Path(path).exists())
        portal = subprocess.Popen([path], stdout=subprocess.DEVNULL)
        watcher.start()
        Gio.bus_watch_name_on_connection(
            bus, "org.freedesktop.portal.Desktop", Gio.BusNameWatcherFlags.NONE, ready, None
        )

    watcher = threading.Thread(target=watch)
    name = "org.freedesktop.impl.portal.desktop.lalia"
    Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.NONE, present, None)
    loop.run()
    desktop.vanish()
    ending = True
    portal.kill()
    watcher.join()


with tempfile.TemporaryDirectory() as folder:
    main(folder)
