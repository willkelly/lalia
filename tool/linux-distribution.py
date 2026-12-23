#!/usr/bin/env python3
"""Make or check a Linux release pair. See doc/linux-distribution.md."""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
CONTROLS = ("LICENSE", "SOURCE.txt", "THIRD-PARTY.txt", "REVIEW.json", "worker/SOURCE.json",
            "cargo-linux.json")


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def revision():
    require(Path.cwd() == ROOT and not subprocess.check_output(
        ["git", "status", "--porcelain", "--untracked-files=normal"]), "Use a clean release checkout")
    return subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()


def checksum(path):
    with path.open("rb") as file:
        return f"{hashlib.file_digest(file, 'sha256').hexdigest()}  {path.name}\n"


def files(path):
    require(not path.is_symlink(), f"Unexpected symlink: {path}")
    if path.is_dir():
        children = sorted(path.iterdir())
        require(children, f"Empty directory: {path}")
        for child in children:
            yield from files(child)
    else:
        require(path.is_file() and not re.search(r"[\r\n\\]", str(path)), f"Invalid file: {path}")
        yield path


def check_registry(linux, archives, records):
    """Compare the final archives and the entire local index with the checkout."""
    materials = runpy.run_path(ROOT / "tool/linux-materials.py")
    expected = {"cargo": {}, "pub": {}}
    for kind, file, digest, _ in materials["registry"](set(linux["archives"])):
        expected[kind][file] = digest
    expected["cargo"].update({f"index/{path}": digest for path, digest in linux["index"].items()})
    require(archives["cargo"] == expected["cargo"], "Cargo sources differ from the locked Linux registry")
    require(archives["pub"] == expected["pub"], "pub sources differ from pubspec.lock")
    check_index(materials, linux, records)


def check_index(materials, linux, records):
    # Non-Linux versions do not need archives, but Cargo still resolves
    # them. A hash of an incomplete index in cargo-linux.json is not enough.
    require({name: hashlib.sha256(data).hexdigest() for name, data in records.items()} == linux["index"],
            "Cargo index differs from collected registry")
    locked = {}
    for package in tomllib.loads(Path("Cargo.lock").read_text())["package"]:
        if "source" in package:
            path = str(materials["index_path"](package["name"]))
            locked.setdefault(path, []).append((package["name"], package["version"], package["checksum"]))
    require(records.keys() == locked.keys(), "Cargo index differs from Cargo.lock")
    for path, entries in locked.items():
        rows = [json.loads(line) for line in records[path].splitlines()]
        require([(row["name"], row["vers"], row["cksum"]) for row in rows] == entries,
                f"Cargo index differs from Cargo.lock: {path}")


def check_notices(data, commit, sources, pack=None):
    require(data.keys() == set(CONTROLS), "Incomplete notices")
    require(data["LICENSE"] == Path("LICENSE").read_bytes(), "Wrong license")
    require(data["SOURCE.txt"] == Path("tool/SOURCE.txt").read_bytes(), "Wrong source notice")
    index = io.BytesIO(data["THIRD-PARTY.txt"])
    require(index.readline() == f"Lalia Linux {commit}\n".encode(), "Wrong materials revision")
    if pack is not None:
        require(index.readline() == checksum(pack).encode(), "Wrong Guix pack")
    worker = json.loads(data["worker/SOURCE.json"])
    inputs = runpy.run_path(ROOT / "tool/linux-worker.py")["npm_registry"](worker, commit)
    require({name for name in sources if name.startswith("npm/")} == {f"npm/{d}.tgz" for d in inputs},
            "npm sources differ from Worker inputs")
    linux = json.loads(data["cargo-linux.json"])
    catalog = index.read().decode()
    listed = re.findall(r"^cargo/([^/ ]+\.crate)  ", catalog, re.M)
    require(sorted(listed) == linux["archives"] and
            f"{hashlib.sha256(data['cargo-linux.json']).hexdigest()}  cargo-linux.json" in catalog.splitlines(),
            "Linux registry differs from third-party notices")
    require(linux["index"] and linux["archives"] and len(listed) == len(set(listed)),
            "Invalid Linux Cargo inventory")
    reviews = json.loads(data["REVIEW.json"])
    require(isinstance(reviews, dict) and {"flutter", "fonts", "guix/relocation", "worker"} <= reviews.keys(),
            "Missing license reviews")
    for name, entry in reviews.items():
        require(isinstance(entry, dict) and isinstance(entry.get("resolution"), str)
                and entry["resolution"].strip() and entry.get("issue")
                and isinstance(entry.get("inputs"), str) and re.fullmatch("[0-9a-f]{64}", entry["inputs"]),
                f"Unresolved review: {name}")
    dav1d = [key for key in reviews if re.fullmatch(r"guix/[a-z0-9]{32}-dav1d-1\.5\.3", key)]
    require(len(dav1d) == 1, "Expected a single dav1d license review")
    pins = runpy.run_path(ROOT / "tool/linux-notices.py")
    for key in pins["PUB"].keys() | pins["ADAPTATIONS"].keys():
        require(key not in sources or key in reviews, f"Missing attribution review: {key}")
    require(pins["CREDITS"] in catalog, "Missing Linux credits")
    pins["check_outputs"](re.findall(r"^guix/([^ /]+)  ", catalog, re.M))
    return dav1d[0], pins["supplements"](
        [key for key in reviews if re.fullmatch("guix/[^/]+", key)]), inputs


def check_inventory(sizes):
    for name in ("SHA256SUMS", "BUILD.md", "PATENTS", "lalia.tar.gz", "registry-links.json",
                 "guix.json", "guix.tar.gz", "store.tar",
                 "notices/lalia-build.txt",
                 "flutter/flutter.tar.gz", "flutter/deps.json", "notices/flutter/NOTICES",
                 "notices/flutter/version.json", "notices/fonts/README.md", "notices/guix/relocation/COPYING",
                 "notices/worker/SOURCE.json", "notices/worker/THIRD-PARTY.txt"):
        require(sizes.get(name), f"Missing or empty: {name}")
    require("flutter/sdk.patch" in sizes, "Missing Flutter patch")
    for directory, suffix in (("cargo", ".crate"), ("pub", ".tar.gz")):
        require(any(size and name.startswith(directory + "/") and name.endswith(suffix)
                    for name, size in sizes.items()), f"Missing {directory} sources")


class HashReader:
    """Hash nested archives including read-ahead without replaying the outer gzip."""

    def __init__(self, file):
        self.file = file
        self.digest = hashlib.sha256()

    def read(self, size):
        data = self.file.read(size)
        self.digest.update(data)
        return data


def launcher_digest():
    return hashlib.sha256((ROOT / "tool/linux-trust.h").read_bytes()).hexdigest()


def check_store(file, expected, injected, plan):
    require(plan and plan.get("input") and plan.get("fixed") and plan.get("root"),
            "Missing Guix source inventory before store.tar")
    inputs = set(plan["input"])
    require(plan["fixed"].keys() <= inputs and set(plan["root"].values()) <= inputs,
            "Guix derivations missing from source inventory")
    paths = inputs | set(plan["fixed"].values())
    require(all(re.fullmatch(r"/gnu/store/[a-z0-9]{32}-[^/]+", path) for path in paths),
            "Invalid Guix source inventory")
    roots = {Path(path).name for path in paths} | {"PATENTS"}
    extensions = [Path(path).name for path in inputs if path.endswith("-linux-trust.h")]
    require(len(extensions) == 1, "Missing or ambiguous Lalia relocation extension")
    expected[extensions[0]] = ("Lalia relocation input", launcher_digest())
    seen = set()
    reader = HashReader(file)
    pending = set(expected)
    with tarfile.open(fileobj=reader, mode="r|") as tar:
        while entry := tar.next():
            # Python 3.12 caches even streamed headers. This tar contains
            # the entire Guix source closure; never retain its member list.
            tar.members.clear()
            path = Path(entry.name)
            name = str(path)
            require(name != injected, "Do not add PATENTS inside the fixed dav1d checkout")
            require(path.parts and path.parts[0] in roots and ".." not in path.parts,
                    f"Unexpected Guix source in store.tar: {name}")
            if name in expected:
                label, digest = expected[name]
                require(name in pending and entry.isfile()
                        and hashlib.file_digest(tar.extractfile(entry), "sha256").hexdigest() == digest,
                        f"Invalid {label} in store.tar: {name}")
                pending.remove(name)
            if len(path.parts) == 1:
                require(name not in seen and (entry.isfile() or entry.isdir()),
                        f"Duplicate or invalid Guix source: {name}")
                seen.add(name)
    for name, (label, _) in expected.items():
        require(name not in pending, f"Missing {label} in store.tar: {name}")
    require(seen == roots, f"Missing Guix sources in store.tar: {sorted(roots - seen)}")
    return reader.digest


def check_snapshot(file, commit):
    # A Git archive of a path subset carries the same commit comment.
    # Require every tracked file, including its contents and executable bit.
    tree = subprocess.check_output(["git", "ls-tree", "-r", "-z", commit])
    expected = {}
    for line in tree.decode().split("\0")[:-1]:
        meta, name = line.split("\t", 1)
        mode, kind, digest = meta.split()
        require(kind == "blob" and mode in ("100644", "100755"), f"Unsupported source entry: {name}")
        expected[name] = (mode == "100755", digest)
    reader = HashReader(file)
    with gzip.GzipFile(fileobj=reader, mode="rb") as source, tarfile.open(fileobj=source, mode="r|") as tar:
        require(tar.pax_headers.get("comment") == commit, "Wrong Lalia source revision")
        for member in tar:
            if member.isdir():
                continue
            require(member.isfile() and member.name in expected, f"Unexpected Lalia source: {member.name}")
            executable, digest = expected.pop(member.name)
            blob = hashlib.new("sha1" if len(digest) == 40 else "sha256")
            blob.update(f"blob {member.size}\0".encode())
            require(bool(member.mode & 0o111) == executable and
                    hashlib.file_digest(tar.extractfile(member), lambda: blob).hexdigest() == digest,
                    f"Wrong Lalia source: {member.name}")
        require(not expected, f"Missing Lalia sources: {sorted(expected)}")
        check_trailer(source)
    return reader.digest


def check_channel(file, commit, expected):
    reader = HashReader(file)
    pending = set(expected)
    with gzip.GzipFile(fileobj=reader, mode="rb") as source, tarfile.open(fileobj=source, mode="r|") as tar:
        require(tar.pax_headers.get("comment") == commit, "Wrong Guix source revision")
        for member in tar:
            if member.name in expected:
                require(member.name in pending and member.isfile() and
                        hashlib.file_digest(tar.extractfile(member), "sha256").hexdigest() == expected[member.name],
                        f"Wrong Guix channel source: {member.name}")
                pending.remove(member.name)
        require(not pending, f"Missing Guix channel sources: {sorted(pending)}")
        check_trailer(source)
    return reader.digest


def check_roots(plan, index):
    """Every output except the original pack has an indexed derivation."""
    _, _, pack = index.splitlines()[1].partition("  ")
    listed = re.findall(r"^guix/([^ /]+)  ([^ /]+\.drv)  Guix hint: ", index, re.M)
    roots = dict(plan["root"])
    require(roots.pop("/gnu/store/" + pack, None), "Missing original Guix pack derivation")
    expected = {"/gnu/store/" + name: "/gnu/store/" + drv for name, drv in listed}
    require(len(listed) == len(roots) and expected == roots,
            "Guix output inventory differs from third-party notices")
    return set(roots)


def check_inputs(pack, root, commit):
    require(pack.is_file() and not pack.is_symlink(), f"Use the original Guix pack: {pack}")
    paths = list(files(root))
    sizes = {str(path.relative_to(root)): path.stat().st_size for path in paths}
    check_inventory(sizes)
    listed = [line.partition("  ")[2] for line in (root / "SHA256SUMS").read_text().splitlines()]
    require(listed == [name for name in sizes if name != "SHA256SUMS"], "Inventory differs from SHA256SUMS")
    check_notices({name: (root / "notices" / name).read_bytes() for name in CONTROLS}, commit, sizes, pack)
    with (root / "lalia.tar.gz").open("rb") as file:
        check_snapshot(file, commit)
    return paths


def add(tar, name, file, size):
    info = tarfile.TarInfo(name)
    info.size = size
    tar.addfile(info, file)


def library_links(names):
    """Expose the same notices inside the store mounted by both relocation engines."""
    return {name for name in names if name == "notices/lalia-build.txt"
            or name.startswith(("notices/guix/", "notices/supplements/guix/"))}


def check_library_texts(notices):
    # LGPLv3 incorporates GPLv3. The buttons use these unmodified texts
    # from the FFmpeg output, independently of which grant FFmpeg uses.
    pins = ROOT / "tool/notice-supplements/linux-licenses.sha256"
    expected = {name: digest for digest, name in map(str.split, pins.read_text().splitlines())}
    require(expected.keys() == {"COPYING.LGPLv2.1", "COPYING.LGPLv3", "COPYING.GPLv3"},
            "Incomplete Linux license pins")
    roots = {match[1] for path in notices
             if (match := re.fullmatch(r"(notices/guix/[a-z0-9]{32}-(ffmpeg-[0-9.]+)/\2)/COPYING\..+", path))}
    require(len(roots) == 1, "Expected a single FFmpeg license directory")
    root, = roots
    for name, digest in expected.items():
        require(notices.get(f"{root}/{name}") == digest, f"Missing or wrong Linux license: {name}")


def manual(path):
    # Only prune the fixed documentation locations inside Guix outputs.
    # Keep the original grants (including SPDX-named files), credits and
    # change notices. Some packages put license terms in their README.
    parts = path.parts
    if len(parts) < 5 or parts[:2] != ("gnu", "store") or parts[3] != "share":
        return False
    if parts[4] in ("info", "man"):
        return True
    if parts[4] != "doc":
        return False
    if re.match(r"(?:licen[cs]e|unlicense|copying|copyright|notice|patents|authors|credits|"
                r"readme|thanks|changes|changelog)", path.name, re.I):
        return False
    return (path.suffix.lower() in {".c", ".h", ".html", ".css", ".js", ".json", ".xml", ".md", ".devhelp2",
                                    ".pdf", ".tex", ".sty", ".stamp", ".woff", ".woff2",
                                    ".svg", ".gif", ".png", ".jpg"}
            or "examples" in parts[6:] or "latex" in parts[6:]
            or re.fullmatch(r"(?:pcre2.*|rfc[0-9]+|draft-ietf-.*|vorbis-.*|vp3-format|libXrender|"
                            r"libjpeg|structure|usage|wizard|example|faq|(?:lzma|xz)-file-format|"
                            r"NON-AUTOTOOLS-BUILD)\.txt", path.name) is not None)


# These pinned outputs' bin/ and sbin/ contain only standalone utilities.
# Do not generalize to desktop helpers, shells, plugin scanners or libexec.
TOOL_OUTPUTS = {
    "bzip2-1.0.8", "dav1d-1.5.3", "ffmpeg-8.1.2", "flac-1.5.0", "glslang-1.4.357.0",
    "lame-3.100", "lcms-2.16.0", "libjpeg-turbo-2.1.4", "libpng-1.6.59",
    "librsvg-2.61.4", "libsndfile-1.2.2-0.68f6c16", "libtiff-4.7.2", "libvpx-1.17.0", "llvm-for-mesa-22.1.8",
    "pciutils-3.13.0", "pcre2-10.47", "shaderc-2025.5", "speex-1.2.1", "spirv-tools-1.4.357.0",
    "sqlite-3.39.3", "xz-5.4.5",
}


HEADER_SUFFIXES = {".h", ".hh", ".hpp", ".hpp11", ".hxx", ".c", ".cc", ".cppm", ".def", ".inc", ".td"}


def development(path):
    """Only known build inputs under versioned Guix package roots."""
    parts = path.parts
    if (len(parts) < 5 or parts[:2] != ("gnu", "store")
            or not re.fullmatch(r"[a-z0-9]{32}-.+-[0-9].*", parts[2])):
        return False
    # Match file types as well as directories: LLVM for example installs
    # a license under include/llvm/Support/. Keep it and its parents.
    if parts[3] == "include" or (parts[3] == "lib" and "include" in parts[4:]):
        return path.suffix in HEADER_SUFFIXES
    if parts[3:5] == ("lib", "gcc"):
        return path.suffix in {".a", ".la", ".h", ".def"}
    if parts[3] == "lib" and len(parts) == 5:
        return path.suffix in {".a", ".la"}
    if parts[3] in {"lib", "share"}:
        if parts[4] == "pkgconfig":
            return path.suffix == ".pc"
        if parts[4] == "cmake":
            return path.suffix == ".cmake" or path.name == "llvm-driver-template.cpp.in"
    # The native clients use the C APIs directly. The AT-SPI test harness
    # uses introspection from its own test profile outside the runtime.
    return ((parts[3:5] == ("share", "aclocal") and path.suffix == ".m4")
            or (parts[3:5] == ("share", "gir-1.0") and path.suffix == ".gir")
            or (parts[3:5] == ("lib", "girepository-1.0") and path.suffix == ".typelib"))


def unused_tool(path):
    parts = path.parts
    if len(parts) < 4 or parts[:2] != ("gnu", "store"):
        return False
    output = re.sub(r"^[a-z0-9]{32}-", "", parts[2])
    if output in TOOL_OUTPUTS and parts[3] in ("bin", "sbin"):
        return True
    # The API registry and generators are distinct from Mesa's ICD and
    # layer manifests.
    if output == "vulkan-headers-1.4.357.0":
        return parts[3:6] == ("share", "vulkan", "registry")
    # GStreamer GL uses libgudev and libudev to enumerate host devices.
    # The host runs udevd. Only the omitted daemon, helpers and PCI
    # commands use libkmod. Keep both packages' share/doc notices.
    if output == "eudev-3.2.14":
        return (parts[3] in ("bin", "sbin", "include")
                or parts[3:5] in {("lib", "udev"), ("lib", "pkgconfig"), ("share", "pkgconfig")}
                or parts[3:] in {("etc", "ld.so.cache"), ("lib", "libudev.la")})
    if output == "kmod-29":
        return (parts[3] in ("bin", "include", "lib")
                or parts[3:5] in {("etc", "ld.so.cache"), ("share", "bash-completion")})
    # Only sqlite3 and pcre2test use Readline. Only the PCI commands use
    # libpci; libpciaccess reads share/hwdata/pci.ids.gz directly.
    if output in {"readline-8.2.13", "pciutils-3.13.0"} and parts[3] in ("lib", "include"):
        return True
    if output == "readline-8.2.13" and parts[3:5] == ("share", "readline"):
        return True  # C examples; the notices are in share/doc/.
    return (output in {"pciutils-3.13.0", "sqlite-3.39.3", "pcre2-10.47"}
            and parts[3:] == ("etc", "ld.so.cache"))


def copy_runtime(pack, stream):
    # Use tarfile for member boundaries (including GNU long names), but
    # copy the original records verbatim, without re-encoding headers.
    # Both readers move only forwards, even for a multi-gigabyte pack.
    with tarfile.open(pack, "r|gz") as tar, gzip.open(pack) as original:
        for member in tar:
            path = Path(member.name)
            require(not path.is_absolute() and ".." not in path.parts, f"Invalid pack path: {path}")
            dev = development(path)
            if dev and member.isfile():
                require(tar.extractfile(member).read(4) != b"\x7fELF", f"ELF in development files: {path}")
            if dev or manual(path) or unused_tool(path):
                while original.tell() < member.offset:
                    chunk = original.read(min(member.offset - original.tell(), 1024 * 1024))
                    require(chunk, "Truncated Guix pack")
                    stream.write(chunk)
                original.seek(tar.offset)
            elif member.islnk() or member.issym():
                # Hard links are archive-relative; symlinks are relative
                # to the containing directory or the relocated root.
                base = path.parent if member.issym() else Path()
                target = Path(os.path.normpath(base / member.linkname).lstrip("/"))
                require(not (manual(target) or unused_tool(target) or development(target)),
                        f"Link to omitted runtime file: {path}")
        shutil.copyfileobj(original, stream, 1024 * 1024)


def write_archive(output, root, paths, *, pack=None, companion=None):
    # Use standard compression for the installed runtime. The much larger
    # source companion consists mostly of already compressed archives.
    level = 6 if pack is not None else 1
    with (output.open("xb") as file,
          gzip.GzipFile(filename="", mode="wb", fileobj=file, mtime=0, compresslevel=level) as stream,
          tarfile.open(fileobj=stream, mode="w:", format=tarfile.GNU_FORMAT) as tar):
        for path in paths:
            name = path.relative_to(root)
            if pack is None:
                name = Path("materials") / name
            elif name.parts[0] != "notices":
                continue
            with path.open("rb") as data:
                add(tar, str(name), data, path.stat().st_size)
        if pack is not None:
            index = (root / "notices/THIRD-PARTY.txt").read_text()
            apps = re.findall(r"^guix/([a-z0-9]+-lalia)  ", index, re.M)
            require(len(apps) == 1, "Expected a single indexed app")
            # Link before copying the read-only Guix directories, without
            # adding anything to the publisher's checked bin/ tree.
            for name in sorted(library_links(member.name for member in tar.members)):
                info = tarfile.TarInfo(f"gnu/store/{apps[0]}/share/{name}")
                info.type = tarfile.LNKTYPE
                info.linkname = name
                tar.addfile(info)
            link = checksum(companion).encode()
            add(tar, "SOURCE.sha256", io.BytesIO(link), len(link))
            # Closing tar adds only zero padding after the pack's end markers.
            copy_runtime(pack, stream)


def check_trailer(stream):
    # Read to gzip EOF to check the CRC as well as the remaining tar padding.
    while chunk := stream.read(1024 * 1024):
        require(not chunk.strip(b"\0"), "Invalid archive trailer")


def collection_notices(source, commit, guix):
    """Check the final bytes against the collector's exact sorted inventory."""
    pin = (ROOT / "tool/notice-supplements/dav1d.sha256").read_bytes()
    patents, original = pin.decode().split()
    expected = {
        "PATENTS": ("dav1d license", patents),
        original: ("dav1d license", patents),
    }
    pins = runpy.run_path(ROOT / "tool/linux-notices.py")
    channel = list(pins["channel"]())
    for digest, _, _, local in channel:
        if local:
            expected[local] = ("Guix relocation input", digest)
    for spec in pins["pins"]().values():
        for key, digest in spec.sources.items():
            require(key not in expected or expected[key][1] == digest,
                    f"Conflicting source pins: {key}")
            expected[key] = (f"{spec.label} source", digest)
    injected = str(Path(original).parents[1] / "PATENTS")
    sums = []
    notices = {}
    controls = {}
    archives = {"cargo": {}, "pub": {}}
    records = {}
    sizes = {}
    manifest = None
    plan = None
    registry_links = None
    flutter = None
    materials = runpy.run_path(ROOT / "tool/linux-materials.py")
    with gzip.open(source) as stream, tarfile.open(fileobj=stream, mode="r:") as tar:
        for member in tar:
            name = member.name.removeprefix("materials/")
            require(member.isfile() and name != member.name and name not in sizes and not name.startswith("/")
                    and ".." not in Path(name).parts, f"Invalid source member: {member.name}")
            sizes[name] = member.size
            file = tar.extractfile(member)
            if name == "SHA256SUMS":
                manifest = file.read()
            else:
                if name == "guix.json":
                    data = file.read()
                    plan = json.loads(data)
                    pins["check_plan"](plan)
                    file = io.BytesIO(data)
                elif name == "flutter/deps.json":
                    data = file.read()
                    flutter = materials["check_flutter_index"](data)
                    file = io.BytesIO(data)
                elif name.startswith("cargo/index/"):
                    data = file.read()
                    records[name.removeprefix("cargo/index/")] = data
                    file = io.BytesIO(data)
                elif name.startswith("notices/") and name.removeprefix("notices/") in CONTROLS:
                    data = file.read()
                    controls[name.removeprefix("notices/")] = data
                    file = io.BytesIO(data)
                if name == "lalia.tar.gz":
                    prefix = check_snapshot(file, commit)
                elif name == "guix.tar.gz":
                    prefix = check_channel(file, pins["channel_commit"](),
                                           {path: digest for digest, path, _, _ in channel})
                elif name == "store.tar":
                    prefix = check_store(file, expected, injected, plan)
                else:
                    prefix = hashlib.sha256()
                if name.startswith("npm/"):
                    integrity = hashlib.sha512()
                    while chunk := file.read(1024 * 1024):
                        prefix.update(chunk)
                        integrity.update(chunk)
                    require(name == f"npm/{integrity.hexdigest()}.tgz", f"Wrong npm digest: {name}")
                else:
                    hashlib.file_digest(file, lambda: prefix)
                digest = prefix.hexdigest()
                if name == "registry-links.json":
                    registry_links = digest
                if name == "PATENTS":
                    require(digest == patents, "Wrong materials/PATENTS")
                kind, _, relative = name.partition("/")
                if kind in archives:
                    archives[kind][relative] = digest
                sums.append(f"{digest}  {name}\n")
                if name.startswith("notices/"):
                    notices[name] = digest
        check_trailer(stream)
    require(manifest == "".join(sums).encode(), "Materials do not match SHA256SUMS")
    check_inventory(sizes)
    archives_flutter = {name for name, size in sizes.items()
                        if size and name.startswith("flutter/") and name.endswith(".tar.gz")}
    require(archives_flutter == {"flutter/flutter.tar.gz"} |
            {f"flutter/{row['commit']}.tar.gz" for row in flutter.values()},
            "Flutter archives differ from the pinned dependency index")
    dav1d, supplements, npm = check_notices(controls, commit, sizes)
    linux = json.loads(controls["cargo-linux.json"])
    check_registry(linux, archives, records)
    links = materials["registry_links"](set(linux["archives"]), npm)
    require(registry_links == hashlib.sha256(links).hexdigest(), "Registry links differ from locked sources")
    check_pinned_notices(notices, json.loads(links), dav1d, supplements)
    roots = check_roots(plan, controls["THIRD-PARTY.txt"].decode())
    if guix is not None:
        # The builder can detect a source dropped from *both* guix.json
        # and store.tar. Recipients need not have a live copy of the store.
        materials["guix_commit"](guix)
        actual = materials["guix_plan"](set(map(Path, plan["root"])), guix)
        require(plan == actual, "Guix source plan differs from the builder")
    return notices, roots


def linked_notices(source, commit, guix):
    """Recheck the compact companion independently of the private collection."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        with gzip.open(source) as stream, tarfile.open(fileobj=stream, mode="r:") as tar:
            for member in tar:
                name = Path(member.name)
                require(name.name != "store.tar", "store.tar is internal; never publish it")
                require(member.isfile() and name.parts[:1] == ("materials",) and len(name.parts) > 1
                        and name.as_posix() == member.name and ".." not in name.parts,
                        f"Invalid source member: {member.name}")
                path = root / name.relative_to("materials")
                path.parent.mkdir(parents=True, exist_ok=True)
                with path.open("xb") as out:
                    shutil.copyfileobj(tar.extractfile(member), out)
            check_trailer(stream)
        links = runpy.run_path(ROOT / "tool/linux-links.py")
        inventory = links["check_inventory"](root)
        links["check_tools"](root)
        controls = {key: (root / "notices" / key).read_bytes() for key in CONTROLS}
        registry = links["read"](root / "registry-links.json")
        dav1d, supplements, _ = check_notices(controls, commit, registry)
        notices = {key: digest for key, digest in inventory.items() if key.startswith("notices/")}
        check_pinned_notices(notices, registry, dav1d, supplements)
        require(inventory["PATENTS"] == notices[f"notices/{dav1d}/PATENTS"], "Wrong materials/PATENTS")
        require((root / "library-links.html").read_bytes() == links["render"](root, guix or "guix"),
                "Source page differs from inputs")
        plan = links["read"](root / "guix.json")
        roots = check_roots(plan, controls["THIRD-PARTY.txt"].decode())
        if guix is not None:
            materials = links["materials"]
            materials["guix_commit"](guix)
            require(plan == materials["guix_plan"](set(map(Path, plan["root"])), guix),
                    "Guix source plan differs from the builder")
        return notices, roots


def check_pinned_notices(notices, registry, dav1d, supplements):
    pins = runpy.run_path(ROOT / "tool/linux-notices.py")
    pin = (ROOT / "tool/notice-supplements/dav1d.sha256").read_bytes()
    patents = pin.decode().split()[0]
    check_library_texts(notices)
    pins["check_pub_notices"](notices, registry)
    for key in pins["ADAPTATIONS"].keys() & registry.keys():
        for name, digest in pins["adaptations"](key, registry[key]["sha256"]).items():
            require(notices.get(f"notices/{key}/{name}") == digest,
                    f"Missing or wrong adaptation notice: {key}/{name}")
    cargo = {key.removeprefix("cargo/") for key in registry if key.startswith("cargo/")}
    for path in cargo:
        if re.fullmatch(r"futures-channel-[0-9][^/]*\.crate", path):
            require(notices.get(f"notices/cargo/{path}/LICENSE.queue.txt") == pins["QUEUE_NOTICE"],
                    f"Missing or wrong BSD queue notice: {path}")
    for crate in ("netlink-packet-core-0.9.0", "netlink-proto-0.13.0", "netlink-sys-0.9.0"):
        if f"{crate}.crate" in cargo:
            require(notices.get(f"notices/cargo/{crate}.crate/LICENSE-MIT") ==
                    "964a53330f9cd970c1790311024281a994644f9b554ff6d37e233672287bf767",
                    f"Missing or wrong MITNFA notice: {crate}")
    for digest, _, path, _ in pins["channel"]():
        require(notices.get(f"notices/guix/relocation/{path}") == digest,
                f"Missing or wrong Guix channel notice: {path}")
    require(notices.get("notices/guix/relocation/linux-trust.h") == launcher_digest(),
            "Missing or wrong Lalia relocation extension")
    notice = f"notices/{dav1d}/PATENTS"
    require(notices.get(notice) == patents and notices.get(notice + ".sha256") == hashlib.sha256(pin).hexdigest(),
            "Missing or wrong dav1d notice or provenance")
    for key, spec in supplements.items():
        require(notices.get(f"notices/{key}/upstream.sha256") == hashlib.sha256(spec.pin).hexdigest(),
                f"Missing or wrong {spec.label} provenance")
        for path, digest in spec.notices():
            require(notices.get(f"notices/{key}/{path}") == digest,
                    f"Missing or wrong {spec.label} notice: {path}")


def verify(binary, commit, guix=None, *, internal=False, collection=None):
    source = binary.with_name(binary.name.removesuffix(".tar.gz") + "-src.tar.gz")
    for path in (binary, source):
        require(path.is_file() and not path.is_symlink(), f"Missing or invalid archive: {path}")
    inspect = collection_notices if internal else linked_notices
    notices, roots = inspect(source, commit, guix)
    if collection is not None:
        require((notices, roots) == collection, "Linked notices or roots differ from full collection")
    pending_links = library_links(notices)
    collected_stamp = notices["notices/lalia-build.txt"]
    source_sum = checksum(source)
    link = source_sum.encode()
    stamp = runpy.run_path(ROOT / "tool/linux-stamp.py")
    build = stamp["PackedBuild"]()
    pins = runpy.run_path(ROOT / "tool/linux-notices.py")
    crypto = pins["CryptoFiles"]()
    outputs = set()
    with gzip.open(binary) as stream, tarfile.open(fileobj=stream, mode="r:") as tar:
        for member in tar:
            path = Path(member.name)
            require(path.name != "store.tar", "store.tar is internal; never publish it")
            require(not path.is_absolute() and ".." not in path.parts, f"Invalid pack path: {path}")
            if path.parts[:1] == ("SOURCE.sha256",):
                require(path == Path("SOURCE.sha256") and link and member.isfile() and member.size == len(link)
                        and tar.extractfile(member).read() == link, "Wrong source companion")
                link = None
            elif path.parts[:1] == ("notices",):
                require(member.isfile() and path.as_posix() in notices and
                        hashlib.file_digest(tar.extractfile(member), "sha256").hexdigest()
                        == notices.pop(str(path)), f"Unexpected or changed notice: {path}")
            elif (path.parts[:2] == ("gnu", "store") and path.parts[3:5] == ("share", "notices")
                  and path.parts[2].endswith("-lalia")):
                build.visit(tar, member, path)
                target = str(Path(*path.parts[4:]))
                require(member.islnk() and member.linkname == target and target in pending_links
                        and target not in notices, f"Wrong in-app notice link: {path}")
                pending_links.remove(target)
            else:
                if path.parts[:2] == ("gnu", "store") and len(path.parts) >= 3:
                    crypto.visit(path, member)
                    require(not manual(path), f"Unexpected runtime manual: {path}")
                    require(not unused_tool(path), f"Unexpected runtime tool: {path}")
                    require(not development(path), f"Unexpected development file: {path}")
                    outputs.add("/gnu/store/" + path.parts[2])
                build.visit(tar, member, path)
        check_trailer(stream)
    pins["check_runtime"](outputs, crypto)
    compiler = build.check(commit)
    stamp["check_compiler"](compiler)
    rust = Path(compiler.splitlines()[0].decode().removeprefix("rustc ")).parents[1]
    fonts = set(re.findall(r"/gnu/store/[^`]+", Path("app/fonts/README.md").read_text()))
    require(roots == outputs | fonts | {str(rust)}, "Guix source roots differ from packed outputs")
    require(hashlib.sha256(build.stamp).hexdigest() == collected_stamp, "Build stamp differs from collection")
    require(link is None and not notices, "Missing source link or notices")
    require(not pending_links, "Missing in-app notice links")
    require(revision() == commit, "Checkout changed during distribution")
    return checksum(binary) + source_sum


def compare_bundle(bundle, binary, link, published, revision):
    """Check every staged path against the download before using publisher evidence."""
    stamp = runpy.run_path(ROOT / "tool/linux-stamp.py")
    record = bundle / stamp["STAMP"]
    pending = {bundle, *bundle.rglob("*")}
    app = None
    with tarfile.open(binary, "r|gz") as tar:
        for member in tar:
            path = Path(member.name)
            require(not path.is_absolute() and ".." not in path.parts, f"Invalid binary path: {path}")
            if path == Path("SOURCE.sha256"):
                require(link and member.isfile() and member.size == len(link)
                        and tar.extractfile(member).read() == link, "Wrong source companion")
                link = None
            if (path.parts[:2] != ("gnu", "store") or path.parts[3:4] != ("bin",)
                    or not path.parts[2].endswith("-lalia")):
                continue
            require(app is None or app == path.parts[2], "Multiple published apps")
            app = path.parts[2]
            local = bundle.joinpath(*path.parts[4:])
            require(local in pending and not local.is_symlink() and "private-fonts" not in path.parts
                    and path.name != "typefaces.pack",
                    f"Missing, duplicate or invalid bundle member: {path}")
            pending.remove(local)
            # Guix store objects have canonical read-only modes. Only the
            # owner's execute bit survives importing a regular file.
            if member.isdir():
                require(local.is_dir() and member.mode == 0o555, f"Wrong bundle directory: {path}")
                continue
            require(member.isfile() and local.is_file() and
                    member.mode == (0o555 if local.stat().st_mode & 0o100 else 0o444),
                    f"Wrong bundle type or mode: {path}")
            stream = tar.extractfile(member)
            if local == record:
                require(member.size == len(published) and stream.read() == published,
                        "Build stamp differs from companion")
            else:
                with local.open("rb") as file:
                    require(stamp["digest"](file) == stamp["digest"](stream), f"Changed bundle file: {path}")
    require(link is None, "Missing source link")
    require(not pending, f"Unpublished bundle paths: {sorted(pending)}")
    hashes = stamp["installed_hashes"](bundle)
    compiler = stamp["checked_build"](published, revision, hashes)
    stamp["check_compiler"](compiler)
    # The only variable metadata is the compiler's verbose version. Do
    # not import arbitrary extra lines, such as a builder timestamp.
    require(re.fullmatch(
        rb"rustc [^\n]+\nrustc [0-9.]+ \([0-9a-f]+ [0-9-]+\)(?: \(built from a source tarball\))?\n"
        rb"binary: rustc\ncommit-hash: [0-9a-f]{40}\ncommit-date: [0-9-]+\n"
        rb"host: (?:x86_64|aarch64)-unknown-linux-gnu\nrelease: [0-9.]+\nLLVM version: [0-9.]+",
        compiler), "Unexpected compiler metadata")
    expected = b"revision unverified\n" + compiler + b"\nsha256\n" + stamp["manifest"](hashes) + b"checks none\n"
    require(record.read_bytes() == expected, "Expected the matching Git-free release build")


def reproduce_pack(bundle, staged, binary, source, notices, heading, guix):
    match = re.fullmatch(rb"Lalia Linux ([0-9a-f]{40})\n", heading)
    require(match, "Missing release revision")
    require(not staged.is_relative_to(bundle.resolve()), "Set TMPDIR outside the bundle")
    shutil.copytree(bundle, staged, symlinks=True)
    published = (notices / "lalia-build.txt").read_bytes()
    compare_bundle(staged, binary, checksum(source).encode(), published, match[1].decode())
    # The local build stays unverified. Only this temporary copy may
    # carry the publisher's original, verified bytes.
    (staged / "data/lalia-build.txt").write_bytes(published)
    return Path(subprocess.check_output([
        guix, "time-machine", "-C", "channels.scm", "--", "build", "-f", "tool/linux-pack.scm"],
        cwd=ROOT, env=dict(os.environ, LALIA_BUNDLE=str(staged)), text=True).strip())


def check_rebuild(binary, *, pack=None, bundle=None, guix="guix"):
    """Repeat final assembly from the companion, optionally reproducing the Guix pack."""
    source = binary.with_name(binary.name.removesuffix(".tar.gz") + "-src.tar.gz")
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        with tarfile.open(source, "r|gz") as tar:
            for member in tar:
                if member.name.startswith("materials/notices/"):
                    name = Path(member.name)
                    require(member.isfile() and ".." not in name.parts, f"Invalid notice: {name}")
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with path.open("xb") as out:
                        shutil.copyfileobj(tar.extractfile(member), out)
        materials = root / "materials"
        notices = materials / "notices"
        with (notices / "THIRD-PARTY.txt").open("rb") as index:
            heading = index.readline()
            expected = index.readline()
        if bundle is not None:
            pack = reproduce_pack(bundle, root / "bundle", binary, source, notices, heading, guix)
        require(expected == checksum(pack).encode(), "Wrong Guix pack")
        rebuilt = root / binary.name
        write_archive(rebuilt, materials, files(notices), pack=pack, companion=source)
        result = checksum(rebuilt)
        require(result == checksum(binary), "Reassembled binary differs from release")
        return result


def make(pack, root, release, commit, *, linked, guix):
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", release.name), "Invalid release name")
    out = release.parent.resolve()
    require(not out.is_relative_to(ROOT) and not out.is_relative_to(root.resolve()),
            "Write outside the checkout and materials")
    for suffix in (".tar.gz", "-src.tar.gz"):
        path = release.with_name(release.name + suffix)
        require(not path.exists() and not path.is_symlink(), f"Output already exists: {path}")
    paths = check_inputs(pack, root, commit)
    with tempfile.TemporaryDirectory(dir=release.parent) as temp:
        binary = Path(temp) / (release.name + ".tar.gz")
        source = Path(temp) / (release.name + "-src.tar.gz")
        collection = None
        if linked is None:
            write_archive(source, root, paths)
        else:
            # The full archive never leaves private staging. In particular,
            # its store.tar is not an input to the public source writer.
            private = Path(temp) / "collection.tar.gz"
            write_archive(private, root, paths)
            collection = collection_notices(private, commit, guix)
            shutil.copyfile(linked, source)
        write_archive(binary, root, paths, pack=pack, companion=source)
        sums = verify(binary, commit, guix, internal=linked is None, collection=collection)
        (release.parent / source.name).hardlink_to(source)
        (release.parent / binary.name).hardlink_to(binary)
        return sums


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("make")
    build.add_argument("pack", type=Path)
    build.add_argument("materials", type=Path)
    build.add_argument("release", type=Path, help="output path without .tar.gz")
    source = build.add_mutually_exclusive_group(required=True)
    source.add_argument("--linked", type=Path, help="checked linked companion from linux-links.py")
    source.add_argument("--internal", action="store_true", help="private full-collection rehearsal only")
    build.add_argument("--guix", type=Path)
    check = commands.add_parser("verify")
    check.add_argument("binary", type=Path)
    check.add_argument("--internal", action="store_true", help="private full-collection rehearsal only")
    check.add_argument("--guix", type=Path, help="builder's Guix executable for a live source closure check")
    rebuild = commands.add_parser("check-rebuild", help="compare final assembly with the downloaded binary")
    rebuild.add_argument("pack", type=Path)
    rebuild.add_argument("binary", type=Path)
    reproduce = commands.add_parser("reproduce", help="compare a Git-free rebuild with the published archive")
    reproduce.add_argument("bundle", type=Path)
    reproduce.add_argument("binary", type=Path)
    reproduce.add_argument("--guix", default="guix", help="Guix executable outside the pinned Python shell")
    args = parser.parse_args()
    if args.command == "make":
        sums = make(args.pack, args.materials, args.release, revision(), linked=args.linked, guix=args.guix)
    elif args.command == "check-rebuild":
        sums = check_rebuild(args.binary, pack=args.pack)
    elif args.command == "reproduce":
        sums = check_rebuild(args.binary, bundle=args.bundle, guix=args.guix)
        print("Reproduced the published build:")
    else:
        sums = verify(args.binary, revision(), args.guix, internal=args.internal)
    print(sums, end="")


if __name__ == "__main__":
    try:
        main()
    except (OSError, EOFError, tarfile.TarError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
