//! A file number can be reused after the last handle closes. Keep the part
//! open across the rename, allowing the person to edit or move it meanwhile.
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;

use super::{BlobHash, Place, Written};
use crate::sync::folders::walk::{OPEN_REPARSE_POINT, is_link, open_for_attributes};

fn identify(file: &File) -> Result<Written> {
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(Error::other("not a plain file"));
    }
    Ok(Written {
        place: Place::opened(file)?,
        size: meta.len(),
        time: meta.modified()?,
    })
}

/// A drive that cannot identify files can still take a download. Keep
/// the error for Cancel: it cannot safely take the copy back.
pub(super) fn pin(part: &Path) -> Result<(File, Written)> {
    let file = open_for_attributes(part)?;
    let written = identify(&file)?;
    Ok((file, written))
}

pub(super) fn take_back(
    copy: &Path,
    pinned: Result<(File, Written)>,
    hash: BlobHash,
) -> Result<()> {
    const DELETE: u32 = 0x0001_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    let (original, written) = pinned?;
    // Exclude writers and renames from before the checks through deletion.
    // The original metadata-only handle needs no data or delete sharing.
    let opened = File::options()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(0)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(copy);
    let mut file = match opened {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if identify(&file)? != written || Place::opened(&original)? != written.place {
        return Err(Error::other("the cancelled copy changed"));
    }
    // An in-place edit can preserve both length and modification time.
    let mut content = blake3::Hasher::new();
    content.update_reader(&mut file)?;
    if content.finalize().as_bytes() != hash.as_bytes() {
        return Err(Error::other("the cancelled copy was edited"));
    }
    remove(&file)
}

/// FileDispositionInfoEx with FILE_DISPOSITION_DELETE. Never fall back
/// to removal by name, even if an older file system refuses this call.
fn remove(file: &File) -> Result<()> {
    const DISPOSITION_INFO_EX: i32 = 21;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileInformationByHandle(
            file: RawHandle,
            class: i32,
            info: *const u32,
            size: u32,
        ) -> i32;
    }
    let flags = 1;
    // SAFETY: FILE_DISPOSITION_INFO_EX is one DWORD. Both the file
    // handle and the four bytes of flags live throughout the call.
    let ok =
        unsafe { SetFileInformationByHandle(file.as_raw_handle(), DISPOSITION_INFO_EX, &flags, 4) };
    if ok == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../tests/support/late_cancel.rs"]
mod late_cancel;

#[cfg(test)]
mod tests {
    use super::*;
    use late_cancel::Then::*;
    use std::fs::{self, FileTimes};
    use std::os::windows::fs::FileTimesExt;

    fn check_zone(path: &Path) {
        let mut zone = path.as_os_str().to_owned();
        zone.push(":Zone.Identifier:$DATA");
        assert_eq!(fs::read(zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }

    fn named(base: &Path) -> (std::path::PathBuf, (File, Written), BlobHash) {
        let part = tempfile::NamedTempFile::new_in(base)
            .unwrap()
            .into_temp_path();
        fs::write(&part, [0]).unwrap();
        super::super::finish_part(&part).unwrap();
        let pinned = pin(&part).unwrap();
        let copy = base.join("a.txt");
        part.persist_noclobber(&copy).unwrap();
        check_zone(&copy);
        let hash = BlobHash::from_bytes(*blake3::hash(&[0]).as_bytes());
        (copy, pinned, hash)
    }

    #[test]
    fn a_copy_cancelled_at_the_last_moment_goes_only_if_unchanged() {
        for then in late_cancel::CASES {
            let dir = tempfile::tempdir().unwrap();
            let (copy, pinned, hash) = named(dir.path());
            let left = then.change(&copy, dir.path());
            if then != Ended {
                let removed = take_back(&copy, Ok(pinned), hash);
                if then == Cancelled {
                    removed.unwrap();
                    assert!(!copy.try_exists().unwrap());
                    continue;
                }
                assert!(removed.is_err(), "{then:?}");
            }
            assert_eq!(fs::read(&copy).unwrap(), left, "{then:?}");
        }
    }

    #[test]
    fn equal_times_and_size_hide_a_replacement_or_an_edit() {
        for replace in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (copy, pinned, hash) = named(dir.path());
            let meta = fs::metadata(&copy).unwrap();
            let moved = dir.path().join("moved");
            // Give the replacement even the same contents: only the file
            // number distinguishes it. For an edit only the bytes differ.
            if replace {
                fs::rename(&copy, &moved).unwrap();
            }
            let left = [u8::from(!replace)];
            let times = FileTimes::new()
                .set_created(meta.created().unwrap())
                .set_modified(meta.modified().unwrap());
            fs::write(&copy, left).unwrap();
            let file = File::options().write(true).open(&copy).unwrap();
            file.set_times(times).unwrap();
            drop(file);
            let now = fs::metadata(&copy).unwrap();
            assert_eq!(now.created().unwrap(), meta.created().unwrap());
            assert_eq!(now.modified().unwrap(), meta.modified().unwrap());
            let removed = take_back(&copy, Ok(pinned), hash);
            assert_eq!(
                fs::read(&copy).ok(),
                Some(left.to_vec()),
                "replace={replace}"
            );
            assert!(removed.is_err());
            if replace {
                check_zone(&moved);
                assert_eq!(fs::read(moved).unwrap(), [0]);
            }
        }
    }

    #[test]
    fn a_moved_copy_stays_where_the_person_put_it() {
        let dir = tempfile::tempdir().unwrap();
        let (copy, pinned, hash) = named(dir.path());
        let moved = dir.path().join("moved");
        fs::rename(&copy, &moved).unwrap();
        take_back(&copy, Ok(pinned), hash).unwrap();
        check_zone(&moved);
        assert_eq!(fs::read(moved).unwrap(), [0]);
    }

    #[test]
    fn an_unknown_file_or_one_open_for_writing_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (copy, pinned, hash) = named(dir.path());
        let unknown = Err(Error::from(ErrorKind::Unsupported));
        assert!(take_back(&copy, unknown, hash).is_err());
        let writer = File::options().write(true).open(&copy).unwrap();
        assert!(take_back(&copy, Ok(pinned), hash).is_err());
        drop(writer);
        assert_eq!(fs::read(&copy).unwrap(), [0]);
    }
}
