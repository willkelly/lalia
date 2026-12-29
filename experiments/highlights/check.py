"""Run the same local trial on Linux, Windows and macOS after cargo fetch."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    root = Path(__file__).resolve().parents[2]
    manifest = root / "experiments/highlights/Cargo.toml"
    locked = ["--offline", "--locked"]
    worker = ["--manifest-path", manifest, *locked]
    subprocess.run(["cargo", "test", *worker], cwd=root, check=True)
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
    subprocess.run([*api, "--test", "alerts", "--", "--test-threads=1"], cwd=root, env=env, check=True)
    if sys.platform == "linux":
        binary = Path(env["LALIA_HIGHLIGHT_WORKER"])
        with binary.open("rb") as stream:
            pin = hashlib.file_digest(stream, "sha256").hexdigest()
        print(f"Linux trial worker: {binary.stat().st_size} bytes, SHA-256 {pin}", flush=True)
        # The author example and its wire library form a separate workspace.
        template = manifest.parent / "kit/template/Cargo.toml"
        subprocess.run(["cargo", "test", *locked, "--manifest-path", template, "--workspace"],
                       cwd=root, check=True)
        # As in `new --directory`, keep the same locked library and ABI
        # and substitute the directory example and its own model.
        with tempfile.TemporaryDirectory() as folder:
            project = Path(folder) / "directory"
            shutil.copytree(template.parent, project, ignore=shutil.ignore_patterns("target"))
            for name in ("lib.rs", "tests.rs"):
                shutil.copy(manifest.parent / "kit/directory" / name, project / "src")
            subprocess.run(["cargo", "test", *locked, "--lib", "-p", "pane"],
                           cwd=project, check=True)
        subprocess.run(["cargo", "build", *worker, "--example", "installed",
                        "--example", "streams", "--example", "capacity"], cwd=root,
                       env=dict(env, LALIA_BUILD_WORKER_SHA256=pin), check=True)
        with tempfile.TemporaryDirectory(dir=binary.parent) as folder:
            shutil.copy(binary, folder)
            probe = shutil.copy(target / "debug/examples/capacity", folder)
            subprocess.run([probe], cwd=root, env={}, check=True)
        streams = subprocess.run([target / "debug/examples/streams", "check"], cwd=root,
                                 env={"LALIA_STREAM_TEST": "parent only"}, capture_output=True)
        if streams.returncode:
            sys.exit(streams.stderr.decode(errors="replace") or "Linux launcher check failed")
        env["LALIA_TRIAL_APP"] = str(target / "debug/examples/installed")
        subprocess.run([sys.executable, "-B", manifest.with_name("test_linux.py")],
                       cwd=root, env=env, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("installation.py"), binary, pin],
                       cwd=root, check=True)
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
