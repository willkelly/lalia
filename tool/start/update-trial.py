#!/usr/bin/env python3
"""Linux update trial, offline. Needs cargo, cc, ssh-keygen and dart on PATH.

Run from the workspace root. Builds in a private copy with a throwaway key;
does not read or overwrite a release key file. No desktop, fonts or accounts.
"""
import base64
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
from threading import Thread

ROOT = Path.cwd()
COMMIT = "0123456789abcdef0123456789abcdef01234567"


def run(*args, **options):
    subprocess.run(args, check=True, **options)


def build(home):
    source = home / "src"
    source.mkdir()
    for name in ("backend", "experiments", "tool", "app", "Cargo.toml", "Cargo.lock", ".cargo/config.toml"):
        path = ROOT / name
        if path.is_dir():
            shutil.copytree(path, source / name, symlinks=True, ignore=shutil.ignore_patterns(
                "target", "build", ".dart_tool", ".hegel", "keys.txt"))
        else:
            (source / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, source / name)
    shutil.copyfile(ROOT / "tool/start/update-trial.rs", source / "backend/api/examples/update_trial.rs")
    for name in ("key", "new"):
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "trial", "-C", "LALIA-UPDATE-TRIAL", "-f", home / name)
    target = Path(os.environ.get("CARGO_TARGET_DIR", source / "target")).resolve() / "release"
    os.environ["CARGO_TARGET_DIR"] = str(target.parent)
    cargo = ["cargo", "build", "--release", "--locked", "--offline"]
    run(*cargo, "-p", "lalia-release", "--bin", "sign-release", cwd=source)
    for n in (4, 5):
        # Version 5 brings a second key, and can be signed with either.
        keys = [(home / f"{name}.pub").read_text() for name in ("key", "new")[:n - 3]]
        (source / "backend/release/keys.txt").write_text(f"keys {n - 3}\n" + "".join(keys))
        run(*cargo, "-p", "lalia-api", "--features", "updates", "--lib", "--example", "update_trial",
            cwd=source, env=os.environ | {"LALIA_RELEASE": f"{n} 0.0.{n}-trial {COMMIT}"})
        folder = home / str(n)
        (folder / "lib").mkdir(parents=True)
        shutil.copy2(target / "liblalia_api.so", folder / "lib")
        shutil.copy2(target / "examples/update_trial", folder / "lalia-app")
        (folder / "start.sh").write_text('set -e\nhere=${0%/*}\n"$here/lalia-app"\n'
                                         'exec dart "$TRIAL_MARKS" "$here/lalia-app"\n')
    run("cc", "-Os", "-o", home / "lalia", ROOT / "tool/start/linux.c")
    marks = home / "judge.dart"
    marks.write_text(f"""import 'dart:io';
import '{(ROOT / "app/lib/core/version_mark.dart").as_uri()}';
void main(List<String> args) {{
  VersionMarks.of(args.single, Platform.environment)!.opened(print);
}}
""")
    return target / "sign-release", marks


def trial(home, signer, marks, broken, lost):
    work = home / (("broken" if broken else "good") + ("-lost" if lost else ""))
    app = work / "lalia"
    versions = app / "versions"
    versions.mkdir(parents=True)
    shutil.copy2(home / "lalia", app)
    shutil.copytree(home / "4", versions / "4")
    (versions / "4.chosen").touch()
    (versions / "4.opened").touch()
    five = work / "pack/lalia/versions/5"
    shutil.copytree(home / "5", five)
    if broken:
        (five / "start.sh").write_text('echo "start 5"\nexit 1\n')
    archive = work / "update.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(work / "pack/lalia", arcname="lalia")
    content = archive.read_bytes()
    sha = hashlib.sha256(content).hexdigest()
    (work / "checked.txt").write_text(f"{sha} {COMMIT}\n")
    answer = work / "answer"
    answer.write_text("#!/bin/sh\necho trial\n")
    answer.chmod(0o700)
    run(signer, home / ("new" if lost else "key"), "first", archive, "--without=macos-universal",
        "--without=windows-x64", work / "signed", cwd=work,
        env=os.environ | {"SSH_ASKPASS": str(answer), "SSH_ASKPASS_REQUIRE": "force"})
    release = (work / "signed/release.txt").read_bytes()
    (work / "release.txt").write_bytes(release)
    requests, folder = [], []

    def encode(data):
        return base64.b64encode(data).decode()

    class Service(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            assert self.path == "/network/read" and "Authorization" not in self.headers
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["request"]
            assert request == encode((work / "read").read_bytes())
            requests.append("read")
            self.send_response(200)
            self.end_headers()
            if len(requests) == 14 and not lost:
                self.wfile.write(b'{"refused":"device_removed"}')
                return
            self.wfile.write(json.dumps({"roster": encode((work / "roster").read_bytes()),
                                         "pass": f"trial-{len(requests)}",
                                         "release": encode(b"bad" if len(requests) == 13 and not lost else release)}).encode())

        def do_GET(self):
            if not self.path.startswith("/download/"):
                # A folder of somebody else learns nothing of ours.
                assert sorted(name.lower() for name in self.headers) == ["accept", "host"]
                folder.append(self.path)
                body = {"/fork/release.txt": release, f"/fork/{sha}-update": content}.get(self.path)
                self.send_response(200 if body else 404)
                self.end_headers()
                self.wfile.write(body or b"")
                return
            assert self.path == f"/download/{sha}/update"
            assert self.headers["Authorization"] == f"Lalia trial-{len(requests)}"
            requests.append("get")
            if lost:
                self.send_response(200)
                self.end_headers()
                self.wfile.write(content)
                return
            if len(requests) == 2:
                self.send_response(302)
                self.send_header("Location", "/different")
                self.end_headers()
                return
            self.send_response(200)
            self.end_headers()
            if len(requests) == 4:
                self.wfile.write(content[:50])
            elif len(requests) == 6:
                self.wfile.write(content[:-1] + bytes([content[-1] ^ 1]))
            elif len(requests) in (8, 10):
                self.wfile.write(content[:50])
                # The call must close the connection even with no more bytes.
                assert not self.rfile.read(1)
            else:
                self.wfile.write(content)

    with HTTPServer(("127.0.0.1", 0), Service) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            env = os.environ | ({"TRIAL_LOST": "1"} if lost else {}) | {"TRIAL_MARKS": str(marks), "TRIAL_SERVICE": f"http://127.0.0.1:{server.server_port}"}
            # The restart inherits stdout. EOF means the whole chain ended.
            output = subprocess.check_output([app / "lalia"], cwd=work, env=env, text=True)
            choice = versions / "release-choice.txt"
            assert choice.exists() == lost
            assert not lost or "\nkey " in choice.read_text(), "only an opened version removes it"
            if lost and not broken:
                output += subprocess.check_output([app / "lalia"], cwd=work, env=env | {"TRIAL_AGAIN": "1"}, text=True)
                address = f"{env['TRIAL_SERVICE']}/fork"
                assert choice.read_text() == f"lalia release choice\naddress {address}\n"
        finally:
            server.shutdown()
            thread.join()
    print(output)
    log = (work / "app.log").read_text()
    if lost:
        # Nothing is asked while the choice cannot be read, nor once there is an address.
        assert requests == ["read"] * 3 + ["get"] + ["read"] * 4, requests
        assert folder == ["/nobody/release.txt"] + (["/fork/release.txt"] * 2 + [f"/fork/{sha}-update"]) * 2
        assert "fork" not in log and "nobody" not in log
        assert "updates unknown key" in log and "updates other release key" in log
        assert "SHA256" not in log and "AAAA" not in log
    else:
        assert requests == ["read", "get"] * 6 + ["read", "read"]
        assert "updates bad signature" in log and "updates failed here" in log
    assert "trial-" not in log and sha not in log and "/download/" not in log
    assert [s for s in output.splitlines() if s.startswith("start ")] == (
        ["start 4", "start 5", "start 4"] if broken else ["start 4", "start 5"] + ["start 5"] * lost)
    assert (versions / "5.opened").exists() != broken
    assert (versions / "5.failed").exists() == broken
    assert (versions / "5.chosen").exists() != broken
    # A later start of a version that has opened tidies the one before away.
    assert (versions / "4/start.sh").is_file() == (broken or not lost)
    assert not (versions / "5.part").exists()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        signer, marks = build(home)
        for lost in (False, True):
            for broken in (False, True):
                trial(home, signer, marks, broken, lost)
