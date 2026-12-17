"""Match the checked Worker notices to the npm pins for a Linux release."""

import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = r"(?:@[\w-][\w.-]*/)?[\w-][\w.-]*"
INSTALL = rf"(?:node_modules/{PACKAGE}/)*node_modules/({PACKAGE})"
VIRTUAL = ("\0", "virtual:")


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def locked_packages(project, data):
    """Require exact registry pins even for tools fetched only at rebuild."""
    lock = json.loads(data)
    packages = lock.get("packages") if isinstance(lock, dict) else None
    require(isinstance(packages, dict) and packages, f"Missing {project} npm lock entries")
    pins = {}
    for path, package in packages.items():
        if not path:
            continue
        error = f"Unexpected npm source: {project}/{path}"
        match = re.fullmatch(INSTALL, path)
        require(match and isinstance(package, dict), error)
        name = match[1]
        version = package.get("version")
        integrity = package.get("integrity")
        url = package.get("resolved")
        require(package.get("name", name) == name and isinstance(version, str)
                and re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][\w.+-]+)?", version)
                and url == f"https://registry.npmjs.org/{name}/-/{name.split('/')[-1]}-{version}.tgz"
                and isinstance(integrity, str) and integrity.startswith("sha512-"), error)
        try:
            digest = base64.b64decode(integrity[7:], validate=True)
        except ValueError as e:
            raise SystemExit(error) from e
        require(len(digest) == 64 and base64.b64encode(digest).decode() == integrity[7:], error)
        pins[path] = digest.hex(), name, package
    return pins


def module_paths(manifest):
    """Independently account for every rendered module, including lazy chunks."""
    chunks = manifest.get("modules")
    generated = manifest.get("generated")
    require(isinstance(chunks, dict) and "index.js" in chunks, "Missing Worker modules")
    require(isinstance(generated, dict) and all(key.startswith(VIRTUAL) and isinstance(path, str)
                                               for key, path in generated.items()),
            "Invalid Worker generator mapping")
    paths = set()
    generators = set()
    local = set()
    for chunk, modules in chunks.items():
        require(chunk.endswith(".js") and isinstance(modules, list) and modules,
                f"Invalid Worker chunk: {chunk}")
        for module in modules:
            require(isinstance(module, str) and module, f"Invalid Worker module in {chunk}")
            if module.startswith(VIRTUAL):
                require(module in generated, f"Missing Worker generator for {module!r}")
                generators.add(generated[module])
            elif module.startswith("node_modules/"):
                # Match the innermost install. Never fall back to the parent
                # if a nested module is malformed or missing from the lock.
                match = re.match(INSTALL + r"(?=/)", module)
                require(match and not {"", ".", ".."}.intersection(module.split("/"))
                        and "node_modules" not in module[match.end():].split("/"),
                        f"Invalid Worker npm module: {module}")
                paths.add(match[0])
            else:
                local.add(module.removesuffix("?raw"))
    if local:
        tracked = subprocess.check_output(["git", "-C", ROOT, "ls-tree", "-rz", "--name-only",
                                           manifest["source"] + ":cloudflare"], text=True).split("\0")[:-1]
        unknown = local - set(tracked)
        require(not unknown, f"Unknown Worker modules: {sorted(unknown)}")
    # A virtual module eliminated during rendering (e.g. export-types)
    # may share a generator, but cannot introduce another dependency.
    require(set(generated.values()) == generators, "Unaccounted Worker generator")
    return paths | generators


def npm_registry(manifest, revision):
    """Use exact install paths, including nested copies and virtual generators."""
    worker = (ROOT / "cloudflare/package-lock.json").read_bytes()
    require(isinstance(manifest, dict) and manifest.get("source") == revision
            and manifest.get("missing") == []
            and manifest.get("lockSHA256") == hashlib.sha256(worker).hexdigest(),
            "Worker build differs from this release")
    entries = manifest.get("packages")
    require(isinstance(entries, list) and entries, "Missing Worker npm inputs")
    locked_packages("ux", (ROOT / "ux/package-lock.json").read_bytes())
    pins = locked_packages("cloudflare", worker)
    paths = set()
    sources = {}
    labels = {}
    for entry in entries:
        path = entry.get("path") if isinstance(entry, dict) else None
        require(isinstance(path, str) and path in pins and path not in paths,
                f"Invalid or duplicate Worker npm path: {path}")
        paths.add(path)
        digest, name, package = pins[path]
        terms = package.get("license")
        require(isinstance(terms, str) and terms.strip() and entry.get("name") == name
                and all(entry.get(key) == package[key] for key in ("version", "integrity", "license")),
                f"Worker npm metadata differs from lock: {path}")
        files = entry.get("files")
        require(isinstance(files, list) and files and all(isinstance(f, str) and f.strip() for f in files),
                f"Missing Worker npm notices: {path}")
        version = package["version"]
        require(labels.setdefault((name, version), digest) == digest, f"Conflicting npm sources: {path}")
        source = package["resolved"], name, version, terms
        require(sources.setdefault(digest, source) == source, f"Inconsistent npm lock: {path}")
    expected = module_paths(manifest)
    require(paths == expected, f"Worker npm paths differ from modules: {sorted(paths ^ expected)}")
    return sources
