"""Embed the film SDK after linking the runner and before Xcode signs it.

    python3 embed-player.py PREFIX EXECUTABLE FRAMEWORKS MODULES
    python3 embed-player.py --verify Lalia.app

PREFIX is from tool/parts/player-libs.sh. MODULES lists the plugins selected
by Films.cmake, one filename per line. Never run the runner or load a plugin.
"""

import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


PLAYER = "LaliaPlayer"
# Under Frameworks, codesign treats a dotted directory as a nested bundle.
PLUGINS = "plugins"
SUBTITLES = "liblalia_subtitles.dylib"
TRANSPORT = {"libgstmpegtsdemux.dylib", "libgstvideoparsersbad.dylib"}
FRAMEWORKS = "@executable_path/../Frameworks"
FROM_RUNNER = f"{FRAMEWORKS}/{PLAYER}/"
DYLIB = re.compile(r"lib[A-Za-z0-9_.+-]+\.dylib")
# Use the linker's list both here and when verifying without the SDK.
LINKS = (Path(__file__).resolve().parents[1] / "film-libs.txt").read_text().splitlines()
DIRECT = re.compile(r"lib(?:" + "|".join(map(re.escape, LINKS)) + r")(?:\.\d+)*\.dylib")


def refuse(message):
    raise SystemExit(f"error: embedding {PLAYER}: {message}")


def apple(tool, *args):
    return subprocess.check_output([f"/usr/bin/{tool}", *args], text=True)


def archs(path):
    return set(apple("lipo", "-archs", path).split())


def commands(path, arch, kinds):
    """Read one slice. Unlike otool -L, -l distinguishes IDs from loads."""
    text = apple("otool", "-arch", arch, "-hv", "-l", path)
    header, *blocks = re.split(r"(?m)^Load command \d+\n", text)
    kind = re.search(r"\bMH_MAGIC_64\b.*?\b(EXECUTE|DYLIB|BUNDLE)\s+(\d+)\b", header)
    if not kind or kind[1] not in kinds:
        refuse(f"{path} ({arch}): expected Mach-O {' or '.join(kinds)}")
    if len(blocks) != int(kind[2]):
        refuse(f"{path} ({arch}): expected {kind[2]} load commands, found {len(blocks)}")

    result = []
    minimum = None
    for block in blocks:
        def field(pattern):
            match = re.search(r"(?m)^\s*" + pattern + r"\s*$", block)
            if not match:
                refuse(f"{path} ({arch}): unexpected load command:\n{block}")
            return match[1]

        cmd = field(r"cmd (\S+)")
        if cmd == "LC_BUILD_VERSION":
            if field(r"platform (\S+)").lower() not in ("1", "macos", "macosx"):
                refuse(f"{path} ({arch}): expected macOS")
            minimum = field(r"minos ([\d.]+)")
        elif cmd == "LC_VERSION_MIN_MACOSX":
            minimum = field(r"version ([\d.]+)")
        elif cmd == "LC_DYLD_ENVIRONMENT":
            refuse(f"{path} ({arch}): unexpected {cmd}")
        elif cmd == "LC_LOAD_DYLINKER":
            if field(r"name (.+) \(offset \d+\)") != "/usr/lib/dyld":
                refuse(f"{path} ({arch}): unexpected dynamic linker")
        elif cmd == "LC_RPATH":
            result.append((cmd, field(r"path (.+) \(offset \d+\)")))
        elif cmd.endswith("_DYLIB"):
            result.append((cmd, field(r"name (.+) \(offset \d+\)")))
        elif not cmd.startswith("LC_") or ("DYLIB" in cmd and cmd != "LC_DYLIB_CODE_SIGN_DRS"):
            refuse(f"{path} ({arch}): unrecognized load command {cmd}")
    if not minimum or tuple(map(int, minimum.split("."))) > (14, 0, 0):
        refuse(f"{path} ({arch}): expected macOS 14.0 or earlier, got {minimum}")
    ids = sum(cmd == "LC_ID_DYLIB" for cmd, _ in result)
    if ids != int(kind[1] == "DYLIB") or not any(cmd.startswith("LC_LOAD_") for cmd, _ in result):
        refuse(f"{path} ({arch}): missing or inconsistent dylib commands")
    return result


def sdk_file(folder, name):
    if not DYLIB.fullmatch(name):
        refuse(f"invalid SDK library name: {name!r}")
    source = (folder / name).resolve(strict=True)
    if source.parent != folder or not DYLIB.fullmatch(source.name) or not source.is_file():
        refuse(f"{folder / name} is not a library inside {folder}")
    return source


def dependency(old, origin, base, sdk_dirs):
    """Return an SDK basename, or None for a load we must leave alone."""
    name = Path(old).name
    if name.lower().startswith(("libmoltenvk", "libvulkan", "libgstvulkan")):
        refuse(f"{origin}: unexpected Vulkan dependency {old}")
    runner = base == FROM_RUNNER
    direct = DIRECT.fullmatch(name)
    if "GStreamer.framework" in Path(old).parts:
        refuse(f"{origin}: unexpected GStreamer framework reference {old}")
    if not direct and old.startswith(("/System/Library/", "/usr/lib/")) and ".." not in Path(old).parts:
        return None
    if runner and not direct:
        # Flutter, Swift, the Rust core and other runner links are independent
        # of the SDK. Don't look them up, even if a basename happens to match.
        if (not name.startswith("libgst") and not old.startswith(FROM_RUNNER)
                and os.path.dirname(old) not in sdk_dirs):
            return None
    else:
        # The runner may already be relocated on an incremental build.
        if old in ("@rpath/" + name, base + name) or os.path.dirname(old) in sdk_dirs:
            return name
        if not runner and old == base + "../lib/" + name:
            return name
    refuse(f"{origin}: unexpected load path {old}")


def relocate(path, targets, sdk_dirs, enqueue, *, runner=False, plugin=False):
    if runner:
        kinds, base = ("EXECUTE",), FROM_RUNNER
    elif plugin:
        kinds, base = ("DYLIB", "BUNDLE"), "@loader_path/../"
    else:
        kinds, base = ("DYLIB",), "@loader_path/"
    edits = set()
    expected = {}
    for arch in sorted(targets):
        expected[arch] = []
        linked = False
        for cmd, old in commands(path, arch, kinds):
            new = old
            if cmd == "LC_RPATH":
                if not runner or os.path.normpath(old) in sdk_dirs:
                    edits.add(("-delete_rpath", old))
                    continue
                if "GStreamer.framework" in Path(old).parts:
                    refuse(f"{path} ({arch}): unexpected GStreamer run path {old}")
            elif cmd == "LC_ID_DYLIB":
                new = "@loader_path/" + path.name
                if new != old:
                    edits.add(("-id", new))
            else:
                name = dependency(old, path, base, sdk_dirs)
                if name:
                    new = base + enqueue(name)
                    if new != old:
                        edits.add(("-change", old, new))
                    if name.startswith("libgstreamer-1.0"):
                        linked = True
            expected[arch].append((cmd, new))
        if runner and not linked:
            refuse(f"{path} ({arch}): runner does not link GStreamer")
    if edits:
        args = [arg for edit in sorted(edits) for arg in edit]
        apple("install_name_tool", *args, path)
    if not runner:
        apple("codesign", "--force", "--sign", "-", "--timestamp=none", path)
        apple("codesign", "--verify", "--strict", path)
    # -change can silently do nothing. Check every edge after signing,
    # including the unrelated runner commands that must not change.
    for arch, wanted in expected.items():
        actual = commands(path, arch, kinds)
        if actual != wanted:
            refuse(f"{path} ({arch}): expected {wanted} after relocation, found {actual}")
    return bool(edits)


def embed(prefix, executable, frameworks, modules):
    if not all(path.is_absolute() for path in (prefix, executable, frameworks, modules)):
        refuse("use absolute paths for the SDK, executable, Frameworks and module list")
    root = prefix.resolve(strict=True)
    lib = root / "lib"
    plugins = lib / "gstreamer-1.0"
    if plugins.resolve(strict=True) != plugins:
        refuse(f"expected real SDK directories: {plugins}")
    # Extraction checks the package digests. Catch a different prefix here
    # without invoking pkg-config or following any paths in its metadata.
    pc = lib / "pkgconfig/gstreamer-1.0.pc"
    if pc.resolve(strict=True) != pc or not re.search(
            r"(?m)^Version:\s*1\.28\.9\s*$", pc.read_text(encoding="utf-8")):
        refuse(f"expected the extracted GStreamer 1.28.9 SDK at {prefix}")
    contents = executable.parent.parent
    if (executable.parent.name != "MacOS" or frameworks != contents / "Frameworks"
            or any(p.is_symlink() for p in (contents, executable, executable.parent, frameworks))
            or not executable.is_file()):
        refuse(f"expected a staged MacOS executable and sibling Frameworks: {executable}, {frameworks}")
    bundle = contents.resolve(strict=True)
    if root == bundle or root in bundle.parents or bundle in root.parents:
        refuse("the app and SDK must be separate")
    destination = frameworks / PLAYER
    if destination.is_symlink() or (destination.exists() and not destination.is_dir()):
        refuse(f"unsafe player destination: {destination}")

    names = modules.read_text(encoding="utf-8").splitlines()
    if not names or len(set(names)) != len(names) or any(
            not re.fullmatch(r"libgst[A-Za-z0-9_]+\.dylib", name) for name in names):
        refuse(f"expected distinct plugin filenames in {modules}")
    # The SDK copies lack the Blu-ray DTS change. Never fall back to them.
    pending = {Path(PLUGINS, name): sdk_file(lib / "lalia-plugins" if name in TRANSPORT else plugins, name)
               for name in names}
    # Loaded on demand: a broken subtitle installation must not prevent launch.
    pending[Path(SUBTITLES)] = sdk_file(modules.parent.resolve(strict=True), SUBTITLES)
    targets = archs(executable)
    if not targets or not targets <= {"arm64", "x86_64"}:
        refuse(f"{executable}: unsupported architectures {sorted(targets)}")
    if "ARCHS" in os.environ and set(os.environ["ARCHS"].split()) != targets:
        refuse(f"{executable}: found {sorted(targets)}, expected ARCHS={os.environ['ARCHS']}")

    # Collapse version symlinks so the process gets one GLib, etc.
    sdk_dirs = {str(prefix / "lib"), str(lib)}
    seen = set()

    def enqueue(name):
        source = sdk_file(lib, name)
        relative = Path(source.name)
        if relative not in seen:
            pending[relative] = source
        return source.name

    frameworks.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=frameworks) as work:
        stage = Path(work) / PLAYER
        (stage / PLUGINS).mkdir(parents=True)
        runner = Path(work) / "runner"
        shutil.copy(executable, runner)
        changed = relocate(runner, targets, sdk_dirs, enqueue, runner=True)
        while pending:
            relative, source = pending.popitem()
            seen.add(relative)
            copy = stage / relative
            if copy.exists():
                refuse(f"colliding SDK names at {copy}")
            available = archs(source)
            if not targets <= available:
                refuse(f"{source}: missing architectures {sorted(targets - available)}")
            if targets == available:
                shutil.copyfile(source, copy)
            elif len(targets) == 1:
                apple("lipo", source, "-thin", *targets, "-output", copy)
            else:
                refuse(f"{source}: unexpected SDK architectures {sorted(available)}")
            copy.chmod(0o755)
            relocate(copy, targets, sdk_dirs, enqueue, plugin=relative.parent.name == PLUGINS)

        # Replace the whole private runtime: a removed plugin must disappear
        # on the next build. Keep the last build intact until checks pass.
        previous = Path(work) / "previous"
        if destination.exists():
            destination.rename(previous)
        try:
            stage.rename(destination)
            if changed:
                runner.replace(executable)
        except OSError:
            if destination.exists():
                destination.rename(stage)
            if previous.exists():
                previous.rename(destination)
            raise
    print(f"Embedded {len(seen)} player libraries including {len(names)} plugins for {sorted(targets)}")


def check_endpoints(arch, exports, core, runner):
    """Check both ends in one architecture at a time."""
    for name in ("lalia_take_voice", "lalia_take_film_stream", "lalia_take_picked_sound",
                 "lalia_film_subtitles_through", "lalia_subtitle_file", "lalia_subtitle_dvd"):
        if "_" + name not in exports or name.encode() + b"\0" not in runner:
            refuse(f"{arch}: missing {name} in the core or runner")
    # The picture feed uses the generated synchronous dispatcher. Its method
    # name is in the core, and the texture channel is in the runner.
    if "_frb_pde_ffi_dispatcher_sync" not in exports or b"stream_feed" not in core:
        refuse(f"{arch}: missing shared picture feed in the core")
    if b"lalia/pictures\0" not in runner:
        refuse(f"{arch}: missing shared picture channel in the runner")


def check_runner_rpaths(path, arch, loads):
    # A bundled file is reachable via @rpath only if this slice searches Frameworks.
    if ("LC_RPATH", FRAMEWORKS) in loads:
        return
    for cmd, load in loads:
        if cmd.endswith("_DYLIB") and load.startswith("@rpath/"):
            refuse(f"{path} ({arch}): {load} needs LC_RPATH {FRAMEWORKS}")


def verify(app):
    """Walk the signed app again without access to the SDK or its symlinks."""
    runner = app / "Contents/MacOS/Lalia"
    runtime = app / "Contents/Frameworks" / PLAYER
    plugins = runtime / PLUGINS
    names = (Path(__file__).resolve().parents[2] / "linux/runner/gst-plugins.txt").read_text().splitlines()
    names = [name.replace("pulseaudio", "osxaudio").replace(".so", ".dylib") for name in names]
    names.append("libgstapplemedia.dylib")
    modules = {plugins / name for name in names}
    if runtime.is_symlink() or plugins.is_symlink() or set(plugins.iterdir()) != modules:
        refuse("expected the full production plugin list")
    pending = modules | {runner, runtime / SUBTITLES}
    seen = set()
    while pending:
        path = pending.pop()
        seen.add(path)
        if path.is_symlink() or not path.is_file():
            refuse(f"missing or linked file: {path}")
        if path == runner:
            kinds, base = ("EXECUTE",), FROM_RUNNER
        elif path in modules:
            kinds, base = ("DYLIB", "BUNDLE"), "@loader_path/../"
        else:
            kinds, base = ("DYLIB",), "@loader_path/"
        for arch in ("arm64", "x86_64"):
            linked = False
            loads = commands(path, arch, kinds)
            if path == runner:
                check_runner_rpaths(path, arch, loads)
            for cmd, load in loads:
                if cmd == "LC_ID_DYLIB" and load == "@loader_path/" + path.name:
                    continue
                if cmd in ("LC_RPATH", "LC_ID_DYLIB"):
                    if path == runner and load in (FRAMEWORKS, "/usr/lib/swift"):
                        continue
                    refuse(f"{path}: unexpected {cmd}: {load}")
                name = dependency(load, path, base, set())
                if name is None:
                    if load.startswith(("/System/Library/", "/usr/lib/")) and ".." not in Path(load).parts:
                        continue
                    if path == runner and load.startswith("@rpath/") and ".." not in Path(load).parts:
                        target = runtime.parent / load.removeprefix("@rpath/")
                        if target.is_file() and target.resolve().is_relative_to(runtime.parent.resolve()):
                            continue
                elif DYLIB.fullmatch(name) and load == base + name:
                    if runtime / name not in seen:
                        pending.add(runtime / name)
                    linked |= name.startswith("libgstreamer-1.0")
                    continue
                refuse(f"{path} ({arch}): unrelocated dependency {load}")
            if path == runner and not linked:
                refuse(f"{path} ({arch}): missing player")
    if set(runtime.iterdir()) != (seen - modules - {runner}) | {plugins}:
        refuse("unexpected files in the player runtime")
    for arch in ("arm64", "x86_64"):
        with tempfile.TemporaryDirectory() as folder:
            thin = Path(folder) / "runner"
            apple("lipo", runner, "-thin", arch, "-output", thin)
            data = thin.read_bytes()
            if ":".join(names).encode() + b"\0" not in data:
                refuse(f"{arch}: expected the full plugin list in the runner")
            core = Path(folder) / "core"
            apple("lipo", runtime.parent / "liblalia_api.dylib", "-thin", arch, "-output", core)
            check_endpoints(arch, apple("nm", "-gU", core).split(), core.read_bytes(), data)
    print(f"Verified {len(seen) - 1} player files including {len(modules)} plugins for Apple and Intel")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--verify":
        verify(Path(sys.argv[2]))
        sys.exit(0)
    if len(sys.argv) != 5:
        refuse("usage: embed-player.py PREFIX EXECUTABLE FRAMEWORKS MODULES")
    try:
        embed(*map(Path, sys.argv[1:]))
    except (OSError, subprocess.CalledProcessError, RuntimeError, ValueError) as error:
        refuse(error)
