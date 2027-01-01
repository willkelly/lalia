"""Run the starter from the finished zip, with two small Windows programs."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def trial(starter, folder):
    start = folder / "lalia.exe"
    shutil.copy(starter, start)
    versions = folder / "versions"
    for n in ("4", "5"):
        (versions / n).mkdir(parents=True)
        (versions / f"{n}.chosen").touch()
    # Use unproven copies: the starter has to watch both before it returns.
    app = versions / "4/lalia.exe"
    runtime = ["-C", "target-feature=+crt-static"] if sys.platform == "win32" else []
    subprocess.run(["rustc", "--edition=2024", *runtime,
                    Path(__file__).with_name("windows-test.rs"), "-o", app], check=True)
    shutil.copy(app, versions / "5/lalia.exe")
    for code, expected in [(0, "5 1 -"), (1, "5 1 -\n4 - 5:1"), (75, "5 1 -\n4 - 5:75")]:
        env = os.environ | {"LALIA_FAILED": "stale", "LALIA_OLDER": "1", "TRIAL": str(code)}
        subprocess.run([start, "a b", "東京"], cwd=folder, env=env, check=True)
        heard = folder / "heard"
        if heard.read_text().strip() != expected:
            raise ValueError(f"Unexpected startup sequence: {heard.read_text()}")
        print(f"Windows trial {code}: {expected}")
        heard.unlink()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(suffix=" Lalia 東京") as tmp:
        trial(Path(sys.argv[1]), Path(tmp))
