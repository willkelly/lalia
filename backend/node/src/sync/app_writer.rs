//! The host grants writing per package and channel. All channels of
//! one package share a minute's allowance, even across replacement.
use super::app_reader::dated::{Change as DatedChange, Month};
use super::app_reader::{Applied, Stamp};
use super::*;
use crate::{AppFeature, ChatAuthorId, CommandOutcome, CommandRequest};
pub use lalia_core::sync::EraseRefusal;
use lalia_core::tx::CommandSource;
use lalia_features::app::AppCommand;
pub use lalia_features::app::{AppAction, AppRefuse};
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

// App uses the publisher key followed by the name. Neither the signed
// file's digest nor the App format changes the identity for accounting.
#[derive(Default)]
pub(super) struct Permissions(BTreeMap<Vec<u8>, Package>);

#[derive(Default)]
struct Package {
    channels: BTreeMap<AudienceId, Permission>,
    rate: Arc<Mutex<Rate>>,
}

struct Permission {
    current: Weak<Grant>,
    losses: u64,
}

impl Permissions {
    pub(super) fn observe(&mut self, trust: &Trust, local: DeviceId) {
        for package in self.0.values_mut() {
            for (&chat, permission) in &mut package.channels {
                if !trust.rights(local, chat).reads {
                    permission.losses += 1;
                }
            }
        }
    }

    fn for_package(&mut self, key: &[u8]) -> &mut Package {
        // Reclaim abandoned grants and expired counters on admission.
        // Revoking the last channel must not refill the minute.
        let now = Instant::now();
        self.0.retain(|_, package| {
            package.channels.retain(|_, p| p.current.strong_count() > 0);
            if !package.channels.is_empty() {
                return true;
            }
            let mut rate = package.rate.lock().unwrap();
            rate.expire(now);
            rate.pending > 0 || !rate.saved.is_empty()
        });
        self.0.entry(key.to_vec()).or_default()
    }
}

/// Lives with the install permission, including while the worker is off.
pub struct Grant {
    node: Weak<Node>,
    chat: AudienceId,
    package: Vec<u8>,
    format: u32,
    rate: Arc<Mutex<Rate>>,
    usage: Mutex<Usage>,
}

#[derive(Default)]
struct Rate {
    pending: usize,
    saved: VecDeque<Instant>,
}

struct Usage {
    limits: Limits,
    counted: Option<u64>,
    used: u64,
    commits: u64,
}

impl Usage {
    fn near_limit(&self) -> bool {
        self.used >= self.limits.bytes - self.limits.bytes / 5
    }
}

impl Rate {
    fn expire(&mut self, now: Instant) {
        while self
            .saved
            .front()
            .is_some_and(|&time| now.duration_since(time) >= Duration::from_secs(60))
        {
            self.saved.pop_front();
        }
    }

    // Enqueued saves occupy slots until the writer settles them.
    fn reserve(&mut self, now: Instant) -> Result<(), AppRefuse> {
        self.expire(now);
        if self.saved.len() + self.pending >= PER_MINUTE {
            return Err(AppRefuse::Limited);
        }
        self.pending += 1;
        Ok(())
    }
}

impl Grant {
    fn finish(&self, committed: Option<Charge>, history: u64) {
        let mut rate = self.rate.lock().unwrap();
        rate.pending -= 1;
        if let Some(charge) = committed {
            rate.saved.push_back(Instant::now());
            drop(rate);
            let mut usage = self.usage.lock().unwrap();
            usage.used = usage.used - charge.removed + charge.added;
            // The same writer turn verified every credited winner and
            // committed the envelope. Its erase can advance the token.
            usage.counted = Some(history);
            usage.commits += 1;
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

enum Write<'a> {
    Requested(&'a mut Vec<(Root, EraseRefusal)>, readers::ReaderKind),
    Automatic,
}

enum Turn {
    Recount(CommandRequest<AppCommand>),
    Answer(Cleanup, Option<Root>, bool),
}

#[derive(Default)]
struct Save<'a> {
    page: Option<Stamp>,
    cleanup: Option<(&'a Applied, &'a [Root])>,
}

pub struct Cleanup {
    pub outcome: CommandOutcome<AppRefuse>,
    pub refused: Vec<(Root, EraseRefusal)>,
}

pub struct PressSave {
    pub outcome: CommandOutcome<AppRefuse>,
    /// A separate cleanup committed before this saving press.
    pub cleaned: bool,
}

/// The writer confirmed the cleanup before losing the answer to the save.
#[derive(Debug, thiserror::Error)]
#[error("cleanup committed")]
pub struct CleanupCommitted;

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
    pub(super) fn can_save(&self, chat: AudienceId) -> Result<bool> {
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

/// A directory follows active membership in this network. Each channel
/// in a directory page must independently pass the channel read check.
pub fn can_read(trust: &Trust, local: DeviceId, chat: Option<AudienceId>) -> bool {
    match chat {
        Some(a) => a.is_channel_id() && trust.rights(local, a).reads,
        None => {
            let roster = trust.roster();
            roster.is_device_active(local)
                && !roster.is_bridge_device(local)
                && !network::is_house(roster, local)
                && roster
                    .device_owner(local)
                    .is_some_and(|m| roster.is_member_active(m))
        }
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

    /// Close on loss, even if access returns before the next frame.
    pub fn extension_read(&self, chat: Option<AudienceId>) -> Result<watch::Receiver<()>> {
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped
                && !self.trust.has_changed()?
                && can_read(state.store.sync()?.trust(), state.local, chat),
            "Cannot read this extension’s sources."
        );
        state
            .extension_reads
            .retain(|_, active| active.receiver_count() > 0);
        Ok(state.extension_reads.entry(chat).or_default().subscribe())
    }

    /// One writer per package and channel. Other devices' versions affect
    /// the warning on a new record, never the writer's channel rights.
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
        self.grant_with(chat, package, format, limits, None::<fn()>)
    }

    fn grant_with(
        &self,
        chat: AudienceId,
        package: Vec<u8>,
        format: u32,
        limits: Limits,
        closed: Option<impl FnOnce()>,
    ) -> Result<Arc<Grant>> {
        ensure!(limits.valid(), "Invalid save limits");
        let node = self.node.upgrade().ok_or(AfterStop("closed"))?;
        let mut state = node.state.lock()?;
        ensure!(
            !state.stopped && !self.trust.has_changed()? && state.can_save(chat)?,
            "Cannot save in this channel."
        );
        let installed = state.app_grants.for_package(&package);
        ensure!(
            !installed.channels.contains_key(&chat),
            "A permission is already active."
        );
        let grant = Arc::new(Grant {
            node: self.node.clone(),
            chat,
            package,
            format,
            rate: installed.rate.clone(),
            usage: Mutex::new(Usage {
                limits,
                counted: None,
                used: 0,
                commits: 0,
            }),
        });
        installed.channels.insert(
            chat,
            Permission {
                current: Arc::downgrade(&grant),
                losses: 0,
            },
        );
        // Reserve this writer before opening the snapshot; no caller
        // can use it until we have counted and rechecked the channel.
        drop(state);
        grant.count_with(&node, 0, closed)?;
        ensure!(self.current(), "Channel changed");
        Ok(grant)
    }
}

impl Grant {
    fn generation(self: &Arc<Self>, state: &State) -> Option<u64> {
        let installed = state.app_grants.0.get(&self.package)?;
        let permission = installed.channels.get(&self.chat)?;
        permission
            .current
            .ptr_eq(&Arc::downgrade(self))
            .then_some(permission.losses)
    }

    fn active(self: &Arc<Self>, state: &State, reading: u64) -> bool {
        !state.stopped && self.generation(state) == Some(reading)
    }

    fn count(self: &Arc<Self>, node: &Node, reading: u64) -> Result<()> {
        self.count_with(node, reading, None::<fn()>)
    }

    fn count_with(
        self: &Arc<Self>,
        node: &Node,
        reading: u64,
        mut closed: Option<impl FnOnce()>,
    ) -> Result<()> {
        loop {
            let state = node.state.lock()?;
            let history = state.store.app_history_token(self.chat);
            let usage = self.usage.lock().unwrap();
            // Expired controls may only recover a receipt. Leave that decision
            // to the writer without opening a channel we can no longer read.
            if !self.active(&state, reading) || closed.is_none() && usage.counted == Some(history) {
                return Ok(());
            }
            let through = usage.commits;
            drop(usage);
            drop(state);
            let (used, _) = node.app_space(self.chat, &self.package, false)?;
            if let Some(closed) = closed.take() {
                closed();
            }
            let state = node.state.lock()?;
            ensure!(self.active(&state, reading), "App permission changed");
            if history != state.store.app_history_token(self.chat) {
                ensure!(state.can_save(self.chat)?, "App permission changed");
                continue;
            }
            let mut usage = self.usage.lock().unwrap();
            // Another count can finish first and let a queued click commit.
            // In that case its count plus finish() is already authoritative.
            // Ordinary arrivals from other devices have no bearing on ours.
            if through == usage.commits {
                usage.used = used;
                usage.counted = Some(history);
            }
            ensure!(usage.counted == Some(history), "App history changed");
            return Ok(());
        }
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
        self.generation(&state)
            .filter(|_| !state.stopped && read.trust().rights(state.local, self.chat).reads)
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
            if let Some(package) = state.app_grants.0.get_mut(&self.package)
                && let Some(permission) = package.channels.get_mut(&self.chat)
                && permission.current.ptr_eq(&Arc::downgrade(self))
            {
                if revoke {
                    package.channels.remove(&self.chat);
                } else {
                    permission.losses += 1;
                }
            }
        }
        Ok(())
    }

    /// The host resolved the drawing's handles on this complete records
    /// page. The writer checks the same revision even without cleanup.
    /// Supply offers only with signed opt-in. An empty offer still permits
    /// cleanup proven by an applicable erase. Each command has its own receipt.
    pub async fn save_visible(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        action: AppAction,
        page: &Applied,
        offers: Option<&[Root]>,
    ) -> Result<(PressSave, Option<Root>)> {
        ensure!(
            matches!(action, AppAction::Record { .. }),
            "Expected a visible record action"
        );
        let save = Save {
            page: Some(page.stamp(self.format)?),
            cleanup: offers.map(|ids| (page, ids)),
        };
        let (result, root, cleaned) = self.submit(reading, action_id, action, save).await?;
        Ok((
            PressSave {
                outcome: result.outcome,
                cleaned,
            },
            root,
        ))
    }

    /// Only the native editor can submit a change. Hold the exact month
    /// through the writer queue, including the revision's unknown fields.
    pub async fn save_dated(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        month: &Month,
        change: DatedChange<'_>,
    ) -> Result<(CommandOutcome<AppRefuse>, Option<Root>)> {
        ensure!(
            self.format == lalia_proto::app::dated::FORMAT,
            "Expected a dated pane"
        );
        let (stamp, action) = month.prepare(change)?;
        let save = Save {
            page: Some(stamp),
            cleanup: None,
        };
        let (result, root, _) = self.submit(reading, action_id, action, save).await?;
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
        self.submit(
            reading,
            action_id,
            AppAction::Erase(targets),
            Save::default(),
        )
        .await
        .map(|(result, _, _)| result)
    }

    async fn submit(
        self: &Arc<Self>,
        reading: u64,
        action_id: String,
        action: AppAction,
        save: Save<'_>,
    ) -> Result<(Cleanup, Option<Root>, bool)> {
        let refuse = |why| {
            Ok((
                Cleanup {
                    outcome: CommandOutcome::Refused(CommandRefusal::Feature(why)),
                    refused: vec![],
                },
                None,
                false,
            ))
        };
        let Some(node) = self.node.upgrade() else {
            return refuse(AppRefuse::Unavailable);
        };
        let mut request = CommandRequest {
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
        // A failed lookup costs this press only its cleanup. Never renew
        // the revision under which the package made its offers.
        let mut plan = save
            .cleanup
            .filter(|_| self.reading() == Some(reading) && self.usage.lock().unwrap().near_limit())
            .and_then(|(page, offers)| {
                page.cleanup(&node, self.chat, &self.package, self.format, offers, || {
                    self.reading() == Some(reading)
                })
                .ok()
            })
            .filter(|plan| !plan.entries.is_empty());
        // If the caller goes away between turns, the unsigned press ends here.
        loop {
            let Ok(place) = node.inputs.reserve().await else {
                return refuse(AppRefuse::Unavailable);
            };
            let reserved = self.rate.lock().unwrap().reserve(Instant::now());
            // The writer settles the reservation even if the caller goes away.
            // Never renew a cleanup plan, even if the count must be refreshed.
            let grant = self.clone();
            let plan = plan.take();
            // A recount never renews the displayed page's authority.
            let page_stamp = save.page.clone();
            let turn = node
                .input_at(place, move |s| {
                    grant.turn(s, reading, request, plan, page_stamp.as_ref(), reserved)
                })
                .await?;
            match turn {
                Turn::Answer(result, root, cleaned) => return Ok((result, root, cleaned)),
                Turn::Recount(same) => {
                    if self.count(&node, reading).is_err() {
                        return refuse(AppRefuse::Unavailable);
                    }
                    request = same;
                }
            }
        }
    }

    fn turn(
        self: &Arc<Self>,
        s: &mut State,
        reading: u64,
        request: CommandRequest<AppCommand>,
        plan: Option<app_reader::pool::Plan>,
        page_stamp: Option<&Stamp>,
        reserved: Result<(), AppRefuse>,
    ) -> Result<Turn> {
        let mut refused = Vec::new();
        let mut cleaned = false;
        // Only a different history can send this press back. None
        // means an impossible credit; keep that refusal definitive.
        let usage = self.usage.lock().unwrap();
        let counted = usage.counted;
        let near = usage.near_limit();
        drop(usage);
        let stale = counted.is_some_and(|token| token != s.store.app_history_token(self.chat));
        let plan = plan.filter(|p| {
            near && !stale && reserved.is_ok() && p.current(s, self.chat).unwrap_or(false)
        });
        let result = (|| {
            if stale || plan.is_some() || page_stamp.is_some() {
                // Check the receipt before recounting, erasing or
                // rejecting a page changed by the original save.
                // Without a grant T2 can only recover an old answer.
                let (outcome, _) = s.command_from::<AppFeature>(&request, &[], None)?;
                if stale || !matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess)) {
                    return Ok((outcome, None));
                }
                if let Some(stamp) = page_stamp {
                    if !self.active(s, reading) || !s.can_save(self.chat)? {
                        return Ok((outcome, None));
                    }
                    if !stamp.current(s, &self.node, self.chat, &self.package)? {
                        return Ok((
                            CommandOutcome::Refused(CommandRefusal::Feature(
                                AppRefuse::Unavailable,
                            )),
                            None,
                        ));
                    }
                }
            }
            let kind = page_stamp.map_or(readers::ReaderKind::Records, |stamp| stamp.warning);
            if let Some(plan) = plan
                && self.keeps_originals(s, &request.command.action, &plan)?
            {
                if request.command.action.starts() && s.reader_warning(self.chat, kind)?.ask() {
                    return Ok((
                        CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Readers)),
                        None,
                    ));
                }
                // The save owns the first place. Never spend it on upkeep.
                let extra = self.rate.lock().unwrap().reserve(Instant::now());
                if extra.is_ok() {
                    let mut erase = request.clone();
                    erase.action_id = format!("cleanup:{}", request.action_id);
                    let bytes = plan.entries.iter().map(|(_, size)| *size).sum::<usize>();
                    erase.command.action =
                        AppAction::Erase(plan.entries.into_iter().map(|(id, _)| id).collect());
                    let result = self.write(s, &erase, extra, reading, Write::Automatic);
                    cleaned = matches!(&result, Ok((CommandOutcome::Done { .. }, _)));
                    let charge = result.as_ref().ok().and_then(|(_, charge)| *charge);
                    self.finish(charge, s.store.app_history_token(self.chat));
                    if let Some(charge) = charge {
                        ensure!(charge.removed == u64::try_from(bytes)?, "App space changed");
                    }
                    let (outcome, _) = result?;
                    if matches!(
                        outcome,
                        CommandOutcome::Refused(
                            CommandRefusal::StoreError(_) | CommandRefusal::DiskFull
                        )
                    ) {
                        return Ok((outcome, None));
                    }
                }
            }
            self.write(
                s,
                &request,
                reserved,
                reading,
                Write::Requested(&mut refused, kind),
            )
        })();
        if reserved.is_ok() {
            let bytes = result.as_ref().ok().and_then(|(_, bytes)| *bytes);
            self.finish(bytes, s.store.app_history_token(self.chat));
        }
        // Preserve the first receipt even when the second command or
        // the lookup of its original cannot return an answer.
        let failed = |error: anyhow::Error| {
            if cleaned {
                error.context(CleanupCommitted)
            } else {
                error
            }
        };
        let (mut outcome, _) = s.checked(result).map_err(failed)?;
        if stale
            && matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess))
            && self.active(s, reading)
            && s.can_save(self.chat)?
        {
            if matches!(
                s.worker.chat_status(&s.store, self.chat)?,
                ChatStatus::Ready { .. }
            ) {
                return Ok(Turn::Recount(request));
            }
            outcome = CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Unavailable));
        }
        let mut started = None;
        if request.command.action.starts()
            && let CommandOutcome::Done {
                device, event_id, ..
            } = outcome
            && self.active(s, reading)
        {
            let audience = self.chat;
            let read = s.store.sync().map_err(failed)?;
            if read.trust().rights(s.local, audience).reads {
                let winner = read.winner(audience, device, event_id);
                started = s.checked(winner).map_err(failed)?.map(|hash| Root {
                    audience,
                    device,
                    event: event_id,
                    hash,
                });
            }
        }
        Ok(Turn::Answer(Cleanup { outcome, refused }, started, cleaned))
    }

    // The record transaction resolves the originals again after cleanup.
    // Before spending a separate commit, check that each is still an
    // exact original and that this erase cannot invalidate the press.
    fn keeps_originals(
        &self,
        s: &mut State,
        action: &AppAction,
        plan: &app_reader::pool::Plan,
    ) -> Result<bool> {
        let AppAction::Record { root, links, .. } = action else {
            return Ok(false);
        };
        if root.is_some_and(|id| links.contains(&id)) {
            return Ok(false);
        }
        for &id in root.iter().chain(links) {
            if id.audience != self.chat
                || plan.entries.iter().any(|(target, _)| *target == id)
                || s.store.sync()?.winner(self.chat, id.device, id.event)? != Some(id.hash)
            {
                return Ok(false);
            }
            let key = lalia_contract::default_item_key(id.device, id.event);
            let (page, whole) =
                s.window_page::<AppFeature>(self.chat, Some(&key), WindowPart::Newest, 1)?;
            let [lalia_contract::WindowRow::Item { view, .. }] = page.rows.as_slice() else {
                return Ok(false);
            };
            let Ok(item) = lalia_proto::wire::decode::<crate::AppItem>(&view.data) else {
                return Ok(false);
            };
            if !whole
                || item.root.is_some()
                || item.package.as_slice() != self.package
                || (Some(id) == *root && item.format != self.format)
                || item
                    .body
                    .as_ref()
                    .and_then(|b| app_reader::Body::read(b))
                    .is_none()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn write(
        self: &Arc<Self>,
        s: &mut State,
        request: &CommandRequest<AppCommand>,
        reserved: Result<(), AppRefuse>,
        reading: u64,
        write: Write<'_>,
    ) -> Result<(CommandOutcome<AppRefuse>, Option<Charge>)> {
        // This lock is the writer's. Authority changes and revoke take it
        // too. An expired generation can only recover a receipt.
        let current = self.active(s, reading)
            && request.chat == self.chat
            && request.command.package == self.package
            && request.command.format == self.format
            && s.can_save(self.chat)?;
        // A reader can join between the displayed action and its turn on
        // the writer. Ask in the new frame; an earlier receipt still wins.
        // Format numbers are scoped to a package. Only the native dated
        // editor supplies a dated stamp.
        let kind = match &write {
            Write::Requested(_, kind) => *kind,
            Write::Automatic => readers::ReaderKind::Records,
        };
        let warn =
            current && request.command.action.starts() && s.reader_warning(self.chat, kind)?.ask();
        let usage = self.usage.lock().unwrap();
        // A preceding erase may have made room since this reservation.
        let mut reserved = if usage.counted != Some(s.store.app_history_token(self.chat)) {
            Err(AppRefuse::Unavailable)
        } else if warn {
            Err(AppRefuse::Readers)
        } else if usage.used >= usage.limits.bytes
            && !matches!(request.command.action, AppAction::Erase(_))
        {
            Err(AppRefuse::Full)
        } else {
            reserved
        };
        let used = usage.used;
        let limit = usage.limits.bytes;
        drop(usage);
        let mut removed = 0;
        let mut refused = Vec::new();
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
        // Only an explicit request can spend spare bytes on an erase.
        // Automatic cleanup must shrink the pool even below the limit.
        let remaining = match used.checked_sub(removed) {
            Some(_) if matches!(write, Write::Automatic) || used >= limit => {
                removed.saturating_sub(1)
            }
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
            if let Write::Requested(report, _) = write {
                *report = refused;
            }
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
        /// Test actors supply exact original IDs without opening a page.
        /// The writer resolves them and checks the grant as for a visible save.
        pub async fn click_at(
            self: &Arc<Self>,
            reading: u64,
            action_id: String,
            action: AppAction,
        ) -> Result<(CommandOutcome<AppRefuse>, Option<Root>)> {
            ensure!(
                matches!(action, AppAction::Record { .. }),
                "Expected a record"
            );
            let (result, root, _) = self
                .submit(reading, action_id, action, Save::default())
                .await?;
            Ok((result.outcome, root))
        }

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
    use crate::sync::{
        input_tests::{self, original},
        relays::tests::peers,
    };

    async fn installed(path: &std::path::Path) -> (Arc<Node>, Arc<Grant>) {
        let node = input_tests::open(path).await;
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
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, [[7; 32].as_slice(), b"board"].concat(), 1)
            .unwrap();
        (node, grant)
    }

    async fn start(grant: &Arc<Grant>, id: &str) -> Root {
        let (outcome, root) = grant
            .click_at(grant.reading().unwrap(), id.into(), original())
            .await
            .unwrap();
        assert!(
            matches!(
                outcome,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "{outcome:?}"
        );
        root.unwrap()
    }

    fn check_charges(node: &Node, grant: &Grant, saves: usize) {
        let actual = node.app_space(grant.chat, &grant.package, false).unwrap().0;
        assert_eq!(grant.used_bytes(), actual);
        let rate = grant.rate.lock().unwrap();
        assert_eq!(rate.pending, 0);
        assert_eq!(rate.saved.len(), saves);
    }

    #[test]
    fn a_roster_can_arrive_while_granting_a_writer() {
        let run = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (node, grant) = run.block_on(installed(&dir.path().join("store.db")));
        let chat = grant.chat;
        let package = grant.package.clone();
        drop(grant);
        for (version, allowed) in [(2, true), (3, false)] {
            let watch = node.watch_access().unwrap();
            // Publish after the snapshot closes, before the count takes
            // the state lock again. Only the second publication bars us.
            let publish = || {
                let readers: &[u8] = if allowed { &[1] } else { &[] };
                let roster = peers::roster(version, &[(1, true)], readers);
                run.block_on(node.apply_roster(roster)).unwrap();
            };
            let first = watch.grant_with(chat, package.clone(), 1, Limits::DEFAULT, Some(publish));
            let reason = if allowed {
                "Channel changed"
            } else {
                "App permission changed"
            };
            assert_eq!(first.err().unwrap().to_string(), reason);
            assert!(!watch.current());
            assert!(watch.trust.has_changed().unwrap());
            {
                let state = node.state.lock().unwrap();
                assert!(!state.stopped);
                assert_eq!(state.can_save(chat).unwrap(), allowed);
            }
            let fresh = node.watch_access().unwrap();
            let second = fresh.grant_app(chat, package.clone(), 1);
            assert!(fresh.current());
            if allowed {
                let writer = second.unwrap();
                assert_eq!(writer.reading(), Some(0));
                let other = fresh.grant_app(chat, package.clone(), 1);
                assert_eq!(
                    other.err().unwrap().to_string(),
                    "A permission is already active."
                );
            } else {
                assert_eq!(
                    second.err().unwrap().to_string(),
                    "Cannot save in this channel."
                );
            }
        }
        run.block_on(node.shutdown()).unwrap();
    }

    #[tokio::test]
    async fn a_press_queued_behind_an_erase_spends_one_place() {
        let dir = tempfile::tempdir().unwrap();
        let (node, grant) = installed(&dir.path().join("store.db")).await;
        let root = start(&grant, "old").await;
        let queued = grant.clone();
        let reading = grant.reading().unwrap();
        // Queue both before the node thread gets its next writer turn.
        let (erase, save) = node
            .tasks
            .node(async move {
                tokio::join!(
                    biased;
                    queued.erase_at(reading, "erase".into(), vec![root]),
                    queued.click_at(reading, "new".into(), original()),
                )
            })
            .await
            .unwrap();
        assert!(matches!(
            erase.unwrap().outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(node.record(root.audience, root.hash).unwrap().is_none());
        let (answer, created) = save.unwrap();
        assert!(
            matches!(
                answer,
                CommandOutcome::Done {
                    replayed: false,
                    ..
                }
            ),
            "{answer:?}"
        );
        let (again, replay) = grant
            .click_at(reading, "new".into(), original())
            .await
            .unwrap();
        assert!(matches!(again, CommandOutcome::Done { replayed: true, .. }));
        assert!(created.is_some());
        assert_eq!(replay, created);
        check_charges(&node, &grant, 3);
        // Starting full is different: the reservation must not lock in
        // Full when the preceding erase frees enough for this press.
        let mut batch = Vec::new();
        for id in ["one", "two", "three", "four"] {
            batch.push(start(&grant, id).await);
        }
        let bytes = grant.used_bytes();
        grant.revoke().unwrap();
        let grant = node
            .watch_access()
            .unwrap()
            .grant_limited(grant.chat, grant.package.clone(), 1, Limits { bytes })
            .unwrap();
        let queued = grant.clone();
        let reading = grant.reading().unwrap();
        let (erase, save) = node
            .tasks
            .node(async move {
                tokio::join!(
                    biased;
                    queued.erase_at(reading, "free".into(), batch),
                    queued.click_at(reading, "fits".into(), original()),
                )
            })
            .await
            .unwrap();
        assert!(matches!(
            erase.unwrap().outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(matches!(
            save.unwrap().0,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        assert!(grant.used_bytes() < bytes);
        // Regranting at the lower byte limit retains all seven earlier
        // commits in this minute, in addition to the erase and save.
        check_charges(&node, &grant, 9);
        node.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_restored_local_record_can_fill_the_allowance_of_a_queued_press() {
        use lalia_core::sync::{Incoming, Plaintext};
        use lalia_proto::roster::{RosterBody, sign_roster};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let copy = dir.path().join("copy.db");
        let (node, grant) = installed(&path).await;
        let first = start(&grant, "first").await;
        let chat = first.audience;
        let package = grant.package.clone();
        let before = grant.used_bytes();
        node.shutdown().await.unwrap();
        drop(grant);
        drop(node);
        std::fs::copy(&path, &copy).unwrap();
        let node = input_tests::open(&path).await;
        let grant = node
            .watch_access()
            .unwrap()
            .grant_app(chat, package.clone(), 1)
            .unwrap();
        let restored = start(&grant, "missing").await;
        let bytes = grant.used_bytes();
        assert!(bytes > before);
        let envelope = node
            .state
            .lock()
            .unwrap()
            .check_winner(chat, restored.device, restored.event)
            .unwrap()
            .unwrap();
        node.shutdown().await.unwrap();
        drop(grant);
        drop(node);

        let node = input_tests::open(&copy).await;
        let grant = node
            .watch_access()
            .unwrap()
            .grant_limited(chat, package, 1, Limits { bytes })
            .unwrap();
        assert_eq!(grant.used_bytes(), before);
        let caller = node.clone();
        let queued = grant.clone();
        let reading = grant.reading().unwrap();
        // While the count is stale, archive the channel for one writer
        // turn. A repeated press would arrive after it reopened.
        let roster = |version| peers::roster(version, &[(1, true)], &[1]);
        let mut body: RosterBody = lalia_proto::wire::decode(&roster(2).payload).unwrap();
        body.audiences[0].archived = Some(true);
        let archived = sign_roster(&peers::key(peers::SERVICE), &body).unwrap();
        let (delivery, replay, archive, blocked, reopen, press) = node
            .tasks
            .node(async move {
                tokio::join!(
                    biased;
                    caller.input(move |s| {
                        let plaintext = State::decrypt(s.keys()?.as_deref(), &envelope)?;
                        ensure!(matches!(plaintext, Plaintext::Opened(_)), "missing sender key");
                        s.apply(Action::Record {
                            audience: chat,
                            records: vec![Incoming { envelope, plaintext: Some(plaintext) }],
                            origin: None,
                        })?;
                        Ok(())
                    }),
                    queued.click_at(reading, "first".into(), original()),
                    caller.apply_roster(archived),
                    queued.click_at(reading, "blocked".into(), original()),
                    caller.apply_roster(roster(3)),
                    queued.click_at(reading, "new".into(), original()),
                )
            })
            .await
            .unwrap();
        delivery.unwrap();
        archive.unwrap();
        reopen.unwrap();
        assert_eq!(grant.reading(), Some(reading));
        assert_eq!(
            blocked.unwrap().0,
            CommandOutcome::Refused(CommandRefusal::NoAccess)
        );
        let (receipt, recovered) = replay.unwrap();
        assert!(matches!(
            receipt,
            CommandOutcome::Done { replayed: true, .. }
        ));
        assert_eq!(recovered, Some(first));
        assert!(node.record(chat, restored.hash).unwrap().is_some());
        assert_eq!(
            node.app_space(chat, &grant.package, false).unwrap().0,
            bytes
        );
        assert_eq!(
            press.unwrap().0,
            CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
        );
        check_charges(&node, &grant, 0);
        grant.allow_more(Limits::DEFAULT).unwrap();
        let (saved, _) = grant
            .click_at(reading, "again".into(), original())
            .await
            .unwrap();
        assert!(matches!(
            saved,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ));
        check_charges(&node, &grant, 1);
        node.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn impossible_cleanup_credit_requires_a_fresh_count() {
        let dir = tempfile::tempdir().unwrap();
        let (node, grant) = installed(&dir.path().join("store.db")).await;
        let chat = grant.chat;
        let package = grant.package.clone();
        let reading = grant.reading().unwrap();
        let root = start(&grant, "start").await;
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
        for pending in [0, 1, 119] {
            for ns in [59_999_999_999, 60_000_000_000, 60_000_000_001] {
                let mut rate = Rate {
                    saved: VecDeque::from(vec![start; 119 - pending]),
                    pending,
                };
                assert_eq!(rate.reserve(start), Ok(()));
                assert_eq!(rate.reserve(start), Err(AppRefuse::Limited));
                let expired = ns >= 60_000_000_000;
                let result = rate.reserve(start + Duration::from_nanos(ns));
                assert_eq!(result.is_ok(), expired && pending < 119);
                assert_eq!(rate.saved.len(), if expired { 0 } else { 119 - pending });
                assert_eq!(rate.pending, pending + 1 + usize::from(result.is_ok()));
            }
        }
    }

    #[test]
    fn cleanup_starts_at_four_fifths_rounded_up() {
        assert_eq!(Limits::DEFAULT.bytes, 50_000_000);
        for (bytes, threshold) in [(50_000_000, 40_000_000), (50_000_001, 40_000_001)] {
            for used in [threshold - 1, threshold, threshold + 1] {
                let usage = Usage {
                    limits: Limits { bytes },
                    counted: Some(0),
                    used,
                    commits: 0,
                };
                assert_eq!(usage.near_limit(), used >= threshold);
            }
        }
    }

    #[tokio::test]
    async fn signed_record_must_fit_the_remaining_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (node, first) = installed(&dir.path().join("store.db")).await;
        start(&first, "measure").await;
        let size = first.used_bytes();
        check_charges(&node, &first, 1);
        for (publisher, bytes) in [(8, size - 1), (9, size), (10, size + 1)] {
            let mut package = first.package.clone();
            package[0] = publisher;
            let grant = node
                .watch_access()
                .unwrap()
                .grant_limited(first.chat, package, 1, Limits { bytes })
                .unwrap();
            let (answer, root) = grant
                .click_at(
                    grant.reading().unwrap(),
                    format!("save-{publisher}"),
                    original(),
                )
                .await
                .unwrap();
            if bytes < size {
                assert_eq!(
                    answer,
                    CommandOutcome::Refused(CommandRefusal::Feature(AppRefuse::Full))
                );
                assert!(root.is_none());
                check_charges(&node, &grant, 0);
            } else {
                assert!(root.is_some(), "{answer:?}");
                assert_eq!(grant.used_bytes(), size);
                check_charges(&node, &grant, 1);
            }
        }
        node.shutdown().await.unwrap();
    }
}
