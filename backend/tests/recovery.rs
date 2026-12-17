use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn recovery(profile: &Path, operation: &str, archive: &Path, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lalia-peer"))
        .arg(profile)
        .args(["recovery", operation])
        .arg(archive)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn fails(out: &Output, reason: &str) {
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains(reason));
}

#[test]
fn offline_recovery_never_generates_or_replaces_an_identity() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let archive = root.path().join("backup");
    let target = root.path().join("target");
    let identity = target.join("identity");
    let export = || recovery(&source, "export", &archive, b"");
    let restore = |code| recovery(&target, "restore", &archive, code);
    fails(&export(), "cannot read profile identity");
    assert!(!source.exists() && !archive.exists());

    fs::create_dir(&source).unwrap();
    let seed = [42; 32];
    fs::write(source.join("identity"), seed).unwrap();
    let out = export();
    assert!(out.status.success() && out.stderr.is_empty());
    let code = out.stdout;
    assert_eq!(code.len(), 65);
    assert!(code.ends_with(b"\n") && hex::decode(&code[..64]).is_ok());
    let bytes = fs::read(&archive).unwrap();
    assert!(!bytes.windows(32).any(|w| w == seed));
    fails(&export(), "archive already exists");

    for bad in [b"private input".as_slice(), &[b'g'; 64], &[b'f'; 67]] {
        let out = restore(bad);
        fails(&out, "code must be 64 hex digits");
        assert!(!out.stderr.windows(bad.len()).any(|w| w == bad));
        assert!(!target.exists());
    }
    let out = restore(&code);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    assert!(fs::read(&identity).unwrap() == seed);
    #[cfg(unix)]
    for file in [&archive, &identity] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    fs::write(&identity, [1; 32]).unwrap();
    fails(&restore(&code), "this profile already has an identity");
    assert!(fs::read(identity).unwrap() == [1; 32]);
}

#[test]
fn only_a_complete_archive_with_its_own_code_is_accepted() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path();
    fs::write(source.join("identity"), [7; 32]).unwrap();
    let archive = source.join("backup");
    let target = source.join("restored");
    let first = recovery(source, "export", &archive, b"");
    let other = recovery(source, "export", &source.join("other"), b"");
    assert!(first.status.success() && other.status.success());
    let mismatch = "code does not match or archive damaged";
    fails(
        &recovery(&target, "restore", &archive, &other.stdout),
        mismatch,
    );

    let bytes = fs::read(&archive).unwrap();
    let restore = || recovery(&target, "restore", &archive, &first.stdout);
    for extra in [1, 1024 * 1024] {
        let mut oversized = bytes.clone();
        oversized.resize(bytes.len() + extra, 0);
        fs::write(&archive, oversized).unwrap();
        fails(&restore(), mismatch);
    }
    fs::write(&archive, b"another kind of archive").unwrap();
    fails(
        &restore(),
        "not a Lalia identity archive or unsupported kind",
    );
    assert!(!target.exists());

    fs::write(&archive, bytes).unwrap();
    let mut upper = first.stdout[..64].to_ascii_uppercase();
    upper.extend(b"\r\n");
    assert!(
        recovery(&target, "restore", &archive, &upper)
            .status
            .success()
    );
    assert!(fs::read(target.join("identity")).unwrap() == [7; 32]);
}
