//! Only a checked, still-current saved attachment can reach publication.
use super::super::recovery::{DamagedRemoval, Slot};
use super::{Details, Dialog, Pending, Proposal, Review};
use crate::api::extensions::drawing::{dated, wire};
use crate::api::extensions::notice::logged;
use lalia_highlight_desktop::{Installed, Preparation};
use lalia_release::package::Package;
use std::io;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

impl Details {
    pub(crate) fn supported(&self) -> bool {
        super::super::permissions::supported(&self.request)
    }
}

pub(super) fn launch(
    image: Installed,
    package: &Package<'_>,
) -> io::Result<lalia_highlight_desktop::Running> {
    logged(image.start(package.component))
}

impl Proposal {
    pub(crate) fn offered(&self) -> bool {
        self.incoming.as_ref().is_some_and(|new| {
            new.supported()
                && self
                    .current
                    .as_ref()
                    .is_none_or(|old| old.package == new.package)
        })
    }
}

pub(crate) struct Check {
    selection: Weak<()>,
    review: Review,
    pin: [u8; 32],
    previous: Option<[u8; 32]>,
    record: Option<[u8; 32]>,
}

pub(crate) struct Checked(Check);

pub(crate) struct Edit {
    pub token: Arc<()>,
    pub copy: Details,
    pub record: Option<[u8; 32]>,
}

#[derive(Debug)]
pub(crate) enum ChangeError {
    Refused(io::Error),
    Worker(Preparation),
    Check(io::Error),
    Uncertain(io::Error),
}

impl From<io::Error> for ChangeError {
    fn from(error: io::Error) -> Self {
        Self::Refused(error)
    }
}

impl ChangeError {
    /// Once the decision has stopped a run, a later refusal must never
    /// tell the window that it can show that run again.
    pub(crate) fn after_stop(self) -> Self {
        match self {
            Self::Refused(e) => Self::Check(e),
            Self::Worker(_) | Self::Check(_) | Self::Uncertain(_) => self,
        }
    }

    pub(crate) fn into_io(self) -> io::Error {
        match self {
            Self::Refused(e) | Self::Check(e) | Self::Uncertain(e) => e,
            Self::Worker(reason) => io::Error::other(reason.message()),
        }
    }
}

impl Dialog {
    pub(crate) fn review_damage(
        &mut self,
        id: u64,
        selected: Option<&str>,
    ) -> io::Result<DamagedRemoval> {
        self.revoke();
        let listing = self.status()?;
        if listing.more || listing.unexpected || selected.is_none() && listing.slots.len() != 1 {
            return Err(expired());
        }
        let name = listing
            .slots
            .iter()
            .find_map(|slot| match slot {
                Slot::Damaged { name, .. } if selected.is_none_or(|n| n == name) => Some(name),
                Slot::Installed(_)
                | Slot::Damaged { .. }
                | Slot::Unavailable(_)
                | Slot::Newer(_) => None,
            })
            .ok_or_else(expired)?;
        let mut removal = self.library.damaged(name)?;
        removal.decision = Some(id);
        self.pending = Some(Pending::Discard(removal.clone()));
        Ok(removal)
    }

    pub(crate) fn discard_decision(&self, id: u64) -> Option<DamagedRemoval> {
        match &self.pending {
            Some(Pending::Discard(r)) if r.decision == Some(id) => Some(r.clone()),
            _ => None,
        }
    }

    pub(crate) fn verified(&self, expected: &Details) -> io::Result<Details> {
        if !expected.supported() || !self.library.matches(expected) {
            return Err(expired());
        }
        Ok(expected.clone())
    }

    pub(crate) fn settings(&mut self, id: u64, copy: &Details) -> Option<u64> {
        self.revoke();
        copy.supported().then(|| {
            self.pending = Some(Pending::Settings(
                id,
                copy.clone(),
                self.library.record_id(&copy.name),
            ));
            id
        })
    }

    pub(crate) fn edit(&mut self, id: u64) -> io::Result<Edit> {
        let Some(Pending::Settings(_, copy, record)) = self
            .pending
            .take_if(|pending| matches!(pending, Pending::Settings(old, ..) if *old == id))
        else {
            return Err(expired());
        };
        if record != self.library.record_id(&copy.name) {
            return Err(expired());
        }
        self.verified(&copy)?;
        Ok(Edit {
            token: self.begin(),
            copy,
            record,
        })
    }

    pub(crate) fn edited(&mut self, token: &Arc<()>) -> io::Result<()> {
        self.reading
            .take_if(|current| Arc::ptr_eq(current, token))
            .ok_or_else(expired)?;
        Ok(())
    }

    /// Bind the window button to this exact inspection, even if two
    /// successive choices have identical details.
    pub(crate) fn number(&mut self, proposal: &Proposal, id: u64) -> io::Result<()> {
        if let Some(Pending::Package(p, _)) = &mut self.pending
            && Arc::ptr_eq(&p.selection, &proposal.selection)
        {
            p.decision = Some(id);
            return Ok(());
        }
        Err(expired())
    }

    pub(crate) fn selected(&self, id: u64) -> io::Result<Proposal> {
        if let Some(Pending::Package(p, _)) = &self.pending
            && p.decision == Some(id)
        {
            return Ok(p.as_ref().clone());
        }
        Err(expired())
    }

    pub(crate) fn confirm(
        &mut self,
        proposal: &Proposal,
        available: impl FnOnce() -> Result<(), ChangeError>,
    ) -> Result<Option<Check>, ChangeError> {
        let (expected, review) = self.take(proposal)?;
        // A refusal during recovery must consume the matching button.
        available()?;
        self.prepare(expected, review)
            .map_err(ChangeError::after_stop)
    }

    fn prepare(
        &mut self,
        expected: Proposal,
        review: Option<Review>,
    ) -> Result<Option<Check>, ChangeError> {
        match (review, expected.incoming, expected.current) {
            (None, None, Some(old)) => {
                self.library.unlink(&old.name, old.pin)?;
                self.library
                    .flush("removed")
                    .map_err(ChangeError::Uncertain)?;
                Ok(None)
            }
            (Some(review), Some(new), old) if expected.posted_by.is_some() => {
                let previous = old.map(|details| details.pin);
                let package = review.details();
                if package.pin != new.pin || !new.supported() {
                    return Err(expired().into());
                }
                if self.library.status()?.more {
                    return Err(expired().into());
                }
                self.library.destination(&package, new.pin, previous)?;
                // Only the pending decision owns this identity. An old
                // button retained by the caller cannot keep it alive.
                let id = Arc::new(());
                let selection = Arc::downgrade(&id);
                self.pending = Some(Pending::Checking(id));
                Ok(Some(Check {
                    selection,
                    review,
                    pin: new.pin,
                    previous,
                    record: expected.record,
                }))
            }
            _ => Err(io::Error::other("incomplete review").into()),
        }
    }

    pub(crate) fn publish(
        &mut self,
        checked: Checked,
        live: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), ChangeError> {
        let check = checked.0;
        let selection = check.selection.upgrade().ok_or_else(expired)?;
        self.pending
            .take_if(
                |pending| matches!(pending, Pending::Checking(id) if Arc::ptr_eq(id, &selection)),
            )
            .ok_or_else(expired)?;
        let package = check.review.details();
        if check.previous.is_some() && check.record != self.library.record_id(package.name) {
            return Err(expired().into());
        }
        let dest = self
            .library
            .destination(&package, check.pin, check.previous)?;
        self.library
            .persist(check.review, dest, check.previous, live)?;
        self.library
            .flush("installed")
            .map_err(ChangeError::Uncertain)
    }
}

fn expired() -> io::Error {
    io::Error::other("expired installation")
}

impl Check {
    fn current(&self) -> io::Result<()> {
        self.selection.upgrade().ok_or_else(expired)?;
        self.review.current()
    }

    /// No session or dialog lock while preparing, compiling, calling or stopping.
    pub(crate) fn run(
        self,
        #[cfg(windows)] space: impl FnOnce() -> io::Result<lalia_highlight_desktop::Space>,
    ) -> Result<Checked, ChangeError> {
        self.current()?;
        // A previous failure can still own a process. A fresh, explicit
        // confirmation may collect it but cannot revive the old check.
        lalia_highlight_desktop::cleanup().map_err(ChangeError::Check)?;
        self.current()?;
        let image = Installed::prepare().map_err(ChangeError::Worker)?;
        self.current()?;
        #[cfg(windows)]
        let image = image.in_space(&space()?);
        #[cfg(windows)]
        self.current()?;
        let package = self.review.details();
        let mut worker = launch(image, &package).map_err(ChangeError::Check)?;
        let result = match &package.request {
            r if r.beside => self.current().and_then(|()| {
                let deadline = Instant::now() + Duration::from_millis(50);
                // The installed worker validates both possible replies.
                worker
                    .filter(String::new(), false, false, deadline)
                    .map(|_| ())
            }),
            r if r.answer => self.current().and_then(|()| {
                let deadline = Instant::now() + Duration::from_millis(50);
                super::runner::command::Request::new("", false)?
                    .ask(|bytes| worker.draw(bytes, deadline))
                    .map(|_| ())
            }),
            r if r.rights.people || r.rights.channels => self
                .current()
                .and_then(|()| super::runner::directory::check_empty(&mut worker)),
            r if r.rights.local_date => self.current().and_then(|()| {
                dated::Request::empty()?
                    .ask(
                        |bytes| worker.draw(bytes, Instant::now() + Duration::from_millis(50)),
                        None,
                    )
                    .map(|_| ())
            }),
            _ => self.current().and_then(|()| {
                let deadline = Instant::now() + Duration::from_millis(50);
                let kinds = package
                    .request
                    .formats
                    .values()
                    .next()
                    .ok_or(io::ErrorKind::InvalidData)?;
                wire::initial(kinds, |bytes| worker.draw(bytes, deadline)).map(|_| ())
            }),
        };
        worker.shutdown().map_err(ChangeError::Check)?;
        result.map_err(ChangeError::Check)?;
        Ok(Checked(self))
    }
}
