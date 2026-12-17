//! Dispatch writes by the locked profile selector. Never try legacy repair
//! after a selected database fails to open, verify or commit.
use super::*;
use lalia_core::roster::Roster;

pub(super) enum Store {
    Legacy(Box<Log>),
    #[cfg(target_os = "linux")]
    Sqlite(Box<lalia::network_log::database::Live>),
}

impl Store {
    pub(super) fn legacy(log: Log) -> Self {
        Self::Legacy(Box::new(log))
    }

    #[cfg(any(test, feature = "storage-trial"))]
    pub(super) fn journal(&self) -> io::Result<&Log> {
        match self {
            Self::Legacy(log) => Ok(log),
            #[cfg(target_os = "linux")]
            Self::Sqlite(_) => Err(io::ErrorKind::Unsupported.into()),
        }
    }

    pub(super) fn damaged(self) -> Journal {
        match self {
            Self::Legacy(log) => Journal::ReadOnly(Box::new(log.into_read_only())),
            #[cfg(target_os = "linux")]
            Self::Sqlite(_) => Journal::Open(self, Writer::Suspended),
        }
    }

    pub(super) fn replay(&mut self, accept: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        match self {
            Self::Legacy(log) => log.replay(accept),
            #[cfg(target_os = "linux")]
            Self::Sqlite(db) => db.replay(accept),
        }
    }

    pub(super) fn checkpoint(&mut self) -> io::Result<()> {
        match self {
            Self::Legacy(log) => log.checkpoint(),
            #[cfg(target_os = "linux")]
            Self::Sqlite(db) => db.checkpoint(),
        }
    }

    pub(super) fn adopt(&mut self, roster: &Roster) -> io::Result<()> {
        match self {
            Self::Legacy(log) => log.adopt(roster.controls()),
            #[cfg(target_os = "linux")]
            Self::Sqlite(db) => db.adopt(roster),
        }
    }

    pub(super) fn append(&mut self, wire: &[u8]) -> io::Result<()> {
        self.append_batch(&[wire])
    }

    pub(super) fn append_batch<W: AsRef<[u8]>>(&mut self, wires: &[W]) -> io::Result<()> {
        match self {
            Self::Legacy(log) => log.append_batch(wires),
            #[cfg(target_os = "linux")]
            Self::Sqlite(db) => db.append_batch(wires),
        }
    }

    #[cfg(test)]
    pub(super) fn replace(
        &mut self,
        wires: impl IntoIterator<Item = impl AsRef<[u8]>>,
    ) -> io::Result<()> {
        self.replace_checked(wires.into_iter().map(Ok))
    }

    pub(super) fn replace_checked(
        &mut self,
        wires: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> io::Result<()> {
        match self {
            Self::Legacy(log) => log.replace_checked(wires),
            #[cfg(target_os = "linux")]
            Self::Sqlite(db) => db.replace_checked(wires),
        }
    }
}
