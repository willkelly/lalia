"""Guix provenance and Rust standard-library notices for the Wasm verifier."""

from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import tomllib


TARGET = "wasm32-unknown-unknown"
RUST = "1.98.1"
LLD = "23.1.1"
INVENTORY = "c8ab67920876199926108db116c5fc747b11baf92fcf59544c6bb30b6a16ca66"

# Inclusive source lines for notices outside the license files in this Rust release.
INLINE = {
    "core/src/slice/memchr.rs": (1, 2),
    "std/src/sync/mpmc/mod.rs": (111, 138),
    "std/src/sys/sync/mutex/fuchsia.rs": (11, 38),
    "portable-simd/crates/test_helpers/src/array.rs": (3, 4),
    "compiler-builtins/compiler-builtins/src/probestack.rs": (1, 9),
    "vendor/dlmalloc-0.2.13/src/dlmalloc.rs": (1, 4),
    "vendor/getopts-0.2.24/src/lib.rs": (1, 11),
    "vendor/gimli-0.32.3/src/constants.rs": (1, 16),
}


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def store_path(paths, name):
    matches = [p for p in paths if re.fullmatch(r"/gnu/store/[0-9a-z]{32}-" + re.escape(name), str(p))]
    if len(matches) != 1 or not matches[0].is_dir():
        raise SystemExit(f"Expected one Guix store output for {name}")
    return matches[0]


def runtime_notices():
    """Return the build's Guix pins and the reviewed Wasm sysroot notice set."""
    commit, = re.findall(r'\(commit "([a-f0-9]{40})"\)', Path("channels.scm").read_text())
    channels = json.loads(run("guix", "describe", "-f", "json"))
    if [c["commit"] for c in channels if c["name"] == "guix"] != [commit]:
        raise SystemExit("Run with guix at the channels.scm commit")

    # Match tool/recovery-wasm: the host tools are grafted, the target is not.
    profile = Path(run("guix", "shell", "--no-substitutes", "-m", "manifest.scm", "lld", "clang",
                       "--", "printenv", "GUIX_ENVIRONMENT"))
    rustc = (profile / "bin/rustc").resolve(strict=True)
    lld = (profile / "bin/lld").resolve(strict=True)
    clang = (profile / "bin/clang").resolve(strict=True)
    compiler = store_path([rustc.parents[1]], f"rust-{RUST}")
    linker = store_path([lld.parents[1]], f"lld-{LLD}")
    outputs = run("guix", "build", "--no-substitutes", "--no-grafts", "rust", "-e",
                  f"(@ (gnu packages rust) rust-sysroot-for-{TARGET})")
    paths = [Path(line) for line in outputs.splitlines()]
    sysroot = store_path(paths, f"rust-sysroot-for-{TARGET}-{RUST}")
    source = store_path(paths, f"rust-{RUST}-rust-src")
    library = source / "lib/rustlib/src/rust/library"
    lock = (library / "Cargo.lock").read_bytes()
    metadata = {
        "guixCommit": commit, "target": TARGET, "compiler": str(compiler), "linker": str(linker),
        "rustc": run(rustc, "-vV"), "lld": run(lld, "-flavor", "wasm", "--version"),
        "clang": str(clang), "clangVersion": run(clang, "--version"),
        "sysroot": str(sysroot), "rustSrc": str(source),
        "libraryLockSHA256": sha256(lock).hexdigest(),
    }

    # Guix's COPYRIGHT-library.html omits out-of-tree dependencies. Cover the
    # entire target sysroot, even libraries discarded by the final link.
    target_lib = sysroot / "lib/rustlib" / TARGET / "lib"
    rlibs = {p.name[3:].split("-")[0] for p in target_lib.glob("lib*.rlib")}
    packages = tomllib.loads(lock.decode())["package"]
    vendor = {f"{p['name']}-{p['version']}" for p in packages
              if "source" in p and p["name"].replace("-", "_") in rlibs}
    metadata["vendor"] = sorted(vendor)
    copyright_file = "rustc/COPYRIGHT-library.html"
    notices = {copyright_file: (compiler / "share/doc" / copyright_file).read_bytes()}
    for path in (sysroot / "share/doc" / f"rust-sysroot-for-{TARGET}-{RUST}").iterdir():
        notices[f"sysroot/{path.name}"] = path.read_bytes()
    for path in library.rglob("*"):
        if not re.match(r"^(LICENSE|COPYING|COPYRIGHT|NOTICE|UNLICENSE)", path.name):
            continue
        name = path.relative_to(library)
        if name.parts[0] == "vendor" and name.parts[1] not in vendor:
            continue
        notices[f"library/{name}"] = path.read_bytes()

    for name, (first, last) in INLINE.items():
        lines = (library / name).read_bytes().splitlines(keepends=True)
        notices[f"library/{name}:{first}-{last}"] = b"".join(lines[first - 1:last])
    # libm retains per-file Sun, FreeBSD and CORE-MATH notices. Include the
    # preceding origin and conversion credits as well as the permission terms.
    for path in (library / "compiler-builtins/libm/src/math").rglob("*.rs"):
        data = path.read_bytes()
        header = re.search(rb"^(?:/\*|//) (?:origin:|SPDX-License-Identifier:)", data, re.M)
        if header and (b"Copyright " in data or b"SPDX-License-Identifier:" in data):
            start = header.start()
            if data.startswith(b"//", start):
                excerpt = re.match(rb"(?://[^\n]*\n)+", data[start:])[0]
            else:
                mark = data.index(b"Copyright ") if b"Copyright " in data else start
                excerpt = data[start:data.index(b"*/", mark) + 2]
            notices[f"library/{path.relative_to(library)}:header"] = excerpt

    hashes = {name: sha256(data).hexdigest() for name, data in sorted(notices.items())}
    inventory = sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()
    if inventory != INVENTORY:
        raise SystemExit(f"Review changed Rust standard-library notices: {inventory}")
    metadata.update(notices=hashes, inventorySHA256=inventory)
    text = ["\n=== Rust standard library — Guix toolchain and target notices ==="]
    for name in hashes:
        text.append(f"\n--- {name} ---\n{notices[name].decode()}")
    return metadata, "\n".join(text)
