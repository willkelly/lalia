"""Stage and check the linked-source preview. This does not create a release."""

import argparse
import gzip
import hashlib
from html import escape
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tarfile
import tempfile

import yaml


tool = Path(__file__).resolve().parent
fixed = runpy.run_path(tool / "linux-fixed.py")
materials = runpy.run_path(tool / "linux-materials.py")
distribution = runpy.run_path(tool / "linux-distribution.py")
require = materials["require"]
read = fixed["read"]


def page(revision, project, upstream, engine, registry, guix):
    """Render each checkout separately, even when two paths share a repository."""
    lines = [
        '<!doctype html><html lang="en"><meta charset="utf-8">',
        '<meta name="viewport" content="width=device-width,initial-scale=1">',
        '<title>Lalia source + library links</title>',
        '<style>body{font:1rem/1.5 system-ui;max-width:76rem;margin:auto;padding:1rem}'
        'summary{cursor:pointer}li{margin:.6rem 0}code,a{overflow-wrap:anywhere}</style>',
        '<h1>Lalia source + library links</h1>',
        f'<p>Revision <code>{escape(revision)}</code></p>',
        f'<p><a href="lalia.tar.gz">Lalia source</a> · SHA-256 <code>{project}</code></p>',
        '<p>Unpack the source companion and see materials/BUILD.md for reconstruction '
        'and materials/notices/THIRD-PARTY.txt for credits. '
        'The inputs include build tools and sources for other targets. '
        'Hashes cover the downloaded files. For Git, fetch the exact commit '
        'and compare its tree before adding nested checkouts.</p>',
    ]
    for title, entries in (("SDK, channel and assets", upstream), ("Flutter dependencies", engine),
                           ("Cargo, pub and npm", registry), ("Guix source inputs", guix)):
        lines.append(f"<details><summary>{title} ({len(entries)})</summary><ul>")
        for name, item in sorted(entries.items()):
            url = item["url"]
            fixed["https"](url)
            label = item.get("package", name.removeprefix("/gnu/store/"))
            if "commit" in item:
                identity = "Git commit " + item["commit"]
            elif "sha512" in item:
                identity = "SHA-512 " + item["sha512"]
            else:
                identity = "SHA-256 " + item["sha256"]
            if "tree" in item:
                identity += " · tree " + item["tree"]
            if "format" in item:
                identity += " · " + item["format"]
            lines.append(f'<li><a href="{escape(url)}">{escape(label)}</a><br>'
                         f'<code>{escape(identity)}</code>')
            if name in fixed["notices"]["PUB"]:
                lines.append(f'<p>{escape(fixed["notices"]["PUB"][name].credit)}</p>')
            lines.append("</li>")
        lines.append("</ul></details>")
    return ("\n".join(lines) + "\n</html>\n").encode()


def check_tools(root, sdk=None):
    """Bind the generated lock to the SDK's direct pins and all reviewed hashes."""
    data = (root / "flutter/tools.lock").read_bytes()
    pin = (tool / "flutter-tools.sha256").read_text()
    require(pin == f"{hashlib.sha256(data).hexdigest()}  flutter/tools.lock\n",
            "Flutter tool lock differs from the reviewed sources")
    if sdk is None:
        return
    manifest = "packages/flutter_tools/pubspec.yaml"
    original = subprocess.check_output(["git", "-C", sdk, "show", f"{materials['FRAMEWORK']}:{manifest}"])
    require(original == (sdk / manifest).read_bytes()
            and data == (sdk / "packages/flutter_tools/pubspec.lock").read_bytes(),
            "Flutter tool inputs differ from the SDK")
    spec = yaml.safe_load(original)
    packages = yaml.safe_load(data)["packages"]
    direct = {name: p["version"] for name, p in packages.items() if p["dependency"] != "transitive"}
    require(direct == spec["dependencies"] | spec["dev_dependencies"], "Wrong Flutter tool versions")


def render(root, guix_command="guix"):
    revision = (root / "notices/lalia-build.txt").read_text().splitlines()[0].removeprefix("revision ")
    with (root / "lalia.tar.gz").open("rb") as source:
        project = distribution["check_snapshot"](source, revision).hexdigest()
    require((root / "upstream.json").read_bytes() == (tool / "linux-upstream.json").read_bytes(),
            "Upstream source table differs from checkout")
    engine = materials["check_flutter_index"]((root / "flutter/deps.json").read_bytes())
    expected = fixed["sources"](root / "guix.json", root / "recipes", guix_command)
    guix = read(root / "guix-links.json")
    fixed["check_links"](expected, guix)
    worker = read(root / "notices/worker/SOURCE.json")
    npm = runpy.run_path(tool / "linux-worker.py")["npm_registry"](worker, revision)
    cargo = read(root / "notices/cargo-linux.json")
    tools = (root / "flutter/tools.lock").read_bytes()
    registry = materials["registry_links"](set(cargo["archives"]), npm, tools=tools)
    require((root / "registry-links.json").read_bytes() == registry, "Wrong registry links")
    records = {str(p.relative_to(root / "cargo/index")): p.read_bytes()
               for p in distribution["files"](root / "cargo/index")}
    distribution["check_index"](materials, cargo, records)
    return page(revision, project, read(root / "upstream.json"), engine, json.loads(registry), guix)


def recipes(plan):
    """Return the file set the builder can reproduce without fixed downloads."""
    for source in map(Path, plan["input"]):
        require(source.parent == materials["STORE"], "Unexpected Guix recipe path")
        for file in distribution["files"](source):
            fixed["notices"]["check_public"](file)
            require(not file.stat().st_mode & 0o111, "Executable in Guix recipe inputs")
            yield file.relative_to(materials["STORE"]), file


def stage(out, reviewed, plan, sdk, checkout, commit):
    """Copy only local recipe inputs. Fixed downloads stay at their reviewed URLs."""
    check_tools(out, sdk)
    upstream = read(tool / "linux-upstream.json")
    for name, repo, rev in (("Guix channel", checkout, commit),
                            ("Flutter framework and engine", sdk, materials["FRAMEWORK"])):
        row = upstream[name]
        require(rev in row["url"] and materials["run"]("git", "-C", repo, "rev-parse", rev + "^{tree}")
                == row["tree"], f"Wrong {name} revision")
    shutil.copyfile(tool / "linux-upstream.json", out / "upstream.json")
    materials["save"](out / "guix.json", plan)
    shutil.copyfile(reviewed / "guix-links.json", out / "guix-links.json")
    materials["write"](out / "flutter/deps.json", (reviewed / "flutter/deps.json").read_bytes())
    for name, file in recipes(plan):
        materials["write"](out / "recipes" / name, file.read_bytes())
    materials["write"](out / "library-links.html", render(out))


def check_inventory(root, reviewed=None):
    """Only the notices have variable contents that need an external review."""
    fixed_files = {"BUILD.md", "PATENTS", "flutter/deps.json", "flutter/sdk.patch", "flutter/tools.lock",
                   "guix.json", "guix-links.json", "lalia.tar.gz", "library-links.html",
                   "registry-links.json", "SHA256SUMS", "upstream.json"}
    files = {}
    for path in distribution["files"](root):
        name = path.relative_to(root).as_posix()
        require(path.name != "store.tar" and
                (name in fixed_files or name.startswith(("notices/", "cargo/index/", "recipes/"))),
                "Unexpected file in linked preview")
        files[name] = materials["sha256"](path)
    require(fixed_files <= files.keys(), "Incomplete linked preview")
    # linux-fixed.scm derives these inputs from the root recipes and checks
    # directory hashes. The kit, unlike the builder's store, must be exact.
    inputs = read(root / "guix.json")["input"]
    copies = {str(materials["STORE"] / path.name) for path in (root / "recipes").iterdir()}
    require(sorted(copies) == sorted(inputs), "Guix recipe set differs from plan")
    sums = {name: f"{digest}  {name}\n" for name, digest in files.items() if name != "SHA256SUMS"}
    require((root / "SHA256SUMS").read_bytes() == "".join(sums.values()).encode(), "Preview inventory differs")
    if reviewed is not None:
        notices = "".join(line for name, line in sums.items() if name == "PATENTS" or name.startswith("notices/"))
        require((reviewed / "notices.sha256").read_bytes() == notices.encode(), "Preview differs from reviewed notices")
    require((root / "BUILD.md").read_bytes() == (tool.parent / "doc/linux-materials.md").read_bytes(),
            "Preview build instructions differ from checkout")
    return files


def check(root, pack, sdk, revision, reviewed):
    files = check_inventory(root, reviewed)
    require((root / "guix-links.json").read_bytes() == (reviewed / "guix-links.json").read_bytes(),
            "Guix links differ from reviewed table")
    controls = {name: (root / "notices" / name).read_bytes() for name in distribution["CONTROLS"]}
    registry = read(root / "registry-links.json")
    dav1d, supplements, _ = distribution["check_notices"](controls, revision, registry, pack)
    cargo = read(root / "notices/cargo-linux.json")
    distribution["check_pinned_notices"](files, registry, dav1d, supplements)
    require(shutil.which("rustc"), "Use the build's Guix shell with rustc")
    compiler = Path(shutil.which("rustc")).resolve()
    materials["flutter_pins"](sdk)
    check_tools(root, sdk)
    items, _, _, stamp = materials["packed"](pack, sdk, revision, compiler)
    require((root / "notices/lalia-build.txt").read_bytes() == stamp, "Preview differs from checked build")
    require((root / "flutter/sdk.patch").read_bytes() == materials["sdk_patch"](sdk), "Wrong Flutter patch")
    patents = (tool / "notice-supplements/dav1d.sha256").read_text().split()[0]
    require(materials["sha256"](root / "PATENTS") == patents, "Wrong source-root PATENTS")
    index = controls["THIRD-PARTY.txt"].decode()
    plan = read(root / "guix.json")
    roots = items | materials["font_roots"]() | {compiler.parents[1]}
    require(distribution["check_roots"](plan, index) == set(map(str, roots)), "Wrong Guix roots")
    materials["guix_commit"]()
    require(plan == materials["guix_plan"](roots | {pack}), "Guix plan differs from builder")
    expected = {name: materials["sha256"](file) for name, file in recipes(plan)}
    require(expected == {Path(p).relative_to("recipes"): h for p, h in files.items() if p.startswith("recipes/")},
            "Guix recipe files differ from builder")
    require(cargo["archives"] == sorted(materials["cargo_graphs"](os.environ)[1]), "Wrong Linux crates")
    require((root / "library-links.html").read_bytes() == render(root), "Source page differs from inputs")
    return files


def archive(root, files, output):
    """Reopen the compressed bytes and compare to the builder's verified file set."""
    require(output.name.endswith("-preview.tar.gz") and not output.exists() and not output.is_symlink()
            and not output.resolve().is_relative_to(root.resolve())
            and not output.resolve().is_relative_to(tool.parent), "Use a new external *-preview.tar.gz")
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        draft = Path(tmp) / output.name
        distribution["write_archive"](draft, root, [root / name for name in files])
        with gzip.open(draft) as stream, tarfile.open(fileobj=stream, mode="r:") as tar:
            for name, digest in files.items():
                member = tar.next()
                require(member and member.isfile() and member.name == f"materials/{name}"
                        and hashlib.file_digest(tar.extractfile(member), "sha256").hexdigest() == digest,
                        f"Missing or changed preview member: {name}")
            require(tar.next() is None, "Additional preview members")
            distribution["check_trailer"](stream)
        output.hardlink_to(draft)


def rehearse(root, files, pack, output):
    """Put local copies of the four downloads beside a private test page."""
    require(not output.resolve().is_relative_to(root.resolve())
            and not output.resolve().is_relative_to(tool.parent), "Use an external rehearsal directory")
    # The original pack digest and revision are already in the checked notices.
    # Don't put the builder's filenames or paths on the page.
    name = "notices/THIRD-PARTY.txt"
    notice = (root / name).read_bytes()
    require(hashlib.sha256(notice).hexdigest() == files[name], "Changed preview credits")
    heading, checksum = notice.decode().splitlines()[:2]
    revision = heading.removeprefix("Lalia Linux ")
    downloads = {
        "pack.tar.gz": ("Original diagnostic pack", checksum.split()[0]),
        "linux-preview.tar.gz": ("Source companion preview", None),
        "lalia.tar.gz": ("Lalia source", files["lalia.tar.gz"]),
        "library-links.html": ("Library links", files["library-links.html"]),
    }
    output.mkdir(mode=0o700)
    try:
        lines = ['<!doctype html><html lang="en"><meta charset="utf-8">',
                 '<title>Lalia Linux · private rehearsal</title>',
                 '<h1>Private rehearsal only</h1>',
                 '<p>The original Guix pack is for diagnostics. It lacks the release notices '
                 'and source checksum. Do not distribute these files.</p>',
                 f'<p>Revision <code>{escape(revision)}</code></p>',
                 '<h2>Lalia source + library links</h2><ul>']
        for name, (label, expected) in downloads.items():
            path = output / name
            if expected is None:
                archive(root, files, path)
            else:
                shutil.copyfile(pack if name == "pack.tar.gz" else root / name, path)
            digest = materials["sha256"](path)
            require(expected is None or digest == expected, f"Changed rehearsal file: {name}")
            lines.append(f'<li><a href="{name}">{label}</a> · SHA-256 <code>{digest}</code></li>')
        (output / "index.html").write_text("\n".join(lines) + "\n</ul></html>\n")
    except BaseException:
        shutil.rmtree(output)
        raise


def check_live(root, sdk):
    """Use recipient downloads for every group on the verified source page."""
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        upstream = work / "upstream"
        runpy.run_path(tool / "linux-upstream.py")["restore"](root, upstream)
        deps = (upstream / "flutter/DEPS").read_text()
        index = materials["check_flutter_index"]((root / "flutter/deps.json").read_bytes())
        runpy.run_path(tool / "linux-flutter.py")["restore"](deps, index, work, work / "engine")
    materials["check_registry_sources"](root, materials["cargo_graphs"](os.environ)[0], linked_sdk=sdk)
    fixed["restore"](root / "guix.json", root / "recipes", root / "guix-links.json")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pack", type=Path, help="original Guix pack")
    parser.add_argument("sdk", type=Path, help="Flutter SDK checkout used for the build")
    parser.add_argument("materials", type=Path, help="linked preview from linux-materials.py")
    parser.add_argument("reviewed", type=Path, help="original reviewed tables outside the preview")
    output = parser.add_mutually_exclusive_group()
    output.add_argument("--archive", type=Path, help="write a checked *-preview.tar.gz outside the checkout")
    output.add_argument("--rehearsal", type=Path, help="exercise local downloads in a new private directory")
    parser.add_argument("--live", action="store_true", help="restore and check every linked source")
    args = parser.parse_args()
    root = args.materials
    files = check(root, args.pack.resolve(), args.sdk, distribution["revision"](), args.reviewed)
    if args.live:
        check_live(root, args.sdk)
    if args.archive:
        archive(root, files, args.archive)
    if args.rehearsal:
        rehearse(root, files, args.pack, args.rehearsal)


if __name__ == "__main__":
    main()
