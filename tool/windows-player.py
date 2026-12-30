#!/usr/bin/env python3
"""Run the six film checks with just the libraries beside lalia.exe.

    python3 tool/windows-player.py APP [SDK]

APP is the unpacked lalia folder. For a fresh Flutter build, give the prefix
of tool/parts/player-libs.sh as SDK to stage the player first.
"""
from importlib import import_module
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import player_checks
import player_films

packing = import_module("desktop-pack")


def probe(app):
    # Windows searches beside the executable first. Give the probe a private
    # copy of the shipped DLLs, away from target/player/bin and the SDK.
    with tempfile.TemporaryDirectory() as scratch:
        folder = Path(scratch)
        libraries = packing.dlls(app.iterdir())
        if "lalia_player.dll" not in libraries:
            packing.refuse(f"{app}: no player")
        for path in libraries.values():
            shutil.copyfile(path, folder / path.name)
        plugins = folder / "gstreamer-1.0"
        shutil.copytree(app / plugins.name, plugins)
        if {p.name for p in plugins.iterdir()} != set(packing.player_plugins()):
            packing.refuse(f"{app}: missing or extra player plug-ins")
        program = folder / "player_probe.exe"
        joint = folder / "player_dll_check.exe"
        checks = [folder / (name + ".exe") for name in player_checks.CHECKS]
        for path in (program, joint, *checks):
            shutil.copyfile(packing.PLAYER / path.name, path)
        for path in [program, joint, *checks, *plugins.iterdir(), *folder.glob("*.dll")]:
            for name, later in packing.imports(path, x64=True):
                if later and (path.name.lower(), name) in packing.LATER:
                    continue
                if name not in libraries and not (packing.WINDOWS.fullmatch(name) or packing.PLAYER_SYSTEM.fullmatch(name)):
                    packing.refuse(f"the shipped libraries lack {name} for {path.name}")
        env = {key: value for key, value in os.environ.items()
               if not key.upper().startswith(("GST", "GIO_", "GLIB_", "PATH"))}
        env["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
        env.pop("LALIA_MISSING_RENDERER", None)
        player_checks.check(folder, plugins, env)
        films = packing.ROOT / "tool/parts/player/films"
        names = [name for name, *_ in player_films.FORMATS]
        fixtures = [films / name for name in names]
        command = [program, packing.PLUGINS, plugins, plugins, *fixtures]
        result = subprocess.run(command, cwd=folder, env=env, text=True, stdout=subprocess.PIPE)
        print(result.stdout, end="")
        result.check_returncode()
        lines = result.stdout.splitlines()
        if (len(names) != 6 or [line for line in lines if line in names] != names
                or "GStreamer 1.28.9" not in lines or not result.stdout.endswith("ALL PLAYED\n")):
            packing.refuse("expected all six films to play with GStreamer 1.28.9")
        # The runner supplies the executable directory. The DLL resolves
        # its own plug-ins below it and borrows the caller's MediaBus.
        subprocess.run([joint, folder, *fixtures], cwd=folder, env=env, check=True)
        (folder / "lalia_subtitles.dll").unlink()
        subprocess.run([joint, folder, fixtures[0]], cwd=folder,
                       env=dict(env, LALIA_MISSING_RENDERER="1"), check=True)


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    app = Path(sys.argv[1]).resolve()
    if len(sys.argv) == 3:
        files = packing.stage_player(app, Path(sys.argv[2]).resolve())
        packing.check_player(app, files)
    probe(app)
