//! ONE bounded feature window reader (with R9 verification inside), `base N` reconstruction, and durable drafts (`structure-gate.md` §2, `S1`).

use crate::db::Connection;
use anyhow::{Result, ensure};
use lalia_contract::{
    AimOutcome, ChatStatus, CommandRequest, DamageItemData, DraftRecord, FeatureDef, ItemRowView,
    ItemStatus, NotShown, StoreDamageRow, WindowCursor, WindowPage, WindowPart, WindowReadError,
    WindowRow, default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId, EventId, MemberId, NetworkId};
use lalia_proto::live::Way;
use lalia_proto::sync_gate::{FeatureLabel, read_stored_envelope};
use lalia_proto::wire::{SignedEnvelope, decode};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeMap;

use crate::classify::OwnedEntryRow;
use crate::names;
use crate::ordinary::{self, Spot};
use crate::registry::{Failed, FeatureRegistry, guarded};
use crate::schema::MAX_WINDOW_PAGE_SIZE;

/// Far above the longest message, and few enough to write while typing.
const MAX_DRAFT_BYTES: usize = 4 << 20;

/// What a person chose for voice on this device. It is never sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceChoices {
    /// How loud each person is, in percent.
    pub volumes: BTreeMap<MemberId, u8>,
    /// From where they come, in degrees.
    pub places: BTreeMap<MemberId, i8>,
    pub way: Way,
    /// How the next join starts.
    pub muted: bool,
}

const VOICE_VOLUMES: &str = "voice_volumes";
const VOICE_PLACES: &str = "voice_places";
const VOICE_WAY: &str = "voice_way";

/// Optional R9 per-read cryptographic & content verification context (`core-tables.md:4`, `S1`).
pub struct WindowVerifyCtx {
    pub network_id: NetworkId,
    /// A rebuild did not help: show each failing item as damaged instead of
    /// refusing the page.
    pub show_damaged: bool,
}

/// ONE shared generic bounded window query for ANY `FeatureDef` (`S1`/`C6`/`C11`).
/// With `item` it reads only that item, else the page that `part` names.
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
    part: WindowPart<'_>,
    limit: usize,
    local_author: Option<AuthorId>,
    sync: &crate::sync::State,
    verify_ctx: Option<WindowVerifyCtx>,
) -> std::result::Result<WindowPage, WindowReadError> {
    let map_db = |e: rusqlite::Error| WindowReadError::Store(e.to_string());
    // A page at a place may be older than all that is prepared.
    let ready = matches!(status, ChatStatus::Ready { .. });
    if matches!(status, ChatStatus::Denied)
        || (!ready
            && (!matches!(part, WindowPart::Newest)
                || crate::sync::erasing(conn, chat)
                    .map_err(|e| WindowReadError::Store(e.to_string()))?))
    {
        return Ok(WindowPage {
            has_more: !matches!(status, ChatStatus::Denied),
            status,
            rows: Vec::new(),
            places: Vec::new(),
            older_cursor: None,
            newer_cursor: None,
            arrival: 0,
        });
    }

    let eff_limit = limit.clamp(1, MAX_WINDOW_PAGE_SIZE);
    let aud_b = chat.as_bytes().as_slice();

    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(WindowRow, bool)> {
        let is_dmg = r.get::<_, i64>(0)? != 0;
        let item_b = [names::id(conn, r.get(1)?)?, r.get(15)?].concat();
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
                ItemStatus::Newer => NotShown::Newer,
                ItemStatus::Shown | ItemStatus::Deleted | ItemStatus::Damaged => NotShown::Damaged,
            };
            let reason = decode::<DamageItemData>(&view.data)
                .map(|d| d.reason)
                .unwrap_or_else(|_| "damaged entry".to_owned());
            Ok((
                WindowRow::NotShown {
                    nr: dmg_nr,
                    entry: None,
                    item_key: Vec::new(),
                    place,
                    why,
                    reason,
                },
                r.get(16)?,
            ))
        } else {
            Ok((
                WindowRow::Item {
                    item_key: item_b,
                    place,
                    view,
                    entry: r
                        .get::<_, Option<_>>(11)?
                        .map(|n| names::device(conn, n))
                        .transpose()?
                        .zip(r.get::<_, Option<_>>(12)?.map(EventId::from_bytes)),
                    author: decode(&names::id(conn, r.get(13)?)?).ok(),
                    client_id: None,
                    delivered: false,
                    can_erase: false,
                    recipients: None,
                    mentioned: None,
                },
                r.get(16)?,
            ))
        }
    };

    let store = |e: anyhow::Error| WindowReadError::Store(e.to_string());
    let (spots, next) = match item {
        Some(item) => (
            ordinary::find(conn, chat, F::LABEL, item).map_err(store)?,
            None,
        ),
        None => {
            let mut page =
                ordinary::page(conn, chat, F::LABEL, part, eff_limit + 1).map_err(store)?;
            // One more than wanted says that there are others.
            let next = page.drain(eff_limit.min(page.len())..).next();
            (page, next.map(|(at, _)| at))
        }
    };
    let mut saved_row = conn
        .prepare(
            "SELECT i.is_damage, k.head, i.status, i.stamp, i.place, i.time, i.after, i.unread, i.changed, i.data, t.text, i.primary_device, i.primary_event, ifnull(e.author,0), i.count, k.rest,
               i.generation = (SELECT generation FROM chats WHERE chat = (SELECT id FROM names WHERE short=i.chat))
             FROM items i CROSS JOIN item_keys k ON k.key_no=i.item LEFT JOIN item_texts t ON t.row = i.row
             LEFT JOIN entries e INDEXED BY idx_entries_event ON e.chat = i.chat AND e.device = i.primary_device
               AND substr(e.event,4,5) = substr(i.primary_event,4,5) AND e.event = i.primary_event AND e.mark = 0
             WHERE i.row=?1",
        )
        .map_err(map_db)?;
    // The entry of a message without a row, by its number.
    let mut entries = BTreeMap::new();
    let mut raw: Vec<(WindowCursor, WindowRow, bool)> = Vec::with_capacity(spots.len());
    for (at, spot) in spots {
        match spot {
            Spot::Row(row) => {
                let (row, current) = saved_row.query_row([row], map_row).map_err(map_db)?;
                raw.push((at, row, current));
            }
            Spot::Ordinary(nr) => {
                let Some(entry) = ordinary::by_number(conn, chat, nr).map_err(store)? else {
                    // The next walk writes this notice.
                    let place = at.place;
                    raw.push((
                        at,
                        WindowRow::NotShown {
                            nr,
                            entry: None,
                            item_key: Vec::new(),
                            place,
                            why: NotShown::Damaged,
                            reason: ordinary::BAD_HEADER.to_owned(),
                        },
                        false,
                    ));
                    continue;
                };
                let item_key = default_item_key(entry.device, entry.event_id);
                let made = ordinary::view(registry, F::LABEL, &entry, local_author);
                let now =
                    (made.as_ref()).is_some_and(|p| ordinary::needs_no_row(&entry, &item_key, p));
                let place = entry.stamp_ms;
                let (view, mentioned) =
                    made.map_or_else(|| (unread_view(&entry), None), |p| (p.view, p.mentioned));
                raw.push((
                    at,
                    WindowRow::Item {
                        item_key,
                        place,
                        view,
                        author: entry.author,
                        entry: Some((entry.device, entry.event_id)),
                        client_id: None,
                        delivered: false,
                        can_erase: false,
                        recipients: None,
                        mentioned,
                    },
                    now,
                ));
                entries.insert(nr, (entry, now));
            }
        }
    }

    let has_more = !ready || next.is_some();
    if !ready {
        // A row of the older view ends what can be shown. Lines for entries
        // that cannot be shown are left out until the walk has judged them.
        raw.retain(|(_, row, current)| *current || !matches!(row, WindowRow::NotShown { .. }));
        let prepared = raw.iter().take_while(|r| r.2).count();
        raw.truncate(prepared);
    }
    let (older_cursor, newer_cursor) = if matches!(part, WindowPart::From(_)) {
        (None, next)
    } else {
        raw.reverse();
        let older = next.filter(|_| ready).and(raw.first());
        (older.map(|r| r.0.clone()), None)
    };

    let mut sent_stmt = conn
        .prepare(
            "SELECT action_id FROM sent WHERE chat = ?1 AND device = ?2 AND event = ?3 LIMIT 1",
        )
        .map_err(map_db)?;
    let mut entry_stmt = conn
        .prepare("SELECT (SELECT id FROM names WHERE short=device),event FROM entries WHERE chat=(SELECT short FROM names WHERE id=?1) AND nr=?2")
        .map_err(map_db)?;
    let mut reader = crate::effective::Statements::new(conn);

    let mut out_rows = Vec::with_capacity(raw.len());
    let mut places = Vec::with_capacity(raw.len());
    let mut integrity_damage: Vec<StoreDamageRow> = Vec::new();

    for (at, mut row, _) in raw {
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
                places.push(at);
            }
            WindowRow::Item {
                ref item_key,
                ref view,
                entry: primary_id,
                ref mut client_id,
                ref mut recipients,
                ref mut mentioned,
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
                let ordinary = entries.get(&view.changed);
                let checked = match (ordinary, &verify_ctx) {
                    (Some((entry, now)), ctx) => {
                        Some(check_ordinary(&mut reader, ctx.as_ref(), chat, entry, *now))
                    }
                    (None, Some(ctx)) => Some(check_item(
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
                        recipients,
                        mentioned,
                    )),
                    (None, None) => None,
                };
                if let Some(failed) = checked {
                    let failed = failed.map_err(store)?;
                    match failed {
                        Ok(primary) => {
                            if let WindowRow::Item {
                                delivered,
                                can_erase,
                                author,
                                entry: Some((device, _)),
                                view,
                                ..
                            } = &mut row
                            {
                                *delivered = primary.delivered;
                                // The verified Chat fold only takes a Post as its primary.
                                *can_erase = ready
                                    && F::LABEL == FeatureLabel::Chat
                                    && view.status == ItemStatus::Shown
                                    && *author == local_author
                                    && local_author.is_some_and(|me| {
                                        sync.can_erase_post(
                                            chat,
                                            me,
                                            *device,
                                            primary.unprotected_chat,
                                        )
                                    });
                            }
                        }
                        // The walk has given it other entries, or will report
                        // the damage. The page begins behind it until then.
                        Err(_) if !ready => {
                            out_rows.clear();
                            places.clear();
                            continue;
                        }
                        Err((entry, reason)) => {
                            let bytes = |(d, e): (DeviceId, EventId)| {
                                (d.as_bytes().to_vec(), e.as_bytes().to_vec())
                            };
                            let (device_raw, event_raw) = entry.map(bytes).unwrap_or_default();
                            integrity_damage.push(StoreDamageRow {
                                chat_raw: chat.as_bytes().to_vec(),
                                nr: view.changed,
                                device_raw,
                                event_raw,
                                reason: reason.to_owned(),
                            });
                            row = WindowRow::NotShown {
                                nr: view.changed,
                                entry: primary_id,
                                item_key: item_key.clone(),
                                place,
                                why: NotShown::Damaged,
                                reason: reason.to_owned(),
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
                places.push(at);
            }
        }
    }

    if !integrity_damage.is_empty() && !verify_ctx.is_some_and(|ctx| ctx.show_damaged) {
        return Err(WindowReadError::StoreIntegrity(integrity_damage));
    }

    Ok(WindowPage {
        status,
        rows: out_rows,
        places,
        has_more,
        older_cursor,
        newer_cursor,
        // Only a whole view can say what was there to be read.
        arrival: if ready {
            crate::meta::ENTRY
                .read(conn)
                .map_err(|e| WindowReadError::Store(e.to_string()))?
        } else {
            0
        },
    })
}

const DIFFERS: &str = "view differs from its entries";
const UNREADABLE: &str = "missing or invalid signed envelope";

/// The entry to look at, and why.
type Failure = (Option<(DeviceId, EventId)>, &'static str);

#[derive(Default)]
struct Checked {
    delivered: bool,
    unprotected_chat: bool,
}

/// Compare an item with its signed entries: every entry that shaped it must be
/// the signed one, and their fold must give exactly the saved view. Returns
/// whether the primary was delivered, or the entry to look at and the reason.
#[allow(clippy::too_many_arguments, reason = "one read's context")]
fn check_item(
    reader: &mut crate::effective::Statements<'_>,
    registry: &FeatureRegistry,
    ctx: &WindowVerifyCtx,
    chat: AudienceId,
    label: FeatureLabel,
    item_key: &[u8],
    place: i64,
    view: &ItemRowView,
    primary: Option<(DeviceId, EventId)>,
    local_author: Option<AuthorId>,
    recipients: &mut Option<(i64, bool)>,
    mentioned: &mut Option<Vec<MemberId>>,
) -> Result<std::result::Result<Checked, Failure>> {
    let differs = Ok(Err((primary, DIFFERS)));
    let history = match reader.load(registry, chat, label, item_key, None) {
        Ok(history) => history,
        // The ranks belong to the view too. Only a failing file is an error.
        Err(e) => match e.downcast_ref() {
            Some(rusqlite::Error::SqliteFailure(..)) => return Err(e),
            _ if crate::Unreadable::is_in(&e) => return Err(e),
            _ => return differs,
        },
    };
    let mut checked = Checked::default();
    for row in history.rows.iter().filter(|row| !row.mark) {
        let id = (row.device, row.event_id);
        match check_entry(reader, ctx, chat, row)? {
            Ok(info) if Some(id) == primary => checked = info,
            Ok(_) => {}
            Err(reason) => return Ok(Err((Some(id), reason))),
        }
    }
    let folded = match history.project(registry, label, item_key, local_author) {
        Ok(folded) => folded,
        Err(Failed) => reader.failed_item(registry, chat, label, item_key, false)?,
    };
    match folded {
        Some(p)
            if p.view == *view
                && p.view.stamp == place
                && Some((p.primary.device, p.primary.event)) == primary =>
        {
            *recipients = p.recipients.map(|r| (r.version, r.named));
            *mentioned = p.mentioned;
            Ok(Ok(checked))
        }
        _ => differs,
    }
}

/// A message without a row was just made from its entry, so there is no saved
/// view to compare. `now` says whether today's code can do without a row too.
fn check_ordinary(
    reader: &mut crate::effective::Statements<'_>,
    ctx: Option<&WindowVerifyCtx>,
    chat: AudienceId,
    entry: &OwnedEntryRow,
    now: bool,
) -> Result<std::result::Result<Checked, Failure>> {
    let id = Some((entry.device, entry.event_id));
    let read = match ctx {
        Some(ctx) => check_entry(reader, ctx, chat, entry)?,
        None if entry.payload.is_none() => Err(UNREADABLE),
        None => Ok(Checked::default()),
    };
    Ok(match read {
        Ok(_) if !now => Err((id, DIFFERS)),
        read => read.map_err(|reason| (id, reason)),
    })
}

/// Stands in for a message that cannot be read. No page shows it.
fn unread_view(entry: &OwnedEntryRow) -> ItemRowView {
    let (unread, count) = ordinary::unread(entry.nr, entry.count, entry.stamp_ms);
    ItemRowView {
        status: ItemStatus::Failed,
        stamp: entry.stamp_ms,
        time: entry.stamp_ms,
        after: None,
        unread,
        count,
        changed: entry.nr,
        data: Vec::new(),
        text: None,
    }
}

fn check_entry(
    reader: &mut crate::effective::Statements<'_>,
    ctx: &WindowVerifyCtx,
    chat: AudienceId,
    row: &OwnedEntryRow,
) -> Result<std::result::Result<Checked, &'static str>> {
    let (dev, ev) = (row.device, row.event_id);
    if let (Some(_), Some(record), Some(_)) = (row.number, row.record, &row.payload) {
        // The page was compared with its id before anything of it was read.
        let delivered = reader
            .prepare("SELECT delivered FROM sync_records WHERE record_no=?1")?
            .query_row([record], |r| r.get(0))?;
        return Ok(Ok(Checked {
            delivered,
            unprotected_chat: false,
        }));
    }
    let saved = row.record.map(|n| reader.record(n)).transpose()?.flatten();
    // What the item was folded from is what this original was made from.
    let signed = saved.and_then(|record| {
        let env = SignedEnvelope::from_bytes(&record.raw).ok()?;
        if row.payload.is_none() || record.id != lalia_proto::seal::entry_envelope_hash(&env) {
            return None;
        }
        read_stored_envelope(&env, ctx.network_id, chat, dev, ev)
            .ok()
            .map(|body| Checked {
                delivered: record.delivered,
                unprotected_chat: body.feature == Some(FeatureLabel::Chat) && !body.erase.present(),
            })
    });
    let Some(checked) = signed else {
        return Ok(Err(UNREADABLE));
    };
    Ok(Ok(checked))
}

impl crate::CoreStore {
    /// Load an item's `changed` (`MAX(nr)` across ALL valid live entries + valid departure marks, `T3`/`T4`).
    pub fn item_changed_nr(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        item: &[u8],
    ) -> Result<Option<i64>> {
        if crate::sync::erasing(&self.conn, chat)? {
            return Ok(None);
        }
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
            // Nobody can say that an unreadable entry has moved.
            let here = r.mark
                || r.payload.as_ref().is_none_or(|payload| {
                    matches!(
                        self.registry.aim_entry(feature, r.device, r.event_id, payload).0,
                        AimOutcome::Item(ref k) if k.as_slice() == item
                    )
                });
            if here {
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

    pub fn save_voice_choices(&mut self, choices: &VoiceChoices) -> Result<()> {
        let way: u8 = match choices.way {
            Way::Speak => 0,
            Way::Hold => 1,
            Way::Open => 2,
        };
        let tx = self.conn.transaction()?;
        crate::meta::save(&tx, VOICE_VOLUMES, &minicbor::to_vec(&choices.volumes)?)?;
        crate::meta::save(&tx, VOICE_PLACES, &minicbor::to_vec(&choices.places)?)?;
        crate::meta::save(&tx, VOICE_WAY, &minicbor::to_vec((way, choices.muted))?)?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_voice_choices(&self) -> Result<VoiceChoices> {
        let (way, muted) = self.voice_choice::<(u8, bool)>(VOICE_WAY)?;
        Ok(VoiceChoices {
            volumes: self.voice_choice(VOICE_VOLUMES)?,
            places: self.voice_choice(VOICE_PLACES)?,
            way: match way {
                1 => Way::Hold,
                2 => Way::Open,
                _ => Way::Speak,
            },
            muted,
        })
    }

    fn voice_choice<T>(&self, name: &str) -> Result<T>
    where
        T: Default + for<'b> minicbor::Decode<'b, ()>,
    {
        let saved = crate::meta::read::<Vec<u8>>(&self.conn, name)?;
        Ok(saved.map_or_else(|| Ok(T::default()), |raw| minicbor::decode(&raw))?)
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
