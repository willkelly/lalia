"""Exercise the libraries in the unpacked archive, with an empty registry."""
import os
from pathlib import Path
import platform
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile


CHECKS = ("picture_libs", "subtitle_libs", "subtitle_text_check", "subtitle_layer_check")
MAC_PROGRAMS = (*CHECKS, "film_check")


def check(folder, plugins, env, *, arch=None):
    fonts = Path(__file__).resolve().parents[1] / "app/fonts"
    args = [sorted(plugins.iterdir()), [], [fonts], [fonts]]
    for name, extra in zip(CHECKS, args, strict=True):
        program = folder / (name if arch else name + ".exe")
        command = [program, *extra]
        if arch:
            command = ["/usr/bin/arch", "-" + arch, *command]
        print("Checking", name, arch or "Windows", flush=True)
        with tempfile.TemporaryDirectory() as empty:
            isolated = dict(env, GST_REGISTRY_1_0=str(Path(empty) / "registry.bin"),
                            GST_PLUGIN_PATH_1_0=empty, GST_PLUGIN_SYSTEM_PATH_1_0=empty,
                            GST_REGISTRY_FORK="no")
            subprocess.run(command, cwd=folder, env=isolated, check=True)


def mac_arches(native, rosetta, *, require_arm):
    if require_arm and native != "arm64":
        raise SystemExit(f"Expected an arm64 Mac for the packed player, got {native}")
    if native == "x86_64":
        print("Not run on Intel: arm64", *MAC_PROGRAMS, flush=True)
        return ("x86_64",)
    if native != "arm64":
        raise SystemExit(f"Unknown Mac architecture: {native}")
    if rosetta:
        return ("arm64", "x86_64")
    print("Not run without Rosetta: x86_64", *MAC_PROGRAMS, flush=True)
    return ("arm64",)


def mac(app, programs, *, sdk=None, archive=None, require_arm=False):
    # Change only copies of the check programs. The packed libraries already
    # refer to one another by @loader_path, with version symlinks collapsed.
    embed = runpy.run_path(str(Path(__file__).resolve().parents[1] / "app/macos/Runner/embed-player.py"))
    native = platform.machine()
    model = subprocess.check_output(["/usr/sbin/sysctl", "-n", "hw.model"], text=True).strip()
    print("Mac player checks:", model, native, flush=True)
    rosetta = native == "arm64" and subprocess.run(
        ["/usr/bin/arch", "-x86_64", "/usr/bin/true"]).returncode == 0
    runnable = mac_arches(native, rosetta, require_arm=require_arm)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DYLD_", "GST", "GIO_", "GLIB_", "LALIA_MISSING_"))}
    with tempfile.TemporaryDirectory() as work:
        folder = Path(work) / "LaliaPlayer"
        shutil.copytree(app / "Contents/Frameworks/LaliaPlayer", folder)
        for name in MAC_PROGRAMS:
            program = folder / name
            shutil.copy(programs / name, program)
            if sdk is not None:
                prepare_mac(program, sdk, embed)
            for arch in ("arm64", "x86_64"):
                for kind, load in embed["commands"](program, arch, ("EXECUTE",)):
                    if kind == "LC_RPATH" or not load.startswith(("/usr/lib/", "/System/Library/", "@loader_path/")):
                        raise SystemExit(f"Unexpected load in {program} ({arch}): {load}")
        if archive is not None:
            # Send the exact signed programs to the other runner, outside
            # the app. It has neither the build tree nor the SDK.
            with tarfile.open(archive, "x") as tar:
                for name in MAC_PROGRAMS:
                    tar.add(folder / name, name)
        for arch in runnable:
            check(folder, folder / "plugins", env, arch=arch)
        # A software-decoded film works on both architectures, including
        # under translation on an Apple runner without a hardware decoder.
        fixture = Path(__file__).resolve().parent / "parts/player/films/MPEG4-MP3.avi"
        for missing in (False, True):
            if missing:
                (folder / embed["SUBTITLES"]).unlink()
                env["LALIA_MISSING_RENDERER"] = "1"
            for arch in runnable:
                print("Checking film_check", arch, "without renderer" if missing else "with renderer", flush=True)
                subprocess.run(["/usr/bin/arch", "-" + arch, folder / "film_check",
                                folder / "plugins", fixture], cwd=folder, env=env, check=True)


def prepare_mac(program, sdk, embed):
    edits = set()
    for arch in ("arm64", "x86_64"):
        for kind, old in embed["commands"](program, arch, ("EXECUTE",)):
            if kind == "LC_RPATH":
                edits.add(("-delete_rpath", old))
            elif not old.startswith(("/usr/lib/", "/System/Library/")):
                target = embed["sdk_file"](sdk / "lib", Path(old).name)
                if not (program.parent / target.name).is_file():
                    raise SystemExit(f"Missing packed library for {program}: {old}")
                edits.add(("-change", old, "@loader_path/" + target.name))
    embed["apple"]("install_name_tool", *(arg for edit in sorted(edits) for arg in edit), program)
    embed["apple"]("codesign", "--force", "--sign", "-", "--timestamp=none", program)


if __name__ == "__main__":
    app, programs = sys.argv[1:]
    mac(Path(app), Path(programs), require_arm=True)
