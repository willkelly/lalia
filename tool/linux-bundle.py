"""Check the same release evidence, notices and fonts in a Guix tar or its extracted app."""

import gzip
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys

import yaml


ROOT = Path(__file__).resolve().parents[1]
ASSETS = "bin/data/flutter_assets/"
ICON = "fonts/MaterialIcons-Regular.otf"
FLUTTER = yaml.safe_load((ROOT / "app/pubspec.yaml").read_bytes())["flutter"]
FAMILIES = FLUTTER["fonts"]
MANIFEST = [
    {"family": "MaterialIcons", "fonts": [{"asset": ICON}]},
    *FAMILIES,
]
TEXTS = {"bin/data/LICENSE": ROOT / "LICENSE", "bin/data/SOURCE.txt": ROOT / "tool/SOURCE.txt"}
LICENSES = {f"fonts/{p.name}": p for p in (ROOT / "app/fonts").glob("*-LICENSE.txt")}
declared = {name for name in FLUTTER.get("assets", []) if name.endswith("-LICENSE.txt")}
if not LICENSES or LICENSES.keys() != declared:
    sys.exit(f"Expected pubspec to declare all checked-in font notices: {sorted(LICENSES.keys() ^ declared)}")
NOTICE_NAMES = {"DejaVu Sans": "DejaVu", "DejaVu Sans Mono": "DejaVu", "Noto Color Emoji": "NotoColorEmoji"}
for family in MANIFEST:
    name = family["family"]
    notice = f"fonts/{NOTICE_NAMES.get(name, name)}-LICENSE.txt"
    if notice not in declared:
        sys.exit(f"Missing font notice for {name}: {notice}")
for name, source in LICENSES.items():
    if not source.is_file() or source.is_symlink() or not source.read_bytes().strip():
        sys.exit(f"Invalid font notice: {name}")
    TEXTS[ASSETS + name] = source
FONTS = {}
for family in FAMILIES:
    for face in family["fonts"]:
        name = face["asset"]
        source = ROOT / "app" / name
        if not re.fullmatch(r"fonts/[^/]+\.ttf", name) or not source.is_file() or source.is_symlink():
            sys.exit(f"Invalid pubspec font source: {name}")
        FONTS[ASSETS + name] = source
if not FONTS or set(FONTS.values()) != set((ROOT / "app/fonts").glob("*.ttf")):
    sys.exit("Expected pubspec to declare all checked-in text fonts")
FILES = {*TEXTS, *FONTS, ASSETS + "NOTICES.Z", ASSETS + "FontManifest.json", ASSETS + ICON}


def check_font_path(name):
    if name.startswith(ASSETS + "fonts/") and name.endswith("-LICENSE.txt") and name not in TEXTS:
        sys.exit(f"Unexpected bundled font notice: {name}")
    if name.startswith(ASSETS) and name not in FILES and Path(name).suffix.lower() in {
            ".otf", ".ttf", ".ttc", ".otc", ".woff", ".woff2"}:
        sys.exit(f"Unexpected bundled font: {name}")


def check(data, sdk=None):
    for name, source in TEXTS.items():
        if data[name] != source.read_bytes():
            sys.exit(f"Wrong bundled notice: {name}")
    for name, source in FONTS.items():
        if data[name] != source.read_bytes():
            sys.exit(f"Wrong bundled font: {name}")

    manifest = json.loads(data[ASSETS + "FontManifest.json"])
    if manifest != MANIFEST:
        sys.exit("Unexpected font family or asset in FontManifest.json")
    icons = data[ASSETS + ICON]
    pin = (ROOT / "app/fonts/MaterialIcons.sha256").read_text()
    if pin != f"{hashlib.sha256(icons).hexdigest()}  {Path(ICON).name}\n":
        sys.exit("Wrong Material Icons font: expected the unmodified Flutter 3.41.4 OTF")
    if sdk is not None and icons != (sdk / "bin/cache/artifacts/material_fonts" / Path(ICON).name).read_bytes():
        sys.exit("Material Icons font differs from the build SDK")

    # Flutter's LicenseCollector groups package names by identical license
    # text. A substring match could accept another package ending in 'lalia'.
    notices = gzip.decompress(data[ASSETS + "NOTICES.Z"])
    licenses = []
    for entry in notices.split(b"\n" + b"-" * 80 + b"\n"):
        packages, _, text = entry.partition(b"\n\n")
        if b"lalia" in packages.split(b"\n"):
            licenses.append(text)
    if licenses != [data["bin/data/LICENSE"]]:
        sys.exit("Missing or wrong lalia license in Flutter notices")
    return notices


if __name__ == "__main__":
    apps = list(Path(sys.argv[1]).resolve().glob("gnu/store/*-lalia"))
    if len(apps) != 1:
        sys.exit(f"Expected exactly one gnu/store/*-lalia path, found {len(apps)}")
    app = apps[0]
    files = {}
    for path in (app / ASSETS).rglob("*"):
        check_font_path(str(path.relative_to(app)))
    for name in FILES | {"bin/data/lalia-build.txt"}:
        path = app / name
        if path.resolve() != path or not path.is_file():
            sys.exit(f"Missing or linked bundle member: {name}")
        files[name] = path.read_bytes()
    revision = subprocess.check_output(["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT, text=True).strip()
    stamp = runpy.run_path(ROOT / "tool/linux-stamp.py")
    hashes = stamp["installed_hashes"](app / "bin")
    stamp["check_compiler"](stamp["checked_build"](files["bin/data/lalia-build.txt"], revision, hashes))
    check(files)
