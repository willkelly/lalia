//! The job and all six attributes apply at creation, before any worker code.
use super::{Permit, Profile, Request, check, identity, security::Creation, source, wide};
use crate::policy::require;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, PipeWriter};
use std::net::{Ipv4Addr, TcpListener};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{from_mut, from_ref, null, null_mut};
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::{JobObjects::*, Threading::*, WindowsProgramming::*};

const LIMIT: usize = 256 << 20;
const FLAGS: u32 = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
    | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    | JOB_OBJECT_LIMIT_PROCESS_MEMORY;

struct Attributes(Vec<usize>);

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: first ask for capacity, then supply aligned storage.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 6, 0, &mut size);
            require(size > 0)?;
            let mut words = vec![0usize; size.div_ceil(size_of::<usize>())];
            check(InitializeProcThreadAttributeList(
                words.as_mut_ptr().cast(),
                6,
                0,
                &mut size,
            ))?;
            Ok(Self(words))
        }
    }

    // SAFETY: key must specify T, which must outlive this list.
    unsafe fn add<T: ?Sized>(&mut self, key: u32, value: &T) -> io::Result<()> {
        unsafe {
            check(UpdateProcThreadAttribute(
                self.0.as_mut_ptr().cast(),
                0,
                key as usize,
                from_ref(value).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            ))
        }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: construction succeeded; all attribute values are live.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) };
    }
}

fn job() -> io::Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = FLAGS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = LIMIT;
    // SAFETY: unnamed job; SetInformation copies the supplied structure.
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        check(SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        Ok(job)
    }
}

pub(crate) struct Targets {
    home: tempfile::TempDir,
    package: PathBuf,
    listener: TcpListener,
}

impl Targets {
    fn new(profile: &Profile) -> io::Result<Self> {
        let home = tempfile::tempdir()?;
        std::fs::write(home.path().join("known"), b"K")?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let targets = Self {
            home,
            package: profile.folder.clone(),
            listener,
        };
        targets.verify()?;
        Ok(targets)
    }

    pub fn verify(&self) -> io::Result<()> {
        let dir = self.home.path();
        require(std::fs::read(dir.join("known"))? == b"K")?;
        require(!dir.join("neighbour").try_exists()?)?;
        for folder in [&self.package, &self.package.join("AC")] {
            require(!folder.join("lalia-write-check").try_exists()?)?;
        }
        require(matches!(self.listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock))
    }
}

pub(super) struct Child {
    process: OwnedHandle,
    thread: OwnedHandle,
    job: OwnedHandle,
    _life: PipeWriter,
    _place: Permit,
    pub targets: Arc<Targets>,
}

impl Child {
    #[cfg(test)]
    pub(super) fn take_lifetime(&mut self) -> io::Result<PipeWriter> {
        let (_, spare) = io::pipe()?;
        Ok(std::mem::replace(&mut self._life, spare))
    }

    #[cfg(test)]
    pub(super) fn exit_code(&self) -> io::Result<u32> {
        require(self.exited(5000)?)?;
        let mut code = 0;
        // SAFETY: this is our retained handle and storage for one DWORD.
        unsafe { check(GetExitCodeProcess(self.process.as_raw_handle(), &mut code))? };
        Ok(code)
    }

    /// Leave the lifetime pipe open and the primary thread suspended.
    /// Only the last job handle closing should end this child.
    #[cfg(test)]
    pub(super) fn close_suspended(&mut self) -> io::Result<()> {
        require(!self.exited(0)?)?;
        // The replacement is empty. Keep the child and its permit in
        // the ordinary stop path until the process handle signals.
        drop(std::mem::replace(&mut self.job, job()?));
        require(self.exited(5000)?)
    }

    pub fn verify(&self) -> io::Result<()> {
        let process = self.process.as_raw_handle();
        let job = self.job.as_raw_handle();
        let mut member = 0;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: handles are live and outputs match the selected classes.
        unsafe {
            check(IsProcessInJob(process, job, &mut member))?;
            require(member != 0)?;
            check(QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                from_mut(&mut limits).cast(),
                size_of_val(&limits) as u32,
                null_mut(),
            ))?;
            require(
                limits.BasicLimitInformation.LimitFlags == FLAGS
                    && limits.BasicLimitInformation.ActiveProcessLimit == 1
                    && limits.ProcessMemoryLimit == LIMIT,
            )?;
            for policy in [ProcessChildProcessPolicy, ProcessSystemCallDisablePolicy] {
                let mut flags = 0u32;
                check(GetProcessMitigationPolicy(
                    process,
                    policy,
                    from_mut(&mut flags).cast(),
                    size_of_val(&flags),
                ))?;
                require(flags & 1 != 0)?;
            }
        }
        Ok(())
    }

    pub fn verify_security(
        &self,
        creation: &Creation,
        sid: PSID,
        live: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        creation.verify(
            self.process.as_raw_handle(),
            self.thread.as_raw_handle(),
            sid,
            live,
        )
    }

    pub fn resume(&self) -> io::Result<()> {
        // SAFETY: the owner admits only the first resume on this thread.
        let count = unsafe { ResumeThread(self.thread.as_raw_handle()) };
        if count == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        require(count == 1)
    }

    fn exited(&self, wait: u32) -> io::Result<bool> {
        // SAFETY: the process handle stays open for the entire wait.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), wait) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn stop(&self) -> io::Result<bool> {
        if self.exited(0)? {
            return Ok(true);
        }
        // SAFETY: only the single-process job created here is terminated.
        if let Err(error) = unsafe { check(TerminateJobObject(self.job.as_raw_handle(), 90)) } {
            if self.exited(0)? {
                return Ok(true);
            }
            return Err(error);
        }
        Ok(false)
    }

    pub fn wait(&self) -> io::Result<()> {
        require(self.exited(INFINITE)?)
    }
}

pub(super) fn create(
    profile: &Profile,
    request: &Request,
    local: &Path,
    root: &OsStr,
    creation: &Creation,
) -> io::Result<Child> {
    let targets = Arc::new(Targets::new(profile)?);
    let job = job()?;
    let jobs = [job.as_raw_handle()];
    let (reader, life) = io::pipe()?;
    let input = request.input.try_clone()?;
    let output = request.output.try_clone()?;
    let stderr = File::options().write(true).open("NUL")?;
    let list = [
        input.as_raw_handle(),
        output.as_raw_handle(),
        stderr.as_raw_handle(),
        reader.as_raw_handle(),
    ];
    let caps = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid(),
        ..Default::default()
    };
    let opt_out = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
    let restrict = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let disable_win32k = 1u64 << 28;
    let mut environment: Vec<_> = "LOCALAPPDATA=".encode_utf16().collect();
    environment.extend(local.as_os_str().encode_wide());
    environment.extend("\0SystemRoot=".encode_utf16());
    environment.extend(root.encode_wide());
    environment.extend([0, 0]);
    let mut line = wide(format!(
        "worker \"{}\" {} {} \"{}\"",
        targets
            .home
            .path()
            .to_str()
            .ok_or(io::ErrorKind::InvalidData)?,
        targets.listener.local_addr()?.port(),
        reader.as_raw_handle().addr(),
        profile.folder.to_str().ok_or(io::ErrorKind::InvalidData)?
    ));
    let [process, thread] = creation.attributes();
    let mut info = PROCESS_INFORMATION::default();
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = list[0];
    start.StartupInfo.hStdOutput = list[1];
    start.StartupInfo.hStdError = list[2];
    let mut attrs = Attributes::new()?;
    // SAFETY: the values stored in the list live through its destruction.
    unsafe {
        attrs.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &list[..])?;
        attrs.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps)?;
        attrs.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attrs.add(
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            &opt_out,
        )?;
        attrs.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &restrict)?;
        attrs.add(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, &disable_win32k)?;
    }
    start.lpAttributeList = attrs.0.as_mut_ptr().cast();
    let current = source(&request.path, request.image.metadata()?.len())?;
    require(identity(&current)? == identity(&request.image)?)?;
    request.live()?;
    // SAFETY: only the four private child ends are inheritable. The path,
    // command, environment and both descriptors remain live until return.
    unsafe {
        for handle in list {
            check(SetHandleInformation(
                handle,
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            ))?;
        }
        request.live()?;
        check(CreateProcessW(
            wide(&request.path).as_ptr(),
            line.as_mut_ptr(),
            &process,
            &thread,
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_SUSPENDED
                | DETACHED_PROCESS,
            environment.as_ptr().cast(),
            wide(request.path.parent().unwrap()).as_ptr(),
            &start.StartupInfo,
            &mut info,
        ))?;
        drop(attrs);
        Ok(Child {
            process: OwnedHandle::from_raw_handle(info.hProcess),
            thread: OwnedHandle::from_raw_handle(info.hThread),
            job,
            _life: life,
            _place: request.permit.clone(),
            targets,
        })
    }
}
