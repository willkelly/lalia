#!/usr/bin/env python3
"""Offline structural gate for Lalia (`structure-gate.md` §1, §4 a-h, §6).

Zero third-party dependencies (Python 3.12 stdlib only). Prints exact `file:line`
locations for every finding.

Checks:
  (a) Internal + forbidden external crate dependency edges (`cargo metadata`)
  (b) Public API surface snapshot (`rustdoc` JSON) for normal + `test-support` builds
  (c) Production timers / sleeps / timeouts / intervals outside allowed timer modules
  (d) `cfg(test)` / `test-support` inventory in production crates (outside observe/fault/unit tests)
  (e) Production default `K == 1_000`
  (f) Rust lexer/token clone detector (> 25 lines FAIL, 15..=25 lines WARN)
  (g) Per-file production line budget (> 2,500 FAIL, > 1,500 WARN)
  (h) Review aid (non-failing): `.ok()`, `.unwrap_or*`, `let Ok`, `filter_map(Result::ok)` in core
  (i) Test helpers with hidden unused code, although only one test file uses them
  (j) App hints and icon buttons use the shared click-through hint
"""

from __future__ import annotations

import argparse
import collections
import dataclasses
import difflib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Set, Tuple

# --- Section 1 allowed internal dependency table (normal, build, optional, target-specific) ---
ALLOWED_INTERNAL_DEPS: Dict[str, Set[str]] = {
    "lalia-proto": set(),
    "lalia-contract": {"lalia-proto"},
    "lalia-features": {"lalia-proto", "lalia-contract"},
    "lalia-core": {"lalia-proto", "lalia-contract"},
    "lalia-node": {"lalia-proto", "lalia-contract", "lalia-core", "lalia-features", "lalia-pictures", "lalia-voice", "lalia-screen", "lalia-forward"},
    "lalia-forward": {"lalia-proto", "lalia-screen"},
    "lalia-api": {"lalia-node", "lalia-pictures", "lalia-release", "lalia-screen"},
    "lalia-pictures": set(),
    "lalia-voice": set(),
    "lalia-screen": {"lalia-proto"},
    "lalia-release": set(),
    "lalia-start": set(),
    "lalia-service": {"lalia-proto"},
    "lalia-bridge": {"lalia-node"},
    "lalia-test-fixtures": {"lalia-core", "lalia-proto"},
}

# Forbidden external dependency prefixes per crate (normal/build/optional/target-specific)
FORBIDDEN_EXTERNAL_DEPS: Dict[str, Tuple[str, ...]] = {
    "lalia-proto": ("iroh", "rusqlite", "libsqlite3-sys", "tokio"),
    "lalia-contract": ("iroh", "rusqlite", "libsqlite3-sys", "tokio"),
    "lalia-features": ("iroh", "rusqlite", "libsqlite3-sys", "tokio"),
    "lalia-core": ("iroh",),
    "lalia-node": ("rusqlite", "libsqlite3-sys"),
    "lalia-api": ("rusqlite", "libsqlite3-sys", "iroh"),
}

# Crates that may use only these external crates (normal/build/optional/target-specific). They run
# in the Worker, so they also take workspace crates without default features.
ONLY_EXTERNAL_DEPS: Dict[str, Set[str]] = {
    "lalia-service": {"minicbor"},
}

# Allowed production timer modules (4c) — exact suffixes relative to repo root
ALLOWED_TIMER_MODULES: Tuple[str, ...] = (
    # Print House progress every ten minutes. No share or transfer waits on it.
    "backend/api/src/api/house/report_timer.rs",
    "backend/api/src/api/packages/dialog/runner/startup_timer.rs",  # Expire a blocked worker's startup turn.
    "backend/core/src/worker_timer.rs",
    "backend/node/src/link_timer.rs",
    # The service at sign-in is outside of our protocol, so nothing else ends a silence.
    "backend/node/src/service_client.rs",
    "backend/screen/src/patience.rs",
    # Invented pictures at a steady pace, only with the feature `drawn`.
    "backend/screen/src/drawn.rs",
)

# Allowed production test-hook modules/paths (4d) — exact suffixes relative to repo root
ALLOWED_TEST_HOOK_PATHS: Tuple[str, ...] = (
    "backend/core/src/observe.rs",
    "backend/core/src/observe/",
    "backend/core/src/worker/observe.rs",
    "backend/core/src/fault.rs",
    "backend/core/src/store_fault.rs",
    "backend/node/src/entropy.rs",
    "backend/node/src/fault.rs",
    "backend/node/src/sync/files/observe.rs",
    "backend/node/src/sync/folders/observe.rs",
    "backend/node/src/voice/observe.rs",
)

# Limit conditional compilation in the rebuild path to work and WAL observations,
# and elsewhere to the connection that test snapshots read with and the texts of its SQL.
METER_HOOKS = {
    "backend/core/src/changes.rs": {
        "pub(crate) wal: crate::observe::WalMeter,",
        "let before = self.global.wal.before_commit();",
        "self.global.wal.committed(before);",
    },
    "backend/core/src/checkpoint.rs": {
        "let mut sample = crate::observe::WalCommit::default();",
        "let start = std::time::Instant::now();",
        "sample.record_passive(start, &result);",
        "global.wal.hook(pages, sample);",
    },
    "backend/core/src/db.rs": {
        "let db = crate::work::note_texts(db);",
        "pub(crate) fn prepare_built(&self, sql: &str) -> Result<Statement<'_>> {",
    },
    "backend/core/src/rebuild.rs": {
        "work: crate::worker::observe::Work,",
        "let start = std::time::Instant::now();",
        "let work = crate::worker::observe::Work::new(turn.visits, start)?;",
        "wakes.global.wal.turn(aud, work.write_lock_us);",
        "work,",
    },
    "backend/core/src/lib.rs": {"mod work;", "pub use work::RebuildWork;", "pub use refold::EntryVisits;"},
    "backend/core/src/refold.rs": {"pub(crate) fn held(db: &Connection, chat: AudienceId) -> Result<u64> {"},
    "backend/core/src/schema.rs": {"let _scope = store.meter.start(aud);"},
    "backend/core/src/store.rs": {
        "pub(crate) meter: crate::work::Meter,",
        "meter: crate::work::Meter::default(),",
        "store.meter.install(&mut store.conn)?;",
        "let _scope = self.meter.resume(aud);",
        "pub(crate) reader: crate::observe::IdleReader,",
        "reader: Default::default(),",
    },
    "backend/core/src/worker.rs": {
        "observed: observe::Counters,",
        "self.record_queued();",
        "let _work = store.meter.resume(aud);",
        "let before = store.meter.get(aud).total_vm_steps;",
        "work,",
        "self.record_step(store.meter.get(aud).total_vm_steps - before, cleanup, work);",
    },
}

GENERATED_FILE_SUFFIXES: Tuple[str, ...] = (
    "frb_generated.rs",
    "_generated.rs",
    ".pb.rs",
)

FILE_WARN_LINES = 1_500
FILE_FAIL_LINES = 2_500
CLONE_WARN_LINES = 15
CLONE_FAIL_LINES = 25
CLONE_WINDOW_TOKENS = 32
CLONE_MIN_TOKENS = 45
EXPECTED_K = 1_000


# =============================================================================
# Rust Lexer (zero-dependency, handles nested block comments, raw strings, etc.)
# =============================================================================

@dataclasses.dataclass(frozen=True)
class Token:
    kind: str  # "ident", "punct", "lit"
    text: str
    line: int  # 1-based


_TWO_CHAR_PUNCT = {
    "::", "->", "=>", "..", "==", "!=", "<=", ">=", "&&", "||",
    "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>",
}
_THREE_CHAR_PUNCT = {"..=", "...", "<<=", ">>="}


def lex_rust(src: str) -> List[Token]:
    """Tokenize Rust source, stripping whitespace & comments while keeping 1-based lines."""
    tokens: List[Token] = []
    n = len(src)
    i = 0
    line = 1

    while i < n:
        c = src[i]
        # Whitespace
        if c in " \t\r\n":
            if c == "\n":
                line += 1
            i += 1
            continue

        # Line comment
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
            continue

        # Nested block comment
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "\n":
                    line += 1
                    i += 1
                elif src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue

        # Raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#
        raw_prefix = 0
        if c == "r":
            raw_prefix = 1
        elif c in ("b", "c") and i + 1 < n and src[i + 1] == "r":
            raw_prefix = 2
        if raw_prefix:
            j = i + raw_prefix
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                start_line = line
                j += 1
                end_seq = '"' + ("#" * hashes)
                end_pos = src.find(end_seq, j)
                if end_pos == -1:
                    line += src[j:].count("\n")
                    i = n
                else:
                    line += src[j:end_pos].count("\n")
                    i = end_pos + len(end_seq)
                tokens.append(Token("lit", "RAW_STR", start_line))
                continue

        # Byte / C / normal string literals: "...", b"...", c"..."
        str_prefix = 0
        if c == '"':
            str_prefix = 0
        elif c in ("b", "c") and i + 1 < n and src[i + 1] == '"':
            str_prefix = 1
        if c == '"' or str_prefix:
            start_line = line
            i += str_prefix + 1
            buf = ['"']
            while i < n:
                ch = src[i]
                if ch == "\n":
                    line += 1
                if ch == "\\" and i + 1 < n:
                    if src[i + 1] == "\n":
                        line += 1
                    buf.append(src[i:i + 2])
                    i += 2
                    continue
                if ch == '"':
                    buf.append('"')
                    i += 1
                    break
                buf.append(ch)
                i += 1
            tokens.append(Token("lit", "".join(buf), start_line))
            continue

        # Byte char literal b'x'
        if c == "b" and i + 1 < n and src[i + 1] == "'":
            start_line = line
            i += 2
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if src[i] == "'":
                    i += 1
                    break
                if src[i] == "\n":
                    line += 1
                i += 1
            tokens.append(Token("lit", "BCHAR", start_line))
            continue

        # Char literal vs lifetime ('a vs 'a' / '\n')
        if c == "'":
            start_line = line
            if i + 1 < n and src[i + 1] == "\\":
                # Escaped char literal
                j = i + 2
                while j < n and src[j] != "'" and src[j] != "\n":
                    j += 1
                if j < n and src[j] == "'":
                    tokens.append(Token("lit", "CHAR", start_line))
                    i = j + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'" and src[i + 1] != "\n":
                tokens.append(Token("lit", "CHAR", start_line))
                i += 3
                continue
            # Lifetime
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            tokens.append(Token("ident", src[i:j], start_line))
            i = j
            continue

        # Raw identifier r#ident
        if c == "r" and i + 2 < n and src[i + 1] == "#" and (src[i + 2].isalpha() or src[i + 2] == "_"):
            start = i
            i += 2
            while i < n and (src[i].isalnum() or src[i] == "_"):
                i += 1
            tokens.append(Token("ident", src[start:i], line))
            continue

        # Identifier / keyword
        if c.isalpha() or c == "_":
            start = i
            i += 1
            while i < n and (src[i].isalnum() or src[i] == "_"):
                i += 1
            tokens.append(Token("ident", src[start:i], line))
            continue

        # Numeric literal
        if c.isdigit():
            start = i
            i += 1
            while i < n and (src[i].isalnum() or src[i] == "_"):
                i += 1
            tokens.append(Token("lit", src[start:i], line))
            continue

        # Punctuation (3-char, 2-char, 1-char)
        if i + 3 <= n and src[i:i + 3] in _THREE_CHAR_PUNCT:
            tokens.append(Token("punct", src[i:i + 3], line))
            i += 3
            continue
        if i + 2 <= n and src[i:i + 2] in _TWO_CHAR_PUNCT:
            tokens.append(Token("punct", src[i:i + 2], line))
            i += 2
            continue
        tokens.append(Token("punct", c, line))
        i += 1

    return tokens


def find_matching_delim(tokens: Sequence[Token], open_idx: int) -> int:
    """Return index of matching closing delimiter for `open_idx`, or `len(tokens) - 1`."""
    open_ch = tokens[open_idx].text
    close_ch = {"{": "}", "(": ")", "[": "]"}[open_ch]
    depth = 0
    for j in range(open_idx, len(tokens)):
        if tokens[j].kind == "punct":
            if tokens[j].text == open_ch:
                depth += 1
            elif tokens[j].text == close_ch:
                depth -= 1
                if depth == 0:
                    return j
    return len(tokens) - 1


def find_cfg_test_module_ranges(tokens: Sequence[Token]) -> List[Tuple[int, int]]:
    """Return token index ranges `(start, end_inclusive)` of `#[cfg(test)] mod ... { ... }`."""
    ranges: List[Tuple[int, int]] = []
    i = 0
    n = len(tokens)
    while i < n:
        if tokens[i].kind == "punct" and tokens[i].text == "#" and i + 1 < n and tokens[i + 1].text == "[":
            attr_start = i
            attr_end = find_matching_delim(tokens, i + 1)
            attr_tokens = [t.text for t in tokens[i + 2:attr_end]]
            is_cfg_test = attr_tokens == ["cfg", "(", "test", ")"]
            if is_cfg_test:
                # Skip any additional stacked attributes before `mod`
                j = attr_end + 1
                while j + 1 < n and tokens[j].text == "#" and tokens[j + 1].text == "[":
                    j = find_matching_delim(tokens, j + 1) + 1
                # Optional `pub` / `pub(...)`
                if j < n and tokens[j].text == "pub":
                    j += 1
                    if j < n and tokens[j].text == "(":
                        j = find_matching_delim(tokens, j) + 1
                if j + 2 < n and tokens[j].text == "mod" and tokens[j + 1].kind == "ident":
                    if tokens[j + 2].text == "{":
                        body_end = find_matching_delim(tokens, j + 2)
                        ranges.append((attr_start, body_end))
                        i = body_end + 1
                        continue
                    elif tokens[j + 2].text == ";":
                        ranges.append((attr_start, j + 2))
                        i = j + 3
                        continue
            i = attr_end + 1
            continue
        i += 1
    return ranges


def cfg_test_files(path: Path, tokens: Sequence[Token]) -> Set[Path]:
    """Return the files that `path` includes only as `#[cfg(test)] mod name;`."""
    found: Set[Path] = set()
    for start, end in find_cfg_test_module_ranges(tokens):
        texts = [t.text for t in tokens[start:end + 1]]
        if texts[-1] != ";":
            continue
        if "path" in texts:
            found.add(path.parent / texts[texts.index("path") + 2].strip('"'))
        else:
            own = path.stem in ("lib", "main", "mod")
            folder = path.parent if own else path.with_suffix("")
            found.add(folder / f"{texts[-2]}.rs")
    return found


def strip_cfg_test_modules(tokens: Sequence[Token]) -> List[Token]:
    """Return tokens excluding `#[cfg(test)] mod ... { ... }` blocks."""
    ranges = find_cfg_test_module_ranges(tokens)
    if not ranges:
        return list(tokens)
    out: List[Token] = []
    r_idx = 0
    for idx, tok in enumerate(tokens):
        while r_idx < len(ranges) and idx > ranges[r_idx][1]:
            r_idx += 1
        if r_idx < len(ranges) and ranges[r_idx][0] <= idx <= ranges[r_idx][1]:
            continue
        out.append(tok)
    return out


# =============================================================================
# Workspace discovery via `cargo metadata`
# =============================================================================

@dataclasses.dataclass
class CrateInfo:
    name: str
    pkg_id: str
    manifest_path: Path
    root_dir: Path
    src_dir: Path
    has_lib: bool
    features: Set[str]
    dependencies: List[dict]


def load_workspace(manifest_path: Path) -> Tuple[Path, List[CrateInfo]]:
    cmd = [
        "cargo", "metadata",
        "--format-version", "1",
        "--no-deps",
        "--offline",
        "--manifest-path", str(manifest_path),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if res.returncode != 0:
        raise RuntimeError(f"cargo metadata failed:\n{res.stderr}")
    meta = json.loads(res.stdout)
    ws_root = Path(meta["workspace_root"]).resolve()
    member_ids = set(meta["workspace_members"])
    crates: List[CrateInfo] = []
    for pkg in meta["packages"]:
        if pkg["id"] not in member_ids:
            continue
        mpath = Path(pkg["manifest_path"]).resolve()
        root_dir = mpath.parent
        has_lib = any(
            "lib" in t["kind"] or "cdylib" in t["kind"] or "rlib" in t["kind"]
            for t in pkg.get("targets", [])
        )
        crates.append(
            CrateInfo(
                name=pkg["name"],
                pkg_id=pkg["id"],
                manifest_path=mpath,
                root_dir=root_dir,
                src_dir=root_dir / "src",
                has_lib=has_lib,
                features=set(pkg.get("features", {})),
                dependencies=pkg.get("dependencies", []),
            )
        )
    crates.sort(key=lambda c: c.name)
    return ws_root, crates


def is_generated_rs(path: Path) -> bool:
    name = path.name
    return any(name.endswith(suf) for suf in GENERATED_FILE_SUFFIXES)


def prod_rs_files(crates: Sequence[CrateInfo]) -> List[Tuple[CrateInfo, Path]]:
    out: List[Tuple[CrateInfo, Path]] = []
    for cr in crates:
        if not cr.src_dir.is_dir():
            continue
        for p in sorted(cr.src_dir.rglob("*.rs")):
            if is_generated_rs(p):
                continue
            out.append((cr, p))
    return out


def rel_path(ws_root: Path, p: Path) -> str:
    try:
        return p.resolve().relative_to(ws_root).as_posix()
    except ValueError:
        return p.as_posix()


def find_dep_line_in_toml(manifest_path: Path, dep_name: str, rename: Optional[str]) -> int:
    key = rename or dep_name
    try:
        lines = manifest_path.read_text(encoding="utf-8").splitlines()
    except OSError:
        return 1
    pat = re.compile(rf"^\s*{re.escape(key)}\s*=")
    for idx, line in enumerate(lines, 1):
        if pat.match(line):
            return idx
    for idx, line in enumerate(lines, 1):
        if dep_name in line:
            return idx
    return 1


# =============================================================================
# (a) Dependency table check
# =============================================================================

# Every program that we ship opens its connections through one of these two.
# No test sees one of them lose the flag, because cargo joins features: the node
# has it from the forwarder too, and the forwarder's tests from the node. But the
# forwarder is built alone.
HYBRID_KEY_EXCHANGE = ("lalia-node", "lalia-forward")


def lacks_hybrid_key_exchange(dependencies: Sequence[dict]) -> bool:
    """No normal dependency on iroh, for every system and never optional, names the feature that brings X25519MLKEM768."""
    return not any(
        dep["name"] == "iroh" and dep.get("kind") is None and dep.get("target") is None and not dep.get("optional")
        and "tls-ring-ml-kem" in dep.get("features", [])
        for dep in dependencies
    )


def check_a_dependencies(ws_root: Path, crates: Sequence[CrateInfo]) -> Tuple[bool, List[str]]:
    lines: List[str] = ["=== (a) Dependency table (`structure-gate.md` §1) ==="]
    ws_names = {c.name for c in crates}
    failures: List[str] = []
    dev_edges: List[str] = []

    for cr in crates:
        if cr.name == "lalia-node":
            grants = [p for p in cr.src_dir.rglob("*.rs") for _ in re.finditer(r"\bCommandSource\s*::\s*Granted\b", p.read_text())]
            if grants != [cr.src_dir / "sync/app_writer.rs"]:
                failures.append(f"  FAIL: only the App writer may grant a command: {grants}")
        if cr.name in HYBRID_KEY_EXCHANGE and lacks_hybrid_key_exchange(cr.dependencies):
            failures.append(
                f"  FAIL {rel_path(ws_root, cr.manifest_path)}:1: `{cr.name}` must name iroh's "
                "`tls-ring-ml-kem` outside its test dependencies"
            )
        allowed_int = ALLOWED_INTERNAL_DEPS.get(cr.name)
        forbidden_ext = FORBIDDEN_EXTERNAL_DEPS.get(cr.name, ())
        only_ext = ONLY_EXTERNAL_DEPS.get(cr.name)
        if allowed_int is None:
            failures.append(
                f"  FAIL {rel_path(ws_root, cr.manifest_path)}:1: unknown workspace crate `{cr.name}` not in §1 table"
            )
            continue

        for dep in cr.dependencies:
            dep_name = dep["name"]
            kind = dep.get("kind")  # None = normal, "build", "dev"
            rename = dep.get("rename")
            optional = dep.get("optional", False)
            target = dep.get("target")
            line_no = find_dep_line_in_toml(cr.manifest_path, dep_name, rename)
            loc = f"{rel_path(ws_root, cr.manifest_path)}:{line_no}"
            edge_desc = f"{cr.name} -> {dep_name}"
            attrs = []
            if kind:
                attrs.append(kind)
            if rename:
                attrs.append(f"rename={rename}")
            if optional:
                attrs.append("optional")
            if target:
                attrs.append(f"target={target}")
            if attrs:
                edge_desc += f" [{', '.join(attrs)}]"

            if kind == "dev":
                if dep_name in ws_names:
                    dev_edges.append(f"  dev  {loc}: {edge_desc}")
                continue

            if dep_name in ws_names:
                if dep_name not in allowed_int:
                    failures.append(
                        f"  FAIL {loc}: forbidden internal edge {edge_desc} "
                        f"(allowed: {sorted(allowed_int) or 'none'})"
                    )
                elif only_ext is not None and dep["uses_default_features"]:
                    failures.append(f"  FAIL {loc}: {edge_desc} must not use default features")
            else:
                if only_ext is not None and dep_name not in only_ext:
                    failures.append(
                        f"  FAIL {loc}: forbidden external dependency {edge_desc} "
                        f"(allowed: {sorted(only_ext)})"
                    )
                for bad in forbidden_ext:
                    if dep_name == bad or dep_name.startswith(bad + "-") or dep_name.startswith(bad + "_"):
                        failures.append(
                            f"  FAIL {loc}: forbidden external dependency {edge_desc} "
                            f"(crate `{cr.name}` must not depend on `{bad}*`)"
                        )

    if failures:
        lines.extend(failures)
    else:
        lines.append("  PASS: all internal & restricted external dependency edges match §1")
    if dev_edges:
        lines.append("  Internal dev-dependencies (informational):")
        lines.extend(dev_edges)
    return (len(failures) == 0), lines


# =============================================================================
# (b) Public API surface snapshot (rustdoc JSON, normal + test-support builds)
# =============================================================================

def fmt_type(ty: object) -> str:
    if ty is None:
        return "()"
    if isinstance(ty, str):
        return ty
    if not isinstance(ty, dict):
        return str(ty)
    if "primitive" in ty:
        return ty["primitive"]
    if "generic" in ty:
        return ty["generic"]
    if "resolved_path" in ty:
        rp = ty["resolved_path"]
        out = rp.get("path") or rp.get("name") or "?"
        args = rp.get("args")
        if isinstance(args, dict):
            if "angle_bracketed" in args:
                ab = args["angle_bracketed"]
                parts = []
                for a in ab.get("args", []):
                    if "lifetime" in a:
                        parts.append(a["lifetime"])
                    elif "type" in a:
                        parts.append(fmt_type(a["type"]))
                    elif "const" in a:
                        parts.append(str(a["const"].get("expr", "_")))
                    elif "infer" in a:
                        parts.append("_")
                for b in ab.get("constraints", []):
                    bname = b.get("name", "?")
                    binding = b.get("binding", {})
                    if "equality" in binding:
                        eq = binding["equality"]
                        val = fmt_type(eq.get("type")) if "type" in eq else str(eq)
                        parts.append(f"{bname} = {val}")
                    else:
                        parts.append(bname)
                if parts:
                    out += "<" + ", ".join(parts) + ">"
            elif "parenthesized" in args:
                pa = args["parenthesized"]
                ins = ", ".join(fmt_type(t) for t in pa.get("inputs", []))
                ret = pa.get("output")
                out += f"({ins})" + (f" -> {fmt_type(ret)}" if ret is not None else "")
        return out
    if "borrowed_ref" in ty:
        br = ty["borrowed_ref"]
        lt = (br["lifetime"] + " ") if br.get("lifetime") else ""
        mut = "mut " if br.get("is_mutable") else ""
        return f"&{lt}{mut}{fmt_type(br['type'])}"
    if "raw_pointer" in ty:
        rp = ty["raw_pointer"]
        mut = "mut " if rp.get("is_mutable") else "const "
        return f"*{mut}{fmt_type(rp['type'])}"
    if "slice" in ty:
        return f"[{fmt_type(ty['slice'])}]"
    if "array" in ty:
        arr = ty["array"]
        return f"[{fmt_type(arr['type'])}; {arr.get('len', '_')}]"
    if "tuple" in ty:
        return "(" + ", ".join(fmt_type(t) for t in ty["tuple"]) + ")"
    if "impl_trait" in ty:
        return "impl " + " + ".join(fmt_bound(b) for b in ty["impl_trait"])
    if "dyn_trait" in ty:
        dt = ty["dyn_trait"]
        traits = [fmt_poly_trait(t) for t in dt.get("traits", [])]
        if dt.get("lifetime"):
            traits.append(dt["lifetime"])
        return "dyn " + " + ".join(traits)
    if "function_pointer" in ty:
        fp = ty["function_pointer"]
        sig = fp.get("sig", {})
        ins = ", ".join(fmt_type(p[1]) for p in sig.get("inputs", []))
        ret = sig.get("output")
        return f"fn({ins})" + (f" -> {fmt_type(ret)}" if ret is not None else "")
    if "qualified_path" in ty:
        qp = ty["qualified_path"]
        self_t = fmt_type(qp.get("self_type"))
        tr = qp.get("trait")
        tr_s = f" as {tr.get('path', '?')}" if isinstance(tr, dict) and tr.get("path") else ""
        return f"<{self_t}{tr_s}>::{qp.get('name', '?')}"
    if "infer" in ty:
        return "_"
    return json.dumps(ty, sort_keys=True)


def fmt_poly_trait(pt: dict) -> str:
    tr = pt.get("trait", {})
    return fmt_type({"resolved_path": tr}) if isinstance(tr, dict) else str(tr)


def fmt_bound(b: dict) -> str:
    if "trait_bound" in b:
        return fmt_poly_trait(b["trait_bound"])
    if "outlives" in b:
        return b["outlives"]
    if "use" in b:
        # Each one is {"param": "T"} or {"lifetime": "'a"}.
        return "use<" + ", ".join(name for arg in b["use"] for name in arg.values()) + ">"
    return "?"


def fmt_generics(g: Optional[dict]) -> str:
    if not g:
        return ""
    params = []
    for p in g.get("params", []):
        name = p.get("name", "?")
        kind = p.get("kind", {})
        if "lifetime" in kind:
            params.append(name)
        elif "const" in kind:
            params.append(f"const {name}: {fmt_type(kind['const'].get('type'))}")
        elif "type" in kind:
            t = kind["type"]
            if t.get("is_synthetic"):
                continue
            bounds = [fmt_bound(b) for b in t.get("bounds", [])]
            params.append(f"{name}: {' + '.join(bounds)}" if bounds else name)
    return f"<{', '.join(params)}>" if params else ""


def fmt_fn_sig(name: str, fn: dict) -> str:
    hdr = fn.get("header", {})
    mods = []
    if hdr.get("is_const"):
        mods.append("const")
    if hdr.get("is_async"):
        mods.append("async")
    if hdr.get("is_unsafe"):
        mods.append("unsafe")
    prefix = (" ".join(mods) + " ") if mods else ""
    gens = fmt_generics(fn.get("generics"))
    sig = fn.get("sig", {})
    ins = ", ".join(f"{pname}: {fmt_type(pty)}" for pname, pty in sig.get("inputs", []))
    out = sig.get("output")
    ret = f" -> {fmt_type(out)}" if out is not None else ""
    return f"{prefix}fn {name}{gens}({ins}){ret}"


def render_rustdoc_surface(doc: dict) -> List[str]:
    """Extract deterministic sorted public API surface lines from rustdoc JSON."""
    idx = doc["index"]
    lines: Set[str] = set()
    visited_mods: Set[Tuple[str, str]] = set()

    def get_item(item_id: object) -> Optional[dict]:
        return idx.get(str(item_id))

    def emit_impls(type_path: str, impl_ids: Sequence[object]) -> None:
        for iid in impl_ids:
            imp_item = get_item(iid)
            if not imp_item or "impl" not in imp_item["inner"]:
                continue
            imp = imp_item["inner"]["impl"]
            if imp.get("is_synthetic") or imp.get("blanket_impl") is not None:
                continue
            tr = imp.get("trait")
            if tr is not None:
                tr_name = fmt_type({"resolved_path": tr})
                lines.add(f"impl {tr_name} for {type_path}")
                continue
            # Inherent impl: emit every public method/assoc item
            for mid in imp.get("items", []):
                m = get_item(mid)
                if not m or m.get("visibility") != "public":
                    continue
                mname = m.get("name") or "?"
                minner = m["inner"]
                if "function" in minner:
                    lines.add(f"pub {type_path}::{fmt_fn_sig(mname, minner['function'])}")
                elif "assoc_const" in minner:
                    ac = minner["assoc_const"]
                    lines.add(f"pub const {type_path}::{mname}: {fmt_type(ac.get('type'))}")
                elif "assoc_type" in minner:
                    lines.add(f"pub type {type_path}::{mname}")

    def walk_item(prefix: str, item_id: object) -> None:
        item = get_item(item_id)
        if not item:
            return
        inner = item["inner"]
        name = item.get("name") or ""
        path = f"{prefix}::{name}" if prefix and name else (prefix or name)

        if "module" in inner:
            key = (path, str(item_id))
            if key in visited_mods:
                return
            visited_mods.add(key)
            lines.add(f"pub mod {path}")
            for child_id in inner["module"].get("items", []):
                walk_item(path, child_id)
            return

        if "use" in inner:
            u = inner["use"]
            alias = u.get("name") or ""
            source = u.get("source") or ""
            if u.get("is_glob"):
                lines.add(f"pub use {prefix}::{source}::*")
            else:
                lines.add(f"pub use {prefix}::{alias} (= {source})")
            target_id = u.get("id")
            if target_id is not None and get_item(target_id) is not None:
                titem = get_item(target_id)
                if titem and "module" in titem["inner"] and u.get("is_glob"):
                    for child_id in titem["inner"]["module"].get("items", []):
                        walk_item(prefix, child_id)
                elif titem and not u.get("is_glob"):
                    tpath = f"{prefix}::{alias}" if prefix else alias
                    walk_reexported_target(tpath, titem)
            return

        walk_reexported_target(path, item)

    def walk_reexported_target(path: str, item: dict) -> None:
        inner = item["inner"]
        if "struct" in inner:
            st = inner["struct"]
            gens = fmt_generics(st.get("generics"))
            lines.add(f"pub struct {path}{gens}")
            kind = st.get("kind", {})
            if isinstance(kind, dict) and "plain" in kind:
                for fid in kind["plain"].get("fields", []):
                    f = get_item(fid)
                    if f and f.get("visibility") == "public":
                        fty = f["inner"].get("struct_field")
                        lines.add(f"  pub field {path}.{f.get('name')}: {fmt_type(fty)}")
            elif isinstance(kind, dict) and "tuple" in kind:
                for idx_f, fid in enumerate(kind["tuple"]):
                    if fid is None:
                        continue
                    f = get_item(fid)
                    if f and f.get("visibility") == "public":
                        fty = f["inner"].get("struct_field")
                        lines.add(f"  pub field {path}.{idx_f}: {fmt_type(fty)}")
            emit_impls(path, st.get("impls", []))
        elif "enum" in inner:
            en = inner["enum"]
            gens = fmt_generics(en.get("generics"))
            lines.add(f"pub enum {path}{gens}")
            for vid in en.get("variants", []):
                v = get_item(vid)
                if not v:
                    continue
                vname = v.get("name", "?")
                vk = v["inner"].get("variant", {}).get("kind")
                if vk == "plain":
                    lines.add(f"  variant {path}::{vname}")
                elif isinstance(vk, dict) and "tuple" in vk:
                    ftys = []
                    for fid in vk["tuple"]:
                        f = get_item(fid) if fid is not None else None
                        ftys.append(fmt_type(f["inner"].get("struct_field")) if f else "_")
                    lines.add(f"  variant {path}::{vname}({', '.join(ftys)})")
                elif isinstance(vk, dict) and "struct" in vk:
                    fparts = []
                    for fid in vk["struct"].get("fields", []):
                        f = get_item(fid)
                        if f:
                            fparts.append(f"{f.get('name')}: {fmt_type(f['inner'].get('struct_field'))}")
                    lines.add(f"  variant {path}::{vname} {{ {', '.join(fparts)} }}")
            emit_impls(path, en.get("impls", []))
        elif "trait" in inner:
            tr = inner["trait"]
            gens = fmt_generics(tr.get("generics"))
            lines.add(f"pub trait {path}{gens}")
            for mid in tr.get("items", []):
                m = get_item(mid)
                if not m:
                    continue
                mname = m.get("name", "?")
                mi = m["inner"]
                if "function" in mi:
                    lines.add(f"  {path}::{fmt_fn_sig(mname, mi['function'])}")
                elif "assoc_type" in mi:
                    lines.add(f"  type {path}::{mname}")
                elif "assoc_const" in mi:
                    lines.add(f"  const {path}::{mname}: {fmt_type(mi['assoc_const'].get('type'))}")
        elif "function" in inner:
            lines.add(f"pub {fmt_fn_sig(path, inner['function'])}")
        elif "type_alias" in inner:
            ta = inner["type_alias"]
            lines.add(f"pub type {path}{fmt_generics(ta.get('generics'))} = {fmt_type(ta.get('type'))}")
        elif "constant" in inner:
            lines.add(f"pub const {path}: {fmt_type(inner['constant'].get('type'))}")
        elif "static" in inner:
            lines.add(f"pub static {path}: {fmt_type(inner['static'].get('type'))}")
        elif "macro" in inner:
            lines.add(f"pub macro {path}!")

    root = get_item(doc["root"])
    if root:
        walk_item("", doc["root"])
    return sorted(lines)


def snapshot_problems(folder: Path, expected: Set[str]) -> List[str]:
    saved = {p.name for p in folder.glob("*.api.txt") if p.is_file()}
    return [
        *(f"  FAIL missing snapshot: {folder / name}" for name in sorted(expected - saved)),
        *(f"  FAIL unexpected snapshot: {folder / name}" for name in sorted(saved - expected)),
    ]


def check_b_public_surface(
    manifest_path: Path,
    crates: Sequence[CrateInfo],
    target_dir: Path,
    snapshot_dir: Optional[Path],
    update_snapshots: bool,
) -> Tuple[bool, List[str]]:
    lines: List[str] = ["=== (b) Public API surface snapshot (normal + test-support) ==="]
    ok = True
    env = os.environ.copy()
    env["RUSTC_BOOTSTRAP"] = "1"
    expected: Set[str] = set()

    for cr in crates:
        if not cr.has_lib:
            continue
        configs: List[Tuple[str, List[str]]] = [("normal", [])]
        if "test-support" in cr.features:
            configs.append(("test-support", ["--features", "test-support"]))

        for cfg_name, extra_args in configs:
            name = f"{cr.name}.{cfg_name}.api.txt"
            expected.add(name)
            cmd = [
                "cargo", "rustdoc",
                "--offline",
                "--manifest-path", str(manifest_path),
                "--target-dir", str(target_dir),
                "-p", cr.name,
                "--lib",
                *extra_args,
                "--",
                "-Z", "unstable-options",
                "--output-format", "json",
            ]
            res = subprocess.run(cmd, env=env, capture_output=True, text=True, check=False)
            if res.returncode != 0:
                ok = False
                lines.append(f"  FAIL {cr.name} ({cfg_name}): cargo rustdoc failed:")
                for err_line in res.stderr.strip().splitlines()[-8:]:
                    lines.append(f"    {err_line}")
                continue

            json_name = cr.name.replace("-", "_") + ".json"
            json_path = target_dir / "doc" / json_name
            if not json_path.is_file():
                ok = False
                lines.append(f"  FAIL {cr.name} ({cfg_name}): missing {json_path}")
                continue
            doc = json.loads(json_path.read_text(encoding="utf-8"))
            surface = render_rustdoc_surface(doc)
            rendered = "\n".join(surface) + "\n"

            if snapshot_dir is not None:
                snap_file = snapshot_dir / name
                if update_snapshots:
                    snapshot_dir.mkdir(parents=True, exist_ok=True)
                    snap_file.write_text(rendered, encoding="utf-8")
                    lines.append(f"  UPDATED {snap_file.name}: {len(surface)} public items")
                elif snap_file.is_file():
                    old_lines = snap_file.read_text(encoding="utf-8").splitlines()
                    if old_lines != surface:
                        ok = False
                        lines.append(
                            f"  FAIL {cr.name} ({cfg_name}): public surface drifted vs {snap_file} "
                            f"(run with --update-snapshots if intentional):"
                        )
                        diff = list(
                            difflib.unified_diff(
                                old_lines, surface, fromfile="saved", tofile="current", lineterm=""
                            )
                        )
                        for dl in diff[:40]:
                            lines.append(f"    {dl}")
                        if len(diff) > 40:
                            lines.append(f"    ... ({len(diff) - 40} more diff lines)")
                    else:
                        lines.append(f"  PASS {cr.name} ({cfg_name}): {len(surface)} public items match snapshot")
            else:
                lines.append(f"  PASS {cr.name} ({cfg_name}): {len(surface)} public items compiled & extracted")

    if snapshot_dir is not None:
        problems = snapshot_problems(snapshot_dir, expected)
        lines.extend(problems)
        ok = ok and not problems
    return ok, lines


# =============================================================================
# (c) Production timers / sleeps / timeouts / intervals
# =============================================================================

_TIMER_CALL_NAMES = {"sleep", "sleep_until", "timeout", "timeout_at", "interval", "interval_at"}


def check_c_timers(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
    tokenized: Dict[Path, Tuple[List[str], List[Token]]],
) -> Tuple[bool, List[str]]:
    lines: List[str] = ["=== (c) Production timers / sleeps / timeouts / intervals ==="]
    findings: List[str] = []

    for _cr, path in files:
        rp = rel_path(ws_root, path)
        if any(rp.endswith(allowed) for allowed in ALLOWED_TIMER_MODULES):
            continue
        src_lines, prod_tokens = tokenized[path]
        seen_lines: Set[int] = set()
        n = len(prod_tokens)
        # 1. Catch `use ...::time::{..., sleep/timeout/interval, ...}` and `use ...::thread::{..., sleep, ...}`
        idx = 0
        while idx < n:
            if prod_tokens[idx].text in ("time", "thread") and idx + 2 < n and prod_tokens[idx + 1].text == "::" and prod_tokens[idx + 2].text == "{":
                end_b = find_matching_delim(prod_tokens, idx + 2)
                for k in range(idx + 3, end_b):
                    tk = prod_tokens[k]
                    if tk.kind == "ident" and tk.text in _TIMER_CALL_NAMES and tk.line not in seen_lines:
                        seen_lines.add(tk.line)
                        findings.append(f"  FAIL {rp}:{tk.line}: {src_lines[tk.line - 1].strip()}")
                idx = end_b + 1
                continue
            idx += 1

        # 2. Catch qualified uses/calls (`time::sleep`, `thread::sleep`, `tokio::time::timeout`) and bare calls
        for idx, tok in enumerate(prod_tokens):
            if tok.kind != "ident" or tok.text not in _TIMER_CALL_NAMES:
                continue
            prev_text = prod_tokens[idx - 1].text if idx >= 1 else ""
            prev_is_path = prev_text == "::"
            prev2 = prod_tokens[idx - 2].text if idx >= 2 else ""
            next_is_call = idx + 1 < n and prod_tokens[idx + 1].text in ("(", "::")
            is_timer_use = prev_is_path and prev2 in ("time", "thread")
            is_timer_call = next_is_call and (
                (prev_is_path and prev2 in ("time", "thread", "tokio"))
                or (prev_text not in (".", "fn"))
            )
            if (is_timer_use or is_timer_call) and tok.line not in seen_lines:
                seen_lines.add(tok.line)
                snippet = src_lines[tok.line - 1].strip()
                findings.append(f"  FAIL {rp}:{tok.line}: {snippet}")

    if findings:
        lines.extend(findings)
    else:
        lines.append("  PASS: zero unauthorized production sleeps/timeouts/intervals")
    return (len(findings) == 0), lines


# =============================================================================
# (d) Production `cfg(test)` / `test-support` inventory
# =============================================================================

def is_allowed_test_hook_path(rp: str) -> bool:
    for pat in ALLOWED_TEST_HOOK_PATHS:
        if pat.endswith("/") and pat in rp:
            return True
        if rp.endswith(pat):
            return True
    return False


def product_targets(expr: List[str], features: Set[str]) -> Set[str]:
    """Desktop targets reachable through positive cfg terms without test or test-support."""
    systems = {"linux", "macos", "windows"}
    if expr == ["windows"]:
        return {"windows"}
    if expr == ["unix"]:
        return systems - {"windows"}
    if len(expr) == 3 and expr[1] == "=":
        value = expr[2].strip('"')
        if expr[0] == "target_os":
            return systems & {value}
        if expr[0] == "feature" and value in features and value != "test-support":
            return systems
    # Unknown and negated predicates cannot justify an exemption. In
    # particular, all(windows, test) has no production alternative.
    if len(expr) < 4 or expr[0] not in ("all", "any") or expr[1] != "(" or expr[-1] != ")":
        return set()
    parts = []
    depth, start = 0, 2
    for i in range(start, len(expr) - 1):
        if expr[i] == "," and depth == 0:
            parts.append(product_targets(expr[start:i], features))
            start = i + 1
        elif expr[i] == "(":
            depth += 1
        elif expr[i] == ")":
            depth -= 1
    if start < len(expr) - 1:
        parts.append(product_targets(expr[start:-1], features))
    return set.intersection(*parts) if expr[0] == "all" else set.union(*parts)


def check_d_test_hooks(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
    raw_tokens_by_file: Dict[Path, Tuple[List[str], List[Token]]],
) -> Tuple[bool, List[str]]:
    lines: List[str] = ["=== (d) Production cfg(test) / test-support inventory ==="]
    disallowed: List[str] = []
    allowed_notes: List[str] = []

    for cr, path in files:
        rp = rel_path(ws_root, path)
        src_lines, tokens = raw_tokens_by_file[path]
        test_mod_ranges = find_cfg_test_module_ranges(tokens)
        in_test_mod_starts = {s for s, _ in test_mod_ranges}

        i = 0
        n = len(tokens)
        while i < n:
            if tokens[i].kind == "punct" and tokens[i].text == "#" and i + 1 < n and tokens[i + 1].text == "[":
                attr_start = i
                attr_end = find_matching_delim(tokens, i + 1)
                # Skip real `#[cfg(test)] mod ...` blocks (§6)
                if attr_start in in_test_mod_starts:
                    for s, e in test_mod_ranges:
                        if s == attr_start:
                            i = e + 1
                            break
                    continue

                attr_slice = tokens[i + 2:attr_end]
                attr_texts = [t.text for t in attr_slice]
                has_test_cfg = False
                if attr_texts and attr_texts[0] in ("cfg", "cfg_attr"):
                    if "test" in attr_texts or '"test-support"' in attr_texts:
                        has_test_cfg = True

                if has_test_cfg:
                    # Peek at the item right after stacked attributes
                    j = attr_end + 1
                    while j + 1 < n and tokens[j].text == "#" and tokens[j + 1].text == "[":
                        j = find_matching_delim(tokens, j + 1) + 1
                    item_line = tokens[j].line if j < n else tokens[attr_start].line
                    item_snippet = src_lines[item_line - 1].strip() if item_line <= len(src_lines) else ""
                    attr_snippet = src_lines[tokens[attr_start].line - 1].strip()

                    # Allow observe / fault module declarations & files + node observe forwarder
                    is_observe_or_fault = (
                        is_allowed_test_hook_path(rp)
                        or item_snippet in METER_HOOKS.get(rp, ())
                        or re.search(r"\bmod\s+(observe|fault|store_fault)\b", item_snippet) is not None
                        or re.search(r"\buse\b.*\b(observe|StoreFault)\b", item_snippet) is not None
                        or (rp == "backend/node/src/lib.rs" and item_snippet == "pub use fault::PublishFault;")
                        or (rp == "backend/node/src/lib.rs" and item_snippet == "mod schedule;")
                        or re.search(r"\bfn\s+observe_snapshot\b", item_snippet) is not None
                    )
                    entry = f"{rp}:{tokens[attr_start].line}: {attr_snippet}  ->  {item_snippet}"
                    if is_observe_or_fault or (
                        attr_texts[0] == "cfg" and product_targets(attr_texts[2:-1], cr.features)
                    ):
                        allowed_notes.append(f"  OK   {entry}")
                    else:
                        disallowed.append(f"  FAIL {entry}")
                i = attr_end + 1
                continue
            # Also catch `cfg!(test)` / `cfg!(feature = "test-support")` macro expressions
            if (
                tokens[i].kind == "ident"
                and tokens[i].text == "cfg"
                and i + 2 < n
                and tokens[i + 1].text == "!"
                and tokens[i + 2].text in ("(", "[", "{")
            ):
                macro_end = find_matching_delim(tokens, i + 2)
                macro_texts = [t.text for t in tokens[i + 3:macro_end]]
                if "test" in macro_texts or '"test-support"' in macro_texts:
                    line_no = tokens[i].line
                    snippet = src_lines[line_no - 1].strip()
                    entry = f"{rp}:{line_no}: {snippet}"
                    if is_allowed_test_hook_path(rp):
                        allowed_notes.append(f"  OK   {entry}")
                    else:
                        disallowed.append(f"  FAIL {entry}")
                i = macro_end + 1
                continue
            i += 1

    if disallowed:
        lines.extend(disallowed)
    else:
        lines.append("  PASS: zero disallowed cfg(test)/test-support items in production crates")
    if allowed_notes:
        lines.append("  Allowed observe/fault hooks:")
        lines.extend(allowed_notes)
    return (len(disallowed) == 0), lines


# =============================================================================
# (e) Production default K == 1_000
# =============================================================================

_K_CONST_RE = re.compile(
    r"\bconst\s+(?:DEFAULT_)?REBUILD_CHUNK_SIZE\s*:\s*usize\s*=\s*([0-9][0-9_]*)\s*;"
)


def check_e_chunk_size_k(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
) -> Tuple[bool, List[str]]:
    lines: List[str] = [f"=== (e) Production default K == {EXPECTED_K} ==="]
    found: List[Tuple[str, int, int, str]] = []

    for cr, path in files:
        if cr.name not in ("lalia-core", "lalia-node"):
            continue
        rp = rel_path(ws_root, path)
        for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            m = _K_CONST_RE.search(line)
            if m:
                val = int(m.group(1).replace("_", ""))
                found.append((rp, lineno, val, line.strip()))

    if not found:
        lines.append("  FAIL: no `const [DEFAULT_]REBUILD_CHUNK_SIZE: usize = 1_000;` found in core/node")
        return False, lines

    ok = True
    for rp, lineno, val, snippet in found:
        if val != EXPECTED_K:
            ok = False
            lines.append(f"  FAIL {rp}:{lineno}: K = {val} (expected {EXPECTED_K}): {snippet}")
        else:
            lines.append(f"  PASS {rp}:{lineno}: K = {val}: {snippet}")
    return ok, lines


# =============================================================================
# (f) Token-based copy-paste clone detector
# =============================================================================

def _filter_clone_tokens(tokens: Sequence[Token]) -> List[Token]:
    """Keep tokens from production code, skipping top-level `use ...;` statements."""
    out: List[Token] = []
    i = 0
    n = len(tokens)
    while i < n:
        # Skip `use ...;` or `pub use ...;`
        j = i
        if tokens[j].text == "pub":
            j += 1
            if j < n and tokens[j].text == "(":
                j = find_matching_delim(tokens, j) + 1
        if j < n and tokens[j].text == "use":
            while j < n and tokens[j].text != ";":
                j += 1
            i = j + 1
            continue
        out.append(tokens[i])
        i += 1
    return out


def check_f_clones(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
    tokenized: Dict[Path, Tuple[List[str], List[Token]]],
) -> Tuple[bool, List[str]]:
    lines: List[str] = [
        f"=== (f) Production token clone detector (FAIL > {CLONE_FAIL_LINES} lines, WARN {CLONE_WARN_LINES}..={CLONE_FAIL_LINES}) ==="
    ]
    # Flatten all production files into one indexed list with per-file token arrays
    file_entries: List[Tuple[str, List[Token], List[str]]] = []
    for _cr, path in files:
        _, prod_toks = tokenized[path]
        ctoks = _filter_clone_tokens(prod_toks)
        if len(ctoks) < CLONE_MIN_TOKENS:
            continue
        texts = [
            "STR" if (t.kind == "lit" and (t.text == "RAW_STR" or t.text.startswith('"'))) else t.text
            for t in ctoks
        ]
        file_entries.append((rel_path(ws_root, path), ctoks, texts))

    # Index all windows of length W -> list of (file_idx, start_tok_idx)
    W = CLONE_WINDOW_TOKENS
    index: Dict[Tuple[str, ...], List[Tuple[int, int]]] = collections.defaultdict(list)
    for fidx, (_rp, _ctoks, texts) in enumerate(file_entries):
        for pos in range(0, len(texts) - W + 1):
            index[tuple(texts[pos:pos + W])].append((fidx, pos))

    # Extend maximal matching pairs (avoid re-extending interior positions!)
    raw_clones: List[Tuple[int, int, str, int, int, str, int, int]] = []
    seen_diags: Set[Tuple[int, int, int]] = set()

    for occs in index.values():
        if len(occs) < 2 or len(occs) > 20:
            # Skip ultra-repetitive boilerplate (e.g. >20 identical tiny macros/derives)
            continue
        for a_i in range(len(occs)):
            f1, p1 = occs[a_i]
            t1 = file_entries[f1][2]
            c1 = file_entries[f1][1]
            for b_i in range(a_i + 1, len(occs)):
                f2, p2 = occs[b_i]
                if f1 == f2 and abs(p2 - p1) < CLONE_MIN_TOKENS:
                    continue
                diag = (f1, f2, p2 - p1)
                if diag in seen_diags:
                    continue
                t2 = file_entries[f2][2]
                c2 = file_entries[f2][1]
                # Only start from left-maximal positions
                if p1 > 0 and p2 > 0 and t1[p1 - 1] == t2[p2 - 1]:
                    continue
                length = W
                while (
                    p1 + length < len(t1)
                    and p2 + length < len(t2)
                    and t1[p1 + length] == t2[p2 + length]
                ):
                    if f1 == f2 and p1 + length >= p2:
                        break
                    length += 1
                if length < CLONE_MIN_TOKENS:
                    continue
                # Must contain at least one statement separator or brace (ignore pure data tables)
                span_texts = t1[p1:p1 + length]
                if ";" not in span_texts and "{" not in span_texts:
                    continue
                seen_diags.add(diag)
                s1, e1 = c1[p1].line, c1[p1 + length - 1].line
                s2, e2 = c2[p2].line, c2[p2 + length - 1].line
                span_lines = min(e1 - s1 + 1, e2 - s2 + 1)
                if span_lines >= CLONE_WARN_LINES:
                    raw_clones.append(
                        (span_lines, length, file_entries[f1][0], s1, e1, file_entries[f2][0], s2, e2)
                    )

    # Sort largest first & drop subsumed overlapping clone reports
    raw_clones.sort(key=lambda x: (-x[0], -x[1], x[2], x[3]))
    kept: List[Tuple[int, int, str, int, int, str, int, int]] = []
    for cl in raw_clones:
        _, _, f1, s1, e1, f2, s2, e2 = cl
        subsumed = False
        for _, _, kf1, ks1, ke1, kf2, ks2, ke2 in kept:
            if (f1 == kf1 and f2 == kf2 and ks1 <= s1 and e1 <= ke1 and ks2 <= s2 and e2 <= ke2):
                subsumed = True
                break
        if not subsumed:
            kept.append(cl)

    fail_count = 0
    for span_lines, tok_len, f1, s1, e1, f2, s2, e2 in kept:
        tag = "FAIL" if span_lines > CLONE_FAIL_LINES else "WARN"
        if tag == "FAIL":
            fail_count += 1
        lines.append(
            f"  {tag} {f1}:{s1}-{e1} <-> {f2}:{s2}-{e2} ({span_lines} lines, {tok_len} tokens)"
        )

    if not kept:
        lines.append(f"  PASS: zero clones >= {CLONE_WARN_LINES} lines")
    elif fail_count == 0:
        lines.append(f"  PASS: zero clones > {CLONE_FAIL_LINES} lines ({len(kept)} warnings in {CLONE_WARN_LINES}..={CLONE_FAIL_LINES})")
    return (fail_count == 0), lines


# =============================================================================
# (g) Per-file line budget
# =============================================================================

def check_g_file_sizes(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
) -> Tuple[bool, List[str]]:
    lines: List[str] = [
        f"=== (g) Production file sizes (WARN > {FILE_WARN_LINES}, FAIL > {FILE_FAIL_LINES}) ==="
    ]
    ok = True
    by_crate: Dict[str, int] = collections.defaultdict(int)
    total = 0
    flagged: List[str] = []

    for cr, path in files:
        count = len(path.read_text(encoding="utf-8").splitlines())
        by_crate[cr.name] += count
        total += count
        rp = rel_path(ws_root, path)
        if count > FILE_FAIL_LINES:
            ok = False
            flagged.append(f"  FAIL {rp}:1 ({count} lines > {FILE_FAIL_LINES})")
        elif count > FILE_WARN_LINES:
            flagged.append(f"  WARN {rp}:1 ({count} lines > {FILE_WARN_LINES})")

    lines.extend(flagged)
    if ok and not flagged:
        lines.append(f"  PASS: all production files <= {FILE_WARN_LINES} lines")
    elif ok:
        lines.append(f"  PASS: all production files <= {FILE_FAIL_LINES} lines")
    summary = ", ".join(f"{k}={v}" for k, v in sorted(by_crate.items()))
    lines.append(f"  Total prod Rust lines (excl. generated): {total} ({summary})")
    return ok, lines


# =============================================================================
# (h) Review aid (non-failing): `.ok()`, `.unwrap_or*`, `let Ok`, `filter_map(Result::ok)`
# =============================================================================

def check_h_review_aid(
    ws_root: Path,
    files: Sequence[Tuple[CrateInfo, Path]],
    tokenized: Dict[Path, Tuple[List[str], List[Token]]],
    full_review: bool = False,
) -> Tuple[bool, List[str]]:
    lines: List[str] = [
        "=== (h) Review aid (non-failing): .ok() / .unwrap_or* / let Ok / filter_map(Result::ok) in core ==="
    ]
    core_crates = {cr.name for cr, _ in files if cr.name == "lalia-core"}
    target_crates = core_crates if core_crates else {"lalia-node"}
    if not core_crates:
        lines.append("  (note: `lalia-core` not split yet; scanning `lalia-node/src/{store,feature_seam}.rs`)")

    hits: List[str] = []
    for cr, path in files:
        if cr.name not in target_crates:
            continue
        rp = rel_path(ws_root, path)
        if not core_crates and path.name not in ("store.rs", "feature_seam.rs"):
            continue
        src_lines, prod_tokens = tokenized[path]
        seen_lines: Set[int] = set()
        n = len(prod_tokens)
        for i, tok in enumerate(prod_tokens):
            match_kind: Optional[str] = None
            if tok.text == "." and i + 2 < n:
                nxt = prod_tokens[i + 1].text
                nxt2 = prod_tokens[i + 2].text
                if nxt == "ok" and nxt2 == "(":
                    match_kind = ".ok()"
                elif nxt in ("unwrap_or", "unwrap_or_else", "unwrap_or_default") and nxt2 == "(":
                    match_kind = f".{nxt}()"
                elif nxt == "filter_map" and nxt2 == "(":
                    # Check tokens inside filter_map(...) for `Result::ok`
                    end_p = find_matching_delim(prod_tokens, i + 2)
                    inner_s = "".join(t.text for t in prod_tokens[i + 3:end_p])
                    if "Result::ok" in inner_s:
                        match_kind = "filter_map(Result::ok)"
            elif tok.text == "let" and i + 1 < n and prod_tokens[i + 1].text == "Ok":
                match_kind = "let Ok"
            if match_kind and tok.line not in seen_lines:
                seen_lines.add(tok.line)
                snippet = src_lines[tok.line - 1].strip()
                hits.append(f"  INFO {rp}:{tok.line} [{match_kind}]: {snippet}")

    lines.append(f"  Found {len(hits)} sites to review:")
    if full_review or len(hits) <= 80:
        lines.extend(hits)
    else:
        lines.extend(hits[:80])
        lines.append(f"  ... ({len(hits) - 80} more sites omitted; pass --full-review to print all)")
    return True, lines


# =============================================================================
# (i) Test helpers with hidden unused code, although only one test file uses them
# =============================================================================
TEST_MODULE = re.compile(
    r'^#\[path = "([^"]+)"\]\n((?:#\[.*\]\n)*)(?:pub(?:\([^)]*\))? )?mod \w+;', re.MULTILINE
)


def check_i_hidden_unused(ws_root: Path, crates: Sequence[CrateInfo]) -> Tuple[bool, List[str]]:
    """Each test file is a program of its own, so a helper that several of them share
    needs `allow(dead_code)`. A helper with one user does not. There the attribute hides
    a check that nobody calls any more."""
    lines = ["=== (i) `allow(dead_code)` on test helpers with one user ==="]
    users: Dict[Path, Set[Path]] = collections.defaultdict(set)
    hidden: Dict[Path, Set[str]] = collections.defaultdict(set)
    for cr in crates:
        for root in sorted((cr.manifest_path.parent / "tests").glob("*.rs")):
            todo, seen = [root], {root}
            while todo:
                path = todo.pop()
                text = path.read_text(encoding="utf-8")
                for m in TEST_MODULE.finditer(text):
                    helper = (path.parent / m.group(1)).resolve()
                    users[helper].add(root)
                    if "dead_code" in m.group(2):
                        line = text.count("\n", 0, m.start()) + 1
                        hidden[helper].add(f"{rel_path(ws_root, path)}:{line}")
                    if helper not in seen:
                        seen.add(helper)
                        todo.append(helper)
    for helper, places in sorted(hidden.items()):
        if len(users[helper]) == 1:
            for place in sorted(places):
                lines.append(f"  FAIL {place}: only this test uses {rel_path(ws_root, helper)}")
    ok = len(lines) == 1
    if ok:
        lines.append("  PASS: unused code is hidden only in helpers that several tests share")
    return ok, lines


# =============================================================================
# (j) The visible hint must never take a click from the control beneath it.
# =============================================================================

# A popup supplies its own words when tooltip is omitted. Require its
# suppression first so a nested menu cannot satisfy the check for its parent.
EMPTY_HINT = r"""\s*(?:''|"")\s*[,)]"""
DIRECT_HINT = re.compile(
    r"\b(?:Raw)?Tooltip\s*(?:\(|\.new\b)"
    r"|\bIconButton\b(?!\s*\.styleFrom\b)"
    rf"|\btooltip\s*:(?!{EMPTY_HINT})"
    rf"|\bPopupMenuButton\s*(?:<[^()]*>)?\s*\((?!\s*tooltip\s*:{EMPTY_HINT})"
)


def check_j_hints(ws_root: Path) -> Tuple[bool, List[str]]:
    lines = ["=== (j) Click-through hints and named icon buttons ==="]
    lib = ws_root / "app/lib"
    shared = lib / "ui/hint.dart"
    if not shared.is_file():
        lines.append("  FAIL app/lib/ui/hint.dart: missing shared hint")
    for path in sorted(lib.rglob("*.dart")):
        if path == shared:
            continue
        text = re.sub(r"(?m)^[ \t]*//.*", "", path.read_text(encoding="utf-8"))
        for found in DIRECT_HINT.finditer(text):
            line = text.count("\n", 0, found.start()) + 1
            lines.append(f"  FAIL {rel_path(ws_root, path)}:{line}: use Hint or Hint.button; "
                         "start popup arguments with tooltip: ''")
    ok = len(lines) == 1
    if ok:
        lines.append("  PASS: hints and icon buttons use ui/hint.dart")
    return ok, lines


# =============================================================================
# Main driver
# =============================================================================

def main(argv: Optional[Sequence[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Lalia offline structure gate (§4 a-h)")
    ap.add_argument("--manifest", type=Path, default=Path("Cargo.toml"), help="Workspace Cargo.toml")
    ap.add_argument("--target-dir", type=Path, default=None, help="Cargo target dir for rustdoc JSON")
    ap.add_argument("--snapshot-dir", type=Path, default=Path("backend/api-snapshots"), help="Directory for saved API snapshots")
    ap.add_argument("--update-snapshots", action="store_true", help="Write/update API snapshot files")
    ap.add_argument("--skip-surface", action="store_true", help="Skip (b) rustdoc JSON check")
    ap.add_argument("--only", type=str, default="a,b,c,d,e,f,g,h,i,j", help="Comma-separated checks to run")
    ap.add_argument("--full-review", action="store_true", help="Print all (h) review-aid sites")
    args = ap.parse_args(argv)

    selected = {s.strip().lower() for s in args.only.split(",") if s.strip()}
    if args.skip_surface:
        selected.discard("b")

    manifest_path = args.manifest.resolve()
    ws_root, crates = load_workspace(manifest_path)
    default_target = Path(os.environ["CARGO_TARGET_DIR"]) if os.environ.get("CARGO_TARGET_DIR") else (ws_root / "target")
    target_dir = (args.target_dir or default_target).resolve()
    files = prod_rs_files(crates)

    # Pre-tokenize production files once
    raw_tokens: Dict[Path, Tuple[List[str], List[Token]]] = {}
    prod_tokens: Dict[Path, Tuple[List[str], List[Token]]] = {}
    for _cr, path in files:
        text = path.read_text(encoding="utf-8")
        slines = text.splitlines()
        toks = lex_rust(text)
        raw_tokens[path] = (slines, toks)
        prod_tokens[path] = (slines, strip_cfg_test_modules(toks))

    overall_ok = True
    results: List[Tuple[str, bool, List[str]]] = []

    if "a" in selected:
        ok, out = check_a_dependencies(ws_root, crates)
        results.append(("a", ok, out))
    if "b" in selected:
        ok, out = check_b_public_surface(manifest_path, crates, target_dir, args.snapshot_dir, args.update_snapshots)
        results.append(("b", ok, out))
    if "c" in selected:
        only_tests = {t for p, (_, toks) in raw_tokens.items() for t in cfg_test_files(p, toks)}
        timed = [(cr, p) for cr, p in files if p not in only_tests]
        ok, out = check_c_timers(ws_root, timed, prod_tokens)
        results.append(("c", ok, out))
    if "d" in selected:
        ok, out = check_d_test_hooks(ws_root, files, raw_tokens)
        results.append(("d", ok, out))
    if "e" in selected:
        ok, out = check_e_chunk_size_k(ws_root, files)
        results.append(("e", ok, out))
    if "f" in selected:
        ok, out = check_f_clones(ws_root, files, prod_tokens)
        results.append(("f", ok, out))
    if "g" in selected:
        ok, out = check_g_file_sizes(ws_root, files)
        results.append(("g", ok, out))
    if "h" in selected:
        ok, out = check_h_review_aid(ws_root, files, prod_tokens, full_review=args.full_review)
        results.append(("h", ok, out))

    if "i" in selected:
        ok, out = check_i_hidden_unused(ws_root, crates)
        results.append(("i", ok, out))
    if "j" in selected:
        ok, out = check_j_hints(ws_root)
        results.append(("j", ok, out))

    for check_id, ok, out in results:
        if not ok:
            overall_ok = False
        print("\n".join(out))
        print()

    summary = " ".join(f"{cid}:{'PASS' if ok else 'FAIL'}" for cid, ok, _ in results)
    print(f"GATE SUMMARY: {summary}  =>  {'PASS' if overall_ok else 'FAIL'}")
    return 0 if overall_ok else 1


if __name__ == "__main__":
    sys.exit(main())
