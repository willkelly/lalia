//! A dispatch runs at most one page. Only a committed cursor makes a
//! durable page complete; ordering hints are process-local.
use super::pairs::Key;
use super::*;

use lalia_contract::StoreDamageRow;
use lalia_core::StepWorkerOutcome;
use lalia_core::sync::{JobKind, Opened, Position};
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sender_keys::SenderKeyEffect;
use lalia_proto::sync::pair::Reason;
use lalia_proto::sync::retry::Retry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Attest,
    Job,
    Rebuild,
}

const CLASSES: [Class; 3] = [Class::Attest, Class::Job, Class::Rebuild];

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkItem {
    Attest(AudienceId),
    /// The unique generation index identifies the exact saved job, even
    /// when another job is due for the same audience and signer.
    Job(i64),
    /// A failed lookup before a job could be identified.
    SeekAfter(i64),
    Access(AudienceId),
    Rebuild(AudienceId),
    /// Something that the files could not save or read in the table.
    Files,
    /// A record that a walk could not open, or 0 while they cannot be read.
    Unreadable(i64),
}

#[derive(Default)]
pub(crate) struct Work {
    pub(super) notify: Arc<Notify>,
    pub(super) writers: Arc<Notify>,
    pub(super) writers_failed: bool,
    pub(super) attest: BTreeSet<AudienceId>,
    next: usize,
    generation: i64,
    pub(super) stalled: BTreeMap<WorkItem, String>,
    /// The app reads its failed windows and drafts again in its next frame.
    pub(super) read_failed: bool,
    /// A failed read and its recovery may coalesce into one state wake.
    pub(super) read_recoveries: u64,
    /// Chats whose view a failed read has rebuilt since the start. A second
    /// failure is not the view's, so it must not start another rebuild.
    pub(super) rebuilt: BTreeSet<AudienceId>,
}

impl Work {
    pub(super) fn problem(&self) -> Option<String> {
        self.stalled
            .first_key_value()
            .map(|(item, error)| format!("{item:?} stalled: {error}"))
    }
}

/// Wakes the device when only a working store is missing. A fault here must
/// not wait for the store of a peer, so each kind has its own wait. The one
/// timer takes the earlier.
pub(super) struct Timer {
    pub(super) own: Retry,
    peers: Retry,
    /// The folders of the files, which can lie on another disk.
    pub(super) folders: Retry,
    clock: Arc<dyn LinkClock>,
    wake: Arc<Notify>,
}

impl std::fmt::Debug for Timer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (own, peers, folders) = (&self.own, &self.peers, &self.folders);
        write!(f, "own {own:?}, peers {peers:?}, folders {folders:?}")
    }
}

impl Timer {
    pub(super) fn new(clock: Arc<dyn LinkClock>) -> Self {
        Self {
            own: Retry::default(),
            peers: Retry::default(),
            folders: Retry::default(),
            clock,
            wake: Arc::default(),
        }
    }

    /// Call for each item that a fault of this device stops.
    pub(super) fn fault(&mut self) {
        if self.own.fault(self.clock.now(), self.clock.jitter()) {
            self.wake.notify_one();
        }
    }

    /// Call for each pair that a fault of the peer stops.
    pub(super) fn peer_fault(&mut self) {
        if self.peers.fault(self.clock.now(), self.clock.jitter()) {
            self.wake.notify_one();
        }
    }

    /// This device's store works. That says nothing about a peer's.
    fn works(&mut self) {
        let before = self.due();
        self.own.reset();
        if self.due() != before {
            self.wake.notify_one();
        }
    }

    pub(super) fn folder_fault(&mut self) {
        if self.folders.fault(self.clock.now(), self.clock.jitter()) {
            self.wake.notify_one();
        }
    }

    /// They took something, or a person did what could help.
    pub(super) fn folders_work(&mut self) {
        if self.folders.due().is_some() {
            self.wake.notify_one();
        }
        self.folders.reset();
    }

    pub(super) fn due(&self) -> Option<u64> {
        let folders = self.folders.due();
        self.store_due().into_iter().chain(folders).min()
    }

    pub(super) fn store_due(&self) -> Option<u64> {
        let kinds = [&self.own, &self.peers];
        kinds.into_iter().filter_map(Retry::due).min()
    }
}

impl Node {
    pub(super) fn start_timer(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let Ok(state) = self.state.lock() else { return };
        let wake = state.retry.wake.clone();
        drop(state);
        let clock = self.driver.clock.clone();
        self.tasks.spawn(async move {
            loop {
                let Some(node) = weak.upgrade() else { return };
                let Ok(due) = node.state.lock().map(|s| s.retry.due()) else {
                    return;
                };
                drop(node);
                let Some(at) = due else {
                    wake.notified().await;
                    continue;
                };
                tokio::select! {
                    () = wake.notified() => continue,
                    () = clock.until(at) => {}
                }
                let Some(node) = weak.upgrade() else { return };
                let retried = node.input(|s| {
                    s.retry_due();
                    Ok(())
                });
                if retried.await.is_err() {
                    return;
                }
            }
        });
    }

    pub(super) fn start_worker(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let Ok(state) = self.state.lock() else { return };
        let notify = state.work.notify.clone();
        drop(state);
        let clock = self.driver.clock.clone();
        self.tasks.spawn(async move {
            loop {
                let Some(node) = weak.upgrade() else { return };
                let turn = {
                    let _piece = node.pause_work().await;
                    node.dispatch(None).await
                };
                drop(node);
                match turn {
                    Ok((None, due)) => {
                        let due = async {
                            match due {
                                Some(at) => clock.until(at).await,
                                None => std::future::pending().await,
                            }
                        };
                        tokio::select! {
                            () = notify.notified() => {}
                            () = due => {}
                        }
                    }
                    // The next turn waits for the writer, which runs elsewhere.
                    Ok((Some(_), _)) => {}
                    Err(error) => {
                        let Some(node) = weak.upgrade() else { return };
                        if !is_failure(&error) {
                            return;
                        }
                        tracing::error!(?error, "sync work failed");
                        if node.state.lock().is_err() || node.inputs.is_closed() {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// One piece of saved work runs at a time, and none while somebody else
    /// holds this. Whoever asks first gets it first.
    pub async fn pause_work(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.piece.lock().await
    }

    /// The class that had the turn, and when more work is due.
    pub(crate) async fn dispatch(
        &self,
        class: Option<Class>,
    ) -> Result<(Option<Class>, Option<u64>)> {
        self.input(move |s| {
            let ran = s.step(class)?;
            Ok((ran, s.worker.next_due_ms()))
        })
        .await
    }

    pub fn stalled_work(&self) -> BTreeMap<WorkItem, String> {
        let state = self.state.lock().expect("the node runs");
        state.work.stalled.clone()
    }
}

impl State {
    /// Under the writer after every commit. One that wrote nothing proves
    /// nothing about the store. Nor does one of a session that has not
    /// completed: each new session can save the same small thing again, as
    /// a refused record is, and then fail on a large one.
    #[track_caller]
    pub(super) fn saved(&mut self, wrote: bool, by: Option<Key>) {
        if wrote && by.is_some_and(|pair| self.walks(&pair)) {
            self.files.has_noted();
        } else if wrote {
            self.files.has_committed(std::panic::Location::caller());
            self.work_ready();
        }
    }

    /// The store works again, or a contact is new. So try everything that a
    /// fault of this device stopped: saved work, attestations, offers and
    /// pairs. Restart reconstructs all due work from storage.
    pub(super) fn work_ready(&mut self) {
        self.retry.works();
        self.resume();
    }

    /// No other cause came. The store may work again, so just try.
    fn retry_due(&mut self) {
        let now = self.retry.clock.now();
        let own = self.retry.own.expire(now);
        let peers = self.retry.peers.expire(now);
        if self.retry.folders.expire(now) {
            self.files.try_folders();
        }
        // The peer can have started everything again before.
        if own && !self.resume() {
            self.retry.own.reset();
        }
        if peers {
            self.retry_pairs(Reason::PeerFailed);
        }
        if own || peers {
            self.progress.send_replace(());
        }
    }

    /// Everything that a fault of this device stopped. True if anything was.
    fn resume(&mut self) -> bool {
        let writers = std::mem::take(&mut self.work.writers_failed);
        if writers {
            self.work.writers.notify_one();
        }
        let read_failed = std::mem::take(&mut self.work.read_failed);
        if read_failed {
            self.work.read_recoveries += 1;
        }
        let work = !self.work.stalled.is_empty() || read_failed;
        if work {
            let before = self.store.observe_state((self.work.problem(), read_failed));
            for item in std::mem::take(&mut self.work.stalled).into_keys() {
                self.reconcile(item);
            }
            self.store
                .finish_observation(before, (self.work.problem(), false));
            self.work.notify.notify_one();
        }
        let offers = self.lists.retry_local();
        if offers {
            self.wake_network();
        }
        let pairs = self.retry_pairs(Reason::Local);
        let released = work || offers || pairs || writers;
        // Not every commit that leads here announces itself.
        if released {
            self.progress.send_replace(());
        }
        released
    }

    /// Signed entries that a read found different from the view. True if they
    /// are intact although the view was already rebuilt: the read is then
    /// repeated, showing what is damaged.
    pub(super) fn view_damaged(
        &mut self,
        chat: AudienceId,
        rows: &[StoreDamageRow],
    ) -> Result<bool> {
        let mut intact = true;
        for row in rows {
            if let (Ok(d), Ok(e)) = (
                row.device_raw.as_slice().try_into(),
                row.event_raw.as_slice().try_into(),
            ) {
                let (device, event) = (DeviceId::from_bytes(d), EventId::from_bytes(e));
                let mut passes = 0;
                self.restage(|s| {
                    passes += 1;
                    s.check_winner(chat, device, event)
                })?;
                // A second pass follows only on a withdrawal, which also
                // folds the item again.
                intact &= passes == 1;
            }
        }
        if !intact {
            return Ok(false);
        }
        if self.work.rebuilt.contains(&chat) {
            return Ok(true);
        }
        self.store.rebuild_view(chat, self.store.view_version())?;
        self.work.rebuilt.insert(chat);
        self.reconcile(WorkItem::Rebuild(chat));
        self.work.notify.notify_one();
        Ok(false)
    }

    /// Hold one record that a walk could not open against its id, as a read
    /// does. A damaged one is marked, so that a peer gives a good copy.
    fn look_at_unreadable(&mut self) -> Result<bool> {
        let (mut after, mut waits) = (0, false);
        while self.worker.unreadable && !self.work.stalled.contains_key(&WorkItem::Unreadable(0)) {
            let next = self.store.next_unreadable(after);
            let Some(found) = next.inspect_err(|e| self.stall(WorkItem::Unreadable(0), e))? else {
                self.worker.unreadable = waits;
                break;
            };
            after = found.record;
            let item = WorkItem::Unreadable(found.record);
            if self.work.stalled.contains_key(&item) {
                waits = true;
                continue;
            }
            self.restage(|s| {
                let Some(id) = found.id else { return Ok(None) };
                s.store.sync()?.verified(found.chat, id)
            })
            .and_then(|_| self.store.looked_at(found.record))
            .inspect_err(|e| self.stall(item, e))?;
            return Ok(true);
        }
        Ok(false)
    }

    // Failure here cannot undo the committed access change or rebuild.
    pub(super) fn reconcile(&mut self, item: WorkItem) {
        // A previously failed handoff can also appear in this commit's
        // changed audiences. Give it only one attempt per commit.
        if self.work.stalled.contains_key(&item) {
            return;
        }
        let result = match item {
            WorkItem::Access(a) => self.worker.on_access_change(&self.store, [a]).map(|_| ()),
            WorkItem::Rebuild(a) => {
                self.worker
                    .on_start_rebuild(&self.store, a, self.store.view_version())
            }
            WorkItem::Files => {
                self.files.go_on();
                return;
            }
            // The dispatcher picks these up again from their queues.
            WorkItem::Attest(_)
            | WorkItem::Job(_)
            | WorkItem::SeekAfter(_)
            | WorkItem::Unreadable(_) => return,
        };
        if let Err(error) = result {
            self.stall(item, &error);
        }
    }

    pub(super) fn stall(&mut self, item: WorkItem, error: &anyhow::Error) {
        let before = self.store.observe_state(self.work.problem());
        if item == WorkItem::Files {
            self.files.stop(&format!("{error:#}"));
        }
        self.work.stalled.insert(item, format!("{error:#}"));
        self.retry.fault();
        self.store.finish_observation(before, self.work.problem());
        self.progress.send_replace(());
    }

    fn step(&mut self, selected: Option<Class>) -> Result<Option<Class>> {
        let start = self.work.next;
        for offset in 0..CLASSES.len() {
            let i = (start + offset) % CLASSES.len();
            let class = CLASSES[i];
            if selected.is_some_and(|c| c != class) {
                continue;
            }
            let result = self.page(class);
            if matches!(result, Ok(false)) {
                continue;
            }
            self.work.next = (i + 1) % CLASSES.len();
            // Jobs and attestations report their commit or stall directly.
            if class == Class::Rebuild {
                self.progress.send_replace(());
            }
            return result.map(|_| Some(class));
        }
        Ok(None)
    }

    fn page(&mut self, class: Class) -> Result<bool> {
        match class {
            Class::Attest => {
                let Some(&a) = self
                    .work
                    .attest
                    .iter()
                    .find(|&&a| !self.work.stalled.contains_key(&WorkItem::Attest(a)))
                else {
                    return Ok(false);
                };
                self.attest(a)
                    .inspect_err(|e| self.stall(WorkItem::Attest(a), e))?;
                self.work.attest.remove(&a);
            }
            Class::Job => {
                let Some(position) = self.next_job()? else {
                    return Ok(false);
                };
                self.work.generation = position.generation;
                self.restage(|s| s.job(&position))
                    .with_context(|| {
                        format!(
                            "{:?} for {:?}, signer {:?}",
                            position.kind, position.audience, position.signer
                        )
                    })
                    .inspect_err(|e| self.stall(WorkItem::Job(position.generation), e))?;
            }
            Class::Rebuild => {
                if self.look_at_unreadable()? {
                    return Ok(true);
                }
                let before = self.store.changes();
                let now = self.retry.clock.now();
                let (result, _) = self.worker.step_once(&mut self.store, now);
                if matches!(
                    result,
                    StepWorkerOutcome::Progressed { .. } | StepWorkerOutcome::Finished { .. }
                ) {
                    self.saved(self.store.changes() > before, None);
                }
                return Ok(!matches!(result, StepWorkerOutcome::Idle));
            }
        }
        Ok(true)
    }

    // Seek by generation, wrapping at most once. A multi-page job cannot
    // starve a different signer.
    fn next_job(&mut self) -> Result<Option<Position>> {
        let previous = self.work.generation;
        for (mut after, end) in [(previous, i64::MAX), (0, previous)] {
            while after < end && !self.work.stalled.contains_key(&WorkItem::SeekAfter(after)) {
                let result = self.store.sync().and_then(|read| read.next_job(after));
                let Some(job) =
                    result.inspect_err(|e| self.stall(WorkItem::SeekAfter(after), e))?
                else {
                    break;
                };
                after = job.position.generation;
                if after > end {
                    break;
                }
                if !self.work.stalled.contains_key(&WorkItem::Job(after)) {
                    return Ok(Some(job.position));
                }
            }
        }
        Ok(None)
    }

    fn job(&mut self, position: &Position) -> Result<()> {
        let result = if position.kind == JobKind::Share {
            self.share(position)
        } else {
            self.advance(position)
        };
        // Damage withdrawal can replace a job. The new generation
        // gets a turn of its own; never advance its cursor here.
        if let Err(e) = &result
            && matches!(e.downcast_ref::<CommitError>(), Some(CommitError::Stale))
            && self
                .store
                .sync()?
                .job(position.kind, position.audience, position.signer)?
                .is_none_or(|j| j.position != *position)
        {
            return Ok(());
        }
        result
    }

    fn share(&mut self, position: &Position) -> Result<()> {
        let a = position.audience.context("missing share audience")?;
        let read = self.store.sync()?;
        let page = read.share(position)?;
        let mut wraps = Vec::with_capacity(page.missing.len());
        if !page.missing.is_empty() {
            let keys = self.keys()?.context("missing signing key book")?;
            for &need in &page.missing {
                wraps.push(
                    keys.share_wrap(read.trust(), a, need, self.entropy.bytes()?)
                        .map_err(|error| anyhow::anyhow!("share wrap: {error:?}"))?,
                );
            }
        }
        self.apply(Action::Share { page, wraps })?;
        Ok(())
    }

    /// Stage against this turn's committed book. Both ordinary Wraps and
    /// foreground recovery publish through Batch::install and finish_sharing.
    pub(super) fn stage_wraps(
        &self,
        plan: &mut TxPlan,
        a: AudienceId,
        wraps: Vec<SignedEnvelope>,
        reader: Option<(DeviceId, &X25519Secret)>,
    ) -> Result<(usize, bool)> {
        let read = self.store.sync()?;
        let mut keys = self.keys()?.context("no local decryption key")?;
        let keys = Arc::make_mut(&mut keys);
        let mut count = 0;
        let mut unreadable = false;
        for env in wraps {
            match keys.open_for(read.trust(), a, &env, reader) {
                SenderKeyEffect::KeyInstalled { .. } => count += 1,
                SenderKeyEffect::Rejected(reason) => {
                    unreadable = true;
                    tracing::warn!(?a, ?reason, "wrap unavailable");
                }
                SenderKeyEffect::Ignored(_) => {}
                SenderKeyEffect::EmitWrap(_)
                | SenderKeyEffect::KeyRolled { .. }
                | SenderKeyEffect::RecipientKeySkipped { .. } => {
                    bail!("unexpected wrap effect")
                }
            }
        }
        if count > 0 {
            plan.key_base = Some(read.key_base());
            plan.key_book = Some(keys.export_persisted_key_book());
        }
        Ok((count, unreadable))
    }

    fn advance(&mut self, position: &Position) -> Result<()> {
        let work = self.store.sync()?.work(position)?;
        let mut plan = TxPlan::default();
        if let Some(edit) = work.leftover {
            self.stage_leftover(
                &mut plan,
                position.audience.context("missing erase audience")?,
                edit,
            )?;
        }
        let mut opened = Vec::with_capacity(work.open.len());
        if !work.open.is_empty() {
            let keys = self.keys()?;
            for (id, env) in work.open {
                opened.push(Opened {
                    id,
                    raw_hash: *blake3::hash(env.as_bytes()).as_bytes(),
                    plaintext: Self::decrypt(keys.as_deref(), &env)?,
                });
            }
        }
        if !work.wraps.is_empty() {
            let a = position.audience.context("missing wrap audience")?;
            self.stage_wraps(&mut plan, a, work.wraps, None)?;
        }
        let seal = if work.seal.is_empty() {
            None
        } else {
            let body = HistorySealBody {
                network_id: self.network,
                audience_id: position.audience.context("missing seal audience")?,
                revoked_device: position.signer.context("missing seal target")?,
                chunk_index: None,
                sealed_entries: work.seal,
            };
            Some(sign_history_seal(&self.signing, &body)?)
        };
        plan.sync = Some(Action::Page {
            position: position.clone(),
            opened,
            seal,
        });
        let before = self.store.arrival()?;
        self.commit(plan)?;
        // What the catch-up brought can become readable here.
        if self.catch_up.runs() {
            self.catch_up.brought(before, self.store.arrival()?);
        }
        Ok(())
    }
}
