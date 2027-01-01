"""Launch only the two synthetic bundles, on a disposable GitHub Mac."""
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import zipfile


def run(*args):
    subprocess.run(args, check=True)


def trial(root, versions, archive):
    place = root / "Applications/Lalia.app"
    waiting = versions / "5/Lalia.app"
    with zipfile.ZipFile(archive) as packed:
        helper = packed.read("Lalia.app/Contents/Helpers/lalia-mac-start")
    shutil.copy(Path(__file__).with_name("macos-trial.swift"), root / "main.swift")
    run("swiftc", root / "main.swift", "app/macos/Runner/AppVersions.swift", "-o", root / "program")
    for app, number in [(place, "4"), (waiting, "5")]:
        contents = app / "Contents"
        for folder in ["MacOS", "Helpers", "Resources"]:
            (contents / folder).mkdir(parents=True)
        shutil.copy(root / "program", contents / "MacOS/Lalia")
        starter = contents / "Helpers/lalia-mac-start"
        starter.write_bytes(helper)
        starter.chmod(0o755)
        run("lipo", starter, "-verify_arch", "arm64", "x86_64")
        run("codesign", "--verify", "--strict", "--all-architectures", starter)
        (contents / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "org.lalia.update-trial", "CFBundleExecutable": "Lalia",
            "CFBundlePackageType": "APPL", "CFBundleVersion": number,
            "CFBundleShortVersionString": f"0.0.{number}-trial", "LSUIElement": True,
        }))
        (contents / "Resources/lalia-release-number").write_text(number + "\n")
        run("codesign", "--force", "--sign", "-", app)
    starter = place / "Contents/Helpers/lalia-mac-start"

    def continues(app):
        run(app / "Contents/MacOS/Lalia", "expect-updates-off")

    continues(waiting)  # A person opened the waiting copy by hand.
    starter.unlink()
    continues(place)
    starter.write_text("#!/bin/sh\nexit 1\n")
    starter.chmod(0o755)
    continues(place)
    starter.unlink()
    shutil.copy(waiting / "Contents/Helpers/lalia-mac-start", starter)
    versions.chmod(0)
    try:
        continues(place)
    finally:
        versions.chmod(0o700)
    print("Mac trial: startup continues after failed checks")

    def higher():
        return subprocess.check_output([starter, "check", place])

    assert higher() == b""
    (versions / "5.chosen").touch()
    for end, back in [("0", None), ("1", "5:1"), ("75", "5:75"), ("kill", "5:1"), ("opened", None)]:
        assert higher() == b"newer\n"
        (versions / "5.ended").write_text("0")
        (versions / "action").write_text(end)
        # The helper must also handle the race where its parent already ended.
        with subprocess.Popen(["/bin/cat"], stdin=subprocess.PIPE) as parent:
            with subprocess.Popen([starter, str(parent.pid), place]) as watcher:
                parent.communicate()
        assert watcher.returncode == 0 and parent.returncode == 0
        assert (versions / "seen-5").read_text() == "1:", end
        (versions / "seen-5").unlink()
        if back:
            assert (versions / "seen-4").read_text() == "0:" + back, end
            (versions / "seen-4").unlink()
        else:
            assert not (versions / "seen-4").exists(), end
        swapped = end == "opened"
        for path, n in [(place, 5 if swapped else 4), (waiting, 4 if swapped else 5)]:
            assert (path / "Contents/Resources/lalia-release-number").read_text().strip() == str(n)
            run("codesign", "--verify", "--strict", "--deep", path)
        print("Mac trial:", end, "passed")
    assert higher() == b""


if __name__ == "__main__":
    import sys
    if not __debug__ or sys.platform != "darwin" or os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("Only on the disposable Mac runner")
    versions = Path.home() / "Library/Application Support/lalia-versions"
    versions.mkdir(mode=0o700, parents=True, exist_ok=False)
    try:
        with tempfile.TemporaryDirectory() as folder:
            trial(Path(folder).resolve(), versions, Path(sys.argv[1]))
    finally:
        shutil.rmtree(versions)
