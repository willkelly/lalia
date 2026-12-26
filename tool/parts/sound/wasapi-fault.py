"""Run the synthetic WASAPI control, then one named fault in a separate copy.

On Windows x64 with MSVC, the Windows SDK and CMake, from the source root:

    python tool/parts/sound/wasapi-fault.py control
    python tool/parts/sound/wasapi-fault.py peek-hole
    python tool/parts/sound/wasapi-fault.py --help

No app, libraries to fetch, devices or additional draws. Each invocation
builds from source in fresh directories and leaves the checkout alone.
"""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
PART = Path("tool/parts/sound")
RUNNER = Path("app/windows/runner")
COMMON = Path("app/linux/runner")
PACKETS = RUNNER / "wasapi_packets.h"
EVENTS = RUNNER / "wasapi_events.h"
FILES = [
    PART / "CMakeLists.txt", RUNNER / "wasapi_check.cmake",
    RUNNER / "wasapi_test.cpp", RUNNER / "wasapi_sound.cpp",
    RUNNER / "wasapi_sound.h", PACKETS, EVENTS,
    COMMON / "sound.h", COMMON / "voice_devices.h", COMMON / "voice_delay.h",
]

# Change one site in the copy of the port. Keep the oracle and seed unchanged.
FAULTS = {
    "peek": (PACKETS, "if (held_) return S_OK;", "",
             "second GetBuffer before ReleaseBuffer"),
    "peek-hole": (PACKETS, "if (held_) return S_OK;",
                  "if (held_ && held_->sound) return S_OK;",
                  "second GetBuffer before ReleaseBuffer"),
    "close": (PACKETS, "~Packets() { discard(); }", "~Packets() = default;",
              "borrow survived close"),
    "flush": (PACKETS, "return held_ ? release() : S_OK;", "return S_OK;",
              "flush retained samples or time"),
    "gate": (PACKETS, "stamp < gate_", "stamp + 1 < gate_",
             "unproven first packet or stale packet escaped"),
    "silence": (PACKETS, "held_->sound = silence_.data();",
                "held_->sound = nullptr;", "wrong samples or silence treated as a hole"),
    "gap": (PACKETS, "if (began_ && (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY))\n"
            "      return S_OK;", "", "discontinuity played as sound"),
    "wake": (PACKETS, "!SetEvent(wake_)", "!wake_", "next packet stranded"),
    "age": (PACKETS, "stamp + UINT64{frames} * 10000000 / kRate", "stamp",
            "wrong age of packet end"),
    "frequency": (PACKETS, "static_cast<double>(frequency)", "kRate",
                  "wrong device frequency or stream latency"),
    "latency": (PACKETS, " + static_cast<double>(latency) / 10", "",
                "wrong device frequency or stream latency"),
    "role": (PACKETS, "kOrdinary = eConsole", "kOrdinary = eCommunications",
             "followed communications default"),
    "denial": (EVENTS, "status == devices::DeviceAccessStatus_DeniedByUser ||", "",
               "wrong microphone access"),
    "withdrawal": (EVENTS, "if (reason(result) == SoundStream::Why::kRefused) {\n        denied = true;",
                   "if (reason(result) == SoundStream::Why::kRefused) {\n        denied = false;",
                   "access error lost its reason"),
    "reason": (PACKETS, "error == E_ACCESSDENIED ||", "", "wrong failure reason"),
    "session": (EVENTS, "Event disconnected{true};",
                "inline static Event disconnected{true};",
                "old session loss reached the next opening"),
}


def run(folder, case):
    print(f"== wasapi_check: {case}", flush=True)
    for relative in FILES:
        (folder / relative).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / relative, folder / relative)
    if case != "control":
        relative, before, after, expected = FAULTS[case]
        path = folder / relative
        text = path.read_text(encoding="utf-8")
        if text.count(before) != 1:
            raise SystemExit(f"{case}: expected exactly one site in {relative}")
        path.write_text(text.replace(before, after), encoding="utf-8")

    subprocess.run(["cmake", "-S", PART, "-B", "build", "-A", "x64",
                    "-DWASAPI_ONLY=ON",
                    f"-DCMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE={(folder / 'bin').as_posix()}"],
                   cwd=folder, check=True)
    subprocess.run(["cmake", "--build", "build", "--config", "Release",
                    "--target", "wasapi_check"], cwd=folder, check=True)
    exe = folder / "bin/wasapi_check.exe"
    print(f"{case}: SHA256 {hashlib.sha256(exe.read_bytes()).hexdigest()}", flush=True)
    result = subprocess.run([exe], cwd=folder, capture_output=True, text=True)
    print(result.stdout, end="")
    print(result.stderr, end="")
    if case == "control":
        result.check_returncode()
        if result.stdout.strip() != "WASAPI: 12000 synthetic packet turns, errors, clocks and events":
            raise SystemExit("control did not report the expected checks")
    elif result.returncode != 1 or not re.fullmatch(
            rf"WASAPI: {re.escape(expected)} \(turn [0-9]+\)", result.stderr.strip()):
        raise SystemExit(f"{case}: expected exit 1 and {expected!r}, got exit {result.returncode}")
    else:
        print(f"Caught {case} for the expected reason")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("case", choices=["control", *FAULTS])
    case = parser.parse_args().case
    with tempfile.TemporaryDirectory(prefix="wasapi-") as temporary:
        root = Path(temporary).resolve()
        run(root / "control", "control")
        if case != "control":
            run(root / case, case)
