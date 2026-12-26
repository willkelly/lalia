"""The two ways to the libraries for voice, Guix and voice-libs.sh, take the same versions.

Run it in the shell for the Linux app, manifest.scm with desktop.scm.
"""
from pathlib import Path
import re
import subprocess
import unittest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = (ROOT / "tool/voice-libs.sh").read_text()
FLOWS = [(ROOT / ".github/workflows" / name).read_text() for name in ("native.yml", "voice.yml", "part.yml")]


class Same(unittest.TestCase):
    def test_libraries(self):
        # Not Abseil: Guix has a newer one, and it is only a helper of the echo canceller.
        names = {"opus": "opus", "webrtc-audio-processing": "webrtc-audio-processing-2"}
        if "voice-rnnoise" in (ROOT / "tool/linux-runtime.scm").read_text():
            names["rnnoise"] = "rnnoise"
        for name, package in names.items():
            ours = set(re.findall(rf"/{name}-([0-9.]+)\.tar", SCRIPT))
            shell = subprocess.check_output(["pkg-config", "--modversion", package], text=True).strip()
            self.assertEqual(ours, {shell}, name)

    def test_tools(self):
        rust, target = r'^  RUST: "(.+)"$', r'MACOSX_DEPLOYMENT_TARGET(?::-|: ")([0-9.]+)'
        rusts = [re.findall(rust, flow, re.M) for flow in FLOWS]
        self.assertEqual(rusts, [rusts[0]] * len(FLOWS))
        targets = [re.findall(target, text) for text in (*FLOWS, SCRIPT)]
        self.assertEqual(targets, [targets[0]] * len(targets))
        self.assertEqual(len(targets[0]), 1)


if __name__ == "__main__":
    unittest.main()
