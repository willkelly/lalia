#!/usr/bin/env python3
"""Exercise GTK text input and Enter against the two bundled peers."""

import argparse
import asyncio
import json
import os
from contextlib import asynccontextmanager, closing, nullcontext
from itertools import pairwise
from pathlib import Path
import socket
import struct
import subprocess
import tempfile


@asynccontextmanager
async def running(*command, **kwargs):
    process = await asyncio.create_subprocess_exec(*command, **kwargs)
    try:
        yield process
    finally:
        if process.stdin:
            await process.communicate()  # Close stdin and drain the peer's notices.
        elif process.returncode is None:
            process.terminate()
            await process.wait()


def identity(peer, profile):
    result = subprocess.run([peer, profile], check=True, text=True, capture_output=True)
    for line in result.stderr.splitlines():
        if line.startswith("Endpoint ID: "):
            return line.removeprefix("Endpoint ID: ")
    raise RuntimeError("peer did not identify its profile")


def pair(peer, alice, bob):
    a, b = identity(peer, alice), identity(peer, bob)
    with socket.socket(type=socket.SOCK_DGRAM) as x, socket.socket(type=socket.SOCK_DGRAM) as y:
        for sock in x, y:
            sock.bind(("127.0.0.1", 0))
        first, second = [f"127.0.0.1:{s.getsockname()[1]}" for s in (x, y)]
        for path, remote, bind, address in [(alice, b, first, second), (bob, a, second, first)]:
            (path / "peer.json").write_text(json.dumps({
                "remote": remote, "bind": bind, "address": address,
                "chats": [{"id": chat, "name": chat, "kind": "channel"}
                          for chat in ("#dev", "#other")],
            }))


async def receive(peer):
    async for line in peer.stdout:
        view = json.loads(line)
        if view["error"]:
            raise RuntimeError(view["error"])
        if view["online"]:
            yield {chat: [row["text"] for row in view["rows"] if row["chat"] == chat]
                   for chat in ("#dev", "#other")}
    raise RuntimeError("the receiving peer stopped")


@asynccontextmanager
async def header_bar(display):
    """Advertise GNOME on the private display, without a window manager."""
    from Xlib import X, XK, Xatom
    from Xlib.display import Display
    from Xlib.ext import ge, xinput

    with closing(Display(display)) as server:
        root = server.screen().root
        wm = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
        check = server.intern_atom("_NET_SUPPORTING_WM_CHECK")
        name = server.intern_atom("_NET_WM_NAME")
        for window in (root, wm):
            window.change_property(check, Xatom.WINDOW, 32, [wm.id])
        wm.change_property(name, server.intern_atom("UTF8_STRING"), 8, b"GNOME Shell")
        root.change_property(server.intern_atom("_NET_SUPPORTED"), Xatom.ATOM, 32, [check, name])
        server.sync()

        def observe(window_id):
            window = server.create_resource_object("window", window_id)
            hints = window.get_full_property(server.intern_atom("_MOTIF_WM_HINTS"), X.AnyPropertyType)
            # GTK asks the WM to turn off decorations when using its own title bar.
            if not hints or not hints.value[0] & 2 or hints.value[2]:
                raise AssertionError("expected client-side decorations")
            server.xinput_query_version()
            window.xinput_select_events([(xinput.AllMasterDevices, xinput.KeyReleaseMask)])
            server.sync()

        yield observe

        # Measure actual X timestamps, not xdotool's requested spacing.
        # A slower host need not produce a collision.
        server.sync()
        enter = server.keysym_to_keycode(XK.XK_Return)
        times = []
        for _ in range(server.pending_events()):
            event = server.next_event()
            if (event.type == ge.GenericEventCode and event.evtype == xinput.KeyRelease
                    and event.data.detail == enter):
                times.append(event.data.time)
        if not times:
            raise AssertionError("XInput saw no Return releases")
        collisions = sum(a == b for a, b in pairwise(times))
        print(f"GTK header bar: {len(times)} Return releases, {collisions} adjacent timestamp collisions.")


async def wait_for_ibus(env, daemon):
    # The automatic choice is made once, at application startup.
    async with running("gdbus", "wait", "--session", "org.freedesktop.IBus", env=env) as ready:
        stopped = asyncio.create_task(daemon.wait())
        wait = asyncio.create_task(ready.wait())
        await asyncio.wait([wait, stopped], return_when=asyncio.FIRST_COMPLETED)
        if stopped.done() or wait.result():
            raise RuntimeError("IBus did not acquire its session bus name")
        stopped.cancel()


@asynccontextmanager
async def input_method(env, directory, ibus, hangul, alternate=False, bridge=False, compat=False):
    # Flutter embeds an ATK plug even when no screen reader is running.
    # Give it the private seat's bus, never a socket from the user's desktop.
    env.pop("NO_AT_BRIDGE", None)
    env.pop("AT_SPI_BUS_ADDRESS", None)
    async with session(env, directory, ibus, hangul, alternate, bridge, compat):
        address = subprocess.check_output([
            "dbus-send", "--session", "--print-reply=literal", "--dest=org.a11y.Bus",
            "/org/a11y/bus", "org.a11y.Bus.GetAddress",
        ], env=env, text=True).strip()
        if not address.startswith("unix:"):
            raise RuntimeError("private accessibility bus failed to start")
        env.update(AT_SPI_BUS_ADDRESS=address, G_DEBUG="fatal-criticals")
        yield


@asynccontextmanager
async def session(env, directory, ibus, hangul, alternate, bridge, compat):
    if compat:
        # Like an IBus compatibility frontend, own the name without
        # running ibus-daemon. The wrapper already isolated the bus.
        async with running("dbus-test-tool", "echo", "--name=org.freedesktop.IBus", env=env) as daemon:
            await wait_for_ibus(env, daemon)
            yield
        return
    if not ibus and not bridge and env["GDK_BACKEND"] == "wayland":
        # The Wayland wrapper already started a private bus.
        yield
        return

    # Use neither the person's session bus nor their IBus configuration.
    env.update(HOME=str(directory), XDG_RUNTIME_DIR=str(directory),
               XDG_CONFIG_HOME=str(directory / "config"), XDG_CACHE_HOME=str(directory / "cache"),
               GSETTINGS_BACKEND="keyfile", IBUS_ADDRESS=f"unix:path={directory}/ibus")
    async with running("dbus-daemon", "--session", "--nofork", "--print-address",
                       env=env, stdout=subprocess.PIPE) as bus:
        env["DBUS_SESSION_BUS_ADDRESS"] = (await bus.stdout.readline()).decode().strip()
        if not env["DBUS_SESSION_BUS_ADDRESS"]:
            raise RuntimeError("private session bus failed to start")
        if not ibus and not bridge:
            env["GTK_IM_MODULE"] = "gtk-im-context-simple"
            yield
            return
        if env["GDK_BACKEND"] == "wayland":
            # Keep the virtual keyboard's XKB map. There is no X server.
            subprocess.run(["gsettings", "set", "org.freedesktop.ibus.general",
                            "use-system-keyboard-layout", "true"], env=env, check=True)
        if alternate:
            # Otherwise pressing Alt alone can commit the candidate before
            # the switch. As a Hanja shortcut modifier it leaves the preedit
            # active until the app resets it. Only in the private profile.
            subprocess.run(["gsettings", "set", "org.freedesktop.ibus.engine.hangul",
                            "hanja-keys", "Alt+F9"], env=env, check=True)
        # Hangul needs the private daemon's configuration component.
        mode = "--panel=disable" if hangul else "--single"
        if bridge:
            mode = "--panel=" + os.environ.get("IBUS_WAYLAND", "ibus-wayland")
        async with running("ibus-daemon", mode, "--emoji-extension=disable",
                           "--address=" + env["IBUS_ADDRESS"], env=env) as daemon:
            if bridge and not ibus:
                await wait_for_ibus(env, daemon)
            if ibus:
                env["GTK_IM_MODULE"] = "ibus"
            yield


def select_engine(env, name):
    subprocess.run(["ibus", "engine", name], env=env, check=True)
    engine = subprocess.check_output(["ibus", "engine"], env=env, text=True).strip()
    if engine != name:
        raise RuntimeError(f"expected IBus engine {name}, got {engine}")
    print(f"IBus engine: {engine}")


async def check_messages(views, wanted):
    marker = wanted["#dev"][-1]
    async for actual in views:
        for chat, lines in actual.items():
            for i, text in enumerate(lines):
                want = wanted[chat][i:i+1]
                if want != [text]:
                    raise AssertionError(f"{chat} message {i}: expected {want!r}, received {text!r}")
        if marker in actual["#dev"]:
            if actual != wanted:
                raise AssertionError(f"incomplete when marker arrived: {actual!r}")
            print(f"Received all {sum(map(len, wanted.values()))} lines intact.")
            return


# The second switch starts in #other and replaces a selection there.
# Type a digit on returning to check the caret, not just the final text.
hangul_switches = [
    *"3219", "Left", "shift+space", *"gksrmf", "alt+2", "7", "Return",
    *"586", "Left", "shift+Left", *"sk", "alt+1", "Return",
    "alt+2", "4", "Return", "alt+1",
]


async def exercise(bundle, display, directory, ibus, header, hangul, alternate):
    peer = bundle / "lalia-peer"
    alice, bob = directory / "alice", directory / "bob"
    pair(peer, alice, bob)
    env = dict(os.environ, DISPLAY=f":{display}", GDK_BACKEND="x11",
               LIBGL_ALWAYS_SOFTWARE="1", LALIA_CORE=str(peer), LALIA_STATE=str(alice))
    for name in ("DBUS_SESSION_BUS_ADDRESS", "WAYLAND_DISPLAY", "LALIA_PROFILE", "LALIA_SIMULATE_SETUP"):
        env.pop(name, None)

    async def xdo(*args):
        async with running("xdotool", *args, env=env, stdout=subprocess.PIPE) as command:
            output, _ = await command.communicate()
            if command.returncode:
                raise subprocess.CalledProcessError(command.returncode, args)
            return output.decode().strip()

    async def check(reader, app):
        views = receive(reader)
        await anext(views)  # Connected to the window's peer.
        windows = await xdo("search", "--sync", "--onlyvisible", "--pid", str(app.pid))
        await xdo("windowfocus", "--sync", windows.splitlines()[0])
        if observe:
            observe(int(windows.splitlines()[0]))
        expected = []
        other_lines = []
        wanted = {"#dev": expected, "#other": other_lines}
        if ibus:
            # A silent fallback to the simple module would exercise the
            # same input path twice. Require the real module and engine.
            if "im-ibus.so" not in Path(f"/proc/{app.pid}/maps").read_text():
                raise RuntimeError("GTK did not load the IBus module")
            if hangul:
                # In the single pane Alt+2 unmounts the old editor. 한 is
                # already committed; 글 must commit there on reset as well.
                select_engine(env, "hangul")
                await xdo("key", "--delay", "0", *hangul_switches, *"888", "KP_Enter")
                expected.extend(["321한글9", "888"])
                other_lines.extend(["7", "5나46"])
                await check_messages(views, wanted)
            select_engine(env, "xkb:us::eng")
        # Provide a real dead key on the private display. xdotool's
        # temporary mapping may already be gone when GTK reads the event.
        subprocess.run(["setxkbmap", "-layout", "us", "-variant", "intl"], env=env, check=True)
        # Inter-key spacing is input to the test. Never wait for a frame
        # between the last character and Return: that hides the ordering bug.
        for i, spacing in enumerate([100, 12, 25, 40, 0, 20, 25, 55, 1, 12, 25, 0, 60]):
            text = f"line {i} end"
            expected.append(text)
            keys = ["space" if c == " " else c for c in text]
            await xdo("key", "--delay", str(spacing), *keys, "Return")
        expected.extend(["first\nsecond", "next", "after", "held", "finish"])
        await xdo("key", *"first", "shift+Return", *"second", "Return")
        await xdo("key", "--delay", "0", *"next", "Return", *"after", "Return")
        # Keep Return down as the next key arrives.
        await xdo("key", *"held", "keydown", "Return", "key", "f", "keyup", "Return")
        await xdo("key", "--delay", "60", *"inish", "Return")
        # Let a whole burst reach the event queue before the first clear.
        burst = [f"b{i}x" for i in range(60)]
        await xdo("key", "--delay", "0", *(k for line in burst for k in [*line, "Return"]))
        expected.extend(burst)
        await xdo("key", "--delay", "0", *"multi", "shift+Return", *"line", "Return", *"end", "Return")
        expected.extend(["multi\nline", "end"])
        # US international keycode 48 is dead acute. Its commit must
        # not overtake any part of the preceding burst, even through IBus.
        await xdo("key", *"caf", "48", "e", "Return")
        expected.append("café")
        if not ibus:
            # The first Return during GTK simple's Unicode preedit must
            # commit U+00E9 without sending.
            await xdo("key", *"caf", "ctrl+shift+u", "e", "9", "Return", *"teria", "Return")
            expected.append("caféteria")
        else:
            print("Ctrl+Shift+U hex entry is specific to the GTK simple check.")
        await xdo("key", "--delay", "0", *"selx", "shift+Left", "48", "e", "z", "Return")
        expected.append("seléz")
        # If the release goes elsewhere, the first Return after switching
        # back must start a fresh press, not repeat the old one.
        async with running("xev", "-name", "other-input", env=env, stdout=subprocess.DEVNULL):
            other = await xdo("search", "--sync", "--onlyvisible", "--name", "other-input")
            await xdo("key", *"leaving", "keydown", "Return", "windowfocus", "--sync",
                      other.splitlines()[0], "keyup", "Return", "windowfocus", "--sync", windows.splitlines()[0])
            await xdo("key", *"back", "Return", *"again", "Return")
            expected.extend(["leaving", "back", "again"])
            # Escape must cancel a fresh Alt+J jump. A stuck Escape is
            # ignored as a repeat and the jump swallows the next letter.
            await xdo("keydown", "Escape", "windowfocus", "--sync", other.splitlines()[0],
                      "keyup", "Escape", "windowfocus", "--sync", windows.splitlines()[0])
            await xdo("key", "alt+j", "Escape", *"cancel", "Return")
            expected.append("cancel")
        # No frame or acknowledgement between the last character in one
        # composer, the switch and the first character in the other.
        await xdo("key", "--delay", "0", *"keep", "alt+2", *"other", "Return",
                  "alt+1", *"here", "Return", *"done", "Return")
        expected.extend(["keephere", "done"])
        other_lines.append("other")
        # A dead key belongs to the old client. The next chat gets
        # a plain e and the first Return back sends the old draft.
        await xdo("key", "--delay", "0", *"caf", "48", "alt+2", "e", "Return", "alt+1", "Return")
        other_lines.append("e")
        expected.append("caf")
        await xdo("key", "--delay", "0", *"esc", "48", "Escape", "e", "Return",
                  *"pane", "48", "ctrl+k", "Escape", "e", "Return")
        expected.extend(["esce", "panee"])
        # Keep the original selection or insertion point on cancellation.
        await xdo("key", "--delay", "0", *"selx", "shift+Left", "48", "Escape", "e", "Return",
                  *"backx", "shift+Left", "48", "alt+2", "Return", "alt+1", "e", "Return",
                  *"foox", "Left", "48", "alt+2", "alt+1", "e", "Return")
        expected.extend(["sele", "backe", "fooex"])
        # Removing the candidate restores the selected text. Return
        # sends that text; another letter replaces the selection.
        await xdo("key", "--delay", "0", *"selx", "shift+Left", "48", "BackSpace", "Return",
                  *"disx", "shift+Left", "48", "BackSpace", "e", "Return")
        expected.extend(["selx", "dise"])
        # Leave for a button, then return via the picker. Also start
        # a fresh preedit in the picker and leave it for the composer.
        await xdo("key", "--delay", "0", *"tab", "48", "Tab", "ctrl+k", "Escape", "e", "Return",
                  *"picker", "ctrl+k", "48", "Escape", "e", "Return")
        expected.extend(["tabe", "pickere"])
        # Both logs stay mounted in a stack. The first key
        # after moving can edit an existing draft or submit it outright.
        await xdo("key", "--delay", "0", "alt+shift+2", "alt+bracketleft",
                  *"upperx", "alt+Down", *"lower", "alt+Up", "BackSpace",
                  "Return", "alt+Down", "Return", "alt+j", "0", "1",
                  *"jumped", "Return")
        expected.extend(["upper", "jumped"])
        other_lines.append("lower")
        # With only one letter between Returns, consecutive releases can
        # share a millisecond timestamp. Flutter must not mistake the
        # second release for a redispatch and treat the third press as held.
        short = "abcdefghijklmnopqrstuvwxyz"
        await xdo("key", "--delay", "0", *(k for letter in short for k in (letter, "Return")))
        expected.extend(short)
        if header:
            await xdo("key", "--delay", "0", "Tab", "shift+Tab", "Left", "Right", "Up", "Down",
                      *"header", "space", *"test", "Return")
            expected.append("header test")
        # The editor remounts on every switch. Keep both drafts, including
        # the selected text temporarily replaced by the preview. Exercise
        # multiple orderings of the IBus hide callback and reset reply.
        # A real deletion immediately on return must still take effect.
        for edit in [()] * (48 if ibus else 1) + [("BackSpace",), ("ctrl+BackSpace",)]:
            await xdo("key", "--delay", "0", "alt+Down", *"pr", "alt+Up",
                      *"stack", "shift+Left", "48", "alt+Down", "e", "Return",
                      "alt+Up", *edit, "Return")
            other_lines.append("pre")
            expected.append("stac" if edit else "stack")
        # Submit a marker with a different physical key. A dropped final
        # Return must produce a mismatch rather than an endless wait.
        marker = "complete"
        await xdo("key", "--delay", "0", *marker, "KP_Enter")
        expected.append(marker)
        await check_messages(views, wanted)
        if hangul:
            # Switch engines only once the XKB burst has arrived. In
            # two-set Hangul Backspace changes 간 to 가, and reset on
            # a switch commits the pending syllable to the *old* draft.
            select_engine(env, "hangul")
            await xdo("key", "shift+space", *"gksrmf", "shift+space", "Return")
            await xdo("key", "--delay", "0", "shift+space", *"rks", "BackSpace",
                      "shift+space", "Return", *"123", "shift+space", *"rk",
                      "alt+Down", "2", "Return", "alt+Up", "Return", *"999", "KP_Enter")
            expected.extend(["한글", "가", "123가", "999"])
            other_lines.append("2")
            await check_messages(views, wanted)

    async with (
        header_bar(env["DISPLAY"]) if header else nullcontext() as observe,
        input_method(env, directory, ibus, hangul, alternate),
        # The peer prints the whole conversation in each JSON line.
        running(peer, bob, stdin=subprocess.PIPE, stdout=subprocess.PIPE, limit=1 << 20) as reader,
        running(bundle / "lalia", env=env) as app,
        asyncio.TaskGroup() as tasks,
    ):
        stopped = tasks.create_task(app.wait())
        test = tasks.create_task(check(reader, app))
        done, _ = await asyncio.wait([test, stopped], return_when=asyncio.FIRST_COMPLETED)
        if stopped in done:
            raise RuntimeError(f"desktop stopped: {stopped.result()}")
        stopped.cancel()


async def wayland(args, directory, alternate):
    # The wrapper has created a new runtime directory and session bus.
    tools = Path(os.environ["XDG_RUNTIME_DIR"])
    if os.getenv("WAYLAND_DISPLAY") or os.getenv("WAYLAND_SOCKET") or not (tools / "keyboard").is_file():
        raise RuntimeError("use tool/linux-wayland to create the private seat")
    config = directory / "sway.conf"
    config.write_text("xwayland disable\noutput * mode 1400x900\nexec printenv WAYLAND_DISPLAY SWAYSOCK\n")
    env = dict(os.environ, XDG_RUNTIME_DIR=str(directory))
    if args.bridge:
        env["WAYLAND_DEBUG"] = "server"
    async with running("sway", "-c", config, env=env, stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE if args.bridge else None) as sway:
        env.pop("WAYLAND_DEBUG", None)
        protocol = asyncio.Queue()

        async def trace():
            async for raw in sway.stderr:
                line = raw.decode().strip()
                if "zwp_input_method_v2" in line or "zwp_text_input_v3" in line or "wl_keyboard" in line:
                    print(line)
                    protocol.put_nowait(line)
            protocol.put_nowait(None)

        async def until(interface, event):
            while (line := await protocol.get()) is not None:
                if interface in line and event in line:
                    return
            raise RuntimeError("Wayland server stopped")

        async with asyncio.TaskGroup() as tasks:
            if args.bridge:
                trace_task = tasks.create_task(trace())
            display = (await sway.stdout.readline()).decode().strip()
            control = (await sway.stdout.readline()).decode().strip()
            if not display.startswith("wayland-") or Path(control).parent != directory:
                raise RuntimeError("private Sway failed to start")
            env.update(WAYLAND_DISPLAY=display, SWAYSOCK=control)
            ipc, out = await asyncio.open_unix_connection(control)

            async def event():
                magic, size, kind = struct.unpack("<6sII", await ipc.readexactly(14))
                return json.loads(await ipc.readexactly(size))

            async def focused(process):
                while True:
                    change = await event()
                    if change["change"] == "focus" and change["container"]["pid"] == process.pid:
                        return

            request = b'["window"]'
            out.write(struct.pack("<6sII", b"i3-ipc", len(request), 2) + request)
            if not (await event())["success"]:
                raise RuntimeError("cannot observe Sway focus")
            plain = args.entry or args.plain or (args.bridge and not args.hangul)
            async with running(tools / "keyboard", "" if plain else "intl", env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE) as keyboard:
                if await keyboard.stdout.readline() != b"ready\n":
                    raise RuntimeError("no virtual keyboard")

                async def keys(*sequence):
                    keyboard.stdin.write(key_events(sequence))
                    if await keyboard.stdout.readline() != b"sent\n":
                        raise RuntimeError("injector disconnected")

                if args.entry:
                    target = tools / "entry"
                    peer = nullcontext()
                else:
                    target = args.bundle / "lalia"
                    core = args.bundle / "lalia-peer"
                    pair(core, directory / "alice", directory / "bob")
                    env.update(LALIA_CORE=str(core), LALIA_STATE=str(directory / "alice"))
                    peer = running(core, directory / "bob", stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                if args.reuse:
                    cache = str(tools / "reuse.cache")
                    env.update(GTK_IM_MODULE="reuse", GTK_IM_MODULE_FILE=cache, GUIX_GTK3_IM_MODULE_FILE=cache)
                if args.auto_ibus is not None:
                    env["LALIA_WAYLAND_IBUS"] = "1" if args.auto_ibus else "0"
                direct = args.ibus or (args.bridge and not args.entry and args.auto_ibus is not False)
                async with (
                    input_method(env, directory, args.ibus, args.hangul, alternate, args.bridge, args.ibus_compat),
                    peer as reader,
                    running(target, env=env, stdout=subprocess.PIPE if args.reuse else None) as app,
                ):
                    async def check():
                        if reader:
                            views = receive(reader)
                            await anext(views)
                        await focused(app)
                        if args.bridge:
                            await until("zwp_input_method_manager_v2", ".get_input_method(")
                        module = "im-ibus.so" if direct else "im-wayland.so"
                        if args.reuse:
                            module = "reuse.so"
                        loaded = Path(f"/proc/{app.pid}/maps").read_text()
                        if module not in loaded:
                            raise RuntimeError(f"GTK did not load {module}")
                        if not direct and "im-ibus.so" in loaded:
                            raise RuntimeError("GTK unexpectedly loaded direct IBus")
                        print("GTK module:", module)
                        if args.bridge and not direct:
                            await until("zwp_input_method_v2", ".grab_keyboard(")
                        if not (args.entry or args.bridge or args.ibus or args.reuse):
                            owner = subprocess.check_output(
                                ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
                                 "--object-path", "/org/freedesktop/DBus",
                                 "--method", "org.freedesktop.DBus.NameHasOwner", "org.freedesktop.IBus"],
                                env=env, text=True)
                            if owner.strip() != ("(true,)" if args.ibus_compat else "(false,)"):
                                raise RuntimeError("unexpected IBus session name ownership")
                        if args.ibus or args.bridge:
                            select_engine(env, "hangul" if args.hangul else "xkb:us::eng")
                        if args.bridge and not direct:
                            # Wait for a real round trip through the keyboard grab.
                            await keys("ctrl")
                            await until("wl_keyboard", ", 29, 0)")
                        if args.reuse:
                            await reuse_preedit(keys, views, focused, app, tools, env)
                        elif plain:
                            await keys(*"ab", "Return", *"cd", "Return", "KP_Enter")
                            if args.entry:
                                if await app.wait():
                                    raise AssertionError("GtkEntry did not submit exactly ab, cd")
                            else:
                                await check_messages(views, {"#dev": ["ab", "cd"], "#other": []})
                        else:
                            await wayland_composition(keys, views, args.hangul)

                    stopped = tasks.create_task(app.wait())
                    test = tasks.create_task(check())
                    done, _ = await asyncio.wait([test, stopped], return_when=asyncio.FIRST_COMPLETED)
                    if stopped in done and not args.entry:
                        raise RuntimeError(f"desktop stopped: {stopped.result()}")
                    stopped.cancel()
            out.close()
            await out.wait_closed()
            if args.bridge:
                trace_task.cancel()


def key_events(sequence):
    # Linux evdev keycodes, and depressed modifier bits for this XKB map.
    codes = {letter: base + i for row, base in [("1234567890", 2), ("qwertyuiop", 16),
                                               ("asdfghjkl", 30), ("zxcvbnm", 44)]
             for i, letter in enumerate(row)}
    codes.update(F6=64, F7=65, F8=66, F9=67, BackSpace=14, dead_acute=40, Return=28, KP_Enter=96, shift=42, alt=56,
                 ctrl=29, space=57, Down=108, Up=103, Left=105, Escape=1, bracketleft=26, Tab=15)
    mask = {"shift": 1, "ctrl": 4, "alt": 8}
    events = []
    for stroke in sequence:
        *mods, key = stroke.split("+")
        state = 0
        for mod in mods:
            state |= mask[mod]
            events.append((codes[mod], 1, state))
        events.extend([(codes[key], 1, state), (codes[key], 0, state)])
        for mod in reversed(mods):
            state ^= mask[mod]
            events.append((codes[mod], 0, state))
    events.append((0, 0, 0))
    return "".join("%d %d %d\n" % event for event in events).encode()


async def reuse_preedit(keys, views, focused, app, tools, env):
    await keys("F6", "alt+2", "F7", "alt+1", "3", "Return",
               "alt+2", "4", "Return", "alt+1", "9", "KP_Enter")
    wanted = {"#dev": ["가3", "9"], "#other": ["나4"]}
    await check_messages(views, wanted)
    # Wait for the IM, not merely the compositor, before taking focus.
    # F7 would replace the last F6 if leaving the window didn't reset it.
    await keys("F6")
    for candidate in "가나가":
        async for line in app.stdout:
            if line.startswith(b"candidate: "):
                if line.decode().strip() != f"candidate: {candidate}":
                    raise AssertionError(f"unexpected preedit: {line!r}")
                break
        else:
            raise RuntimeError("missing preedit")
    simple = dict(env, GTK_IM_MODULE="gtk-im-context-simple")
    async with running(tools / "entry", env=simple) as other:
        await focused(other)
        await keys(*"ab", "Return", *"cd", "Return", "KP_Enter")
        if await other.wait():
            raise AssertionError("wrong text in other window")
    await focused(app)
    await keys("F7", "5", "Return",
               *"12", "shift+Left", "F8", "Escape", "F9", "BackSpace", "Return",
               *"34", "shift+Left", "F8", "Escape", "F9", "ctrl+x", "Return",
               "8", "KP_Enter")
    wanted["#dev"].extend(["가나5", "1", "3", "8"])
    await check_messages(views, wanted)


async def wayland_composition(keys, views, hangul):
    if hangul:
        await keys(*hangul_switches, "alt+shift+2", "alt+bracketleft", *"123", *"rks",
                   "BackSpace", "alt+Down", "2", "Return", "alt+Up", "Return", *"999", "KP_Enter")
        await check_messages(views, {"#dev": ["321한글9", "123가", "999"], "#other": ["7", "5나46", "2"]})
    else:
        await keys(*"ab", "Return", *"cd", "Return", *"caf", "dead_acute", "e", "Return",
                   *"caf", "dead_acute", "alt+2", "e", "Return", "alt+1", "Return",
                   *"selx", "shift+Left", "dead_acute", "Escape", "e", "Return",
                   *"selx", "shift+Left", "dead_acute", "BackSpace", "Return",
                   "alt+shift+2", "alt+bracketleft", "alt+Down", *"pr", "alt+Up",
                   *"stack", "shift+Left", "dead_acute", "alt+Down", "e", "Return",
                   "alt+Up", "Return", *"888", "KP_Enter")
        await check_messages(views, {"#dev": ["ab", "cd", "café", "caf", "sele", "selx", "stack", "888"],
                                     "#other": ["e", "pre"]})


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, nargs="?")
    parser.add_argument("--wayland", action="store_true", help="private Sway seat (via tool/linux-wayland)")
    parser.add_argument("--entry", action="store_true", help="standalone GTK 3 control instead of Lalia")
    parser.add_argument("--reuse", action="store_true", help="test IM reusing a preedit across resets")
    parser.add_argument("--plain", action="store_true", help="plain US ab Return cd Return only")
    parser.add_argument("--bridge", action="store_true", help="plain US through compositor-managed ibus-wayland")
    parser.add_argument("--auto-ibus", action=argparse.BooleanOptionalAction,
                        help="override the Wayland IBus default for this run")
    parser.add_argument("--ibus-compat", action="store_true",
                        help="simulate a Wayland IM that owns the IBus name but isn't ibus-daemon")
    parser.add_argument("--ibus", action="store_true", help="use a private IBus session instead of GTK simple")
    parser.add_argument("--hangul", action="store_true",
                        help="run the IBus checks and also require ibus-hangul")
    parser.add_argument("--header-bar", action="store_true",
                        help="exercise GTK's GNOME title bar and count Return collisions (needs python-xlib)")
    args = parser.parse_args()
    if args.entry == bool(args.bundle):
        parser.error("specify either a bundle or --entry")
    if args.wayland and args.header_bar or not args.wayland and (args.entry or args.bridge or args.plain):
        parser.error("--entry, --bridge and --plain require Wayland; --header-bar requires X11")
    if args.hangul and (args.entry or args.plain):
        parser.error("choose a single input path")
    if args.auto_ibus is not None and (not args.wayland or args.entry or args.ibus or args.reuse or
                                       (args.hangul and not (args.bridge and args.auto_ibus))):
        parser.error("--auto-ibus requires a Wayland bundle, no explicit IM and --bridge for Hangul")
    args.ibus = args.ibus or (args.hangul and not args.bridge)
    if args.ibus_compat and (not args.wayland or args.entry or args.ibus or args.bridge or args.reuse):
        parser.error("--ibus-compat requires a Wayland bundle without another IM")
    if args.reuse and (not args.wayland or args.ibus or args.bridge or args.entry or args.plain):
        parser.error("--reuse requires a Wayland bundle and no other IM options")
    if args.bundle:
        args.bundle = args.bundle.resolve()
    for alternate in ([False, True] if args.hangul else [False]):
        if args.hangul:
            print("Hanja shortcut:", "Alt+F9" if alternate else "stock", flush=True)
        with tempfile.TemporaryDirectory() as directory:
            if args.wayland:
                await wayland(args, Path(directory), alternate)
            else:
                async with running("Xvfb", "-displayfd", "1", "-screen", "0", "1400x900x24",
                                   "-nolisten", "tcp", stdout=subprocess.PIPE) as server:
                    await exercise(args.bundle, int(await server.stdout.readline()), Path(directory),
                                   args.ibus, args.header_bar, args.hangul, alternate)


if __name__ == "__main__":
    asyncio.run(main())
