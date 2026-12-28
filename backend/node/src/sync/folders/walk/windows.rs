//! A path lookup after a read cannot tell where the read went. Ask the
//! handle itself, including when the name now leads back to the same ID.
use std::borrow::{Borrow, Cow};
use std::ffi::c_void;
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Path, PathBuf};

use super::{
    INVALID_PARAMETER, OPEN_REPARSE_POINT, Original, Place, attributes, check_file_id, cloud_only,
    is_marked_hidden, known_cloud_tag, needs_recall, wait_if_silent,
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

fn tag_info(file: &File) -> Result<[u32; 2]> {
    const FILE_ATTRIBUTE_TAG_INFO: i32 = 9;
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
    Ok(info)
}

/// A reparse point is private unless its tag is explicitly allowed.
fn redirected(attributes: u32, info: Option<[u32; 2]>) -> Result<bool> {
    const REPARSE_POINT: u32 = 0x400;
    let Some([reported, tag]) = info else {
        return Ok(attributes & REPARSE_POINT != 0);
    };
    if reported != attributes {
        return Err(Error::other("file attributes changed"));
    }
    Ok(if attributes & REPARSE_POINT != 0 {
        !known_cloud_tag(tag)
    } else {
        tag != 0
    })
}

fn required<T>(answer: Result<T>) -> Result<T> {
    supported(answer)?
        .ok_or_else(|| Error::other("Lalia cannot use this drive for shared folders."))
}

pub(super) fn inspect(path: &Path, file: &File) -> Result<(Metadata, Place, bool)> {
    let meta = file.metadata()?;
    let link = redirected(meta.file_attributes(), Some(required(tag_info(file))?))?;
    if !link && !cloud_only(&meta) {
        check_path(path, file)?;
    }
    Ok((meta, required(Place::opened(file))?, link))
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

/// Older Windows and some volumes reject these information classes. Only
/// interpret errors from the class query itself, never from the path check.
fn supported<T>(answer: Result<T>) -> Result<Option<T>> {
    const INVALID_FUNCTION: i32 = 1;
    const NOT_SUPPORTED: i32 = 50;
    answer.map(Some).or_else(|e| match e.raw_os_error() {
        Some(INVALID_FUNCTION | NOT_SUPPORTED | INVALID_PARAMETER) => Ok(None),
        _ => Err(e),
    })
}

/// This comparison is enough for a file chosen by hand or about to be
/// proven against its hash. It can never stand in for a folder's Original.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::sync) struct Stamp {
    id: Option<Place>,
    tag: Option<u32>,
    pub(in crate::sync) size: u64,
    pub(in crate::sync) modified: std::time::SystemTime,
}

type Information = (Result<[u32; 2]>, Result<Place>);

fn stamp(path: &Path, file: &File, query: impl FnOnce(&File) -> Information) -> Result<Stamp> {
    let meta = file.metadata()?;
    let (tag, id) = query(file);
    let info = supported(tag)?;
    if redirected(meta.file_attributes(), info)? {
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
    check_path(path, file)?;
    Ok(Stamp {
        id: supported(id)?,
        tag: info.map(|[_, tag]| tag),
        size: meta.len(),
        modified: meta.modified()?,
    })
}

/// Inspect without data access before asking for a read handle. After
/// hashing, compare a fresh lookup and the original read handle again.
fn compare<T: Borrow<File>>(
    path: &Path,
    open: impl FnOnce() -> Result<T>,
    mut query: impl FnMut(&File) -> Information,
) -> Result<(T, Stamp)> {
    wait_if_silent(path);
    let named = attributes(path, OPEN_NO_RECALL)?;
    let before = stamp(path, &named, &mut query)?;
    let file = open()?;
    if stamp(path, file.borrow(), query)? != before {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the shared file changed",
        ));
    }
    Ok((file, before))
}

fn information(file: &File) -> Information {
    (tag_info(file), Place::opened(file))
}

pub(in crate::sync) fn open_chosen(path: &Path) -> Result<(File, Stamp)> {
    require_local(path)?;
    let open = || {
        File::options()
            .read(true)
            .custom_flags(OPEN_REPARSE_POINT | OPEN_NO_RECALL)
            .open(path)
    };
    compare(path, open, information)
}

impl Stamp {
    pub(in crate::sync) fn matches(&self, path: &Path, file: &File) -> Result<bool> {
        Ok(compare(path, || Ok(file), information)?.1 == *self)
    }
}

pub(in crate::sync) fn open_local(path: &Path) -> Result<File> {
    Ok(open_chosen(path)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    // Windows 11 on exFAT: both classes returned ERROR_INVALID_PARAMETER.
    fn unsupported(_: &File) -> Information {
        let error = || Error::from_raw_os_error(INVALID_PARAMETER);
        (Err(error()), Err(error()))
    }

    #[test]
    fn without_ids_both_handles_must_keep_the_name_size_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("film");
        fs::write(&path, b"one").unwrap();
        let (file, before) = compare(&path, || File::open(&path), unsupported).unwrap();
        assert!(before.id.is_none());
        let again = || {
            // Both calls succeeded but neither supplied a usable ID.
            let mut ids = [(0, [1; 16]), (1, [0; 16])].into_iter();
            let query = |f: &File| {
                let (disk, nr) = ids.next().unwrap();
                let id = check_file_id(1, disk, nr).map(|()| Place { disk, nr });
                (unsupported(f).0, id)
            };
            compare(&path, || Ok(&file), query).map(|(_, stamp)| stamp)
        };
        assert_eq!(again().unwrap(), before);
        let edit = || File::options().write(true).open(&path).unwrap();
        let later = before.modified + Duration::from_secs(60);
        edit().set_modified(later).unwrap();
        assert_ne!(again().unwrap(), before);
        fs::write(&path, b"longer").unwrap();
        edit().set_modified(before.modified).unwrap();
        assert_ne!(again().unwrap(), before);

        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::write(&path, b"longer").unwrap();
        edit().set_modified(before.modified).unwrap();
        assert!(again().is_err(), "the read handle moved");
    }

    #[test]
    fn mixed_support_and_other_failures_do_not_count_as_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("film");
        fs::write(&path, b"one").unwrap();
        let file = File::open(&path).unwrap();
        let check = |tag, id| {
            let mut answers = [unsupported(&file), (tag, id)].into_iter();
            compare(&path, || Ok(&file), |_| answers.next().unwrap())
        };
        let id = Place {
            disk: 1,
            nr: [1; 16],
        };
        let tag = [file.metadata().unwrap().file_attributes(), 0];
        let error = Error::from_raw_os_error;
        assert!(check(Err(error(INVALID_PARAMETER)), Ok(id)).is_err());
        assert!(check(Ok(tag), Err(error(INVALID_PARAMETER))).is_err());
        assert_eq!(
            required(check_file_id(1, 0, id.nr))
                .unwrap_err()
                .to_string(),
            "Lalia cannot use this drive for shared folders."
        );
        for code in [5, 32, 1117] {
            assert!(check(Err(error(code)), Err(error(INVALID_PARAMETER))).is_err());
            assert!(check(Err(error(INVALID_PARAMETER)), Err(error(code))).is_err());
        }
        assert!(redirected(0x400, None).unwrap());
        assert!(redirected(0x400, Some([0, 0])).is_err());
    }
}
