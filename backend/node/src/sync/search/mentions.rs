//! Two independent reads for one session. Only the badge follows read marks.
use std::ops::ControlFlow::{Break, Continue};

use lalia_contract::UnreadCount;
use lalia_core::search::{Filter, SearchReader, Tally};
use lalia_features::{ChatFeature, ChatItemData};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::MemberId;

use super::super::alerts::Facts;
use super::super::app::TimelineToken;
use super::*;

#[derive(Debug)]
struct ForMe {
    trust: Arc<Trust>,
    me: MemberId,
}

impl Filter for ForMe {
    fn matches(&self, data: &[u8], after: Option<&[u8]>) -> Option<bool> {
        let data: ChatItemData = lalia_proto::wire::decode(data).ok()?;
        let roster = self.trust.roster();
        if data.author == AuthorId::Member(self.me) {
            return Some(false);
        }
        let facts = Facts::chat(roster, Some(self.me), &data, after);
        Some(facts.names_me || facts.answers_me)
    }
}

type Tokens = BTreeMap<AudienceId, TimelineToken>;

struct Listed {
    tokens: Tokens,
    timelines: BTreeMap<AudienceId, u64>,
    through: i64,
    filter: Arc<ForMe>,
}

impl State {
    fn listed(&self) -> Result<Listed> {
        let trust = self.store.sync()?.shared_trust();
        let me = trust
            .roster()
            .device_owner(self.local)
            .context("no member")?;
        let tokens = self.history();
        let timelines = tokens
            .keys()
            .map(|&a| (a, self.store.chat_token(a)))
            .collect();
        Ok(Listed {
            tokens,
            timelines,
            through: self.store.arrival()?,
            filter: Arc::new(ForMe { trust, me }),
        })
    }
}

/// The combined list and the timelines its cursors refer to.
#[derive(Default)]
pub struct Mentions {
    tokens: Tokens,
    timelines: BTreeMap<AudienceId, u64>,
    search: Option<Search>,
}

impl Mentions {
    /// `more` continues the last delivered page. A changed chat invalidates
    /// that order, so a true first field means replace the displayed list.
    pub fn page(
        &mut self,
        node: &Node,
        revision: u64,
        more: bool,
        pace: Pace,
        go_on: impl Fn() -> bool,
    ) -> Result<Option<(bool, Found)>> {
        let Listed {
            tokens,
            timelines,
            through,
            filter,
        } = {
            let state = node.state.lock()?;
            if state.store.state_rev() != revision {
                return Ok(None);
            }
            state.listed()?
        };
        let replace = !more || self.tokens != tokens || self.search.is_none();
        let search = self
            .search
            .get_or_insert_with(|| Search::matching(filter.clone(), []));
        if replace {
            let same = |a| {
                tokens
                    .get(&a)
                    .is_some_and(|t| self.tokens.get(&a) == Some(t))
            };
            search.reopen(filter, same, tokens.keys().copied().filter(|&a| !same(a)));
        }
        for (&chat, token) in &tokens {
            if self.tokens.get(&chat) != Some(token)
                || self.timelines.get(&chat) != timelines.get(&chat)
            {
                search.follow(chat, through);
            }
        }
        self.tokens = tokens;
        self.timelines = timelines;
        let found = node.search::<ChatFeature>(search, pace, &go_on)?;
        // The writer publishes the revision under this lock, after commit.
        // The next call will discard the changed chats, even when cancelled.
        if !go_on() || node.state.lock()?.history() != self.tokens {
            return Ok(None);
        }
        Ok(Some((replace, found)))
    }

    pub fn incomplete(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|s| s.preparing != 0 || s.unreadable != 0)
    }
}

/// Counts, including unfinished ones. No subscription or open file.
#[derive(Default)]
pub struct Badge {
    chats: BTreeMap<AudienceId, (TimelineToken, Tally)>,
}

impl Badge {
    /// Count at most 100 (shown as 99+). This can take many short turns;
    /// only the caller's blocking thread waits for the whole answer.
    /// Before each turn `go_on` receives the count so far, never a verdict.
    pub fn count(
        &mut self,
        node: &Node,
        revision: u64,
        mut go_on: impl FnMut(u32) -> bool,
    ) -> Result<Option<UnreadCount>> {
        let (source, listed, marks) = {
            let state = node.state.lock()?;
            if state.store.state_rev() != revision {
                return Ok(None);
            }
            (
                state.store.search_source(state.network)?,
                state.listed()?,
                state.personal_token(),
            )
        };
        let mut reader = source.open()?;
        let answer = self.read(&mut reader, &listed, &mut go_on);
        let bad = reader.is_unreadable();
        drop(reader);
        let state = node.state.lock()?;
        if bad {
            state.store.distrust();
            return Err(Ended::Unreadable.into());
        }
        // Personal also advances the revision, even when the target chat
        // keeps both its timeline token and a summary of 999+.
        if state.personal_token() != marks || state.history() != listed.tokens {
            return Ok(None);
        }
        answer
    }

    fn read(
        &mut self,
        reader: &mut SearchReader,
        listed: &Listed,
        mut go_on: impl FnMut(u32) -> bool,
    ) -> Result<Option<UnreadCount>> {
        const CAP: u32 = 100;
        self.chats
            .retain(|a, (token, _)| listed.tokens.get(a) == Some(token));
        let mut sum = 0;
        let mut known = true;
        for (&chat, &token) in &listed.tokens {
            let (_, tally) = self
                .chats
                .entry(chat)
                .or_insert_with(|| (token, Tally::new(chat, listed.filter.clone())));
            let mut partial = 0;
            let count = loop {
                if !go_on(sum + partial) {
                    return Ok(None);
                }
                let turn = Pace::default().turn;
                match tally.turn::<ChatFeature>(reader, listed.through, turn, CAP - sum)? {
                    Break(count) => break count,
                    Continue(n) => partial = n,
                }
            };
            match count {
                UnreadCount::Known(n) => sum += u32::try_from(n)?,
                UnreadCount::Unknown => known = false,
                UnreadCount::None => {}
            }
            if sum == CAP {
                break;
            }
        }
        Ok(Some(if known || sum == CAP {
            UnreadCount::Known(u64::from(sum))
        } else {
            UnreadCount::Unknown
        }))
    }
}
