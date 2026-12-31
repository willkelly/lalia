//! Inspect private copies of descriptors. Never retain pointers into an
//! ACL, a token information buffer or an OS-allocated security descriptor.
use super::{Local, check, wide, win};
use crate::policy::{Descriptor, Entry, Object, READ_EXECUTE, require};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{from_mut, null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::{Authorization::*, *};
use windows_sys::Win32::System::Threading::*;

// SAFETY: callers supply an OS-owned SID or one contained in a checked ACE.
pub(super) unsafe fn bytes(sid: PSID) -> io::Result<Vec<u8>> {
    unsafe {
        require(!sid.is_null() && IsValidSid(sid) != 0)?;
        Ok(std::slice::from_raw_parts(sid.cast(), GetLengthSid(sid) as usize).to_vec())
    }
}

// SAFETY: called only with a valid SID returned by Windows.
pub(super) unsafe fn text(sid: PSID) -> io::Result<String> {
    let mut value = null_mut();
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut value))?;
        let _free = Local(value.cast());
        super::string(value)
    }
}

unsafe fn entries(acl: *mut ACL) -> io::Result<Vec<Entry>> {
    // SAFETY: the descriptor or token buffer owns the ACL for this call.
    // Require an ordinary allow ACE with exactly one complete SID.
    unsafe {
        require(!acl.is_null() && IsValidAcl(acl) != 0)?;
        let mut entries = Vec::new();
        for index in 0..u32::from((*acl).AceCount) {
            let mut raw = null_mut();
            check(GetAce(acl, index, &mut raw))?;
            let header = &*raw.cast::<ACE_HEADER>();
            let size = usize::from(header.AceSize);
            require(header.AceType == 0 && size >= 16)?;
            let ace = raw.cast::<ACCESS_ALLOWED_ACE>();
            let sid = std::ptr::addr_of_mut!((*ace).SidStart).cast::<u8>();
            require(size == 16 + 4 * usize::from(*sid.add(1)))?;
            entries.push(Entry {
                flags: header.AceFlags,
                mask: (*ace).Mask,
                sid: bytes(sid.cast())?,
            });
        }
        Ok(entries)
    }
}

unsafe fn dacl(sd: PSECURITY_DESCRIPTOR) -> io::Result<*mut ACL> {
    let (mut present, mut acl, mut defaulted) = (0, null_mut(), 0);
    // SAFETY: sd is live and all outputs point to writable locals.
    unsafe {
        check(GetSecurityDescriptorDacl(
            sd,
            &mut present,
            &mut acl,
            &mut defaulted,
        ))?
    };
    require(present != 0 && !acl.is_null())?;
    Ok(acl)
}

fn inspect(handle: HANDLE, kind: SE_OBJECT_TYPE) -> io::Result<(Local, Descriptor)> {
    let (mut sd, mut owner) = (null_mut(), null_mut());
    let (mut flags, mut revision) = (0, 0);
    // SAFETY: GetSecurityInfo returns owner and ACL inside the returned
    // descriptor. Keep that allocation until all borrowed data is copied.
    unsafe {
        win(GetSecurityInfo(
            handle,
            kind,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        ))?;
        let allocation = Local(sd);
        check(GetSecurityDescriptorControl(sd, &mut flags, &mut revision))?;
        let descriptor = Descriptor {
            owner: bytes(owner)?,
            protected: flags & SE_DACL_PROTECTED != 0,
            entries: entries(dacl(sd)?)?,
        };
        Ok((allocation, descriptor))
    }
}

pub(super) fn directory(file: &std::fs::File) -> io::Result<Descriptor> {
    Ok(inspect(file.as_raw_handle(), SE_FILE_OBJECT)?.1)
}

pub(super) fn restrict(file: &std::fs::File, before: &Descriptor, index: usize) -> io::Result<()> {
    let handle = file.as_raw_handle();
    let (copy, current) = inspect(handle, SE_FILE_OBJECT)?;
    before.verify(&current)?;
    // SAFETY: inspect checked the type and extent of every ACE in copy.
    // Change the single selected mask in this copy, preserving order.
    unsafe {
        let acl = dacl(copy.0)?;
        let mut raw = null_mut();
        check(GetAce(
            acl,
            index.try_into().map_err(io::Error::other)?,
            &mut raw,
        ))?;
        (*raw.cast::<ACCESS_ALLOWED_ACE>()).Mask = READ_EXECUTE;
        win(SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        ))
    }
}

fn token(process: HANDLE, access: u32) -> io::Result<OwnedHandle> {
    let mut handle = null_mut();
    // SAFETY: a successful open transfers a new token handle.
    unsafe {
        check(OpenProcessToken(process, TOKEN_QUERY | access, &mut handle))?;
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

struct Information([usize; 512]);
impl Information {
    fn query(&mut self, token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<()> {
        let mut written = 0;
        // SAFETY: pointer-aligned storage; the OS checks the byte length.
        unsafe {
            check(GetTokenInformation(
                token,
                class,
                self.0.as_mut_ptr().cast(),
                size_of_val(&self.0) as u32,
                &mut written,
            ))
        }
    }

    fn user(&mut self, token: HANDLE) -> io::Result<(String, Vec<u8>)> {
        self.query(token, TokenUser)?;
        // SAFETY: the returned token user points into this unmoved buffer.
        unsafe {
            let sid = (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            Ok((text(sid)?, bytes(sid)?))
        }
    }
}

fn descriptor(sddl: &str) -> io::Result<Local> {
    let mut raw = null_mut();
    // SAFETY: the nul-terminated string lives through the conversion.
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        ))?
    };
    Ok(Local(raw))
}

pub(super) struct Creation {
    process: Local,
    thread: Local,
    user: Vec<u8>,
}

impl Creation {
    pub fn new() -> io::Result<Self> {
        // SAFETY: use the pseudo-handle only for the host's query.
        let host = token(unsafe { GetCurrentProcess() }, 0)?;
        let (sid, user) = Information([0; 512]).user(host.as_raw_handle())?;
        let make = |object: Object| {
            let mask = object.descriptor(&user).entries[0].mask;
            descriptor(&format!(
                "O:{sid}D:P(A;;0x{mask:x};;;{sid})(A;;0x1fffff;;;SY)(A;;RC;;;S-1-3-4)"
            ))
        };
        Ok(Self {
            process: make(Object::Process)?,
            thread: make(Object::Thread)?,
            user,
        })
    }

    pub fn attributes(&self) -> [SECURITY_ATTRIBUTES; 2] {
        [&self.process, &self.thread].map(|sd| SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        })
    }

    pub fn verify(
        &self,
        process: HANDLE,
        thread: HANDLE,
        package: PSID,
        live: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        for (handle, object) in [(process, Object::Process), (thread, Object::Thread)] {
            let mut flags = 0;
            // SAFETY: the job retains both returned handles.
            unsafe { check(GetHandleInformation(handle, &mut flags))? };
            require(flags & HANDLE_FLAG_INHERIT == 0)?;
            object
                .descriptor(&self.user)
                .verify(&inspect(handle, SE_KERNEL_OBJECT)?.1)?;
        }
        let child = token(process, TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT)?;
        let handle = child.as_raw_handle();
        let mut info = Information([0; 512]);
        let (sid, user) = info.user(handle)?;
        require(user == self.user)?;
        for (class, value) in [(TokenIsAppContainer, 1), (TokenCapabilities, 0)] {
            info.query(handle, class)?;
            // SAFETY: both outputs start with a DWORD.
            require(unsafe { *info.0.as_ptr().cast::<u32>() } == value)?;
        }
        info.query(handle, TokenAppContainerSid)?;
        // SAFETY: returned SID points into info. The package SID and
        // creation descriptors are live until verification finishes.
        unsafe {
            let actual =
                (*info.0.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
            require(!actual.is_null() && EqualSid(actual, package) != 0)?;
        }
        let mut flag = 0u32;
        let mut written = 0;
        // SAFETY: one writable DWORD and a separate returned length.
        let result = unsafe {
            check(GetTokenInformation(
                handle,
                TokenIsLessPrivilegedAppContainer,
                from_mut(&mut flag).cast(),
                4,
                &mut written,
            ))
        };
        match result {
            Ok(()) => require(written == 4 && flag == 1)?,
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
                #[cfg(test)]
                super::trial::LPAC_UNCONFIRMED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Err(e) => return Err(e),
        }
        // SAFETY: only the suspended child's primary token is adjusted.
        unsafe {
            decisions(handle, &sid, &text(package)?)?;
            let defaults = TOKEN_DEFAULT_DACL {
                DefaultDacl: dacl(self.thread.0)?,
            };
            live()?;
            check(SetTokenInformation(
                handle,
                TokenDefaultDacl,
                std::ptr::from_ref(&defaults).cast(),
                size_of_val(&defaults) as u32,
            ))?;
            info.query(handle, TokenDefaultDacl)?;
            let acl = (*info.0.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl;
            require(entries(acl)? == Object::Thread.descriptor(&user).entries)
        }
    }
}

fn decisions(token: HANDLE, user: &str, package: &str) -> io::Result<()> {
    let mut copy = null_mut();
    // SAFETY: AccessCheck requires an identification token. Never impersonate.
    unsafe { check(DuplicateToken(token, SecurityIdentification, &mut copy))? };
    let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
    for (extra, expected) in [("", 0), (package, 1), ("S-1-15-2-1", 0), ("S-1-15-2-2", 1)] {
        let grant = if extra.is_empty() {
            String::new()
        } else {
            format!("(A;;0x1;;;{extra})")
        };
        let sd = descriptor(&format!(
            "O:{user}G:{user}D:(A;;0x1;;;{user}){grant}S:(ML;;NW;;;LW)"
        ))?;
        let mut privileges = [0usize; 128];
        let mut size = size_of_val(&privileges) as u32;
        let (mut rights, mut allowed) = (0, 0);
        let mapping = GENERIC_MAPPING {
            GenericRead: 1,
            GenericWrite: 2,
            GenericExecute: 4,
            GenericAll: 7,
        };
        // SAFETY: the descriptor is private and never applied to an object.
        unsafe {
            check(AccessCheck(
                sd.0,
                copy.as_raw_handle(),
                1,
                &mapping,
                privileges.as_mut_ptr().cast(),
                &mut size,
                &mut rights,
                &mut allowed,
            ))?
        };
        require(rights == expected && u32::from(allowed != 0) == expected)?;
    }
    Ok(())
}
