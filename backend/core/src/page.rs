//! A signed page of many messages in the store (`doc/design/pages.md`, 3).
//! Each of its messages has an entry of its own, whose `record` is the page and
//! whose `number` is the author's number of the message. From there on nobody
//! asks where a message came from. A page that cannot be shown has one entry
//! for all of it, with the number 0.
use std::cell::RefCell;

use crate::changes::Changes;
use crate::classify::{RankWriter, delete_damage_row_tx, move_entry_out_tx};
use crate::db::{Connection, Transaction};
use crate::original::opened;
use crate::registry::FeatureRegistry;
use crate::sync::{Projection, Record};
use crate::tx::{CommitPlanResult, StagedEnvelopeWrite, TxPlan, commit_tx_plan_inner, next_own};
use anyhow::{Context, Result, anyhow, ensure};
use lalia_contract::{AcceptedInput, AimOutcome, StageError, checked_stamp};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId};
use lalia_proto::page::{MAX_MESSAGES, Message, PageError, pack, unpack};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync::Hour;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::SignedEnvelope;
use rusqlite::{OptionalExtension, params};

/// Of the entry that stands for a whole page.
const WHOLE: u64 = 0;

/// Whether `entries.number` says that.
pub(crate) fn is_whole(number: Option<i64>) -> bool {
    number.is_some_and(|n| n.unsigned_abs() == WHOLE)
}

/// The rules that say which pages are good. Whoever loosens them raises this,
/// so that every chat is read again and the pages that waited are shown.
pub(crate) const RULES: u32 = 1;

type Read = Result<Vec<Message>, PageError>;

/// The page that was read last. Messages of one page are asked for together,
/// and only its id could tell a damaged one from the right one, so a page
/// comes here after its id was checked.
#[derive(Default)]
pub(crate) struct Last(RefCell<Option<(EntryHash, Read)>>);

/// What the chat reads in place of something that this version cannot show: a
/// message of a kind that nobody knows, `[u32::MAX, {}]`.
const NEWER: [u8; 7] = [0x82, 0x1a, 0xff, 0xff, 0xff, 0xff, 0xa0];

/// Every page entry is stored under Chat. Even a registered non-chat tag
/// inside a page gives the same placeholder, so adding that tag cannot
/// change the page. Supporting it here would require raising `RULES`.
fn payload(message: &Message) -> Vec<u8> {
    if message.feature == FeatureLabel::Chat {
        message.payload.clone()
    } else {
        NEWER.to_vec()
    }
}

/// The whole page has to be shown as this.
fn whole(why: PageError) -> Vec<u8> {
    match why {
        PageError::Newer => NEWER.to_vec(),
        PageError::Damaged(_) => Vec::new(),
    }
}

/// The hour in which a message says that it was written, if it can be read.
fn hour(registry: &FeatureRegistry, message: &Message) -> Option<Hour> {
    if message.feature != FeatureLabel::Chat {
        return None;
    }
    let entry = message.event.as_bytes();
    registry
        .readable_signed_time(FeatureLabel::Chat, entry, &message.payload)
        .and_then(checked_stamp)
        .and_then(Hour::from_stamp)
}

/// The rules that need the entry around the page. A page lies in the
/// comparison where its newest message lies. One whose time cannot be read may
/// be the newest.
fn fits(
    registry: &FeatureRegistry,
    messages: &[Message],
    page_hour: Hour,
    page_sequence: u64,
) -> Result<(), PageError> {
    if messages.iter().any(|m| m.sequence >= page_sequence) {
        return Err(PageError::Damaged("a number after that of the page"));
    }
    let hours: Vec<_> = messages.iter().map(|m| hour(registry, m)).collect();
    if hours.iter().flatten().any(|&h| h > page_hour) {
        return Err(PageError::Damaged("a message after the hour of the page"));
    }
    if hours.iter().all(|h| h.is_some_and(|h| h < page_hour)) {
        return Err(PageError::Damaged("no message in the hour of the page"));
    }
    Ok(())
}

/// The single versions that a record brings: itself, or the messages in it.
pub(crate) fn versions(registry: &FeatureRegistry, record: Projection) -> Vec<Projection> {
    if record.feature != FeatureLabel::Page {
        return vec![record];
    }
    let read = if record.unavailable {
        Err(PageError::Damaged("cannot be opened"))
    } else {
        unpack(&record.input.payload)
    };
    spread(registry, &record, &read)
}

fn spread(registry: &FeatureRegistry, record: &Projection, read: &Read) -> Vec<Projection> {
    let single = |event, sequence, number, hour, payload| Projection {
        input: AcceptedInput {
            event_id: event,
            payload,
            ..record.input.clone()
        },
        feature: FeatureLabel::Chat,
        sequence,
        number: Some(number),
        id: record.id,
        hour,
        unavailable: record.unavailable,
    };
    let good = read.as_ref().map_err(|&why| why).and_then(|messages| {
        fits(registry, messages, record.hour, record.sequence)?;
        Ok(messages)
    });
    match good {
        Ok(messages) => messages
            .iter()
            .map(|m| {
                let hour = message_hour(registry, m, record.hour);
                single(m.event, m.sequence, m.sequence, hour, payload(m))
            })
            .collect(),
        Err(why) => {
            let event = record.input.event_id;
            vec![single(
                event,
                record.sequence,
                WHOLE,
                record.hour,
                whole(why),
            )]
        }
    }
}

/// Where a message belongs that says this about its time. A time that only a
/// later version can read, and that is after the page, damages the message.
fn message_hour(registry: &FeatureRegistry, message: &Message, page: Hour) -> Hour {
    hour(registry, message).map_or(page, |own| own.min(page))
}

/// The same for an entry that is already here.
pub(crate) fn saved_hour(
    registry: &FeatureRegistry,
    own: &[u8],
    payload: &[u8],
    page: Hour,
) -> Hour {
    registry
        .readable_signed_time(FeatureLabel::Chat, own, payload)
        .and_then(checked_stamp)
        .and_then(Hour::from_stamp)
        .map_or(page, |own| own.min(page))
}

/// A page that could not be shown, read again by this version. None if it
/// still cannot be shown.
pub(crate) fn again(
    db: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    author: AuthorId,
    record: i64,
) -> Result<Option<Vec<Projection>>> {
    let all = candidates(db, registry, chat, author, record)?;
    Ok(all.filter(|all| all.iter().all(|one| one.number != Some(WHOLE))))
}

/// Include the placeholder for an unreadable page. It too can have
/// lost a contest under the outer event before a store upgrade.
pub(crate) fn candidates(
    db: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    author: AuthorId,
    record: i64,
) -> Result<Option<Vec<Projection>>> {
    let Some(saved) = Record::read(db, record)? else {
        return Ok(None);
    };
    let (Some(event), Some(hour), Some(sequence)) = (saved.event, saved.hour, saved.author_seq)
    else {
        return Ok(None);
    };
    let page = Projection {
        input: AcceptedInput {
            chat,
            device: saved.signer,
            event_id: event,
            author,
            signed_time_ms: None,
            payload: Vec::new(),
        },
        feature: FeatureLabel::Page,
        sequence,
        number: None,
        id: saved.id,
        hour,
        unavailable: saved.unavailable,
    };
    if saved.unavailable {
        return Ok(Some(versions(registry, page)));
    }
    with(db, record, |read| spread(registry, &page, read))
}

/// The entry that stood for a whole page goes when its messages are here.
/// Its number is returned.
pub(crate) fn retire(
    tx: &Transaction<'_>,
    versions: &[Projection],
    changes: &mut Changes,
    ranks: &mut RankWriter<'_>,
) -> Result<Option<i64>> {
    let Some(one) = versions
        .first()
        .filter(|one| one.number.is_some_and(|number| number != WHOLE))
    else {
        return Ok(None);
    };
    let chat = one.input.chat;
    // Only the messages have entry rows. Keep the envelope discoverable
    // by its own signed event even when all its messages win.
    let n = crate::sync::find(tx, chat, one.id)?.context("missing expanded page")?;
    tx.execute(
        "UPDATE sync_records SET displaced=2 WHERE record_no=? AND displaced IS NOT 2",
        [n],
    )?;
    let old = tx
        .prepare(
            // CROSS keeps the record first: the other way round reads the whole chat.
            "SELECT e.nr,e.feature FROM sync_records r INDEXED BY sync_ids
             CROSS JOIN entries e INDEXED BY idx_entries_event
             ON e.chat=r.a AND e.device=r.signer AND substr(e.event,4,5)=substr(r.event,4,5) AND e.event=r.event
             WHERE r.a=(SELECT short FROM names WHERE id=?1) AND substr(r.id,1,6)=substr(?2,1,6) AND r.id=?2
             AND e.mark=0 AND e.number=0 AND e.record=r.record_no",
        )?
        .query_row(params![chat.as_bytes(), one.id.as_bytes()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((nr, tag)) = old else {
        return Ok(None);
    };
    ranks.remove(chat, nr)?;
    if delete_damage_row_tx(tx, chat, tag, nr)? {
        changes.notice_changed(chat, nr);
    }
    move_entry_out_tx(tx, chat, nr, &[])?;
    Ok(Some(nr))
}

/// What the entry with this number says. None if there is no good copy.
pub(crate) fn content(
    db: &Connection,
    record: i64,
    number: u64,
    event: EventId,
) -> Result<Option<Vec<u8>>> {
    let found = with(db, record, |read| match read {
        // It was good for this version, but not at its place.
        Ok(_) if number == WHOLE => Some(Vec::new()),
        Err(why) => (number == WHOLE).then(|| whole(*why)),
        Ok(messages) => {
            let at = messages
                .binary_search_by_key(&number, |m| m.sequence)
                .ok()?;
            (messages[at].event == event).then(|| payload(&messages[at]))
        }
    })?;
    Ok(found.flatten())
}

/// What this device wants to write as one page: an event and its content each.
pub type Draft = [(EventId, Vec<u8>)];

/// What is to be signed as one page.
pub struct Ready {
    pub packed: Vec<u8>,
    pub sequence: u64,
    pub hour: Hour,
}

/// The most that the messages of one page of ours hold. With what stands
/// around them it always fits a record, also where nothing can be packed.
const CONTENT: usize = 240 * 1024;

/// How many of these messages, from the first on, one page takes.
pub fn fitting(draft: &Draft) -> usize {
    let mut room = CONTENT;
    let fits = draft.iter().take(MAX_MESSAGES).take_while(|(_, payload)| {
        let left = room.checked_sub(payload.len() + 32);
        room = left.unwrap_or(0);
        left.is_some()
    });
    fits.count()
}

impl crate::CoreStore {
    /// Write many messages of this device at once, for the import. Those whose
    /// event is here already are left out, so a repeated import writes nothing
    /// twice. The answer names those that were written. If there are none, no
    /// page is made. `sign` gets the page; its number comes after all of its
    /// messages.
    pub fn write_page<R>(
        &mut self,
        (chat, device, author): (AudienceId, DeviceId, AuthorId),
        event: EventId,
        draft: &Draft,
        sign: impl FnOnce(&Ready) -> Result<StagedEnvelopeWrite<R>, StageError>,
    ) -> Result<(Vec<EventId>, Option<R>, CommitPlanResult)> {
        let (view_version, local_author) = (self.view_version(), self.local_author());
        let tx = self.conn.transaction()?;
        ensure!(
            self.sync.can_write(chat, device) && crate::changes::is_readable(&tx, chat)?,
            "no access"
        );
        ensure!(!crate::sync::erasing(&tx, chat)?, "preparing chat");
        ensure!(!self.sync.erased(&tx, chat, device, event)?, "deleted page");
        let mut messages = Vec::new();
        let mut newest = None;
        let mut sequence = next_own(&tx, chat, device)?;
        for (event, payload) in draft {
            let here = tx
                .prepare("SELECT 1 FROM entries INDEXED BY idx_entries_event WHERE chat=(SELECT short FROM names WHERE id=?1) AND device=(SELECT short FROM names WHERE id=?2) AND substr(event,4,5)=substr(?3,4,5) AND event=?3 AND mark=0")?
                .exists([&chat.as_bytes()[..], device.as_bytes(), event.as_bytes()])?;
            if here || self.sync.erased(&tx, chat, device, *event)? {
                continue;
            }
            // It must be read here before it is signed, as for a command.
            let (aim, _) = self
                .registry
                .aim_entry(FeatureLabel::Chat, device, *event, payload);
            ensure!(
                matches!(aim, AimOutcome::Item(_)),
                "a message that this version cannot read"
            );
            let message = Message {
                event: *event,
                sequence,
                feature: FeatureLabel::Chat,
                payload: payload.clone(),
            };
            let own = hour(&self.registry, &message).context("a message without a time")?;
            newest = newest.max(Some(own));
            messages.push(message);
            sequence += 1;
        }
        let Some(hour) = newest else {
            return Ok((Vec::new(), None, CommitPlanResult::default()));
        };
        let packed = pack(&messages).map_err(|why| anyhow!("no page: {why:?}"))?;
        let ready = Ready {
            packed,
            sequence,
            hour,
        };
        let staged = sign(&ready).map_err(|why| anyhow!("not signed: {why:?}"))?;
        let input = AcceptedInput {
            chat,
            device,
            event_id: event,
            author,
            signed_time_ms: Some(hour.placement()),
            payload: ready.packed,
        };
        let plan = TxPlan {
            key_base: staged.key_book.as_ref().map(|_| self.sync.key_base()),
            key_book: staged.key_book,
            shared_records: staged.wraps,
            accepted: vec![(FeatureLabel::Page, input, staged.entry)],
            ..TxPlan::default()
        };
        plan.check_records()?;
        let result = commit_tx_plan_inner(
            tx,
            &mut self.wakes,
            &mut self.fault.plan,
            &self.registry,
            local_author,
            view_version,
            &mut self.sync,
            &mut self.originals,
            &plan,
        )?;
        let written = messages.iter().map(|m| m.event).collect();
        Ok((written, Some(staged.extra), result))
    }
}

/// The author's numbers of the messages in this record, if it is a page.
pub(crate) fn numbers(db: &Connection, record: i64) -> Result<Vec<u64>> {
    let found = with(db, record, |read| match read {
        Ok(messages) => messages.iter().map(|m| m.sequence).collect(),
        Err(_) => Vec::new(),
    })?;
    Ok(found.unwrap_or_default())
}

/// The message addresses in an expanded page. A damaged original cannot
/// supply them; only then must we look through its signer's projections.
pub(crate) fn children(
    db: &Connection,
    chat: AudienceId,
    signer: DeviceId,
    record: i64,
) -> Result<Vec<EventId>> {
    if let Some(Some(events)) = with(db, record, |read| {
        read.as_ref()
            .ok()
            .map(|messages| messages.iter().map(|m| m.event).collect())
    })? {
        return Ok(events);
    }
    let mut rows = db.prepare(
        "SELECT event FROM entries WHERE chat=(SELECT short FROM names WHERE id=?)
           AND device=(SELECT short FROM names WHERE id=?) AND record=? AND number>0 AND mark=0",
    )?;
    Ok(rows
        .query_map(params![chat.as_bytes(), signer.as_bytes(), record], |r| {
            r.get(0).map(EventId::from_bytes)
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Only for a page whose key this device has, so whose record was admitted.
fn with<T>(db: &Connection, record: i64, use_it: impl FnOnce(&Read) -> T) -> Result<Option<T>> {
    let id: Option<[u8; 32]> = db
        .query_row(
            "SELECT id FROM sync_records WHERE record_no=?1 AND damage IS NULL",
            [record],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = id.map(EntryHash::from_bytes) else {
        return Ok(None);
    };
    if let Some((last, read)) = &*db.page.0.borrow()
        && *last == id
    {
        return Ok(Some(use_it(read)));
    }
    let good = Record::read(db, record)?.filter(|saved| {
        SignedEnvelope::from_bytes(&saved.raw).is_ok_and(|env| entry_envelope_hash(&env) == id)
    });
    let packed = good.map(|saved| opened(db, &saved.raw)).transpose()?;
    let Some(packed) = packed.flatten() else {
        return Ok(None);
    };
    let read = unpack(&packed);
    let answer = use_it(&read);
    *db.page.0.borrow_mut() = Some((id, read));
    Ok(Some(answer))
}
