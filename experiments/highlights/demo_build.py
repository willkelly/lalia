"""Build only the private extension demo in the Linux trial tools image.

Use a clean source copy with the pinned SDK, offline Cargo and pub caches,
and a separate writable CARGO_TARGET_DIR. The profile maker runs separately.
No release, archive, private fonts, device keys or test hooks.
"""
import hashlib
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def run(*args, cwd=ROOT):
    subprocess.run(args, check=True, cwd=cwd)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(folder, revision):
    if not re.fullmatch("[0-9a-f]{40}", revision) or not folder.is_absolute() or folder.exists():
        sys.exit("Expected a new absolute output folder and the commit ID")
    if "LALIA_RELEASE" in os.environ:
        sys.exit("Never build the example as a release")
    if "LALIA_EXTENSION_DEMO" not in (ROOT / "app/linux/runner/main.cc").read_text():
        sys.exit("Use the private demo branch with its guarded GTK runner")
    sys.path.insert(0, str(ROOT / "tool"))
    pack = runpy.run_path(str(ROOT / "tool/desktop-pack.py"))
    output = Path(os.environ["CARGO_TARGET_DIR"]) / "release"
    worker = output / "lalia-highlight-worker"
    os.environ.update(CARGO_BUILD_JOBS="8", CMAKE_BUILD_PARALLEL_LEVEL="8",
                      LALIA_MEDIA="OFF", LALIA_EXTENSION_DEMO="1")
    cargo = ["cargo", "build", "--release", "--offline", "--locked"]
    run(*cargo, "--manifest-path", HERE / "Cargo.toml", "--bin", worker.name)
    run("strip", "--strip-debug", worker)
    pin = digest(worker)
    os.environ["LALIA_BUILD_WORKER_SHA256"] = pin
    run(*cargo, "-p", "lalia-api", "--lib", "--no-default-features",
        "--features", "bundled-sqlite,installed-extensions")
    app = ROOT / "app"
    flutter = ["flutter", "--no-version-check", "--suppress-analytics"]
    run(*flutter, "pub", "get", "--offline", "--enforce-lockfile", cwd=app)
    run(*flutter, "build", "linux", "--release", "--no-pub", "--no-tree-shake-icons",
        f"--dart-define=LALIA_BUILD={revision[:12]}", cwd=app)

    bundle = app / "build/linux/x64/release/bundle"
    if not (bundle / "lib/liburl_launcher_linux_plugin.so").is_file():
        sys.exit("Missing the Linux Flutter plugin")
    version = folder / "app/versions/0"
    shutil.copytree(bundle, version)
    shutil.copy(worker, version)
    if digest(version / worker.name) != pin:
        sys.exit("Worker changed after pinning")
    if digest(version / "lib/liblalia_api.so") != digest(output / "liblalia_api.so"):
        sys.exit("Unexpected API in the Flutter bundle")
    if b"org.lalia.ExtensionDemo" not in (version / "lalia").read_bytes():
        sys.exit("Missing the demo application ID")
    if any((version / name).exists() for name in ("lalia-share", "data/noise", "lib/gstreamer-1.0")):
        sys.exit("Unexpected media in the demo")
    pack["check_fonts"](folder)
    startup = pack["check_linux_files"](version, version / worker.name)
    pack["add_start"](folder / "app", version, startup)
    run("python3", "-B", "tool/hook_check.py", folder / "app/lalia", version / "lalia-app",
        version / worker.name, *pack["linux_libraries"](version))
    shutil.copy(ROOT / "LICENSE", folder / "LICENSE.txt")
    for name in ("start", "reset", "README.md"):
        shutil.copy(HERE / "demo" / name, folder)
    print("Linux demo", revision, "worker", pin, "API", digest(output / "liblalia_api.so"))


if __name__ == "__main__":
    build(Path(sys.argv[1]), sys.argv[2])
