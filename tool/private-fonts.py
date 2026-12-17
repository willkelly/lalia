"""Stage a native Flutter source tree outside Git, or verify its built assets."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PINS = Path(__file__).with_suffix(".sha256")
DIRECTORY = "private-fonts"
# Positive features plus the contextual alternates we explicitly switch
# off. Triplicate has no liga; disabling it also protects fallback runs.
REQUIRED = {
    "Concourse": {"ss15", "case", "c2sc", "tnum", "calt"},
    "Triplicate": {"ss01", "ss02", "case", "calt"},
    "Heliotrope": {"onum", "tnum", "case", "sups", "subs", "frac"},
}


def tailed_l(font):
    if "GSUB" not in font:
        return False
    table = font["GSUB"].table
    glyph = font.getBestCmap().get(ord("l"))
    return any(
        subtable.mapping.get(glyph) == "l.lalt"
        for feature in table.FeatureList.FeatureRecord if feature.FeatureTag == "ss15"
        for index in feature.Feature.LookupListIndex
        for lookup in [table.LookupList.Lookup[index]] if lookup.LookupType == 1
        for subtable in lookup.SubTable
    )


def inspect_face(data):
    from fontTools.ttLib import TTFont

    with TTFont(io.BytesIO(data)) as font:
        names = font["name"]
        if font.flavor or "fvar" in font:
            raise ValueError("Expected a static desktop font")
        features = set()
        for table in ("GSUB", "GPOS"):
            if table in font and (records := font[table].table.FeatureList):
                features.update(r.FeatureTag for r in records.FeatureRecord)
        return {
            "name": names.getDebugName(6),
            "weight": font["OS/2"].usWeightClass,
            "style": "italic" if font["OS/2"].fsSelection & 1 else "normal",
            "features": sorted(features),
            "ss15_tailed_l": tailed_l(font),
        }


def inputs(root):
    files = {}
    families = {}
    for line in PINS.read_text().splitlines():
        digest, filename = line.split("  ", 1)
        data = (root / filename).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"Wrong SHA-256: {filename}")
        family = filename.split(" ", 1)[0]
        info = inspect_face(data)
        missing = REQUIRED[family].difference(info["features"])
        if missing:
            raise ValueError(f"Missing {', '.join(sorted(missing))}: {filename}")
        if family == "Concourse" and not info["ss15_tailed_l"]:
            raise ValueError(f"Missing ss15 substitution of l with l.lalt: {filename}")
        weight, style = info["weight"], info["style"]
        asset = f"{DIRECTORY}/{family}-{weight}-{style}.otf"
        if asset in files:
            raise ValueError(f"Duplicate face: {asset}")
        files[asset] = data
        families.setdefault(family, []).append(
            {"asset": asset, "weight": weight, "style": style})
    if sorted(f["weight"] for f in families["Concourse"]) != [400, 600, 700]:
        raise ValueError("Expected Concourse grades 4, 6 and 7")
    return [{"family": k, "fonts": v} for k, v in families.items()], files


def stage(destination, families=None, files=None):
    resolved = destination.resolve()
    # A linked worktree uses a gitfile. An empty ~/.git isn't a checkout.
    markers = (parent / ".git" for parent in resolved.parents)
    if resolved.is_relative_to(ROOT) or any(
        git.is_file() or (git / "HEAD").exists() for git in markers
    ):
        raise ValueError("Use a fresh private directory outside the checkout")
    # The Linux runner builds backend/voice with frozen Cargo. Its
    # inherited manifest needs the entire workspace, even for debug.
    archive = subprocess.check_output(
        ["git", "archive", "HEAD", "app", "backend", "Cargo.toml",
         "Cargo.lock", "LICENSE"], cwd=ROOT)
    destination.mkdir(mode=0o700)
    try:
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(destination, filter="data")
        app = destination / "app"
        shutil.rmtree(app / "web")
        if families is None:
            return
        import yaml

        pubspec = app / "pubspec.yaml"
        package = yaml.safe_load(pubspec.read_bytes())
        package["flutter"]["fonts"].extend(families)
        pubspec.write_text(yaml.safe_dump(package, sort_keys=False), encoding="utf-8")
        (app / DIRECTORY).mkdir()
        for name, data in files.items():
            (app / name).write_bytes(data)
    except BaseException:
        shutil.rmtree(destination)
        raise


def check_linux(flutter):
    """Exercise the actual staged runner without needing licensed faces."""
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "stage"
        stage(source)
        app = source / "app"
        env = dict(os.environ, PATH=f"{app}/tool/toolchain:{os.environ['PATH']}")
        env.pop("CARGO_BUILD_BUILD_DIR", None)
        sdk = [flutter, "--no-version-check", "--suppress-analytics"]
        for command in (
            [*sdk, "pub", "get", "--offline", "--enforce-lockfile"],
            [*sdk, "build", "linux", "--debug", "--no-pub", "--config-only"],
            ["cmake", "-G", "Ninja", "-S", "linux", "-B", "build/check"],
            ["cmake", "--build", "build/check", "--target", "voice_rust", "voice_apm"],
        ):
            subprocess.run(command, cwd=app, env=env, check=True)


def verify(assets, families, files):
    manifest = json.loads((assets / "FontManifest.json").read_bytes())
    for family in families:
        if [f for f in manifest if f["family"] == family["family"]] != [family]:
            raise ValueError(f"Wrong Flutter faces for {family['family']}")
    private = assets / DIRECTORY
    if private.is_symlink() or {
        path.relative_to(assets).as_posix() for path in private.iterdir()
    } != files.keys():
        raise ValueError("Unexpected private font contents")
    for name, data in files.items():
        if (assets / name).is_symlink() or (assets / name).read_bytes() != data:
            raise ValueError(f"Changed private asset: {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check-linux").add_argument("flutter", nargs="?", default="flutter")
    commands.add_parser("inspect").add_argument("faces", type=Path, nargs="+")
    for command in ("stage", "verify"):
        sub = commands.add_parser(command)
        sub.add_argument("input", type=Path)
        sub.add_argument("directory", type=Path)
    args = parser.parse_args()
    if args.command == "check-linux":
        check_linux(args.flutter)
    elif args.command == "inspect":
        for face in args.faces:
            data = face.read_bytes()
            digest = hashlib.sha256(data).hexdigest()
            print(json.dumps({**inspect_face(data), "sha256": digest}))
    else:
        run = stage if args.command == "stage" else verify
        run(args.directory, *inputs(args.input))


if __name__ == "__main__":
    main()
