//! Called synchronously before Dart starts the log beside the first profile.
//! The backend also opens user-chosen paths, so it must never infer a default
//! location from the name of a profile.
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{addr_of_mut, null_mut};

use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_READ, LocalFree};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION,
};

/// # Safety
/// Dart supplies `len` readable UTF-16 code units for the duration of the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_private_profiles(local: *const u16, len: usize) -> i32 {
    let units = unsafe { std::slice::from_raw_parts(local, len) };
    let local = OsString::from_wide(units);
    i32::from(prepare(Path::new(&local)).is_ok())
}

fn check(ok: i32) -> Result<()> {
    (ok != 0).then_some(()).ok_or_else(Error::last_os_error)
}

type SidBuffer = [u32; SECURITY_MAX_SID_SIZE as usize / 4];

// TOKEN_USER followed by the SID it points to. Keep it in place while building
// both descriptors and checking the old ACL.
#[repr(C)]
#[derive(Default)]
struct User {
    token: TOKEN_USER,
    sid: SidBuffer,
}

fn known(kind: WELL_KNOWN_SID_TYPE) -> Result<SidBuffer> {
    let mut sid = SidBuffer::default();
    let mut size = SECURITY_MAX_SID_SIZE;
    let buffer = sid.as_mut_ptr().cast();
    // SAFETY: the DWORD-aligned buffer holds the largest possible SID.
    check(unsafe { CreateWellKnownSid(kind, null_mut(), buffer, &mut size) })?;
    Ok(sid)
}

pub(crate) fn prepare(local: &Path) -> Result<()> {
    let mut user = User::default();
    let mut system = known(WinLocalSystemSid)?;
    let mut admins = known(WinBuiltinAdministratorsSid)?;
    let token = (-4isize) as _;
    let buffer = addr_of_mut!(user).cast();
    let size = size_of::<User>() as u32;
    // SAFETY: GetCurrentProcessToken() is the Windows 10 pseudo-handle -4.
    // The token buffer and all three SIDs outlive the calls that copy them.
    check(unsafe { GetTokenInformation(token, TokenUser, buffer, size, &mut 0) })?;
    let sids = [
        user.token.User.Sid,
        system.as_mut_ptr().cast(),
        admins.as_mut_ptr().cast(),
    ];
    let folder = Rules::new(sids, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE)?;
    // LOCALAPPDATA may itself be redirected. Our boundary starts below it.
    fs::create_dir_all(local)?;
    let path = local.join("lalia-profiles");
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: folder.descriptor(),
        bInheritHandle: 0,
    };
    // SAFETY: the terminated name, descriptor and its ACL live through creation.
    match check(unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) }) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let Some((root, true)) = open(&path, FILE_LIST_DIRECTORY | READ_CONTROL | WRITE_DAC)? else {
        return Err(Error::other("not a plain profiles directory"));
    };
    if shared(&root, &sids)? {
        // Only a complete walk changes the root. Otherwise retry next start.
        repair(&path, &folder, &Rules::new(sids, 0)?)?;
        folder.apply(&root)?;
    }
    Ok(())
}

struct Rules {
    descriptor: SECURITY_DESCRIPTOR,
    // The absolute descriptor points into this allocation even after a move.
    _acl: Box<[u32]>,
}

impl Rules {
    fn new(sids: [PSID; 3], flags: ACE_FLAGS) -> Result<Self> {
        let bytes = size_of::<ACL>()
            + sids.len() * (size_of::<ACCESS_ALLOWED_ACE>() + SECURITY_MAX_SID_SIZE as usize);
        let mut acl = vec![0u32; bytes.div_ceil(4)].into_boxed_slice();
        let list = acl.as_mut_ptr().cast();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = addr_of_mut!(descriptor).cast();
        // SAFETY: aligned storage covers the header and all three variable-size
        // entries. AddAccessAllowedAceEx copies the SIDs into the ACL.
        unsafe {
            check(InitializeAcl(list, bytes as u32, ACL_REVISION))?;
            for sid in sids {
                check(AddAccessAllowedAceEx(
                    list,
                    ACL_REVISION,
                    flags,
                    FILE_ALL_ACCESS,
                    sid,
                ))?;
            }
            check(InitializeSecurityDescriptor(
                sd,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check(SetSecurityDescriptorDacl(sd, 1, list, 0))?;
            let control = SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED;
            check(SetSecurityDescriptorControl(sd, control, control))?;
        }
        Ok(Self {
            descriptor,
            _acl: acl,
        })
    }

    fn descriptor(&self) -> PSECURITY_DESCRIPTOR {
        std::ptr::from_ref(&self.descriptor).cast_mut().cast()
    }

    fn apply(&self, entry: &File) -> Result<()> {
        // SetSecurityInfo can propagate by name. Set only the opened object;
        // we visit even protected children ourselves and skip links.
        unsafe {
            check(SetKernelObjectSecurity(
                entry.as_raw_handle(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                self.descriptor(),
            ))
        }
    }
}

fn read_acl(entry: &File, inspect: impl FnOnce(*mut ACL) -> Result<bool>) -> Result<bool> {
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: Windows owns the returned ACL within the descriptor until LocalFree.
    unsafe {
        let status = GetSecurityInfo(
            entry.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        );
        if status != 0 {
            return Err(Error::from_raw_os_error(status as i32));
        }
        let result = inspect(acl);
        LocalFree(descriptor);
        result
    }
}

fn shared(root: &File, sids: &[PSID]) -> Result<bool> {
    read_acl(root, |acl| {
        if acl.is_null() {
            return Ok(true); // A null DACL grants everyone full access.
        }
        // SAFETY: the ACL remains live throughout the callback. Only read
        // an allow ACE's SID after checking the header.
        unsafe {
            for i in 0..(*acl).AceCount {
                let mut entry = null_mut();
                check(GetAce(acl, i.into(), &mut entry))?;
                match u32::from((*entry.cast::<ACE_HEADER>()).AceType) {
                    ACCESS_DENIED_ACE_TYPE => continue,
                    ACCESS_ALLOWED_ACE_TYPE => {
                        let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
                        let sid = addr_of_mut!((*ace).SidStart).cast();
                        if (*ace).Mask & (FILE_READ_DATA | GENERIC_READ | GENERIC_ALL) != 0
                            && !sids.iter().any(|&own| EqualSid(sid, own) != 0)
                        {
                            return Ok(true);
                        }
                    }
                    _ => return Ok(true), // Cannot rule out another reader.
                }
            }
        }
        Ok(false)
    })
}

// Keep directories open without delete sharing while visiting their children.
fn open(path: &Path, access: u32) -> Result<Option<(File, bool)>> {
    let entry = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle stays open and info is writable.
    check(unsafe { GetFileInformationByHandle(entry.as_raw_handle(), &mut info) })?;
    let directory = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Ok(None);
    }
    Ok(Some((entry, directory)))
}

#[cfg(feature = "installed-extensions")]
pub(crate) fn record(path: &Path) -> Result<File> {
    match open(path, FILE_READ_DATA)? {
        Some((file, false)) if file.metadata()?.is_file() => Ok(file),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

#[cfg(feature = "installed-extensions")]
pub(crate) fn replace(tmp: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    fn wide(path: &Path) -> Result<Vec<u16>> {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    }
    // A broken link is an occupied destination too. Never replace an
    // entry that we would have refused as the source of a record.
    match record(path) {
        Ok(_) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let src = wide(tmp.path())?;
    let dest = wide(path)?;
    // Match tempfile's removal of FILE_ATTRIBUTE_TEMPORARY. Keep its
    // cleanup guard until the same-directory move succeeds.
    // SAFETY: both paths are terminated and remain live through the calls.
    unsafe {
        check(SetFileAttributesW(src.as_ptr(), FILE_ATTRIBUTE_NORMAL))?;
        check(MoveFileExW(
            src.as_ptr(),
            dest.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ))?;
    }
    let mut tmp = tmp;
    tmp.disable_cleanup(true);
    Ok(())
}

fn repair(path: &Path, folder: &Rules, file: &Rules) -> Result<()> {
    let repair_child = |child: fs::DirEntry| {
        let directory = child.file_type()?.is_dir();
        let access = if directory { FILE_LIST_DIRECTORY } else { 0 };
        let path = child.path();
        match open(&path, access | WRITE_DAC)? {
            Some((entry, true)) if directory => {
                let children = repair(&path, folder, file);
                folder.apply(&entry)?;
                children
            }
            Some((_, true)) => Err(Error::other("entry changed")),
            Some((entry, false)) => file.apply(&entry),
            None => Ok(()),
        }
    };
    // Finish every sibling even if an earlier one refused.
    let mut result = Ok(());
    for child in fs::read_dir(path)? {
        if let Err(e) = child.and_then(repair_child) {
            result = Err(e);
        }
    }
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn everyone_can_read(path: &Path) -> bool {
        use windows_sys::Win32::Security::Authorization::{
            BuildTrusteeWithSidW, GetEffectiveRightsFromAclW, TRUSTEE_W,
        };
        let (entry, _) = open(path, READ_CONTROL).unwrap().unwrap();
        read_acl(&entry, |acl| {
            assert!(!acl.is_null());
            let mut everyone = known(WinWorldSid)?;
            let mut trustee = TRUSTEE_W::default();
            let mut rights = 0;
            // SAFETY: the SID, trustee and ACL are live for the query.
            unsafe {
                BuildTrusteeWithSidW(&mut trustee, everyone.as_mut_ptr().cast());
                assert_eq!(GetEffectiveRightsFromAclW(acl, &trustee, &mut rights), 0);
            }
            Ok(rights & FILE_READ_DATA != 0)
        })
        .unwrap()
    }
}
