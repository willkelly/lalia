//! State visible to a chat reader. Only the rows touched by a plan can change.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::db::{Connection, Transaction};
use anyhow::Result;
use lalia_contract::{ChatStatus, Projection, StoreDamageRow};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use tokio::sync::watch;

use crate::checkpoint::MaintenanceProblem;
use crate::rebuild::chat_run_state_conn;
use crate::store::CoreStore;
use crate::summary::UNREAD_LIMIT;
use crate::worker::StalledRun;
use crate::{FeatureRegistry, Summary};

/// An observation at the start of a serialized node mutation.
pub struct StateObservation<T> {
    revision: u64,
    before: T,
}

impl CoreStore {
    /// Grows with every row that a transaction changes, also one that is
    /// rolled back. So compare it only around a commit that succeeded.
    pub fn changes(&self) -> u64 {
        self.conn.raw().total_changes()
    }

    pub fn state_rev(&self) -> u64 {
        *self.wakes.global.state.borrow()
    }

    pub fn observe_state<T: Eq>(&self, before: T) -> StateObservation<T> {
        StateObservation {
            revision: self.state_rev(),
            before,
        }
    }

    /// A commit or worker transition within this lock already woke readers.
    /// They can see the final RAM state only once the same lock is released.
    pub fn finish_observation<T: Eq>(&self, observation: StateObservation<T>, after: T) {
        if self.state_rev() == observation.revision {
            self.wakes.global.publish_change(observation.before, after);
        }
    }

    /// Latest failure of store maintenance, cleared on recovery.
    pub fn maintenance_problem(&self) -> Option<MaintenanceProblem> {
        self.wakes
            .global
            .maintenance
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

pub(crate) fn is_readable(db: &Connection, chat: AudienceId) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_access WHERE chat=?1)",
        [chat.as_bytes()],
        |r| r.get(0),
    )?)
}

pub(crate) fn chat_status(
    db: &Connection,
    chat: AudienceId,
    version: u32,
    stalled: Option<&StalledRun>,
) -> Result<ChatStatus> {
    if !is_readable(db, chat)? {
        return Ok(ChatStatus::Denied);
    }
    if crate::sync::erasing(db, chat)? {
        return Ok(ChatStatus::Preparing {
            version,
            next_nr: 1,
            done: 0,
            total: 1,
        });
    }
    let run = chat_run_state_conn(db, chat)?;
    if let Some(rs) = run
        && let Some(next_nr) = rs.next
    {
        let version = rs.version;
        let done = rs.done_rows;
        let total = rs.total_rows;
        let status = match stalled {
            Some(st) => ChatStatus::Stalled {
                version,
                next_nr,
                done,
                total,
                error: st.error.clone(),
            },
            None => ChatStatus::Preparing {
                version,
                next_nr,
                done,
                total,
            },
        };
        Ok(status)
    } else {
        let version = run.map_or(version, |rs| rs.version);
        Ok(ChatStatus::Ready { version })
    }
}

fn summary(db: &Connection, registry: &FeatureRegistry, chat: AudienceId) -> Result<Summary> {
    // Preparing and Stalled both have an unknown count. Their progress
    // and the view version are independent of settings.
    Summary::read(
        db,
        registry,
        chat,
        &chat_status(db, chat, 0, None)?,
        UNREAD_LIMIT,
    )
}

// next_nr is an internal seek cursor. A pending page may have advanced it
// without changing the progress a reader sees.
fn same_status(before: &ChatStatus, after: &ChatStatus) -> bool {
    if let (
        ChatStatus::Preparing {
            version,
            done,
            total,
            ..
        },
        ChatStatus::Preparing {
            version: v,
            done: d,
            total: t,
            ..
        },
    ) = (before, after)
    {
        return (version, done, total) == (v, d, t);
    }
    before == after
}

/// One winning change to a counted message. The first number keeps an
/// announcement open across further corrections that still name the reader.
pub struct Edit {
    pub first: i64,
    pub post: i64,
    pub place: i64,
    pub after: Option<Vec<u8>>,
    pub creator: AuthorId,
    pub version: i64,
    writer: DeviceId,
    count: i64,
    added: bool,
}

type Edits = BTreeMap<AudienceId, BTreeMap<Vec<u8>, Edit>>;

struct Pending {
    post: i64,
    version: i64,
    writer: DeviceId,
    count: i64,
}

impl CoreStore {
    /// Only an app reads announcements. House can be named too.
    pub fn watch_edits(&mut self) {
        self.wakes.watch_edits = true;
    }

    pub fn seen_token(&self) -> u64 {
        self.wakes.seen
    }

    /// No writer mark rises. A report for an older version is harmless.
    pub fn seen_edits(&mut self, rows: Vec<(AudienceId, Vec<u8>, i64)>) {
        let before = self.wakes.seen;
        for (chat, key, version) in rows {
            if let Some(pending) = self.wakes.pending.get_mut(&chat)
                && pending.get(&key).is_some_and(|e| e.version == version)
            {
                pending.remove(&key);
                if let Some(open) = self.wakes.edits.get_mut().get_mut(&chat) {
                    open.remove(&key);
                }
                self.wakes.seen = self.wakes.seen.wrapping_add(1);
            }
        }
        self.wakes.global.publish_change(before, self.wakes.seen);
    }

    /// Writer and count of each post with an unseen addition, including
    /// those whose announcement has already been dismissed.
    pub fn pending_edits(&self, chat: AudienceId) -> impl Iterator<Item = (DeviceId, i64)> + '_ {
        self.wakes
            .pending
            .get(&chat)
            .into_iter()
            .flat_map(|p| p.values())
            .map(|p| (p.writer, p.count))
    }

    /// The frame acknowledges only decisions it has already made. Keep
    /// their open announcements until a removal or the app dismisses them.
    pub fn recent_edits(
        &self,
        chat: AudienceId,
        above: i64,
        open: &BTreeSet<i64>,
        mut each: impl FnMut(&[u8], &Edit) -> Result<()>,
    ) -> Result<()> {
        if let Some(edits) = self.wakes.edits.borrow_mut().get_mut(&chat) {
            edits.retain(|_, e| e.post.max(e.version) > above || open.contains(&e.first));
            for (key, edit) in edits {
                each(key, edit)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Changes {
    before: BTreeMap<AudienceId, ChatStatus>,
    summaries: BTreeMap<AudienceId, Summary>,
    /// Whether the read marks were readable before. All counts follow it.
    marks: Option<bool>,
    pub(crate) marks_changed: bool,
    pub(crate) listed: Option<BTreeSet<AudienceId>>,
    pub(crate) personal: Option<AudienceId>,
    version: u32,
    registry: FeatureRegistry,
    global: bool,
    rows: BTreeSet<AudienceId>,
    /// New ordinary entries can be read by number without rereading old rows.
    arrivals: BTreeSet<AudienceId>,
    replaced: BTreeSet<AudienceId>,
    // Only a change to our own winners can affect a grant's running sum.
    // A delivery receipt or another person's edits can change the timeline.
    pub(crate) app_history: BTreeSet<AudienceId>,
    pub(crate) erased: BTreeSet<(AudienceId, u32, Vec<u8>)>,
    notices: BTreeSet<(AudienceId, i64)>,
    pub(crate) lifecycle: BTreeSet<AudienceId>,
    repaired: BTreeSet<Identity>,
    // A verified read can change even if the saved row stays byte-for-byte the same.
    recheck: BTreeSet<AudienceId>,
    pub(crate) damage: Vec<StoreDamageRow>,
    /// A row of `files` changed.
    pub(crate) files: bool,
    pub(crate) writers: crate::writer_names::Report,
    pub(crate) watch_edits: bool,
    pub(crate) damaged_message: Option<(AudienceId, Vec<u8>, i64)>,
    edits: Vec<(AudienceId, Vec<u8>, Option<Edit>)>,
    earlier: Vec<(AudienceId, Vec<u8>, i64)>,
    /// The command took its numbered drafts. Forget their originals only
    /// after SQLite has saved the message.
    pub(crate) took_drafts: bool,
}

impl Changes {
    pub(crate) fn edited(
        &mut self,
        chat: AudienceId,
        key: &[u8],
        shown: Option<&Projection>,
        arrived: i64,
        added: impl FnOnce(i64, (usize, AuthorId)) -> Result<bool>,
    ) -> Result<()> {
        let candidate = shown.and_then(|p| {
            let recipients = p.recipients?;
            let count = p.view.count?;
            let post = p.view.unread;
            (post > 0 && recipients.named && !recipients.original).then_some((p, recipients, count))
        });
        let edit = if let Some((p, recipients, count)) = candidate {
            let post = p.view.unread;
            if post.max(recipients.version) <= arrived {
                // A departure can expose an older winner. It can inherit
                // a pending read, but cannot start a new one or call again.
                self.earlier.push((chat, key.to_vec(), recipients.version));
                return Ok(());
            }
            Some(Edit {
                first: recipients.version,
                post,
                place: p.view.stamp,
                after: p.view.after.clone(),
                creator: recipients.creator,
                version: recipients.version,
                writer: p.primary.device,
                count,
                added: post > arrived || added(post, (recipients.role, recipients.creator))?,
            })
        } else {
            None
        };
        self.edits.push((chat, key.to_vec(), edit));
        Ok(())
    }

    pub(crate) fn new(version: u32, registry: &FeatureRegistry) -> Self {
        Self {
            version,
            registry: registry.clone(),
            ..Self::default()
        }
    }

    pub(crate) fn version(&self) -> u32 {
        self.version
    }

    pub(crate) fn capture(&mut self, db: &Connection, chat: AudienceId) -> Result<()> {
        if self.marks.is_none() {
            self.marks = Some(crate::summary::marks_ready(db)?);
        }
        if let std::collections::btree_map::Entry::Vacant(e) = self.before.entry(chat) {
            // A plan cannot change the in-memory stall reason or deadline. Its progress
            // comes from the same run row in Preparing and Stalled.
            e.insert(chat_status(db, chat, self.version, None)?);
        }
        Ok(())
    }

    pub(crate) fn capture_summary(&mut self, db: &Connection, chat: AudienceId) -> Result<()> {
        if let std::collections::btree_map::Entry::Vacant(e) = self.summaries.entry(chat)
            && db
                .prepare("SELECT 1 FROM listed_chats WHERE chat=?1")?
                .exists([chat.as_bytes()])?
        {
            e.insert(summary(db, &self.registry, chat)?);
        }
        Ok(())
    }

    pub(crate) fn capture_effects(&mut self, db: &Connection, source: AudienceId) -> Result<()> {
        let mut stmt = db.prepare(
            "SELECT DISTINCT effect_chat FROM items WHERE chat=(SELECT short FROM names WHERE id=?1) AND effect_chat IS NOT NULL",
        )?;
        for target in stmt.query_map([source.as_bytes()], |r| {
            r.get(0).map(AudienceId::from_bytes)
        })? {
            self.capture_summary(db, target?)?;
        }
        Ok(())
    }

    /// An otherwise identical shown row becomes readable when its failed
    /// primary verification is repaired. Hidden rows have no such dependency.
    pub(crate) fn shown_row(
        &mut self,
        chat: AudienceId,
        primary: lalia_contract::Primary,
        changed: bool,
    ) {
        if changed
            || (!self.repaired.is_empty()
                && self
                    .repaired
                    .contains(&identity(chat, primary.device, primary.event)))
        {
            self.rows.insert(chat);
        }
    }

    pub(crate) fn removed_row(&mut self, chat: AudienceId) {
        self.rows.insert(chat);
    }

    pub(crate) fn arrived(&mut self, chat: AudienceId) {
        self.arrivals.insert(chat);
    }

    pub(crate) fn replaced(&mut self, chat: AudienceId) {
        self.replaced.insert(chat);
    }

    pub(crate) fn writer(
        &mut self,
        chat: AudienceId,
        feature: lalia_proto::sync_gate::FeatureLabel,
        item: &[u8],
        view: Option<&lalia_contract::ItemRowView>,
    ) {
        self.writers.item(&self.registry, chat, feature, item, view);
    }

    pub(crate) fn channels_changed(&mut self) {
        self.global = true;
    }

    pub(crate) fn verified(
        &mut self,
        wakes: &mut Wakes,
        chat: AudienceId,
        device: DeviceId,
        event: EventId,
        repaired_in_place: bool,
    ) {
        if repaired_in_place && self.watch_edits {
            self.recheck.insert(chat);
        }
        // During a walk the page ends at an unreadable primary without
        // reporting damage. Its repair can extend the page without an arrival.
        let preparing = repaired_in_place
            && matches!(self.before.get(&chat), Some(ChatStatus::Preparing { .. }));
        let damage = wakes.integrity.get_mut().unwrap_or_else(|e| e.into_inner());
        if !preparing && damage.is_empty() {
            return;
        }
        let key = identity(chat, device, event);
        if preparing || damage.contains_key(&key) {
            self.repaired.insert(key);
        }
    }

    // Each notice has an immutable, unique nr. An insertion and deletion
    // of the same notice in one batch cancel out.
    pub(crate) fn notice_changed(&mut self, chat: AudienceId, nr: i64) {
        if !self.notices.insert((chat, nr)) {
            self.notices.remove(&(chat, nr));
        }
    }

    /// Compare the final projection while the transaction is open. Publish
    /// exactly once and only after the commit succeeds.
    pub(crate) fn commit(
        mut self,
        tx: Transaction<'_>,
        wakes: &mut Wakes,
        commit: &mut crate::fault::Commit,
    ) -> Result<BTreeSet<AudienceId>> {
        self.app_history.extend(&self.lifecycle);
        let mut changed = self.lifecycle;
        for (chat, before) in self.summaries {
            self.global |= before != summary(&tx, &self.registry, chat)?;
        }
        if let Some(before) = self.marks
            && before != crate::summary::marks_ready(&tx)?
        {
            // Every readable chat turns between a number and "unknown".
            for chat in crate::summary::listed(&tx)? {
                let status = chat_status(&tx, chat, 0, None)?;
                self.global |= matches!(status, ChatStatus::Ready { .. });
            }
        }
        self.rows
            .extend(self.notices.into_iter().map(|(chat, _)| chat));
        let mut only_arrivals = BTreeSet::new();
        for (chat, before) in self.before {
            let after = chat_status(&tx, chat, self.version, None)?;
            let ready = matches!(after, ChatStatus::Ready { .. });
            if changed.contains(&chat) || ready != matches!(before, ChatStatus::Ready { .. }) {
                self.writers.reset.insert(chat, ready);
            }
            let arrival = self.arrivals.contains(&chat);
            let transition = !same_status(&before, &after);
            if transition {
                self.app_history.insert(chat);
                if ready && chat.is_channel_id() {
                    self.global |= crate::sync::channel_ready(&tx, chat)?;
                }
            }
            if transition || !matches!(after, ChatStatus::Denied) && self.rows.contains(&chat) {
                changed.insert(chat);
            } else if arrival && !matches!(after, ChatStatus::Denied) {
                let first_change = changed.insert(chat);
                if first_change && ready && !self.replaced.contains(&chat) {
                    only_arrivals.insert(chat);
                }
            }
        }
        // Marking a record leaves the saved row in place until refold.
        // Withdraw only a call which depends on that very entry.
        if let Some((chat, key, nr)) = self.damaged_message {
            self.recheck.insert(chat);
            if let Some(p) = wakes.pending.get(&chat).and_then(|all| all.get(&key))
                && (p.post == nr || p.version == nr)
            {
                self.edits.push((chat, key, None));
            }
        }
        commit.check()?;
        wakes.commit(tx)?;
        if self.marks_changed {
            // A comparison can finish without writing any rows. Invalidate
            // unread mention searches as well as the list of chats.
            wakes.seen = wakes.seen.wrapping_add(1);
            self.global = true;
        }
        for chat in self.app_history {
            wakes.app_history_changed(chat);
        }
        let edits = wakes.edits.get_mut();
        for chat in self.writers.reset.keys() {
            edits.remove(chat);
            wakes.pending.remove(chat);
        }
        wakes.writers.get_mut().committed(self.writers);
        if let Some(listed) = self.listed {
            self.global |= listed != wakes.listed;
            wakes.listed = listed;
            edits.retain(|a, _| wakes.listed.contains(a));
            wakes.pending.retain(|a, _| wakes.listed.contains(a));
        }
        for (chat, key, version) in self.earlier {
            if let Some(pending) = wakes.pending.get_mut(&chat).and_then(|p| p.get_mut(&key)) {
                pending.version = version;
            }
        }
        for (chat, key, edit) in self.edits {
            if let Some(mut edit) = edit.filter(|_| wakes.listed.contains(&chat)) {
                let pending = wakes.pending.entry(chat).or_default();
                if !edit.added && !pending.contains_key(&key) {
                    continue;
                }
                pending.insert(
                    key.clone(),
                    Pending {
                        post: edit.post,
                        version: edit.version,
                        writer: edit.writer,
                        count: edit.count,
                    },
                );
                let here = edits.entry(chat).or_default();
                if let Some(old) = here.get(&key)
                    && old.post == edit.post
                {
                    edit.first = old.first;
                }
                here.insert(key, edit);
            } else {
                if let Some(here) = edits.get_mut(&chat) {
                    here.remove(&key);
                }
                if let Some(pending) = wakes.pending.get_mut(&chat) {
                    pending.remove(&key);
                }
            }
        }
        wakes.personal = self.personal.or(wakes.personal);
        if !self.repaired.is_empty() {
            let damage = wakes.integrity.get_mut().unwrap_or_else(|e| e.into_inner());
            for key in self.repaired {
                self.global |= damage.remove(&key).is_some();
            }
        }
        self.global |= wakes.record_damage(&self.damage);
        let notify = if self.recheck.is_empty() {
            &changed
        } else {
            self.recheck.extend(&changed);
            &self.recheck
        };
        wakes.publish(notify, self.global, &only_arrivals);
        if self.files {
            wakes.files_changed();
        }
        Ok(changed)
    }
}

// A report survives a MOVE, which changes nr but not identity.
type Identity = (Vec<u8>, Vec<u8>, Vec<u8>);

fn identity(chat: AudienceId, device: DeviceId, event: EventId) -> Identity {
    (
        chat.as_bytes().to_vec(),
        device.as_bytes().to_vec(),
        event.as_bytes().to_vec(),
    )
}

#[derive(Default)]
pub(crate) struct Wakes {
    pub(crate) listed: BTreeSet<AudienceId>,
    pub(crate) personal: Option<AudienceId>,
    pub(crate) integrity: Mutex<BTreeMap<Identity, StoreDamageRow>>,
    pub(crate) tokens: BTreeMap<AudienceId, u64>,
    pub(crate) history: std::cell::RefCell<BTreeMap<AudienceId, u64>>,
    pub(crate) app_history: std::cell::RefCell<BTreeMap<AudienceId, u64>>,
    pub(crate) global: Arc<Global>,
    pub(crate) files: watch::Sender<u64>,
    pub(crate) writers: std::cell::RefCell<crate::writer_names::Writers>,
    pub(crate) watch_edits: bool,
    edits: std::cell::RefCell<Edits>,
    pending: BTreeMap<AudienceId, BTreeMap<Vec<u8>, Pending>>,
    seen: u64,
}

/// Shared with the writer's post-commit WAL hook to publish maintenance changes.
#[derive(Default)]
pub(crate) struct Global {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) wal: crate::observe::WalMeter,
    pub(crate) state: watch::Sender<u64>,
    maintenance: Mutex<Option<MaintenanceProblem>>,
}

impl Global {
    fn publish_change<T: Eq>(&self, before: T, after: T) {
        if before != after {
            self.state.send_modify(|rev| *rev = rev.wrapping_add(1));
        }
    }

    pub(crate) fn maintenance(&self, problem: Option<MaintenanceProblem>) {
        let mut last = self.maintenance.lock().unwrap_or_else(|e| e.into_inner());
        let before = std::mem::replace(&mut *last, problem.clone());
        drop(last);
        self.publish_change(before, problem);
    }
}

impl Wakes {
    pub(crate) fn commit(&self, tx: Transaction<'_>) -> Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        let before = self.global.wal.before_commit();
        tx.commit()?;
        #[cfg(any(test, feature = "test-support"))]
        self.global.wal.committed(before);
        Ok(())
    }

    pub(crate) fn files_changed(&self) {
        self.files.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    pub(crate) fn report_read_damage(&self, rows: &[StoreDamageRow]) {
        self.global.publish_change(false, self.record_damage(rows));
    }

    pub(crate) fn record_damage(&self, rows: &[StoreDamageRow]) -> bool {
        if rows.is_empty() {
            return false;
        }
        let mut reports = self.integrity.lock().unwrap_or_else(|e| e.into_inner());
        let old_len = reports.len();
        for row in rows {
            let key = (
                row.chat_raw.clone(),
                row.device_raw.clone(),
                row.event_raw.clone(),
            );
            // The next read of the same broken window must not undo the
            // walk that already found a replacement name.
            if let std::collections::btree_map::Entry::Vacant(entry) = reports.entry(key) {
                entry.insert(row.clone());
                if let Ok(id) = row.chat_raw.as_slice().try_into() {
                    let chat = AudienceId::from_bytes(id);
                    self.writers.borrow_mut().damaged(chat);
                    self.history_changed(chat);
                    self.app_history_changed(chat);
                }
            }
        }
        reports.len() != old_len
    }

    // A read can discover damage without a commit. Count independently
    // so the next commit cannot reuse the token issued by that read.
    fn history_changed(&self, chat: AudienceId) {
        let mut history = self.history.borrow_mut();
        let rev = history.entry(chat).or_default();
        *rev = rev.wrapping_add(1);
    }

    fn app_history_changed(&self, chat: AudienceId) {
        let mut history = self.app_history.borrow_mut();
        let rev = history.entry(chat).or_default();
        *rev = rev.wrapping_add(1);
    }

    /// A transition of RAM-only worker state (stall or promotion) has no SQL writes.
    pub(crate) fn worker_transition(&mut self, chats: impl IntoIterator<Item = AudienceId>) {
        let chats = chats.into_iter().collect();
        for &chat in &chats {
            self.app_history_changed(chat);
        }
        self.publish(&chats, false, &BTreeSet::new());
    }

    fn publish(
        &mut self,
        chats: &BTreeSet<AudienceId>,
        global: bool,
        arrivals: &BTreeSet<AudienceId>,
    ) {
        for &chat in chats {
            let rev = self.tokens.entry(chat).or_default();
            *rev = rev.wrapping_add(1);
            if !arrivals.contains(&chat) {
                self.history_changed(chat);
            }
        }
        // Any chat may have an open window, not only a listed one.
        self.global
            .publish_change(false, global || !chats.is_empty());
    }
}
