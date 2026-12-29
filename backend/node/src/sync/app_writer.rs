//! One explicit activation under the install permission. This permission
//! belongs to the host, so replacing a worker never resets its allowance.
use super::*;
use crate::{AppFeature, ChatAuthorId, CommandOutcome, CommandRequest};
pub use lalia_core::sync::EraseRefusal;
use lalia_core::tx::CommandSource;
use lalia_features::app::AppCommand;
pub use lalia_features::app::{AppAction, AppRefuse, AppValue};
use lalia_proto::app::{Cause, Root};
use lalia_proto::sync_gate::Erase;
use std::collections::VecDeque;
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};

const PER_MINUTE: usize = 120;
pub const MB: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub bytes: u64,
}

impl Limits {
    pub const DEFAULT: Self = Self { bytes: 50 * MB };

    pub fn valid(self) -> bool {
        self.bytes > 0
    }
}

#[derive(Default)]
pub(super) struct Permission {
    current: Weak<Grant>,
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

struct Usage {
    pending: usize,
    saved: VecDeque<Instant>,
    limits: Limits,
    counted: Option<u64>,
    used: u64,
    commits: u64,
}

impl Usage {
    // Enqueued saves occupy slots until the writer settles them. Only
    // the writer assigns a sequence number and knows the signed length.
    fn reserve(&mut self, now: Instant, cleanup: bool) -> Result<(), AppRefuse> {
        while self
            .saved
            .front()
            .is_some_and(|&time| now.duration_since(time) >= Duration::from_secs(60))
        {
            self.saved.pop_front();
        }
        if !cleanup && self.used >= self.limits.bytes {
            return Err(AppRefuse::Full);
        }
        if self.saved.len() + self.pending >= PER_MINUTE {
            return Err(AppRefuse::Limited);
        }
        self.pending += 1;
        Ok(())
    }

    fn finish(&mut self, committed: Option<Charge>) {
        self.pending -= 1;
        if let Some(charge) = committed {
            self.used = self.used - charge.removed + charge.added;
            self.commits += 1;
            self.saved.push_back(Instant::now());
        }
    }
}

// Only the checked writer below can issue a budget for one command.
pub(super) struct Budget<R>(u64, R, Erase);

#[derive(Clone, Copy)]
struct Charge {
    added: u64,
    removed: u64,
}

pub struct Cleanup {
    pub outcome: CommandOutcome<AppRefuse>,
    pub refused: Vec<(Root, EraseRefusal)>,
}

impl<R> Budget<R> {
    pub(super) fn source(&self) -> CommandSource {
        CommandSource::Granted
    }

    pub(super) fn remaining(&self) -> u64 {
        self.0
    }

    pub(super) fn erase(&self) -> Erase {
        self.2.clone()
    }

    pub(super) fn full(self) -> R {
        self.1
    }
}

impl State {
    fn can_save(&self, chat: AudienceId) -> Result<bool> {
        let read = self.store.sync()?;
        let trust = read.trust();
        let roster = trust.roster();
        let rights = trust.rights(self.local, chat);
        Ok(chat.is_channel_id()
            && !roster.audience_archived(chat)
            && rights.reads
            && rights.writes
            && roster.device_owner(self.local).is_some_and(|member| {
                roster.is_member_active(member)
                    && self.store.local_author() == Some(ChatAuthorId::Member(member))
            }))
    }
}

impl AccessWatch {
    /// A cheap prerequisite for resuming a dormant extension. Recheck
    /// authority when issuing a grant, even when this returns true.
    pub fn extension_ready(&self, chat: AudienceId, writing: bool) -> Result<Option<(u64, u64)>> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let state = node.state.lock()?;
        Ok((!state.stopped
            && !state.work.read_failed
            && !self.trust.has_changed()?
            && (!writing || state.can_save(chat)?)
            && matches!(
                state.worker.chat_status(&state.store, chat)?,
                ChatStatus::Ready { .. }
            ))
        .then(|| {
            (
                state.store.app_history_token(chat),
                state.work.read_recoveries,
            )
        }))
    }

    /// Track the one installed extension's channel independently of roster
    /// changes elsewhere. The node closes the channel on loss.
    pub fn extension_read(&self, chat: AudienceId) -> Result<watch::Receiver<()>> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped
                && !self.trust.has_changed()?
                && chat.is_channel_id()
                && state.store.sync()?.trust().rights(state.local, chat).reads,
            "Cannot read this channel."
        );
        if let Some((watched, active)) = &state.extension_read
            && *watched == chat
        {
            return Ok(active.subscribe());
        }
        let (active, token) = watch::channel(());
        state.extension_read = Some((chat, active));
        Ok(token)
    }

    /// Only one installation can write. Other devices' versions affect
    /// the native warning at Start, never the writer's channel rights.
    pub fn grant_app(&self, chat: AudienceId, package: Vec<u8>, format: u32) -> Result<Arc<Grant>> {
        self.grant_limited(chat, package, format, Limits::DEFAULT)
    }

    pub fn grant_limited(
        &self,
        chat: AudienceId,
        package: Vec<u8>,
        format: u32,
        limits: Limits,
    ) -> Result<Arc<Grant>> {
        ensure!(limits.valid(), "Invalid save limits");
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped && !self.trust.has_changed()? && state.can_save(chat)?,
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
            usage: Mutex::new(Usage {
                pending: 0,
                saved: VecDeque::new(),
                limits,
                counted: None,
                used: 0,
                commits: 0,
            }),
        });
        state.app_grant = Permission {
            current: Arc::downgrade(&grant),
            losses: 0,
        };
        // Reserve the only writer before opening the snapshot; no caller
        // can use it until we have counted and rechecked the channel.
        drop(state);
        grant.count(&node, 0)?;
        ensure!(self.current(), "Channel changed");
        Ok(grant)
    }
}

impl Grant {
    fn count(self: &Arc<Self>, node: &Node, reading: u64) -> Result<()> {
        self.count_with(node, reading, None::<fn()>)
    }

    fn count_with(
        self: &Arc<Self>,
        node: &Node,
        reading: u64,
        closed: Option<impl FnOnce()>,
    ) -> Result<()> {
        let state = node.state.lock()?;
        let history = state.store.app_history_token(self.chat);
        let usage = self.usage.lock().unwrap();
        // Expired controls may only recover a receipt. Leave that decision
        // to the writer without opening a channel we can no longer read.
        if reading != state.app_grant.losses
            || !state.app_grant.current.ptr_eq(&Arc::downgrade(self))
            || closed.is_none() && usage.counted == Some(history)
        {
            return Ok(());
        }
        let through = usage.commits;
        drop(usage);
        drop(state);
        let (used, _) = node.app_space(self.chat, &self.package, false)?;
        if let Some(closed) = closed {
            closed();
        }
        let state = node.state.lock()?;
        ensure!(
            !state.stopped
                && reading == state.app_grant.losses
                && state.app_grant.current.ptr_eq(&Arc::downgrade(self))
                && history == state.store.app_history_token(self.chat),
            "App history changed"
        );
        let mut usage = self.usage.lock().unwrap();
        // Another count can finish first and let a queued click commit.
        // In that case its count plus finish() is already authoritative.
        // Ordinary arrivals from other devices have no bearing on ours.
        if through == usage.commits {
            usage.used = used;
            usage.counted = Some(history);
        }
        ensure!(usage.counted == Some(history), "App history changed");
        Ok(())
    }

    pub fn used_bytes(&self) -> u64 {
        self.usage.lock().unwrap().used
    }

    pub fn limits(&self) -> Limits {
        self.usage.lock().unwrap().limits
    }

    /// The host has durably approved more space for this exact grant.
    /// Decreases or changes to scope require a fresh grant.
    pub fn allow_more(&self, limits: Limits) -> Result<()> {
        let mut usage = self.usage.lock().unwrap();
        ensure!(limits.bytes > usage.limits.bytes, "Expected more space");
        usage.limits = limits;
        Ok(())
    }

    /// A lost read ends a run even if the next roster restores it before
    /// the host wakes. Regranting still counts the same signed saves.
    pub fn reading(self: &Arc<Self>) -> Option<u64> {
        let node = self.node.upgrade()?;
        let state = node.state.lock().ok()?;
        let read = state.store.sync().ok()?;
        (!state.stopped
            && state.app_grant.current.ptr_eq(&Arc::downgrade(self))
            && read.trust().rights(state.local, self.chat).reads)
            .then_some(state.app_grant.losses)
    }

    /// Returning acknowledges revocation. A late close cannot revoke a
    /// later grant, even one with exactly the same choices.
    pub fn revoke(self: &Arc<Self>) -> Result<()> {
        self.invalidate(true)
    }

    /// Off keeps the permission but stale controls must not survive On.
    pub fn cancel_pending(self: &Arc<Self>) -> Result<()> {
        self.invalidate(false)
    }

    fn invalidate(self: &Arc<Self>, revoke: bool) -> Result<()> {
        if let Some(node) = self.node.upgrade() {
            let mut state = node.state.lock()?;
            if state.app_grant.current.ptr_eq(&Arc::downgrade(self)) {
                if revoke {
                    state.app_grant = Permission::default();
                } else {
                    state.app_grant.losses += 1;
                }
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
        ensure!(
            !matches!(action, AppAction::Erase(_)),
            "Use erase_at for cleanup"
        );
        let (result, root) = self.submit(reading, action_id, action).await?;
        Ok((result.outcome, root))
    }

    /// One grant, one receipt, one permanently retained signed record.
    /// The caller can omit gone entries when making a new request.
    pub async fn erase_at(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        targets: Vec<Root>,
    ) -> Result<Cleanup> {
        self.submit(reading, action_id, AppAction::Erase(targets))
            .await
            .map(|(result, _)| result)
    }

    async fn submit(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        action: AppAction,
    ) -> Result<(Cleanup, Option<Root>)> {
        let refuse = |why| {
            Ok((
                Cleanup {
                    outcome: CommandOutcome::Refused(CommandRefusal::Feature(why)),
                    refused: vec![],
                },
                None,
            ))
        };
        let Some(node) = self.node.upgrade() else {
            return refuse(AppRefuse::Unavailable);
        };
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
            return refuse(why);
        }
        if self.count(&node, reading).is_err() {
            return refuse(AppRefuse::Unavailable);
        }
        let Ok(place) = node.inputs.reserve().await else {
            return refuse(AppRefuse::Unavailable);
        };
        let cleanup = matches!(request.command.action, AppAction::Erase(_));
        let reserved = self.usage.lock().unwrap().reserve(Instant::now(), cleanup);
        // The writer settles the reservation even if the caller goes away.
        let grant = self.clone();
        node.input_at(place, move |s| {
            let mut refused = Vec::new();
            let result = grant.write(s, &request, reserved, reading, &mut refused);
            if reserved.is_ok() {
                let bytes = result.as_ref().ok().and_then(|(_, bytes)| *bytes);
                grant.usage.lock().unwrap().finish(bytes);
            }
            let (outcome, _) = s.checked(result)?;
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
            Ok((Cleanup { outcome, refused }, started))
        })
        .await
    }

    fn write(
        self: &Arc<Self>,
        s: &mut State,
        request: &CommandRequest<AppCommand>,
        reserved: Result<(), AppRefuse>,
        reading: u64,
        refused: &mut Vec<(Root, EraseRefusal)>,
    ) -> Result<(CommandOutcome<AppRefuse>, Option<Charge>)> {
        // This lock is the writer's. Authority changes and revoke take it
        // too. An expired generation can only recover a receipt.
        let current = s.app_grant.current.ptr_eq(&Arc::downgrade(self))
            && reading == s.app_grant.losses
            && request.chat == self.chat
            && request.command.package == self.package
            && request.command.format == self.format
            && s.can_save(self.chat)?;
        // A reader can join between the displayed Start and its turn on
        // the writer. Ask in the new frame; an earlier receipt still wins.
        let reserved = if current
            && matches!(request.command.action, AppAction::Start)
            && s.reader_warning(self.chat, readers::ReaderKind::Lists)?
                .ask()
        {
            Err(AppRefuse::Readers)
        } else {
            reserved
        };
        let usage = self.usage.lock().unwrap();
        let mut reserved = if usage.counted == Some(s.store.app_history_token(self.chat)) {
            reserved
        } else {
            Err(AppRefuse::Unavailable)
        };
        let used = usage.used;
        let limit = usage.limits.bytes;
        drop(usage);
        let mut removed = 0;
        let mut erase = Erase::default();
        let mut damage = Vec::new();
        if current
            && reserved.is_ok()
            && let AppAction::Erase(ids) = &request.command.action
        {
            let read = s.store.sync()?;
            for &id in ids {
                match read.app_erase_target(self.chat, &self.package, id) {
                    Ok(Ok(size)) => removed += size,
                    Ok(Err(reason)) => refused.push((id, reason)),
                    Err(error) => {
                        let Some(report) = error.downcast_ref::<Damaged>() else {
                            return Err(error);
                        };
                        let why = if report.target == lalia_core::sync::Target::Record(id.hash) {
                            EraseRefusal::Changed
                        } else {
                            EraseRefusal::OtherVersion
                        };
                        refused.push((id, why));
                        damage.push(error);
                    }
                }
            }
            erase = Erase::new(ids.iter().map(|r| (r.device, r.event))).context("Invalid erase")?;
        }
        // At or above the limit the envelope must be strictly smaller
        // than the local winners removed. Other devices buy no space.
        let remaining = match used.checked_sub(removed) {
            Some(_) if used >= limit => removed.saturating_sub(1),
            Some(left) => limit - left,
            None => {
                // This count cannot be right. Still check for a receipt,
                // but require a fresh count before signing anything.
                self.usage.lock().unwrap().counted = None;
                reserved = Err(AppRefuse::Unavailable);
                0
            }
        };
        // Even the last permitted click may have lost its answer.
        let granted = current && reserved.is_ok() && refused.is_empty();
        let (outcome, bytes) = s.command_from::<AppFeature>(
            request,
            &[],
            granted.then_some(Budget(remaining, AppRefuse::Full, erase)),
        )?;
        // Only a fresh refusal belongs to the supplied targets. A receipt
        // or a conflicting action ID takes precedence over their condition.
        if matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess)) {
            for error in damage {
                s.withdraw(&error)?;
            }
        } else {
            refused.clear();
        }
        if current
            && let Err(reason) = reserved
            && matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess))
        {
            return Ok((
                CommandOutcome::Refused(CommandRefusal::Feature(reason)),
                None,
            ));
        }
        Ok((outcome, bytes.map(|added| Charge { added, removed })))
    }
}

#[cfg(any(test, feature = "test-support"))]
mod observe {
    use super::*;

    impl Grant {
        pub fn recount_observed(self: &Arc<Self>, closed: impl FnOnce()) -> Result<()> {
            let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
            let reading = self.reading().context("Lost permission")?;
            self.count_with(&node, reading, Some(closed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn impossible_cleanup_credit_requires_a_fresh_count() {
        use crate::sync::{input_tests, relays::tests::peers};

        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
            .await
            .unwrap();
        let chat = node
            .trust()
            .unwrap()
            .roster()
            .audience_ids()
            .into_iter()
            .find(|a| a.is_channel_id())
            .unwrap();
        let package = [[7; 32].as_slice(), b"list"].concat();
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, package.clone(), 1)
            .unwrap();
        let reading = grant.reading().unwrap();
        let (_, root) = grant
            .click_at(reading, "start".into(), AppAction::Start)
            .await
            .unwrap();
        let root = root.unwrap();
        let before = node.app_space(chat, &package, true).unwrap();
        assert!(before.0 > 0);
        grant.usage.lock().unwrap().used = 0;
        let erase = |id: &str| grant.erase_at(reading, id.into(), vec![root]);
        assert_eq!(
            erase("first").await.unwrap().outcome,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable))
        );
        assert_eq!(node.app_space(chat, &package, true).unwrap(), before);
        assert!(node.record(chat, root.hash).unwrap().is_some());
        assert!(matches!(
            erase("second").await.unwrap().outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(node.record(chat, root.hash).unwrap().is_none());
        let after = node.app_space(chat, &package, true).unwrap();
        assert_eq!(grant.used_bytes(), after.0);
        assert!(after.0 > 0);
        node.shutdown().await.unwrap();
    }

    #[test]
    fn minute_ends_exactly_sixty_seconds_after_commit() {
        let start = Instant::now();
        let mut usage = Usage {
            saved: VecDeque::from([start; PER_MINUTE]),
            pending: 0,
            counted: None,
            used: 0,
            commits: 0,
            limits: Limits::DEFAULT,
        };
        let end = start + Duration::from_secs(60);
        assert_eq!(
            usage.reserve(end - Duration::from_nanos(1), false),
            Err(AppRefuse::Limited)
        );
        assert_eq!(usage.reserve(end, false), Ok(()));
        assert!(usage.saved.is_empty());
    }
}
