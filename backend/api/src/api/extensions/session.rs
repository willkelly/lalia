//! The review may close as soon as installation finishes. Only the session
//! owns the grant. Neither a button nor the worker keeps the session alive.
use super::super::packages::dialog::runner::{Message, Runner};
pub use super::super::packages::dialog::runner::{Phase, Reason, Rights, Status as RunStatus};
use super::super::{FeatureDto, Reader, StateDto, parse_hex32};
use super::{ChangeError, ChatFeature, ChatStatus, Details, Dialog, Panel, Proposal, RowStatusDto};
use super::{SessionRuntime, WindowPart, get_session, live};
use lalia_node::{AudienceId, sync::AccessWatch};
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

fn readable(rt: &SessionRuntime, chat: AudienceId) -> io::Result<()> {
    live(rt)?;
    if !chat.is_channel_id() || rt.extensions.as_ref().unwrap().recovering() {
        return Err(unavailable());
    }
    let window = rt
        .node
        .window_with_names::<ChatFeature>(chat, None, WindowPart::Newest, 1)
        .map_err(|_| unavailable())?;
    if !matches!(window.page.status, ChatStatus::Ready { .. }) {
        return Err(unavailable());
    }
    Ok(())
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
            &mut dyn FnMut(Option<&str>),
        ) -> io::Result<Result<T, ChangeError>>,
    ) -> Result<T, ChangeError> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        let owner = &rt.extensions.as_ref().ok_or_else(unavailable)?.runner;
        let mut retired = None;
        let result = self.with(|dialog, rt| {
            change(dialog, rt, &mut |name| {
                if let Some(run) = owner.current()
                    && name.is_none_or(|name| name == run.copy.name)
                {
                    run.cancel(true);
                    retired = Some(run);
                }
            })
        });
        if let Some(run) = retired {
            owner.retire(&run).map_err(ChangeError::Uncertain)?;
        }
        result?
    }

    fn choose(&self, channel: &str) -> io::Result<(AudienceId, AccessWatch)> {
        let rt = get_session(self.session).map_err(io::Error::other)?;
        let chat = AudienceId::from_bytes(parse_hex32("chat", channel).map_err(io::Error::other)?);
        let access = rt.node.watch_access().map_err(io::Error::other)?;
        readable(&rt, chat)?;
        Ok((chat, access))
    }

    fn remember(
        &self,
        dialog: &Dialog,
        rt: &SessionRuntime,
        (chat, access): (AudienceId, AccessWatch),
        rights: Rights,
        expected: &Details,
    ) -> io::Result<Permission> {
        let controls = rt.extensions.as_ref().unwrap();
        let copy = dialog.verified(expected)?;
        if !rights.compatible(&copy) {
            return Err(unavailable());
        }
        readable(rt, chat)?;
        let show = rt.show_tx.clone();
        let current = rt.show_tx.clone();
        let closed = rt.closed_tx.clone();
        let trial = super::super::profile::list_trial(rt.network_id, rt.service_vk);
        let run = controls.runner.grant(
            dialog,
            (chat, rights, copy),
            access,
            (&rt.node, trial),
            move || show.send_modify(|spec| spec.extension_revision += 1),
            move |number| {
                let spec = current.borrow();
                spec.number == number && spec.looking_at.contains(&chat) && !*closed.borrow()
            },
        )?;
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
        self.install_with(|_| Ok(proposal.clone()), channel, rights)
            .map(|(_, permission)| permission)
            .map_err(ChangeError::into_io)
    }

    pub(super) fn install_with(
        &self,
        select: impl FnOnce(&Dialog) -> io::Result<Proposal>,
        channel: &str,
        rights: Rights,
    ) -> Result<(Details, Permission), ChangeError> {
        let choice = match self.choose(channel) {
            Ok(choice) => choice,
            Err(error) => {
                // Even an invalid channel consumes this Install button, but
                // never a different decision or the existing permission.
                self.with(|dialog, _| {
                    let proposal = select(dialog)?;
                    proposal.incoming.as_ref().ok_or_else(unavailable)?;
                    dialog.reject(&proposal)
                })?;
                return Err(error.into());
            }
        };
        let mut permission = None;
        let copy = self.apply_with(
            |dialog| {
                let proposal = select(dialog)?;
                let incoming = proposal.incoming.as_ref().ok_or_else(unavailable)?;
                if !rights.compatible(incoming) {
                    dialog.reject(&proposal)?;
                    return Err(unavailable());
                }
                Ok(proposal)
            },
            |dialog, rt, expected| {
                permission = Some(self.remember(dialog, rt, choice, rights, expected)?);
                Ok(())
            },
        )?;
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
            .and_then(|(_, decision)| decision)
            .ok_or_else(unavailable)
    }

    pub(super) fn review_settings(&self) -> io::Result<Option<(Details, Option<u64>)>> {
        let id = super::window::next().map_err(|_| unavailable())?;
        self.with(|dialog, _| dialog.settings(id))
    }

    pub fn switch(&self, decision: u64, on: bool) -> io::Result<()> {
        self.switch_with(decision, on).map_err(ChangeError::into_io)
    }

    pub(super) fn switch_with(&self, decision: u64, on: bool) -> Result<(), ChangeError> {
        let run = self.with(|dialog, rt| {
            let (_, copy) = dialog.edit(decision)?;
            let controls = rt.extensions.as_ref().unwrap();
            controls
                .runner
                .current()
                .filter(|run| run.copy == copy)
                .ok_or_else(unavailable)
        })?;
        // An edit or replacement can only revoke this grant. Never look
        // up the runner a second time after dropping the panel lock.
        if on {
            run.start().map_err(ChangeError::Check)
        } else {
            // Even a failed join has already cleared the marks. A stale
            // decision above is the only refusal that can restore them.
            run.stop(false).map_err(ChangeError::Check)
        }
    }

    pub fn change_rights(
        &self,
        decision: u64,
        channel: &str,
        rights: Rights,
    ) -> io::Result<Permission> {
        self.edit_rights(decision, channel, rights)
            .map_err(ChangeError::into_io)
    }

    pub(super) fn edit_rights(
        &self,
        decision: u64,
        channel: &str,
        rights: Rights,
    ) -> Result<Permission, ChangeError> {
        let (selection, copy) = self.changing(|dialog, _, retire| {
            let (token, copy) = dialog.edit(decision)?;
            retire(Some(&copy.name));
            Ok(Ok((token, copy)))
        })?;
        let choice = self.choose(channel).map_err(ChangeError::Check)?;
        self.with(|dialog, rt| {
            dialog.edited(&selection)?;
            self.remember(dialog, rt, choice, rights, &copy)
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
        self.current()?.start()
    }

    pub fn turn_off(&self) -> io::Result<()> {
        self.current()?.stop(false)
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
) -> Option<super::super::extension_window::ExtensionRunDto> {
    let run = rt.extensions.as_ref()?.runner.current()?;
    let address = (hex::encode(run.chat.as_bytes()), FeatureDto::Chat, None);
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
    run.offer(looking.contains(&run.chat).then_some(number), rows);
    run.status(|row| row.item.clone()).ok().map(Into::into)
}
