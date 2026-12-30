"""Run the same local trial on Linux, Windows and macOS after cargo fetch."""
from collections import Counter
import hashlib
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


def main():
    if sys.platform == "linux":
        check_clippy()
    root = ROOT
    manifest = root / "experiments/highlights/Cargo.toml"
    locked = ["--offline", "--locked"]
    worker = ["--manifest-path", manifest, *locked]
    subprocess.run(["cargo", "test", *worker], cwd=root, check=True)
    if sys.platform in ("linux", "darwin"):
        subprocess.run(["cargo", "test", *worker, "-p", "lalia-highlight-desktop",
                        "--features", "installed", "--lib"], cwd=root, check=True)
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
    if sys.platform in ("linux", "darwin"):
        binary = Path(env["LALIA_HIGHLIGHT_WORKER"])
        with binary.open("rb") as stream:
            pin = hashlib.file_digest(stream, "sha256").hexdigest()
        print(f"{sys.platform} trial worker: {binary.stat().st_size} bytes, SHA-256 {pin}", flush=True)
        if sys.platform == "darwin":
            import check_macos
            subprocess.run(["cargo", "build", *worker, "--example", "installed"], cwd=root,
                           env=dict(env, LALIA_BUILD_WORKER_SHA256=pin), check=True)
            check_macos.check(binary, target / "debug/examples/installed")
            return
        # The author example and its wire library form a separate workspace.
        template = manifest.parent / "kit/template/Cargo.toml"
        subprocess.run(["cargo", "test", *locked, "--manifest-path", template, "--workspace"],
                       cwd=root, check=True)
        # As in `new`, keep the same locked library and ABI.
        for example in ("directory", "calendar"):
            with tempfile.TemporaryDirectory() as folder:
                project = Path(folder) / example
                shutil.copytree(template.parent, project, ignore=shutil.ignore_patterns("target"))
                for name in ("lib.rs", "tests.rs"):
                    shutil.copy(manifest.parent / "kit" / example / name, project / "src")
                subprocess.run(["cargo", "test", *locked, "--lib", "-p", "pane"],
                               cwd=project, check=True)
        subprocess.run(["cargo", "build", *worker, "--example", "installed",
                        "--example", "streams", "--example", "capacity"], cwd=root,
                       env=dict(env, LALIA_BUILD_WORKER_SHA256=pin), check=True)
        with tempfile.TemporaryDirectory(dir=binary.parent) as folder:
            shutil.copy(binary, folder)
            probe = shutil.copy(target / "debug/examples/capacity", folder)
            subprocess.run([probe], cwd=root, env={}, check=True)
            streams = shutil.copy(target / "debug/examples/streams", folder)
            for name in ("early", "refused", "failed"):
                shutil.copy(streams, Path(folder) / name)
            streams = subprocess.run([streams, "check"], cwd=root,
                                     env={"LALIA_STREAM_TEST": "parent only"}, capture_output=True)
        if streams.returncode:
            sys.exit(streams.stderr.decode(errors="replace") or "Linux launcher check failed")
        env["LALIA_TRIAL_APP"] = str(target / "debug/examples/installed")
        subprocess.run([sys.executable, "-B", manifest.with_name("test_linux.py")],
                       cwd=root, env=env, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("installation.py"), binary, pin],
                       cwd=root, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("parallel.py"), binary, pin],
                       cwd=root, check=True)
        subprocess.run([sys.executable, "-B", manifest.with_name("parallel.py"), binary, pin,
                        "--commands"], cwd=root, check=True)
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
