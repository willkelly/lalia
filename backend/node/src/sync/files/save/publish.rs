//! Keep the Windows part open from before marking until it gets a name.
//! Its handle authorizes the rename even on a drive without file numbers.
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;

use crate::sync::folders::walk::{OPEN_REPARSE_POINT, is_link};

pub(super) fn hold(path: &Path) -> Result<File> {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const READ_ATTRIBUTES: u32 = 0x80;
    const SHARE_READ: u32 = 1;
    let file = File::options()
        .access_mode(GENERIC_WRITE | DELETE | READ_ATTRIBUTES)
        .share_mode(SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(Error::other("not a plain file"));
    }
    Ok(file)
}

/// FILE_RENAME_INFO with space for a full Windows path and its terminator.
/// A zero flags field clears ReplaceIfExists on every supported Windows.
#[repr(C)]
struct Rename {
    flags: u32,
    root: RawHandle,
    bytes: u32,
    name: [u16; 32768],
}

pub(super) fn rename(file: &File, target: &Path) -> Result<()> {
    const FILE_RENAME_INFO: i32 = 3;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileInformationByHandle(
            file: RawHandle,
            class: i32,
            info: *const u32,
            size: u32,
        ) -> i32;
    }

    let mut info = Rename {
        flags: 0,
        root: std::ptr::null_mut(),
        bytes: 0,
        name: [0; 32768],
    };
    let absolute = std::path::absolute(target)?;
    for (i, unit) in absolute.as_os_str().encode_wide().enumerate() {
        if unit == 0 || i == info.name.len() - 1 {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid target name"));
        }
        info.name[i] = unit;
        info.bytes += 2;
    }
    let header = u32::try_from(std::mem::offset_of!(Rename, name)).expect("FILE_RENAME_INFO");
    // SAFETY: info has the C layout of FILE_RENAME_INFO. The byte count
    // excludes the trailing NUL, the buffer length includes it. The handle
    // and the whole buffer remain live for the synchronous call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FILE_RENAME_INFO,
            std::ptr::from_ref(&info).cast(),
            header + info.bytes + 2,
        )
    };
    if ok == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_collision_keeps_the_marked_handle_for_the_next_name() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("空.part");
        let taken = dir.path().join("空.txt");
        let saved = dir.path().join("空 (2).txt");
        fs::write(&part, b"ours").unwrap();
        let (file, origin) = super::super::finish_part(&part).unwrap();
        assert_eq!(origin, super::super::Origin::Internet);
        fs::write(&taken, b"mine").unwrap();
        assert_eq!(
            rename(&file, &taken).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert!(fs::rename(&part, dir.path().join("moved")).is_err());
        rename(&file, &saved).unwrap();
        drop(file);
        assert_eq!(fs::read(taken).unwrap(), b"mine");
        assert_eq!(fs::read(saved).unwrap(), b"ours");
        assert!(!part.try_exists().unwrap());
        let zone = dir.path().join("空 (2).txt:Zone.Identifier");
        assert_eq!(fs::read(zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}
