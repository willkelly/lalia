//! A file number can be reused after the last handle closes. Keep the part
//! open across the rename, allowing the person to edit or move it meanwhile.
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::Path;

use super::{BlobHash, INTERNET, Origin, Place, Written, volume_flags};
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

pub(super) struct Pinned {
    original: File,
    written: Written,
    origin: Origin,
}

/// The part's write/delete handle cannot stay open during edits or Cancel.
/// Check that the metadata pin actually holds the file we are renaming.
/// An error prevents taking it back, but need not prevent a save.
pub(super) fn pin(part: &Path, held: &File, origin: Origin) -> Result<Pinned> {
    let written = identify(held)?;
    let original = open_for_attributes(part)?;
    if Place::opened(&original)? != written.place {
        return Err(Error::other("the unfinished copy changed"));
    }
    Ok(Pinned {
        original,
        written,
        origin,
    })
}

pub(super) fn take_back(copy: &Path, pinned: Result<Pinned>, hash: BlobHash) -> Result<()> {
    const DELETE: u32 = 0x0001_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    let Pinned {
        original,
        written,
        origin,
    } = pinned?;
    // Exclude writers of the main stream and renames through deletion.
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
    // Only skip the mark if both handles reported no named streams.
    if Origin::for_volume(volume_flags(&file)) != origin {
        return Err(Error::other("stream support changed on the cancelled copy"));
    }
    // Sharing for writes is per stream. Keep the mark open against writers
    // through disposition, after checking for other streams on this file.
    let _zone = match origin {
        Origin::Internet => Some(verified_zone(&file, written)?),
        Origin::NoStreams => None,
    };
    remove(&file)
}

fn verified_zone(file: &File, written: Written) -> Result<File> {
    let mut zone = open_zone(file)?;
    let mut mark = [0; INTERNET.len()];
    zone.read_exact(&mut mark)?;
    if mark != INTERNET || zone.read(&mut [0])? != 0 || Place::opened(&zone)? != written.place {
        return Err(Error::other("the Internet zone changed"));
    }
    check_streams(file, written.size)?;
    Ok(zone)
}

const ZONE: &str = ":Zone.Identifier:$DATA";

// IO_STATUS_BLOCK: a union of NTSTATUS and a pointer, then ULONG_PTR.
#[repr(C)]
#[derive(Default)]
struct IoStatus {
    status: usize,
    information: usize,
}

/// Open the existing stream relative to the verified file. Even its parent
/// folder could now be somewhere else.
fn open_zone(file: &File) -> Result<File> {
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: RawHandle,
        name: *const UnicodeString,
        attributes: u32,
        security: *const std::ffi::c_void,
        quality: *const std::ffi::c_void,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtOpenFile(
            handle: *mut RawHandle,
            access: u32,
            attributes: *const ObjectAttributes,
            status: *mut IoStatus,
            share: u32,
            options: u32,
        ) -> i32;
    }
    const FILE_GENERIC_READ: u32 = 0x0012_0089;
    const FILE_SHARE_DELETE: u32 = 4;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
    let wide: Vec<_> = ZONE.encode_utf16().collect();
    let length = u16::try_from(size_of_val(wide.as_slice())).expect("zone name");
    let name = UnicodeString {
        length,
        maximum_length: length,
        buffer: wide.as_ptr(),
    };
    let attributes = ObjectAttributes {
        length: u32::try_from(size_of::<ObjectAttributes>()).expect("OBJECT_ATTRIBUTES"),
        root: file.as_raw_handle(),
        name: &name,
        attributes: 0,
        security: null(),
        quality: null(),
    };
    let mut handle = null_mut();
    // SAFETY: The C structures, counted UTF-16 name and root handle live
    // throughout this synchronous open. Only success gives us a new handle.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            FILE_GENERIC_READ,
            &attributes,
            &mut IoStatus::default(),
            FILE_SHARE_DELETE,
            FILE_SYNCHRONOUS_IO_NONALERT | OPEN_REPARSE_POINT,
        )
    };
    if status != 0 {
        return Err(Error::other(format!("open Internet zone: {status:#x}")));
    }
    // SAFETY: NtOpenFile returned an owned, synchronous file handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn check_streams(file: &File, size: u64) -> Result<()> {
    const FILE_STREAM_INFORMATION: i32 = 22;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationFile(
            file: RawHandle,
            status: *mut IoStatus,
            info: *mut u8,
            length: u32,
            class: i32,
        ) -> i32;
    }
    // The two expected entries fit. An overflow is reason to keep the copy.
    #[repr(align(8))]
    struct Buffer([u8; 128]);
    let mut buffer = Buffer([0; 128]);
    let mut io = IoStatus::default();
    // SAFETY: The synchronous handle, status and aligned output buffer of
    // the given length remain valid until the query returns.
    let status = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut io,
            buffer.0.as_mut_ptr(),
            u32::try_from(buffer.0.len()).unwrap(),
            FILE_STREAM_INFORMATION,
        )
    };
    if status != 0 {
        return Err(Error::other(format!("list streams: {status:#x}")));
    }
    if !buffer
        .0
        .get(..io.information)
        .is_some_and(|info| expected_streams(info, size))
    {
        return Err(Error::other("unexpected streams on the cancelled copy"));
    }
    Ok(())
}

/// FILE_STREAM_INFORMATION entries have a 24-byte header, a counted UTF-16
/// name and padding to the next eight-byte boundary. Either order is fine.
fn expected_streams(mut info: &[u8], size: u64) -> bool {
    let mut main = false;
    let mut zone = false;
    while info.len() >= 24 {
        let next = u32::from_le_bytes(info[..4].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(info[4..8].try_into().unwrap()) as usize;
        let bytes = u64::from_le_bytes(info[8..16].try_into().unwrap());
        let Some(name) = info[24..].get(..len) else {
            return false;
        };
        let is = |s: &str| {
            name.iter()
                .copied()
                .eq(s.encode_utf16().flat_map(u16::to_le_bytes))
        };
        if !main && is("::$DATA") && bytes == size {
            main = true;
        } else if !zone && is(ZONE) && bytes == INTERNET.len() as u64 {
            zone = true;
        } else {
            return false;
        }
        let padded = (24 + len).next_multiple_of(8);
        if next == 0 {
            return main && zone && info.len() <= padded;
        }
        if next != padded || next > info.len() {
            return false;
        }
        info = &info[next..];
    }
    false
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
pub(super) mod tests {
    use super::super::{finish_part, publish};
    use super::*;
    use late_cancel::Then::*;
    use std::fs;

    pub(in super::super) fn restore_times(copy: &Path, meta: &fs::Metadata) {
        use std::os::windows::fs::FileTimesExt;

        let times = fs::FileTimes::new()
            .set_created(meta.created().unwrap())
            .set_modified(meta.modified().unwrap());
        let file = File::options().write(true).open(copy).unwrap();
        file.set_times(times).unwrap();
        drop(file);
        let now = fs::metadata(copy).unwrap();
        assert_eq!(now.created().unwrap(), meta.created().unwrap());
        assert_eq!(now.modified().unwrap(), meta.modified().unwrap());
    }

    #[test]
    fn only_a_complete_list_of_the_two_expected_streams_allows_cancel() {
        fn entry(name: &str, size: u64, last: bool) -> Vec<u8> {
            let mut bytes = vec![0; 24];
            bytes.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
            let len = u32::try_from(bytes.len() - 24).unwrap();
            bytes[4..8].copy_from_slice(&len.to_le_bytes());
            bytes[8..16].copy_from_slice(&size.to_le_bytes());
            if !last {
                bytes.resize(bytes.len().next_multiple_of(8), 0);
                let next = u32::try_from(bytes.len()).unwrap();
                bytes[..4].copy_from_slice(&next.to_le_bytes());
            }
            bytes
        }
        let main = |last| entry("::$DATA", 7, last);
        let zone = |last| entry(":Zone.Identifier:$DATA", 26, last);
        let mut both = [main(false), zone(true)].concat();
        assert!(expected_streams(&both, 7));
        assert!(expected_streams(&[zone(false), main(true)].concat(), 7));
        for end in 0..both.len() {
            assert!(!expected_streams(&both[..end], 7));
        }
        assert!(!expected_streams(&both, 6));
        assert!(!expected_streams(&main(true), 7));
        assert!(!expected_streams(&[main(false), main(true)].concat(), 7));
        let extra = [main(false), zone(false), entry(":notes:$DATA", 0, true)];
        assert!(!expected_streams(&extra.concat(), 7));
        both[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!expected_streams(&both, 7));
    }

    fn check_zone(path: &Path) {
        let mut zone = path.as_os_str().to_owned();
        zone.push(":Zone.Identifier:$DATA");
        assert_eq!(fs::read(zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }

    fn named(base: &Path) -> (std::path::PathBuf, Pinned, BlobHash) {
        let part = base.join("a.part");
        fs::write(&part, [0]).unwrap();
        let (held, origin) = finish_part(&part).unwrap();
        let pinned = pin(&part, &held, origin).unwrap();
        let copy = base.join("a.txt");
        publish::rename(&held, &copy).unwrap();
        drop(held);
        check_zone(&copy);
        let hash = BlobHash::from_bytes(*blake3::hash(&[0]).as_bytes());
        (copy, pinned, hash)
    }

    #[test]
    fn a_copy_cancelled_at_the_last_moment_goes_only_if_unchanged() {
        // The node test exercises the decision to leave an ended share alone.
        for then in late_cancel::CASES.into_iter().filter(|&then| then != Ended) {
            let dir = tempfile::tempdir().unwrap();
            let (copy, pinned, hash) = named(dir.path());
            let left = then.change(&copy, dir.path());
            let removed = take_back(&copy, Ok(pinned), hash);
            if then == Cancelled {
                removed.unwrap();
                assert!(!copy.try_exists().unwrap());
                continue;
            }
            assert!(removed.is_err(), "{then:?}");
            assert_eq!(fs::read(&copy).unwrap(), left, "{then:?}");
        }
    }

    #[test]
    fn a_stream_edit_survives_cancel_even_with_the_original_times() {
        for (name, edit) in [
            ("a.txt:notes", b"my notes".as_slice()),
            ("a.txt:empty", b""),
            ("a.txt:Zone.Identifier", b"[ZoneTransfer]\r\nZoneId=2\r\n"),
            (
                "a.txt:Zone.Identifier",
                b"[ZoneTransfer]\r\nZoneId=3\r\nmore",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (copy, pinned, hash) = named(dir.path());
            let meta = fs::metadata(&copy).unwrap();
            let stream = dir.path().join(name);
            fs::write(&stream, edit).unwrap();
            restore_times(&copy, &meta);
            assert!(identify(&pinned.original).unwrap() == pinned.written);
            assert_eq!(fs::read(&copy).unwrap(), [0]);

            let removed = take_back(&copy, Ok(pinned), hash);
            assert_eq!(fs::read(&stream).as_deref().ok(), Some(edit), "{name}");
            assert_eq!(fs::read(&copy).unwrap(), [0]);
            assert!(removed.is_err(), "{name}");
        }
    }

    #[test]
    fn equal_times_and_size_hide_a_replacement_or_an_edit() {
        use std::io::Write;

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
            if replace {
                fs::write(&copy, left).unwrap();
                drop(finish_part(&copy).unwrap());
            } else {
                let mut file = File::options().write(true).open(&copy).unwrap();
                file.write_all(&left).unwrap();
            }
            restore_times(&copy, &meta);
            check_zone(&copy);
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
    fn the_pin_must_hold_the_part_being_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let other = dir.path().join("b.part");
        fs::write(&part, [0]).unwrap();
        fs::write(&other, [0]).unwrap();
        let (held, origin) = finish_part(&part).unwrap();
        assert!(pin(&other, &held, origin).is_err());
        assert!(pin(&part, &held, origin).is_ok());
    }

    #[test]
    fn a_no_streams_answer_cannot_excuse_a_missing_mark_on_ntfs() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        fs::write(&part, [0]).unwrap();
        let held = publish::hold(&part).unwrap();
        let origin = super::super::mark_from_internet(&part, Some(0)).unwrap();
        let pinned = pin(&part, &held, origin).unwrap();
        let copy = dir.path().join("a.txt");
        publish::rename(&held, &copy).unwrap();
        drop(held);
        let notes = dir.path().join("a.txt:notes");
        let before = fs::metadata(&copy).unwrap();
        fs::write(&notes, b"mine").unwrap();
        restore_times(&copy, &before);
        let hash = BlobHash::from_bytes(*blake3::hash(&[0]).as_bytes());
        assert!(take_back(&copy, Ok(pinned), hash).is_err());
        assert_eq!(fs::read(copy).unwrap(), [0]);
        assert_eq!(fs::read(notes).unwrap(), b"mine");
    }

    #[test]
    fn an_empty_copy_needs_its_mark_too() {
        for marked in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("empty.part");
            fs::write(&part, []).unwrap();
            let (held, origin) = if marked {
                finish_part(&part).unwrap()
            } else {
                (publish::hold(&part).unwrap(), Origin::Internet)
            };
            let pinned = pin(&part, &held, origin).unwrap();
            let copy = dir.path().join("empty");
            publish::rename(&held, &copy).unwrap();
            drop(held);
            let hash = BlobHash::from_bytes(*blake3::hash(&[]).as_bytes());
            let result = take_back(&copy, Ok(pinned), hash);
            assert_eq!(result.is_ok(), marked, "{result:?}");
            assert_eq!(copy.try_exists().unwrap(), !marked);
        }
    }

    #[test]
    fn a_zone_open_for_writing_makes_cancel_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let (copy, pinned, hash) = named(dir.path());
        let zone = dir.path().join("a.txt:Zone.Identifier");
        let writer = File::options().write(true).open(zone).unwrap();
        assert!(take_back(&copy, Ok(pinned), hash).is_err());
        drop(writer);
        assert_eq!(fs::read(&copy).unwrap(), [0]);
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
