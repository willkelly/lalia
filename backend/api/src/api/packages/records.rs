//! Small local records. A save error after replacement is uncertain:
//! never roll it back or assume the old value survived.
use super::{NamedTempFile, Write, io};
use lalia_node::{blake3_hash, decode_cbor, encode_cbor};
use minicbor::bytes::ByteVec;
use std::path::Path;

const LIMIT: usize = 4096;

pub(super) fn read(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(all(windows, feature = "installed-extensions"))]
    let file = crate::windows_profiles::record(path)?;
    #[cfg(not(all(windows, feature = "installed-extensions")))]
    let file = super::regular(path)?;
    super::read_bounded(file, LIMIT)
}

pub(super) fn payload(raw: &[u8]) -> Option<Vec<u8>> {
    let file: (ByteVec, [u8; 32]) = decode_cbor(raw).ok()?;
    (file.1 == blake3_hash(&file.0) && encode_cbor(&file).ok()? == raw).then(|| file.0.into())
}

pub(super) fn save(
    path: &Path,
    bytes: Vec<u8>,
    flush: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let checksum = blake3_hash(&bytes);
    let file = encode_cbor(&(ByteVec::from(bytes), checksum)).map_err(io::Error::other)?;
    if file.len() > LIMIT {
        return Err(io::Error::other("record too large"));
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(&file)?;
    tmp.as_file().sync_all()?;
    #[cfg(all(windows, feature = "installed-extensions"))]
    crate::windows_profiles::replace(tmp, path)?;
    #[cfg(not(all(windows, feature = "installed-extensions")))]
    tmp.persist(path)?;
    flush()?;
    if read(path)? != file {
        return Err(io::Error::other("record changed after saving"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn full_disk_at_flush_leaves_the_committed_record_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record");
        save(&path, vec![1], || Ok(())).unwrap();
        let full = io::ErrorKind::StorageFull;
        let error = save(&path, vec![2], || Err(full.into())).unwrap_err();
        assert_eq!(error.kind(), full);
        assert_eq!(payload(&read(&path).unwrap()), Some(vec![2]));
        assert!(save(&path, vec![0; LIMIT], || Ok(())).is_err());
        assert_eq!(payload(&read(&path).unwrap()), Some(vec![2]));
    }

    #[test]
    fn exact_readback_required_even_after_a_successful_flush() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record");
        save(&path, vec![1], || Ok(())).unwrap();
        let previous = read(&path).unwrap();
        let result = save(&path, vec![2], || fs::write(&path, &previous));
        assert!(
            result.is_err(),
            "reported a different valid record as saved"
        );
        assert_eq!(read(&path).unwrap(), previous);
        let error = save(&path, vec![3], || fs::remove_file(&path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!path.exists());
    }
}
