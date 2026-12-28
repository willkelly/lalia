//! Two independent reads for one session. Only the badge follows read marks.
use std::ops::ControlFlow::{Break, Continue};

use lalia_contract::UnreadCount;
use lalia_core::search::{Candidate, Filter, SearchReader, Tally};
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
    writer: Option<u64>,
}

impl Filter for ForMe {
    fn replacement(&self, data: &[u8]) -> Option<(usize, AuthorId)> {
        let data: ChatItemData = lalia_proto::wire::decode(data).ok()?;
        (data.edited && data.origin.is_none() && data.author != AuthorId::Member(self.me))
            .then_some((ChatFeature::EDIT, data.author))
    }

    fn named(&self, payload: &[u8]) -> Result<Option<bool>> {
        Ok(ChatFeature::edit_names(payload, self.me)?)
    }

    fn needs_parent(&self, row: &Candidate<'_>, key: &[u8]) -> bool {
        if self.writer.is_none() || discord::parent_key(self.trust.roster(), Some(key)).is_none() {
            return false;
        }
        let Ok(data) = lalia_proto::wire::decode::<ChatItemData>(row.data) else {
            return false;
        };
        data.author != AuthorId::Member(self.me)
            && data
                .origin
                .is_none_or(|o| o.shown().answers.is_some_and(|a| a.forwarded != Some(true)))
    }

    fn possible_parent(&self, data: &[u8]) -> bool {
        self.writer.and_then(|id| discord::mine(id, data)).is_some()
    }

    fn matches(&self, row: &Candidate<'_>, parent: Option<&[u8]>) -> Option<bool> {
        let data: ChatItemData = lalia_proto::wire::decode(row.data).ok()?;
        let roster = self.trust.roster();
        if data.author == AuthorId::Member(self.me) {
            return Some(false);
        }
        let parent = self.writer.and_then(|id| discord::mine(id, parent?));
        let facts = Facts::chat(
            roster,
            Some(self.me),
            &data,
            row.after,
            row.text,
            self.writer,
            parent,
        );
        Some(row.named.unwrap_or(facts.names_me) || facts.answers_me)
    }
}

type Tokens = BTreeMap<AudienceId, TimelineToken>;
const CAP: u32 = 100;

struct Listed {
    tokens: Tokens,
    timelines: BTreeMap<AudienceId, u64>,
    through: i64,
    filter: Arc<ForMe>,
}

impl State {
    fn listed(&mut self) -> Result<Listed> {
        let writer = self.discord_me()?.map(|(id, _)| id);
        let trust = self.store.sync()?.shared_trust();
        let me = trust
            .roster()
            .device_owner(self.local)
            .context("no member")?;
        let tokens = self.history(writer);
        let timelines = tokens
            .keys()
            .map(|&a| (a, self.store.chat_token(a)))
            .collect();
        Ok(Listed {
            tokens,
            timelines,
            through: self.store.arrival()?,
            filter: Arc::new(ForMe { trust, me, writer }),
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
            let mut state = node.state.lock()?;
            if state.store.state_rev() != revision {
                return Ok(None);
            }
            state.listed()?
        };
        let writer = filter.writer;
        let repeat: BTreeSet<_> = self.search.iter().flat_map(Search::repeat).collect();
        let replace = !more || self.tokens != tokens || self.search.is_none() || !repeat.is_empty();
        let search = self
            .search
            .get_or_insert_with(|| Search::matching(filter.clone(), []));
        if replace {
            let same = |a| {
                !repeat.contains(&a)
                    && tokens
                        .get(&a)
                        .is_some_and(|t| self.tokens.get(&a) == Some(t))
            };
            search.reopen(filter, same, tokens.keys().copied().filter(|&a| !same(a)));
        }
        for (&chat, token) in &tokens {
            if repeat.contains(&chat)
                || self.tokens.get(&chat) != Some(token)
                || self.timelines.get(&chat) != timelines.get(&chat)
            {
                search.follow(chat, through);
            }
        }
        self.tokens = tokens;
        self.timelines = timelines;
        let mut found = node.search::<ChatFeature>(search, pace, &go_on)?;
        if matches!(found.end, End::Done) && search.repeat().next().is_some() {
            found.end = End::More;
        }
        // The writer publishes the revision under this lock, after commit.
        // The next call will discard the changed chats, even when cancelled.
        if !go_on() {
            return Ok(None);
        }
        let mut state = node.state.lock()?;
        if state.discord_me()?.map(|(id, _)| id) != writer || state.history(writer) != self.tokens {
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
            let mut state = node.state.lock()?;
            if state.store.state_rev() != revision {
                return Ok(None);
            }
            (
                state.store.search_source(state.network)?,
                state.listed()?,
                state.marks_token(),
            )
        };
        let mut reader = source.open()?;
        let answer = self.read(&mut reader, &listed, &mut go_on);
        let bad = reader.is_unreadable();
        drop(reader);
        let mut state = node.state.lock()?;
        if bad {
            state.store.distrust();
            return Err(Ended::Unreadable.into());
        }
        // Personal also advances the revision, even when the target chat
        // keeps both its timeline token and a summary of 999+.
        let writer = state.discord_me()?.map(|(id, _)| id);
        if state.marks_token() != marks
            || writer != listed.filter.writer
            || state.history(writer) != listed.tokens
        {
            return Ok(None);
        }
        let answer = answer?;
        let Some(UnreadCount::Known(mut total)) = answer else {
            return Ok(answer);
        };
        // An unread post already contributed this hit. Every edit examined
        // either overlaps one such post or raises total, so at most CAP
        // entries need visiting while holding the writer lock.
        for (&chat, (_, tally)) in &self.chats {
            if total == u64::from(CAP) {
                break;
            }
            for (writer, n) in state.store.pending_edits(chat) {
                total += u64::from(tally.post_read(writer, n));
                if total == u64::from(CAP) {
                    break;
                }
            }
        }
        Ok(Some(UnreadCount::Known(total)))
    }

    fn read(
        &mut self,
        reader: &mut SearchReader,
        listed: &Listed,
        mut go_on: impl FnMut(u32) -> bool,
    ) -> Result<Option<UnreadCount>> {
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
