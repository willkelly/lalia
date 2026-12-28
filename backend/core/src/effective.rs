//! Seek the signed-order extrema declared by a feature. Payloads stay in
//! entries. The worker always rebuilds from those entries, never from ranks.
use std::collections::{BTreeMap, btree_map::Entry};

use crate::db::{Connection, Statement};
use anyhow::{Result, ensure};
use lalia_contract::{
    AimOutcome, FeatureOps, ItemRowView, ItemStatus, Primary, Projection, RawEntryRow, Reduction,
    WriteWho, decode_default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use rusqlite::{OptionalExtension, params};

use crate::classify::{OwnedEntryRow, entry_rows, map_entry_row, readable};
use crate::names;
use crate::ordinary;
use crate::registry::{Failed, FeatureRegistry};

/// The role in `ranks` of an entry whose record has no good copy.
pub(crate) const UNREADABLE: i64 = -1;

/// For a shown item with no withdrawal. Newest first; stop on a missing
/// entry or as soon as the reader has its answer. True only at the end.
pub(crate) fn creator_entries(
    db: &Connection,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
    (role, by): (usize, AuthorId),
    through: i64,
    mut visit: impl FnMut(RawEntryRow<'_>) -> bool,
) -> Result<bool> {
    let short = names::find(db, chat.as_bytes())?;
    let number = names::find_item(db, item)?;
    let tag = label.to_tag();
    let mut ranks = db.prepare(
        "SELECT nr,stamp,device,event FROM ranks INDEXED BY idx_rank_order WHERE chat=?1
         AND generation=(SELECT generation FROM chats WHERE chat=?1)
         AND feature=?2 AND item=?3 AND role=?4 AND bucket=?5 AND nr<=?6
         ORDER BY stamp DESC,device DESC,event DESC",
    )?;
    let key = params![
        chat.as_bytes(),
        tag,
        item,
        i64::try_from(role)?,
        encode(&by)?,
        through
    ];
    let mut source = db.prepare(entry_rows!(
        "",
        "e.chat=?1 AND e.nr=?2 AND e.feature=?3 AND e.item=?4 AND e.mark=0"
    ))?;
    for hit in ranks.query_map(key, Hit::read)? {
        let hit = hit?;
        let row = source
            .query_row(params![short, hit.nr, tag, number], |r| {
                map_entry_row(db, r)
            })
            .optional()?
            .flatten();
        let Some(row) = row
            .filter(|r| r.author == Some(by) && (r.device, r.event_id) == (hit.device, hit.event))
        else {
            return Ok(false);
        };
        if row.payload.is_none() || !visit(row.as_raw()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A missing or unreadable winner differs from an old edit with no field.
pub(crate) fn winner<F: lalia_contract::FeatureDef>(
    db: &Connection,
    chat: AudienceId,
    item: &[u8],
    role: (usize, AuthorId),
    named: impl Fn(&[u8]) -> Result<Option<bool>>,
) -> Result<Option<Option<bool>>> {
    let mut winner = None;
    creator_entries(db, chat, F::LABEL, item, role, i64::MAX, |row| {
        winner = named(row.payload).ok();
        false
    })?;
    Ok(winner)
}

impl crate::CoreStore {
    /// An old post mention can only keep calling if the winner still names me.
    pub fn removed<F: lalia_contract::FeatureDef>(
        &self,
        chat: AudienceId,
        item: &[u8],
        role: (usize, AuthorId),
        named: impl Fn(&[u8]) -> Result<Option<bool>>,
    ) -> Result<bool> {
        Ok(matches!(
            winner::<F>(&self.conn, chat, item, role, named)?,
            None | Some(Some(false))
        ))
    }

    /// Only for a winning addition that would otherwise ring. An incomplete
    /// history cannot establish that nobody has called this member before.
    pub fn first_addition<F: lalia_contract::FeatureDef>(
        &self,
        chat: AudienceId,
        item: &[u8],
        role: (usize, AuthorId),
        winner: i64,
        named: impl Fn(&[u8]) -> Result<Option<bool>>,
    ) -> Result<bool> {
        let mut edits = 0;
        let whole = creator_entries(&self.conn, chat, F::LABEL, item, role, i64::MAX, |row| {
            edits += 1;
            edits <= 256
                && (edits != 1 || row.nr == winner)
                && named(row.payload).is_ok_and(|names| names.unwrap_or(false) == (edits == 1))
        })?;
        Ok(whole && edits > 0)
    }
}

pub(crate) struct History {
    pub rows: Vec<OwnedEntryRow>,
    // Only the reduced history needs separate scalars: a superseded or
    // unauthorized row can still change the former, a later write in the
    // creator's chain that the feature ignores can still advance the latter.
    pub changed: Option<i64>,
    pub chain: Option<i64>,
}

impl History {
    pub fn raw(&self) -> Vec<RawEntryRow<'_>> {
        self.rows.iter().map(OwnedEntryRow::as_raw).collect()
    }

    pub fn project(
        &self,
        registry: &FeatureRegistry,
        label: FeatureLabel,
        item: &[u8],
        local_author: Option<AuthorId>,
    ) -> Result<Option<Projection>, Failed> {
        if !readable(&self.rows) {
            return Err(Failed);
        }
        let mut projection = registry.fold_item(label, item, &self.raw(), local_author)?;
        if let (Some(p), Some(changed)) = (&mut projection, self.changed) {
            p.view.changed = changed;
        }
        Ok(projection)
    }
}

/// The row of an item whose feature panicked, or that has an entry which
/// cannot be read. It is made without the feature, from the saved entries
/// alone, so every path gives the same row. Nobody can say that a damaged
/// message was read: it keeps the count that it has.
pub(crate) fn failed_item(
    db: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
    damaged: bool,
) -> Result<Option<Projection>> {
    let (chat, tag) = (chat.as_bytes(), label.to_tag());
    let number = names::find_item(db, item)?;
    let row = |r: &rusqlite::Row<'_>| {
        let id = (
            DeviceId::from_bytes(r.get(0)?),
            EventId::from_bytes(r.get(1)?),
        );
        Ok((id, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get(4)?))
    };
    let created = match decode_default_item_key(item) {
        Some((device, event)) => db
            .prepare(
                "SELECT (SELECT id FROM names WHERE short=device),event,nr,stamp,count FROM entries INDEXED BY idx_entries_event
                 WHERE chat=(SELECT short FROM names WHERE id=?1) AND device=(SELECT short FROM names WHERE id=?2) AND substr(event,4,5)=substr(?3,4,5) AND event=?3
                 AND feature=?4 AND (item IS NULL OR item=?5) AND mark=0 AND nr>=1",
            )?
            .query_row(
                params![chat, device.as_bytes(), event.as_bytes(), tag, number],
                row,
            )
            .optional()?,
        None => None,
    };
    let create_nr = created.map(|(_, nr, ..)| nr);
    let needs_create = registry
        .ops(label)
        .is_some_and(|ops| ops.roles().contains(&Reduction::Identity));
    let shown = match created {
        None if !needs_create => db
            .prepare(
                "SELECT (SELECT id FROM names WHERE short=device),event,nr,stamp,count FROM entries INDEXED BY idx_entries_item
                 WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature=?2 AND item=?3 AND mark=0 AND nr>=1
                 ORDER BY nr DESC LIMIT 1",
            )?
            .query_row(params![chat, tag, number], row)
            .optional()?,
        created => created,
    };
    let Some(((device, event), last, stamp, count)) = shown else {
        return Ok(None);
    };
    let (unread, count) = match create_nr {
        Some(nr) if damaged => ordinary::unread(nr, count, stamp),
        _ => (0, None),
    };
    let changed = db
        .prepare(
            "SELECT nr FROM entries INDEXED BY idx_entries_item
             WHERE chat=(SELECT short FROM names WHERE id=?1) AND feature=?2 AND item=?3 ORDER BY nr DESC LIMIT 1",
        )?
        .query_row(params![chat, tag, number], |r| r.get(0))
        .optional()?
        .unwrap_or(last);
    Ok(Some(Projection {
        recipients: None,
        mentioned: None,
        view: ItemRowView {
            status: ItemStatus::Failed,
            stamp,
            time: stamp,
            after: None,
            unread,
            count,
            changed,
            data: Vec::new(),
            text: None,
        },
        primary: Primary {
            device,
            event,
            create_nr,
        },
        effect: None,
        files: Vec::new(),
        named_by: BTreeMap::new(),
        placed_by: Vec::new(),
    }))
}

/// Whether an item on the screen has this entry as the one that it stands for.
pub(crate) fn stands_for_item(
    db: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM entries e INDEXED BY idx_entries_event
             WHERE e.chat=(SELECT short FROM names WHERE id=?1) AND e.device=(SELECT short FROM names WHERE id=?2)
               AND substr(e.event,4,5)=substr(?3,4,5) AND e.event=?3 AND e.mark=0
               AND (e.item IS NULL OR EXISTS(SELECT 1 FROM items i
                    WHERE i.chat=e.chat AND i.feature=e.feature AND i.is_damage=0 AND i.item=e.item
                      AND i.primary_device=e.device AND i.primary_event=e.event))",
        )?
        .exists(params![chat.as_bytes(), device.as_bytes(), event.as_bytes()])?)
}

/// Prepare each query on first use and reuse it across a batch. In
/// particular, fresh Creates need neither rank writes nor role queries.
pub(crate) struct Statements<'db> {
    db: &'db Connection,
    statements: BTreeMap<&'static str, Statement<'db>>,
}

impl<'db> Statements<'db> {
    pub fn new(db: &'db Connection) -> Self {
        Self {
            db,
            statements: BTreeMap::new(),
        }
    }

    pub fn record(&self, n: i64) -> Result<Option<crate::sync::Record>> {
        crate::sync::Record::read(self.db, n)
    }

    pub fn failed_item(
        &self,
        registry: &FeatureRegistry,
        chat: AudienceId,
        label: FeatureLabel,
        item: &[u8],
        damaged: bool,
    ) -> Result<Option<Projection>> {
        failed_item(self.db, registry, chat, label, item, damaged)
    }

    pub(crate) fn prepare(&mut self, sql: &'static str) -> rusqlite::Result<&mut Statement<'db>> {
        Ok(match self.statements.entry(sql) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(self.db.prepare(sql)?),
        })
    }

    pub fn load(
        &mut self,
        registry: &FeatureRegistry,
        chat: AudienceId,
        label: FeatureLabel,
        item: &[u8],
        base: Option<i64>,
    ) -> Result<History> {
        if let Some(ops) = registry.ops(label)
            && let Some(history) = self.selected(ops, chat, item, base, usize::MAX)?
        {
            return Ok(history);
        }
        // Full T4 for unranked features, older bases and keys the worker has
        // not crossed yet. The worker itself always reads budgeted history.
        let db = self.db;
        let number = names::find_item(db, item)?;
        let mut rows: Vec<_> = self
            .prepare(entry_rows!(
                "INDEXED BY idx_entries_item",
                "e.chat=?1 AND e.feature=?2 AND e.item=?3 AND e.nr BETWEEN 1 AND ?4"
            ))?
            .query_map(
                params![
                    names::find(db, chat.as_bytes())?,
                    label.to_tag(),
                    number,
                    base.unwrap_or(i64::MAX)
                ],
                |r| map_entry_row(db, r),
            )?
            .filter_map(|row| row.transpose())
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            rows.extend(
                ordinary::entry(db, chat, label, item)?
                    .filter(|e| base.is_none_or(|base| e.nr <= base)),
            );
        }
        Ok(History {
            rows,
            changed: None,
            chain: None,
        })
    }

    pub fn selected(
        &mut self,
        ops: &FeatureOps,
        chat: AudienceId,
        item: &[u8],
        base: Option<i64>,
        limit: usize,
    ) -> Result<Option<History>> {
        if ops.roles().is_empty() {
            return Ok(None);
        }
        let chat = chat.as_bytes();
        let tag = ops.label.to_tag();
        let db = self.db;
        let entry_chat = names::find(db, chat)?;
        let entry_item = names::find_item(db, item)?;
        let (generation, next, cap) = self
            .prepare("SELECT generation,next,cap FROM chats WHERE chat=?1")?
            .query_row([chat], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .optional()?
            .unwrap_or_default();
        // During classification a pre-cap membership may still have its old
        // rank. New keys and keys already crossed can use the index immediately.
        if let Some(next) = next
            && next <= cap
            && self
                .prepare(
                    "SELECT 1 FROM entries INDEXED BY idx_entries_item WHERE chat=?1 AND feature=?2 AND item=?3
                     AND nr BETWEEN ?4 AND ?5 LIMIT 1",
                )?
                .exists(params![entry_chat, tag, entry_item, next, cap])?
        {
            return Ok(None);
        }
        if let Some(base) = base
            && self
                .prepare(
                    "SELECT 1 FROM entries INDEXED BY idx_entries_item WHERE chat=?1 AND feature=?2 AND item=?3
                     AND nr>?4 LIMIT 1",
                )?
                .exists(params![entry_chat, tag, entry_item, base])?
        {
            return Ok(None);
        }
        let rank_tail = self
            .prepare(
                "SELECT nr FROM ranks WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4
                 ORDER BY nr DESC LIMIT 1",
            )?
            .query_row(params![chat, generation, tag, item], |r| r.get::<_, i64>(0))
            .optional()?;
        let mut changed = rank_tail.unwrap_or(0);
        let mut rows = Vec::new();
        if rank_tail.is_some()
            && let Some(nr) = self
                .prepare(
                    "SELECT nr FROM ranks INDEXED BY idx_rank_order
                     WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4 AND role=?5 LIMIT 1",
                )?
                .query_row(params![chat, generation, tag, item, UNREADABLE], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?
        {
            let unreadable = self
                .prepare(entry_rows!("", "e.chat=?1 AND e.nr=?2"))?
                .query_row(params![entry_chat, nr], |r| map_entry_row(db, r))?;
            return Ok(Some(History {
                rows: unreadable.into_iter().collect(),
                changed: Some(changed),
                chain: None,
            }));
        }
        let mut chain = None;
        let mut creator = None;
        if ops.roles().contains(&Reduction::Identity) {
            if let Some((device, event)) = decode_default_item_key(item)
                && let Some(row) = self
                    .prepare(entry_rows!(
                        "INDEXED BY idx_entries_event",
                        "e.chat=?1 AND e.device=?2 AND substr(e.event,4,5)=substr(?3,4,5) AND e.event=?3
                         AND e.feature=?4 AND (e.item IS NULL OR e.item=?5) AND e.mark=0 AND e.nr>=1"
                    ))?
                    .query_row(
                        params![
                            entry_chat,
                            names::find(db, device.as_bytes())?,
                            event.as_bytes(),
                            tag,
                            entry_item
                        ],
                        |r| map_entry_row(db, r),
                    )
                    .optional()?
                    .flatten()
            {
                // The list above does not have an ordinary message.
                if base.is_some_and(|base| row.nr > base) {
                    return Ok(None);
                }
                let Some(payload) = &row.payload else {
                    return Ok(Some(History {
                        changed: Some(changed.max(row.nr)),
                        rows: vec![row],
                        chain: None,
                    }));
                };
                if let (AimOutcome::Item(key), stamp, Some(rank)) =
                    crate::registry::aim(ops, device, event, payload)
                    && key == item
                    && ops.roles()[rank.role] == Reduction::Identity
                {
                    ensure!(limit > 0, "effective row limit exceeded");
                    creator = row.author;
                    chain = Some(stamp);
                    changed = changed.max(row.nr);
                    rows.push(row);
                }
            }
            // Without the identity no dependent role has a command target.
            // With no other ranks the identity is the whole history.
            if creator.is_none() || rank_tail.is_none() {
                return Ok(Some(History {
                    rows,
                    changed: Some(changed),
                    chain,
                }));
            }
        }
        let creator = creator.map(|a| encode(&a)).transpose()?;
        let mut hits = Vec::new();
        let mut boundaries = vec![None; ops.roles().len()];
        for (role, &rule) in ops.roles().iter().enumerate() {
            if rule == Reduction::Identity {
                continue;
            }
            let number = i64::try_from(role)?;
            let mut bucket = match rule.who() {
                WriteWho::Anyone => Vec::new(),
                WriteWho::Creator => creator
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("role requires a creator"))?,
            };
            loop {
                if rule == Reduction::LastPerGroup {
                    // Each bucket begins with an encoded author, so even the
                    // first bucket sorts strictly after the empty blob.
                    let Some(next) = self
                        .prepare(
                            "SELECT bucket FROM ranks INDEXED BY idx_rank_order
                             WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4
                             AND role=?5 AND bucket>?6 ORDER BY bucket LIMIT 1",
                        )?
                        .query_row(params![chat, generation, tag, item, number, bucket], |r| {
                            r.get(0)
                        })
                        .optional()?
                    else {
                        break;
                    };
                    bucket = next;
                }
                let key = params![chat, generation, tag, item, number, bucket];
                let last = self
                    .prepare(
                        "SELECT nr,stamp,device,event FROM ranks INDEXED BY idx_rank_order
                         WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4
                         AND role=?5 AND bucket=?6
                         ORDER BY stamp DESC,device DESC,event DESC LIMIT 1",
                    )?
                    .query_row(key, Hit::read)
                    .optional()?;
                let Some(last) = last else { break };
                if rule != Reduction::LastPerGroup {
                    chain = chain.max(Some(last.stamp));
                }
                let selected = match rule {
                    Reduction::First(_) => self
                        .prepare(
                            "SELECT nr,stamp,device,event FROM ranks INDEXED BY idx_rank_order
                             WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4
                             AND role=?5 AND bucket=?6 ORDER BY stamp,device,event LIMIT 1",
                        )?
                        .query_row(key, Hit::read)
                        .map(Some)?,
                    Reduction::LastBefore { role: boundary, .. } => {
                        if let Some(Hit {
                            stamp,
                            device,
                            event,
                            ..
                        }) = boundaries[boundary]
                        {
                            self.prepare(
                                "SELECT nr,stamp,device,event FROM ranks INDEXED BY idx_rank_order
                                 WHERE chat=?1 AND generation=?2 AND feature=?3 AND item=?4
                                 AND role=?5 AND bucket=?6 AND (stamp,device,event)<(?7,?8,?9)
                                 ORDER BY stamp DESC,device DESC,event DESC LIMIT 1",
                            )?
                            .query_row(
                                params![
                                    chat,
                                    generation,
                                    tag,
                                    item,
                                    number,
                                    bucket,
                                    stamp,
                                    device.as_bytes(),
                                    event.as_bytes()
                                ],
                                Hit::read,
                            )
                            .optional()?
                        } else {
                            Some(last)
                        }
                    }
                    Reduction::LastPerGroup => Some(last),
                    Reduction::Identity => unreachable!(),
                };
                if let Some(hit) = selected {
                    ensure!(
                        rows.len() + hits.len() < limit,
                        "effective row limit exceeded"
                    );
                    hits.push(hit);
                }
                if rule != Reduction::LastPerGroup {
                    boundaries[role] = selected;
                    break;
                }
            }
        }
        hits.sort_unstable_by_key(Hit::order);
        if !hits.is_empty() {
            let source = self.prepare(entry_rows!(
                "",
                "e.chat=?1 AND e.nr=?2 AND e.feature=?3 AND e.item=?4
                 AND e.device=?5 AND e.event=?6 AND e.mark=0"
            ))?;
            for hit in hits {
                let row = source
                    .query_row(
                        params![
                            entry_chat,
                            hit.nr,
                            tag,
                            entry_item,
                            names::find(db, hit.device.as_bytes())?,
                            hit.event.as_bytes()
                        ],
                        |r| map_entry_row(db, r),
                    )?
                    .ok_or_else(|| anyhow::anyhow!("invalid effective membership"))?;
                rows.push(row);
            }
        }
        Ok(Some(History {
            rows,
            changed: Some(changed),
            chain,
        }))
    }
}

#[derive(Clone, Copy)]
struct Hit {
    nr: i64,
    stamp: i64,
    device: DeviceId,
    event: EventId,
}

impl Hit {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            nr: row.get(0)?,
            stamp: row.get(1)?,
            device: DeviceId::from_bytes(row.get(2)?),
            event: EventId::from_bytes(row.get(3)?),
        })
    }

    fn order(&self) -> (i64, DeviceId, EventId) {
        (self.stamp, self.device, self.event)
    }
}
