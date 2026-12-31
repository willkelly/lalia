//! Installed Windows containment. One Space per profile writer lock.
//! The shared launcher owns the place, the pump and the protocol deadline.
use super::{Permit, Startup, installed::Reservation, platform};
use crate::policy::require;
use crate::profile::{Access, Failure, Folder, Name, Owner, Record, Result, System, Ticket};
use registration::{Profile, directory, identity};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;

mod launch;
mod registration;
mod security;
#[cfg(test)]
mod trial;

/// The API supplies its existing bounded, read-back-checked record store.
pub trait Store: Send {
    fn directory(&self) -> &Path;
    fn read(&self, folder: Folder) -> io::Result<Option<Record>>;
    fn save(&self, folder: Folder, record: &Record) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug)]
pub struct Problem {
    pub step: &'static str,
    pub code: Option<i32>,
    pub record: bool,
}

impl Problem {
    fn new(step: &'static str, e: &io::Error) -> Self {
        Self {
            step: if e.kind() == io::ErrorKind::InvalidData && step == "Check registration" {
                "Check package folders and unexpected files"
            } else {
                step
            },
            code: e.raw_os_error(),
            record: matches!(step, "Read worker-profile" | "Save worker-profile"),
        }
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

// SAFETY: only for the two NUL-terminated strings returned by Windows.
unsafe fn string(value: *const u16) -> io::Result<String> {
    let mut n = 0;
    unsafe {
        while *value.add(n) != 0 {
            n += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(value, n)).map_err(io::Error::other)
    }
}

struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: only LocalAlloc outputs are wrapped here.
        unsafe { LocalFree(self.0) };
    }
}

fn check(ok: i32) -> io::Result<()> {
    (ok != 0).then_some(()).ok_or_else(io::Error::last_os_error)
}

fn win(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

pub(super) fn source(path: &Path, limit: u64) -> io::Result<File> {
    directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?, 0)?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = file.metadata()?;
    let mut detail = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: inspect the held file rather than resolving its name again.
    unsafe {
        check(GetFileInformationByHandle(
            file.as_raw_handle(),
            &mut detail,
        ))?
    };
    require(
        info.is_file()
            && detail.nNumberOfLinks == 1
            && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && (1..=limit).contains(&info.len()),
    )?;
    Ok(file)
}

struct Request {
    startup: Startup,
    deadline: Instant,
    permit: Permit,
    path: PathBuf,
    image: File,
    input: PipeReader,
    output: PipeWriter,
    ticket: Option<Ticket>,
}

impl Request {
    fn live(&self) -> io::Result<()> {
        self.startup.check()?;
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

struct Windows {
    #[cfg(test)]
    trial: trial::Trial,
    store: Box<dyn Store>,
    _directory: File,
    folder: Folder,
    local: PathBuf,
    root: OsString,
    request: Option<Request>,
    children: BTreeMap<Ticket, Arc<launch::Child>>,
    problem: Option<Problem>,
    removing: bool,
    waiting_removal: Option<Name>,
}

impl Windows {
    fn live(&self) -> io::Result<()> {
        if let Some(request) = &self.request {
            request.live()?;
        }
        Ok(())
    }

    fn call<T>(
        &mut self,
        step: &'static str,
        f: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> Result<T> {
        self.live().map_err(|_| Failure::Cancelled)?;
        let result = f(self);
        self.live().map_err(|_| Failure::Cancelled)?;
        result.map_err(|error| {
            self.problem = Some(Problem::new(step, &error));
            if step == "Register" && error.kind() == io::ErrorKind::AlreadyExists {
                Failure::Collision
            } else {
                Failure::Refused
            }
        })
    }

    fn profile(&self, name: Name) -> io::Result<Profile> {
        Profile::new(&self.local, name)
    }

    fn check_folder(&self) -> io::Result<()> {
        require(identity(&directory(self.store.directory(), 0)?)? == self.folder)
    }
}

impl System for Windows {
    fn folder(&self) -> Folder {
        self.folder
    }
    fn read(&mut self) -> Result<Option<Record>> {
        self.call("Read worker-profile", |s| {
            s.check_folder()?;
            s.store.read(s.folder)
        })
    }
    fn save(&mut self, record: &Record) -> Result<()> {
        self.call("Save worker-profile", |s| {
            s.check_folder()?;
            s.live()?;
            s.store.save(s.folder, record)?;
            if s.removing && record.removing && !s.children.is_empty() {
                s.waiting_removal = record.current;
            }
            Ok(())
        })
    }
    fn random_name(&mut self) -> Result<Name> {
        self.call("Choose name", |_| {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
            Ok(Name::from_be_bytes(bytes))
        })
    }
    fn lookup(&mut self, name: Name) -> Result<Option<Access>> {
        let found = self.call("Check registration", |s| s.profile(name)?.lookup())?;
        if found == Some(Access::Unexpected) {
            self.problem = Some(Problem::new(
                "Check registration",
                &io::ErrorKind::InvalidData.into(),
            ));
        }
        Ok(found)
    }
    fn register(&mut self, name: Name) -> Result<()> {
        self.call("Register", |s| s.profile(name)?.create(|| s.live()))
    }
    fn narrow(&mut self, name: Name) -> Result<()> {
        self.call("Restrict AC", |s| s.profile(name)?.narrow(|| s.live()))
    }
    fn verify_tree(&mut self, name: Name) -> Result<bool> {
        self.call("Check registration", |s| {
            require(s.profile(name)?.lookup()? == Some(Access::Narrowed))?;
            Ok(true)
        })
    }
    fn remove(&mut self, name: Name) -> Result<()> {
        self.call("Remove registration", |s| {
            s.profile(name)?.remove(|| s.live())
        })
    }
    fn verify_child(&mut self, name: Name, ticket: Ticket) -> Result<Name> {
        let profile = self.call("Check registration", |s| s.profile(name))?;
        let creation = self.call("Prepare process rights", |_| security::Creation::new())?;
        self.call("Create suspended worker", |s| {
            let request = s.request.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
            let child = launch::create(&profile, request, &s.local, &s.root, &creation)?;
            // No cancellation check or other fallible work before recording.
            s.children.insert(ticket, Arc::new(child));
            request.ticket = Some(ticket);
            #[cfg(test)]
            trial::CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        })?;
        self.call("Verify job and restrictions", |s| {
            s.children[&ticket].verify()
        })?;
        self.call("Verify process, thread and token rights", |s| {
            let child = &s.children[&ticket];
            child.verify_security(&creation, profile.sid(), || s.live())?;
            #[cfg(test)]
            s.trial.verified(s.children.get_mut(&ticket).unwrap())?;
            Ok(name)
        })
    }
    fn resume(&mut self, ticket: Ticket) -> Result<()> {
        self.call("Resume worker", |s| s.children[&ticket].resume())
    }
    fn stop(&mut self, ticket: Ticket) -> Result<bool> {
        // Cleanup remains legal after cancellation and never blocks the mutex.
        let Some(child) = self.children.get(&ticket) else {
            return Ok(true);
        };
        match child.stop() {
            Ok(true) => {
                self.children.remove(&ticket);
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                self.problem = Some(Problem::new("Stop worker", &e));
                Err(Failure::Refused)
            }
        }
    }
}

#[derive(Clone)]
pub struct Space(Arc<Mutex<Owner<Windows>>>);

impl Space {
    pub fn open(store: Box<dyn Store>) -> io::Result<Self> {
        let dir = directory(store.directory(), 0)?;
        let folder = identity(&dir)?;
        let (local, root) = platform::windows_folders()?;
        Ok(Self(Arc::new(Mutex::new(Owner::new(Windows {
            #[cfg(test)]
            trial: trial::Trial::default(),
            store,
            folder,
            _directory: dir,
            local: local.into(),
            root,
            request: None,
            children: BTreeMap::new(),
            problem: None,
            removing: false,
            waiting_removal: None,
        })))))
    }

    pub fn problem(&self) -> Option<Problem> {
        self.0.lock().unwrap().system().problem
    }

    pub fn recover(&self, empty: bool) -> Result<()> {
        let mut owner = self.0.lock().unwrap();
        owner.system_mut().removing = empty;
        owner.reconcile(empty)
    }

    pub fn pending(&self) -> Result<bool> {
        let mut owner = self.0.lock().unwrap();
        let system = owner.system_mut();
        Ok(system.read()?.is_some_and(|r| {
            r.folder == system.folder
                && (r.removing || !r.pending.is_empty() || system.removing && r.current.is_some())
        }))
    }

    pub fn remove_last(&self) -> Result<()> {
        let mut owner = self.0.lock().unwrap();
        owner.system_mut().removing = true;
        owner.system_mut().waiting_removal = None;
        let result = owner.remove_last();
        if owner.system().children.is_empty() {
            owner.system_mut().waiting_removal = None;
        }
        result
    }

    pub fn admit(&self) {
        let mut owner = self.0.lock().unwrap();
        owner.system_mut().removing = false;
        owner.system_mut().waiting_removal = None;
    }

    /// No late exit notification may change the record after the writer
    /// lock is released. The next owner will reconcile any saved intent.
    pub fn close(&self) {
        let mut owner = self.0.lock().unwrap();
        owner.system_mut().removing = true;
        owner.system_mut().waiting_removal = None;
    }

    pub(super) fn launch(
        &self,
        path: &Path,
        original: &File,
        startup: &Startup,
        deadline: Instant,
        permit: Permit,
    ) -> io::Result<(platform::Process, PipeWriter, PipeReader)> {
        let (input, send) = io::pipe()?;
        let (receive, output) = io::pipe()?;
        let check = matches!(permit.as_ref(), Reservation::Check);
        let request = Request {
            startup: startup.clone(),
            deadline,
            permit,
            path: path.to_owned(),
            image: original.try_clone()?,
            input,
            output,
            ticket: None,
        };
        #[cfg(test)]
        let waiting = Instant::now();
        let mut owner = self.0.lock().unwrap();
        #[cfg(test)]
        let acquired = Instant::now();
        request.live()?;
        require(!owner.system().removing)?;
        owner.system_mut().problem = None;
        owner.system_mut().request = Some(request);
        let started = if check {
            owner.start_check()
        } else {
            owner.start()
        };
        let resumed = started.and_then(|ticket| owner.resume(ticket));
        if resumed.is_ok() {
            owner.system_mut().problem = None;
        }
        let request = owner.system_mut().request.take().unwrap();
        let running = request.ticket.and_then(|ticket| {
            let child = owner.system().children.get(&ticket)?.clone();
            Some(Running {
                space: self.clone(),
                ticket,
                child,
                finished: false,
            })
        });
        #[cfg(test)]
        owner.system_mut().trial.started(waiting, acquired);
        drop(owner);
        // A failed or late suspended creation may also need an exit wait.
        if resumed.is_err() {
            if let Some(mut child) = running {
                child.stop()?;
            }
            request.live()?;
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok((
            platform::Process::installed(running.ok_or(io::ErrorKind::InvalidData)?),
            send,
            receive,
        ))
    }
}

pub(super) struct Running {
    space: Space,
    ticket: Ticket,
    child: Arc<launch::Child>,
    finished: bool,
}

impl Running {
    pub fn targets(&self) -> Arc<crate::targets::Pending> {
        self.child.targets.clone()
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        #[cfg(test)]
        trial::before_stop(self);
        self.child.stop()?;
        self.child.wait()?;
        let effects = self.child.targets.stopped();
        let mut owner = self.space.0.lock().unwrap();
        owner.stop(self.ticket).map_err(|_| io::ErrorKind::Other)?;
        self.finished = true;
        if owner.system().removing
            && owner.system().children.is_empty()
            && let Some(name) = owner.system_mut().waiting_removal.take()
        {
            // Only the saved intent that was waiting for these exits.
            // Do not repeat an uncertain save or an unsuccessful deletion.
            let _ = owner.finish_after_exit(name);
        }
        effects
    }
}
