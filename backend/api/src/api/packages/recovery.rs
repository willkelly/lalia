//! Report a damaged installation without trusting its header. Removal
//! always names a slot, never a path supplied by a caller or by a package.
use super::dialog::Details;
use super::{Library, invalid, link, read_package};
use lalia_release::package;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

#[cfg(test)]
mod tests;

pub(super) const LIMIT: usize = 32;

#[derive(Debug, Default)]
pub struct Status {
    pub slots: Vec<Slot>,
    /// More directory entries than this bounded inspection covered.
    pub more: bool,
    /// An unrecognized filename. Never offer to unlink it.
    pub unexpected: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Slot {
    Installed(Details),
    Newer(String),
    Damaged {
        name: String,
        reason: Damage,
    },
    /// Not a regular file or not enough information to offer removal.
    Unavailable(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    Invalid,
    WrongSlot,
    TooLarge,
    Unreadable,
}

#[derive(Clone, Debug)]
pub struct DamagedRemoval {
    pub name: String,
    pub reason: Damage,
    #[cfg(feature = "installed-extensions")]
    pub(super) decision: Option<u64>,
    pub(super) selection: Arc<()>,
    evidence: Evidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Evidence {
    Bytes([u8; 32]),
    // For files we cannot read within the limit the person confirms
    // removal of the slot. The private library stays locked throughout.
    File(u64, SystemTime),
}

enum Contents {
    Installed(Details),
    Newer,
    Broken(Damage, Evidence),
}

fn inspect(path: &Path, name: &str) -> io::Result<Contents> {
    let meta = fs::symlink_metadata(path)?;
    if link(&meta) || !meta.is_file() {
        return Err(io::Error::other("expected a regular slot"));
    }
    let file = || meta.modified().map(|time| Evidence::File(meta.len(), time));
    let bytes = match read_package(path) {
        Ok(bytes) => bytes,
        Err(e) if invalid(&e) == Some(&package::Invalid::Newer) => return Ok(Contents::Newer),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(Contents::Broken(Damage::Unreadable, file()?));
        }
        Err(e) if invalid(&e).is_some() => {
            return Ok(Contents::Broken(Damage::TooLarge, file()?));
        }
        Err(e) => return Err(e),
    };
    let reason = match super::verify(&bytes) {
        Ok(p) if p.name == name => return Ok(Contents::Installed(Details::from(p))),
        Ok(_) => Damage::WrongSlot,
        Err(e) if invalid(&e) == Some(&package::Invalid::Newer) => return Ok(Contents::Newer),
        Err(_) => Damage::Invalid,
    };
    Ok(Contents::Broken(
        reason,
        Evidence::Bytes(lalia_node::blake3_hash(&bytes)),
    ))
}

impl Library {
    pub(super) fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
        let entries = fs::read_dir(&self.dir)?
            .filter(|e| !matches!(e, Ok(entry) if entry.file_name() == ".lock"));
        // At most one companion per slot. More than that still counts
        // against the bounded inspection, even in a malformed library.
        #[cfg(feature = "installed-extensions")]
        let entries = {
            let mut left = LIMIT;
            entries.filter(move |entry| {
                if left > 0 && matches!(entry, Ok(e) if e.file_name().to_str().and_then(super::permissions::record_name).is_some()) {
                    left -= 1;
                    return false;
                }
                true
            })
        };
        Ok(entries)
    }

    #[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
    pub(super) fn require_space(&self) -> io::Result<()> {
        let mut entries = self.entries()?;
        for _ in 0..LIMIT {
            if entries.next().transpose()?.is_none() {
                return Ok(());
            }
        }
        Err(io::Error::other("library full"))
    }

    pub(super) fn status(&self) -> io::Result<Status> {
        let mut status = Status::default();
        let mut entries = self.entries()?;
        for entry in entries.by_ref().take(LIMIT) {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(name) = filename
                .to_str()
                .and_then(|s| s.strip_prefix("filter-"))
                .and_then(|s| s.strip_suffix(".lalia"))
                .filter(|s| package::valid_name(s))
            else {
                status.unexpected = true;
                continue;
            };
            status.slots.push(match inspect(&entry.path(), name) {
                Ok(Contents::Installed(details)) => Slot::Installed(details),
                Ok(Contents::Newer) => Slot::Newer(name.into()),
                Ok(Contents::Broken(reason, _)) => Slot::Damaged {
                    name: name.into(),
                    reason,
                },
                Err(_) => Slot::Unavailable(name.into()),
            });
        }
        status.more = entries.next().transpose()?.is_some();
        fn name(slot: &Slot) -> &str {
            match slot {
                Slot::Installed(details) => &details.name,
                Slot::Damaged { name, .. } | Slot::Unavailable(name) | Slot::Newer(name) => name,
            }
        }
        status.slots.sort_by(|a, b| name(a).cmp(name(b)));
        Ok(status)
    }

    pub(super) fn damaged(&self, name: &str) -> io::Result<DamagedRemoval> {
        let path = self.entry(name)?;
        let Contents::Broken(reason, evidence) = inspect(&path, name)? else {
            return Err(io::Error::other("installation is intact"));
        };
        Ok(DamagedRemoval {
            name: name.into(),
            reason,
            #[cfg(feature = "installed-extensions")]
            decision: None,
            selection: Arc::new(()),
            evidence,
        })
    }

    pub(super) fn discard(
        &self,
        old: DamagedRemoval,
        #[cfg(feature = "installed-extensions")] retire: impl FnOnce(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.entry(&old.name)?;
        let Contents::Broken(reason, evidence) = inspect(&path, &old.name)? else {
            return Err(io::Error::other("installation is intact"));
        };
        if reason != old.reason || evidence != old.evidence {
            return Err(io::Error::other("damaged slot changed"));
        }
        #[cfg(feature = "installed-extensions")]
        retire(&old.name)?;
        fs::remove_file(path)?;
        self.flush("removed")
    }
}
