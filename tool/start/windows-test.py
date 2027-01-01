"""Run the starter from the finished zip, with two small Windows programs."""
import os
from contextlib import contextmanager
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


@contextmanager
def held(path):
    """As long as the directory is open without FILE_SHARE_DELETE it cannot move."""
    import ctypes as c
    from ctypes import wintypes as w
    kernel = c.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.restype = w.HANDLE
    create.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID, w.DWORD, w.DWORD, w.HANDLE]
    handle = create(str(path), 0x80000000, 3, None, 3, 0x02000000, None)
    if handle == w.HANDLE(-1).value:
        raise c.WinError(c.get_last_error())
    try:
        yield
    finally:
        if not kernel.CloseHandle(w.HANDLE(handle)):
            raise c.WinError(c.get_last_error())


def trial(starter, folder):
    start = folder / "lalia.exe"
    shutil.copy(starter, start)
    versions = folder / "versions"
    app = folder / "app"
    probe = folder / "probe.exe"
    runtime = ["-C", "target-feature=+crt-static"] if sys.platform == "win32" else []
    subprocess.run(["rustc", "--edition=2024", *runtime,
                    Path(__file__).with_name("windows-test.rs"), "-o", probe], check=True)

    def unpack(n):
        (versions / n).mkdir(parents=True)
        (versions / f"{n}.chosen").touch()
        (versions / n / "lalia-release-number").write_bytes(f"{n}\n".encode())
        shutil.copy(probe, versions / n / "lalia.exe")

    # Keep both copies unproven so the starter watches each through exit.
    def run(code, expected, alternate=None):
        env = os.environ | {"LALIA_FAILED": "stale", "LALIA_OLDER": "1", "TRIAL": str(code)}
        subprocess.run([start, "a b", "東京"], cwd=folder, env=env, check=True)
        heard = folder / "heard"
        if not expected:
            if heard.exists():
                raise ValueError("The second click started a window during a switch")
            return
        actual = heard.read_text().strip()
        if actual not in (expected, alternate):
            raise ValueError(f"Unexpected startup sequence: {actual}")
        print(f"Windows trial {code}: {actual}")
        heard.unlink()

    unpack("4")
    if sys.platform == "win32":
        import msvcrt
        with (versions / "start.lock").open("wb") as lock:
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            run(0, "")
        with held(versions / "4"):
            run(0, "4/4 - -")
    run(0, "app/4 - -")
    unpack("5")
    if sys.platform == "win32":
        with held(app):
            run(0, "app/4 - -")
        with held(versions / "5"):
            run(0, "app/4 - -")
    # Stop after the first rename. All marks are outside the moved folders.
    app.rename(versions / "4")
    run(0, "app/5 1 -")
    if sys.platform == "win32":
        with held(app):
            run(1, "app/5 1 -\n4/4 - 5:1")
    for code in [1, 75]:
        # Windows can still hold 5 just after it exits. In either case
        # the very next idle start after putting 5 aside must restore 4.
        run(code, f"app/5 1 -\napp/4 - 5:{code}", f"app/5 1 -\n4/4 - 5:{code}")
    (versions / "5.chosen").rename(versions / "5.failed")
    run(0, "app/4 - -")
    (app / "lalia.exe").unlink()
    unpack("4")
    run(0, "app/4 - -")
    if not (versions / "app.parked").is_dir():
        raise ValueError("The damaged copy was not set aside")
    shutil.rmtree(versions / "app.parked")
    unpack("4")
    (app / "old").touch()
    run(0, "app/4 - -")
    if not (versions / "app.parked/old").is_file():
        raise ValueError("Reinstalling the same number did not replace the old files")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(suffix=" Lalia 東京") as tmp:
        trial(Path(sys.argv[1]), Path(tmp))
