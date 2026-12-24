//! ONE bounded feature window reader (with R9 verification inside), `base N` reconstruction, and durable drafts (`structure-gate.md` §2, `S1`).

use crate::db::Connection;
use anyhow::{Result, ensure};
use lalia_contract::{
    AimOutcome, ChatStatus, CommandRequest, DamageItemData, DraftRecord, FeatureDef, ItemRowView,
    ItemStatus, NotShown, StoreDamageRow, WindowCursor, WindowPage, WindowReadError, WindowRow,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId, NetworkId};
use lalia_proto::sender_keys::SenderKeyState;
use lalia_proto::sync_gate::{FeatureLabel, read_stored_envelope};
use lalia_proto::wire::{SignedEnvelope, decode};
use rusqlite::{OptionalExtension, params};

use crate::classify::OwnedEntryRow;
use crate::registry::{Failed, FeatureRegistry, guarded};
use crate::schema::MAX_WINDOW_PAGE_SIZE;

/// Far above the longest message, and few enough to write while typing.
const MAX_DRAFT_BYTES: usize = 4 << 20;

/// Optional R9 per-read cryptographic & content verification context (`core-tables.md:4`, `S1`).
pub struct WindowVerifyCtx<'a> {
    pub network_id: NetworkId,
    pub keys: Option<&'a SenderKeyState>,
    /// A rebuild did not help: show each failing item as damaged instead of
    /// refusing the page. An item without its key is left out until it is back.
    pub show_damaged: bool,
}

/// ONE shared generic bounded window query for ANY `FeatureDef` (`S1`/`C6`/`C11`).
/// With `item` it reads only that item, else a page before `before`.
///
/// Caps pages strictly at `MAX_WINDOW_PAGE_SIZE = 50`, returns interleaved `WindowRow::Item`
/// and independent `WindowRow::NotShown` rows ordered ascending (`oldest -> newest`), populates
/// `client_id` from `sent`, and runs the R9 check (signature, decryption, and the same fold that
/// wrote the view) whenever `verify_ctx` is `Some`.
#[allow(
    clippy::too_many_arguments,
    reason = "single bounded window query with optional R9"
)]
pub(crate) fn query_window_conn<F: FeatureDef>(
    conn: &Connection,
    registry: &FeatureRegistry,
    chat: AudienceId,
    status: ChatStatus,
    item: Option<&[u8]>,
    before: Option<&WindowCursor>,
    limit: usize,
    local_author: Option<AuthorId>,
    verify_ctx: Option<WindowVerifyCtx<'_>>,
) -> std::result::Result<WindowPage, WindowReadError> {
    let map_db = |e: rusqlite::Error| WindowReadError::Store(e.to_string());
    if !matches!(status, ChatStatus::Ready { .. }) {
        return Ok(WindowPage {
            status,
            rows: Vec::new(),
            has_more: false,
            older_cursor: None,
            arrival: 0,
        });
    }

    let eff_limit = limit.clamp(1, MAX_WINDOW_PAGE_SIZE);
    let fetch_limit = (eff_limit + 1) as i64;
    let aud_b = chat.as_bytes().as_slice();
    let feat_tag = i64::from(F::LABEL.to_tag());

    type Row = (WindowCursor, WindowRow);
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Row> {
        let is_dmg = r.get::<_, i64>(0)? != 0;
        let item_b: Vec<u8> = r.get(1)?;
        let place = r.get::<_, i64>(4)?;
        let view = ItemRowView {
            status: ItemStatus::from_i64(r.get(2)?).unwrap_or(ItemStatus::Damaged),
            stamp: r.get(3)?,
            time: r.get(5)?,
            after: r.get(6)?,
            unread: r.get(7)?,
            count: r.get(14)?,
            changed: r.get(8)?,
            data: r.get(9)?,
            text: r.get(10)?,
        };
        if is_dmg {
            let dmg_nr = <[u8; 8]>::try_from(item_b.as_slice())
                .map(i64::from_be_bytes)
                .unwrap_or(view.changed);
            let why = match view.status {
                ItemStatus::Failed => NotShown::Failed,
                ItemStatus::Shown | ItemStatus::Deleted | ItemStatus::Damaged => NotShown::Damaged,
            };
            let reason = decode::<DamageItemData>(&view.data)
                .map(|d| d.reason)
                .unwrap_or_else(|_| "damaged entry".to_owned());
            Ok((
                WindowCursor {
                    place,
                    damage_nr: Some(dmg_nr),
                    item_key: Vec::new(),
                },
                WindowRow::NotShown {
                    nr: dmg_nr,
                    entry: None,
                    item_key: Vec::new(),
                    place,
                    why,
                    reason,
                },
            ))
        } else {
            Ok((
                WindowCursor {
                    place,
                    damage_nr: None,
                    item_key: item_b.clone(),
                },
                WindowRow::Item {
                    item_key: item_b,
                    place,
                    view,
                    entry: r
                        .get::<_, Option<_>>(11)?
                        .map(DeviceId::from_bytes)
                        .zip(r.get::<_, Option<_>>(12)?.map(EventId::from_bytes)),
                    author: r
                        .get::<_, Option<Vec<u8>>>(13)?
                        .and_then(|author| decode(&author).ok()),
                    client_id: None,
                    delivered: false,
                },
            ))
        }
    };

    // Row-value seek `(place, is_damage, item)` on `idx_items_window` avoids
    // scanning equal-place rows on deep cursor pages. No row reaches the first one.
    let (place, is_damage, key) = match before {
        None => (i64::MAX, 2, Vec::new()),
        Some(c) => match c.damage_nr {
            Some(nr) => (c.place, 1, nr.to_be_bytes().to_vec()),
            None => (c.place, 0, c.item_key.clone()),
        },
    };
    macro_rules! page {
        ($rows:literal) => {
            concat!(
                "SELECT i.is_damage, i.item, i.status, i.stamp, i.place, i.time, i.after, i.unread, i.changed, i.data, t.text, i.primary_device, i.primary_event, e.author, i.count
                 FROM items i LEFT JOIN item_texts t ON t.row = i.row
                 LEFT JOIN entries e ON e.chat = i.chat AND e.device = i.primary_device AND e.event = i.primary_event AND e.mark = 0
                 WHERE i.chat = ?1 AND i.feature = ?2 AND ",
                $rows,
                " ORDER BY i.place DESC, i.is_damage DESC, i.item DESC LIMIT ?7"
            )
        };
    }
    let mut raw: Vec<Row> = conn
        .prepare(match item {
            None => page!("(i.place, i.is_damage, i.item) < (?3, ?4, ?5)"),
            Some(_) => page!("i.is_damage = 0 AND i.item = ?6"),
        })
        .and_then(|mut stmt| {
            stmt.query_map(
                params![aud_b, feat_tag, place, is_damage, key, item, fetch_limit],
                map_row,
            )?
            .collect()
        })
        .map_err(map_db)?;

    let has_more = raw.len() > eff_limit;
    if has_more {
        raw.truncate(eff_limit);
    }
    raw.reverse();
    let older_cursor = raw.first().filter(|_| has_more).map(|r| r.0.clone());

    let mut sent_stmt = conn
        .prepare(
            "SELECT action_id FROM sent WHERE chat = ?1 AND device = ?2 AND event = ?3 LIMIT 1",
        )
        .map_err(map_db)?;
    let mut entry_stmt = conn
        .prepare("SELECT device,event FROM entries WHERE chat=?1 AND nr=?2")
        .map_err(map_db)?;
    let mut reader = crate::effective::Statements::new(conn);

    let mut out_rows = Vec::with_capacity(raw.len());
    let mut integrity_damage: Vec<StoreDamageRow> = Vec::new();

    for (_, mut row) in raw {
        match row {
            WindowRow::NotShown {
                nr, ref mut entry, ..
            } => {
                *entry = entry_stmt
                    .query_row(params![aud_b, nr], |r| {
                        let device = r.get(0).ok().map(DeviceId::from_bytes);
                        Ok(device.zip(r.get(1).ok().map(EventId::from_bytes)))
                    })
                    .optional()
                    .map_err(map_db)?
                    .flatten();
                out_rows.push(row);
            }
            WindowRow::Item {
                ref item_key,
                ref view,
                entry: primary_id,
                ref mut client_id,
                place,
                ..
            } => {
                if let Some((dev, ev)) = primary_id {
                    *client_id = sent_stmt
                        .query_row(
                            params![aud_b, dev.as_bytes().as_slice(), ev.as_bytes().as_slice()],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_db)?;
                }

                // An item that fails never shows its text (core-tables.md, T1).
                if let Some(ref ctx) = verify_ctx {
                    let failed = check_item(
                        &mut reader,
                        registry,
                        ctx,
                        chat,
                        F::LABEL,
                        item_key,
                        place,
                        view,
                        primary_id,
                        local_author,
                    )
                    .map_err(|e| WindowReadError::Store(e.to_string()))?;
                    match failed {
                        Ok(flag) => {
                            if let WindowRow::Item { delivered, .. } = &mut row {
                                *delivered = flag;
                            }
                        }
                        Err((entry, fault)) => {
                            let bytes = |(d, e): (DeviceId, EventId)| {
                                (d.as_bytes().to_vec(), e.as_bytes().to_vec())
                            };
                            let (device_raw, event_raw) = entry.map(bytes).unwrap_or_default();
                            integrity_damage.push(StoreDamageRow {
                                chat_raw: chat.as_bytes().to_vec(),
                                nr: view.changed,
                                device_raw,
                                event_raw,
                                reason: fault.reason().to_owned(),
                            });
                            if matches!(fault, Fault::NoKey) {
                                continue;
                            }
                            row = WindowRow::NotShown {
                                nr: view.changed,
                                entry: primary_id,
                                item_key: item_key.clone(),
                                place,
                                why: NotShown::Damaged,
                                reason: fault.reason().to_owned(),
                            };
                        }
                    }
                }
                if let WindowRow::Item {
                    view,
                    entry,
                    item_key,
                    ..
                } = &row
                    && view.status == ItemStatus::Failed
                {
                    row = WindowRow::NotShown {
                        nr: view.changed,
                        entry: *entry,
                        item_key: item_key.clone(),
                        place,
                        why: NotShown::Failed,
                        reason: crate::classify::payload_reason(NotShown::Failed).to_owned(),
                    };
                }
                out_rows.push(row);
            }
        }
    }

    if !integrity_damage.is_empty() && !verify_ctx.is_some_and(|ctx| ctx.show_damaged) {
        return Err(WindowReadError::StoreIntegrity(integrity_damage));
    }

    Ok(WindowPage {
        status,
        rows: out_rows,
        has_more,
        older_cursor,
        arrival: crate::meta::ENTRY
            .read(conn)
            .map_err(|e| WindowReadError::Store(e.to_string()))?,
    })
}

type Failure = (Option<(DeviceId, EventId)>, Fault);

#[derive(Clone, Copy)]
enum Fault {
    /// The key can still come back, so the item only waits.
    NoKey,
    Differs(&'static str),
}

impl Fault {
    const fn reason(self) -> &'static str {
        match self {
            Self::NoKey => "missing sender key",
            Self::Differs(reason) => reason,
        }
    }
}

/// Compare an item with its signed entries: every entry that shaped it must be
/// the signed one, and their fold must give exactly the saved view. Returns
/// whether the primary was delivered, or the entry to look at and the reason.
#[allow(clippy::too_many_arguments, reason = "one read's context")]
fn check_item(
    reader: &mut crate::effective::Statements<'_>,
    registry: &FeatureRegistry,
    ctx: &WindowVerifyCtx<'_>,
    chat: AudienceId,
    label: FeatureLabel,
    item_key: &[u8],
    place: i64,
    view: &ItemRowView,
    primary: Option<(DeviceId, EventId)>,
    local_author: Option<AuthorId>,
) -> Result<std::result::Result<bool, Failure>> {
    let differs = Ok(Err((
        primary,
        Fault::Differs("view differs from its entries"),
    )));
    let history = match reader.load(registry, chat, label, item_key, None) {
        Ok(history) => history,
        // The ranks belong to the view too. Only a failing file is an error.
        Err(e) => match e.downcast_ref() {
            Some(rusqlite::Error::SqliteFailure(..)) => return Err(e),
            _ => return differs,
        },
    };
    let mut delivered = false;
    for row in history.rows.iter().filter(|row| !row.mark) {
        let id = (row.device, row.event_id);
        match check_entry(reader, ctx, chat, row)? {
            Ok(flag) if Some(id) == primary => delivered = flag,
            Ok(_) => {}
            Err(reason) => return Ok(Err((Some(id), reason))),
        }
    }
    let folded = match history.project(registry, label, item_key, local_author) {
        Ok(folded) => folded,
        Err(Failed) => reader.failed_item(registry, chat, label, item_key)?,
    };
    match folded {
        Some(p)
            if p.view == *view
                && p.view.stamp == place
                && Some((p.primary.device, p.primary.event)) == primary =>
        {
            Ok(Ok(delivered))
        }
        _ => differs,
    }
}

fn check_entry(
    reader: &mut crate::effective::Statements<'_>,
    ctx: &WindowVerifyCtx<'_>,
    chat: AudienceId,
    row: &OwnedEntryRow,
) -> Result<std::result::Result<bool, Fault>> {
    let (dev, ev) = (row.device, row.event_id);
    let stored = reader
        .prepare(
            "SELECT envelope_cbor,entry_hash,delivered FROM accepted_entries
             WHERE audience_id=?1 AND author_device=?2 AND event_id=?3",
        )?
        .query_row(
            params![chat.as_bytes(), dev.as_bytes(), ev.as_bytes()],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get(2)?)),
        )
        .optional()?;
    let signed = stored.and_then(|(cbor, hash, delivered)| {
        let env = decode::<SignedEnvelope>(&cbor).ok()?;
        if hash != lalia_proto::seal::entry_envelope_hash(&env).as_bytes() {
            return None;
        }
        read_stored_envelope(&env, ctx.network_id, chat, dev, ev)
            .ok()
            .map(|body| (body, delivered))
    });
    let Some((body, delivered)) = signed else {
        return Ok(Err(Fault::Differs("missing or invalid signed envelope")));
    };
    let Some(keys) = ctx.keys.filter(|k| k.has_key(chat, dev, body.key_id)) else {
        return Ok(Err(Fault::NoKey));
    };
    let opened = keys.decrypt_payload(
        ctx.network_id,
        chat,
        dev,
        body.key_id,
        body.event_id,
        body.nonce,
        &body.ciphertext,
    );
    if opened.is_ok_and(|plain| plain == row.payload) {
        Ok(Ok(delivered))
    } else {
        Ok(Err(Fault::Differs("envelope content mismatch")))
    }
}

impl crate::CoreStore {
    /// Load an item's `changed` (`MAX(nr)` across ALL valid live entries + valid departure marks, `T3`/`T4`).
    pub fn item_changed_nr(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        item: &[u8],
    ) -> Result<Option<i64>> {
        let history = crate::effective::Statements::new(&self.conn).load(
            &self.registry,
            chat,
            feature,
            item,
            None,
        )?;
        if let Some(changed) = history.changed {
            return Ok((changed > 0).then_some(changed));
        }
        let mut max_nr: Option<i64> = None;
        for r in &history.rows {
            if r.mark {
                max_nr = Some(max_nr.map_or(r.nr, |m| m.max(r.nr)));
            } else if matches!(
                self.registry.aim_entry(feature, r.device, r.event_id, &r.payload).0,
                AimOutcome::Item(ref k) if k.as_slice() == item
            ) {
                max_nr = Some(max_nr.map_or(r.nr, |m| m.max(r.nr)));
            }
        }
        Ok(max_nr)
    }

    /// Reconstruct `base N` (or `history at N`) for `(chat, feature, item)` and check `expected_fp`
    /// (`core-tables.md` T2 step 5: fingerprint checked EVERY time, even when `N == changed`).
    pub fn reconstruct_item_at_base(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        item: &[u8],
        base_nr: i64,
        expected_fp: Option<&[u8; 32]>,
    ) -> Result<Option<ItemRowView>> {
        if !self.can_reconstruct_base(chat, feature, item, base_nr)? {
            return Ok(None);
        }
        let history = crate::effective::Statements::new(&self.conn).load(
            &self.registry,
            chat,
            feature,
            item,
            Some(base_nr),
        )?;
        let Ok(Some(projection)) =
            history.project(&self.registry, feature, item, self.local_author())
        else {
            return Ok(None);
        };
        let view = projection.view;
        if let Some(exp_fp) = expected_fp
            && self.registry.view_fingerprint(feature, &view) != *exp_fp
        {
            return Ok(None);
        }
        Ok(Some(view))
    }

    /// The drafts of one feature in one chat, in the app's order, each with
    /// the command that would send it. They replace the ones before. A
    /// command and its draft end in the same transaction, so a list made
    /// before that cannot bring the draft back. Another text with the ID of
    /// a saved command is still a draft: sending it asks the person.
    pub fn save_drafts<F: FeatureDef>(
        &mut self,
        chat: AudienceId,
        drafts: &[(DraftRecord, CommandRequest<F::Command>)],
    ) -> Result<()> {
        let bytes: usize = drafts
            .iter()
            .map(|(d, _)| d.text.len() + d.item.len() + d.action_id.len() + d.base_fp.len())
            .sum();
        ensure!(bytes <= MAX_DRAFT_BYTES, "too much unsent text in one chat");
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM drafts WHERE feature=?1 AND chat=?2",
            params![F::LABEL.to_tag(), chat.as_bytes()],
        )?;
        {
            let mut sent = tx.prepare(
                "SELECT 1 FROM sent
                 WHERE chat=?1 AND operation=?2 AND action_id=?3 AND fingerprint=?4",
            )?;
            let mut insert = tx.prepare(
                "INSERT INTO drafts(feature, chat, item, action_id, text, base_nr, base_fp)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (d, request) in drafts {
                let rules = || {
                    let fp = lalia_contract::request_fingerprint::<F>(request);
                    (F::command_op(&request.command), fp)
                };
                // A draft that the feature cannot read is still the person's text.
                if let Ok((operation, Ok(fp))) = guarded(F::LABEL, &d.item, rules)
                    && sent.exists(params![
                        chat.as_bytes(),
                        operation,
                        d.action_id,
                        fp.as_slice()
                    ])?
                {
                    continue;
                }
                insert.execute(params![
                    F::LABEL.to_tag(),
                    chat.as_bytes(),
                    d.item,
                    d.action_id,
                    d.text,
                    d.base_nr,
                    d.base_fp,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_drafts(&self, feature: FeatureLabel) -> Result<Vec<DraftRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT chat, item, action_id, text, base_nr, base_fp FROM drafts
             WHERE feature=?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([feature.to_tag()], |r| {
            Ok(DraftRecord {
                feature,
                chat: AudienceId::from_bytes(r.get(0)?),
                item: r.get(1)?,
                action_id: r.get(2)?,
                text: r.get(3)?,
                base_nr: r.get(4)?,
                base_fp: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The app's own choices on this device, such as its font. Only the app
    /// knows what is in them. If it cannot read the ones before, they stay in
    /// a row of their own with `keep_old`.
    pub fn save_app_settings(&mut self, settings: &[u8], keep_old: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        if keep_old {
            tx.execute(
                "INSERT INTO meta(k, v)
                 SELECT 'app_settings_unread_' ||
                        (SELECT COUNT(*) FROM meta WHERE k GLOB 'app_settings_unread_*'), v
                 FROM meta WHERE k='app_settings'",
                [],
            )?;
        }
        crate::meta::save(&tx, "app_settings", settings)?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_app_settings(&self) -> Result<Option<Vec<u8>>> {
        crate::meta::read(&self.conn, "app_settings")
    }
}
