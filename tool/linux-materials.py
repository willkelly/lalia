#!/usr/bin/env python3
"""Collect Linux release sources and notices. See doc/linux-materials.md."""

import argparse
import ast
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.parse
import urllib.request

import yaml
from packaging.licenses import InvalidLicenseExpression, canonicalize_license_expression


ROOT = Path(__file__).resolve().parents[1]
STORE = Path("/gnu/store")
LINUX = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
NOTICE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|patents)(?:$|[-_.])", re.I)
NPM_NOTICE = re.compile(r"^(licen[cs]e|copying|copyright|notice|third[-_ ]?party)", re.I)
TERMS = re.compile(r"^(licen[cs]e|copying|unlicense)(?:[-_.][\w.-]+)?$", re.I)
FRAMEWORK = "ff37bef603469fb030f2b72995ab929ccfc227f0"
ICON_LICENSE = "be698262aecd042c0de6f886cc0af622f8def446462026992cc530275d8a9e74"

# Crate SHA-256 -> workspace commit for omitted notices. Automerge's
# published VCS commit is unavailable. The rust/automerge-0.12.0 tag
# matches every packaged source file, including Cargo.toml.orig.
WORKSPACE_NOTICES = {
    "2fb849130973a7808a167887f56b1e8bdc36b9b541542602dcb337f34aecf47b":
        "1755d0dbd9a467cb849cf08a5c86e207835f5533",
}
# iroh and iroh-relay 1.7.0 ship only the additional Tailscale
# BSD-3-Clause notice, not their own MIT and Apache-2.0 texts.
PARTIAL_NOTICES = {
    "1a77268a1eee8cc08d4379f5ec1fb141ed801e8d3b002cd2eaa339505dcb0359",
    "36c6094088fb626a7019c419a4fff6ee53d99aeab06146d3df173ec2c5e962aa",
}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def checksum(path, algorithm):
    with path.open("rb") as f:
        return hashlib.file_digest(f, algorithm).hexdigest()


def sha256(path):
    return checksum(path, "sha256")


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def save(path, obj):
    write(path, (json.dumps(obj, sort_keys=True, indent=2) + "\n").encode())


def inventory(root):
    return "".join(f"{sha256(path)}  {path.relative_to(root)}\n"
                   for path in sorted(root.rglob("*"))
                   if path.is_file() and path != root / "SHA256SUMS").encode()


def cargo_graphs(env):
    """Include host tools and workspace test dependencies on both Linux targets."""
    graphs = {}
    archives = set()
    for target in LINUX:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--format-version=1", "--frozen", "--all-features",
             "--filter-platform", target],
            env=env))
        graphs[target] = metadata["resolve"]
        for p in metadata["packages"]:
            if p["source"] is not None:
                require(p["source"] == CRATES_IO, f"Unexpected Cargo source: {p['source']}")
                archives.add(f"{p['name']}-{p['version']}.crate")
    require(archives, "Empty Linux dependency graph")
    return graphs, archives


def index_path(name):
    name = name.lower()
    require(re.fullmatch(r"[a-z0-9_-]+", name), f"Invalid crate name: {name}")
    if len(name) <= 2:
        return Path(str(len(name)), name)
    if len(name) == 3:
        return Path("3", name[0], name)
    return Path(name[:2], name[2:4], name)


def cargo_index(cache, packages):
    """Cargo resolves the complete lock even when it builds only one target.
    Export only locked public JSON records, never a cache file or its headers.
    """
    rows = {}
    for p in packages:
        name, version = p["name"], p["version"]
        path = index_path(name)
        data = (cache / path).read_bytes()
        require(data.startswith(b"\x03\x02\0\0\0") and data.endswith(b"\0"),
                f"Unknown Cargo index format: {name}")
        fields = data[5:-1].split(b"\0")
        matches = [row for ver, row in zip(fields[1::2], fields[2::2], strict=True)
                   if ver == version.encode()]
        require(len(matches) == 1, f"Missing or duplicate Cargo record: {name} {version}")
        record = json.loads(matches[0])
        require((record["name"], record["vers"], record["cksum"]) ==
                (name, version, p["checksum"]), f"Wrong Cargo index entry: {name} {version}")
        rows.setdefault(path, []).append(json.dumps(record, sort_keys=True))
    return {path: ("\n".join(lines) + "\n").encode() for path, lines in rows.items()}


def check_pub_config(directory, cache, lock):
    """A successful resolution must use the recipient's copies of the locked packages."""
    require((directory / "pubspec.lock").read_bytes() == lock, f"Restored {directory.name} lock changed")
    config = json.loads((directory / ".dart_tool/package_config.json").read_bytes())
    roots = {p["name"]: p["rootUri"] for p in config["packages"]}
    for name, package in yaml.safe_load(lock)["packages"].items():
        if package["source"] == "hosted":
            path = cache / "hosted/pub.dev" / f"{name}-{package['version']}"
            # Dart leaves '+' in build metadata unescaped, unlike Path.as_uri().
            uri = urllib.parse.urlsplit(roots.get(name, ""))
            require(uri.scheme == "file" and not (uri.netloc or uri.query or uri.fragment)
                    and urllib.parse.unquote(uri.path) == str(path),
                    f"Wrong restored {directory.name} package: {name}")


def check_pub_sources(home, sdk, tools_lock):
    # Run Dart directly: the Flutter launcher can refresh its own dependencies
    # before honoring the application's --offline flag.
    sdk = sdk.resolve()
    cache = home / "pub"
    env = dict(os.environ, FLUTTER_ROOT=str(sdk), PUB_CACHE=str(cache), DART_SUPPRESS_ANALYTICS="true")
    for source, lock in ((sdk / "packages/flutter_tools", tools_lock),
                         (ROOT / "app", (ROOT / "app/pubspec.lock").read_bytes())):
        directory = home / source.name
        directory.mkdir()
        (directory / "pubspec.lock").write_bytes(lock)
        shutil.copyfile(source / "pubspec.yaml", directory / "pubspec.yaml")
        subprocess.run([sdk / "bin/cache/dart-sdk/bin/dart", "pub", "get", "--offline", "--enforce-lockfile"],
                       cwd=directory, check=True, env=env, stdout=sys.stderr)
        check_pub_config(directory, cache, lock)


def check_registry_sources(out, graphs, *, linked_sdk=None):
    # Exercise the recipient's actual restore command without the builder's
    # downloaded crates, extracted sources or compiled artifacts.
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        home = Path(tmp).resolve() / "deps"
        options = ["--download"] if linked_sdk else []
        subprocess.run([sys.executable, ROOT / "tool/linux-restore.py", *options, out, home], check=True)
        sources = home / "sources" if linked_sdk else out
        if linked_sdk:
            check_pub_sources(home, linked_sdk, (out / "flutter/tools.lock").read_bytes())
        env = dict(os.environ, CARGO_HOME=str(home / "cargo"), CARGO_TARGET_DIR=str(home / "target"))
        env.pop("CARGO_BUILD_BUILD_DIR", None)
        actual, selected = cargo_graphs(env)
        require(graphs == actual and selected == {f.name for f in (sources / "cargo").glob("*.crate")},
                "Restored Linux Cargo graph differs from build")
        subprocess.run(["cargo", "test", "--workspace", "--no-run", "--frozen"], env=env, check=True)


def registry(selected):
    """Linux Cargo workspace and the complete Flutter lock."""
    remaining = selected.copy()
    for package in tomllib.loads(Path("Cargo.lock").read_text())["package"]:
        name, version = package["name"], package["version"]
        if "source" not in package:
            require(name in ("lalia", "lalia-core", "lalia-sim", "lalia-voice"), f"Unknown local crate: {name}")
            continue
        require(package["source"] == CRATES_IO, f"Unexpected Cargo source: {package}")
        file = f"{name}-{version}.crate"
        if file in remaining:
            remaining.remove(file)
            yield "cargo", file, package["checksum"], f"https://static.crates.io/crates/{name}/{file}"
    require(not remaining, f"Cargo inputs missing from lock: {sorted(remaining)}")
    yield from pub_archives(Path("app/pubspec.lock").read_bytes())


def pub_archives(lock):
    for name, package in yaml.safe_load(lock)["packages"].items():
        desc = package["description"]
        if package["source"] == "sdk" and desc == "flutter":
            continue
        require(package["source"] == "hosted" and desc["url"] == "https://pub.dev"
                and desc["name"] == name, f"Unexpected pub source: {package}")
        file = f"{name}-{package['version']}.tar.gz"
        yield "pub", file, desc["sha256"], f"https://pub.dev/api/archives/{file}"


def registry_links(selected, npm, *, tools=None):
    """Bind each recipient filename to the URL and digest from the lockfiles."""
    links = {f"{kind}/{file}": dict(url=url, sha256=digest)
             for kind, file, digest, url in registry(selected)}
    if tools is not None:
        for kind, file, digest, url in pub_archives(tools):
            path = f"{kind}/{file}"
            if path in links:
                require(links[path] == dict(url=url, sha256=digest), f"Conflicting pub source: {file}")
            else:
                links[path] = dict(url=url, sha256=digest, package=f"{file} (Flutter tool only, not shipped)")
    for digest, (url, name, version, _) in npm.items():
        links[f"npm/{digest}.tgz"] = dict(url=url, sha512=digest, package=f"{name}@{version}")
    return (json.dumps(links, sort_keys=True, indent=2) + "\n").encode()


def download(cache, kind, file, digest, url):
    algorithm = "sha512" if kind == "npm" else "sha256"
    require(Path(file).name == file and re.fullmatch("[a-f0-9]+", digest)
            and len(digest) == 2 * hashlib.new(algorithm).digest_size,
            f"Bad lock entry: {file}")
    path = cache / kind / file
    if kind == "cargo" and not path.exists():
        cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
        path = next((cargo / "registry/cache").glob(f"index.crates.io-*/{file}"), path)
    if kind == "npm" and not path.exists():
        root = Path(os.environ.get("npm_config_cache", Path.home() / ".npm"))
        cached = root / "_cacache/content-v2/sha512" / digest[:2] / digest[2:4] / digest[4:]
        if cached.is_file():
            path = cached
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".part")
        with urllib.request.urlopen(url) as response, tmp.open("wb") as f:
            shutil.copyfileobj(response, f)
        require(checksum(tmp, algorithm) == digest, f"Wrong download digest: {url}")
        tmp.replace(path)
    require(checksum(path, algorithm) == digest, f"Wrong cache digest: {path}")
    return path


def git_cache(cache, url, rev):
    require(url.startswith("https://") and re.fullmatch("[a-f0-9]{40}", rev),
            f"Unpinned Git source: {url}@{rev}")
    repo = cache / "git" / rev
    if not repo.exists():
        run("git", "init", "-q", "--bare", repo)
    refs = run("git", "-C", repo, "for-each-ref", "--format=%(objectname)", "refs/heads/source")
    if not refs:
        run("git", "-C", repo, "fetch", "--depth=1", "--no-tags", url, f"{rev}:refs/heads/source")
    require(run("git", "-C", repo, "rev-parse", "refs/heads/source") == rev, f"Wrong revision: {repo}")
    return repo


def license_file(path):
    return (TERMS.match(path.name) and path.suffix.lower() not in {".rs", ".dart", ".py", ".json"}
            and path.is_file() and bool(path.read_bytes().strip()))


# SHA-256 of the entire normalized license body, not just a title or a
# sentence. Reviewed examples: serde LICENSE-MIT, Roboto-LICENSE.txt (with
# and without the standard appendix), characters and file LICENSE (Google
# LLC vs Inc.). Unknown variants deliberately go to a person.
TEXTS = {
    "56959050891f7b737ac4e803051170c7197f02df73d80bd9a78d968e305bf558": "MIT",
    "948703bcf1cb4a2dafd21676dd01e40a58fe21bd9b425c000b9070eccb441092": "Apache-2.0",
    "95cef6332b35354c12f9d666ab9ff47002e6f7ef937924896882b2e0cdb7a0d6": "Apache-2.0",
    "64dbc3aba3182a59f5636cc09ad15660b5b5aca6d6f57de1cea2a67386f270e8": "BSD-3-Clause",
    "98fbd586372c22ed6ebb52f48c8a97ed944f908f521f7fb5c2fa6866b8983d41": "BSD-3-Clause",
    # Better Auth, tsyringe, cookie, fsevents and the youch family
    # (quotation marks, punctuation, Markdown headings and attributions).
    "42f90efca591de04250b68501711d4945dfc2aa7d2aa3dc08a863772e7ddf945": "MIT",
    "d35ebc01e61c9003e90461fa6d11a88877be9eaf9aa87da5e815a58d656a5937": "MIT",
    "8f315fbea836c8c3993ba82a2a63fef56425d33aebbe156a58154cab9b14122b": "MIT",
    "76e927b022ded02a1f4a736c8516b0bb7a9b8f889d26ff579ab0f2bb6b8f746a": "MIT",
    "d4e747269788b8b1f622e1b8b4b05d66ab39c0586232e06e200e225108b8e9f4": "MIT",
    "f2e62f4279826482a3dd8bfc01a97d24f04c7c0daf2454cb867c613913af356e": "MIT",
    "91ba43c8040d847c3737d7c4c90126fe5196a003cbc79f7bd9553b31680ee88d": "MIT",
    # Sharp, detect-libc, Playwright and reflect-metadata (list markers
    # and appendix boilerplate); asn1js and source-map-js.
    "a2b4da8da23c12929e93d0b2932046a3afd62a3d3f55e41392d1d0b6446febcd": "Apache-2.0",
    "681070e146ff26afd1e11f1a10bbfa9c0d07ff616baf4f405b77da2e0f02b593": "Apache-2.0",
    "19c4bfcf86e6548f21f93fdc5c2e98f38b4df45cdfa1dabda5d3991395cf9582": "Apache-2.0",
    "b53bbcc3efa2773fa9c04ffce4d1841b5b1cf0e9cb473a5e59202dfbde898e70": "Apache-2.0",
    "ce0b2e162dfc5b2818398640b297d9a1e14d17ad7d9f80f486046708078c2e85": "BSD-3-Clause",
    "aa99732b7286d06b742b16a2f4be52c9005944cc4b9bd020a9b3dfacbea96f23": "BSD-3-Clause",
    # Cargo Apache appendices with the authors filled in: n0 (2023,
    # 2025 and 2026), noq, futures, toml, zerocopy and individual crates.
    "910297d43d546d5f4eebc1f06d6e8aa5790cd1ff78cc3a191306fe95378c7c45": "Apache-2.0",
    "f65bcbf48f1eadaca7c345c2809337a6c7cce05886abdc8679d1895fbb93028b": "Apache-2.0",
    "337e6194764dd4b870a691f8c643be76ad4dcfa688ff12418fe325e39648c1db": "Apache-2.0",
    "45c52f3697ae117faa88703cb41654d19c74a6d5e036a56406e23fd70ec5e8b0": "Apache-2.0",
    "6be5d5abf8413394e3d357d8a7f6203878cea978b1339bfc1176cad871b36f46": "Apache-2.0",
    "92c129ed5f9a8efebf43a36073778dc3d845d082cb8b85f61ae361498048b6f1": "Apache-2.0",
    "2bc53fcc5f9e6ded39a30bbdfd18c9c0322128e0d9380d13faa0238468aad220": "Apache-2.0",
    "7f635d812dd21fe20f8dec54a231d957875afe027ec4e2f867f0f1f6e865c0ec": "Apache-2.0",
    "5975043b118862fa700e2ac986f728f739cbaf3248c04d04e1ac11dd592527d1": "Apache-2.0",
    "7467b21f61280783a1035fc55b43f30adb1cb42fee4eb7d3575eaa7db5cf866b": "Apache-2.0",
    "8628c5c2a2fc21ae70a38f2b0b2a0aa9170b72d210e3f58be2f2f1ed65b83b6d": "Apache-2.0",
    "e5fcfab168c46a2725fcc40c98e9370c484fe8c1dbc430921a297566553d51b7": "Apache-2.0",
    "0285e2435f271151ba713ada143a6e7949bcdc9fb320c429468af3c1e428f8dc": "Apache-2.0",
    "9adb1f77f4c0e26bff45c976958309e196f740721bcb306567b3daa49eb130cc": "Apache-2.0",
    "de6f8c9335abe12aad7a472d702e01062f46e6068aff26838e4b92332f6ea93e": "Apache-2.0",
    "b565c99c0dec1fa4c42b7ad6a70323e3b6a42a637e79d5a29b0e4cc9be4c1504": "Apache-2.0",
    "a7c174f82bdce29705d7cf827a52becf01dd5891df980b9fb093486d00bc8a6a": "Apache-2.0",
    "3c53214b60b4e342de250a6c8193e5c333be95fd567d8d9ff41c927b1212ee03": "Apache-2.0",
    "528f7b493cf24bb0e10a248d2bdaa8b0dd30cc9ea71b92947ec01c45cc2f735c": "Apache-2.0",
    "c1e72f0ad770d57329046adc46ab3726b1518c2ac4d1d557f6933c56e0825517": "Apache-2.0",
    "12af163668b913f54fe16c5d9b26a0e9596c4d1c5746ab005b2bd313a3e89127": "Apache-2.0",
    # adler2 links directly to the license rather than the license directory.
    "444a2bd1b2c0544f2c3b255e2cdaa4172cc5196ce52bc0b3ddd483275d6460a8": "Apache-2.0",
    # dalek, num_enum, Speex/SpeexDSP, zstd (Rust, bindings, C, legacy).
    "e67a28b98bc45809b4963df778c62512492386503bfb2d148039abcf2d3525a7": "BSD-3-Clause",
    "b5defbb39970930556b910de592185136c985b2cc7e79066ba3a8d963779d013": "BSD-3-Clause",
    "b4fff56882748067ee56f7477e1ef79bdd9234f1abc7b816807ef588e992d7bf": "BSD-3-Clause",
    "13a8328d11d6ae7d6ad7d573702a8530eb14b579cb5b4c1588f065067f479265": "BSD-3-Clause",
    "cc70abe3efe7fea788ec7d8c77f16da6a058af2fe3cbf3e029ee99017d260205": "BSD-3-Clause",
    "9c33ae43471d3812b84e44f5e997c2fa4d39c2366a534fd1c705535ab16bcf95": "BSD-3-Clause",
    "1f8b491a77f5505998cd02c1050e127b068a6ab8079005601201dfa10d22db66": "BSD-2-Clause",
    # SDL2 (not sdl12-compat, which adds dr_mp3 terms) and ICU4X.
    "e55faa763bcd59bae623300f4a73de60a6059b2bd745560b262989ed1691ee5f": "Zlib",
    "94356e3452517df35cf07075fed0cc8cff764dee05f417cc0c92a2b4398aec0b": "Unicode-3.0",
    # picocolors, semver, hyper-rustls, tslib, spez, zerocopy,
    # aho-corasick, async_io_stream and @speed-highlight/core.
    "634c0ad9d83592830a529fadd5ea45feb11c88ed032019fc6de67f7eb93468f8": "ISC",
    "588043e9c73a719dd46dbff3e5f2549662962cb56dbdbba243bc175ca84c41f7": "ISC",
    "190735d9abd58392435fc8b3d5da51b31dc403ca221f27de6ad908a7d4a669ba": "ISC",
    "08e6cbaeaf49ec3bb90e15e4f5a18c018eae23c7a1431f60f6a2f32306cdb707": "0BSD",
    "9cfaa5ac665fb4cb19de314fe96356fe23f4de67c0f78d2b0d6bb81d1069989f": "BSD-2-Clause",
    "6da0540db2331ad4862fe55990edc00a94df710cedcace9d27876788c4b61da0": "BSD-2-Clause",
    "6cd6bc138f2d97f904f072ba438aa802e81d3c24f9783b398f148031dfe12aff": "Unlicense",
    "a077edd57812eb6723644b47763dbf1c7f51844d518c4bf6ec21a11e7d5a287d": "Unlicense",
    "3de3b5118df8d74984d5d56a03ca27484aae85fac8339e6c9faa8b5c4e69460c": "CC0-1.0",
    # The locked netlink crates declare MIT but include a bug-reporting
    # clause. Identify the text without treating it as an automatic pass.
    "c59f47fec8115c6464d7a69725fba98f960661ce000a2d38ac67eab01466f576": "MITNFA",
    # FFmpeg and gst-libav COPYING files. The grant (e.g. "or later")
    # cannot be inferred from a copy of the license itself.
    "62534a357cdd76a6867b38e4de3217187fdfa9dcc19362698b89afb265b05a37": "GPLv2",
    "c3a125c23e73c581af46008b52a157ed5a9186ec51a765a6bee060cee40ab576": "GPLv2",  # PulseAudio
    "13e61ba5071e671e299fb8dec45a6786c3c6aa4efef1dc3c7c772f16dfb69cf3": "GPLv3",
    "318a2e10cd4abf16f3de0e264e0f8a8c254c96d3cd981ed0bf1a1e3df4879456": "LGPLv2.1",
    "d50f2c0ea4aa4586b44afa514567af7ce639e3b5b819a7ff427912fe8ed69ac6": "LGPLv2.1",
    "adc6f64bc06dd6023c07e60c7d5f85812f1e0a9fa56ebbee6825fe6aacda9ab5": "LGPLv3",
}
AUTOMATIC = {"MIT", "Apache-2.0", "BSD-3-Clause", "BSD-2-Clause", "0BSD", "ISC",
             "CC0-1.0", "Unlicense", "Zlib", "Unicode-3.0"}


def identify(path):
    if path.name == "LICENSE.queue.txt" and sha256(path) == runpy.run_path(
            ROOT / "tool/linux-notices.py")["QUEUE_NOTICE"]:
        return "BSD-2-Clause-Views"
    lines = path.read_text(errors="replace").lower().splitlines()
    while lines and (not lines[0].strip() or lines[0].strip().startswith("copyright ")
                     or lines[0].strip() in ("mit license", "the mit license (mit)")):
        lines.pop(0)
    text = " ".join(" ".join(lines).replace("https://", "http://").split())
    return TEXTS.get(hashlib.sha256(text.encode()).hexdigest(), "unrecognized")


def guix_id(name):
    match = re.fullmatch(r"([AL]?GPL) (\d(?:\.\d)?)(\+?)", name)
    if match:
        version = match[2] if "." in match[2] else match[2] + ".0"
        return f"{match[1]}-{version}-{'or-later' if match[3] else 'only'}"
    return {"Expat": "MIT", "Modified BSD": "BSD-3-Clause", "FreeBSD": "BSD-2-Clause",
            "ASL 2.0": "Apache-2.0", "MPL 2.0": "MPL-2.0", "MPL 1.1": "MPL-1.1"}.get(name, name)


def assess(target, kind, declaration):
    """Accept only known texts and declarations. A simple OR permits a choice."""
    files = [f for f in target.rglob("*") if license_file(f)]
    texts = {identify(f) for f in files}
    if kind == "pub" and not declaration and len(texts) == 1 and texts <= AUTOMATIC:
        declaration = next(iter(texts))
    details = f"{declaration or 'unknown'}; texts: {', '.join(sorted(texts)) or 'missing'}"
    if not files or (kind != "guix" and not any(f.parent == target for f in files)):
        return details, "missing package license text"
    if kind in ("pub", "cargo") and (target / "ATTRIBUTION.txt").is_file():
        reason = "review adapted components" if kind == "cargo" else "review separate data or documentation terms"
        return details + "; see ATTRIBUTION.txt", reason
    if not isinstance(declaration, str) or not declaration.strip():
        return details, "unknown or ambiguous license declaration"
    try:
        # Historical Cargo notation for dual licensing.
        expression = declaration.replace("/", " OR ") if kind == "cargo" else declaration
        normalized = canonicalize_license_expression(expression)
    except InvalidLicenseExpression:
        return details, "unknown or ambiguous license declaration"
    tokens = set(normalized.replace("(", " ").replace(")", " ").split())
    ids = tokens - {"AND", "OR"}
    if not ids <= AUTOMATIC:
        return details, "review terms and compatibility with linked components"
    if len(texts) == 1 and texts < ids and "OR" in tokens and "AND" not in tokens:
        details += f"; using {next(iter(texts))}"
    elif ids != texts:
        return details, "license text missing, additional or different from declaration"
    if kind == "cargo" and (target / "LICENSE.supplement").is_file():
        choice = identify(target / "LICENSE.supplement")
        return f"{details}; using {choice} supplied by Lalia (see origin.txt)", "review supplemental text and attribution"
    return details, None


def review_entry(target, source, details, reason):
    evidence = [(str(p.relative_to(target)), sha256(p)) for p in sorted(target.rglob("*")) if p.is_file()]
    digest = hashlib.sha256(json.dumps([source, evidence]).encode()).hexdigest()
    return {"inputs": digest, "issue": f"{reason}: {details}", "resolution": ""}


def check_reviews(notices, issues, directory):
    """A decision applies only to the same component, inputs and finding."""
    previous = json.loads((directory / "REVIEW.json").read_text()) if directory else {}
    pending = []
    for name, entry in issues.items():
        record = previous.get(name, {})
        resolution = record.get("resolution")
        if (isinstance(resolution, str) and resolution.strip()
                and record == dict(entry, resolution=resolution)):
            entry["resolution"] = resolution
            extra = directory / "supplements" / name
            if extra.is_dir():
                shutil.copytree(extra, notices / "supplements" / name)
        else:
            pending.append(name)
    save(notices / "REVIEW.json", issues)
    require(not pending, f"{len(pending)} unresolved license reviews; see {notices}/REVIEW.json")


# These exact archives omit license files. All six offer MIT.
MISSING_TERMS = {
    "genawaiter-0.99.1": "c86bd0361bcbde39b13475e6e36cb24c329964aa2611be285289d1e4b751c1a0",
    "genawaiter-macro-0.99.1": "0b32dfe1fdfc0bbde1f22a5da25355514b5e450c33a6af6770884c8750aedfbc",
    "genawaiter-proc-macro-0.99.1": "784f84eebc366e15251c4a8c3acee82a6a6f427949776ecb88377362a9621738",
    "binary-merge-0.1.2": "597bb81c80a54b6a4381b23faba8d7774b144c94cbd1d6fe3f1329bd776554ab",
    "enum-assoc-1.4.2": "378cfad7ff892555026001b3bb6c2becb98f0aafcd7ddccd5dfa506977f17c8a",
    "inplace-vec-builder-0.1.1": "cf64c2edc8226891a71f127587a2861b132d2b942310843814d5001d99a1d307",
}


def crate_supplement(target, crate, digest, info):
    # The digest binds the original author credit, not a copyright claim.
    authors = info.get("authors", [])
    declaration = info.get("license")
    if crate == "genawaiter-0.99.1":
        matches = declaration == "MIT" and authors == ["John Simon <john@whatisaph.one>"]
    else:
        matches = declaration in ("MIT OR Apache-2.0", "MIT/Apache-2.0")
    require(digest == MISSING_TERMS[crate] and matches and len(authors) == 1,
            f"{crate} supplement differs from crate or Cargo.toml metadata")
    text = ROOT / "tool/notice-supplements/MIT.txt"
    require(identify(text) == "MIT", "Invalid supplemental MIT text")
    write(target / "LICENSE.supplement", text.read_bytes())
    alternative = ""
    if declaration != "MIT":
        apache = ROOT / "app/fonts/Roboto-LICENSE.txt"
        require(identify(apache) == "Apache-2.0", "Invalid supplemental Apache-2.0 text")
        write(target / "LICENSE-APACHE", apache.read_bytes())
        alternative = (f"Lalia also supplies LICENSE-APACHE for the Apache-2.0 alternative\n"
                       f"from lalia.tar.gz, {apache.relative_to(ROOT)} (SHA-256 {sha256(apache)}).\n")
    write(target / "origin.txt", (
        f"{crate}.crate SHA-256: {digest}\n"
        f"Author (Cargo.toml package.authors): {authors[0]}\n\n"
        "The crate omits a license file. Lalia supplies the standard MIT text\n"
        f"in LICENSE.supplement based on Cargo.toml package.license = \"{declaration}\".\n"
        f"Text source: lalia.tar.gz, {text.relative_to(ROOT)} (SHA-256 {sha256(text)}).\n"
        f"{alternative}"
    ).encode())


def check_adaptation_features(target, tree):
    # The all-features source graph includes code disabled in the two
    # shipping drivers. Check the feature statements in their credits
    # against the normal build, not the test or build dependencies.
    disabled = {"tower": {"load"}, "zlib-rs": {"std", "avx512"}}
    seen = set()
    for line in tree.splitlines():
        if not line:  # Cargo separates workspace roots with a blank line.
            continue
        package, features = line.removesuffix(" (*)").rsplit("|", 1)
        name = package.split()[0]
        if name in disabled:
            require(not disabled[name].intersection(features.split(",")),
                    f"Review changed {name} features for {target}")
            seen.add(name)
    require(seen == disabled.keys(), f"Missing adaptation feature evidence for {target}")


def adaptation_notices(target, key, digest, pins):
    credit = ROOT / "tool/notice-supplements" / Path(key).with_suffix(".txt")
    sources = {"ATTRIBUTION.txt": credit, "adaptations/LICENSE-APACHE": ROOT / "app/fonts/Roboto-LICENSE.txt"}
    for name, expected in pins["adaptations"](key, digest).items():
        data = sources[name].read_bytes()
        require(hashlib.sha256(data).hexdigest() == expected, f"Changed adaptation notice: {key}/{name}")
        write(target / name, data)


def registry_notices(archive, kind, target, cache):
    """Read only regular members. Never extract a downloaded tree over the host."""
    info = {}
    prefix = None
    with tarfile.open(archive) as tar:
        for member in tar:
            path = Path(member.name)
            require(not path.is_absolute() and ".." not in path.parts, f"Invalid path: {path}")
            if not member.isfile():
                continue
            if kind == "cargo":
                path = path.relative_to(archive.stem)
                if path == Path("Cargo.toml"):
                    info = tomllib.loads(tar.extractfile(member).read().decode())["package"]
            elif kind == "npm":
                # npm strips one directory, normally "package" but e.g.
                # some platform-specific tarballs use "node".
                prefix = prefix or path.parts[0]
                require(len(path.parts) > 1 and path.parts[0] == prefix,
                        f"Unexpected npm archive layout: {path}")
                path = path.relative_to(prefix)
                if path == Path("package.json"):
                    info = json.load(tar.extractfile(member))
            elif path == Path("pubspec.yaml"):
                info = yaml.safe_load(tar.extractfile(member).read())
            if (NOTICE.match(path.name) or "licenses" in path.parts
                    or (kind == "npm" and len(path.parts) == 1 and NPM_NOTICE.match(path.name))):
                write(target / path, tar.extractfile(member).read())
        if kind == "pub" and info["name"] in ("characters", "web"):
            pins = runpy.run_path(ROOT / "tool/linux-notices.py")["PUB"]
            spec = pins.get(f"pub/{archive.name}")
            require(spec and sha256(archive) == spec.archive, f"Review changed pub source: {archive.name}")
            write(target / "ATTRIBUTION.txt", spec.credit.encode())
            for name, digest in spec.members.items():
                data = tar.extractfile(name).read()
                require(hashlib.sha256(data).hexdigest() == digest, f"Changed pub notice: {name}")
                write(target / name, data)
        if kind == "cargo":
            require(f"{info['name']}-{info['version']}" == archive.stem, f"Wrong crate: {archive}")
            if info["name"] == "futures-channel":
                # This BSD notice is inside a source file, independent of
                # the MIT / Apache choice for the surrounding crate.
                name = f"{archive.stem}/src/mpsc/queue.rs"
                sources = [m for m in tar.getmembers() if m.name == name]
                require(len(sources) == 1 and sources[0].isfile(), f"Missing or ambiguous {name}")
                header, end, _ = tar.extractfile(sources[0]).read().partition(b"*/\n")
                notice = target / "LICENSE.queue.txt"
                write(notice, header + end)
                require(identify(notice) == "BSD-2-Clause-Views", f"Review changed BSD queue notice: {name}")
            digest = sha256(archive)
            if archive.stem in MISSING_TERMS:
                crate_supplement(target, archive.stem, digest, info)
            # Some published crates omit the parent workspace's notices.
            vcs = f"{archive.stem}/.cargo_vcs_info.json"
            github = re.match(r"https://github.com/([\w.-]+/[\w.-]+)", info.get("repository", ""))
            workspace = digest in PARTIAL_NOTICES or not any(map(license_file, target.glob("*")))
            if workspace and github and vcs in tar.getnames():
                published = json.load(tar.extractfile(vcs))["git"]["sha1"]
                rev = WORKSPACE_NOTICES.get(digest, published)
                url = "https://github.com/" + github[1]
                repo = git_cache(cache, url, rev)
                recovered = []
                for file in run("git", "-C", repo, "ls-tree", "--name-only", rev).splitlines():
                    if NOTICE.match(file) and run("git", "-C", repo, "cat-file", "-t", f"{rev}:{file}") == "blob":
                        require(not (target / file).exists(), f"Workspace would replace a crate notice: {file}")
                        write(target / file, subprocess.check_output(["git", "-C", repo, "show", f"{rev}:{file}"]))
                        recovered.append(target / file)
                if digest in PARTIAL_NOTICES:
                    require({identify(f) for f in recovered if license_file(f)} >= {"MIT", "Apache-2.0"},
                            f"Incomplete workspace license texts: {archive}")
                if any(map(license_file, recovered)):
                    origin = f"{url} at {rev}\n"
                    if rev != published:
                        origin += f"Notice source only; crate recorded {published}.\n"
                    write(target / "origin.txt", origin.encode())
    if kind == "npm":
        return info["name"], info["version"], info.get("license")
    return str(info.get("license", info.get("license-file", "")))


def npm_sources(inputs, cache, notices, summary, review):
    sources = {}
    total = 0
    for digest, (url, name, version, terms) in inputs.items():
        label = f"{name}@{version}"
        archive = download(cache, "npm", digest + ".tgz", digest, url)
        target = notices / "npm" / label
        require(not target.exists(), f"Conflicting npm packages for {label}")
        metadata = registry_notices(archive, "npm", target, cache)
        require(metadata[:2] == (name, version), f"npm identity differs from lock: {label}")
        supplement = ROOT / "cloudflare/notice-supplements" / (label + ".txt")
        if supplement.is_file():
            write(target / "LICENSE.supplement", supplement.read_bytes())
        details, issue = assess(target, "npm", terms)
        if metadata[2] != terms:
            details += f"; archive declares {metadata[2] or 'unknown'}"
            issue = "npm license differs from lock"
        summary.append(f"npm/{label}  {details}")
        if issue:
            review[f"npm/{label}"] = review_entry(target, digest, details, issue)
        total += archive.stat().st_size
        sources[digest] = archive
    print(f"Verified {len(sources)} distinct npm archives ({total} bytes)")
    return sources


def engine_deps(text):
    """Read just the pinned Git entries of Flutter's DEPS, without executing it."""
    fields = {n.targets[0].id: n.value for n in ast.parse(text).body if isinstance(n, ast.Assign)}
    variables = ast.literal_eval(fields["vars"])

    def value(node):
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
            return value(node.left) + value(node.right)
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "Var":
            return variables[ast.literal_eval(node.args[0])]
        if isinstance(node, ast.Dict):
            return {ast.literal_eval(k): value(v) for k, v in zip(node.keys, node.values)}
        if isinstance(node, ast.List):
            return [value(item) for item in node.elts]
        return ast.literal_eval(node)

    recurse = value(fields["recursedeps"]) if "recursedeps" in fields else []
    for path, dep in value(fields["deps"]).items():
        if isinstance(dep, dict):
            if dep.get("dep_type") == "cipd":
                continue  # Prebuilt tools; the original DEPS retains the pins.
            dep = dep["url"]
        url, rev = dep.format_map(variables).rsplit("@", 1)
        require(re.fullmatch("[a-f0-9]{40}", rev), f"Unpinned DEPS entry: {path}")
        yield path, url, rev, path in recurse


def snapshot(repo, rev, file):
    run("git", "-C", repo, "archive", "--format=tar.gz", "-o", file.resolve(), rev)


def flutter_pins(sdk):
    sdk_cache = sdk / "bin/cache"
    version = json.loads((sdk_cache / "flutter.version.json").read_text())
    engine = run("git", "-C", sdk, "show", f"{FRAMEWORK}:bin/internal/engine.version")
    require(run("git", "-C", sdk, "rev-parse", "HEAD") == version["frameworkRevision"] == FRAMEWORK
            and version["frameworkVersion"] == "3.41.4" and version["engineRevision"] == engine,
            "Wrong Flutter checkout or engine")
    for name in ("engine", "linux-sdk", "engine-dart-sdk"):
        require((sdk_cache / f"{name}.stamp").read_text().strip() == engine, f"Wrong SDK stamp: {name}")
    # This release's two commits have identical engine and DEPS trees.
    run("git", "-C", sdk, "diff", "--exit-code", FRAMEWORK, engine, "--", "engine", "DEPS")
    deps = list(engine_deps(run("git", "-C", sdk, "show", f"{engine}:DEPS")))
    dart = (sdk_cache / "dart-sdk/revision").read_text().strip()
    require(any(path.endswith("/third_party/dart") and rev == dart for path, _, rev, _ in deps),
            "Dart SDK does not match Flutter DEPS")
    fonts = run("git", "-C", sdk, "show", f"{FRAMEWORK}:bin/internal/material_fonts.version")
    require((sdk_cache / "material_fonts.stamp").read_text().strip() == fonts,
            "Material fonts do not match Flutter")
    return version, deps


def flutter_sources(sdk, out, cache, deps):
    target = out / "flutter"
    snapshot(sdk, FRAMEWORK, target / "flutter.tar.gz")

    def collect(path, url, rev):
        repo = git_cache(cache, url, rev)
        snapshot(repo, rev, target / f"{rev}.tar.gz")
        return repo

    save(target / "deps.json", flutter_index(deps, collect))
    check_flutter_index((target / "deps.json").read_bytes())


def sdk_patch(sdk):
    # E.g. Guix changes the interpreter on shell scripts in this checkout.
    return subprocess.check_output(["git", "-C", sdk, "diff", "--no-ext-diff", "--binary", FRAMEWORK])


def check_flutter_index(data):
    pin = (ROOT / "tool/flutter-deps.sha256").read_text()
    require(pin == f"{hashlib.sha256(data).hexdigest()}  flutter/deps.json\n",
            "Flutter sources differ from the pinned dependency index")
    return json.loads(data)


def flutter_index(deps, collect):
    """Bind checkout paths to commits and trees, including nested DEPS."""
    index = {}
    pending = list(deps)
    for path, url, rev, recurse in pending:
        require(path not in index and re.fullmatch(r"[\w.+-]+(?:/[\w.+-]+)*", path)
                and not {".", "..", ".git"}.intersection(path.split("/")), f"Invalid DEPS path: {path}")
        require(re.fullmatch(r"https://[\w.-]+\.googlesource\.com/[\w./-]+", url)
                and re.fullmatch("[a-f0-9]{40}", rev), f"Invalid DEPS source: {path}")
        repo = collect(path, url, rev)
        tree = run("git", "-C", repo, "rev-parse", f"{rev}^{{tree}}")
        index[path] = dict(url=url, commit=rev, tree=tree)
        if recurse:
            nested = run("git", "-C", repo, "show", f"{rev}:DEPS")
            children = list(engine_deps(nested))
            links = {}
            for entry in run("git", "-C", repo, "ls-tree", "-rz", rev).split("\0"):
                if entry.startswith("160000 commit "):
                    meta, child = entry.split("\t", 1)
                    links[child] = meta.split()[2]
            require(links == {p: r for p, _, r, _ in children}, f"Gitlinks differ from nested DEPS: {path}")
            pending.extend((f"{path}/{p}", u, r, more) for p, u, r, more in children)
    return index


def packed(archive, sdk, revision, compiler):
    """Use tar members, not guessed Guix package names or a dev profile."""
    arch = {"x86_64": "x64", "aarch64": "arm64"}[os.uname().machine]
    engine = sdk / "bin/cache/artifacts/engine"
    build = runpy.run_path(ROOT / "tool/linux-stamp.py")["PackedBuild"]()
    bundle = runpy.run_path(ROOT / "tool/linux-bundle.py")
    notices = runpy.run_path(ROOT / "tool/linux-notices.py")
    crypto = notices["CryptoFiles"]()
    assets = {}
    files = bundle["FILES"]
    items = set()
    with tarfile.open(archive, "r|gz") as tar:
        for member in tar:
            path = Path(member.name)
            if path.parts[:2] != ("gnu", "store") or len(path.parts) < 3:
                continue
            item = path.parts[2]
            crypto.visit(path, member)
            items.add(STORE / item)
            if not item.endswith("-lalia"):
                continue
            build.visit(tar, member, path)
            relative = str(Path(*path.parts[3:]))
            bundle["check_font_path"](relative)
            if relative in files:
                require(relative not in assets and member.isfile(), f"Invalid bundle member: {path}")
                assets[relative] = tar.extractfile(member).read()
    notices["check_runtime"](items, crypto)
    require(assets.keys() == files, f"Missing packaged files: {sorted(files - assets.keys())}")
    require(build.check(revision) == f"rustc {compiler}\n{run(compiler, '-vV')}".encode(),
            "Packed rustc differs from the build compiler")
    for name in ("lib/libflutter_linux_gtk.so", "data/icudtl.dat"):
        suffix = "-release" if name.endswith(".so") else ""
        original = engine / f"linux-{arch}{suffix}" / Path(name).name
        require(build.hashes[name] == sha256(original), f"SDK mismatch: {name}")
    for name in ("ffmpeg", "gst-libav"):
        require(any(re.search(f"-{name}-[0-9]", x.name) for x in items), f"Archive lacks {name}")
    return items, bundle["check"](assets, sdk), engine / f"linux-{arch}-release", build.stamp


def font_roots():
    fonts = set(map(Path, re.findall(r"/gnu/store/[^`]+", Path("app/fonts/README.md").read_text())))
    require(len(fonts) == 2, "Check the font store paths in app/fonts/README.md")
    return fonts


def guix_plan(items, guix="guix"):
    plan = {"root": {}, "licenses": {}, "fixed": {}, "bootstrap": {}, "input": []}
    crates = {}
    for line in run(guix, "repl", "-q", "--", "tool/linux-materials.scm", *sorted(items)).splitlines():
        key, path, *tail = line.split("\t")
        if key == "input":
            plan[key].append(path)
        elif key == "licenses":
            plan[key][path] = json.loads(tail[0])
        elif key == "crate":
            output, digest, repack = tail
            inputs = crates.setdefault(path, {})
            require(output not in inputs, f"Repeated Rust input for {path}: {output}")
            inputs[output] = (digest, repack)
        else:
            plan[key][path] = tail[0]
    plan["input"].sort()
    require(set(map(Path, plan["root"])) == items, "Incomplete Guix store inventory")
    notices = runpy.run_path(ROOT / "tool/linux-notices.py")
    notices["check_plan"](plan)
    expected = {name: spec.crates for name, spec in notices["pins"]().items() if spec.crates}
    require(crates == expected, "Guix Rust inputs differ from reviewed component notices")
    return plan


def guix_commit(guix="guix"):
    commit = runpy.run_path(ROOT / "tool/linux-notices.py")["channel_commit"]()
    channel, = [c for c in json.loads(run(guix, "describe", "-f", "json")) if c["name"] == "guix"]
    require(channel["commit"] == commit, "Run with guix at the channels.scm commit")
    return commit


def channel_notices(checkout, commit, plan, target):
    for digest, name, notice, local in runpy.run_path(ROOT / "tool/linux-notices.py")["channel"]():
        data = subprocess.check_output(["git", "-C", checkout, "show", f"{commit}:{name}"])
        require(hashlib.sha256(data).hexdigest() == digest, f"Wrong Guix channel notice: {name}")
        if local:
            source = STORE / local
            require(str(source) in plan["input"] and source.read_bytes() == data,
                    f"Missing or different Guix relocation input: {local}")
        write(target / notice, data)
    extension = ROOT / "tool/linux-trust.h"
    inputs = [Path(p) for p in plan["input"] if p.endswith("-linux-trust.h")]
    require(len(inputs) == 1 and inputs[0].read_bytes() == extension.read_bytes(),
            "Missing or different Lalia relocation extension")
    write(target / extension.name, extension.read_bytes())


def guix_sources(plan, checkout, commit, out):
    snapshot(checkout, commit, out / "guix.tar.gz")
    save(out / "guix.json", plan)
    fixed = sorted(plan["fixed"])
    for start in range(0, len(fixed), 100):
        run("guix", "build", *fixed[start:start + 100])
    store_archive(plan, out)


def store_archive(plan, out, store=STORE):
    paths = set(plan["input"]) | set(plan["fixed"].values())
    # Keep original names, modes and symlinks inside a normalized inner tar.
    # Add the license alongside the store objects, never inside a fixed input.
    subprocess.run(["tar", "--sort=name", "--hard-dereference", "--mtime=@0", "--owner=0", "--group=0",
                    "--numeric-owner", "--format=gnu", "-cf", out / "store.tar",
                    "-C", out, "PATENTS", "-C", store, "-T", "-"], check=True,
                   input="".join(Path(p).name + "\n" for p in sorted(paths)), text=True)


def guix_notices(item, target, rust):
    docs = item / "share/doc"
    for file in sorted(docs.rglob("*")):
        if file.is_file() and (NOTICE.match(file.name) or
                               (item == rust and file.parent.name.startswith("rust-"))):
            write(target / file.relative_to(docs), file.read_bytes())
    if re.search("-ffmpeg-[0-9]", item.name):
        require(target.exists(), "Missing FFmpeg license texts")
        for option in ("-version", "-L"):
            data = subprocess.check_output([item / "bin/ffmpeg", "-hide_banner", option],
                                           stderr=subprocess.STDOUT)
            require(b"--enable-nonfree" not in data, "Nonredistributable FFmpeg configuration")
            write(target / f"ffmpeg{option}.txt", data)


def fixed_input(plan, item, package, name):
    # Derivation and binary store names can vary by architecture. The
    # fixed-output source and its notices must not.
    source = item.parent / name
    fixed = [drv for drv, path in plan["fixed"].items() if path == str(source)]
    require(len(fixed) == 1, f"Missing or ambiguous fixed {package} source")
    if not source.exists():
        run("guix", "build", fixed[0])
    return source


def fixed_notice(plan, item, target, package):
    """Collect a notice omitted from a runtime output's share/doc tree."""
    pin = (ROOT / f"tool/notice-supplements/{package}.sha256").read_bytes()
    digest, member = pin.decode().split()
    fixed_input(plan, item, package, Path(member).parts[0])
    source = item.parent / member
    require(source.is_file() and source.resolve() == source, f"Missing or linked {package} notice: {source}")
    data = source.read_bytes()
    require(hashlib.sha256(data).hexdigest() == digest, f"Wrong {package} notice: {member}")
    write(target / source.name, data)
    write(target / (source.name + ".sha256"), pin)
    return data


def upstream_notices(plan, item, target, spec):
    """Copy verified license text, without unpacking source archives."""
    def verify(path, key):
        require(path.is_file() and path.resolve() == path and sha256(path) == spec.sources[key],
                f"Wrong or linked {spec.label} source: {key}")

    def collect(name, file, text):
        if text.ranges:
            end = text.ranges[-1].stop
            data = file.read(end)
            require(len(data) == end, f"Short {spec.label} source: {name}")
            data = b"".join(data[span] for span in text.ranges)
        else:
            data = file.read()
        require(hashlib.sha256(data).hexdigest() == text.digest, f"Wrong {spec.label} notice: {name}")
        path = Path(name)
        write(target / "upstream" / path.parent / f"LICENSE.{path.name}.txt", data)

    for name, wanted in spec.archives.items():
        source = fixed_input(plan, item, spec.label, name)
        verify(source, name)
        pending = set(wanted)
        with tarfile.open(source, "r|*") as tar:
            for member in tar:
                tar.members.clear()
                if member.name in wanted:
                    require(member.isfile() and member.name in pending,
                            f"Linked or duplicate {spec.label} notice: {member.name}")
                    pending.remove(member.name)
                    collect(member.name, tar.extractfile(member), wanted[member.name])
        require(not pending, f"Missing {spec.label} notices: {sorted(pending)}")
    for name, wanted in spec.checkouts.items():
        source = fixed_input(plan, item, spec.label, name)
        for member, text in wanted.items():
            verify(source / member, f"{name}/{member}")
            with (source / member).open("rb") as file:
                collect(member, file, text)
    for name, data in spec.supplied.items():
        write(target / "supplement" / name, data)
    write(target / "upstream.sha256", spec.pin)


def guix_reviews(plan, items, rust, out, summary, review):
    def output(package, version):
        found = [p for p in items if re.fullmatch(r"[a-z0-9]{32}-" + package + r"-[0-9].*", p.name)]
        require(len(found) == 1 and found[0].name.endswith(f"-{package}-{version}"),
                f"Expected a single {package} {version} output; on a channel change review "
                f"tool/notice-supplements/{package}.sha256 and tool/linux-materials.py")
        return found[0]

    dav1d = output("dav1d", "1.5.3")
    supplements = runpy.run_path(ROOT / "tool/linux-notices.py")["supplements"](items)
    for item in sorted(items):
        target = out / "notices/guix" / item.name
        guix_notices(item, target, rust)
        if item in supplements:
            upstream_notices(plan, item, target, supplements[item])
        labels = plan["licenses"][str(item)]
        # A Guix list is not necessarily a choice of alternatives.
        terms = "; ".join(map(guix_id, labels))
        details, issue = assess(target, "guix", terms)
        if item == dav1d:
            # AOM Patent License 1.0 §1.2.1 also requires source-root placement.
            write(out / "PATENTS", fixed_notice(plan, item, target, "dav1d"))
            (out / "PATENTS").chmod(0o644)
            details += "; AOM Patent License 1.0 (PATENTS; see PATENTS.sha256 for the original Guix source path)"
            issue = "; ".join(filter(None, [issue, "review dav1d patent terms and source placement"]))
        if item in supplements:
            spec = supplements[item]
            details += f"; {spec.label} component notices (see upstream.sha256)"
            issue = "; ".join(filter(None, [issue, spec.review]))
        drv = Path(plan["root"][str(item)]).name
        summary.append(f"guix/{item.name}  {drv}  Guix hint: {details}")
        if issue:
            review[f"guix/{item.name}"] = review_entry(target, drv, details, issue)


def worker_notices(target, revision):
    worker = ROOT / "cloudflare"
    subprocess.run(["guix", "time-machine", "-C", ROOT / "channels.scm", "--", "shell", "--pure",
                    "--preserve=^TMPDIR$", "node@26.12.1", "git", "--", "node", "notices.mjs", "--check"],
                   cwd=worker, check=True)
    folder = worker / ".cloudflare/notices"
    source = (folder / "SOURCE.json").read_bytes()
    inputs = runpy.run_path(ROOT / "tool/linux-worker.py")["npm_registry"](json.loads(source), revision)
    write(target / "SOURCE.json", source)
    write(target / "THIRD-PARTY.txt", (folder / "THIRD-PARTY.txt").read_bytes())
    return inputs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="original guix pack store file")
    parser.add_argument("sdk", type=Path, help="Flutter SDK checkout used for the build")
    parser.add_argument("guix", type=Path, help="local Git repository containing the pinned Guix commit")
    parser.add_argument("cache", type=Path, help="persistent download directory")
    parser.add_argument("output", type=Path, help="new staging directory outside the checkout")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--notices-only", action="store_true", help="skip large source collection")
    mode.add_argument("--linked-preview", type=Path, help="reviewed tables for a private linked-source preview")
    parser.add_argument("--reviews", type=Path, help="directory with completed REVIEW.json and supplements")
    args = parser.parse_args()
    require(Path.cwd() == ROOT, "Run from the repository root")
    out = args.output.resolve()
    require(not out.is_relative_to(ROOT) and not args.cache.resolve().is_relative_to(ROOT)
            and not args.cache.resolve().is_relative_to(out) and not out.exists(),
            "Use distinct output and cache directories outside the checkout")
    require(not run("git", "status", "--porcelain"), "Collect from a clean build checkout")
    revision = run("git", "rev-parse", "HEAD")
    commit = guix_commit()
    version, deps = flutter_pins(args.sdk)
    archive = args.archive.resolve()
    require(archive.parent == STORE, "Use the original pack in /gnu/store")
    require(shutil.which("rustc"), "Use the build's Guix shell with rustc")
    compiler = Path(shutil.which("rustc")).resolve()
    require(compiler.is_relative_to(STORE), "Expected a Guix store rustc")
    require(sha256(args.sdk / "bin/cache/artifacts/material_fonts/MaterialIcons_LICENSE.txt")
            == ICON_LICENSE == sha256(ROOT / "app/fonts/MaterialIcons-LICENSE.txt"),
            "Material Icons license differs from pinned Flutter SDK")
    items, flutter_notices, engine, stamp = packed(archive, args.sdk, revision, compiler)
    rust = compiler.parents[1]
    fonts = font_roots()
    plan = guix_plan(items | fonts | {rust, archive})
    out.mkdir()
    notices = out / "notices"
    pins = runpy.run_path(ROOT / "tool/linux-notices.py")
    summary = [f"Lalia Linux {revision}", f"{sha256(archive)}  {archive.name}",
               "Lalia, Copyright (C) 2026 Will Kelly. AGPL-3.0-or-later; see LICENSE and SOURCE.txt.",
               "Registration Worker: worker/THIRD-PARTY.txt and worker/SOURCE.json.",
               "Third-party materials (including build, test and other target dependencies).",
               "See the corresponding paths here for the actual notices and license texts.",
               "Source and build instructions: lalia.tar.gz, doc/linux-materials.md", "",
               pins["CREDITS"], ""]
    review = {}
    write(notices / "LICENSE", (ROOT / "LICENSE").read_bytes())
    write(notices / "SOURCE.txt", (ROOT / "tool/SOURCE.txt").read_bytes())
    write(notices / "lalia-build.txt", stamp)
    inputs = worker_notices(notices / "worker", revision)
    review["worker"] = review_entry(notices / "worker", revision, "registration Worker",
                                    "review bundled modules, generated code and npm notices")
    save(notices / "flutter/version.json", version)
    write(notices / "flutter/NOTICES", flutter_notices)
    for file in [args.sdk / "LICENSE", engine / "LICENSE.flutter_gtk.md",
                 engine.parent / "common/LICENSE.flutter_patched_sdk.md",
                 args.sdk / "bin/cache/dart-sdk/LICENSE", args.sdk / "bin/cache/pkg/sky_engine/LICENSE",
                 args.sdk / "bin/cache/artifacts/material_fonts/MaterialIcons_LICENSE.txt",
                 args.sdk / "bin/cache/artifacts/material_fonts/MaterialIcons-Regular.otf",
                 args.sdk / "bin/cache/artifacts/material_fonts/Roboto_LICENSE.txt"]:
        write(notices / "flutter" / file.relative_to(args.sdk), file.read_bytes())
    channel_notices(args.guix, commit, plan, notices / "guix/relocation")
    for file in Path("app/fonts").glob("*.txt"):
        write(notices / "fonts" / file.name, file.read_bytes())
    shutil.copyfile("app/fonts/README.md", notices / "fonts/README.md")
    summary.extend([f"flutter/  Flutter 3.41.4 {FRAMEWORK}, Dart (BSD-3-Clause), additional engine and app NOTICES",
                    "fonts/  Roboto Apache-2.0; DejaVu Bitstream Vera and additions; Noto Color Emoji OFL-1.1; Material Icons CC BY 4.0",
                    f"guix/relocation/  Guix {commit} GPL-3.0-or-later",
                    f"guix/{rust.name}  Rust standard library ({run('rustc', '-V')})"])
    for name, source in (("flutter", FRAMEWORK), ("fonts", sorted(map(str, fonts))),
                         ("guix/relocation", commit)):
        review[name] = review_entry(notices / name, source, name, "review bundled code and assets")
    npm = npm_sources(inputs, args.cache, notices, summary, review)
    packages = []
    graphs, selected = cargo_graphs(os.environ)
    require(pins["ADAPTATIONS"].keys() <= {f"cargo/{file}" for file in selected},
            "Review changed Cargo adaptations")
    for target in LINUX:
        tree = run("cargo", "tree", "--frozen", "--target", target, "--edges", "normal",
                   "--prefix", "none", "--format", "{p}|{f}")
        check_adaptation_features(target, tree)
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    index = cargo_index(cargo / "registry/index/index.crates.io-1949cf8c6b5b557f/.cache",
                        [p for p in tomllib.loads(Path("Cargo.lock").read_text())["package"] if "source" in p])
    for kind, file, digest, url in registry(selected):
        path = download(args.cache, kind, file, digest, url)
        packages.append((path, out / kind / file, digest))
        target = notices / kind / file
        terms = registry_notices(path, kind, target, args.cache)
        key = f"{kind}/{file}"
        if key in pins["ADAPTATIONS"]:
            adaptation_notices(target, key, digest, pins)
        details, issue = assess(target, kind, terms)
        summary.append(f"{key}  {details}")
        if issue:
            review[key] = review_entry(target, digest, details, issue)
    save(notices / "cargo-linux.json", {
        "archives": sorted(selected),
        "index": {str(path): hashlib.sha256(data).hexdigest() for path, data in index.items()},
    })
    summary.append(f"{sha256(notices / 'cargo-linux.json')}  cargo-linux.json")
    guix_reviews(plan, items | fonts | {rust}, rust, out, summary, review)
    write(notices / "THIRD-PARTY.txt", ("\n".join(summary) + "\n").encode())
    check_reviews(notices, review, args.reviews)
    if not args.notices_only:
        tools = None
        if args.linked_preview:
            tools = (args.sdk / "packages/flutter_tools/pubspec.lock").read_bytes()
            write(out / "flutter/tools.lock", tools)
        write(out / "registry-links.json", registry_links(selected, inputs, tools=tools))
        for path, data in index.items():
            write(out / "cargo/index" / path, data)
        snapshot(ROOT, revision, out / "lalia.tar.gz")
        shutil.copyfile("doc/linux-materials.md", out / "BUILD.md")
        write(out / "flutter/sdk.patch", sdk_patch(args.sdk))
    if args.linked_preview:
        runpy.run_path(ROOT / "tool/linux-links.py")["stage"](
            out, args.linked_preview, plan, args.sdk, args.guix, commit)
    elif not args.notices_only:
        (out / "npm").mkdir()
        for digest, archive_path in npm.items():
            file = f"{digest}.tgz"
            destination = out / "npm" / file
            shutil.copyfile(archive_path, destination)
            require(checksum(destination, "sha512") == digest, f"Changed npm package: {file}")
        for path, destination, digest in packages:
            destination.parent.mkdir(exist_ok=True)
            shutil.copyfile(path, destination)
            require(sha256(destination) == digest, f"Changed package: {path}")
        check_registry_sources(out, graphs)
        flutter_sources(args.sdk, out, args.cache, deps)
        guix_sources(plan, args.guix, commit, out)
    require(run("git", "rev-parse", "HEAD") == revision and not run("git", "status", "--porcelain"),
            "Checkout changed during collection")
    with (out / "SHA256SUMS").open("xb") as sums:
        sums.write(inventory(out))
    print(f"Collected in {out}; {len(review)} recorded license reviews")


if __name__ == "__main__":
    main()
