"""The X server of a check leaves the one of the desktop alone. Needs Xvfb.

Runs in a /tmp of its own with a stand-in for the desktop, so that a fault in
linux-loopback cannot reach the real one."""
import os, socket, subprocess, sys
from pathlib import Path

tool = Path(__file__).with_name("linux-loopback")
sockets, lock = Path("/tmp/.X11-unix"), Path("/tmp/.X0-lock")

INSIDE = r"""
import os, subprocess
server = subprocess.Popen(["Xvfb", "-displayfd", "1", "-nolisten", "tcp"], stdout=subprocess.PIPE, text=True)
number = server.stdout.readline().strip()
assert os.path.exists(f"/tmp/.X11-unix/X{number}")
print("display", number, flush=True)
server.terminate()
server.wait()
assert "DISPLAY" not in os.environ and "WAYLAND_DISPLAY" not in os.environ
"""


def desktop():
    """Everything that an X server leaves in /tmp."""
    return {str(p): (p.stat().st_ino, p.stat().st_mtime_ns) for p in [*sockets.iterdir(), *Path("/tmp").glob(".X*-lock")]}


if sys.argv[1:] != ["in its own /tmp"]:
    os.execvp("unshare", ["unshare", "--user", "--map-current-user", "--keep-caps", "--mount", sys.executable,
                          "-B", __file__, "in its own /tmp"])
subprocess.run(["mount", "-t", "tmpfs", "tmp", "/tmp"], check=True)
sockets.mkdir(mode=0o1777)
with socket.socket(socket.AF_UNIX) as listening:
    listening.bind(str(sockets / "X0"))
    listening.listen()
    lock.write_text(f"{os.getpid():>10}\n")
    before = desktop()
    env = dict(os.environ, DISPLAY=":0", WAYLAND_DISPLAY="wayland-1", TMPDIR="/tmp")
    seen = subprocess.run([tool, sys.executable, "-B", "-c", INSIDE], env=env, text=True, stdout=subprocess.PIPE)
    print(seen.stdout, end="")
    after = desktop()
if after != before:
    sys.exit(f"The display of the desktop has changed:\n{before}\n{after}")
if seen.returncode or not seen.stdout.startswith("display "):
    sys.exit("No X server ran in the check.")
print("ok: the display of the desktop is untouched")
