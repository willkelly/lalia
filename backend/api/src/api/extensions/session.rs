//! One checked path from saved choices to a live grant.
use super::super::extension_window::{
    ExtensionChoicesDto, ExtensionPhaseDto, ExtensionSettingsDto,
};
use super::super::packages::dialog::runner::{Message, Runner};
pub use super::super::packages::dialog::runner::{Phase, Reason, Rights, Status as RunStatus};
use super::super::packages::permissions::{Choices, Saved};
use super::super::{FeatureDto, Reader, StateDto, parse_hex32};
use super::{ChangeError, ChatFeature, ChatStatus, Details, Dialog, Panel, Proposal, RowStatusDto};
use super::{SessionRuntime, WindowPart, get_session, live};
use lalia_node::{
    AudienceId,
    sync::AccessWatch,
    sync::app_writer::{Limits, MB, can_read},
};
use std::collections::BTreeSet;
use std::io;
use std::sync::{Arc, Weak};

/// A button targets the grant it displayed, even if the same bytes have
/// since been reinstalled in the same channel.
pub struct Permission {
    session: u64,
    runner: Weak<Runner>,
}

fn unavailable() -> io::Error {
    io::Error::other("extension unavailable")
}

fn lost(rt: &SessionRuntime, chat: Option<AudienceId>) -> bool {
    rt.node
        .trust()
        .is_ok_and(|t| !can_read(&t, rt.node.device_id(), chat))
}

fn readable(rt: &SessionRuntime, chat: Option<AudienceId>) -> io::Result<AccessWatch> {
    live(rt)?;
    let access = rt.node.watch_access().map_err(io::Error::other)?;
    if rt.extensions.as_ref().unwrap().recovering() {
        return Err(unavailable());
    }
    let Some(chat) = chat else {
        let trust = rt.node.trust().map_err(io::Error::other)?;
        return can_read(&trust, rt.node.device_id(), None)
            .then_some(access)
            .ok_or_else(unavailable);
    };
    if !chat.is_channel_id() {
        return Err(unavailable());
    }
    let window = rt
        .node
        .window_with_names::<ChatFeature>(chat, None, WindowPart::Newest, 1)
        .map_err(|_| unavailable())?;
    if !matches!(window.page.status, ChatStatus::Ready { .. }) {
        return Err(unavailable());
    }
    Ok(access)
}

impl ExtensionChoicesDto {
    fn off(channel: &str, rights: Rights) -> Self {
        Self {
            channel: channel.into(),
            read: rights.read,
            mark: rights.mark,
            pane: rights.pane,
            dated: rights.dated,
            sources: rights.sources,
            space_mb: if rights.sources.is_some() {
                0
            } else {
                u32::try_from(Limits::DEFAULT.bytes / MB).unwrap()
            },
            on: false,
        }
    }

    pub(super) fn validate(
        &self,
        rt: &SessionRuntime,
        copy: Option<&Details>,
    ) -> io::Result<(Saved, AccessWatch)> {
        let copy = copy.ok_or_else(unavailable)?;
        let choices = Choices {
            chat: if self.channel.is_empty() {
                None
            } else {
                Some(AudienceId::from_bytes(
                    parse_hex32("chat", &self.channel).map_err(io::Error::other)?,
                ))
            },
            rights: Rights {
                read: self.read,
                mark: self.mark,
                pane: self.pane,
                dated: self.dated,
                sources: self.sources,
            },
            space_bytes: u64::from(self.space_mb) * MB,
            on: self.on,
        };
        let saved = Saved::new(rt.network_id, rt.node.device_id(), copy, choices)?;
        Ok((saved, readable(rt, choices.chat)?))
    }
}

impl From<Choices> for ExtensionChoicesDto {
    fn from(c: Choices) -> Self {
        Self {
            space_mb: u32::try_from(c.space_bytes / MB).unwrap(),
            on: c.on,
            ..Self::off(
                &c.chat
                    .map(|id| hex::encode(id.as_bytes()))
                    .unwrap_or_default(),
                c.rights,
            )
        }
    }
}

fn activate(
    dialog: &Dialog,
    rt: &SessionRuntime,
    copy: Details,
    saved: Saved,
    access: AccessWatch,
    resume: bool,
) -> io::Result<Arc<Runner>> {
    let controls = rt.extensions.as_ref().unwrap();
    let chat = saved.choices.chat;
    let on = saved.choices.on;
    if dialog
        .library
        .saved(rt.network_id, rt.node.device_id(), &copy)
        .as_ref()
        != Some(&saved)
    {
        return Err(unavailable());
    }
    let show = rt.show_tx.clone();
    let current = rt.show_tx.clone();
    let closed = rt.closed_tx.clone();
    let run = controls.runner.grant(
        dialog,
        (copy, saved),
        access,
        &rt.node,
        move || show.send_modify(|spec| spec.extension_revision += 1),
        move |number| {
            let spec = current.borrow();
            spec.number == number
                && chat.is_some_and(|id| spec.looking_at.contains(&id))
                && !*closed.borrow()
        },
    )?;
    if on && resume {
        run.launch(false, None)?;
    }
    Ok(run)
}

struct Dormant {
    copy: Details,
    saved: Saved,
    watch: Option<tokio::sync::watch::Receiver<()>>,
    attempted: Option<(u64, u64)>,
}

fn ready(rt: &SessionRuntime, choices: Choices) -> Option<(u64, u64)> {
    if rt.extensions.as_ref().unwrap().recovering() {
        return None;
    }
    let access = rt.node.watch_access().ok()?;
    match choices.chat {
        Some(chat) => access.extension_ready(chat, choices.rights.writes()).ok()?,
        None => access.current().then_some((0, 0)),
    }
}

fn wake(rt: &SessionRuntime) {
    rt.show_tx.send_modify(|s| s.extension_revision += 1);
}

// Watch access even while dormant. A wake for an unrelated state change
// must not reopen the package while the same prerequisites are missing.
pub(in crate::api) fn resume_on_show(rt: &Arc<SessionRuntime>) {
    let mut show = rt.show_tx.subscribe();
    let mut closed = rt.closed_tx.subscribe();
    let mut state = rt.node.watch_state();
    let weak = Arc::downgrade(rt);
    super::super::runtime().spawn(async move {
        let mut waiting: Option<Dormant> = None;
        loop {
            let Some(rt) = weak.upgrade() else { return };
            state.borrow_and_update();
            let read = tokio::task::spawn_blocking(move || {
                let controls = rt.extensions.as_ref()?;
                let panel = controls.dialog.lock().unwrap();
                if controls.runner.current().is_some() || live(&rt).is_err() {
                    return None;
                }
                let temporary = std::cell::OnceCell::new();
                let open = || {
                    if !controls.dir.is_dir() {
                        return None;
                    }
                    panel.as_ref().or_else(|| {
                        temporary.get_or_init(|| Dialog::open(&controls.dir).ok()).as_ref()
                    })
                };
                let (mut target, dialog) = match waiting {
                    Some(target) => {
                        if target.saved.choices.on && controls.runner.waiting().is_none() {
                            return None;
                        }
                        (target, None)
                    }
                    None => {
                        let dialog = open()?;
                        let copy = dialog.installed_copy().ok()??;
                        if !copy.pinned() {
                            return None;
                        }
                        let saved = dialog.library.saved(rt.network_id, rt.node.device_id(), &copy)?;
                        (Dormant { copy, saved, watch: None, attempted: None }, Some(dialog))
                    }
                };
                let Dormant { copy, saved, watch, attempted } = &mut target;
                let chat = saved.choices.chat;
                let pane = copy.pane.clone();
                let on = saved.choices.on;
                let visible = {
                    let spec = rt.show_tx.borrow();
                    chat.is_some_and(|id| spec.looking_at.contains(&id))
                        || pane.is_some() && spec.extension_pane == pane
                };
                if watch.is_none() {
                    *watch = rt.node.watch_access().and_then(|a| a.extension_read(chat)).ok();
                }
                let reason = if visible { ExtensionPhaseDto::WaitingHistory } else { ExtensionPhaseDto::WaitingOpen };
                let generation = (on && visible).then(|| ready(&rt, saved.choices)).flatten();
                let retry = generation.is_some() && generation != *attempted;
                if generation.is_none() {
                    *attempted = None;
                }
                // Acquire the next observation before checking the old one.
                // A loss and restoration between the two cannot renew consent.
                let access = retry.then(|| readable(&rt, chat).ok()).flatten();
                if watch.as_ref().is_some_and(|w| w.has_changed().is_err())
                    || lost(&rt, chat)
                {
                    if controls.runner.clear_waiting() {
                        wake(&rt);
                    }
                    let dialog = dialog.or_else(open)?;
                    if saved.reason != Some(Reason::AccessLost)
                        && saved.switch(&dialog.library, copy, false, Some(Reason::AccessLost)).is_err()
                    {
                        eprintln!("Lalia: could not save lost extension access");
                    }
                    return None;
                }
                if on {
                    if watch.is_some() && let Some(access) = access
                    {
                        *attempted = generation;
                        let dialog = dialog.or_else(open)?;
                        if dialog.verified(copy).is_err()
                            || dialog.library.saved(rt.network_id, rt.node.device_id(), copy).as_ref() != Some(saved)
                        {
                            controls.runner.clear_waiting();
                            wake(&rt);
                            return None;
                        }
                        if activate(dialog, &rt, copy.clone(), saved.clone(), access, true).is_ok()
                            || controls.runner.current().is_some()
                        {
                            return None;
                        }
                    }
                    if controls.runner.wait_for(copy, saved.choices, reason).ok()? {
                        wake(&rt);
                    }
                }
                Some((chat, pane, on, visible, target))
            });
            let Ok(Some((chat, pane, on, visible, mut target))) = read.await else { return };
            // An unready snapshot is not a refusal. Wait for a recovery
            // wake, keeping a coalesced access loss ahead of activation.
            tokio::select! {
                _ = closed.changed() => return,
                _ = async { target.watch.as_mut().unwrap().changed().await }, if target.watch.is_some() => {},
                changed = state.changed(), if target.watch.is_none() || on && visible => if changed.is_err() { return },
                shown = show.wait_for(|s| {
                    let exposed = chat.is_some_and(|id| s.looking_at.contains(&id)) || pane.is_some() && s.extension_pane == pane;
                    exposed != visible
                }), if on => if shown.is_err() { return },
            }
            waiting = Some(target);
        }
    });
}

impl Panel {
    /// A matching decision cancels admission under the dialog lock, after
    /// checking the button and its saved source. Reap outside that lock,
    /// including when the subsequent slot check or filesystem change failed.
    pub(super) fn changing<T>(
        &self,
        change: impl FnOnce(
            &mut Dialog,
            &SessionRuntime,
            &mut dyn FnMut(Option<&str>, &dyn Fn() -> io::Result<()>) -> io::Result<()>,
        ) -> io::Result<Result<T, ChangeError>>,
    ) -> Result<T, ChangeError> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        let owner = &rt.extensions.as_ref().ok_or_else(unavailable)?.runner;
        let mut retired = None;
        let result = self.with(|dialog, rt| {
            change(dialog, rt, &mut |name, save| {
                if let Some(run) = owner.current()
                    && name.is_none_or(|name| name == run.copy.name)
                {
                    let result = run.retire_with(save);
                    retired = Some(run);
                    result
                } else {
                    let result = save();
                    if owner.clear_waiting() {
                        wake(rt);
                    }
                    result
                }
            })
        });
        if let Some(run) = retired {
            owner.retire(&run).map_err(ChangeError::Uncertain)?;
        }
        result?
    }

    pub(super) fn saved(&self, copy: &Details) -> Option<Saved> {
        self.with(|dialog, rt| {
            dialog.verified(copy)?;
            Ok(dialog
                .library
                .saved(rt.network_id, rt.node.device_id(), copy))
        })
        .ok()
        .flatten()
    }

    pub(super) fn save(
        &self,
        dialog: &Dialog,
        rt: &SessionRuntime,
        (saved, access): (Saved, AccessWatch),
        expected: &Details,
    ) -> io::Result<Permission> {
        let copy = dialog.verified(expected)?;
        dialog.library.save(&copy, &saved)?;
        self.start_saved(dialog, rt, copy, saved, access)
    }

    fn start_saved(
        &self,
        dialog: &Dialog,
        rt: &SessionRuntime,
        copy: Details,
        saved: Saved,
        access: AccessWatch,
    ) -> io::Result<Permission> {
        // A newly confirmed On must not look successful after a failed
        // grant (for example, an incomplete count).
        // On restart resume_on_show waits for recovery.
        let run = match activate(dialog, rt, copy.clone(), saved.clone(), access, true) {
            Ok(run) => run,
            Err(error) => {
                if saved.choices.on && rt.extensions.as_ref().unwrap().runner.current().is_none() {
                    let reason = if lost(rt, saved.choices.chat) {
                        Reason::AccessLost
                    } else {
                        Reason::Unavailable
                    };
                    saved.switch(&dialog.library, &copy, false, Some(reason))?;
                }
                return Err(error);
            }
        };
        Ok(Permission {
            session: self.session,
            runner: Arc::downgrade(&run),
        })
    }

    /// One install decision selects the channel and the requested rights.
    /// `confirm` alone installs without permission. Neither turns the copy on.
    pub fn install(
        &self,
        proposal: &Proposal,
        channel: &str,
        rights: Rights,
    ) -> io::Result<Permission> {
        self.install_with(
            |_| Ok(proposal.clone()),
            ExtensionChoicesDto::off(channel, rights),
        )
        .map(|(_, permission)| permission)
        .map_err(ChangeError::into_io)
    }

    pub(super) fn install_with(
        &self,
        select: impl FnOnce(&Dialog) -> io::Result<Proposal>,
        choices: ExtensionChoicesDto,
    ) -> Result<(Details, Permission), ChangeError> {
        let (copy, permission) = self.apply_with(select, Some(choices))?;
        Ok((
            copy.ok_or_else(unavailable)?,
            permission.ok_or_else(unavailable)?,
        ))
    }

    pub fn permission(&self) -> io::Result<Option<Permission>> {
        self.with(|_, rt| {
            Ok(rt
                .extensions
                .as_ref()
                .unwrap()
                .runner
                .current()
                .filter(|run| run.status(|_| ()).is_ok())
                .map(|run| Permission {
                    session: self.session,
                    runner: Arc::downgrade(&run),
                }))
        })
    }

    /// Only the pinned example can expose controls. A new inspection
    /// or closing the panel expires this edit, including during cleanup.
    pub fn settings(&self) -> io::Result<u64> {
        self.review_settings()?
            .and_then(|review| review.decision)
            .ok_or_else(unavailable)
    }

    pub(super) fn review_settings(&self) -> io::Result<Option<ExtensionSettingsDto>> {
        let id = super::window::next().map_err(|_| unavailable())?;
        self.changing(|dialog, rt, retire| {
            let result = dialog.settings(id);
            let saved = match &result {
                Ok(Some((copy, Some(_)))) => {
                    dialog
                        .library
                        .saved(rt.network_id, rt.node.device_id(), copy)
                }
                _ => None,
            };
            // A broken or missing pair cannot leave the previous run live.
            let owner = &rt.extensions.as_ref().unwrap().runner;
            if let Some(run) = owner.current()
                && !run.matches(saved.as_ref())
            {
                retire(None, &|| Ok(()))?;
            } else if let Some(waiting) = owner.waiting()
                && saved.as_ref().map(|s| s.choices.into()) != Some(waiting.choices)
                && owner.clear_waiting()
            {
                wake(rt);
            }
            let space = saved
                .as_ref()
                .filter(|s| s.choices.rights.writes())
                .and_then(|s| {
                    let (copy, _) = result.as_ref().ok()?.as_ref()?;
                    let access = rt.node.watch_access().ok()?;
                    let sums = rt
                        .node
                        .app_space(s.choices.chat?, &copy.package, true)
                        .ok()?;
                    access.current().then_some(sums)
                });
            Ok(Ok(result?.map(|(copy, decision)| ExtensionSettingsDto {
                own_bytes: space.map(|v| v.0),
                total_bytes: space.map(|v| v.1),
                reason: saved.as_ref().and_then(|s| s.reason),
                choices: saved.map(|s| s.choices.into()),
                installed: copy.into(),
                decision,
            })))
        })
        .map_err(ChangeError::into_io)
    }

    pub fn switch(&self, decision: u64, on: bool) -> io::Result<()> {
        self.switch_with(decision, on).map_err(ChangeError::into_io)
    }

    pub(super) fn switch_with(&self, decision: u64, on: bool) -> Result<(), ChangeError> {
        let change = self.with(|dialog, rt| {
            let edit = dialog.edit(decision)?;
            let copy = edit.copy;
            let record = edit.record.ok_or_else(unavailable)?;
            let controls = rt.extensions.as_ref().unwrap();
            if let Some(run) = controls.runner.current() {
                return (run.copy == copy)
                    .then_some(Some((run, record)))
                    .ok_or_else(unavailable);
            }
            let saved = dialog
                .library
                .saved(rt.network_id, rt.node.device_id(), &copy)
                .ok_or_else(unavailable)?;
            if !on {
                saved.switch(&dialog.library, &copy, false, None)?;
                if controls.runner.clear_waiting() {
                    wake(rt);
                }
                return Ok(None);
            }
            let access = readable(rt, saved.choices.chat)?;
            activate(dialog, rt, copy, saved, access, false).map(|run| Some((run, record)))
        })?;
        let Some((run, record)) = change else {
            return Ok(());
        };
        // An edit or replacement can only revoke this grant. Never look
        // up the runner a second time after dropping the panel lock.
        if on {
            run.launch(true, Some(record))
                .map_err(ChangeError::Uncertain)
        } else {
            // Even a failed join has already cleared the marks. A stale
            // decision above is the only refusal that can restore them.
            run.turn_off(Some(record)).map_err(ChangeError::Uncertain)
        }
    }

    pub fn change_rights(
        &self,
        decision: u64,
        channel: &str,
        rights: Rights,
    ) -> io::Result<Permission> {
        self.edit_rights(decision, ExtensionChoicesDto::off(channel, rights))
            .map_err(ChangeError::into_io)
    }

    pub(super) fn edit_rights(
        &self,
        decision: u64,
        choices: ExtensionChoicesDto,
    ) -> Result<Permission, ChangeError> {
        // Only a pane has a space allowance. An enabled marking filter
        // still needs the ordinary save and retirement path.
        if choices.on && (choices.pane || choices.dated.is_some_and(|d| d.save)) {
            return self
                .with(|dialog, rt| {
                    let edit = dialog.edit(decision)?;
                    let (saved, access) = choices.validate(rt, Some(&edit.copy))?;
                    let run = rt
                        .extensions
                        .as_ref()
                        .unwrap()
                        .runner
                        .current()
                        .ok_or_else(unavailable)?;
                    if !access.current() || run.copy != edit.copy {
                        return Err(unavailable());
                    }
                    run.allow_more(edit.record.ok_or_else(unavailable)?, &saved)?;
                    Ok(Permission {
                        session: self.session,
                        runner: Arc::downgrade(&run),
                    })
                })
                .map_err(ChangeError::Check);
        }
        let (selection, copy, saved, access) = self.changing(|dialog, rt, retire| {
            let edit = dialog.edit(decision)?;
            let copy = edit.copy;
            let (saved, access) = choices.validate(rt, Some(&copy))?;
            let result = retire(Some(&copy.name), &|| {
                if !access.current() || dialog.library.record_id(&copy.name) != edit.record {
                    return Err(unavailable());
                }
                dialog.library.save(&copy, &saved)
            });
            Ok(result
                .map(|()| (edit.token, copy, saved, access))
                .map_err(ChangeError::Uncertain))
        })?;
        self.with(|dialog, rt| {
            dialog.edited(&selection)?;
            dialog.verified(&copy)?;
            self.start_saved(dialog, rt, copy, saved, access)
        })
        .map_err(ChangeError::Check)
    }
}

impl Permission {
    fn current(&self) -> io::Result<Arc<Runner>> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        live(&rt)?;
        self.runner.upgrade().ok_or_else(unavailable)
    }

    pub fn turn_on(&self) -> io::Result<()> {
        self.current()?.launch(true, None)
    }

    pub fn turn_off(&self) -> io::Result<()> {
        self.current()?.turn_off(None)
    }

    pub fn status(&self) -> io::Result<RunStatus> {
        self.current()?.status(Message::clone)
    }
}

/// Use the complete checked page, including rows omitted from a delta.
/// Reconcile it even when a dialog or another window has the focus.
pub(in crate::api) fn observe(
    rt: &SessionRuntime,
    reader: &Reader,
    number: u64,
    looking: &BTreeSet<AudienceId>,
    channels: &lalia_node::sync::app::Channels,
) -> Option<super::super::extension_window::ExtensionRunDto> {
    let owner = &rt.extensions.as_ref()?.runner;
    let Some(run) = owner.current() else {
        return owner.waiting();
    };
    let Some(chat) = run.chat else {
        run.offer_directory(channels);
        return run.status(|row| row.item.clone()).ok().map(Into::into);
    };
    let address = (hex::encode(chat.as_bytes()), FeatureDto::Chat, None);
    let page = reader
        .windows
        .get(&address)
        .filter(|w| w.window.status.state == StateDto::Ready);
    let rows = page
        .into_iter()
        .flat_map(|w| w.rows.iter().rev())
        .filter_map(|row| {
            let body = row.body.chat.as_ref()?;
            if row.status != RowStatusDto::Shown
                || row.mine
                || body.newer
                || body.text_newer
                || body.text.contains("||")
                || body.text.len() > (256 << 10) - 5
            {
                return None;
            }
            Some(Message {
                item: row.id.clone(),
                text: body.text.clone(),
            })
        });
    run.offer(looking.contains(&chat).then_some(number), rows);
    let mut status = run.status(|row| row.item.clone()).ok()?;
    if let Some(list) = status.drawing.as_mut().and_then(|d| d.list.as_mut()) {
        list.readers = super::super::extension_window::ReaderWarningDto::for_channel(
            &rt.node,
            chat,
            lalia_node::sync::readers::ReaderKind::Lists,
        );
    }
    if let Some(calendar) = status.drawing.as_mut().and_then(|d| d.calendar.as_mut()) {
        calendar.readers = super::super::extension_window::ReaderWarningDto::for_channel(
            &rt.node,
            chat,
            lalia_node::sync::readers::ReaderKind::Dated,
        );
    }
    Some(status.into())
}
