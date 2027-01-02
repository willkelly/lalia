"""Run the same local trial on Linux, Windows and macOS after cargo fetch."""
from collections import Counter
import hashlib
import importlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import clippy_new
sys.path.insert(0, str(ROOT / "tool"))
packing = importlib.import_module("desktop-pack")


def check_clippy():
    """The workspace check leaves the three extension features off."""
    # Each build sees only part of the workspace list. Only the full
    # check can tell whether a known finding has gone away.
    known = Counter()
    for line in clippy_new.KNOWN.read_text().splitlines():
        count, lint, path = line.split()
        if path.startswith("backend/api/"):
            known[lint, path] = int(count)
    for feature in ("installed-extensions", "desktop-extensions", "highlight-trial"):
        # The installed launcher cannot link the API's test dependencies.
        target = "--lib" if feature == "installed-extensions" else "--tests"
        run = subprocess.run(
            ["cargo", "clippy", "--offline", "--locked", "-p", "lalia-api", "--no-deps",
             target, "--message-format=json", "--features", feature],
            cwd=ROOT, stdout=subprocess.PIPE, text=True)
        lines = run.stdout.splitlines()
        if run.returncode:
            print("\n".join(clippy_new.errors(lines)))
            sys.exit(f"Clippy failed to check {feature}")
        found = clippy_new.findings(lines)
        if extra := found - known:
            for line in lines:
                message = json.loads(line).get("message") if line.startswith("{") else None
                if isinstance(message, dict) and any(
                    ((message["code"] or {}).get("code", "rustc"), span["file_name"]) in extra
                    for span in message["spans"] if span["is_primary"]
                ):
                    print(message["rendered"])
            sys.exit(f"New Clippy findings for {feature}:\n{clippy_new.text(extra)}")
        print("CONTROL clippy", feature, sum(found.values()), flush=True)


def installed_build(worker, target):
    """Pin the optimized helper in the optimized stand-in, as for shipping."""
    build = ["cargo", "build", *worker, "--release"]
    subprocess.run([*build, "--bin", "lalia-highlight-worker", "--features", "installed"], cwd=ROOT, check=True)
    binary = target / "release/lalia-highlight-worker"
    if sys.platform == "darwin":
        packing.sign_mac_worker(binary)
    with binary.open("rb") as stream:
        pin = hashlib.file_digest(stream, "sha256").hexdigest()
    print(f"{sys.platform} release worker: {binary.stat().st_size} bytes, SHA-256 {pin}", flush=True)
    subprocess.run([*build, "--example", "installed"], cwd=ROOT,
                   env=dict(os.environ, LALIA_BUILD_WORKER_SHA256=pin), check=True)
    return binary, target / "release/examples/installed", pin


def check_node_limits(locked):
    node = ["cargo", "test", *locked, "-p", "lalia-node"]
    if sys.platform in ("win32", "darwin"):
        node.extend(["--no-default-features", "--features", "bundled-sqlite"])
    # Cargo succeeds even if a renamed test no longer matches its filter.
    limits = [
        "sync::app_writer::tests::minute_ends_exactly_sixty_seconds_after_commit",
        "sync::app_writer::tests::signed_record_must_fit_the_remaining_bytes",
        "sync::app_writer::tests::cleanup_starts_at_four_fifths_rounded_up",
        "sync::app_reader::pool::tests::oldest_quarter_rounds_up_and_stops_at_256_names",
    ]
    result = subprocess.run([*node, "--lib", "--", "--exact", *limits], cwd=ROOT,
                            stdout=subprocess.PIPE, text=True)
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    if not any(line.startswith("test result: ok. 4 passed; 0 failed; 0 ignored;")
               for line in result.stdout.splitlines()):
        sys.exit("Expected all four node limit tests to pass")


def main():
    if sys.platform == "linux":
        check_clippy()
    root = ROOT
    manifest = root / "experiments/highlights/Cargo.toml"
    locked = ["--offline", "--locked"]
    # Resolve the author tool's separate lock without building it.
    subprocess.run(["cargo", "tree", *locked, "--manifest-path", manifest.parent / "kit/Cargo.toml"],
                   cwd=root, stdout=subprocess.DEVNULL, check=True)
    worker = ["--manifest-path", manifest, *locked]
    subprocess.run(["cargo", "test", *worker], cwd=root, check=True)
    subprocess.run(["cargo", "test", *locked, "-p", "lalia-release", "--lib",
                    "package_tests::"], cwd=root, check=True)
    if sys.platform in ("linux", "darwin"):
        subprocess.run(["cargo", "test", *worker, "-p", "lalia-highlight-desktop",
                        "--features", "installed", "--lib"], cwd=root, check=True)
    if sys.platform in ("win32", "darwin"):
        # Linux plants its faults at the end, with the worker and the kit.
        subprocess.run([sys.executable, "-B", manifest.with_name("mutations.py")],
                       cwd=root, env=dict(os.environ, PYTHONUTF8="1"), check=True)
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", *worker], cwd=root)
    target = Path(json.loads(metadata)["target_directory"])
    name = "lalia-highlight-worker" + (".exe" if sys.platform == "win32" else "")
    env = dict(os.environ, LALIA_HIGHLIGHT_WORKER=str(target / "debug" / name))
    api = ["cargo", "test", *locked, "-p", "lalia-api", "--features", "highlight-trial"]
    if sys.platform in ("win32", "darwin"):
        api.extend(["--no-default-features", "--features", "bundled-sqlite"])
    subprocess.run([*api, "--lib", "--", "api::highlight::", "api::extension_points::",
                    "api::packages::", "api::extensions::"],
                   cwd=root, env=env, check=True)
    check_node_limits(locked)
    subprocess.run([*api, "--test", "alerts", "--", "--test-threads=1"], cwd=root, env=env, check=True)
    if sys.platform in ("linux", "darwin"):
        helper, launcher, helper_pin = installed_build(worker, target)
        if sys.platform == "darwin":
            import check_macos
            check_macos.check(helper, launcher)
            return
        binary = Path(env["LALIA_HIGHLIGHT_WORKER"])
        with binary.open("rb") as stream:
            pin = hashlib.file_digest(stream, "sha256").hexdigest()
        print(f"{sys.platform} trial worker: {binary.stat().st_size} bytes, SHA-256 {pin}", flush=True)
        # The author example and its wire library form a separate workspace.
        template = manifest.parent / "kit/template/Cargo.toml"
        subprocess.run(["cargo", "test", *locked, "--manifest-path", template, "--workspace"],
                       cwd=root, check=True)
        # As in `new`, keep the same locked library and ABI.
        for example in ("directory", "calendar", "dice"):
            with tempfile.TemporaryDirectory() as folder:
                project = Path(folder) / example
                shutil.copytree(template.parent, project, ignore=shutil.ignore_patterns("target"))
                for name in ("lib.rs", "tests.rs"):
                    shutil.copy(manifest.parent / "kit" / example / name, project / "src")
                if example == "calendar":
                    shutil.copy(root / "backend/proto/src/wire/value.rs", project / "src")
                if example == "dice":
                    shutil.copy(manifest.parent / "kit/dice/dice.rs", project / "src")
                subprocess.run(["cargo", "test", *locked, "--lib", "-p", "pane"],
                               cwd=project, check=True)
        subprocess.run(["cargo", "build", *worker, "--example", "streams",
                        "--example", "capacity"], cwd=root,
                       env=dict(env, LALIA_BUILD_WORKER_SHA256=pin), check=True)
        with tempfile.TemporaryDirectory(dir=binary.parent) as folder:
            shutil.copy(binary, folder)
            probe = shutil.copy(target / "debug/examples/capacity", folder)
            subprocess.run([probe], cwd=root, env={}, check=True)
            streams = shutil.copy(target / "debug/examples/streams", folder)
            for name in ("early", "refused", "failed", "refused91", "refused92", "refused93"):
                shutil.copy(streams, Path(folder) / name)
            streams = subprocess.run([streams, "check"], cwd=root,
                                     env={"LALIA_STREAM_TEST": "parent only"}, capture_output=True)
        if streams.returncode:
            sys.exit(streams.stderr.decode(errors="replace") or "Linux launcher check failed")
        installed = dict(env, LALIA_TRIAL_APP=str(launcher), LALIA_HIGHLIGHT_WORKER=str(helper))
        subprocess.run([sys.executable, "-B", manifest.with_name("test_linux.py")],
                       cwd=root, env=installed, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("installation.py"), binary, pin],
                       cwd=root, check=True)
        # On one CPU, copying and verifying the much larger debug image
        # can consume the startup budget before the first question.
        for args in ([], ["--commands"]):
            subprocess.run([sys.executable, "-B", manifest.with_name("parallel.py"),
                            helper, helper_pin, *args], cwd=root, check=True)
        build = ["cargo", "build", *locked, "-p", "lalia-api", "--features", "highlight-trial",
                 "--example", "highlights", "--message-format=json-render-diagnostics"]
        output = subprocess.check_output(build, cwd=root)
        cli, = (row["executable"] for row in map(json.loads, output.splitlines())
                if row["reason"] == "compiler-artifact" and row["target"]["name"] == "highlights")
        env["LALIA_HIGHLIGHT_CLI"] = cli
        subprocess.run([sys.executable, "-B", manifest.with_name("test_kit.py")],
                       cwd=root, env=env, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("mutations.py")],
                       cwd=root, env=env, check=True)


if __name__ == "__main__":
    main()
