//! One checked path from saved choices to a live grant.
use super::super::extension_window::{
    ExtensionChoicesDto, ExtensionCopyDto, ExtensionFrameDto, ExtensionPhaseDto,
    ExtensionSettingsDto, ReaderWarningDto,
};
use super::super::packages::dialog::runner::{Message, Runner};
pub use super::super::packages::dialog::runner::{Phase, Reason, Rights, Status as RunStatus};
use super::super::packages::permissions::{Choices, Saved};
use super::super::{FeatureDto, Reader, StateDto, parse_hex32};
use super::{ChangeError, ChatFeature, ChatStatus, Details, Dialog, Panel, Proposal, RowStatusDto};
use super::{SessionRuntime, Slot, WindowPart, get_session, live};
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
            submit: rights.submit,
            post_answer: rights.post_answer,
            sources: rights.sources,
            space_mb: if rights.sources.is_some() || rights.submit.is_some() {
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
                submit: self.submit,
                post_answer: self.post_answer,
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
    let panes = rt.show_tx.borrow().extension_panes.clone();
    controls.runner.exposed(&panes);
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
    let weak = Arc::downgrade(rt);
    super::super::runtime().spawn_blocking(move || {
        let Some(rt) = weak.upgrade() else { return };
        let Some(controls) = &rt.extensions else {
            return;
        };
        let panel = controls.dialog.lock().unwrap();
        if !controls.dir.is_dir() || live(&rt).is_err() {
            return;
        }
        let temporary;
        let dialog = match panel.as_ref() {
            Some(dialog) => dialog,
            None => {
                let Ok(open) = controls.runner.open(&controls.dir) else {
                    return;
                };
                temporary = open;
                &temporary
            }
        };
        let Ok(status) = dialog.status() else { return };
        if status.more {
            return;
        }
        for slot in status.slots {
            let Slot::Installed(copy) = slot else {
                continue;
            };
            if !copy.pinned() || controls.runner.current(&copy).is_some() {
                continue;
            }
            let Some(saved) = dialog
                .library
                .saved(rt.network_id, rt.node.device_id(), &copy)
            else {
                continue;
            };
            let watch = rt
                .node
                .watch_access()
                .and_then(|a| a.extension_read(saved.choices.chat))
                .ok();
            if saved.choices.on
                && controls
                    .runner
                    .wait_for(
                        &copy,
                        saved.choices,
                        ExtensionPhaseDto::WaitingOpen,
                        watch.clone(),
                    )
                    .unwrap_or(false)
            {
                wake(&rt);
            }
            resume(
                &rt,
                Dormant {
                    copy,
                    saved,
                    watch,
                    attempted: None,
                },
            );
        }
    });
}

fn exposed(spec: &super::super::ShowSpec, pane: Option<&String>, chat: Option<AudienceId>) -> bool {
    match pane {
        Some(key) => spec.extension_panes.1.contains(key),
        None => chat.is_some_and(|id| spec.looking_at.contains(&id)),
    }
}

fn resume(rt: &Arc<SessionRuntime>, mut target: Dormant) {
    let mut show = rt.show_tx.subscribe();
    let mut closed = rt.closed_tx.subscribe();
    let mut state = rt.node.watch_state();
    let weak = Arc::downgrade(rt);
    super::super::runtime().spawn(async move {
        loop {
            let Some(rt) = weak.upgrade() else { return };
            state.borrow_and_update();
            let read = tokio::task::spawn_blocking(move || {
                let controls = rt.extensions.as_ref()?;
                let panel = controls.dialog.lock().unwrap();
                if controls.runner.current(&target.copy).is_some() || live(&rt).is_err() {
                    return None;
                }
                // Settings can raise the limit under this same dialog lock.
                // Keep the original loss watch through every such edit.
                if target.saved.choices.on {
                    let waiting = controls.runner.waiting(&target.copy)?;
                    target.saved.choices.space_bytes = u64::from(waiting.run.choices.space_mb) * MB;
                }
                let temporary = std::cell::OnceCell::new();
                let open = || {
                    if !controls.dir.is_dir() {
                        return None;
                    }
                    panel.as_ref().or_else(|| {
                        temporary.get_or_init(|| controls.runner.open(&controls.dir).ok()).as_ref()
                    })
                };
                let Dormant { copy, saved, watch, attempted } = &mut target;
                let chat = saved.choices.chat;
                let pane = copy.pane.clone();
                let on = saved.choices.on;
                let visible = exposed(&rt.show_tx.borrow(), pane.as_ref(), chat);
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
                    if controls.runner.clear_waiting(Some(&copy.name)) {
                        wake(&rt);
                    }
                    let dialog = open()?;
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
                        let dialog = open()?;
                        if dialog.verified(copy).is_err()
                            || dialog.library.saved(rt.network_id, rt.node.device_id(), copy).as_ref() != Some(saved)
                        {
                            controls.runner.clear_waiting(Some(&copy.name));
                            wake(&rt);
                            return None;
                        }
                        if activate(dialog, &rt, copy.clone(), saved.clone(), access, true).is_ok()
                            || controls.runner.current(copy).is_some()
                        {
                            return None;
                        }
                    }
                    if controls.runner.wait_for(copy, saved.choices, reason, watch.clone()).ok()? {
                        wake(&rt);
                    }
                }
                Some((chat, pane, on, visible, target))
            });
            let Ok(Some((chat, pane, on, visible, next))) = read.await else { return };
            target = next;
            // An unready snapshot is not a refusal. Wait for a recovery
            // wake, keeping a coalesced access loss ahead of activation.
            tokio::select! {
                _ = closed.changed() => return,
                _ = async { target.watch.as_mut().unwrap().changed().await }, if target.watch.is_some() => {},
                changed = state.changed(), if target.watch.is_none() || on && visible => if changed.is_err() { return },
                shown = show.wait_for(|s| exposed(s, pane.as_ref(), chat) != visible), if on => if shown.is_err() { return },
            }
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
        let mut retired = Vec::new();
        let result = self.with(|dialog, rt| {
            change(dialog, rt, &mut |name, save| {
                if owner.clear_waiting(name) {
                    wake(rt);
                }
                // A damaged slot has no publisher to trust. Retire its old
                // occupant by slot, never using the new bytes as identity.
                let (runs, _) = owner.snapshot();
                let Some(run) = runs.into_iter().find(|r| Some(&*r.copy.name) == name) else {
                    return save();
                };
                let result = run.retire_with(save);
                retired.push(run);
                result
            })
        });
        let mut cleanup = Ok(());
        for run in retired {
            cleanup = cleanup.and(owner.retire(&run));
        }
        cleanup.map_err(ChangeError::Uncertain)?;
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
                if saved.choices.on
                    && rt
                        .extensions
                        .as_ref()
                        .unwrap()
                        .runner
                        .current(&copy)
                        .is_none()
                {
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
            let (runs, _) = rt.extensions.as_ref().unwrap().runner.snapshot();
            match runs.as_slice() {
                [] => Ok(None),
                [run] => Ok(run.status(|_| ()).is_ok().then(|| Permission {
                    session: self.session,
                    runner: Arc::downgrade(run),
                })),
                _ => Err(unavailable()),
            }
        })
    }

    /// Only the pinned example can expose controls. A new inspection
    /// or closing the panel expires this edit, including during cleanup.
    pub fn settings(&self) -> io::Result<u64> {
        self.review_settings(None)?
            .and_then(|review| review.decision)
            .ok_or_else(unavailable)
    }

    pub(super) fn library(&self) -> io::Result<Vec<Slot>> {
        self.inspect_library(|_, _, slots| Ok(slots))
    }

    fn inspect_library<T>(
        &self,
        select: impl FnOnce(&mut Dialog, &SessionRuntime, Vec<Slot>) -> io::Result<T>,
    ) -> io::Result<T> {
        self.changing(|dialog, rt, retire| {
            dialog.revoke();
            let status = dialog.status();
            let saved = |name: &str| {
                let copy = status
                    .as_ref()
                    .ok()?
                    .slots
                    .iter()
                    .find_map(|slot| match slot {
                        Slot::Installed(copy) if copy.name == name && copy.pinned() => Some(copy),
                        Slot::Installed(_) | Slot::Damaged { .. } | Slot::Unavailable(_) => None,
                    })?;
                let record = dialog
                    .library
                    .saved(rt.network_id, rt.node.device_id(), copy)?;
                Some((copy, record))
            };
            let owner = &rt.extensions.as_ref().unwrap().runner;
            let (runs, waiting) = owner.snapshot();
            for run in runs {
                if !saved(&run.copy.name)
                    .is_some_and(|(copy, s)| *copy == run.copy && run.matches(Some(&s)))
                {
                    retire(Some(&run.copy.name), &|| Ok(()))?;
                }
            }
            for entry in waiting {
                let run = &entry.run;
                if !saved(&run.copy.name).is_some_and(|(copy, s)| {
                    ExtensionCopyDto::from(copy.clone()) == run.copy
                        && ExtensionChoicesDto::from(s.choices) == run.choices
                }) && owner.clear_waiting(Some(&run.copy.name))
                {
                    wake(rt);
                }
            }
            let status = status?;
            // A crash may leave a temporary file beside verified slots.
            // It cannot grant anything or hide their controls, but by
            // itself it is not evidence of an empty library.
            if status.more || status.unexpected && status.slots.is_empty() {
                return Err(unavailable());
            }
            select(dialog, rt, status.slots).map(Ok)
        })
        .map_err(ChangeError::into_io)
    }

    pub(super) fn review_settings(
        &self,
        selected: Option<&ExtensionCopyDto>,
    ) -> io::Result<Option<ExtensionSettingsDto>> {
        let id = super::window::next().map_err(|_| unavailable())?;
        self.inspect_library(|dialog, rt, slots| {
            if selected.is_none() && slots.is_empty() {
                return Ok(None);
            }
            if selected.is_none() && slots.len() != 1 {
                return Err(unavailable());
            }
            let copy = slots
                .into_iter()
                .find_map(|slot| match slot {
                    Slot::Installed(copy)
                        if selected.is_none_or(|s| *s == ExtensionCopyDto::from(copy.clone())) =>
                    {
                        Some(copy)
                    }
                    Slot::Installed(_) | Slot::Damaged { .. } | Slot::Unavailable(_) => None,
                })
                .ok_or_else(unavailable)?;
            let decision = dialog.settings(id, &copy);
            let saved = decision.and_then(|_| {
                dialog
                    .library
                    .saved(rt.network_id, rt.node.device_id(), &copy)
            });
            let space = saved
                .as_ref()
                .filter(|s| s.choices.rights.writes())
                .and_then(|s| {
                    let access = rt.node.watch_access().ok()?;
                    let sums = rt
                        .node
                        .app_space(s.choices.chat?, &copy.package, true)
                        .ok()?;
                    access.current().then_some(sums)
                });
            Ok(Some(ExtensionSettingsDto {
                own_bytes: space.map(|v| v.0),
                total_bytes: space.map(|v| v.1),
                reason: saved.as_ref().and_then(|s| s.reason),
                choices: saved.map(|s| s.choices.into()),
                installed: copy.into(),
                decision,
            }))
        })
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
            if let Some(run) = controls.runner.current(&copy) {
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
                if controls.runner.clear_waiting(Some(&copy.name)) {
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

    pub(super) fn change(
        &self,
        decision: u64,
        choices: ExtensionChoicesDto,
    ) -> Result<(), ChangeError> {
        // Only a pane has a space allowance. An enabled marking filter
        // still needs the ordinary save and retirement path.
        if !choices.on || !(choices.pane || choices.dated.is_some_and(|d| d.save)) {
            return self.edit_rights(decision, choices).map(drop);
        }
        self.with(|dialog, rt| {
            let edit = dialog.edit(decision)?;
            let copy = &edit.copy;
            let (saved, access) = choices.validate(rt, Some(copy))?;
            let owner = &rt.extensions.as_ref().unwrap().runner;
            let record = edit.record.ok_or_else(unavailable)?;
            if !access.current() {
                return Err(unavailable());
            }
            if let Some(run) = owner.current(copy) {
                if run.copy != *copy {
                    return Err(unavailable());
                }
                return run.allow_more(record, &saved);
            }
            // Before the first exposure there is no writer or worker.
            let waiting = owner.waiting(copy).ok_or_else(unavailable)?;
            let mut previous = waiting.run.choices.clone();
            if waiting.run.copy != ExtensionCopyDto::from(copy.clone())
                || waiting
                    .access
                    .as_ref()
                    .is_none_or(|w| w.has_changed().is_err())
                || choices.space_mb <= previous.space_mb
            {
                return Err(unavailable());
            }
            previous.space_mb = choices.space_mb;
            if previous != choices || dialog.library.record_id(&copy.name) != Some(record) {
                return Err(unavailable());
            }
            dialog.library.save(copy, &saved)?;
            owner.wait_for(
                copy,
                saved.choices,
                waiting.run.phase,
                waiting.access.clone(),
            )?;
            wake(rt);
            Ok(())
        })
        .map_err(ChangeError::Check)
    }

    fn edit_rights(
        &self,
        decision: u64,
        choices: ExtensionChoicesDto,
    ) -> Result<Permission, ChangeError> {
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
) -> Vec<ExtensionFrameDto> {
    use lalia_node::sync::readers::ReaderKind;
    use lalia_release::package::Interface;
    let Some(controls) = &rt.extensions else {
        return vec![];
    };
    let (runs, waiting) = controls.runner.snapshot();
    let mut frames = Vec::with_capacity(runs.len() + waiting.len());
    for run in runs {
        let warning = match (run.chat, run.copy.interface) {
            (None, _) => {
                run.offer_directory(channels);
                None
            }
            (Some(chat), Interface::Highlight) => {
                run.offer(
                    looking.contains(&chat).then_some(number),
                    messages(reader, chat),
                );
                None
            }
            (Some(chat), Interface::Dated { .. }) => {
                ReaderWarningDto::for_channel(&rt.node, chat, ReaderKind::Dated)
            }
            (Some(chat), Interface::Drawing | Interface::Reducing | Interface::Named { .. }) => {
                ReaderWarningDto::for_channel(&rt.node, chat, ReaderKind::Lists)
            }
            (Some(_), Interface::Directory(_) | Interface::Command(_)) => None,
        };
        if let Ok(frame) = run.frame(&reader.extension_views, warning) {
            frames.push(frame);
        }
    }
    for entry in waiting {
        let run = &entry.run;
        frames.push(ExtensionFrameDto {
            instance: run.instance,
            revision: entry.revision,
            run: (reader.extension_views.get(&run.instance) != Some(&entry.revision))
                .then(|| run.clone()),
        });
    }
    frames
}

fn messages(reader: &Reader, chat: AudienceId) -> impl Iterator<Item = Message> {
    let address = (hex::encode(chat.as_bytes()), FeatureDto::Chat, None);
    let page = reader
        .windows
        .get(&address)
        .filter(|w| w.window.status.state == StateDto::Ready);
    page.into_iter()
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
        })
}
