//! A path lookup after a read cannot tell where the read went. Ask the
//! handle itself, including when the name now leads back to the same ID.
use std::borrow::Cow;
use std::ffi::c_void;
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Path, PathBuf};

use super::{
    OPEN_REPARSE_POINT, Original, Place, check_file_id, cloud_only, is_marked_hidden,
    known_cloud_tag, located, needs_recall,
};

pub(super) const OPEN_NO_RECALL: u32 = 0x0010_0000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
    fn GetFinalPathNameByHandleW(file: RawHandle, path: *mut u16, size: u32, flags: u32) -> u32;
    fn FindFirstFileW(name: *const u16, data: *mut u32) -> RawHandle;
    fn FindClose(find: RawHandle) -> i32;
}

impl Place {
    /// NTFS can give a replacement the original creation time. Ask for
    /// FILE_ID_INFO: on ReFS even the 64-bit file index can be ambiguous.
    pub(in crate::sync) fn opened(file: &File) -> Result<Self> {
        const FILE_ID_INFO: i32 = 18;
        let mut info = Place {
            disk: 0,
            nr: [0; 16],
        };
        let size = u32::try_from(size_of::<Place>()).expect("FILE_ID_INFO");
        // SAFETY: the borrowed handle stays open. Place has the C layout of
        // FILE_ID_INFO (ULONGLONG followed by 16 bytes), all bits valid.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ID_INFO,
                (&raw mut info).cast(),
                size,
            )
        };
        check_file_id(ok, info.disk, info.nr)?;
        Ok(info)
    }
}

fn check_path(path: &Path, file: &File) -> Result<()> {
    // The saved name already has the extended prefix. Also accept an
    // absolute DOS or UNC spelling from callers of the metadata helpers.
    let name = path.to_str().ok_or(ErrorKind::InvalidData)?;
    let expected = if name.starts_with(r"\\?\") {
        Cow::Borrowed(name)
    } else if let Some(unc) = name.strip_prefix(r"\\") {
        Cow::Owned(format!(r"\\?\UNC\{unc}"))
    } else {
        Cow::Owned(format!(r"\\?\{name}"))
    };
    let wide = || expected.encode_utf16();
    // Only an exact match can succeed. A longer answer needs no retry.
    let mut buffer = vec![0; wide().count() + 1];
    let size = u32::try_from(buffer.len()).map_err(Error::other)?;
    // SAFETY: the handle is borrowed and the buffer has size WCHARs.
    // Zero flags request FILE_NAME_NORMALIZED | VOLUME_NAME_DOS.
    let n =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), size, 0) };
    if n == 0 {
        return Err(Error::last_os_error());
    }
    if n != size - 1 || !wide().chain([0]).eq(buffer) {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the path leads elsewhere",
        ));
    }
    Ok(())
}

/// RECALL_ON_OPEN is an enumeration attribute. Look up the exact entry
/// again before every data open, even if the last walk found local bytes.
fn require_local(path: &Path) -> Result<()> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    name.push(0);
    // WIN32_FIND_DATAW: attributes, three FILETIMEs, two size and two
    // reserved DWORDs, then WCHAR names of length MAX_PATH and 14.
    let mut data = [0_u32; 1 + 6 + 4 + (260 + 14) / 2];
    // SAFETY: the name is terminated and data has the size and DWORD
    // alignment of WIN32_FIND_DATAW. We use only its first DWORD.
    let find = unsafe { FindFirstFileW(name.as_ptr(), data.as_mut_ptr()) };
    if find.addr() == usize::MAX {
        return Err(Error::last_os_error());
    }
    // SAFETY: a successful FindFirstFileW returned this search handle.
    if unsafe { FindClose(find) } == 0 {
        return Err(Error::last_os_error());
    }
    if needs_recall(data[0]) {
        return Err(Error::other("the file is only in the cloud"));
    }
    Ok(())
}

/// A reparse point is private unless its tag is explicitly allowed. Do
/// not relax the separate no-reparse rule for saving received files.
pub(super) fn inspect(path: &Path, file: &File) -> Result<(Metadata, Place, bool)> {
    const FILE_ATTRIBUTE_TAG_INFO: i32 = 9;
    const REPARSE_POINT: u32 = 0x400;
    let meta = file.metadata()?;
    let mut info = [0_u32; 2];
    let size = u32::try_from(size_of_val(&info)).expect("FILE_ATTRIBUTE_TAG_INFO");
    // SAFETY: FILE_ATTRIBUTE_TAG_INFO is two consecutive DWORDs. Both
    // they and the borrowed handle live throughout the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ATTRIBUTE_TAG_INFO,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(Error::last_os_error());
    }
    let [attributes, tag] = info;
    if attributes != meta.file_attributes() {
        return Err(Error::other("file attributes changed"));
    }
    let link = if attributes & REPARSE_POINT != 0 {
        !known_cloud_tag(tag)
    } else {
        tag != 0
    };
    if !link && !cloud_only(&meta) {
        check_path(path, file)?;
    }
    Ok((meta, Place::opened(file)?, link))
}

pub(super) fn check_folder(path: &Path, held: &Original, file: &File) -> Result<()> {
    let (meta, id, link) = inspect(path, file)?;
    if id != held.id
        || !meta.is_dir()
        || link
        || cloud_only(&meta)
        || path.file_name().is_some() && is_marked_hidden(&meta)
    {
        return Err(Error::other("the folder was exchanged"));
    }
    Ok(())
}

/// read_dir opens by name. Keep each directory in place while enumerating
/// so a temporary replacement cannot supply even an unread child's name.
/// Queued directories and the files themselves remain free to move.
pub(super) fn hold_for_listing(way: &[(PathBuf, Original)]) -> Result<Vec<File>> {
    const LIST_DIRECTORY: u32 = 1;
    const READ_ATTRIBUTES: u32 = 0x80;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const SHARE_READ_WRITE: u32 = 3;
    way.iter()
        .map(|(path, held)| {
            if path.file_name().is_some() {
                require_local(path)?;
            }
            let file = File::options()
                .access_mode(LIST_DIRECTORY | READ_ATTRIBUTES)
                .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT | OPEN_NO_RECALL)
                .share_mode(SHARE_READ_WRITE)
                .open(path)?;
            check_folder(path, held, &file)?;
            Ok(file)
        })
        .collect()
}

/// Inspect without data access before asking for a read handle. A
/// replacement between the opens must also pass, with the same ID.
pub(in crate::sync) fn open_local(path: &Path) -> Result<File> {
    require_local(path)?;
    let (meta, held, link) = located(path)?;
    if link {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "a link replaced the file",
        ));
    }
    if !meta.is_file() {
        return Err(ErrorKind::IsADirectory.into());
    }
    if cloud_only(&meta) {
        return Err(Error::other("the file is only in the cloud"));
    }
    let file = File::options()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT | OPEN_NO_RECALL)
        .open(path)?;
    let (opened, id, link) = inspect(path, &file)?;
    if !opened.is_file() || link || cloud_only(&opened) || id != held.id {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the shared file changed",
        ));
    }
    Ok(file)
}
