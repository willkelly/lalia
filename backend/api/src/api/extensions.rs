//! Local founders and pinned trial devices. The passive host can inspect a saved card
//! and remove a copy. The installed host can also check the supplied example.
use super::packages::Review;
#[cfg(feature = "installed-extensions")]
use super::packages::dialog::ChangeError;
use super::packages::dialog::Dialog;
#[cfg(feature = "highlight-trial")]
use super::packages::dialog::{Approval, Authority};
pub use super::packages::dialog::{Details, PostedBy, Proposal};
pub use super::packages::recovery::{Damage, DamagedRemoval, Slot, Status};
use super::{FileDto, FileRefDto, FileStateDto, RowStatusDto, SessionRuntime, files, get_session};
use crate::view::item_row;
#[cfg(feature = "highlight-trial")]
use lalia_node::AudienceId;
use lalia_node::{ChatFeature, ChatStatus, FeatureLabel, FileKey, WindowPart};
use std::io;
use std::path::Path;
#[cfg(feature = "highlight-trial")]
use std::path::PathBuf;
#[cfg(feature = "highlight-trial")]
use std::sync::Arc;

#[cfg(any(
    feature = "installed-extensions",
    all(test, feature = "highlight-trial")
))]
pub(in crate::api) mod drawing;
#[cfg(feature = "installed-extensions")]
mod session;
#[cfg(feature = "installed-extensions")]
pub(super) mod window;
#[cfg(feature = "installed-extensions")]
pub use session::{Permission, Phase, Reason, Rights, RunStatus};
#[cfg(feature = "installed-extensions")]
pub(super) use session::{observe, resume_on_show};

/// Only one panel may hold this session's library. Dropping it discards
/// the pending review. Keeping it cannot keep a stopped session alive.
pub struct Panel {
    session: u64,
    // A window owns its dialog across calls. A temporary handle to
    // that dialog must never release it, or access the next one.
    #[cfg(feature = "installed-extensions")]
    window: Option<u64>,
    #[cfg(feature = "highlight-trial")]
    worker: PathBuf,
}

fn live(rt: &SessionRuntime) -> io::Result<()> {
    if *rt.closed_tx.borrow() || rt.node.ended().is_some() {
        return Err(io::Error::other("session ended"));
    }
    Ok(())
}

#[cfg(feature = "highlight-trial")]
fn access(rt: &SessionRuntime, chat: AudienceId) -> io::Result<Authority> {
    live(rt)?;
    if !(chat.is_channel_id() || chat.is_direct_dm_id() || chat.is_group_dm_id()) {
        return Err(io::Error::other("expected a chat"));
    }
    let watch = rt.node.watch_access().map_err(io::Error::other)?;
    let window = rt
        .node
        .window_with_names::<ChatFeature>(chat, None, WindowPart::Newest, 1)
        .map_err(|_| io::Error::other("cannot read chat"))?;
    let roster = window
        .directory
        .roster()
        .body_hash()
        .ok_or_else(|| io::Error::other("no roster"))?;
    if !matches!(window.page.status, ChatStatus::Ready { .. })
        || !watch.current()
        || rt.extensions.as_ref().unwrap().recovering()
    {
        return Err(io::Error::other("chat unavailable"));
    }
    live(rt)?;
    Ok(Authority {
        roster,
        current: Arc::new(move || watch.current()),
    })
}

impl Panel {
    #[cfg(not(feature = "highlight-trial"))]
    pub fn open(session: u64) -> io::Result<Self> {
        Self::acquire(
            session,
            #[cfg(feature = "installed-extensions")]
            None,
        )?;
        Ok(Self {
            session,
            #[cfg(feature = "installed-extensions")]
            window: None,
        })
    }

    /// As for the CLI, the trial operator supplies the trusted worker.
    #[cfg(feature = "highlight-trial")]
    pub fn open(session: u64, worker: &Path) -> io::Result<Self> {
        if !worker.is_absolute() {
            return Err(io::Error::other("expected an absolute worker path"));
        }
        Self::acquire(session)?;
        Ok(Self {
            session,
            worker: worker.to_owned(),
        })
    }

    fn acquire(
        session: u64,
        #[cfg(feature = "installed-extensions")] window: Option<u64>,
    ) -> io::Result<()> {
        let rt = get_session(session).map_err(io::Error::other)?;
        let controls = rt
            .extensions
            .as_ref()
            .ok_or_else(|| io::Error::other("extensions unavailable"))?;
        let mut dialog = controls.dialog.lock().unwrap();
        live(&rt)?;
        if dialog.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        #[cfg(not(feature = "installed-extensions"))]
        {
            *dialog = Some(Dialog::open(&controls.dir)?);
        }
        #[cfg(feature = "installed-extensions")]
        {
            let mut opened = controls.runner.open(&controls.dir)?;
            opened.window = window;
            *dialog = Some(opened);
        }
        Ok(())
    }

    fn with<T>(
        &self,
        f: impl FnOnce(&mut Dialog, &SessionRuntime) -> io::Result<T>,
    ) -> io::Result<T> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        let controls = rt
            .extensions
            .as_ref()
            .ok_or_else(|| io::Error::other("extensions unavailable"))?;
        let mut dialog = controls.dialog.lock().unwrap();
        live(&rt)?;
        let dialog = dialog
            .as_mut()
            .ok_or_else(|| io::Error::other("panel closed"))?;
        #[cfg(feature = "installed-extensions")]
        if dialog.window != self.window {
            return Err(io::Error::other("panel changed"));
        }
        f(dialog, &rt)
    }

    #[cfg(feature = "highlight-trial")]
    pub fn inspect(&self, file: &Path) -> io::Result<Proposal> {
        let selection = self.with(|dialog, _| Ok(dialog.begin()))?;
        let review = Review::read(file)?;
        self.with(|dialog, rt| dialog.inspected(selection, review, || live(rt).map(|()| None)))
    }

    /// `index` is the position in the session's latest frame file list.
    /// Require the exact displayed card and its post revision. Any committed
    /// file row or authority change expires the review. Never fetch.
    pub fn inspect_saved(
        &self,
        index: usize,
        file: &FileDto,
        changed: i64,
    ) -> io::Result<Proposal> {
        self.read_saved(index, file, changed, Review::read)
    }

    pub(super) fn read_saved(
        &self,
        index: usize,
        file: &FileDto,
        changed: i64,
        read: impl FnOnce(&Path) -> io::Result<Review>,
    ) -> io::Result<Proposal> {
        let selection = self.with(|dialog, _| Ok(dialog.begin()))?;
        let rt = get_session(self.session).map_err(io::Error::other)?;
        let stale = || io::Error::other("something changed; inspect again");
        {
            let reader = rt.reader.lock().unwrap();
            let saved = reader.files.get(index).ok_or_else(stale)?;
            if saved != file || saved.state != FileStateDto::Saved {
                return Err(stale());
            }
        }
        let state = rt.node.watch_state();
        drop(rt);
        let (rt, key) =
            files::file_key(self.session, file.key.clone()).map_err(io::Error::other)?;
        let saved = rt
            .node
            .saved_copy(&key)
            .map_err(io::Error::other)?
            .ok_or_else(stale)?;
        if !saved.path.is_absolute()
            || saved.path.to_str().ok_or_else(stale)?
                != file.saved_path.as_deref().ok_or_else(stale)?
            || FileRefDto::of(&saved.file) != file.file
        {
            return Err(stale());
        }
        let poster = attachment(&rt, &key, file, changed)?;
        let closed = rt.closed_tx.subscribe();
        drop(rt);
        let current = move |saved: &lalia_node::sync::files::SavedCopy| {
            saved.current() && !state.has_changed().unwrap_or(true) && !*closed.borrow()
        };
        if !current(&saved) {
            return Err(stale());
        }
        let review = read(&saved.path)?;
        if !review.matches_file(saved.file.size, saved.file.hash.as_bytes()) {
            return Err(io::Error::other("saved bytes differ from post"));
        }
        let review = review.with_post(move || current(&saved));
        self.with(|dialog, rt| {
            dialog.inspected(selection, review, || {
                live(rt)?;
                Ok(Some(poster))
            })
        })
    }

    pub fn removal(&self, name: &str) -> io::Result<Proposal> {
        self.with(|dialog, _| dialog.removal(name))
    }

    pub fn status(&self) -> io::Result<Status> {
        self.with(|dialog, _| dialog.status())
    }
}

#[cfg(feature = "highlight-trial")]
impl Panel {
    /// Request shown text and local marks for one ordered set. Replaces any prior approval.
    pub fn permission(&self, chat: AudienceId, names: &[&str]) -> io::Result<Approval> {
        self.with(|dialog, rt| {
            if names.len() > super::highlight::MAX_FILTERS {
                dialog.revoke();
                return Err(io::Error::other("too many filters"));
            }
            dialog.permission(chat, names, || access(rt, chat))
        })
    }

    /// Remember the confirmed copies for this dialog only. No worker starts.
    pub fn approve(&self, request: &Approval) -> io::Result<()> {
        self.with(|dialog, rt| dialog.approve(request, |chat| access(rt, chat)))
    }

    pub fn approved(&self) -> io::Result<Option<Approval>> {
        self.with(|dialog, rt| dialog.approved(|chat| access(rt, chat)))
    }

    /// Try the approved set on disposable data. No marks reach the app.
    /// Stop and library changes can interrupt prewarming.
    pub fn enable(&self, button: &Approval) -> io::Result<()> {
        self.enable_with_budget(button, super::highlight::BUDGET, || {})
    }

    pub(super) fn enable_with_budget(
        &self,
        button: &Approval,
        budget: std::time::Duration,
        ready: impl FnOnce(),
    ) -> io::Result<()> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        // Subscribe before checking the original approval, so authority
        // changes cannot fall between validation and worker startup.
        let watch = rt.node.watch_access().map_err(io::Error::other)?;
        let run = super::highlight::Run::new(Some(watch));
        let session = Arc::downgrade(&rt);
        let active = run.clone();
        let copies = self.with(|dialog, rt| {
            dialog.enable(
                button,
                |chat| access(rt, chat),
                move |slot| {
                    let Some(rt) = session.upgrade() else {
                        return false;
                    };
                    if let Some(index) = slot {
                        return active.stop_one(&rt, index);
                    }
                    active.stop(&rt);
                    false
                },
            )
        })?;
        let started = super::highlight::start_installed(
            self.session,
            &self.worker,
            button.chat,
            &copies,
            run,
            budget,
            ready,
        );
        if started.is_err() {
            // A concurrent revoke may have replaced the whole dialog.
            self.with(|d, _| {
                d.failed(button);
                Ok(())
            })?;
        }
        started.map_err(io::Error::other)
    }
}

impl Panel {
    pub fn revoke(&self) -> io::Result<()> {
        #[cfg(feature = "installed-extensions")]
        return self
            .changing(|dialog, rt, retire| {
                dialog.revoke();
                let (runs, _) = rt.extensions.as_ref().unwrap().runner.snapshot();
                let mut result = Ok(());
                for run in runs {
                    let name = &run.copy.name;
                    result = result.and(retire(Some(name), &|| dialog.library.forget(name)));
                }
                result = result.and(retire(None, &|| dialog.library.revoke_all()));
                Ok(result.map_err(ChangeError::Uncertain))
            })
            .map_err(ChangeError::into_io);
        #[cfg(not(feature = "installed-extensions"))]
        self.with(|dialog, _| {
            dialog.revoke();
            Ok(())
        })
    }

    pub fn damaged_removal(&self, name: &str) -> io::Result<DamagedRemoval> {
        self.with(|dialog, _| dialog.damaged_removal(name))
    }

    pub fn confirm_damaged(&self, removal: &DamagedRemoval) -> io::Result<()> {
        #[cfg(all(windows, feature = "installed-extensions"))]
        let home = self.home()?;
        #[cfg(all(windows, feature = "installed-extensions"))]
        let change = home.change()?;
        #[cfg(feature = "installed-extensions")]
        return self
            .changing(|dialog, _, retire| {
                let library = dialog.library.clone();
                let result = dialog
                    .confirm_damaged(removal, |name| retire(Some(name), &|| library.forget(name)));
                #[cfg(windows)]
                if result.is_ok() {
                    change.removed(&library);
                }
                Ok(result.map_err(Into::into))
            })
            .map_err(ChangeError::into_io);
        #[cfg(not(feature = "installed-extensions"))]
        self.with(|dialog, _| dialog.confirm_damaged(removal))
    }

    #[cfg(feature = "highlight-trial")]
    pub fn confirm(&self, proposal: &Proposal) -> io::Result<()> {
        self.with(|dialog, rt| {
            dialog.apply(proposal, |component| {
                super::packages::check(&self.worker, component)?;
                live(rt)
            })
        })
    }

    #[cfg(feature = "installed-extensions")]
    pub fn confirm(&self, proposal: &Proposal) -> io::Result<()> {
        self.check_and_apply(|_| Ok(proposal.clone()))
            .map(|_| ())
            .map_err(ChangeError::into_io)
    }

    #[cfg(feature = "installed-extensions")]
    fn check_and_apply(
        &self,
        select: impl FnOnce(&Dialog) -> io::Result<Proposal>,
    ) -> Result<Option<Details>, ChangeError> {
        self.apply_with(select, None).map(|(copy, _)| copy)
    }

    #[cfg(all(windows, feature = "installed-extensions"))]
    fn home(&self) -> io::Result<std::sync::Arc<super::packages::worker_profile::Home>> {
        self.with(|_, rt| Ok(rt.extensions.as_ref().unwrap().home.clone()))
    }

    #[cfg(feature = "installed-extensions")]
    fn apply_with(
        &self,
        select: impl FnOnce(&Dialog) -> io::Result<Proposal>,
        choices: Option<super::extension_window::ExtensionChoicesDto>,
    ) -> Result<(Option<Details>, Option<Permission>), ChangeError> {
        #[cfg(windows)]
        let home = self.home()?;
        #[cfg(windows)]
        let change = home.change()?;
        let available = |rt: &SessionRuntime| {
            live(rt)?;
            if rt.extensions.as_ref().unwrap().recovering() {
                return Err(io::Error::other("recovery in progress"));
            }
            Ok(())
        };
        let (copy, check, grant) = self.changing(|dialog, rt, retire| {
            let proposal = select(dialog)?;
            if choices.is_some() && proposal.incoming.is_none() {
                return Err(io::Error::other("expected an installation"));
            }
            let library = dialog.library.clone();
            let mut grant = None;
            let check = dialog.confirm(&proposal, || {
                available(rt)?;
                if let Some(incoming) = &proposal.incoming {
                    if !incoming.pinned() {
                        return Err(io::Error::other("only the supplied example can run").into());
                    }
                    if !proposal.offered() {
                        return Err(io::Error::other("different installation or publisher").into());
                    }
                }
                if let Some(choices) = &choices {
                    grant = Some(choices.validate(rt, proposal.incoming.as_ref())?);
                }
                if let Some(slot) = proposal.incoming.as_ref().or(proposal.current.as_ref()) {
                    retire(Some(&slot.name), &|| {
                        if proposal.incoming.is_none()
                            || proposal
                                .current
                                .as_ref()
                                .is_some_and(|old| !library.matches(old))
                        {
                            library.forget(&slot.name)?;
                        }
                        Ok(())
                    })
                    .map_err(ChangeError::Uncertain)?;
                }
                Ok(())
            });
            #[cfg(windows)]
            if matches!(&check, Ok(None)) {
                change.removed(&library);
            }
            Ok(check.map(|check| (proposal.incoming, check, grant)))
        })?;
        let permission = if let Some(check) = check {
            let expected = copy
                .as_ref()
                .ok_or_else(|| ChangeError::Check(io::Error::other("missing copy")))?;
            let checked = check
                .run(
                    #[cfg(windows)]
                    || change.install(),
                )
                .map_err(ChangeError::after_stop)?;
            self.with(|dialog, rt| {
                let publish = dialog
                    .publish(checked, || {
                        if grant.as_ref().is_some_and(|(_, access)| !access.current()) {
                            return Err(io::Error::other("access changed during installation"));
                        }
                        available(rt)
                    })
                    .map_err(ChangeError::after_stop);
                Ok(publish.and_then(|()| {
                    match grant {
                        Some(grant) => self.save(dialog, rt, grant, expected).map(Some),
                        None => dialog.library.forget(&expected.name).map(|()| None),
                    }
                    .map_err(ChangeError::Uncertain)
                }))
            })
            .map_err(ChangeError::Check)??
        } else {
            None
        };
        Ok((copy, permission))
    }

    #[cfg(not(any(feature = "highlight-trial", feature = "installed-extensions")))]
    pub fn confirm(&self, proposal: &Proposal) -> io::Result<()> {
        self.with(|dialog, _| dialog.apply(proposal))
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        #[cfg(feature = "installed-extensions")]
        if self.window.is_some() {
            return;
        }
        if let Ok(rt) = get_session(self.session) {
            rt.extensions.as_ref().unwrap().close();
        }
    }
}

fn attachment(
    rt: &SessionRuntime,
    key: &FileKey,
    card: &FileDto,
    changed: i64,
) -> io::Result<PostedBy> {
    let stale = || io::Error::other("attachment unavailable or changed");
    live(rt)?;
    if key.feature != FeatureLabel::Chat || key.item.is_empty() {
        return Err(stale());
    }
    // Save::Done can outlive access. Require a current, readable row.
    let mut window = rt
        .node
        .window_with_names::<ChatFeature>(key.chat, Some(&key.item), WindowPart::Newest, 1)
        .map_err(|_| stale())?;
    if !matches!(window.page.status, ChatStatus::Ready { .. }) {
        return Err(stale());
    }
    let row = item_row::<ChatFeature>(
        window.page.rows.pop().ok_or_else(stale)?,
        window.page.places.last().ok_or_else(stale)?,
        &window,
        rt.network_id,
        rt.member_id,
        false,
    );
    let chat = row.body.chat.ok_or_else(stale)?;
    let part = usize::try_from(key.part).map_err(|_| stale())?;
    if row.status != RowStatusDto::Shown
        || row.id != card.key.item
        || row.changed != changed
        || chat.files.get(part) != Some(&card.file)
    {
        return Err(stale());
    }
    live(rt)?;
    Ok(PostedBy {
        author: row.author,
        author_device_hex: row.author_device_hex,
    })
}

#[cfg(test)]
#[cfg(feature = "highlight-trial")]
mod tests {
    use super::*;
    use crate::api::{close_session, create_profile, packages::Library, stop_session};
    use std::fs;

    #[test]
    fn reviews_belong_to_one_local_session_and_dialog() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let open =
            || create_profile(profile.to_str().unwrap().into(), "Reader".into(), true).unwrap();
        let dir = profile.join("extensions");
        let file = root.path().join("incoming.lalia");
        let bytes = [
            include_bytes!("../../../release/vectors/friends.txt").as_slice(),
            include_bytes!("../../../../experiments/highlights/friends.wat"),
        ]
        .concat();
        fs::write(&file, &bytes).unwrap();
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let session = open();
        let id = session.session_id;
        let chat = AudienceId::from_bytes(
            super::super::parse_hex32("chat", &session.default_chat_id_hex).unwrap(),
        );
        assert!(Panel::open(id, Path::new("worker")).is_err());
        assert!(!dir.exists());
        let panel = Panel::open(id, &worker).unwrap();
        assert!(Panel::open(id, &worker).is_err());
        let stale = panel.inspect(&file).unwrap();
        drop(panel);
        let panel = Panel::open(id, &worker).unwrap();
        let first = panel.inspect(&file).unwrap();
        assert!(first.current.is_none());
        assert!(panel.confirm(&stale).is_err());
        fs::remove_file(&file).unwrap();
        panel.confirm(&first).unwrap();
        assert!(panel.confirm(&first).is_err());
        let slot = dir.join("filter-friends.lalia");
        assert_eq!(fs::read(&slot).unwrap(), bytes);
        assert!(panel.approved().unwrap().is_none());
        assert!(panel.permission(chat, &[]).is_err());
        assert!(panel.permission(chat, &["friends"; 2]).is_err());
        assert!(panel.permission(chat, &["friends"; 5]).is_err());
        drop(panel);
        let broken = Panel::open(id, &root.path().join("missing-worker")).unwrap();
        let button = broken.permission(chat, &["friends"]).unwrap();
        broken.approve(&button).unwrap();
        assert!(broken.enable(&button).is_err());
        assert!(broken.approved().unwrap().is_none());
        assert!(
            get_session(id)
                .unwrap()
                .reader
                .lock()
                .unwrap()
                .highlight
                .is_none()
        );
        drop(broken);
        let panel = Panel::open(id, &worker).unwrap();
        assert!(
            panel
                .permission(AudienceId::from_bytes([0; 32]), &["friends"])
                .is_err()
        );
        let allow = || panel.permission(chat, &["friends"]).unwrap();
        let request = allow();
        assert!(panel.approved().unwrap().is_none());
        panel.approve(&request).unwrap();
        assert_eq!(panel.approved().unwrap().unwrap().copies, request.copies);
        assert!(panel.approve(&request).is_err());
        let rt = get_session(id).unwrap();
        assert!(rt.reader.lock().unwrap().highlight.is_none());
        panel.enable(&request).unwrap();
        assert!(panel.enable(&request).is_err());
        assert!(rt.reader.lock().unwrap().highlight.is_some());
        let recovering = rt.extensions.as_ref().unwrap().recovery();
        assert!(rt.reader.lock().unwrap().highlight.is_none());
        assert!(panel.permission(chat, &["friends"]).is_err());
        drop(recovering);
        assert!(panel.approved().unwrap().is_none());
        drop(rt);
        let next = allow();
        panel.approve(&next).unwrap();
        assert!(panel.enable(&request).is_err());
        panel.enable(&next).unwrap();
        panel.revoke().unwrap();
        assert!(super::super::highlight::finish(id).is_err());
        assert!(panel.approved().unwrap().is_none());
        panel.approve(&allow()).unwrap();
        let old = panel.removal("friends").unwrap();
        assert_eq!(old.current, first.incoming);
        stop_session(id).unwrap();
        assert!(panel.confirm(&old).is_err());
        drop(Library::open(&dir).unwrap());
        close_session(id).unwrap();

        // Neither a locked library nor an old panel can block restart.
        let lock = Library::open(&dir).unwrap();
        let id = open().session_id;
        assert!(Panel::open(id, &worker).is_err());
        drop(lock);
        let next = Panel::open(id, &worker).unwrap();
        assert!(next.approved().unwrap().is_none());
        let removal = next.removal("friends").unwrap();
        assert!(next.confirm(&old).is_err());
        drop(panel);
        next.confirm(&removal).unwrap();
        assert!(!slot.exists());
        fs::write(&file, &bytes).unwrap();
        let pending = next.inspect(&file).unwrap();
        close_session(id).unwrap();
        assert!(next.inspect(&file).is_err());
        assert!(next.confirm(&pending).is_err());
        drop(Library::open(&dir).unwrap());
    }
}
