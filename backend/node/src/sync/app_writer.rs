//! One explicit activation under the install permission. This permission
//! belongs to the host, so replacing a worker never resets its allowance.
use super::*;
use crate::{AppFeature, ChatAuthorId, CommandOutcome, CommandRequest};
use lalia_core::tx::CommandSource;
use lalia_features::app::AppCommand;
pub use lalia_features::app::{AppAction, AppRefuse, AppValue};
use lalia_proto::app::{Cause, Root};
use std::collections::VecDeque;
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(super) struct Permission {
    current: Weak<Grant>,
    readers: BTreeSet<DeviceId>,
    losses: u64,
}

impl Permission {
    pub(super) fn observe(&mut self, trust: &Trust, local: DeviceId) {
        if let Some(grant) = self.current.upgrade()
            && !trust.rights(local, grant.chat).reads
        {
            self.losses += 1;
        }
    }
}

/// Lives with the install permission, including while the worker is off.
pub struct Grant {
    node: Weak<Node>,
    chat: AudienceId,
    package: Vec<u8>,
    format: u32,
    usage: Mutex<Usage>,
}

#[derive(Default)]
struct Usage {
    pending: usize,
    saved: VecDeque<u64>,
}

impl Usage {
    // Monotonic milliseconds. Pending inputs count in both windows until
    // resolved; a long queue cannot make an uncommitted reservation expire.
    fn reserve(&mut self, now: u64) -> bool {
        self.saved.retain(|&at| now.saturating_sub(at) < 86_400_000);
        let recent = self
            .saved
            .iter()
            .rev()
            .take_while(|&&at| now.saturating_sub(at) < 60_000);
        if self.saved.len() + self.pending >= 300 || recent.count() + self.pending >= 30 {
            return false;
        }
        self.pending += 1;
        true
    }

    fn finish(&mut self, now: u64, result: &Result<CommandOutcome<AppRefuse>>) {
        self.pending -= 1;
        if !matches!(
            result,
            Ok(CommandOutcome::Refused(_) | CommandOutcome::Done { replayed: true, .. })
        ) {
            self.saved.push_back(now);
        }
    }
}

impl State {
    fn can_save(&self, chat: AudienceId, readers: &BTreeSet<DeviceId>) -> Result<bool> {
        let read = self.store.sync()?;
        let trust = read.trust();
        let roster = trust.roster();
        let rights = trust.rights(self.local, chat);
        Ok(chat.is_channel_id()
            && !roster.audience_archived(chat)
            && rights.reads
            && rights.writes
            && roster.active_readers(chat).is_subset(readers)
            && roster.device_owner(self.local).is_some_and(|member| {
                roster.is_member_active(member)
                    && self.store.local_author() == Some(ChatAuthorId::Member(member))
            }))
    }
}

impl AccessWatch {
    /// The native host has approved this package and the readers of this
    /// channel under this observation of authority. Only one trial at a time.
    /// `readers` is the host's set of compatible devices, including those
    /// offline. No assertion in a received entry can put a device in it.
    pub fn grant_app(
        &self,
        chat: AudienceId,
        package: Vec<u8>,
        format: u32,
        readers: BTreeSet<DeviceId>,
    ) -> Result<Arc<Grant>> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped && !self.trust.has_changed()? && state.can_save(chat, &readers)?,
            "Cannot save in this channel."
        );
        ensure!(
            state.app_grant.current.upgrade().is_none(),
            "A permission is already active."
        );
        let grant = Arc::new(Grant {
            node: self.node.clone(),
            chat,
            package,
            format,
            usage: Mutex::default(),
        });
        state.app_grant = Permission {
            current: Arc::downgrade(&grant),
            readers,
            losses: 0,
        };
        Ok(grant)
    }
}

impl Grant {
    /// A lost read ends a run even if the next roster restores it before
    /// the host wakes. Only explicit revocation ends the allowance.
    pub fn reading(self: &Arc<Self>) -> Option<u64> {
        let node = self.node.upgrade()?;
        let state = node.state.lock().ok()?;
        let read = state.store.sync().ok()?;
        (!state.stopped
            && state.app_grant.current.ptr_eq(&Arc::downgrade(self))
            && read.trust().rights(state.local, self.chat).reads)
            .then_some(state.app_grant.losses)
    }

    /// Update the host's compatibility decision without a new allowance.
    /// The writer checks the actual roster again on every click.
    pub fn set_readers(self: &Arc<Self>, readers: BTreeSet<DeviceId>) -> Result<()> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped && state.app_grant.current.ptr_eq(&Arc::downgrade(self)),
            "Permission ended."
        );
        state.app_grant.readers = readers;
        Ok(())
    }

    /// Returning acknowledges revocation. A late close cannot revoke a
    /// later grant, even one with exactly the same choices.
    pub fn revoke(self: &Arc<Self>) -> Result<()> {
        if let Some(node) = self.node.upgrade() {
            let mut state = node.state.lock()?;
            if state.app_grant.current.ptr_eq(&Arc::downgrade(self)) {
                state.app_grant = Permission::default();
            }
        }
        Ok(())
    }

    /// Keep the read generation from the displayed drawing through the
    /// writer queue. Resolve a successful Start before another winner can
    /// displace it. Never follow a receipt on behalf of a revoked grant.
    pub async fn click_at(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        action: AppAction,
    ) -> Result<(CommandOutcome<AppRefuse>, Option<Root>)> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let request = CommandRequest {
            chat: self.chat,
            action_id,
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: AppCommand {
                package: self.package.clone(),
                format: self.format,
                cause: Cause::Click,
                action,
            },
        };
        if let Err(why) = request.command.body() {
            return Ok((CommandOutcome::Refused(CommandRefusal::Feature(why)), None));
        }
        let place = node
            .inputs
            .reserve()
            .await
            .map_err(|_| node.refused("writer closed"))?;
        let clock = node.driver.clock.clone();
        let reserved = self.usage.lock().unwrap().reserve(clock.now());
        // The writer settles the reservation even if the caller goes away.
        let grant = self.clone();
        node.input_at(place, move |s| {
            let result = grant.write(s, &request, reserved, reading);
            if reserved {
                grant.usage.lock().unwrap().finish(clock.now(), &result);
            }
            let outcome = s.checked(result)?;
            let mut started = None;
            if matches!(request.command.action, AppAction::Start)
                && let CommandOutcome::Done {
                    device, event_id, ..
                } = outcome
                && s.app_grant.current.ptr_eq(&Arc::downgrade(&grant))
                && reading == s.app_grant.losses
            {
                let audience = grant.chat;
                let read = s.store.sync()?;
                if read.trust().rights(s.local, audience).reads {
                    let winner = read.winner(audience, device, event_id);
                    started = s.checked(winner)?.map(|hash| Root {
                        audience,
                        device,
                        event: event_id,
                        hash,
                    });
                }
            }
            Ok((outcome, started))
        })
        .await
    }

    fn write(
        self: &Arc<Self>,
        s: &mut State,
        request: &CommandRequest<AppCommand>,
        reserved: bool,
        reading: u64,
    ) -> Result<CommandOutcome<AppRefuse>> {
        // This lock is the writer's. Authority changes and revoke take it
        // too. An expired generation can only recover a receipt.
        let current = s.app_grant.current.ptr_eq(&Arc::downgrade(self))
            && reading == s.app_grant.losses
            && request.chat == self.chat
            && request.command.package == self.package
            && request.command.format == self.format
            && s.can_save(self.chat, &s.app_grant.readers)?;
        let source = if current && reserved {
            CommandSource::Granted
        } else {
            CommandSource::Ordinary
        };
        // Even the last permitted click may have lost its answer.
        let outcome = s.command_from::<AppFeature>(request, source, &[])?;
        if current
            && !reserved
            && matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess))
        {
            return Ok(CommandOutcome::Refused(CommandRefusal::Feature(
                AppRefuse::Limited,
            )));
        }
        Ok(outcome)
    }
}
