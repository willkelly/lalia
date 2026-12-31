"""Check the Linux host separately from the worker and Cargo's dev dependencies."""
import json
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
API = ["--locked", "--offline", "-p", "lalia-api"]
HOST = "desktop-extensions"
TRIAL = "highlight-trial"
INSTALLED = "installed-extensions"
FIXTURES = "extension-fixtures"


def artifacts(selection):
    features = ["--features", selection] if selection else []
    output = subprocess.check_output(
        ["cargo", "build", *API, "--lib", *features, "--message-format=json-render-diagnostics"],
        cwd=ROOT)
    return list(map(json.loads, output.splitlines()))


def build(selection):
    messages = artifacts(selection)
    rows = [row for row in messages if row["reason"] == "compiler-artifact"]
    api, = (row for row in rows if row["target"]["name"] == "lalia_api")
    installed = selection in (INSTALLED, FIXTURES)
    if (FIXTURES in api["features"]) != (selection == FIXTURES):
        sys.exit(f"wrong fixture selection: {api['features']}")
    if (HOST in api["features"]) != bool(selection) or (INSTALLED in api["features"]) != installed:
        sys.exit(f"wrong host selection: {api['features']}")
    desktop = []
    for row in rows:
        name = row["target"]["name"]
        if name == "lalia_highlight_desktop":
            desktop.append(row["features"])
            continue
        if name.startswith(("lalia_highlight", "wasmtime")) or (
                name.startswith("lalia_") and {TRIAL, "test-support"}.intersection(row["features"])):
            sys.exit(f"unexpected dependency or feature in {name}: {row['features']}")
    if desktop != ([["installed"]] if installed else []):
        sys.exit(f"unexpected desktop launcher features: {desktop}")

    # The cdylib linker can discard unused Rust APIs. Inspect the archive
    # before linking and require positive evidence in the passive build.
    archive, = (path for path in api["filenames"] if path.endswith(".rlib"))
    symbols = subprocess.check_output(["nm", "-C", "--defined-only", archive], text=True)
    if "lalia_api" not in symbols or ("::api::extensions::Panel" in symbols) != bool(selection):
        sys.exit(f"unexpected panel symbols in {archive}")
    # Rust v0 symbols may wrap the implementing type in angle brackets.
    if re.search(r"::api::packages::Library>?::(publish|install)\b", symbols):
        sys.exit(f"developer installation code in {archive}")
    check = re.search(r"::dialog::installation::Check>?::run\b", symbols)
    if bool(check) != installed:
        sample = [s for s in symbols.splitlines() if "::installation::" in s]
        sys.exit(f"unexpected installed check in {archive}: {sample[:10]}")
    forbidden = ["::api::highlight::", "::api::extension_points::"]
    if not installed:
        forbidden.extend(["lalia_highlight_desktop", "::dialog::installation::"])
        if re.search(r"::api::packages::Library>?::persist\b", symbols):
            sys.exit(f"unexpected publication in {archive}")
    if not selection:
        forbidden.extend(["::api::extensions::", "::api::packages::", "::api::shutdown_extensions"])
    for name in forbidden:
        if name in symbols:
            sys.exit(f"{name} in {archive}")
    return messages


def main(installed=None):
    build(None)
    build(HOST)
    build(INSTALLED)
    if installed is not None:
        installed()
    # In the other direction, a test-support consumer gets neither host.
    tree = subprocess.check_output(
        ["cargo", "tree", *API, "--features", "test-support", "--edges", "normal,build",
         "--depth", "0", "--format", "{f}", "--prefix", "none"], text=True, cwd=ROOT)
    enabled = set(tree.strip().split(","))
    if "test-support" not in enabled or enabled.intersection({HOST, TRIAL, INSTALLED, FIXTURES}):
        sys.exit(f"unexpected test-support features: {tree}")

    names = re.compile(r"desktop[-_]extensions|highlight|lalia[-_]extension|wasmtime|"
                       r"\bextensions\b|ExtensionPanel|extension_panel", re.I)
    for pattern in ("backend/core/src/schema.rs", "backend/proto/src/**/*.rs",
                    "backend/node/src/sync.rs", "backend/node/src/sync/**/*.rs", "backend/api/src/frb_generated.rs",
                    "app/lib/core/frb/**/*.dart", "backend/api-snapshots/lalia-api.*.api.txt"):
        files = list(ROOT.glob(pattern))
        if not files:
            sys.exit(f"missing {pattern}")
        for path in files:
            if match := names.search(path.read_text()):
                sys.exit(f"unexpected host name {match[0]} in {path}")
    tests = ["attachments::passive_host_reviews_saved_cards_and_only_allows_removal",
             "review::review_separates_the_poster_the_key_and_the_package",
             "review::status_distinguishes_damage_from_an_unavailable_slot"]
    result = subprocess.run(["cargo", "test", *API, "--features", HOST, "--test", "alerts",
                             "--", "--exact", *tests], cwd=ROOT, stdout=subprocess.PIPE, text=True)
    print(result.stdout, flush=True)
    result.check_returncode()
    if f"test result: ok. {len(tests)} passed;" not in result.stdout:
        sys.exit(f"expected passing tests: {tests}")


if __name__ == "__main__":
    main()
