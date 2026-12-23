#!/usr/bin/env python3
"""Take out each check of backend/release once and see that a test notices.

    python3 tool/release-mutations.py [NAME...]

It works in a copy, so the checkout stays as it is. Run it in the shell of the
build (cargo, all crates already loaded). It ends with 1 if a check can go
unnoticed, or if the code has changed and a line below fits no longer.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SIGNATURE, KEYS, MANIFEST = "signature.rs", "keys.rs", "manifest.rs"
ANSWER, BUILT, SIGN = "answer.rs", "built.rs", "bin/sign-release.rs"
# Name: file, what stands there, what stands there without the check. Fields are still stepped over.
CHECKS = {
    "size": (SIGNATURE, "object.len() > MAX_LEN", "false"),
    "one text": (SIGNATURE, "(again == text).then_some(bytes)", "Some(bytes)"),
    "magic": (SIGNATURE, "expect(&bytes, MAGIC, Refused::Magic)?", "&bytes[MAGIC.len()..]"),
    "format version": (SIGNATURE, "expect(rest, &1u32.to_be_bytes(), Refused::Version)?", "&rest[4..]"),
    "public key": (SIGNATURE, "rest.strip_prefix(string(&key.blob).as_slice())?",
                   "rest.get(string(&key.blob).len()..)?"),
    "namespace": (SIGNATURE, "expect(rest, &string(namespace.as_bytes()), Refused::Namespace)?",
                  "&rest[4 + namespace.len()..]"),
    "reserved": (SIGNATURE, 'expect(rest, &string(b""), Refused::Reserved)?', "&rest[4..]"),
    "hash name": (SIGNATURE, 'expect(rest, &string(b"sha512"), Refused::Hash)?', "&rest[10..]"),
    "kind": (SIGNATURE, "expect(rest, &head, Refused::Kind)?", "&rest[head.len()..]"),
    "length": (SIGNATURE, "touch.len() != extra", "touch.len() < extra"),
    "touch": (SIGNATURE, "!matches!(touch[0], 1 | 5)", "false"),
    "touch with PIN": (SIGNATURE, "1 | 5", "1"),
    "signature": (SIGNATURE, ".map_err(|_| Refused::Signature)", ".or(Ok(()))"),

    "generation of the list": (KEYS, "count(number).ok()", "number.parse().ok()"),
    "application": (KEYS, "a != APPLICATION.as_bytes()", "a != APPLICATION.as_bytes() && false"),
    "key twice": (KEYS, "other.key == key.key", "other.key == key.key && false"),
    "no key": (KEYS, "keys.is_empty()", "false"),
    "bytes behind a key": (KEYS, "if rest != application.as_deref().map(string).unwrap_or_default()", "if false"),

    "length of the manifest": (MANIFEST, "text.len() > MAX_LEN || ", ""),
    "only ASCII": (MANIFEST, r" || !text.iter().all(|b| matches!(b, b'\n' | b' '..=b'~'))", ""),
    "last line feed": (MANIFEST, r"text.strip_suffix('\n').ok_or(Unreadable)?", r"text.trim_end_matches('\n')"),
    "first line": (MANIFEST, "lines.next() != Some(FIRST_LINE)", "lines.next().is_none()"),
    "keys missing": (MANIFEST, "keys.ok_or(Unreadable)?", "keys.unwrap_or_default()"),
    "number missing": (MANIFEST, "number.ok_or(Unreadable)?", "number.unwrap_or(1)"),
    "version missing": (MANIFEST, "version.ok_or(Unreadable)?", "version.unwrap_or_default()"),
    "commit missing": (MANIFEST, "commit.ok_or(Unreadable)?", "commit.unwrap_or_default()"),
    "line twice": (MANIFEST, "Some(_) => Err(Unreadable)", "Some(_) => Ok(())"),
    "file twice": (MANIFEST, "file).is_some()", "file).is_some() && false"),
    "spelling of numbers": (MANIFEST, "Some(b'1'..=b'9')", "Some(_)"),
    "length of a name": (MANIFEST, "(1..=64).contains(&text.len())", "!text.is_empty()"),
    "empty name": (MANIFEST, "(1..=64)", "(0..=64)"),
    "letters of a name": (MANIFEST, " && text.bytes().all(good)", " && (true || text.bytes().all(good))"),
    "small letters in hashes": (MANIFEST, "text.bytes().any(|b| b.is_ascii_uppercase())", "false"),
    "written text reads back": (MANIFEST, "Ok(back) if back == *self => Ok(text)", "_ if true => Ok(text)"),

    "number within a generation": (ANSWER, "offered <= running", "offered.0 <= running.0"),
    "generation before number": (ANSWER, "(release.keys, release.number)", "(release.number, release.keys)"),
    "other content": (ANSWER, "*installed != release", "*installed != release && false"),
    "file already installed": (ANSWER, "== Some(&file) =>", "== Some(&file) && false =>"),
    "one build in the app": (BUILT, "found.next().is_none().then_some(one)", "Some(one)"),
    "words behind the build": (BUILT, "words.next().is_none().then_some(built)", "Some(built)"),
    "a higher number": (SIGN, "built.number <= last.number", "false"),
    "same generation": (SIGN, "last.keys != built.keys.generation", "false"),
    "same list of keys": (SIGN, "last.list != built.keys.sha256()", "false"),
    "passphrase": (SIGN, "bare.success()", "false"),
    "the private file": (SIGN, "!read(key)?.starts_with(PRIVATE)", "false"),
    "no agent": (SIGN, 'command.env_remove("SSH_AUTH_SOCK");', ""),
    "first signature line": (SIGNATURE, ".position(|bytes| bytes == line.as_bytes())",
                             ".rposition(|bytes| bytes == line.as_bytes())"),
    "one key, two kinds": (KEYS, "other.key == key.key", "other.blob == key.blob"),
    "strict signature": (SIGNATURE, ".verify_strict(&signed, &Signature::from_bytes(signature))",
                         ".verify_strict(&signed, &Signature::from_bytes(signature)).or_else(|_| "
                         "ed25519_dalek::Verifier::verify(&key.key, &signed, &Signature::from_bytes(signature)))"),
    "the last word": (SIGN, "match open(&object, &built.keys)",
                      "match Ok::<_, lalia_release::Refused>(release.clone())"),
}


def main():
    names = sys.argv[1:] or list(CHECKS)
    bad = 0
    with tempfile.TemporaryDirectory(prefix="release-mutations-") as folder:
        copy = Path(folder)
        shutil.copytree(ROOT / "backend/release", copy / "backend/release")
        shutil.copy(ROOT / "Cargo.lock", copy)
        workspace = (ROOT / "Cargo.toml").read_text()
        members = 'members = ["backend/release"]\n'
        (copy / "Cargo.toml").write_text(re.sub(r"^(default-)?members = \[.*?\]\n", lambda m: (m[1] or "") + members,
                                                workspace, flags=re.M | re.S))
        env = {**os.environ, "CARGO_TARGET_DIR": str(copy / "target"), "CARGO_NET_OFFLINE": "true"}

        def test():
            run = subprocess.run(["cargo", "test", "--quiet", "--package", "lalia-release"], cwd=copy, env=env,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            return run.returncode, run.stdout, sorted(set(re.findall(r"^    (?:\w+::)?(\w+)$", run.stdout, re.M)))

        code, output, _ = test()
        if code:
            sys.exit(f"The tests fail already without a change:\n{output}")
        for name in names:
            file, there, without = CHECKS[name]
            path = copy / "backend/release/src" / file
            text = path.read_text()
            if text.count(there) != 1:
                bad += 1
                print(f"NO LONGER FITS  {name}: {text.count(there)} times in {file}")
                continue
            path.write_text(text.replace(there, without))
            code, output, red = test()
            path.write_text(text)
            if code and red:
                print(f"noticed         {name}: {', '.join(red)}")
            else:
                bad += 1
                print(f"NOT NOTICED     {name}" if not code else f"DOES NOT BUILD  {name}\n{output}")
    sys.exit(f"{bad} of {len(names)} need a look" if bad else 0)


if __name__ == "__main__":
    main()
