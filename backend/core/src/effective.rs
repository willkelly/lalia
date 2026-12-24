//! Seek the signed-order extrema declared by a feature. Payloads stay in
//! entries. The worker always rebuilds from those entries, never from ranks.
use std::collections::{BTreeMap, btree_map::Entry};

use crate::db::Connection;
use anyhow::{Result, ensure};
use lalia_contract::{
    AimOutcome, FeatureOps, ItemRowView, ItemStatus, Primary, Projection, RawEntryRow, Reduction,
    WriteWho, decode_default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use rusqlite::{CachedStatement, OptionalExtension, params};

use crate::classify::{OwnedEntryRow, map_entry_row};
use crate::registry::{Failed, FeatureRegistry};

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
        let mut projection = registry.fold_item(label, item, &self.raw(), local_author)?;
        if let (Some(p), Some(changed)) = (&mut projection, self.changed) {
            p.view.changed = changed;
        }
        Ok(projection)
    }
}

/// The row of an item whose feature panicked. It is made without the feature,
/// from the saved entries alone, so every path gives the same row.
pub(crate) fn failed_item(
    db: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    label: FeatureLabel,
    item: &[u8],
) -> Result<Option<Projection>> {
    let (chat, tag) = (chat.as_bytes(), label.to_tag());
    let row = |r: &rusqlite::Row<'_>| {
        let id = (
            DeviceId::from_bytes(r.get(0)?),
            EventId::from_bytes(r.get(1)?),
        );
        Ok((id, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
    };
    let created = match decode_default_item_key(item) {
        Some((device, event)) => db
            .prepare(
                "SELECT device,event,nr,stamp FROM entries
                 WHERE chat=?1 AND device=?2 AND event=?3
                 AND feature=?4 AND item=?5 AND mark=0 AND nr>=1",
            )?
            .query_row(
                params![chat, device.as_bytes(), event.as_bytes(), tag, item],
                row,
            )
            .optional()?,
        None => None,
    };
    let create_nr = created.map(|(_, nr, _)| nr);
    let needs_create = registry
        .ops(label)
        .is_some_and(|ops| ops.roles().contains(&Reduction::Identity));
    let shown = match created {
        None if !needs_create => db
            .prepare(
                "SELECT device,event,nr,stamp FROM entries INDEXED BY idx_entries_item
                 WHERE chat=?1 AND feature=?2 AND item=?3 AND mark=0 AND nr>=1
                 ORDER BY nr DESC LIMIT 1",
            )?
            .query_row(params![chat, tag, item], row)
            .optional()?,
        created => created,
    };
    let Some(((device, event), _, stamp)) = shown else {
        return Ok(None);
    };
    let changed = db
        .prepare(
            "SELECT nr FROM entries INDEXED BY idx_entries_item
             WHERE chat=?1 AND feature=?2 AND item=?3 ORDER BY nr DESC LIMIT 1",
        )?
        .query_row(params![chat, tag, item], |r| r.get(0))?;
    Ok(Some(Projection {
        view: ItemRowView {
            status: ItemStatus::Failed,
            stamp,
            time: stamp,
            after: None,
            unread: 0,
            count: None,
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
    }))
}

/// Prepare each query on first use and reuse it across a batch. In
/// particular, fresh Creates need neither rank writes nor role queries.
pub(crate) struct Statements<'db> {
    db: &'db Connection,
    statements: BTreeMap<&'static str, CachedStatement<'db>>,
}

impl<'db> Statements<'db> {
    pub fn new(db: &'db Connection) -> Self {
        Self {
            db,
            statements: BTreeMap::new(),
        }
    }

    pub fn failed_item(
        &self,
        registry: &FeatureRegistry,
        chat: AudienceId,
        label: FeatureLabel,
        item: &[u8],
    ) -> Result<Option<Projection>> {
        failed_item(self.db, registry, chat, label, item)
    }

    pub(crate) fn prepare(
        &mut self,
        sql: &'static str,
    ) -> rusqlite::Result<&mut CachedStatement<'db>> {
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
        let rows = self
            .prepare(
                "SELECT device,event,author,stamp,nr,mark,payload FROM entries
                 WHERE chat=?1 AND feature=?2 AND item=?3 AND nr BETWEEN 1 AND ?4",
            )?
            .query_map(
                params![
                    chat.as_bytes(),
                    label.to_tag(),
                    item,
                    base.unwrap_or(i64::MAX)
                ],
                map_entry_row,
            )?
            .filter_map(|row| row.transpose())
            .collect::<rusqlite::Result<_>>()?;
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
                    "SELECT 1 FROM entries WHERE chat=?1 AND feature=?2 AND item=?3
                     AND nr BETWEEN ?4 AND ?5 LIMIT 1",
                )?
                .exists(params![chat, tag, item, next, cap])?
        {
            return Ok(None);
        }
        if let Some(base) = base
            && self
                .prepare(
                    "SELECT 1 FROM entries WHERE chat=?1 AND feature=?2 AND item=?3
                     AND nr>?4 LIMIT 1",
                )?
                .exists(params![chat, tag, item, base])?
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
        let mut chain = None;
        let mut creator = None;
        if ops.roles().contains(&Reduction::Identity) {
            if let Some((device, event)) = decode_default_item_key(item)
                && let Some(row) = self
                    .prepare(
                        "SELECT device,event,author,stamp,nr,mark,payload FROM entries
                         WHERE chat=?1 AND device=?2 AND event=?3
                         AND feature=?4 AND item=?5 AND mark=0 AND nr>=1",
                    )?
                    .query_row(
                        params![chat, device.as_bytes(), event.as_bytes(), tag, item],
                        map_entry_row,
                    )
                    .optional()?
                    .flatten()
                && let (AimOutcome::Item(key), stamp, Some(rank)) =
                    crate::registry::aim(ops, device, event, &row.payload)
                && key == item
                && ops.roles()[rank.role] == Reduction::Identity
            {
                ensure!(limit > 0, "effective row limit exceeded");
                creator = row.author;
                chain = Some(stamp);
                changed = changed.max(row.nr);
                rows.push(row);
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
            let source = self.prepare(
                "SELECT device,event,author,stamp,nr,mark,payload FROM entries
                 WHERE chat=?1 AND nr=?2 AND feature=?3 AND item=?4
                 AND device=?5 AND event=?6 AND mark=0",
            )?;
            for hit in hits {
                let row = source
                    .query_row(
                        params![
                            chat,
                            hit.nr,
                            tag,
                            item,
                            hit.device.as_bytes(),
                            hit.event.as_bytes()
                        ],
                        map_entry_row,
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
