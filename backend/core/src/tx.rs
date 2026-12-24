//! Single typed transaction plan (`TxPlan`) and T2 command execution (`structure-gate.md` §2 & §6,
//! `partb-structure.md` S1, S2b-d).
//!
//! ALL persistent writes — ingest, receive, command, roster apply, key wraps, seals, and prefs —
//! commit through ONE `commit_tx_plan_inner` helper inside ONE SQLite transaction.

use std::collections::{BTreeMap, BTreeSet};

use crate::db::{Connection, Transaction};
use anyhow::{Result, anyhow, ensure};
use lalia_contract::{
    AcceptedInput, AimOutcome, CommandActor, CommandContext, CommandOutcome, CommandRefusal,
    CommandRequest, CommandTarget, DecideResult, FeatureDef, RawEntryRow, StageError, StampRule,
    StoreDamageRow, command_identity, default_item_key, fold_feature,
};
use lalia_proto::chat::{AuthorId, Count};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::PersistedKeyBook;
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel};
use lalia_proto::wire::{SignedEnvelope, WireError, decode, encode};
use rusqlite::{OptionalExtension, params};

use crate::changes::{Changes, Wakes, is_readable};
use crate::classify::{Destination, Entry, Write};
use crate::effective::History;
use crate::fold::refold_items_tx;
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

pub(crate) const ACCEPTED_BY_SLOT: &str = "SELECT envelope_cbor, entry_hash FROM accepted_entries
     WHERE audience_id=?1 AND author_device=?2 AND event_id=?3";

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

/// Load the current signed bytes for a saved command. The sent row alone
/// determines the answer; this read checks the integrity of the winner.
pub(crate) fn retry_entry(
    conn: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<Vec<u8>>> {
    let (ab, db, eb) = (chat.as_bytes(), device.as_bytes(), event.as_bytes());
    let row = conn
        .query_row(ACCEPTED_BY_SLOT, params![ab, db, eb], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .optional()?;
    let Some((cbor, hash)) = row else {
        return Ok(None);
    };
    Ok(stored_version(&cbor, &hash, ab, db, eb).map(|_| cbor))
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
    pub accepted: Vec<(FeatureLabel, AcceptedInput, AcceptedEntryWrite)>,
    pub sent_command: Option<SentCommandWrite>,
    /// The new item that the command makes.
    pub created: Option<Vec<u8>>,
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
    plan: &TxPlan,
) -> Result<CommitPlanResult> {
    let tx = &transaction;
    let mut res = CommitPlanResult::default();
    let ver = i64::from(view_version);
    let mut changes = Changes::new(view_version);
    let pending = sync.apply(tx, plan, &mut changes, &mut res.sync)?;
    if pending.skip {
        return Ok(res);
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
        changes.files |= tx.execute(sql, [chat.as_bytes()])? > 0;
        if !access {
            crate::refold::abandon(tx, chat)?;
        }
    }

    let mut touched_by_chat = BTreeMap::new();
    let mut ranks = crate::classify::RankWriter::new(tx, registry);
    for projection in &pending.entries {
        let input = &projection.input;
        let (ab, db, eb) = (
            input.chat.as_bytes(),
            input.device.as_bytes(),
            input.event_id.as_bytes(),
        );
        // The saved version survives even when the original cannot be decoded.
        let version = tx
            .query_row(
                "SELECT r.author_seq,w.id FROM sync_winners w
                 JOIN sync_records r ON r.a=w.a AND r.id=w.id
                 WHERE w.a=? AND w.signer=? AND w.event=?",
                params![ab, db, eb],
                |r| {
                    Ok((
                        crate::schema::read_u64(r, 0)?,
                        std::cmp::Reverse(EntryHash::from_bytes(r.get(1)?)),
                    ))
                },
            )
            .optional()?;
        let incoming = (projection.sequence, std::cmp::Reverse(projection.id));
        if version.is_some_and(|old| old > incoming) {
            continue;
        }
        changes.verified(wakes, input.chat, input.device, input.event_id);
        let repair = version == Some(incoming);
        tx.execute(
            "INSERT INTO sync_winners(a,signer,event,id) VALUES(?,?,?,?)
             ON CONFLICT(a,signer,event) DO UPDATE SET id=excluded.id",
            params![ab, db, eb, projection.id.as_bytes()],
        )?;
        changes.capture(tx, input.chat)?;
        tx.execute(
            "INSERT OR IGNORE INTO chats(chat,version) VALUES (?1,?2)",
            params![ab, ver],
        )?;
        let aim = registry.ranked_entry(
            projection.feature,
            input.device,
            input.event_id,
            &input.payload,
            input.author,
            Some((projection.hour, projection.unavailable)),
        )?;
        let entry = default_item_key(input.device, input.event_id);
        if let Some(count) = registry.count(projection.feature, &entry, &input.payload) {
            used_count(tx, input.chat, input.device, count)?;
        }
        let destination = Destination::new(aim, input.signed_time_ms);
        let mode = if repair { Write::Repair } else { Write::Winner };
        let (nr, _) = Entry {
            chat: input.chat,
            device: input.device,
            event: input.event_id,
            feature: projection.feature.to_tag(),
            author: &encode(&input.author)?,
            received: input.received_ms,
            payload: &input.payload,
        }
        .save(
            tx,
            &mut changes,
            mode,
            destination,
            touched_by_chat.entry(input.chat).or_default(),
            &mut ranks,
        )?;
        if !repair {
            res.assigned_nrs
                .push((input.chat, input.device, input.event_id, nr));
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
        let created = plan.created.as_deref();
        refold_items_tx(tx, registry, aud, refs, created, local_author, &mut changes)?;
    }

    res.visible_changed_chats = changes.commit(transaction, wakes, fault)?;
    res.applied = true;
    if let Some(next) = pending.next {
        *sync = next;
    }
    Ok(res)
}

impl crate::CoreStore {
    /// ONE shared generic `T2` command transaction (`structure-gate.md` §2 & §6, `S1`/`S2b-d`):
    /// executes ALL 6 T2 checks -> `decide` -> calls `stage_envelope(event_id, &payload, author_seq)`
    /// ONLY AFTER checks + `decide` pass -> commits via the SAME `commit_tx_plan_inner` in ONE tx!
    pub fn execute_command_tx<F: FeatureDef, R>(
        &mut self,
        req: &CommandRequest<F::Command>,
        actor: &CommandActor,
        now_ms: i64,
        stage_envelope: impl FnOnce(EventId, &[u8], u64) -> Result<StagedEnvelopeWrite<R>, StageError>,
    ) -> (CommandOutcome<F::Refuse>, Option<R>, CommitPlanResult) {
        match execute_command_tx_inner::<F, R>(self, req, actor, now_ms, stage_envelope) {
            Ok(res) => res,
            Err(e) => (
                CommandOutcome::Refused(CommandRefusal::StoreError(e.to_string())),
                None,
                CommitPlanResult::default(),
            ),
        }
    }
}

/// A command that passed every check, before anything is signed.
struct Ready {
    operation: &'static str,
    target: Vec<u8>,
    /// The key of the item, if this command makes a new one.
    created: Option<Vec<u8>>,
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
    if saved.is_none()
        && let Some(nr) = tx
            .query_row(
                "SELECT nr FROM entries WHERE chat=?1 AND device=?2 AND event=?3 AND mark=0",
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
            if retry_entry(tx, req.chat, device, event)?.is_none() {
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
    if F::SUMMARY_EFFECT.is_some() && wakes.personal != Some(req.chat) {
        return refuse(CommandRefusal::NoAccess);
    }
    if !is_readable(tx, req.chat)? {
        return refuse(CommandRefusal::NoAccess);
    }

    // T2 Step 3: `BUILD != READY` -> `NotOpenYet`, except for a new item. The
    // parent of a reply, or the write to beat, may still be unread.
    if !matches!(cmd_target, CommandTarget::New { .. })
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
        stamp_ms: reading,
        sent_ms: requested.unwrap_or(reading),
        count: None,
    };
    if matches!(
        cmd_target,
        CommandTarget::New { .. } | CommandTarget::NewOn(_)
    ) {
        let last = last_count(tx, req.chat, actor.device)?;
        let next = lalia_contract::next_count(now_ms, last);
        context.count = next.map(|now| Count { now, prev: last });
        if context.count.is_none() {
            return refuse(CommandRefusal::StampOverflow);
        }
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
                StampRule::Follow(top_place(tx, req.chat, F::LABEL, limit)?)
            }
        },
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
    // The entry must also be read and folded here before it is signed, or
    // this device would send out what it cannot show itself.
    let aim = registry
        .aim_entry(F::LABEL, actor.device, event_id, &payload_bytes)
        .0;
    if matches!(aim, AimOutcome::Failed { .. }) {
        return refuse(CommandRefusal::Failed);
    }
    if let AimOutcome::Item(item) = aim {
        let mut rows = history.as_ref().map(History::raw).unwrap_or_default();
        rows.push(RawEntryRow {
            device: actor.device,
            event_id,
            author: Some(actor.author),
            stamp_ms: stamp,
            nr: i64::MAX,
            mark: false,
            payload: &payload_bytes,
        });
        let folded = registry.fold_item(F::LABEL, &item, &rows, local_author);
        if folded.is_err() {
            return refuse(CommandRefusal::Failed);
        }
    }
    Ok(Ok(Ready {
        operation,
        target: target_bytes.to_vec(),
        created: matches!(
            cmd_target,
            CommandTarget::New { .. } | CommandTarget::NewOn(_)
        )
        .then(|| default_item_key(actor.device, event_id)),
        event_id,
        fingerprint: fp,
        stamp,
        payload: payload_bytes,
    }))
}

fn execute_command_tx_inner<F: FeatureDef, R>(
    store: &mut crate::CoreStore,
    req: &CommandRequest<F::Command>,
    actor: &CommandActor,
    now_ms: i64,
    stage_envelope: impl FnOnce(EventId, &[u8], u64) -> Result<StagedEnvelopeWrite<R>, StageError>,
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
            actor,
            now_ms,
        )
    });
    let ready = match prepared {
        Ok(ready) => ready?,
        Err(Failed) => return refuse(CommandRefusal::Failed),
    };
    let Ready {
        operation,
        target,
        created,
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
    let author_seq = next_sequence(author_count(&tx, req.chat, actor.device)?)?;
    let staged = match stage_envelope(event_id, &payload_bytes, author_seq) {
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
                received_ms: now_ms,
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
        created,
        clear_draft: Some((F::LABEL, req.chat, target, req.action_id.clone())),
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
    let res = commit_tx_plan_inner(
        tx,
        &mut store.wakes,
        &mut store.fault.plan,
        &store.registry,
        local_author,
        view_version,
        &mut store.sync,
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

/// The highest place below `limit` held in one chat and feature: one seek in the window's index.
/// While the chat prepares, this covers only what it has read so far: posting never waits.
fn top_place(
    conn: &Connection,
    chat: AudienceId,
    feature: FeatureLabel,
    limit: i64,
) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT place FROM items WHERE chat=?1 AND feature=?2 AND place<?3
             ORDER BY place DESC LIMIT 1",
            params![chat.as_bytes(), feature.to_tag(), limit],
            |r| r.get(0),
        )
        .optional()?)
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

pub(crate) fn next_sequence(count: i64) -> Result<u64> {
    Ok(u64::try_from(count)? + 1)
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
            "SELECT item FROM entries WHERE chat=?1 AND device=?2 AND event=?3 AND mark=0 AND length(item)>0",
            params![chat.as_bytes(), device.as_bytes(), event.as_bytes()],
            |r| r.get(0),
        )
        .optional()?)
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
        "SELECT mark, device, event, author FROM entries
         WHERE chat=?1 AND feature=?2 AND item=?3 AND first<=?4 AND nr>?4",
    )?;
    let mut rows = stmt.query(params![chat.as_bytes(), feature.to_tag(), item, base_nr])?;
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
        Ok(matches!(
            check_base(&self.conn, chat, feature, item, base_nr)?,
            Base::Available
        ))
    }
}
