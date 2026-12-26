#!/usr/bin/env python3
"""The film's window under a real Sway without a screen: it keeps the screen on
only while asked, and after a film it is full only if the person had made it so.

Usage: linux-awake.py CHECK, the program built from runner/screen_awake_test.cc
"""
import os
import subprocess
import sys
import tempfile


def main() -> None:
    check = os.path.abspath(sys.argv[1])
    with tempfile.TemporaryDirectory() as run:
        config = os.path.join(run, "config")
        answer = os.path.join(run, "answer")
        steps = os.path.join(run, "steps")
        with open(config, "w") as f:
            f.write("xwayland disable\n")
            f.write('for_window [title="film"] fullscreen enable\n')
            f.write(f"exec sh {steps}\n")
        with open(steps, "w") as f:
            f.write(f'"{check}" > "{answer}" 2>&1\nswaymsg exit\n')
        env = dict(os.environ, XDG_RUNTIME_DIR=run, WLR_BACKENDS="headless",
                   WLR_LIBINPUT_NO_DEVICES="1", WLR_RENDERER="pixman",
                   GDK_BACKEND="wayland", GSETTINGS_BACKEND="memory")
        for name in ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "I3SOCK",
                     "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(name, None)
        os.chmod(run, 0o700)
        subprocess.run(["sway", "-c", config], env=env)
        said = open(answer).read() if os.path.exists(answer) else ""
        print(said, end="")
        if "screen awake check: ok" not in said:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
