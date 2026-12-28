//! Messages added after a walk began. Arrival numbers order the work,
//! never the results. A change to an older row invalidates this range too.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use lalia_contract::{FeatureDef, WindowCursor};
use lalia_proto::ids::{AudienceId, DeviceId};
use rusqlite::params;

use super::{Connection, Hits, Missing, Query, Source, Spot, names, ordinary};

#[derive(Clone, Copy, Debug)]
pub(super) struct Arrivals {
    pub chat: AudienceId,
    pub after: i64,
    pub through: i64,
}

#[derive(Default)]
pub(super) struct Page {
    pub checked: u64,
    pub hits: Hits,
    pub unreadable: u64,
}

impl Arrivals {
    /// Each row spends one place in the turn, even a quiet import, a
    /// different feature or a row we cannot show. Advance only on success.
    pub fn read<F: FeatureDef>(
        &mut self,
        of: &Source,
        db: &Connection,
        query: &Query,
        missing: &mut Missing,
        seen: Option<&BTreeMap<DeviceId, i64>>,
        limit: usize,
    ) -> Result<Page> {
        ensure!(limit > 0, "empty arrival turn");
        let chat = self.chat;
        let mut stmt = db.prepare(
            "SELECT nr,stamp,feature,device,ifnull(count,stamp),item IS NULL AND mark=0,event
             FROM entries WHERE chat=?1 AND nr>?2 AND nr<=?3 ORDER BY nr LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![
            names::find(db, chat.as_bytes())?,
            self.after,
            self.through,
            i64::try_from(limit)?
        ])?;
        let mut page = Page::default();
        let mut last = self.after;
        while let Some(row) = rows.next()? {
            page.checked += 1;
            last = row.get(0)?;
            if !row.get::<_, bool>(5)? || row.get::<_, u32>(2)? != F::LABEL.to_tag() {
                continue;
            }
            // Even a quiet import or already-read message can be a parent.
            if missing.watching()
                && let Query::Data(filter) = query
            {
                let device = names::device(db, row.get(3)?)?;
                let key = [device.as_bytes().as_slice(), row.get_ref(6)?.as_blob()?].concat();
                missing.arrived(&key, || {
                    let entry = ordinary::by_number(db, chat, last)?;
                    let parent = entry
                        .and_then(|e| ordinary::view(&of.registry, F::LABEL, &e, of.local_author));
                    Ok(parent.is_some_and(|p| filter.possible_parent(&p.view.data)))
                })?;
            }
            if let Some(seen) = seen {
                let writer = names::device(db, row.get(3)?)?;
                if row.get::<_, i64>(4)? <= seen.get(&writer).copied().unwrap_or(0) {
                    continue;
                }
            }
            match of.has::<F>(db, chat, Spot::Ordinary(last), query, missing)? {
                Ok(Some(item)) => {
                    let at = WindowCursor {
                        place: row.get(1)?,
                        damage: false,
                        tie: names::tie(&item),
                    };
                    page.hits.insert((at.place, chat, at), item);
                }
                Ok(None) => {}
                Err(_) => page.unreadable += 1,
            }
        }
        self.after = if page.checked < u64::try_from(limit)? {
            self.through
        } else {
            last
        };
        Ok(page)
    }
}
