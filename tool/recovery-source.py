"""Rebuild the verifier from only the files offered to Worker recipients."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

from recovery_runtime import runtime_notices


ROOT = Path(__file__).resolve().parents[1]
INDEX = "index.crates.io-1949cf8c6b5b557f"
NOTICE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|patents|acknowledgements)(?:$|[-_.])", re.I)


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def inputs():
    paths = (ROOT / "tool/recovery-files").read_text().splitlines()
    require(paths == sorted(set(paths)), "Expected sorted, unique verifier inputs")
    for name in paths:
        path = ROOT / name
        require(path.is_file() and path.resolve() == path and path.is_relative_to(ROOT)
                and re.fullmatch(r"[\w./-]+", name) and not name.startswith("/"),
                f"Invalid verifier input: {name!r}")
    return paths


def crate(path, entry):
    """Read notices from the exact registry download, not a working tree."""
    require(digest(path) == entry["checksum"], f"Wrong locked crate: {path.name}")
    notices = {}
    metadata = None
    with tarfile.open(path, "r:gz") as archive:
        for member in archive:
            if not member.isfile():
                continue
            name = Path(member.name).relative_to(path.stem)
            require(".." not in name.parts, f"Unexpected crate path in {path.name}")
            if str(name) == "Cargo.toml":
                metadata = tomllib.loads(archive.extractfile(member).read().decode())["package"]
            if NOTICE.match(name.name) or "licenses" in name.parts:
                text = archive.extractfile(member).read().decode()
                require(text.strip() and str(name) not in notices, f"Invalid notice in {path.name}")
                notices[str(name)] = text
    require(metadata and metadata["name"] == entry["name"] and metadata["version"] == entry["version"]
            and metadata.get("license") and any(re.match(r"^(licen[cs]e|copying|unlicense)", n, re.I)
                                                for n in notices), f"Check license for {path.name}")
    return {"archive": path.name, "sha256": entry["checksum"], "license": metadata["license"],
            "notices": sorted(notices)}, notices


def build_wasm(src, env):
    sysroot = subprocess.check_output(
        ["guix", "build", "--no-grafts", "-e",
         "(@ (gnu packages rust) rust-sysroot-for-wasm32-unknown-unknown)"],
        cwd=src, env=env, text=True).strip()
    registry = (Path(env["CARGO_HOME"]) / "registry/src").resolve()
    # The Worker carries the verifier and its source in the same upload.
    # Optimize for size without changing the native peer profile.
    flags = (f"--sysroot={sysroot} --remap-path-prefix={registry}=/cargo/src "
             "-C linker=lld -C link-arg=--max-memory=67108864 -C strip=symbols")
    wasm = Path(env["CARGO_TARGET_DIR"]) / "wasm32-unknown-unknown/release/lalia_core.wasm"
    for feature in ("browser-rekey", "recovery-worker"):
        # ring's freestanding wasm32 C uses Clang's resource headers,
        # never the build host's libc from Guix's C_INCLUDE_PATH.
        subprocess.run(["guix", "shell", "-m", "manifest.scm", "lld", "clang", "--",
                        "env", "-u", "C_INCLUDE_PATH", "-u", "CPATH",
                        "cargo", "rustc", "--frozen", "--release", "--target", "wasm32-unknown-unknown",
                        "-p", "lalia-core", "--no-default-features", "--features", feature,
                        "--lib", "--crate-type", "cdylib"], cwd=src, check=True,
                       env=dict(env, CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=flags,
                                CARGO_PROFILE_RELEASE_OPT_LEVEL="s", CARGO_PROFILE_RELEASE_LTO="fat",
                                CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1"))
        if feature == "browser-rekey":
            shutil.copyfile(wasm, wasm.with_name("lalia_rekey.wasm"))
    return wasm.resolve(strict=True)


def check_sign_in(wasm, work, target):
    # Exercise the staged verifier against the native app's independent
    # test fixture. These development checks run from the full checkout;
    # recipient builds need only the verifier's offered dependencies.
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), LALIA_RECOVERY_WASM=str(wasm),
               LALIA_RECOVERY_AUTHORITY=str(target / "debug/examples/recovery-authority"),
               LALIA_SIGN_IN=str(work / "sign-in.json"))
    cargo = ["guix", "shell", "-m", "manifest.scm", "--", "cargo"]
    for command in [
        [*cargo, "build", "--frozen", "-p", "lalia-core", "--features", "hpke", "--example", "recovery-authority"],
        [*cargo, "test", "--frozen", "-p", "lalia-core", "--lib", "--", "--ignored", "--exact",
         "roster::signin::tests::service::sign_in_fixture"],
        ["node", "--test", "cloudflare/tests/recovery-sign-in.mjs"],
    ]:
        subprocess.run(command, cwd=ROOT, env=env, stdout=sys.stderr, check=True)


def prepare(output, work, supplied):
    paths = inputs()
    src = work / "source"
    for name in paths:
        target = src / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, target)
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    if output is None:
        # Local checks share the developer's dependency cache, but never
        # read a project source that the recipient would not receive.
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        wasm = build_wasm(src, dict(os.environ, CARGO_HOME=str(home), CARGO_TARGET_DIR=str(target)))
        check_sign_in(wasm, work, target)
        print(wasm)
        return
    lock = tomllib.loads((src / "Cargo.lock").read_text())
    locked = {f"{p['name']}-{p['version']}.crate": p for p in lock["package"]
              if p.get("source") == "registry+https://github.com/rust-lang/crates.io-index"}
    cache = work / "cargo-home"
    registry = cache / "registry"
    shutil.copytree(home / "registry/index" / INDEX, registry / "index" / INDEX)
    archives = registry / "cache" / INDEX
    archives.mkdir(parents=True)
    env = {key: os.environ[key] for key in ("HOME", "PATH", "TMPDIR", "CARGO_BUILD_JOBS",
            "GUIX_LOCPATH", "GUIX_DAEMON_SOCKET") if key in os.environ}
    env.update(CARGO_TARGET_DIR=str(work / "target"), CARGO_HOME=str(cache))

    def run(*cmd, environment=env):
        return subprocess.check_output(cmd, cwd=src, env=environment, text=True).strip()

    if supplied:
        # The recipient's host supplies registry metadata only. Cargo must
        # build with the downloads in the offer, not a populated source tree.
        for path in supplied.glob("*.crate"):
            require(path.name in locked and digest(path) == locked[path.name]["checksum"],
                    f"Unexpected dependency: {path.name}")
            shutil.copyfile(path, archives / path.name)
    guix = ("guix", "shell", "-m", "manifest.scm", "--")
    # Cargo also resolves host-specific dependencies when cross-compiling.
    tree = run(*guix, "cargo", "tree", "--frozen", "--target", "wasm32-unknown-unknown",
               "--target", "x86_64-unknown-linux-gnu",
               "-p", "lalia-core", "--no-default-features", "--features", "recovery-worker,browser-rekey",
               "--edges", "normal,build", "--prefix", "none", "--format", "{p}",
               environment=env if supplied else dict(env, CARGO_HOME=str(home)))
    selected = set()
    for line in tree.splitlines():
        if not line or (line.startswith("lalia-core ") and line.endswith(f"({src}/backend/core)")):
            continue
        record = re.fullmatch(r"([\w-]+) v([\w.+-]+)(?: \(proc-macro\))?(?: \(\*\))?", line)
        require(record, f"Unexpected Cargo input: {line}")
        selected.add(f"{record[1]}-{record[2]}.crate")
    require(selected and selected <= locked.keys(), "Unexpected verifier dependencies")
    if supplied:
        require(selected == {p.name for p in archives.iterdir()}, "Wrong set of supplied crates")

    output.mkdir()
    packages = []
    terms = ["Lalia recovery verifier — third-party Rust notices"]
    for name in sorted(selected):
        path = archives / name
        if not supplied:
            shutil.copyfile(home / "registry/cache" / INDEX / name, path)
        package, texts = crate(path, locked[name])
        packages.append(package)
        terms.append(f"\n=== {path.stem} ({package['license']}) ===")
        for label in package["notices"]:
            terms.append(f"\n--- {label} ---\n{texts[label]}")
        shutil.copyfile(path, output / name)

    runtime, text = runtime_notices()
    terms.append(text)
    wasm = build_wasm(src, env)
    require(wasm == work / "target/wasm32-unknown-unknown/release/lalia_core.wasm",
            "Unexpected verifier build output")
    rekey = wasm.with_name("lalia_rekey.wasm")
    for module in (wasm, rekey):
        for path in (work, home, Path.home()):
            require(os.fsencode(path) not in module.read_bytes(), "Unmapped local path in Wasm")
        shutil.copyfile(module, output / module.name)
    notices = output / "RUST-NOTICES.txt"
    notices.write_text("\n".join(terms) + "\n")
    index = {
        "inputs": {name: digest(src / name) for name in paths},
        "rustc": run(*guix, "rustc", "--version", "--verbose"),
        "cargo": run(*guix, "cargo", "--version"),
        "runtime": runtime,
        "packages": packages, "wasmSHA256": digest(wasm), "rekeySHA256": digest(rekey),
        "noticesSHA256": digest(notices),
    }
    (output / "index.json").write_text(json.dumps(index, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("output", nargs="?", type=Path, help="new directory outside the checkout")
    mode.add_argument("--wasm-only", action="store_true", help="local verifier check with cached crates")
    parser.add_argument("--supplied", type=Path, help="cargo/ in an extracted source offer")
    args = parser.parse_args()
    require(not args.wasm_only or not args.supplied, "Use --supplied with an output directory")
    directory = args.output.resolve() if args.output else None
    require(not directory or not directory.is_relative_to(ROOT), "Build outside the checkout")
    tmp = Path(os.environ["TMPDIR"]).resolve()
    require(not tmp.is_relative_to(ROOT), "Set TMPDIR outside the checkout")
    with tempfile.TemporaryDirectory(dir=tmp, prefix="recovery-source-") as folder:
        prepare(directory, Path(folder), args.supplied)
