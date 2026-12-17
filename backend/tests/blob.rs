use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
};

use hegel::{TestCase, generators as gs};
use lalia::blob::{Blob, BlobId, BlobStore};

fn files(path: &std::path::Path) -> usize {
    fs::read_dir(path)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name() != ".imports.lock")
        .count()
}

#[test]
fn opening_a_store_removes_abandoned_imports_but_preserves_active_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let store = BlobStore::open(path).unwrap();
    let other = path.join(".lalia-import-important");
    fs::write(&other, b"unrelated").unwrap();
    struct Reopen<'a>(&'a std::path::Path, Option<std::path::PathBuf>);
    impl Read for Reopen<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            BlobStore::open(self.0)?;
            self.1 = fs::read_dir(self.0)?
                .map(|entry| entry.unwrap().path())
                .find(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".lalia-import-")
                        && !p.ends_with(".lalia-import-important")
                });
            Ok(0)
        }
    }
    let mut reader = Reopen(path, None);
    let blob = store.import(&mut reader, 0).unwrap();
    let abandoned = reader.1.unwrap();
    fs::write(&abandoned, b"torn").unwrap();
    BlobStore::open(path).unwrap().verify(blob).unwrap();
    assert!(!abandoned.exists());
    assert_eq!(fs::read(other).unwrap(), b"unrelated");
}

#[hegel::test]
fn chunking_and_replay_do_not_change_identity(tc: TestCase) {
    let a = tc.draw(gs::binary().max_size(1024));
    let b = tc.draw(gs::binary().max_size(1024));
    let bytes = [a.as_slice(), b.as_slice()].concat();
    let size = bytes.len() as u64;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blobs");
    let store = BlobStore::open(&path).unwrap();
    let blob = store
        .import(a.as_slice().chain(b.as_slice()), size)
        .unwrap();
    assert_eq!(blob.size, size);
    assert_eq!(blob.id.to_string(), blake3::hash(&bytes).to_string());
    let json = serde_json::to_value(blob).unwrap();
    assert_eq!(json["id"], blob.id.to_string());
    assert_eq!(serde_json::from_value::<Blob>(json).unwrap(), blob);
    drop(store);

    let store = BlobStore::open(&path).unwrap();
    let mut actual = Vec::new();
    store.read(blob).unwrap().read_to_end(&mut actual).unwrap();
    assert_eq!(actual, bytes);
    assert_eq!(store.import_verified(&bytes[..], blob, size).unwrap(), blob);
    assert_eq!(files(&path), 1);
    let out = dir.path().join("export");
    store.export(blob, &out).unwrap();
    assert_eq!(fs::read(out).unwrap(), bytes);
}

#[hegel::test]
fn a_changed_byte_is_never_published_or_served(tc: TestCase) {
    let bytes = tc.draw(gs::binary().min_size(1).max_size(1024));
    let mut damaged = bytes.clone();
    let index = tc.draw(gs::integers::<usize>().max_value(bytes.len() - 1));
    damaged[index] ^= 1;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blobs");
    let store = BlobStore::open(&path).unwrap();
    let blob = Blob {
        id: blake3::hash(&bytes).to_string().parse().unwrap(),
        size: bytes.len() as u64,
    };
    assert_eq!(
        store
            .import_verified(&damaged[..], blob, blob.size)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(files(&path), 0);
    assert_eq!(store.read(blob).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(
        store.open_verified(blob).unwrap_err().kind(),
        ErrorKind::NotFound
    );

    let file = path.join(blob.id.to_string());
    fs::write(&file, &damaged).unwrap();
    let out = dir.path().join("export");
    for error in [
        store.read(blob).unwrap_err(),
        store.open_verified(blob).unwrap_err(),
        store.export(blob, &out).unwrap_err(),
        store
            .import_verified(&damaged[..], blob, blob.size)
            .unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
    assert!(!out.try_exists().unwrap());
    let mut old = fs::File::open(&file).unwrap();
    assert_eq!(
        store.import_verified(&bytes[..], blob, blob.size).unwrap(),
        blob
    );
    let mut original = Vec::new();
    old.read_to_end(&mut original).unwrap();
    assert_eq!(original, damaged);
    let mut stream = store.open_verified(blob).unwrap();
    assert!(stream.write_all(b"edit").is_err());
    let mut repaired = Vec::new();
    stream.read_to_end(&mut repaired).unwrap();
    assert_eq!(repaired, bytes);
}

#[cfg(unix)]
#[test]
fn private_store_repairs_only_the_canonical_regular_file() {
    use std::os::unix::fs::{MetadataExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blobs");
    let store = BlobStore::open(&path).unwrap();
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o700);
    let blob = store.import(&b"good"[..], 4).unwrap();
    let file = path.join(blob.id.to_string());
    let stream = store.open_verified(blob).unwrap();
    let ino = stream.metadata().unwrap().ino();
    assert_eq!(file.metadata().unwrap().ino(), ino);
    store.import(&b"good"[..], 4).unwrap();
    assert_eq!(file.metadata().unwrap().ino(), ino);

    let mut other = tempfile::NamedTempFile::new_in(&path).unwrap();
    other.write_all(b"in progress").unwrap();
    fs::remove_file(&file).unwrap();
    symlink(other.path(), &file).unwrap();
    let store = BlobStore::open(&path).unwrap();
    assert_eq!(
        store.import(&b"good"[..], 4).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert!(file.is_symlink());
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"").unwrap();
    assert_eq!(store.import(&b"good"[..], 4).unwrap(), blob);
    assert_eq!(fs::read(file).unwrap(), b"good");
    assert_eq!(fs::read(other.path()).unwrap(), b"in progress");
}

#[test]
fn only_canonical_ids_are_accepted() {
    for text in [
        "",
        "../outside",
        &"A".repeat(64),
        &"a".repeat(63),
        &"g".repeat(64),
    ] {
        assert!(text.parse::<BlobId>().is_err());
        assert!(serde_json::from_value::<BlobId>(serde_json::json!(text)).is_err());
    }
}

#[test]
fn partial_and_oversized_imports_leave_no_files() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(ErrorKind::ConnectionReset.into())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = BlobStore::open(dir.path()).unwrap();
    let mut source = io::repeat(42).take(1_000_000);
    assert_eq!(
        store.import(&mut source, 130_000).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(source.limit(), 869_999);
    assert_eq!(
        store.import(b"abc".chain(Broken), 3).unwrap_err().kind(),
        ErrorKind::ConnectionReset
    );
    assert_eq!(files(dir.path()), 0);
}

#[test]
fn snapshots_are_independent_and_exports_never_clobber() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blobs");
    let store = BlobStore::open(&path).unwrap();
    let blob = store.import(io::repeat(7).take(200_000), u64::MAX).unwrap();
    let mut copy = store.read(blob).unwrap();
    copy.write_all(b"edit").unwrap();
    let out = dir.path().join("export");
    fs::write(&out, b"existing").unwrap();
    assert_eq!(
        store.export(blob, &out).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&out).unwrap(), b"existing");
    store.verify(blob).unwrap();
    fs::write(path.join(blob.id.to_string()), b"short").unwrap();
    assert_eq!(
        store.verify(blob).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}
