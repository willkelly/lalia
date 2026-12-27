//! The disk behind an open shared folder. Only for comparing two looks;
//! device numbers and mount points can both be reused. Run on the disk worker.
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::Path;

    /// Only the mount of this open directory, even with stacked mounts.
    fn btrfs_source<'a>(info: &'a [u8], id: &[u8]) -> Option<&'a Path> {
        for line in info.split(|&b| b == b'\n') {
            let mut fields = line.split(|&b| b == b' ');
            if fields.next() != Some(id) {
                continue;
            }
            // parent, device, root, mount point and options, then optional fields
            fields.nth(4)?;
            fields.find(|field| *field == b"-")?;
            if fields.next()? != b"btrfs" {
                return None;
            }
            let source = Path::new(std::ffi::OsStr::from_bytes(fields.next()?));
            return source.starts_with("/dev").then_some(source);
        }
        None
    }

    /// The by-uuid link may name a different member of this filesystem.
    fn btrfs_uuid(volumes: &Path, device: &str) -> Option<Vec<u8>> {
        for volume in fs::read_dir(volumes).ok()?.flatten() {
            let Ok(members) = fs::read_dir(volume.path().join("devices")) else {
                continue;
            };
            for member in members.flatten() {
                let number = fs::read_to_string(member.path().join("dev"));
                if number.is_ok_and(|n| n.trim() == device) {
                    return Some(volume.file_name().into_vec());
                }
            }
        }
        None
    }

    // A btrfs subvolume has an anonymous st_dev. Ask for a mounted member.
    fn btrfs(dir: &fs::File) -> Option<Vec<u8>> {
        let info = fs::read(format!("/proc/self/fdinfo/{}", dir.as_raw_fd())).ok()?;
        let id = info
            .split(|&b| b == b'\n')
            .find_map(|line| line.strip_prefix(b"mnt_id:"))?
            .trim_ascii();
        let mounts = fs::read("/proc/self/mountinfo").ok()?;
        let block = fs::metadata(btrfs_source(&mounts, id)?).ok()?;
        if !block.file_type().is_block_device() {
            return None;
        }
        let dev = block.rdev();
        let number = format!("{}:{}", rustix::fs::major(dev), rustix::fs::minor(dev));
        btrfs_uuid(Path::new("/sys/fs/btrfs"), &number)
    }

    pub(super) fn identity(root: &Path) -> Option<Vec<u8>> {
        let dir = fs::File::open(root).ok()?;
        let meta = dir.metadata().ok()?;
        if !meta.is_dir() {
            return None;
        }
        let device = meta.dev();
        if rustix::fs::major(device) == 0 {
            // Anonymous devices include network mounts. Only btrfs has
            // local members we can match in sysfs.
            return btrfs(&dir);
        }
        let entries = fs::read_dir("/dev/disk/by-uuid").ok()?;
        for entry in entries.flatten() {
            let Ok(block) = fs::metadata(entry.path()) else {
                continue;
            };
            if block.file_type().is_block_device() && block.rdev() == device {
                return Some(entry.file_name().into_vec());
            }
        }
        None
    }

    #[test]
    fn btrfs_finds_the_same_uuid_through_either_member() {
        let mounts = b"10 1 0:31 / /films rw - nfs4 a:/films rw\n\
                       110 1 0:32 / /films rw shared:8 - btrfs /dev/b rw\n";
        assert_eq!(btrfs_source(mounts, b"10"), None);
        assert_eq!(btrfs_source(mounts, b"110"), Some(Path::new("/dev/b")));
        assert_eq!(btrfs_source(mounts, b"1"), None);
        let dir = tempfile::tempdir().unwrap();
        let volumes = dir.path().join("btrfs");
        let devices = volumes.join("films/devices");
        fs::create_dir_all(&devices).unwrap();
        let add = |name: &str, number: &str| {
            let block = dir.path().join(name);
            fs::create_dir(&block).unwrap();
            fs::write(block.join("dev"), number).unwrap();
            std::os::unix::fs::symlink(block, devices.join(name)).unwrap();
        };
        add("a", "8:1\n");
        let links = dir.path().join("by-uuid");
        fs::create_dir(&links).unwrap();
        std::os::unix::fs::symlink(dir.path().join("a"), links.join("films")).unwrap();
        assert_eq!(btrfs_uuid(&volumes, "8:1"), Some(b"films".to_vec()));
        assert_eq!(btrfs_uuid(&volumes, "8:2"), None);
        add("b", "8:2\n");
        assert_eq!(btrfs_uuid(&volumes, "8:2"), btrfs_uuid(&volumes, "8:1"));
        assert_eq!(btrfs_uuid(&volumes, "8:2"), Some(b"films".to_vec()));
    }
}

#[cfg(target_os = "linux")]
pub(super) fn identity(root: &Path) -> Option<Vec<u8>> {
    linux::identity(root)
}

#[cfg(target_os = "macos")]
pub(super) fn identity(root: &Path) -> Option<Vec<u8>> {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn fgetattrlist(
            fd: c_int,
            attributes: *mut c_void,
            buffer: *mut c_void,
            size: usize,
            options: u32,
        ) -> c_int;
    }

    let dir = std::fs::File::open(root).ok()?;
    if !dir.metadata().ok()?.is_dir() {
        return None;
    }
    let disk = rustix::fs::fstatfs(&dir).ok()?;
    const MNT_LOCAL: u32 = 0x1000;
    if disk.f_flags & MNT_LOCAL == 0 {
        return None;
    }
    // Darwin sys/attr.h: bitmapcount, reserved, then five attribute groups.
    #[repr(C)]
    struct Attributes {
        count: u16,
        reserved: u16,
        groups: [u32; 5],
    }
    const ATTR_VOL_INFO: u32 = 0x80000000;
    const ATTR_VOL_UUID: u32 = 0x00040000;
    let mut attrs = Attributes {
        count: 5,
        reserved: 0,
        groups: [0, ATTR_VOL_INFO | ATTR_VOL_UUID, 0, 0, 0],
    };
    #[repr(C)]
    #[derive(Default)]
    struct Answer {
        size: u32,
        uuid: [u8; 16],
    }
    let mut answer = Answer::default();
    // SAFETY: the directory stays open and the aligned buffers have the
    // layouts for a single volume UUID, preceded by the returned length.
    let rc = unsafe {
        fgetattrlist(
            dir.as_raw_fd(),
            (&raw mut attrs).cast(),
            (&raw mut answer).cast(),
            size_of::<Answer>(),
            0,
        )
    };
    if rc != 0 || usize::try_from(answer.size).ok()? != size_of::<Answer>() {
        return None;
    }
    (answer.uuid != [0; 16]).then(|| answer.uuid.to_vec())
}

#[cfg(target_os = "macos")]
#[test]
fn a_renamed_folder_on_apfs_has_the_same_volume_uuid() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("Films");
    let after = dir.path().join("Movies");
    std::fs::create_dir(&before).unwrap();
    // Keep the actual UUID out of failure messages.
    let volume = identity(dir.path());
    assert!(volume.is_some());
    assert!(identity(&before) == volume);
    std::fs::rename(before, &after).unwrap();
    assert!(identity(&after) == volume);
}

#[cfg(windows)]
pub(super) fn identity(root: &Path) -> Option<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(
            handle: RawHandle,
            name: *mut u16,
            size: u32,
            flags: u32,
        ) -> u32;
    }
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const VOLUME_NAME_GUID: u32 = 1;
    let dir = std::fs::File::options()
        .access_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(root)
        .ok()?;
    if !dir.metadata().ok()?.is_dir() {
        return None;
    }
    let mut out = vec![0u16; 32768];
    let capacity = u32::try_from(out.len()).ok()?;
    // SAFETY: the directory stays open and capacity counts writable WCHARs.
    let n = unsafe {
        GetFinalPathNameByHandleW(
            dir.as_raw_handle(),
            out.as_mut_ptr(),
            capacity,
            VOLUME_NAME_GUID,
        )
    };
    if n == 0 || n >= capacity {
        return None;
    }
    out.truncate(usize::try_from(n).ok()?);
    windows_key(&String::from_utf16(&out).ok()?)
}

#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only Windows asks; its test runs everywhere")
)]
fn windows_key(path: &str) -> Option<Vec<u8>> {
    let local = path.strip_prefix(r"\\?\Volume{")?;
    let (guid, _) = local.split_once("}\\")?;
    (!guid.is_empty()).then(|| guid.as_bytes().to_vec())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn identity(_: &Path) -> Option<Vec<u8>> {
    None
}

#[test]
fn a_drive_letter_is_not_an_identity() {
    assert_eq!(windows_key(r"\\?\E:\Films"), None);
    let a = windows_key(r"\\?\Volume{A}\Films").unwrap();
    assert_eq!(windows_key(r"\\?\Volume{A}\Other"), Some(a.clone()));
    assert_ne!(windows_key(r"\\?\Volume{B}\Films"), Some(a));
    assert_eq!(windows_key(r"\\?\UNC\host\share\Films"), None);
}
