//! An unread count filtered like a search. The caller keeps a tally only
//! while this chat and the directory are unchanged. Read marks can change
//! independently of either, even when the chat's count stays at 999+.
use std::collections::BTreeMap;
use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::Arc;

use anyhow::Result;
use lalia_contract::{ChatStatus, FeatureDef, UnreadCount};
use lalia_proto::ids::{AudienceId, DeviceId};

use super::{Arrivals, Filter, Missing, Query, SearchReader, Spot, chat_status, names, ordinary};
use crate::summary::{Settings, marks_ready};

pub struct Tally {
    chat: AudienceId,
    query: Query,
    seen: BTreeMap<DeviceId, i64>,
    walk: ordinary::Unread,
    base: Option<i64>,
    /// Set once the original walk finishes. A resumed call finishes
    /// this range before later arrivals can start another one.
    arrivals: Option<Arrivals>,
    count: u32,
    at_least: u32,
    missing: Missing,
}

impl Tally {
    pub fn new(chat: AudienceId, filter: Arc<dyn Filter>) -> Self {
        Self {
            chat,
            query: Query::Data(filter),
            seen: BTreeMap::new(),
            walk: ordinary::Unread::default(),
            base: None,
            arrivals: None,
            count: 0,
            at_least: 0,
            missing: Missing::default(),
        }
    }

    /// Compare with exactly the marks used for the last successful tally.
    pub fn post_read(&self, writer: DeviceId, count: i64) -> bool {
        count <= self.seen.get(&writer).copied().unwrap_or(0)
    }

    /// Take one turn or reuse an answer. `Continue` gives the partial count.
    /// A failed read leaves the last successful cursor and count together.
    pub fn turn<F: FeatureDef>(
        &mut self,
        reader: &mut SearchReader,
        through: i64,
        limit: usize,
        cap: u32,
    ) -> Result<ControlFlow<UnreadCount, u32>> {
        let (of, tx) = reader.reader.snapshot()?;
        match chat_status(&tx, self.chat, of.view_version, None)? {
            ChatStatus::Denied => return Ok(Break(UnreadCount::None)),
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => {
                return Ok(Break(UnreadCount::Unknown));
            }
            ChatStatus::Ready { .. } => {}
        }
        if !marks_ready(&tx)? {
            return Ok(Break(UnreadCount::Unknown));
        }
        let seen = Settings::read(&tx, self.chat)?.seen;
        // A late parent can only add hits. Preserve the lower bound
        // until a larger cap actually requires the rest of the count.
        if seen == self.seen && self.at_least.max(self.count) >= cap {
            return Ok(Break(UnreadCount::Known(u64::from(cap))));
        }
        let finished = self.arrivals.is_some_and(|a| a.after == a.through);
        if seen != self.seen || finished && self.missing.repeat {
            self.seen = seen;
            self.walk = ordinary::Unread::default();
            self.base = None;
            self.count = 0;
            self.at_least = 0;
            self.arrivals = None;
            self.missing = Missing::default();
        }
        if self.arrivals.is_none() {
            let base = *self.base.get_or_insert(through);
            let mut walk = self.walk;
            let mut count = self.count;
            let page = match names::find(&tx, self.chat.as_bytes())? {
                Some(chat) => walk.page(&tx, chat, F::LABEL, &self.seen, limit)?,
                None => None,
            };
            if let Some(page) = page {
                for spot in page {
                    if matches!(&spot, Spot::Ordinary(nr) if *nr > base) {
                        continue;
                    }
                    match of.has::<F>(&tx, self.chat, spot, &self.query, &mut self.missing)? {
                        Ok(None) => {}
                        Ok(Some(_)) => {
                            count += 1;
                            if count == cap {
                                // Another chat may have fewer hits next time.
                                // Keep the last whole turn if this one was cut
                                // short by the combined limit.
                                self.at_least = count;
                                return Ok(Break(UnreadCount::Known(u64::from(count))));
                            }
                        }
                        Err(_) => return Ok(Break(UnreadCount::Unknown)),
                    }
                }
                self.walk = walk;
                self.count = count;
                return Ok(Continue(count));
            }
            self.arrivals = Some(Arrivals {
                chat: self.chat,
                after: base,
                through,
            });
        }
        if let Some(mut range) = self.arrivals
            && range.after < through
        {
            if range.after == range.through {
                range.through = through;
            }
            let page = range.read::<F>(
                of,
                &tx,
                &self.query,
                &mut self.missing,
                Some(&self.seen),
                limit,
            )?;
            if page.unreadable > 0 {
                return Ok(Break(UnreadCount::Unknown));
            }
            self.count += u32::try_from(page.hits.len())?;
            self.arrivals = Some(range);
            if (range.after < through || self.missing.repeat) && self.count < cap {
                return Ok(Continue(self.count));
            }
        }
        Ok(Break(UnreadCount::Known(u64::from(self.count.min(cap)))))
    }
}
