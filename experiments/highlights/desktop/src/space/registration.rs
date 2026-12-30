//! Registration is authorized only by the folder-bound intent in Owner.
use super::{check, security, string, wide, win};
use crate::policy::{Descriptor, READ_EXECUTE, require};
use crate::profile::{Access, Folder, Name};
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{from_mut, null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::{Isolation::*, *};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::{Com::CoTaskMemFree, Registry::*};

const ROOT: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppContainer";
const CHILDREN: [&str; 4] = ["INetCache", "INetCookies", "INetHistory", "Temp"];

fn key_exists(suffix: &str) -> io::Result<bool> {
    let path = wide(format!(r"{ROOT}\{suffix}"));
    let mut key = null_mut();
    // SAFETY: the name is terminated. Close only on successful open.
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    win(result)?;
    win(unsafe { RegCloseKey(key) })?;
    Ok(true)
}

pub(super) fn directory(path: &Path, rights: u32) -> io::Result<File> {
    require(path.is_absolute())?;
    for ancestor in path.ancestors() {
        let info = ancestor.symlink_metadata()?;
        require(info.is_dir() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)?;
    }
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | rights)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = file.metadata()?;
    require(info.is_dir() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)?;
    Ok(file)
}

pub(super) fn identity(file: &File) -> io::Result<Folder> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the handle remains open; the output matches FileIdInfo.
    unsafe {
        check(GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            from_mut(&mut id).cast(),
            size_of_val(&id) as u32,
        ))?;
    }
    Ok(Folder {
        volume_serial: id.VolumeSerialNumber,
        file_id: id.FileId.Identifier,
    })
}

// A crash may leave a subset. Check every surviving entry even after
// finding a missing one: an unfamiliar sibling forbids deletion.
fn known(path: &Path, names: &[&str]) -> io::Result<Vec<PathBuf>> {
    let mut expected = names.to_vec();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let index = expected
            .iter()
            .position(|&n| name == n)
            .ok_or(io::ErrorKind::InvalidData)?;
        expected.swap_remove(index);
        // AC holds only directories. A new file or reparse point needs
        // separate review; inherited file grants have different flags.
        let info = entry.path().symlink_metadata()?;
        if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(names
        .iter()
        .filter(|n| !expected.contains(n))
        .map(|n| path.join(n))
        .collect())
}

fn hr(code: i32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

struct Sid(PSID);
impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: both Userenv functions transfer a SID allocated for FreeSid.
        unsafe { FreeSid(self.0) };
    }
}

pub(super) struct Profile {
    name: String,
    sid: Sid,
    id: String,
    pub folder: PathBuf,
}

impl Profile {
    pub fn new(local: &Path, bits: Name) -> io::Result<Self> {
        let name = format!("lalia.worker.{bits:032x}");
        let folder = local.join("Packages").join(&name);
        directory(folder.parent().unwrap(), 0)?;
        let mut raw = null_mut();
        // SAFETY: the nul-terminated name lives through derivation.
        unsafe {
            hr(DeriveAppContainerSidFromAppContainerName(
                wide(&name).as_ptr(),
                &mut raw,
            ))?
        };
        require(!raw.is_null())?;
        let sid = Sid(raw);
        let id = unsafe { security::text(sid.0)? };
        Ok(Self {
            name,
            sid,
            id,
            folder,
        })
    }

    pub fn sid(&self) -> PSID {
        self.sid.0
    }

    pub fn absent(&self) -> io::Result<bool> {
        match self.folder.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Ok(_) => return Ok(false),
            Err(e) => return Err(e),
        }
        Ok(!key_exists(&format!(r"Mappings\{}", self.id))?
            && !key_exists(&format!(r"Storage\{}", self.id))?
            && !key_exists(&format!(r"Storage\{}", self.name))?)
    }

    pub fn create(&self, live: impl Fn() -> io::Result<()>) -> io::Result<()> {
        if !self.absent()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let name = wide(&self.name);
        let mut raw = null_mut();
        live()?;
        // SAFETY: no capabilities; retain the returned SID through comparison.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut raw,
            )
        };
        if result == 0x800700b7u32 as i32 {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        hr(result)?;
        require(!raw.is_null())?;
        let actual = Sid(raw);
        require(unsafe { EqualSid(self.sid(), actual.0) } != 0)
    }

    fn mapping(&self) -> io::Result<Option<bool>> {
        if !key_exists(&format!(r"Mappings\{}", self.id))? {
            return Ok(None);
        }
        let mut raw = null_mut();
        // SAFETY: the successful query returns a CoTaskMem string.
        unsafe { hr(GetAppContainerFolderPath(wide(&self.id).as_ptr(), &mut raw))? };
        require(!raw.is_null())?;
        let path = unsafe { string(raw) };
        unsafe { CoTaskMemFree(raw.cast()) };
        let expected = self.folder.join("AC");
        Ok(Some(path?.eq_ignore_ascii_case(
            expected.to_str().ok_or(io::ErrorKind::InvalidData)?,
        )))
    }

    pub fn lookup(&self) -> io::Result<Option<Access>> {
        if self.absent()? {
            return Ok(None);
        }
        let mapped = self.mapping()?;
        if mapped == Some(false) {
            return Ok(Some(Access::Conflict));
        }
        match self.tree(false, mapped.is_some()) {
            Ok(tree) => Ok(Some(tree.access)),
            // Only local shape/descriptor checks. Real I/O failures
            // (including Windows access denied) must remain errors.
            Err(e)
                if e.raw_os_error().is_none()
                    && e.get_ref().is_none()
                    && matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied
                    ) =>
            {
                Ok(Some(Access::Unexpected))
            }
            Err(e) => Err(e),
        }
    }

    fn tree(&self, change: bool, mapped: bool) -> io::Result<Tree> {
        let root = match self.folder.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
            Ok(_) => Some(directory(&self.folder, 0)?),
        };
        let mut folders = Vec::new();
        if root.is_some()
            && let Some(ac) = known(&self.folder, &["AC"])?.first()
        {
            folders.push(directory(
                ac,
                READ_CONTROL | if change { WRITE_DAC } else { 0 },
            )?);
            for child in known(ac, &CHILDREN)? {
                folders.push(directory(&child, READ_CONTROL)?);
                known(&child, &[])?;
            }
        }
        // SAFETY: the derived SID is live for the duration of the copy.
        let sid = unsafe { security::bytes(self.sid())? };
        let mut grants = Vec::new();
        let mut narrowed = Vec::new();
        for (i, file) in folders.iter().enumerate() {
            let descriptor = security::directory(file)?;
            let index = descriptor.package(&sid, i != 0)?;
            narrowed.push(descriptor.entries[index].mask == READ_EXECUTE);
            grants.push((descriptor, index));
        }
        let access = Access::observed(mapped, &narrowed);
        Ok(Tree {
            _root: root,
            folders,
            grants,
            access,
        })
    }

    pub fn narrow(&self, live: impl Fn() -> io::Result<()>) -> io::Result<()> {
        require(self.mapping()? == Some(true))?;
        let mut before = self.tree(true, true)?;
        require(before.access == Access::Registered)?;
        let (descriptor, index) = &before.grants[0];
        live()?;
        security::restrict(&before.folders[0], descriptor, *index)?;
        for (descriptor, index) in &mut before.grants {
            descriptor.entries[*index].mask = READ_EXECUTE;
        }
        require(self.mapping()? == Some(true))?;
        let after = self.tree(false, true)?;
        require(after.access == Access::Narrowed && after.grants == before.grants)
    }

    pub fn remove(&self, live: impl Fn() -> io::Result<()>) -> io::Result<()> {
        // Release all no-delete-sharing directory handles before deletion.
        require(matches!(
            self.lookup()?,
            Some(Access::Registered | Access::Narrowed | Access::Unfinished)
        ))?;
        live()?;
        // SAFETY: only the exact checked name goes to Userenv.
        unsafe { hr(DeleteAppContainerProfile(wide(&self.name).as_ptr()))? };
        require(self.absent()?)
    }
}

struct Tree {
    _root: Option<File>,
    folders: Vec<File>,
    grants: Vec<(Descriptor, usize)>,
    access: Access,
}
