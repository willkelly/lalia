"""Build the private x86-64 Linux trial offline. Never used by the desktop packer."""
import argparse
import gzip
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

from silverblue import APP, FILES, WORKER, digest, inventory, verify


HERE = Path(__file__).resolve().parent
TARGET = "x86_64-unknown-linux-gnu"
LOADER = "/lib64/ld-linux-x86-64.so.2"
LOCKED = ["--offline", "--locked", "--manifest-path", HERE / "Cargo.toml"]


def output(*command):
    return subprocess.check_output(command, text=True, env=dict(os.environ, LC_ALL="C")).strip()


def build(kind, name, target, **settings):
    flags = [f"--remap-path-prefix={Path.home()}=/build", "-C", f"link-arg=-Wl,--dynamic-linker={LOADER}"]
    # Guix normally embeds build-machine paths. Only the build scripts
    # need its libgcc search path; run both trial programs with an empty env.
    lib = Path(output("cc", "-print-file-name=libgcc_s.so.1")).resolve(strict=True).parent
    env = dict(os.environ, **settings, LD_LIBRARY_PATH=str(lib), GUIX_LD_WRAPPER_DISABLE_RPATH="1",
               CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags), CARGO_TARGET_DIR=str(target))
    messages = subprocess.check_output(
        ["cargo", "build", "--release", *LOCKED, "--target", TARGET, kind, name, "-j4",
         "--message-format=json-render-diagnostics"], env=env)
    binary, = (Path(m["executable"]) for m in map(json.loads, messages.splitlines())
               if m["reason"] == "compiler-artifact" and m["target"]["name"] == name)
    return binary


def measure(path):
    data = path.read_bytes()
    print(path.name, "bytes", len(data), "gzip -6", len(gzip.compress(data, compresslevel=6, mtime=0)),
          "home paths", data.count(b"/home/"), flush=True)


def strip(binary, dest):
    measure(binary)
    subprocess.run(["strip", "--strip-all", "-o", dest, binary], check=True)
    measure(dest)
    data = dest.read_bytes()
    if any(prefix in data for prefix in (b"/home/", b"/Users/", b"/root/", os.fsencode(Path.home()) + b"/")):
        sys.exit(f"Private path in {dest.name}")
    elf = output("readelf", "-ldW", dest)
    libs = re.findall(r"\(NEEDED\).*?\[(.*?)\]", elf)
    if (f"Requesting program interpreter: {LOADER}]" not in elf or not libs
            or re.search(r"\((RPATH|RUNPATH)\)", elf)
            or set(libs) - {"libgcc_s.so.1", "libc.so.6", "libm.so.6", Path(LOADER).name}):
        sys.exit(f"Review interpreter and shared libraries of {dest.name}:\n{elf}")
    print(dest.name, "Guix store references", data.count(b"/gnu/store/"), "SHA-256", digest(dest))
    return f"{dest.name}: {LOADER}; {', '.join(libs)}"


def dependencies():
    metadata = json.loads(output("cargo", "metadata", *LOCKED, "--format-version=1", "--filter-platform", TARGET))
    packages = {p["id"]: p for p in metadata["packages"]}
    resolve = metadata["resolve"]
    nodes = {n["id"]: n["deps"] for n in resolve["nodes"]}
    root = resolve["root"]
    # The example uses the desktop launcher. Hegel is for guest tests alone.
    example = {packages[d["pkg"]]["name"]: d["pkg"] for d in nodes[root]
               if any(k["kind"] == "dev" for k in d["dep_kinds"])}
    if set(example) != {"hegeltest", "lalia-highlight-desktop"}:
        sys.exit("Review installed.rs dependencies")
    desktop = example["lalia-highlight-desktop"]
    if {packages[d["pkg"]]["name"] for d in nodes[desktop]
            if any(k["kind"] is None for k in d["dep_kinds"])} != {"rustix", "sha2"}:
        sys.exit("Review Linux launcher dependencies")
    uses = {}
    for program, todo in ((WORKER, [root]), (APP, [desktop])):
        while todo:
            node = todo.pop()
            programs = uses.setdefault(node, [])
            if program in programs:
                continue
            programs.append(program)
            todo.extend(d["pkg"] for d in nodes[node] if any(k["kind"] is None for k in d["dep_kinds"]))
    return [(packages[key], uses[key]) for key in sorted(uses) if packages[key]["source"]]


def revision(folder):
    return json.loads((folder / ".cargo_vcs_info.json").read_text())["git"]["sha1"]


def notices(packages):
    wasmtime, = (Path(p["manifest_path"]).parent for p, _ in packages if p["name"] == "wasmtime")
    shared = wasmtime / "LICENSE"
    if "LLVM Exceptions" not in shared.read_text():
        sys.exit("Check the Wasmtime LLVM exception")
    for package, programs in packages:
        name, version, terms = (package[k] for k in ("name", "version", "license"))
        folder = Path(package["manifest_path"]).parent
        yield f"\n{name} {version} ({', '.join(programs)}) — {terms}\nhttps://crates.io/crates/{name}/{version}\n"
        files = sorted(p for p in folder.iterdir() if p.is_file()
                       and re.match(r"(?i)licen[cs]e|copying|copyright|notice|unlicense", p.name))
        if not any(re.match(r"(?i)licen[cs]e|copying|unlicense", p.name) for p in files):
            if (terms != "Apache-2.0 WITH LLVM-exception" or revision(folder) != revision(wasmtime)
                    or not name.startswith(("wasmtime-", "cranelift-", "pulley-"))):
                sys.exit(f"Missing local license for {name} {version}")
            note = f"{name} {version}: no separate text; using {wasmtime.name}/LICENSE at {revision(folder)}"
            print(note)
            yield note + "\n"
            files.append(shared)
        for file in files:
            text = file.read_text().strip()
            if not text:
                sys.exit(f"Empty notice for {name}: {file.name}")
            yield f"\n--- {file.name}\n{text}\n"


def assemble(folder, target, commit):
    worker = folder / WORKER
    libraries = [strip(build("--bin", WORKER, target), worker)]
    pin = digest(worker)
    app = build("--example", "installed", target, LALIA_BUILD_WORKER_SHA256=pin)
    libraries.append(strip(app, folder / APP))
    for file in ("friends.wat", "Cargo.lock", "silverblue.py"):
        shutil.copyfile(HERE / file, folder / file)
    shutil.copyfile(HERE.parents[1] / "LICENSE", folder / "LICENSE")
    sysroot = Path(output("rustc", "--print", "sysroot"))
    rust = sysroot / "share/doc/rustc/COPYRIGHT-library.html"
    shutil.copyfile(rust, folder / "RUST-LIBRARY.html")
    packages = dependencies()
    print(len(packages), "registry dependencies")
    with (folder / "NOTICES.txt").open("w") as out:
        print("Lalia private trial, AGPL-3.0-or-later. Source: experiments/highlights at", commit,
              "\nRust standard library:", output("rustc", "-V"), "see RUST-LIBRARY.html",
              "\nHost requirements (not bundled): Python 3.11+, glibc and GCC runtime",
              *libraries, "\nCargo normal dependency closures, including those the linker may discard:",
              sep="\n", file=out)
        out.writelines(notices(packages))
    if digest(worker) != pin:
        sys.exit("The worker changed after pinning")
    (folder / "SHA256SUMS").write_text(inventory(folder))
    verify(folder)
    subprocess.run([sys.executable, "-I", folder / "silverblue.py"], check=True)
    verify(folder)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("commit", help="full source commit of this clean build")
    parser.add_argument("archive", type=Path, help="new .tar.gz file")
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{40}", args.commit):
        parser.error("expected a full git commit")
    root = HERE.parents[1]
    if (root / ".git").exists():
        if (output("git", "-C", root, "rev-parse", "HEAD") != args.commit
                or output("git", "-C", root, "status", "--porcelain")):
            parser.error("expected a clean tree at the supplied commit")
    else:
        print("Source export: caller must verify the source commit", args.commit)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve() / "highlights/portable"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target) as tmp:
        folder = Path(tmp) / "highlights"
        folder.mkdir()
        assemble(folder, target, args.commit)
        with tarfile.open(args.archive, "x:gz", compresslevel=6) as tar:
            for name in (*FILES, "SHA256SUMS"):
                info = tar.gettarinfo(folder / name, f"highlights/{name}")
                info.uid = info.gid = info.mtime = 0
                info.uname = info.gname = ""
                with (folder / name).open("rb") as stream:
                    tar.addfile(info, stream)
    print("Archive", args.archive.name, args.archive.stat().st_size, digest(args.archive))


if __name__ == "__main__":
    main()
