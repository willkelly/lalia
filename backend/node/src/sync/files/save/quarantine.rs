//! Mark the unfinished copy, then check the same open file before publication.
use std::fs::{File, Permissions};
use std::io::{Error, Result};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{Mode, OFlags, XattrFlags, fgetxattr, flistxattr_query, fsetxattr, open};
use rustix::io::Errno;

use super::Place;

const NAME: &std::ffi::CStr = c"com.apple.quarantine";

// A refusal of this name alone says nothing about other attributes.
fn no_attributes(set: Errno, list: rustix::io::Result<usize>) -> bool {
    set == Errno::NOTSUP && list == Err(Errno::NOTSUP)
}

pub(super) fn read(file: &File) -> Result<Vec<u8>> {
    // More than the longest mark we write. A longer attribute fails the read.
    let mut bytes = vec![0u8; 64];
    let n = fgetxattr(file, NAME, &mut bytes[..])?;
    bytes.truncate(n);
    Ok(bytes)
}

fn refused(error: Error) -> Error {
    let why = format!("Lalia cannot mark this file as coming from the Internet: {error}");
    Error::new(error.kind(), why)
}

pub(super) struct Part {
    file: File,
    value: Option<String>,
}

impl Part {
    pub(super) fn verify(&self, place: Place) -> Result<()> {
        if Place::opened(&self.file)? != place {
            return Err(Error::other("the unfinished copy changed"));
        }
        let valid = match &self.value {
            Some(expected) => read(&self.file).map_err(refused)? == expected.as_bytes(),
            None => flistxattr_query(&self.file) == Err(Errno::NOTSUP),
        };
        if !valid {
            return Err(refused(Error::other("the quarantine mark did not persist")));
        }
        Ok(())
    }
}

pub(super) fn finish_part(path: &Path) -> Result<Part> {
    let flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::other("expected a separate plain file"));
    }
    file.set_permissions(Permissions::from_mode(meta.permissions().mode() & !0o111))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(Error::other)?;
    let mark = format!("0081;{:x};Lalia;", now.as_secs());
    let value = match fsetxattr(&file, NAME, mark.as_bytes(), XattrFlags::CREATE) {
        Ok(()) => Some(mark),
        Err(e) if no_attributes(e, flistxattr_query(&file)) => None,
        Err(e) => return Err(refused(e.into())),
    };
    file.sync_all()?;
    Ok(Part { file, value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_a_disk_without_attributes_can_go_unmarked() {
        assert!(no_attributes(Errno::NOTSUP, Err(Errno::NOTSUP)));
        for why in [Errno::PERM, Errno::IO, Errno::EXIST] {
            assert!(!no_attributes(why, Err(Errno::NOTSUP)));
            assert!(!no_attributes(Errno::NOTSUP, Err(why)));
        }
        assert!(!no_attributes(Errno::NOTSUP, Ok(0)));
        assert!(!no_attributes(Errno::NOTSUP, Ok(1)));
    }

    #[test]
    fn the_empty_part_is_marked_before_it_gets_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("空.part");
        let named = dir.path().join("空");
        assert!(finish_part(&part).is_err());
        fs::write(&part, []).unwrap();
        fs::set_permissions(&part, Permissions::from_mode(0o755)).unwrap();
        let saved = finish_part(&part).unwrap();
        let file = File::open(&part).unwrap();
        let place = Place::opened(&file).unwrap();
        saved.verify(place).unwrap();
        let mark = String::from_utf8(read(&file).unwrap()).unwrap();
        let fields: Vec<_> = mark.split(';').collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], "0081");
        assert!(u64::from_str_radix(fields[1], 16).unwrap() > 0);
        assert_eq!(&fields[2..], ["Lalia", ""]);
        assert_eq!(file.metadata().unwrap().mode() & 0o111, 0);
        fs::rename(&part, &named).unwrap();
        assert_eq!(read(&File::open(&named).unwrap()).unwrap(), mark.as_bytes());
        assert!(fs::read(&named).unwrap().is_empty());
        // Somebody put another file or a link at the old name.
        fs::write(&part, []).unwrap();
        let other = File::open(&part).unwrap();
        assert!(saved.verify(Place::opened(&other).unwrap()).is_err());
        fs::remove_file(&part).unwrap();
        symlink(&named, &part).unwrap();
        assert!(finish_part(&part).is_err());
        assert_eq!(read(&file).unwrap(), mark.as_bytes());
        fsetxattr(&saved.file, NAME, b"0081;1;Other;", XattrFlags::REPLACE).unwrap();
        assert!(saved.verify(place).is_err());
        rustix::fs::fremovexattr(&saved.file, NAME).unwrap();
        assert!(saved.verify(place).is_err());
    }
}
