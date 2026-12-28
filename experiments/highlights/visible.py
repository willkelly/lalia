"""Two temporary local profiles. Run in a private loopback namespace."""
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile

import installation
import passive
from silverblue import digest


def exercise(worker, pin):
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        sys.exit("Use a private loopback-only network namespace")
    if "LALIA_V2_PORT" in os.environ or "LALIA_V2_PEER_PORTS" in os.environ:
        sys.exit("Unexpected external peers")
    with tempfile.TemporaryDirectory(dir=worker.parent) as directory:
        folder = Path(directory)
        setup = folder / "prepare"
        app = folder / "lalia-app"
        installation.fixtures(folder)
        installation.compile_caller(setup, passive.artifacts("test-support"), prepare=True)
        subprocess.run([setup], cwd=folder, check=True)
        if digest(Path(shutil.copy(worker, folder))) != pin:
            sys.exit("Worker changed since pinning")
        os.environ["LALIA_BUILD_WORKER_SHA256"] = pin
        installation.compile_caller(app, passive.build(passive.INSTALLED), source="visible.rs")
        subprocess.run([app, "enroll"], cwd=folder, check=True)
        with socket.socket(type=socket.SOCK_DGRAM) as a, socket.socket(type=socket.SOCK_DGRAM) as b:
            for s in (a, b):
                s.bind(("127.0.0.1", 0))
            local, other = (str(s.getsockname()[1]) for s in (a, b))
        subprocess.run([app, "exercise"], cwd=folder, check=True,
                       env=dict(os.environ, LALIA_V2_PORT=local, LALIA_V2_PEER_PORTS=other))
        subprocess.run([app, "changed"], cwd=folder, check=True)
        subprocess.run([app, "resume"], cwd=folder, check=True)
        (folder / worker.name).unlink()
        subprocess.run([app, "missing"], cwd=folder, check=True)
        subprocess.run([app, "restart"], cwd=folder, check=True)


if __name__ == "__main__":
    exercise(Path(sys.argv[1]).resolve(), sys.argv[2])
