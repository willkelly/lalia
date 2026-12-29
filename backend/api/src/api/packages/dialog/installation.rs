//! Only a checked, still-current saved attachment can reach publication.
use super::super::recovery::{DamagedRemoval, Slot};
use super::{Details, Dialog, Pending, Proposal, Review};
use crate::api::extension_window::ExtensionViewDto;
use crate::api::extensions::drawing::{Preview, Tree};
use lalia_highlight_desktop::{Installed, Preparation};
use lalia_release::package::Interface;
use std::io;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

// SHA-256 of the complete signed file, including the publisher and signature.
impl Details {
    pub(crate) fn pinned(&self) -> bool {
        let expected = match self.interface {
            Interface::Highlight => {
                "d837552fcd5af6b06b61ced5ca3bddee9a587b46e2af2cd1ce0271cd4d6ec08c"
            }
            Interface::Drawing => {
                "f2e672f83153dd4257a0fb781568d74046f492ec032a421989c0eeb049ec5a33"
            }
            Interface::Reducing => {
                "8ea1265f511a94cfaf2588e8a36d399dbe991e201b49d345b842a846c0e9dab9"
            }
            // Author kit packages have no installation pin in this build.
            Interface::Named { .. } | Interface::Directory(_) | Interface::Dated { .. } => {
                return false;
            }
        };
        hex::encode(self.pin) == expected
    }
}

impl Proposal {
    pub(crate) fn offered(&self) -> bool {
        self.incoming.as_ref().is_some_and(|new| {
            new.pinned()
                && self
                    .current
                    .as_ref()
                    .is_none_or(|old| old.name == new.name && old.publisher == new.publisher)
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
    pub(crate) fn review_damage(&mut self, id: u64) -> io::Result<DamagedRemoval> {
        self.revoke();
        let listing = self.status()?;
        let [Slot::Damaged { name, .. }] = listing.slots.as_slice() else {
            return Err(expired());
        };
        if listing.more || listing.unexpected {
            return Err(expired());
        }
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
        if !expected.pinned() || !self.library.matches(expected) {
            return Err(expired());
        }
        Ok(expected.clone())
    }

    /// The disposable trial has one grant. Never install a second runnable
    /// example while it would be unreachable through Settings.
    fn check_slot(&self, incoming: &Details) -> io::Result<()> {
        let listing = self.library.status()?;
        if listing.more || listing.slots.iter().any(|slot| {
            matches!(slot, Slot::Installed(other) if other.name != incoming.name && other.pinned())
        }) {
            return Err(expired());
        }
        Ok(())
    }

    pub(crate) fn settings(&mut self, id: u64) -> io::Result<Option<(Details, Option<u64>)>> {
        self.revoke();
        let Some(copy) = self.installed_copy()? else {
            return Ok(None);
        };
        let decision = copy.pinned().then(|| {
            self.pending = Some(Pending::Settings(
                id,
                copy.clone(),
                self.library.record_id(&copy.name),
            ));
            id
        });
        Ok(Some((copy, decision)))
    }

    pub(crate) fn installed_copy(&self) -> io::Result<Option<Details>> {
        let listing = self.status()?;
        let mut incomplete = listing.more || listing.unexpected;
        let mut other = None;
        for slot in listing.slots {
            match slot {
                Slot::Installed(copy) if copy.pinned() => return Ok(Some(copy)),
                Slot::Installed(copy) => incomplete |= other.replace(copy).is_some(),
                Slot::Damaged { .. } | Slot::Unavailable(_) => incomplete = true,
            }
        }
        if incomplete {
            return Err(expired());
        }
        Ok(other)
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
                if package.pin != new.pin || !new.pinned() {
                    return Err(io::Error::other("only the supplied example can run").into());
                }
                self.check_slot(&new)?;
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
    pub(crate) fn run(self) -> Result<Checked, ChangeError> {
        self.current()?;
        // A previous failure can still own a process. A fresh, explicit
        // confirmation may collect it but cannot revive the old check.
        lalia_highlight_desktop::cleanup().map_err(ChangeError::Check)?;
        self.current()?;
        let image = Installed::prepare().map_err(ChangeError::Worker)?;
        self.current()?;
        let package = self.review.details();
        let mut worker = match package.interface {
            Interface::Highlight => image.start(package.component),
            Interface::Drawing | Interface::Directory(_) | Interface::Dated { .. } => {
                image.drawing(package.component)
            }
            Interface::Reducing | Interface::Named { .. } => image.reducing(package.component),
        }
        .map_err(|why| ChangeError::Check(io::Error::other(why)))?;
        let result = match package.interface {
            Interface::Highlight => super::super::exercise(|text, names, answers, deadline| {
                self.current()?;
                worker.filter(text, names, answers, deadline)
            }),
            Interface::Directory(_) => self
                .current()
                .and_then(|()| super::runner::directory::check_empty(&mut worker)),
            Interface::Dated { .. } => self.current().and_then(|()| {
                super::runner::dated::Request::empty()?
                    .ask(
                        |bytes| worker.draw(bytes, Instant::now() + Duration::from_millis(50)),
                        None,
                    )
                    .map(|_| ())
            }),
            Interface::Drawing | Interface::Reducing | Interface::Named { .. } => {
                self.current().and_then(|()| {
                    let mut preview = Preview::default();
                    preview.expose(
                        1,
                        Some(ExtensionViewDto {
                            width: 320,
                            height: 240,
                            scale: 1000,
                            dark: false,
                            focused: false,
                        }),
                    );
                    let deadline = Instant::now() + Duration::from_millis(50);
                    let bytes = worker.draw(preview.request().unwrap().bytes, deadline)?;
                    Tree::read(&bytes, &[]).map(|_| ()).map_err(|_| expired())
                })
            }
        };
        worker.shutdown().map_err(ChangeError::Check)?;
        result.map_err(ChangeError::Check)?;
        Ok(Checked(self))
    }
}
