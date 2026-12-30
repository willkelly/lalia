//! Single typed transaction plan (`TxPlan`) and T2 command execution (`structure-gate.md` §2 & §6,
//! `partb-structure.md` S1, S2b-d).
//!
//! ALL persistent writes — ingest, receive, command, roster apply, key wraps, seals, and prefs —
//! commit through ONE `commit_tx_plan_inner` helper inside ONE SQLite transaction.

use std::collections::{BTreeMap, BTreeSet};

use crate::db::{Connection, Transaction};
use anyhow::{Context, Result, anyhow, ensure};
use lalia_contract::{
    AcceptedInput, AimOutcome, CommandActor, CommandContext, CommandOutcome, CommandRefusal,
    CommandRequest, CommandTarget, DecideResult, FeatureDef, FileRef, RawEntryRow, StageError,
    StampRule, StoreDamageRow, SummaryEffect, command_identity, default_item_key, fold_feature,
};
use lalia_proto::chat::{AuthorId, ChatPayload, Count};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::PersistedKeyBook;
use lalia_proto::sync_gate::{EncryptedEntryBody, Erase, FeatureLabel};
use lalia_proto::wire::{SignedEnvelope, WireError, decode, encode};
use rusqlite::{OptionalExtension, params};

use crate::changes::{Changes, Wakes, is_readable};
use crate::classify::{Destination, Entry, Write};
use crate::effective::History;
use crate::fold::{New, refold_items_tx};
use crate::names;
use crate::registry::{Failed, FeatureRegistry, guarded};
use crate::summary::{last_count, used_count};

/// Missing or inconsistent bytes cannot represent a valid contestant.
pub(crate) fn stored_version(
    bytes: &[u8],
    hash: &[u8],
    chat: &[u8],
    device: &[u8],
    event: &[u8],
) -> Option<(Option<u64>, EntryHash)> {
    let envelope: SignedEnvelope = decode(bytes).ok()?;
    let body: EncryptedEntryBody = decode(envelope.payload.as_ref()).ok()?;
    let entry_hash = entry_envelope_hash(&envelope);
    (body.audience_id.as_bytes() == chat
        && envelope.signer.as_bytes() == device
        && body.event_id.as_bytes() == event
        && (hash.is_empty() || hash == entry_hash.as_bytes()))
    .then_some((body.author_seq, entry_hash))
}

pub(crate) fn envelope_damage(
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
    nr: i64,
) -> StoreDamageRow {
    StoreDamageRow {
        chat_raw: chat.as_bytes().to_vec(),
        device_raw: device.as_bytes().to_vec(),
        event_raw: event.as_bytes().to_vec(),
        nr,
        reason: "missing or invalid signed envelope".into(),
    }
}

pub(crate) fn observe_sequence(
    tx: &Transaction<'_>,
    a: AudienceId,
    signer: DeviceId,
    seq: u64,
) -> Result<()> {
    tx.execute("INSERT INTO author_block_counters(audience_id,author_device,entry_count) VALUES(?,?,?)
        ON CONFLICT(audience_id,author_device) DO UPDATE SET entry_count=MAX(author_block_counters.entry_count,excluded.entry_count)",
        params![a.as_bytes(),signer.as_bytes(),i64::try_from(seq)?])?;
    Ok(())
}

pub(crate) fn saved_original(
    conn: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<crate::sync::Record>> {
    match crate::sync::winner(conn, chat, device, event)? {
        Some(n) => crate::sync::Record::read(conn, n),
        None => Ok(None),
    }
}

/// Load the current signed bytes for a saved command. The sent row alone
/// determines the answer; this read checks the integrity of the winner.
pub(crate) fn retry_entry(
    conn: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<Vec<u8>>> {
    let (ab, db) = (chat.as_bytes(), device.as_bytes());
    let good = |r: &crate::sync::Record, own: &EventId| {
        stored_version(&r.raw, r.id.as_bytes(), ab, db, own.as_bytes()).is_some()
    };
    Ok(saved_original(conn, chat, device, event)?
        // A page has an event of its own.
        .filter(|r| good(r, &event) || r.event.is_some_and(|own| good(r, &own)))
        .map(|r| r.raw))
}

/// One verified encrypted entry row staged for atomic SQLite commit.
#[derive(Debug, Clone)]
pub struct AcceptedEntryWrite {
    pub envelope: SignedEnvelope,
}

/// Saved command retry entry in `sent` (`core-tables.md` T2).
#[derive(Debug, Clone)]
pub struct SentCommandWrite {
    pub chat: AudienceId,
    pub operation: String,
    pub action_id: String,
    pub device: DeviceId,
    pub event: EventId,
    /// Original committed `nr` stored permanently in `sent` (filled automatically from
    /// `assigned_nrs` when `0`).
    pub nr: i64,
    pub fingerprint: Vec<u8>,
}

/// The command that already used an action ID or an entry identity.
struct Sent {
    device: DeviceId,
    event: EventId,
    nr: i64,
    same: bool,
}

/// Pure typed output of local envelope staging (`structure-gate.md` §6):
/// has ZERO DB effect until `lalia-core` commits it inside the same command transaction.
#[derive(Debug)]
pub struct StagedEnvelopeWrite<R> {
    pub key_book: Option<PersistedKeyBook>,
    pub wraps: Vec<(AudienceId, Vec<u8>)>,
    pub entry: AcceptedEntryWrite,
    pub extra: R,
}

/// ONE typed transaction plan (`structure-gate.md` §2): `lalia-node` hands `lalia-core`
/// everything that must commit atomically in ONE SQLite transaction.
#[derive(Debug, Default)]
pub struct TxPlan {
    pub sync: Option<crate::sync::Action>,
    pub key_base: Option<crate::sync::KeyBase>,
    pub key_book: Option<PersistedKeyBook>,
    pub shared_records: Vec<(AudienceId, Vec<u8>)>,
    /// Canonical member audience and chat list derived from a signed roster.
    pub personal: Option<AudienceId>,
    pub listed: Option<Vec<AudienceId>>,
    /// After a lost store nobody can say which own number was the last. Those
    /// of this one begin above this, the time of the service in milliseconds.
    pub own_after: Option<u64>,
    pub accepted: Vec<(FeatureLabel, AcceptedInput, AcceptedEntryWrite)>,
    pub sent_command: Option<SentCommandWrite>,
    /// The item that the command makes or changes, and the files that it named
    /// before if it was there.
    pub written: Option<(Vec<u8>, Option<Vec<FileRef>>)>,
    /// The numbers of the waiting files that go with it, in the order in which
    /// it names them. None if it takes no waiting file.
    pub waiting: Vec<u32>,
    pub clear_draft: Option<(FeatureLabel, AudienceId, Vec<u8>, String)>,
}

fn check_batch<T>(
    batch: &[T],
    id: impl Fn(&T) -> Result<EntryHash, WireError>,
) -> Result<(), WireError> {
    if !(1..=lalia_proto::sync::T).contains(&batch.len()) {
        return Err(WireError::Decode("invalid record batch length".into()));
    }
    let mut ids = BTreeSet::new();
    for input in batch {
        if !ids.insert(id(input)?) {
            return Err(WireError::Decode("duplicate record id in batch".into()));
        }
    }
    Ok(())
}

impl TxPlan {
    // Public plans and staging callbacks can supply pre-encoded records
    // without going through a signer or a protocol admission reducer.
    pub(crate) fn check_records(&self) -> Result<(), WireError> {
        if let Some(crate::sync::Action::Record { records, .. }) = &self.sync {
            check_batch(records, |input| {
                input.envelope.check_size()?;
                Ok(entry_envelope_hash(&input.envelope))
            })?;
        }
        if let Some(crate::sync::Action::Credit { ids, .. }) = &self.sync {
            check_batch(ids, |&id| Ok(id))?;
        }
        if let Some(crate::sync::Action::Share { wraps, .. }) = &self.sync
            && !wraps.is_empty()
        {
            check_batch(wraps, |wrap| {
                wrap.check_size()?;
                Ok(entry_envelope_hash(wrap))
            })?;
        }
        for (_, raw) in &self.shared_records {
            SignedEnvelope::check_length(raw.len())?;
        }
        for (_, _, entry) in &self.accepted {
            entry.envelope.check_size()?;
        }
        Ok(())
    }
}

/// Outcome of one atomic `commit_tx_plan` transaction.
#[derive(Debug, Default)]
pub struct CommitPlanResult {
    /// False for an answer without a SQLite commit, including a replay.
    pub applied: bool,
    /// False if the transaction changed no row, so nothing reached the disk.
    pub wrote: bool,
    pub sync: crate::sync::Effects,
    /// Chats whose readable state or window changed, including the row's `changed` value.
    pub visible_changed_chats: BTreeSet<AudienceId>,
    pub assigned_nrs: Vec<(AudienceId, DeviceId, EventId, i64)>,
}

pub(crate) fn save_key_book(tx: &Transaction<'_>, book: &PersistedKeyBook) -> Result<()> {
    tx.execute(
        "INSERT INTO sender_keys_store(id, payload) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
        [encode(book)?],
    )?;
    Ok(())
}

/// Give this version of an entry the place of the entry, if it is the one that
/// counts: the higher number of its author, then the lower id of its record.
/// The answer is the number of the arrival, if it is a new one.
pub(crate) fn place(
    tx: &Transaction<'_>,
    wakes: &mut Wakes,
    registry: &FeatureRegistry,
    local_author: Option<AuthorId>,
    version: &crate::sync::Projection,
    (changes, touched, ranks): (
        &mut Changes,
        &mut crate::refold::Touched,
        &mut crate::classify::RankWriter<'_>,
    ),
) -> Result<Option<i64>> {
    let input = &version.input;
    let (ab, db, eb) = (
        input.chat.as_bytes(),
        input.device.as_bytes(),
        input.event_id.as_bytes(),
    );
    // The saved version survives even when the original cannot be decoded.
    let saved = tx
        .query_row(
            "SELECT iif(e.number>0,e.number,r.author_seq),r.id,e.stamp,e.author,e.record FROM entries e INDEXED BY idx_entries_event
             LEFT JOIN sync_records r ON r.record_no=e.record
             WHERE e.chat=(SELECT short FROM names WHERE id=?1)
               AND e.device=(SELECT short FROM names WHERE id=?2) AND substr(e.event,4,5)=substr(?3,4,5) AND e.event=?3 AND e.mark=0",
            params![ab, db, eb],
            |r| {
                let id: Option<[u8; 32]> = r.get(1)?;
                let version = id
                    .map(|id| {
                        let sequence = crate::schema::read_u64(r, 0)?;
                        Ok::<_, rusqlite::Error>((
                            sequence,
                            std::cmp::Reverse(EntryHash::from_bytes(id)),
                        ))
                    })
                    .transpose()?;
                Ok((version, r.get::<_, Option<i64>>(2)?, r.get(3)?,r.get::<_,Option<i64>>(4)?))
            },
        )
        .optional()?;
    let incoming = (version.sequence, std::cmp::Reverse(version.id));
    let record = crate::sync::find(tx, input.chat, version.id)?.context("missing version")?;
    if (saved.as_ref()).is_some_and(|(version, ..)| version.is_some_and(|old| old > incoming)) {
        tx.execute(
            "UPDATE sync_records SET displaced=1 WHERE record_no=? AND displaced IS NULL",
            [record],
        )?;
        return Ok(None);
    }
    if let Some((Some(old), _, _, Some(previous))) = &saved
        && *old != incoming
    {
        tx.execute(
            "UPDATE sync_records SET displaced=1 WHERE record_no=? AND displaced IS NULL",
            [previous],
        )?;
    }
    tx.execute(
        "UPDATE sync_records SET displaced=NULL WHERE record_no=? AND displaced=1",
        [record],
    )?;
    // Its author was fixed when it came, even if the signer changed roles.
    let author = match &saved {
        Some((Some(old), _, author, _)) if *old == incoming => decode(&names::id(tx, *author)?)?,
        _ => input.author,
    };
    changes.capture(tx, input.chat)?;
    tx.execute(
        "INSERT OR IGNORE INTO chats(chat,version) VALUES (?1,?2)",
        params![ab, i64::from(changes.version())],
    )?;
    let aim = registry.ranked_entry(
        version.feature,
        input.device,
        input.event_id,
        &input.payload,
        author,
        Some((version.hour, version.unavailable)),
    )?;
    let entry = default_item_key(input.device, input.event_id);
    let count = registry.count(version.feature, &entry, &input.payload);
    if let Some(count) = count {
        used_count(tx, input.chat, input.device, count)?;
    }
    let destination = Destination::new(aim, input.signed_time_ms);
    // An entry can outlive its record. One of the same event and time that
    // comes for it is the lost one, so the entry stays where it is. An entry
    // has no time if the version that saved it did not know its feature. Then
    // the event is enough, as long as this version cannot read it either.
    let repair = saved.is_some_and(|(version, stamp, _, _)| match version {
        Some(version) => version == incoming,
        None if stamp.is_none() && destination.not_shown.is_some() => true,
        None => stamp == destination.stamp,
    });
    let mode = if repair { Write::Repair } else { Write::Winner };
    let (nr, previous) = Entry {
        chat: input.chat,
        device: input.device,
        event: input.event_id,
        feature: version.feature.to_tag(),
        record: Some(record),
        number: version.number.map(i64::try_from).transpose()?,
        author: &encode(&author)?,
        count: count.filter(|_| Some(author) != local_author),
    }
    .save(tx, changes, mode, destination, touched, ranks)?;
    changes.verified(
        wakes,
        input.chat,
        input.device,
        input.event_id,
        repair && previous == Some(nr),
    );
    Ok((!repair).then_some(nr))
}

/// Shared transaction body for `commit_tx_plan` and `execute_command_tx`.
#[allow(
    clippy::too_many_arguments,
    reason = "disjoint writer fields during the transaction"
)]
pub(crate) fn commit_tx_plan_inner(
    transaction: Transaction<'_>,
    wakes: &mut Wakes,
    fault: &mut crate::fault::Commit,
    registry: &FeatureRegistry,
    local_author: Option<AuthorId>,
    view_version: u32,
    sync: &mut crate::sync::State,
    originals: &mut BTreeMap<u32, crate::files::Original>,
    plan: &TxPlan,
) -> Result<CommitPlanResult> {
    let tx = &transaction;
    let mut res = CommitPlanResult::default();
    let before = tx.raw().total_changes();
    let mut changes = Changes::new(view_version, registry);
    changes.writers.active = wakes.writers.get_mut().active;
    changes.watch_edits = wakes.watch_edits;
    let mut pending = sync.apply(tx, plan, &mut changes, &mut res.sync)?;
    if pending.skip {
        // Nothing of this plan is saved, also not `own_after`. Without a
        // roster the store still counts as lost, so the next join brings the
        // time again.
        return Ok(res);
    }
    if let Some(after) = plan.own_after {
        crate::meta::save(tx, OWN_AFTER, &after.to_be_bytes())?;
    }
    if let Some(listed) = &plan.listed {
        tx.execute("DELETE FROM listed_chats", [])?;
        let mut insert = tx.prepare("INSERT INTO listed_chats(chat) VALUES(?1)")?;
        for chat in listed {
            insert.execute([chat.as_bytes()])?;
        }
        changes.listed = Some(crate::summary::listed(tx)?);
    }
    if let Some(chat) = plan.personal
        && Some(chat) != wakes.personal
    {
        if let Some(previous) = wakes.personal {
            changes.capture_effects(tx, previous)?;
        }
        changes.capture_effects(tx, chat)?;
        crate::meta::save(tx, "personal", chat.as_bytes())?;
        changes.personal = Some(chat);
    }
    for &(chat, access) in &pending.access {
        changes.capture(tx, chat)?;
        if Some(chat) == plan.personal.or(wakes.personal) && access != is_readable(tx, chat)? {
            changes.capture_effects(tx, chat)?;
        }
        let sql = if access {
            "INSERT OR IGNORE INTO chat_access(chat) VALUES (?1)"
        } else {
            "DELETE FROM chat_access WHERE chat=?1"
        };
        // Every file of the chat may be used again, or may not any more.
        if tx.execute(sql, [chat.as_bytes()])? > 0 {
            changes.files = true;
            if access {
                crate::house::rescan(tx, chat)?;
            }
        }
        if !access {
            crate::refold::abandon(tx, chat)?;
        }
    }

    let mut touched_by_chat = BTreeMap::new();
    let mut ranks = crate::classify::RankWriter::new(tx, registry);
    let arrived = crate::meta::ENTRY.read(tx)?;
    pending.restore_pages(tx, registry)?;
    for (chat, device, event) in pending.removed {
        let touched = touched_by_chat.entry(chat).or_default();
        crate::classify::erase(tx, chat, device, event, &mut changes, touched, &mut ranks)?;
        changes.verified(wakes, chat, device, event, true);
        if device == sync.local() {
            changes.app_history.insert(chat);
        }
    }
    for record in pending.entries {
        let versions = crate::page::versions(registry, record);
        for version in &versions {
            let chat = version.input.chat;
            let touched = touched_by_chat.entry(chat).or_default();
            // A restored original of *any* feature can displace an App
            // winner. A new local command is charged by its live grant.
            if version.input.device == sync.local() && plan.sent_command.is_none() {
                changes.app_history.insert(chat);
            }
            let args = (&mut changes, touched, &mut ranks);
            if let Some(nr) = place(tx, wakes, registry, local_author, version, args)? {
                let input = &version.input;
                let new = (chat, input.device, input.event_id, nr);
                res.assigned_nrs.push(new);
            }
        }
        // A rebuild that has yet to come by counts it as done.
        if let Some(nr) = crate::page::retire(tx, &versions, &mut changes, &mut ranks)?
            && let Some(one) = versions.first()
        {
            crate::classify::advance_walk_done_if_pending_tx(tx, one.input.chat, nr)?;
        }
    }
    drop(ranks);
    if let Some((feat, chat, ref item, ref action_id)) = plan.clear_draft {
        tx.execute(
            "DELETE FROM drafts WHERE feature=?1 AND chat=?2 AND item=?3 AND action_id=?4",
            params![feat.to_tag(), chat.as_bytes(), item, action_id],
        )?;
    }

    if let Some(ref sc) = plan.sent_command {
        let committed_nr = res
            .assigned_nrs
            .iter()
            .find(|&&(a, d, e, _)| a == sc.chat && d == sc.device && e == sc.event)
            .map_or(sc.nr, |&(_, _, _, n)| n);
        ensure!(committed_nr > 0, "missing command entry");
        let _ = tx.execute(
            "INSERT INTO sent(chat, operation, action_id, device, event, nr, fingerprint)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                sc.chat.as_bytes().as_slice(),
                sc.operation.as_str(),
                sc.action_id.as_str(),
                sc.device.as_bytes().as_slice(),
                sc.event.as_bytes().as_slice(),
                committed_nr,
                sc.fingerprint.as_slice(),
            ],
        )?;
    }

    for (aud, items) in touched_by_chat {
        crate::refold::retire_live(tx, aud, items.keys())?;
        let refs = items
            .keys()
            .map(|(f, k)| (FeatureLabel::from_tag(*f), k.as_slice()));
        let new = New {
            arrived,
            written: plan.written.as_ref(),
            waiting: &plan.waiting,
        };
        refold_items_tx(tx, registry, aud, refs, local_author, new, &mut changes)?;
    }

    res.wrote = tx.raw().total_changes() > before;
    let took_drafts = changes.took_drafts;
    res.visible_changed_chats = changes.commit(transaction, wakes, fault)?;
    if took_drafts {
        for number in &plan.waiting {
            originals.remove(number);
        }
    }
    res.applied = true;
    if let Some(next) = pending.next {
        *sync = next;
    }
    Ok(res)
}

/// The store could not save or read, and why.
pub(crate) fn refused<R>(error: &anyhow::Error) -> CommandRefusal<R> {
    if crate::is_disk_full(&**error) {
        CommandRefusal::DiskFull
    } else {
        CommandRefusal::StoreError(format!("{error:#}"))
    }
}

/// The writer holds the grant through staging. An expired grant can use
/// the ordinary input to recover a receipt, never to sign another entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CommandSource {
    Ordinary,
    Granted,
}

impl crate::CoreStore {
    /// Before a command has a body there is no fingerprint to compare.
    /// Even a damaged receipt occupies the ID. Only T2 can confirm a replay.
    pub fn post_id_used(&self, chat: AudienceId, action_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sent WHERE chat=?1 AND operation='post' AND action_id=?2)",
            params![chat.as_bytes(), action_id],
            |r| r.get(0),
        )?)
    }

    /// The shared T2 command transaction. Stage only after all six checks
    /// and `decide`, then commit the entry and receipt together.
    /// `waiting` is as in [`TxPlan`]: it stays on this device and is no part of the fingerprint.
    pub fn execute_command_tx<F: FeatureDef, R>(
        &mut self,
        req: &CommandRequest<F::Command>,
        source: CommandSource,
        waiting: &[u32],
        actor: &CommandActor,
        now_ms: i64,
        stage_envelope: impl FnOnce(
            EventId,
            &[u8],
            u64,
            &Erase,
        ) -> Result<StagedEnvelopeWrite<R>, StageError>,
    ) -> (CommandOutcome<F::Refuse>, Option<R>, CommitPlanResult) {
        match execute_command_tx_inner::<F, R>(
            self,
            req,
            source,
            waiting,
            actor,
            now_ms,
            stage_envelope,
        ) {
            Ok(res) => res,
            Err(e) => (
                CommandOutcome::Refused(refused(&e)),
                None,
                CommitPlanResult::default(),
            ),
        }
    }
}

/// A command that passed every check, before anything is signed.
struct Ready {
    erase: Erase,
    operation: &'static str,
    target: Vec<u8>,
    /// As in [`TxPlan`].
    written: Option<(Vec<u8>, Option<Vec<FileRef>>)>,
    event_id: EventId,
    fingerprint: [u8; 32],
    stamp: i64,
    payload: Vec<u8>,
}

/// T2 steps 1 to 6: everything that runs the feature's rules. It only reads.
#[allow(clippy::too_many_arguments, reason = "disjoint parts of one store")]
fn prepare_command<F: FeatureDef>(
    tx: &Transaction<'_>,
    registry: &FeatureRegistry,
    sync: &crate::sync::State,
    wakes: &mut Wakes,
    local_author: Option<AuthorId>,
    req: &CommandRequest<F::Command>,
    source: CommandSource,
    actor: &CommandActor,
    now_ms: i64,
) -> Result<Result<Ready, CommandOutcome<F::Refuse>>> {
    let refuse = |r: CommandRefusal<F::Refuse>| Ok(Err(CommandOutcome::Refused(r)));
    let operation = F::command_op(&req.command);
    let cmd_target = F::command_target(&req.command);
    let target_bytes = cmd_target.item_bytes();
    let needs_existing_item = cmd_target.needs_existing_item();
    let (event_id, fp) = match command_identity::<F>(&actor.event_key, req) {
        Ok(identity) => identity,
        Err(reason) => return refuse(CommandRefusal::Feature(reason)),
    };

    // T2 Step 1: check `sent(chat, operation, action_id)` BEFORE access / preparing / target!
    // Always returns the originally committed `(device, event, nr)` saved in `sent`!
    let mut saved = check_sent(
        tx,
        req.chat,
        operation,
        &req.action_id,
        &fp,
        (actor.device, event_id),
    )?;
    // An interrupted erase can still have the old winner. Only our
    // receipt proves that this device completed the action.
    if saved.is_none() && sync.erased(tx, req.chat, actor.device, event_id)? {
        return refuse(CommandRefusal::Deleted);
    }
    if saved.is_none()
        && let Some(nr) = tx
            .query_row(
                "SELECT nr FROM entries INDEXED BY idx_entries_event WHERE chat=(SELECT short FROM names WHERE id=?1) AND device=(SELECT short FROM names WHERE id=?2) AND substr(event,4,5)=substr(?3,4,5) AND event=?3 AND mark=0",
                params![
                    req.chat.as_bytes(),
                    actor.device.as_bytes(),
                    event_id.as_bytes()
                ],
                |r| r.get(0),
            )
            .optional()?
    {
        // A restored store got this entry back from a peer, but not its
        // `sent` row. A derived id names the content, so it is a replay.
        saved = Some(Some(Sent {
            device: actor.device,
            event: event_id,
            nr,
            same: req.explicit_event_id.is_none(),
        }));
    }
    match saved {
        Some(None) => return refuse(CommandRefusal::Conflict(None)),
        Some(Some(Sent {
            device,
            event,
            nr,
            same: true,
        })) => {
            if retry_entry(tx, req.chat, device, event)?.is_none()
                && !(sync.erased(tx, req.chat, device, event)?
                    && crate::sync::winner(tx, req.chat, device, event)?.is_none())
            {
                wakes.report_read_damage(&[envelope_damage(req.chat, device, event, nr)]);
            }
            return Ok(Err(CommandOutcome::Done {
                device,
                event_id: event,
                nr,
                replayed: true,
            }));
        }
        Some(Some(Sent { device, event, .. })) => {
            let item = saved_item(tx, req.chat, device, event)?;
            return refuse(CommandRefusal::Conflict(item));
        }
        None => {}
    }

    // T2 Step 2: access check (`DENIED` -> `NoAccess`).
    if !sync.can_write(req.chat, actor.device) {
        return refuse(CommandRefusal::NoAccess);
    }
    if F::NEEDS_GRANT != (source == CommandSource::Granted) {
        return refuse(CommandRefusal::NoAccess);
    }
    if F::NEEDS_GRANT
        && (req.explicit_event_id.is_some()
            || req.base_nr.is_some()
            || req.base_fingerprint.is_some()
            || F::requested_time_ms(&req.command).is_some())
    {
        return refuse(CommandRefusal::NoAccess);
    }
    if F::SUMMARY_EFFECT.is_some() && wakes.personal != Some(req.chat) {
        return refuse(CommandRefusal::NoAccess);
    }
    if !is_readable(tx, req.chat)? {
        return refuse(CommandRefusal::NoAccess);
    }

    // T2 Step 3: only an ordinary new item may bypass a rebuild.
    if crate::sync::erasing(tx, req.chat)? {
        return refuse(CommandRefusal::NotOpenYet { done: 0, total: 1 });
    }
    if (F::NEEDS_GRANT || !matches!(cmd_target, CommandTarget::New { .. }))
        && let Some(run) = crate::rebuild::chat_run_state_conn(tx, req.chat)?
        && run.next.is_some()
    {
        return refuse(CommandRefusal::NotOpenYet {
            done: run.done_rows,
            total: run.total_rows,
        });
    }

    // T2 Step 4: resolve & fold `now` for target item in `chat` for `F::LABEL`.
    let requested = F::requested_time_ms(&req.command);
    let reading = lalia_contract::clock_reading(now_ms);
    let mut context = CommandContext {
        actor,
        originals: Vec::new(),
        stamp_ms: reading,
        sent_ms: requested.unwrap_or(reading),
        count: None,
    };
    if F::COUNTS_CREATES
        && matches!(
            cmd_target,
            CommandTarget::New { .. } | CommandTarget::NewOn(_)
        )
    {
        let last = last_count(tx, req.chat, actor.device)?;
        let next = lalia_contract::next_count(now_ms, last);
        context.count = next.map(|now| Count { now, prev: last });
        if context.count.is_none() {
            return refuse(CommandRefusal::StampOverflow);
        }
    }
    for id in F::command_originals(&req.command) {
        if id.audience != req.chat {
            return refuse(CommandRefusal::NotFound);
        }
        let Some(payload) = crate::sync::winning_payload(tx, F::LABEL, id)? else {
            return refuse(CommandRefusal::NotFound);
        };
        context.originals.push(payload);
    }
    let mut reader = crate::effective::Statements::new(tx);
    let mut history = None;
    let current = if matches!(cmd_target, CommandTarget::New { .. }) {
        None
    } else {
        if needs_existing_item && target_bytes.is_empty() {
            return refuse(CommandRefusal::NotFound);
        }
        let loaded = reader.load(registry, req.chat, F::LABEL, target_bytes, None)?;
        if !crate::classify::readable(&loaded.rows) {
            if F::erase_post(&req.command).is_some() {
                return refuse(CommandRefusal::NotFound);
            }
            anyhow::bail!("an entry of this item is damaged");
        }
        let history = history.insert(loaded);
        fold_feature::<F>(target_bytes, &history.raw())
    };
    if needs_existing_item && current.is_none() {
        return refuse(CommandRefusal::NotFound);
    }

    // T2 Step 5: `base N` checks (`FromFuture` -> `BaseGone` -> `FingerprintMismatch`, ALWAYS!).
    let base_state: Option<F::State> = if let Some(base_nr) = req.base_nr {
        match check_base(tx, req.chat, F::LABEL, target_bytes, base_nr)? {
            Base::Outside(max_nr) => return refuse(CommandRefusal::FromFuture { base_nr, max_nr }),
            Base::Gone => return refuse(CommandRefusal::BaseGone { base_nr }),
            Base::Available => {}
        }
        let history = reader.load(registry, req.chat, F::LABEL, target_bytes, Some(base_nr))?;
        let Some(base) = fold_feature::<F>(target_bytes, &history.raw()) else {
            return refuse(CommandRefusal::BaseGone { base_nr });
        };
        if let Some(exp_fp) = req.base_fingerprint {
            let row = base.projection(base_nr, local_author);
            if row.is_none_or(|row| F::view_fingerprint(&row.view) != exp_fp) {
                return refuse(CommandRefusal::FingerprintMismatch);
            }
        }
        Some(base.state)
    } else {
        None
    };

    drop(reader);
    // T2 Step 6: `decide(now, base, act, cmd)` -> Write or typed `Feature(R)` refusal.
    let decide = |context: &_| {
        let now = current.as_ref().map(|item| &item.state);
        match F::decide(now, base_state.as_ref(), context, &req.command) {
            DecideResult::Refuse(why) => Err(CommandRefusal::Feature(why)),
            DecideResult::Write(bytes) => match &current {
                Some(item) if item.waits_for_creator(actor.author, &bytes) => {
                    Err(CommandRefusal::NotFound)
                }
                _ => Ok(bytes),
            },
        }
    };
    let rule = match cmd_target {
        CommandTarget::New { .. } | CommandTarget::NewOn(_) => match requested {
            Some(time) => StampRule::Import(time),
            None => {
                let limit = lalia_contract::follow_limit(now_ms);
                StampRule::Follow(crate::ordinary::top_place(tx, req.chat, F::LABEL, limit)?)
            }
        },
        CommandTarget::Existing(_) if F::WRITES_FOLLOW => {
            let limit = lalia_contract::follow_limit(now_ms);
            let rows = history.as_ref().map_or_else(Vec::new, |h| h.raw());
            let held = rows.iter().filter(|r| !r.mark).map(|r| r.stamp_ms);
            StampRule::Follow(held.filter(|&stamp| stamp < limit).max())
        }
        CommandTarget::Existing(_) | CommandTarget::Slot(_) => {
            // Only the payload says which writes this one competes with. Its
            // stamp is not known yet, and does not change that.
            let draft = match decide(&context) {
                Ok(bytes) => bytes,
                Err(why) => return refuse(why),
            };
            StampRule::Beat(history.as_ref().and_then(|h| {
                lalia_contract::stamp_to_beat::<F>(
                    target_bytes,
                    &h.raw(),
                    h.chain,
                    actor.author,
                    &draft,
                )
            }))
        }
    };
    let Some(stamp) = lalia_contract::command_stamp(now_ms, rule) else {
        return refuse(CommandRefusal::StampOverflow);
    };
    context.stamp_ms = stamp;
    let payload_bytes = match decide(&context) {
        Ok(bytes) => bytes,
        Err(why) => return refuse(why),
    };
    let written = RawEntryRow {
        device: actor.device,
        event_id,
        author: Some(actor.author),
        stamp_ms: stamp,
        nr: i64::MAX,
        mark: false,
        payload: &payload_bytes,
    };
    let before = history.as_ref().map(History::raw).unwrap_or_default();
    let Ok(effect) = check_write::<F>(registry, before, written, local_author) else {
        return refuse(CommandRefusal::Failed);
    };
    // A window can be older than the roster. Check under the writer lock,
    // before signing, and leave other settings writable.
    if matches!(effect, Some(SummaryEffect::ReadUpTo(..))) && !crate::summary::marks_ready(tx)? {
        return refuse(CommandRefusal::NoAccess);
    }
    let erase = if let Some(post) = F::erase_post(&req.command) {
        if F::LABEL != FeatureLabel::Chat
            || !matches!(decode(&payload_bytes), Ok(ChatPayload::Withdraw { target, .. }) if target == post)
            || !history.as_ref().is_some_and(|h| {
                h.rows.iter().any(|r| {
                    !r.mark
                        && r.number.is_none()
                        && r.device == post.device
                        && r.event_id == post.event_id
                })
            })
        {
            return refuse(CommandRefusal::NotFound);
        }
        let Some(names) = sync.post_erase(tx, req.chat, actor.author, post)? else {
            return refuse(CommandRefusal::NotFound);
        };
        names
    } else {
        Erase::default()
    };
    Ok(Ok(Ready {
        erase,
        operation,
        target: target_bytes.to_vec(),
        written: match cmd_target {
            CommandTarget::New { .. } | CommandTarget::NewOn(_) => {
                Some((default_item_key(actor.device, event_id), None))
            }
            CommandTarget::Existing(key) => current
                .as_ref()
                .map(|item| (key, Some(F::files(&item.state)))),
            CommandTarget::Slot(_) => None,
        },
        event_id,
        fingerprint: fp,
        stamp,
        payload: payload_bytes,
    }))
}

/// An entry must be read and folded here before it is signed, or this device
/// would send out what it cannot show itself.
fn check_write<'a, F: FeatureDef>(
    registry: &crate::FeatureRegistry,
    mut rows: Vec<RawEntryRow<'a>>,
    written: RawEntryRow<'a>,
    local_author: Option<AuthorId>,
) -> Result<Option<SummaryEffect>, Failed> {
    let aim = registry.aim_entry(F::LABEL, written.device, written.event_id, written.payload);
    match aim.0 {
        AimOutcome::Failed { .. } => Err(Failed),
        AimOutcome::Item(item) => {
            rows.push(written);
            let folded = registry.fold_item(F::LABEL, &item, &rows, local_author)?;
            Ok(folded.and_then(|row| row.effect))
        }
        AimOutcome::Newer { .. } | AimOutcome::Damaged { .. } | AimOutcome::Nothing => Ok(None),
    }
}

impl crate::CoreStore {
    /// What a command that makes a new item of an earlier time signs, for a
    /// page: the same as alone, but without a count, so it is never unread.
    pub fn imported<F: FeatureDef>(
        &self,
        actor: &CommandActor,
        event_id: EventId,
        now_ms: i64,
        command: &F::Command,
    ) -> Result<Vec<u8>, CommandRefusal<F::Refuse>> {
        let sign = || {
            if F::NEEDS_GRANT || !F::command_originals(command).is_empty() {
                return Err(CommandRefusal::NoAccess);
            }
            let new = matches!(F::command_target(command), CommandTarget::New { .. });
            let time = F::requested_time_ms(command).filter(|_| new);
            let time = time.ok_or(CommandRefusal::Failed)?;
            let stamp = lalia_contract::command_stamp(now_ms, StampRule::Import(time));
            let stamp_ms = stamp.ok_or(CommandRefusal::StampOverflow)?;
            let context = CommandContext {
                actor,
                originals: Vec::new(),
                stamp_ms,
                sent_ms: time,
                count: None,
            };
            let payload = match F::decide(None, None, &context, command) {
                DecideResult::Refuse(why) => return Err(CommandRefusal::Feature(why)),
                DecideResult::Write(payload) => payload,
            };
            let written = RawEntryRow {
                device: actor.device,
                event_id,
                author: Some(actor.author),
                stamp_ms,
                nr: i64::MAX,
                mark: false,
                payload: &payload,
            };
            check_write::<F>(&self.registry, Vec::new(), written, self.local_author())
                .map_err(|_| CommandRefusal::Failed)?;
            Ok(payload)
        };
        guarded(F::LABEL, event_id.as_bytes(), sign).unwrap_or(Err(CommandRefusal::Failed))
    }
}

fn execute_command_tx_inner<F: FeatureDef, R>(
    store: &mut crate::CoreStore,
    req: &CommandRequest<F::Command>,
    source: CommandSource,
    waiting: &[u32],
    actor: &CommandActor,
    now_ms: i64,
    stage_envelope: impl FnOnce(
        EventId,
        &[u8],
        u64,
        &Erase,
    ) -> Result<StagedEnvelopeWrite<R>, StageError>,
) -> Result<(CommandOutcome<F::Refuse>, Option<R>, CommitPlanResult)> {
    let answer = |outcome| Ok((outcome, None, CommitPlanResult::default()));
    let refuse = |r: CommandRefusal<F::Refuse>| answer(CommandOutcome::Refused(r));
    let view_version = store.view_version();
    let local_author = store.local_author();
    let tx = store.conn.transaction()?;
    let prepared = guarded(F::LABEL, req.action_id.as_bytes(), || {
        prepare_command::<F>(
            &tx,
            &store.registry,
            &store.sync,
            &mut store.wakes,
            local_author,
            req,
            source,
            actor,
            now_ms,
        )
    });
    let ready = match prepared {
        Ok(ready) => ready?,
        Err(Failed) => return refuse(CommandRefusal::Failed),
    };
    let Ready {
        erase,
        operation,
        target,
        written,
        event_id,
        fingerprint,
        stamp,
        payload: payload_bytes,
    } = match ready {
        Ok(ready) => ready,
        Err(outcome) => return answer(outcome),
    };

    // Stage crypto/envelope ONLY AFTER steps 1–6 pass (`structure-gate.md` §6), then commit ALL
    // through the ONE `commit_tx_plan_inner` inside this same SQLite transaction!
    let author_seq = next_own(&tx, req.chat, actor.device)?;
    let staged = match stage_envelope(event_id, &payload_bytes, author_seq, &erase) {
        Ok(staged) => staged,
        Err(error) => return refuse(error.into()),
    };
    let plan = TxPlan {
        key_base: staged.key_book.as_ref().map(|_| store.sync.key_base()),
        key_book: staged.key_book,
        shared_records: staged.wraps,
        accepted: vec![(
            F::LABEL,
            AcceptedInput {
                chat: req.chat,
                device: actor.device,
                event_id,
                author: actor.author,
                signed_time_ms: Some(stamp),
                payload: payload_bytes,
            },
            staged.entry,
        )],
        sent_command: Some(SentCommandWrite {
            chat: req.chat,
            operation: operation.to_owned(),
            action_id: req.action_id.clone(),
            device: actor.device,
            event: event_id,
            nr: 0,
            fingerprint: fingerprint.to_vec(),
        }),
        written,
        waiting: if F::NEEDS_GRANT {
            vec![]
        } else {
            waiting.to_vec()
        },
        clear_draft: (!F::NEEDS_GRANT).then(|| (F::LABEL, req.chat, target, req.action_id.clone())),
        ..TxPlan::default()
    };

    if let Err(error) = plan.check_records() {
        return refuse(StageError::from(error).into());
    }
    let body: EncryptedEntryBody = match decode(plan.accepted[0].2.envelope.payload.as_ref()) {
        Ok(body) => body,
        Err(error) => return refuse(StageError::from(error).into()),
    };
    ensure!(
        body.author_seq == Some(author_seq),
        "staged command sequence differs from assigned sequence"
    );
    ensure!(
        F::LABEL != FeatureLabel::Chat || body.erase == erase,
        "staged Chat erase differs from assigned names"
    );
    let res = commit_tx_plan_inner(
        tx,
        &mut store.wakes,
        &mut store.fault.plan,
        &store.registry,
        local_author,
        view_version,
        &mut store.sync,
        &mut store.originals,
        &plan,
    )?;
    let nr = res
        .assigned_nrs
        .iter()
        .find(|&&(a, d, e, _)| a == req.chat && d == actor.device && e == event_id)
        .map(|&(_, _, _, n)| n)
        .ok_or_else(|| anyhow!("missing committed command entry"))?;
    Ok((
        CommandOutcome::Done {
            device: actor.device,
            event_id,
            nr,
            replayed: false,
        },
        Some(staged.extra),
        res,
    ))
}

pub(crate) fn author_count(conn: &Connection, aud: AudienceId, author: DeviceId) -> Result<i64> {
    let count: Option<i64> = conn
        .query_row(
            "SELECT entry_count FROM author_block_counters WHERE audience_id = ?1 AND author_device = ?2",
            params![aud.as_bytes().as_slice(), author.as_bytes().as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(count.unwrap_or_default())
}

const OWN_AFTER: &str = "own_after";

/// One number never stands for two records of this device, also over a loss.
pub(crate) fn next_own(tx: &Connection, chat: AudienceId, own: DeviceId) -> Result<u64> {
    let after = crate::meta::read(tx, OWN_AFTER)?.map_or(0, u64::from_be_bytes);
    let last = u64::try_from(author_count(tx, chat, own)?)?;
    last.max(after)
        .checked_add(1)
        .context("own number exhausted")
}

/// The item that a saved command acted on.
fn saved_item(
    conn: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .query_row(
            "SELECT item FROM entries INDEXED BY idx_entries_event WHERE chat=(SELECT short FROM names WHERE id=?1) AND device=(SELECT short FROM names WHERE id=?2) AND substr(event,4,5)=substr(?3,4,5) AND event=?3 AND mark=0",
            params![chat.as_bytes(), device.as_bytes(), event.as_bytes()],
            |r| crate::ordinary::key(conn, r.get(0)?, &default_item_key(device, event)),
        )
        .optional()?
        .filter(|item| !item.is_empty()))
}

/// The action ID decides before the entry identity. A damaged row is
/// `Some(None)`: it was saved, but nothing can tell as what.
fn check_sent(
    conn: &Connection,
    chat: AudienceId,
    operation: &str,
    action_id: &str,
    fingerprint: &[u8],
    (device, event): (DeviceId, EventId),
) -> Result<Option<Option<Sent>>> {
    let read = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Sent> {
        Ok(Sent {
            device: DeviceId::from_bytes(r.get(0)?),
            event: EventId::from_bytes(r.get(1)?),
            nr: r.get(2)?,
            same: r.get(3)?,
        })
    };
    Ok(conn
        .query_row(
            "SELECT device, event, nr, operation=?2 AND fingerprint=?4, 0 AS rank FROM sent
                 WHERE chat=?1 AND operation=?2 AND action_id=?3
             UNION ALL
             SELECT device, event, nr, operation=?2 AND fingerprint=?4, 1 FROM sent
                 WHERE chat=?1 AND device=?5 AND event=?6
             ORDER BY rank LIMIT 1",
            params![
                chat.as_bytes(),
                operation,
                action_id,
                fingerprint,
                device.as_bytes(),
                event.as_bytes()
            ],
            |r| Ok(read(r).ok()),
        )
        .optional()?)
}

enum Base {
    Outside(i64),
    Gone,
    Available,
}

fn check_base(
    conn: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    item: &[u8],
    base_nr: i64,
) -> Result<Base> {
    let max_nr = crate::meta::ENTRY.read(conn)?;
    if base_nr < 0 || base_nr > max_nr {
        return Ok(Base::Outside(max_nr));
    }
    let mut stmt = conn.prepare(
        "SELECT mark, (SELECT id FROM names WHERE short=device), event, ifnull((SELECT id FROM names WHERE short=author),X'') FROM entries INDEXED BY idx_entries_item
         WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature=?2 AND item=?3 AND first<=?4 AND nr>?4",
    )?;
    let mut rows = stmt.query(params![
        chat.as_bytes(),
        feature.to_tag(),
        crate::names::find_item(conn, item)?,
        base_nr
    ])?;
    while let Some(row) = rows.next()? {
        if crate::classify::entry_header(
            row.get(0)?,
            row.get_ref(1)?.as_blob()?,
            row.get_ref(2)?.as_blob()?,
            row.get_ref(3)?.as_blob()?,
        )
        .is_ok()
        {
            return Ok(Base::Gone);
        }
    }
    if crate::ordinary::replaced(conn, chat, feature, item, base_nr)? {
        return Ok(Base::Gone);
    }
    Ok(Base::Available)
}

impl crate::CoreStore {
    pub fn can_reconstruct_base(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        item: &[u8],
        base_nr: i64,
    ) -> Result<bool> {
        if crate::sync::erasing(&self.conn, chat)? {
            return Ok(false);
        }
        Ok(matches!(
            check_base(&self.conn, chat, feature, item, base_nr)?,
            Base::Available
        ))
    }
}
