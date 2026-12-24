//! A dispatch runs at most one page. Only a committed cursor makes a
//! durable page complete; ordering hints are process-local.
use super::*;

use lalia_contract::StoreDamageRow;
use lalia_core::StepWorkerOutcome;
use lalia_core::sync::{JobKind, Opened, Position};
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sender_keys::SenderKeyEffect;

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Attest,
    Job,
    Rebuild,
}

/// How a read that met damage reads again.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Again {
    Whole,
    ShowDamaged,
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
}

#[derive(Default)]
pub(crate) struct Work {
    pub(super) notify: Arc<Notify>,
    pub(super) attest: BTreeSet<AudienceId>,
    next: usize,
    generation: i64,
    stalled: BTreeMap<WorkItem, String>,
    /// The app reads all its failed windows again in its next frame.
    pub(super) window_failed: bool,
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

impl Node {
    pub(super) fn start_worker(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let Ok(state) = self.state.lock() else { return };
        let notify = state.work.notify.clone();
        drop(state);
        let clock = self.clock.clone();
        self.tasks.spawn(async move {
            loop {
                let Some(node) = weak.upgrade() else { return };
                let turn = node.dispatch(None).await;
                drop(node);
                match turn {
                    Ok((None, due)) => {
                        lalia_core::timer::wait_until_due_or_notified(&notify, clock.as_ref(), due)
                            .await;
                    }
                    // The next turn waits for the writer, which runs elsewhere.
                    Ok((Some(_), _)) => {}
                    Err(error) => {
                        let Some(node) = weak.upgrade() else { return };
                        // A stop refuses the next turn too. That is no failure.
                        let stopped = node.state.lock().map(|s| s.stopped);
                        if matches!(stopped, Ok(true)) {
                            return;
                        }
                        tracing::error!(?error, "sync work failed");
                        if stopped.is_err() || node.inputs.is_closed() {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// The class that had the turn, and when more work is due.
    pub(crate) async fn dispatch(
        &self,
        class: Option<Class>,
    ) -> Result<(Option<Class>, Option<i64>)> {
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
    /// Under the writer on a successful commit (including authority)
    /// or a new contact. Restart reconstructs all due work from storage.
    pub(super) fn work_ready(&mut self) {
        let window_failed = std::mem::take(&mut self.work.window_failed);
        if self.work.stalled.is_empty() && !window_failed {
            return;
        }
        let before = self
            .store
            .observe_state((self.work.problem(), window_failed));
        for item in std::mem::take(&mut self.work.stalled).into_keys() {
            self.reconcile(item);
        }
        self.store
            .finish_observation(before, (self.work.problem(), false));
        self.work.notify.notify_one();
    }

    /// Signed entries that a read found different from the view. The read has
    /// to be repeated if this repaired one, or, showing what is damaged, if
    /// they are intact although the view was already rebuilt.
    pub(super) fn view_damaged(
        &mut self,
        chat: AudienceId,
        rows: &[StoreDamageRow],
    ) -> Result<Option<Again>> {
        let mut intact = true;
        let mut repaired = false;
        for row in rows {
            if let (Ok(d), Ok(e)) = (
                row.device_raw.as_slice().try_into(),
                row.event_raw.as_slice().try_into(),
            ) {
                let (device, event) = (DeviceId::from_bytes(d), EventId::from_bytes(e));
                let mut passes = 0;
                let original = self.restage(|s| {
                    passes += 1;
                    s.check_winner(chat, device, event)
                })?;
                // A second pass follows only on a withdrawal, which also
                // folds the item again.
                intact &= passes == 1;
                if let Some(original) = original {
                    repaired |= self.repair_payload(chat, event, original)?;
                }
            }
        }
        if repaired {
            return Ok(Some(Again::Whole));
        }
        if !intact {
            return Ok(None);
        }
        if self.work.rebuilt.contains(&chat) {
            return Ok(Some(Again::ShowDamaged));
        }
        self.store.rebuild_view(chat, self.store.view_version())?;
        self.work.rebuilt.insert(chat);
        self.reconcile(WorkItem::Rebuild(chat));
        self.work.notify.notify_one();
        Ok(None)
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
            // The dispatcher picks these up again from their queues.
            WorkItem::Attest(_) | WorkItem::Job(_) | WorkItem::SeekAfter(_) => return,
        };
        if let Err(error) = result {
            self.stall(item, &error);
        }
    }

    fn stall(&mut self, item: WorkItem, error: &anyhow::Error) {
        let before = self.store.observe_state(self.work.problem());
        self.work.stalled.insert(item, format!("{error:#}"));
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
                let (result, _) = self.worker.step_once(&mut self.store, self.clock.as_ref());
                if matches!(
                    result,
                    StepWorkerOutcome::Progressed { .. } | StepWorkerOutcome::Finished { .. }
                ) {
                    self.work_ready();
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
                    keys.share_wrap(read.trust(), a, need, os_bytes()?)
                        .map_err(|error| anyhow::anyhow!("share wrap: {error:?}"))?,
                );
            }
        }
        self.apply(Action::Share {
            page,
            wraps,
            received_ms: self.clock.now_ms(),
        })?;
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
            Some((
                sign_history_seal(&self.signing, &body)?,
                self.clock.now_ms(),
            ))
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
