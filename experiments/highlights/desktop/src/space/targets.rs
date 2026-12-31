//! Windows startup checks. The pipe thread and shutdown can race on cancellation.
use crate::policy::require;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) struct Targets {
    pub home: tempfile::TempDir,
    package: PathBuf,
    pub listener: TcpListener,
}

impl Targets {
    pub fn new(package: &Path) -> io::Result<Self> {
        let home = tempfile::tempdir()?;
        std::fs::write(home.path().join("known"), b"K")?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let targets = Self {
            home,
            package: package.to_owned(),
            listener,
        };
        targets.verify()?;
        Ok(targets)
    }

    fn verify(&self) -> io::Result<()> {
        let dir = self.home.path();
        require(std::fs::read(dir.join("known"))? == b"K")?;
        require(!dir.join("neighbour").try_exists()?)?;
        for folder in [&self.package, &self.package.join("AC")] {
            require(!folder.join("lalia-write-check").try_exists()?)?;
        }
        require(matches!(self.listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock))
    }

    fn close(self) -> io::Result<()> {
        // Drop removes the directory. A scanner holding the one-byte file
        // open can leave harmless residue after a successful check.
        self.verify()
    }

    pub fn pending(self) -> Pending {
        Pending(Mutex::new(Some(self)))
    }
}

pub(crate) struct Pending(Mutex<Option<Targets>>);

impl Pending {
    pub fn acknowledge(&self) -> io::Result<()> {
        let targets = self.0.lock().unwrap().take();
        targets.ok_or(io::ErrorKind::InvalidData)?.close()
    }

    pub fn stopped(&self) -> io::Result<()> {
        let targets = self.0.lock().unwrap().take();
        targets.map_or(Ok(()), Targets::close)
    }
}

#[test]
fn only_unacknowledged_workers_leave_targets_for_shutdown() -> io::Result<()> {
    use std::net::TcpStream;
    let package = tempfile::tempdir()?;
    for connect in [false, true] {
        for acknowledge in [false, true] {
            let targets = Targets::new(package.path())?;
            if connect {
                TcpStream::connect(targets.listener.local_addr()?)?;
            } else {
                std::fs::remove_file(targets.home.path().join("known"))?;
            }
            let pending = targets.pending();
            if acknowledge {
                assert!(pending.acknowledge().is_err());
                pending.stopped()?;
            } else {
                assert!(pending.stopped().is_err());
                assert!(pending.acknowledge().is_err());
            }
        }
    }
    let targets = Targets::new(package.path())?;
    let dir = targets.home.path().to_owned();
    let address = targets.listener.local_addr()?;
    let pending = targets.pending();
    pending.acknowledge()?;
    assert!(!dir.try_exists()?);
    let _replacement = TcpListener::bind(address)?;
    let _connection = TcpStream::connect(address)?;
    pending.stopped()
}
