//! Visit the two lists of `BY_COUNT` one at a time, above the read marks.
//! A count alone cannot resume a page: a writer can have many equal ones.
use std::collections::BTreeMap;

use anyhow::Result;
use lalia_proto::ids::DeviceId;
use lalia_proto::sync_gate::FeatureLabel;
use rusqlite::params;

use super::{Connection, Short, Spot, names, next_writer};

#[derive(Clone, Copy, Default)]
enum List {
    #[default]
    Items,
    Entries,
}

/// A position within one unchanged chat and set of marks.
#[derive(Clone, Copy, Default)]
pub(crate) struct Unread {
    writer: Option<Short>,
    list: List,
    last: Option<(i64, i64)>,
}

impl Unread {
    /// One list of one writer, so even writers with no unread messages take
    /// bounded turns. Only `None` means there are no more writers.
    pub(crate) fn page(
        &mut self,
        db: &Connection,
        chat: Short,
        feature: FeatureLabel,
        seen: &BTreeMap<DeviceId, i64>,
        limit: usize,
    ) -> Result<Option<Vec<Spot>>> {
        anyhow::ensure!(limit > 0, "empty unread turn");
        let writer = match self.writer {
            Some(writer) if self.last.is_some() || matches!(self.list, List::Entries) => writer,
            after => {
                let Some(next) = next_writer(db, chat, after)? else {
                    return Ok(None);
                };
                next
            }
        };
        let mark = seen.get(&names::device(db, writer)?).copied().unwrap_or(0);
        // The lower bound nr>=1 belongs to the partial index. Go backwards
        // so the cursor has the upper bound to itself (mentions.md).
        let (rest, lower, spot): (_, _, fn(i64) -> Spot) = match self.list {
            List::Items => (
                "SELECT count,row,feature FROM items INDEXED BY idx_items_count
                 WHERE chat=?1 AND primary_device=?2 AND unread>0 AND count=?3 AND row<?4
                 ORDER BY row DESC LIMIT ?5",
                "SELECT count,row,feature FROM items INDEXED BY idx_items_count
                 WHERE chat=?1 AND primary_device=?2 AND unread>0 AND count>?3 AND count<=?4
                 ORDER BY count DESC,row DESC LIMIT ?5",
                Spot::Row,
            ),
            List::Entries => (
                "SELECT ifnull(count,stamp),nr,feature FROM entries INDEXED BY idx_entries_unread
                 WHERE chat=?1 AND device=?2 AND item IS NULL AND nr>=1 AND ifnull(count,1)<>0
                   AND ifnull(count,stamp)=?3 AND nr<?4 ORDER BY nr DESC LIMIT ?5",
                "SELECT ifnull(count,stamp),nr,feature FROM entries INDEXED BY idx_entries_unread
                 WHERE chat=?1 AND device=?2 AND item IS NULL AND nr>=1 AND ifnull(count,1)<>0
                   AND ifnull(count,stamp)>?3 AND ifnull(count,stamp)<=?4
                 ORDER BY ifnull(count,stamp) DESC,nr DESC LIMIT ?5",
                Spot::Ordinary,
            ),
        };
        let mut page = Vec::new();
        let mut last = None;
        let mut remaining = i64::try_from(limit)?;
        let mut take = |sql, a: i64, b: i64| -> Result<()> {
            if remaining > 0 {
                let mut stmt = db.prepare(sql)?;
                let mut rows = stmt.query(params![chat, writer, a, b, remaining])?;
                while let Some(row) = rows.next()? {
                    let key = row.get(1)?;
                    last = Some((row.get(0)?, key));
                    // Other features spend the same budget.
                    remaining -= 1;
                    if row.get::<_, u32>(2)? == feature.to_tag() {
                        page.push(spot(key));
                    }
                }
            }
            Ok(())
        };
        if let Some((count, key)) = self.last {
            take(rest, count, key)?;
            // The last count was strictly above the mark.
            take(lower, mark, count - 1)?;
        } else {
            take(lower, mark, i64::MAX)?;
        }
        self.writer = Some(writer);
        if remaining == 0 {
            self.last = last;
        } else {
            self.last = None;
            self.list = match self.list {
                List::Items => List::Entries,
                List::Entries => List::Items,
            };
        }
        Ok(Some(page))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoreConfig, CoreStore};
    use lalia_proto::ids::NetworkId;

    #[test]
    fn unread_turns_seek_into_ties_and_keep_every_key() -> Result<()> {
        let device = DeviceId::from_bytes([2; 32]);
        let sync = crate::sync::Config {
            network: NetworkId::from_bytes([3; 32]),
            service: device,
            local: device,
            limits: Default::default(),
        };
        let mut store = CoreStore::open(CoreConfig::memory(Vec::new()), sync)?;
        let tx = store.conn.transaction()?;
        let chat = names::number(&tx, &[4; 32])?;
        let writer = names::number(&tx, device.as_bytes())?;
        let other = names::number(&tx, &[5; 32])?;
        // Count 1 is read. Count 2 crosses many turns in both lists.
        // Alternate explicit counts and counts stored as the stamp.
        tx.execute(
            "WITH RECURSIVE keys(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM keys WHERE n<8195)
             INSERT INTO entries(chat,device,event,feature,nr,author,stamp,count)
             SELECT ?1,?2,zeroblob(16),?3,n,?2,
                    CASE WHEN n=1 THEN 1 WHEN n=8195 THEN 3 ELSE 2 END,
                    CASE WHEN n%2=0 THEN 2 END FROM keys",
            params![chat, writer, FeatureLabel::Chat.to_tag()],
        )?;
        tx.execute(
            "INSERT INTO items(row,chat,feature,item,status,stamp,place,tie,time,unread,count,
                               primary_device,data,changed)
             SELECT nr,chat,feature,nr,1,stamp,stamp,event,stamp,nr,stamp,device,x'',nr FROM entries",
            [],
        )?;
        tx.execute(
            "INSERT INTO entries(chat,device,event,feature,nr,author,stamp,count)
             VALUES(?1,?2,x'01',?4,8196,?2,10,0), (?1,?3,x'02',?4,8197,?3,1,NULL),
                   (?1,?2,x'03',?4+1,8198,?2,10,NULL)",
            params![chat, writer, other, FeatureLabel::Chat.to_tag()],
        )?;
        tx.commit()?;
        let seen = BTreeMap::from([(device, 1)]);
        let mut walk = Unread::default();
        let mut items = Vec::new();
        let mut entries = Vec::new();
        loop {
            store.start_live_measurement()?;
            let page = walk.page(&store.conn, chat, FeatureLabel::Chat, &seen, 256)?;
            let work = store.finish_live_measurement()?;
            // Includes the first and last full pages of the tie. Scanning
            // from one end to recover the cursor exceeds this at the other.
            assert!((1..10_000).contains(&work.total_vm_steps), "{work:?}");
            let Some(page) = page else { break };
            assert!(page.len() <= 256);
            for spot in page {
                match spot {
                    Spot::Row(row) => items.push(row),
                    Spot::Ordinary(nr) => entries.push(nr),
                }
            }
        }
        let mut expected: Vec<_> = (2..=8195).rev().collect();
        assert_eq!(items, expected);
        expected.push(8197);
        assert_eq!(entries, expected);
        Ok(())
    }
}
