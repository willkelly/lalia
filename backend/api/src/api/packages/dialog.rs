//! One pending decision per open dialog. Keep the lock until dismissal:
//! a second writer must not reinstall even identical bytes between actions.
use super::recovery::{DamagedRemoval, Status};
#[cfg(feature = "highlight-trial")]
use super::reviewed;
use super::{Library, Package, Review};
#[cfg(feature = "highlight-trial")]
use lalia_node::AudienceId;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod approval_tests;
#[cfg(feature = "installed-extensions")]
mod installation;
#[cfg(feature = "installed-extensions")]
pub(crate) use installation::ChangeError;
#[cfg(feature = "installed-extensions")]
pub(crate) mod runner;
// Exercise the same page and press logic in the trial test binary.
// The installed launcher cannot link the API's test dependencies.
#[cfg(test)]
mod runner {
    #[cfg(all(feature = "highlight-trial", feature = "test-support"))]
    mod command;
    #[cfg(all(feature = "highlight-trial", feature = "test-support"))]
    mod dated;
    #[cfg(all(feature = "highlight-trial", feature = "test-support"))]
    mod dates;
    #[cfg(all(feature = "highlight-trial", feature = "test-support"))]
    mod directory;
    #[cfg(all(feature = "highlight-trial", feature = "test-support"))]
    mod editor;
}

pub(crate) struct Controls {
    pub(crate) dir: PathBuf,
    pub(crate) dialog: Mutex<Option<Dialog>>,
    #[cfg(feature = "installed-extensions")]
    pub(crate) runner: runner::Owner,
    #[cfg(all(windows, feature = "installed-extensions"))]
    pub(crate) home: Arc<super::worker_profile::Home>,
    recovering: AtomicUsize,
}

impl Controls {
    /// Only the installed Windows owner checks for interrupted removals.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            #[cfg(all(windows, feature = "installed-extensions"))]
            home: Arc::new(super::worker_profile::Home::new(&dir)),
            dir,
            dialog: Mutex::default(),
            #[cfg(feature = "installed-extensions")]
            runner: runner::Owner::default(),
            recovering: AtomicUsize::new(0),
        }
    }

    pub(crate) fn close(&self) {
        *self.dialog.lock().unwrap() = None;
    }

    #[cfg(any(feature = "highlight-trial", feature = "installed-extensions"))]
    pub(crate) fn recovering(&self) -> bool {
        self.recovering.load(Ordering::Acquire) != 0
    }

    pub(crate) fn recovery(&self) -> Recovery<'_> {
        self.recovering.fetch_add(1, Ordering::AcqRel);
        if let Some(dialog) = self.dialog.lock().unwrap().as_mut() {
            dialog.revoke();
        }
        #[cfg(feature = "installed-extensions")]
        self.runner.end();
        Recovery(self)
    }
}

pub(crate) struct Recovery<'a>(&'a Controls);

impl Drop for Recovery<'_> {
    fn drop(&mut self) {
        self.0.recovering.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
    pub interface: lalia_release::package::Interface,
    #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
    pub pane: Option<String>,
    #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
    pub package: Vec<u8>,
    pub name: String,
    pub publisher: String,
    pub component_bytes: usize,
    pub pin: [u8; 32],
}

impl From<&Review> for Details {
    fn from(review: &Review) -> Self {
        Self::from(review.details())
    }
}

impl From<Package<'_>> for Details {
    fn from(package: Package<'_>) -> Self {
        Self {
            #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
            interface: package.interface,
            #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
            package: [package.publisher_key.as_slice(), package.name.as_bytes()].concat(),
            #[cfg(any(feature = "installed-extensions", all(test, feature = "test-support")))]
            pane: match package.interface {
                lalia_release::package::Interface::Highlight
                | lalia_release::package::Interface::Command(_) => None,
                lalia_release::package::Interface::Drawing
                | lalia_release::package::Interface::Reducing
                | lalia_release::package::Interface::Directory(_)
                | lalia_release::package::Interface::Dated { .. }
                | lalia_release::package::Interface::Named { .. } => Some(format!(
                    "extension:{}:{}:home",
                    hex::encode(package.publisher_key),
                    package.name
                )),
            },
            name: package.name.to_owned(),
            publisher: package.publisher.to_owned(),
            component_bytes: package.component.len(),
            pin: package.pin,
        }
    }
}

/// Who posted this particular attachment. They may be forwarding someone
/// else's package. This attribution never transfers to the installed copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostedBy {
    pub author: String,
    pub author_device_hex: String,
}

/// Both copies for an update, only the new one for installation, only
/// the current one for removal.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub current: Option<Details>,
    pub incoming: Option<Details>,
    pub posted_by: Option<PostedBy>,
    selection: Arc<()>,
    #[cfg(feature = "installed-extensions")]
    decision: Option<u64>,
    #[cfg(feature = "installed-extensions")]
    record: Option<[u8; 32]>,
}

#[cfg(feature = "highlight-trial")]
#[derive(Clone)]
pub(crate) struct Authority {
    pub(crate) roster: [u8; 32],
    pub(crate) current: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// Exactly read+mark for this ordered set. No activation or saved grant.
#[cfg(feature = "highlight-trial")]
#[derive(Clone)]
pub struct Approval {
    pub chat: AudienceId,
    pub copies: Vec<Details>,
    authority: Authority,
    selection: Arc<()>,
}

/// Indices refer to the original selection, even after a removal.
#[cfg(feature = "highlight-trial")]
struct Activation {
    names: Vec<String>,
    // None stops all workers. For one slot, return whether the rest
    // are running. During prewarm the whole launch stops.
    stop: Box<dyn FnMut(Option<usize>) -> bool + Send>,
}

pub(crate) struct Dialog {
    #[cfg(feature = "installed-extensions")]
    pub(crate) window: Option<u64>,
    // Tear workers down before releasing the library lock. This also
    // covers dismissal, when the whole dialog is dropped.
    #[cfg(feature = "highlight-trial")]
    running: Option<Activation>,
    #[cfg(not(feature = "installed-extensions"))]
    library: Library,
    #[cfg(feature = "installed-extensions")]
    pub(crate) library: Arc<Library>,
    reading: Option<Arc<()>>,
    pending: Option<Pending>,
    #[cfg(feature = "highlight-trial")]
    approval: Option<Approval>,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.revoke();
    }
}

/// Keep the bytes checked under the library lock throughout prewarming.
#[cfg(feature = "highlight-trial")]
pub(crate) struct Installed {
    path: PathBuf,
    review: Review,
}

#[cfg(feature = "highlight-trial")]
impl Installed {
    pub(crate) fn component(&self) -> &[u8] {
        self.review.details().component
    }

    pub(crate) fn unchanged(&self) -> io::Result<()> {
        if Review::read(&self.path)?.bytes != self.review.bytes {
            return Err(io::Error::other("installation changed"));
        }
        Ok(())
    }
}

enum Pending {
    Package(Box<Proposal>, Option<Review>),
    #[cfg(feature = "installed-extensions")]
    Checking(Arc<()>),
    #[cfg(feature = "installed-extensions")]
    Settings(u64, Details, Option<[u8; 32]>),
    Discard(DamagedRemoval),
    #[cfg(feature = "highlight-trial")]
    Approve(Approval),
}

impl Dialog {
    pub(crate) fn open(dir: &Path) -> io::Result<Self> {
        let library = Library::open(dir)?;
        #[cfg(feature = "installed-extensions")]
        let library = Arc::new(library);
        Ok(Self {
            #[cfg(feature = "installed-extensions")]
            window: None,
            #[cfg(feature = "highlight-trial")]
            running: None,
            library,
            reading: None,
            pending: None,
            #[cfg(feature = "highlight-trial")]
            approval: None,
        })
    }

    fn offer(
        &mut self,
        current: Option<Details>,
        incoming: Option<Details>,
        review: Option<Review>,
        posted_by: Option<PostedBy>,
    ) -> Proposal {
        let proposal = Proposal {
            #[cfg(feature = "installed-extensions")]
            record: current
                .as_ref()
                .and_then(|c| self.library.record_id(&c.name)),
            current,
            incoming,
            posted_by,
            selection: Arc::new(()),
            #[cfg(feature = "installed-extensions")]
            decision: None,
        };
        self.pending = Some(Pending::Package(Box::new(proposal.clone()), review));
        proposal
    }

    /// Invalidate the last choice before reading a potentially slow disk.
    pub(crate) fn begin(&mut self) -> Arc<()> {
        self.pending = None;
        let selection = Arc::new(());
        self.reading = Some(selection.clone());
        selection
    }

    pub(crate) fn inspected(
        &mut self,
        selection: Arc<()>,
        review: Review,
        authorize: impl FnOnce() -> io::Result<Option<PostedBy>>,
    ) -> io::Result<Proposal> {
        self.reading
            .take_if(|s| Arc::ptr_eq(s, &selection))
            .ok_or_else(|| io::Error::other("superseded selection"))?;
        let incoming = Details::from(&review);
        let current = match self.library.installed(&incoming.name) {
            Ok(old) => Some(Details::from(&old)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        // Even reading the private slot may have waited for disk. Check
        // authorization after all I/O and signature verification.
        let poster = authorize()?;
        review.current()?;
        Ok(self.offer(current, Some(incoming), Some(review), poster))
    }

    pub(crate) fn removal(&mut self, name: &str) -> io::Result<Proposal> {
        self.pending = None;
        self.reading = None;
        let current = self.library.installed(name)?;
        Ok(self.offer(Some(Details::from(&current)), None, None, None))
    }

    pub(crate) fn status(&self) -> io::Result<Status> {
        self.library.status()
    }

    pub(crate) fn revoke(&mut self) {
        #[cfg(feature = "highlight-trial")]
        self.retire();
        self.pending = None;
        self.reading = None;
    }
}

#[cfg(feature = "highlight-trial")]
impl Dialog {
    // An asynchronous failure belongs to the grant. It must not dismiss
    // an unrelated inspection or removal started while workers warmed up.
    fn retire(&mut self) {
        if let Some(mut active) = self.running.take() {
            (active.stop)(None);
        }
        self.approval = None;
    }

    fn changing(&mut self, name: &str) {
        let Some(grant) = &mut self.approval else {
            return;
        };
        let Some(index) = grant.copies.iter().position(|copy| copy.name == name) else {
            return;
        };
        if grant.copies.len() == 1 {
            self.retire();
            return;
        }
        grant.copies.remove(index);
        grant.selection = Arc::new(());
        if let Some(active) = &mut self.running {
            let original = active.names.iter().position(|n| n == name).unwrap();
            if !(active.stop)(Some(original)) {
                self.running = None;
            }
        }
    }

    fn copy(&self, name: &str) -> io::Result<Installed> {
        let review = self.library.installed(name)?;
        let package = review.details();
        reviewed(package.component)?;
        let path = self.library.slot(&package);
        Ok(Installed { path, review })
    }

    pub(crate) fn permission(
        &mut self,
        chat: AudienceId,
        names: &[&str],
        access: impl FnOnce() -> io::Result<Authority>,
    ) -> io::Result<Approval> {
        self.revoke();
        if names.is_empty() {
            return Err(io::Error::other("no filters selected"));
        }
        let mut copies = Vec::new();
        for (i, name) in names.iter().enumerate() {
            if names[..i].contains(name) {
                return Err(io::Error::other("duplicate filter"));
            }
            copies.push(Details::from(&self.copy(name)?.review));
        }
        let request = Approval {
            chat,
            copies,
            authority: access()?,
            selection: Arc::new(()),
        };
        self.pending = Some(Pending::Approve(request.clone()));
        Ok(request)
    }

    fn validate(
        &self,
        grant: &Approval,
        access: impl FnOnce(AudienceId) -> io::Result<Authority>,
    ) -> io::Result<Vec<Installed>> {
        let mut installed = Vec::new();
        for copy in &grant.copies {
            let checked = self.copy(&copy.name)?;
            if Details::from(&checked.review) != *copy {
                return Err(io::Error::other("installation changed"));
            }
            installed.push(checked);
        }
        if access(grant.chat)?.roster != grant.authority.roster || !(grant.authority.current)() {
            return Err(io::Error::other("chat access changed"));
        }
        Ok(installed)
    }

    pub(crate) fn approve(
        &mut self,
        request: &Approval,
        access: impl FnOnce(AudienceId) -> io::Result<Authority>,
    ) -> io::Result<()> {
        let Some(Pending::Approve(expected)) = self.pending.take_if(|pending| {
            matches!(pending, Pending::Approve(p) if Arc::ptr_eq(&p.selection, &request.selection))
        }) else {
            return Err(io::Error::other("expired approval"));
        };
        if expected.chat != request.chat || expected.copies != request.copies {
            return Err(io::Error::other("changed approval"));
        }
        self.validate(&expected, access)?;
        self.approval = Some(expected);
        Ok(())
    }

    pub(crate) fn approved(
        &mut self,
        access: impl FnOnce(AudienceId) -> io::Result<Authority>,
    ) -> io::Result<Option<Approval>> {
        if let Some(grant) = &self.approval
            && let Err(e) = self.validate(grant, access)
        {
            self.retire();
            return Err(e);
        }
        Ok(self.approval.clone())
    }

    /// Reserve this approval before releasing the dialog for prewarm.
    /// Stop must never need the dialog lock, including during startup.
    pub(crate) fn enable(
        &mut self,
        button: &Approval,
        access: impl FnOnce(AudienceId) -> io::Result<Authority>,
        stop: impl FnMut(Option<usize>) -> bool + Send + 'static,
    ) -> io::Result<Vec<Installed>> {
        let grant = self
            .approval
            .as_ref()
            .ok_or_else(|| io::Error::other("no approval"))?;
        if self.running.is_some()
            || !Arc::ptr_eq(&grant.selection, &button.selection)
            || grant.chat != button.chat
            || grant.copies != button.copies
        {
            return Err(io::Error::other("expired enable request"));
        }
        let copies = self
            .validate(grant, access)
            .inspect_err(|_| self.retire())?;
        self.running = Some(Activation {
            names: button.copies.iter().map(|c| c.name.clone()).collect(),
            stop: Box::new(stop),
        });
        Ok(copies)
    }

    pub(crate) fn failed(&mut self, button: &Approval) {
        if self
            .approval
            .as_ref()
            .is_some_and(|g| Arc::ptr_eq(&g.selection, &button.selection))
        {
            self.retire();
        }
    }
}

impl Dialog {
    pub(crate) fn damaged_removal(&mut self, name: &str) -> io::Result<DamagedRemoval> {
        self.pending = None;
        self.reading = None;
        let removal = self.library.damaged(name)?;
        self.pending = Some(Pending::Discard(removal.clone()));
        Ok(removal)
    }

    pub(crate) fn confirm_damaged(
        &mut self,
        removal: &DamagedRemoval,
        #[cfg(feature = "installed-extensions")] retire: impl FnOnce(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(Pending::Discard(expected)) = self.pending.take_if(|pending| {
            matches!(pending, Pending::Discard(p) if Arc::ptr_eq(&p.selection, &removal.selection))
        }) else {
            return Err(io::Error::other("expired removal"));
        };
        if expected.name != removal.name || expected.reason != removal.reason {
            return Err(io::Error::other("changed confirmation"));
        }
        #[cfg(feature = "highlight-trial")]
        self.changing(&expected.name);
        self.library.discard(
            expected,
            #[cfg(feature = "installed-extensions")]
            retire,
        )
    }

    fn take(&mut self, proposal: &Proposal) -> io::Result<(Proposal, Option<Review>)> {
        let Some(Pending::Package(expected, review)) = self.pending.take_if(|pending| {
            matches!(pending, Pending::Package(p, _) if Arc::ptr_eq(&p.selection, &proposal.selection))
        }) else {
            return Err(io::Error::other("expired review"));
        };
        if expected.current != proposal.current || expected.incoming != proposal.incoming {
            return Err(io::Error::other("changed confirmation"));
        }
        if expected.posted_by != proposal.posted_by {
            return Err(io::Error::other("changed confirmation"));
        }
        #[cfg(feature = "installed-extensions")]
        if expected.incoming.is_some()
            && expected.record
                != expected
                    .current
                    .as_ref()
                    .and_then(|c| self.library.record_id(&c.name))
        {
            return Err(io::Error::other("permissions changed"));
        }
        // An expired saved post no longer authorizes confirmation. Keep
        // the publication checks too: teardown and verification can race
        // another change to the source.
        if let Some(incoming) = &review {
            incoming.current()?;
        }
        // Stop before touching the slot, even if the check fails or the
        // person is reinstalling the very same bytes.
        #[cfg(feature = "highlight-trial")]
        if let Some(slot) = expected.incoming.as_ref().or(expected.current.as_ref()) {
            self.changing(&slot.name);
        }
        Ok((*expected, review))
    }

    #[cfg(not(feature = "installed-extensions"))]
    pub(crate) fn apply(
        &mut self,
        proposal: &Proposal,
        #[cfg(feature = "highlight-trial")] check: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let (expected, review) = self.take(proposal)?;
        match (review, expected.incoming, expected.current) {
            #[cfg(feature = "highlight-trial")]
            (Some(new), Some(details), old) => {
                self.library
                    .publish(new, details.pin, old.map(|p| p.pin), check)
            }
            #[cfg(not(feature = "highlight-trial"))]
            (Some(_), Some(_), _) => Err(io::Error::other(
                "Installation is disabled until a verified, isolated worker is available.",
            )),
            (None, None, Some(old)) => self.library.remove(&old.name, old.pin),
            _ => Err(io::Error::other("incomplete review")),
        }
    }
}

#[cfg(test)]
#[cfg(feature = "highlight-trial")]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::fs;

    fn inspect(dialog: &mut Dialog, file: &Path) -> io::Result<Proposal> {
        let selection = dialog.begin();
        dialog.inspected(selection, Review::read(file)?, || Ok(None))
    }

    #[hegel::test(test_cases = 32)]
    fn only_the_last_unconsumed_review_can_change_the_slot(tc: TestCase) {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("incoming");
        let bytes = super::super::tests::fixture();
        fs::write(&file, &bytes).unwrap();
        let dir = root.path().join("local");
        let slot = dir.join("filter-friends.lalia");
        let controls = Controls::new(dir.clone());
        assert!(!dir.exists(), "opened library at startup");
        let mut dialog = Dialog::open(&controls.dir).unwrap();
        let old = dialog.begin();
        let current = dialog.begin();
        let read = || Review::read(&file).unwrap();
        assert!(
            dialog.inspected(old, read(), || Ok(None)).is_err(),
            "late file read"
        );
        let poster = PostedBy {
            author: "Reader".into(),
            author_device_hex: "01".repeat(32),
        };
        assert!(
            dialog
                .inspected(current, read(), || Err(io::Error::other("revoked")))
                .is_err(),
            "review after revocation"
        );
        let current = dialog.begin();
        let mut changed = dialog
            .inspected(current, read(), || Ok(Some(poster)))
            .unwrap();
        changed.posted_by = None;
        assert!(
            dialog.apply(&changed, |_| Ok(())).is_err(),
            "changed sender"
        );
        assert!(!slot.exists());
        // Model an action by its position, even for identical bytes. Keep
        // all the old buttons so a late confirmation can target any one.
        let mut buttons = Vec::new();
        let mut pending = None;
        let mut present = false;
        let actions = tc.draw(gs::vecs(gs::integers::<u8>().max_value(8)).max_size(20));
        // Always try identical choices, replay after a failed check,
        // a modified confirmation and replacement by a missing file.
        for action in [0, 0, 4, 5, 0, 6, 5, 0, 7, 8].into_iter().chain(actions) {
            match action {
                0 | 1 => {
                    let proposal = inspect(&mut dialog, &file).unwrap();
                    assert_eq!(proposal.current.is_some(), present);
                    pending = Some((buttons.len(), true));
                    buttons.push(proposal);
                }
                2 => {
                    let removal = dialog.removal("friends");
                    assert_eq!(removal.is_ok(), present);
                    pending = present.then_some((buttons.len(), false));
                    if let Ok(proposal) = removal {
                        buttons.push(proposal);
                    }
                }
                3 => {
                    drop(dialog);
                    dialog = Dialog::open(&dir).unwrap();
                    pending = None;
                }
                8 => {
                    // Try the old button before another selection replaces it.
                    let previous = inspect(&mut dialog, &file).unwrap();
                    assert!(inspect(&mut dialog, &root.path().join("missing")).is_err());
                    let result = dialog.apply(&previous, |_| Ok(()));
                    assert!(result.is_err(), "failed selection left a live button");
                    pending = None;
                }
                _ => {
                    let index = if action == 4 {
                        tc.draw(gs::integers::<usize>().max_value(buttons.len() - 1))
                    } else {
                        buttons.len() - 1
                    };
                    let mut proposal = buttons[index].clone();
                    if action == 7 {
                        let details = proposal
                            .incoming
                            .as_mut()
                            .or(proposal.current.as_mut())
                            .unwrap();
                        details.pin[0] ^= 1;
                    }
                    let result = dialog.apply(&proposal, |_| {
                        if action == 6 {
                            Err(io::Error::other("failed check"))
                        } else {
                            Ok(())
                        }
                    });
                    let current = pending.take_if(|(i, _)| *i == index);
                    let accepted = current
                        .is_some_and(|(_, install)| action != 7 && (!install || action != 6));
                    assert_eq!(result.is_ok(), accepted, "review {index}, action {action}");
                    if accepted {
                        present = current.unwrap().1;
                    }
                }
            }
            assert_eq!(slot.try_exists().unwrap(), present);
            if present {
                assert_eq!(fs::read(&slot).unwrap(), bytes);
            }
        }
    }
}
