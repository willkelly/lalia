//! What the announcements of the app need to know, from the same read as the
//! list of chats (`notifications.md`, section 2).
use super::*;
use lalia_contract::UnreadCount;
pub use lalia_core::Place;
use lalia_features::{ChatItemData, decode_chat_item_key};
use lalia_proto::ids::MemberId;
use lalia_proto::roster::RosterState;
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::VecDeque;
use std::ops::RangeInclusive;

/// How many separate runs of numbers a node remembers the catch-up of.
const BROUGHT_LIMIT: usize = 1000;

/// What the app already knows about a chat.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    /// What was here when the node was opened is never new.
    pub above: i64,
    pub open: BTreeSet<i64>,
}

#[derive(Debug, Default)]
pub struct Unread {
    /// Those of `Ask::open` that still count as unread.
    pub still: BTreeMap<i64, Place>,
    /// Every unread item above `Ask::above`, by its number.
    pub new: Vec<NewItem>,
    /// Everything up to this number has been looked at.
    pub upto: i64,
}

/// What a message has to do with this member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub names_me: bool,
    pub answers_me: bool,
}

impl Facts {
    /// A reply names a device. Its owner can be me even when the parent
    /// is outside the window or was written on my other computer.
    pub fn chat(
        roster: &RosterState,
        me: Option<MemberId>,
        data: &ChatItemData,
        after: Option<&[u8]>,
    ) -> Self {
        let answered = after.and_then(decode_chat_item_key);
        Self {
            names_me: data.mentions_me,
            answers_me: me.is_some() && answered.and_then(|m| roster.device_owner(m.device)) == me,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct NewItem {
    pub nr: i64,
    pub at: Place,
    pub facts: Facts,
    /// The catch-up that brought it. Absent if somebody has just written it.
    pub caught_up: Option<u64>,
}

/// Which entries came with a catch-up. It begins with the first walk while
/// none runs, with any peer, and ends with the last one.
#[derive(Default)]
pub(super) struct CatchUp {
    /// The last entry when the node was opened.
    start: i64,
    /// Every running walk holds a clone, so none can be forgotten.
    walks: Arc<()>,
    id: u64,
    /// In order, and at most `BROUGHT_LIMIT`.
    brought: VecDeque<(RangeInclusive<i64>, u64)>,
}

/// A walk runs until this is dropped.
pub(super) struct Walking {
    _walk: Arc<()>,
}

impl CatchUp {
    pub fn new(start: i64) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }
    #[must_use]
    pub fn begin(&mut self) -> Walking {
        self.id += u64::from(!self.runs());
        Walking {
            _walk: self.walks.clone(),
        }
    }
    pub fn runs(&self) -> bool {
        Arc::strong_count(&self.walks) > 1
    }
    /// The store went from entry `before` to entry `now`.
    pub fn brought(&mut self, before: i64, now: i64) {
        if before == now {
            return;
        }
        if let Some((range, id)) = self.brought.back_mut()
            && (*range.end(), *id) == (before, self.id)
        {
            *range = *range.start()..=now;
            return;
        }
        self.brought.push_back((before + 1..=now, self.id));
        // Whatever is still undecided from that long ago is no news. The
        // oldest run takes in all that is below the next one.
        if self.brought.len() > BROUGHT_LIMIT {
            let (old, _) = self.brought.pop_front().unwrap();
            let (next, _) = &mut self.brought[0];
            *next = *old.start()..=*next.end();
        }
    }
    pub fn of(&self, nr: i64) -> Option<u64> {
        let at = self.brought.partition_point(|(range, _)| *range.end() < nr);
        let (range, id) = self.brought.get(at)?;
        range.contains(&nr).then_some(*id)
    }
}

impl State {
    /// Absent as long as the count is not known either.
    pub(super) fn unread(
        &self,
        a: AudienceId,
        count: UnreadCount,
        ask: &Ask,
    ) -> Result<Option<Unread>> {
        if !matches!(count, UnreadCount::Known(_)) {
            return Ok(None);
        }
        let read = self.store.sync()?;
        let trust = read.trust();
        let me = trust.roster().device_owner(self.local);
        let mut new = Vec::new();
        let above = ask.above.max(self.catch_up.start);
        // Another feature has to say these facts for its own items.
        self.store
            .unread_above(a, FeatureLabel::Chat, above, |row| {
                let data: ChatItemData = lalia_proto::wire::decode(row.data)?;
                new.push(NewItem {
                    nr: row.nr,
                    at: row.at,
                    facts: Facts::chat(trust.roster(), me, &data, row.after),
                    caught_up: self.catch_up.of(row.nr),
                });
                Ok(())
            })?;
        Ok(Some(Unread {
            still: self.store.still_unread(a, &ask.open)?,
            new,
            upto: self.store.arrival()?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    /// Walks end in any way, in any order. Every number that came during one
    /// names its catch-up, as long as not too many came after it.
    #[hegel::test]
    fn a_number_names_its_catch_up(tc: TestCase) {
        let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
        let mut now = 5;
        let mut catch_up = CatchUp::new(now);
        let (mut running, mut id) = (Vec::new(), 0);
        // Who brought each number, and in which run of numbers.
        let mut came = Vec::new();
        for _ in 0..below(12) {
            match below(4) {
                0 => {
                    id += u64::from(running.is_empty());
                    running.push(catch_up.begin());
                }
                1 if !running.is_empty() => drop(running.swap_remove(below(running.len()))),
                // What somebody writes meanwhile can come between two pages.
                2 if !running.is_empty() => {
                    let live = below(2);
                    for _ in 0..[1, 3, 1100][below(3)] {
                        catch_up.brought(now, now + 2);
                        came.extend([Some(id); 2]);
                        came.extend(vec![None; live]);
                        now += 2 + i64::try_from(live).unwrap();
                    }
                }
                _ => {
                    catch_up.brought(now, now);
                    came.push(None);
                    now += 1;
                }
            }
            assert_eq!(catch_up.runs(), !running.is_empty());
        }
        assert!(catch_up.brought.len() <= BROUGHT_LIMIT);
        let mut runs = 0;
        for (at, id) in came.iter().enumerate().rev() {
            let nr = 6 + i64::try_from(at).unwrap();
            if runs < BROUGHT_LIMIT {
                assert_eq!(catch_up.of(nr), *id, "{nr} of {now}");
            } else if id.is_some() {
                assert!(catch_up.of(nr).is_some(), "{nr} of {now} would ring");
            }
            let first = at == 0 || came[at - 1] != *id;
            runs += usize::from(id.is_some() && first);
        }
        assert_eq!((catch_up.of(5), catch_up.of(now + 1)), (None, None));
    }
}
