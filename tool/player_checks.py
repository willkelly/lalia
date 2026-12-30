"""Exercise the libraries in the unpacked archive, with an empty registry."""
import os
from pathlib import Path
import subprocess
import tempfile


CHECKS = ("picture_libs", "subtitle_libs", "subtitle_text_check", "subtitle_layer_check")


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


def mac(app, sdk, programs):
    # Change only copies of the check programs. The packed libraries already
    # refer to one another by @loader_path, with version symlinks collapsed.
    import runpy
    import shutil
    embed = runpy.run_path(str(Path(__file__).resolve().parents[1] / "app/macos/Runner/embed-player.py"))
    arches = ("arm64", "x86_64")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DYLD_", "GST", "GIO_", "GLIB_", "LALIA_MISSING_"))}
    with tempfile.TemporaryDirectory() as work:
        folder = Path(work) / "LaliaPlayer"
        shutil.copytree(app / "Contents/Frameworks/LaliaPlayer", folder)
        for name in (*CHECKS, "film_check"):
            program = folder / name
            shutil.copy(programs / name, program)
            edits = set()
            for arch in arches:
                for kind, old in embed["commands"](program, arch, ("EXECUTE",)):
                    if kind == "LC_RPATH":
                        edits.add(("-delete_rpath", old))
                    elif not old.startswith(("/usr/lib/", "/System/Library/")):
                        target = embed["sdk_file"](sdk / "lib", Path(old).name)
                        if not (folder / target.name).is_file():
                            raise SystemExit(f"Missing packed library for {program}: {old}")
                        edits.add(("-change", old, "@loader_path/" + target.name))
            embed["apple"]("install_name_tool", *(arg for edit in sorted(edits) for arg in edit), program)
            embed["apple"]("codesign", "--force", "--sign", "-", "--timestamp=none", program)
            for arch in arches:
                for kind, load in embed["commands"](program, arch, ("EXECUTE",)):
                    if kind == "LC_RPATH" or not load.startswith(("/usr/lib/", "/System/Library/", "@loader_path/")):
                        raise SystemExit(f"Unexpected load in {program} ({arch}): {load}")
        for arch in arches:
            check(folder, folder / "plugins", env, arch=arch)
        # A software-decoded film works on both architectures, including
        # under translation on an Apple runner without a hardware decoder.
        fixture = Path(__file__).resolve().parent / "parts/player/films/MPEG4-MP3.avi"
        for missing in (False, True):
            if missing:
                (folder / embed["SUBTITLES"]).unlink()
                env["LALIA_MISSING_RENDERER"] = "1"
            for arch in arches:
                subprocess.run(["/usr/bin/arch", "-" + arch, folder / "film_check",
                                folder / "plugins", fixture], cwd=folder, env=env, check=True)
