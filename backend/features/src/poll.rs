//! The rules of a poll, without storage. A poll is a message whose text is
//! the question. Everyone may vote until they know that the poll is closed,
//! and every vote that was written counts, however late it arrives.

use std::collections::{BTreeMap, BTreeSet};

use lalia_proto::chat::{AuthorId, Poll};
use minicbor::{Decode, Encode};

const QUESTION: std::ops::RangeInclusive<usize> = 1..=300;
const CHOICE: std::ops::RangeInclusive<usize> = 1..=100;
const CHOICES: std::ops::RangeInclusive<usize> = 2..=20;

/// Whether this version writes such a poll. It shows every other one too.
pub(crate) fn may_ask(question: &str, poll: &Poll) -> bool {
    let fits = |text: &str, limit: std::ops::RangeInclusive<usize>| {
        !text.trim().is_empty() && limit.contains(&text.chars().count())
    };
    let texts: BTreeSet<_> = poll.choices.iter().map(|c| c.text.trim()).collect();
    fits(question, QUESTION)
        && CHOICES.contains(&poll.choices.len())
        && texts.len() == poll.choices.len()
        && poll.choices.iter().all(|c| fits(&c.text, CHOICE))
}

/// What a later version can write in a way that this one only half
/// understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PollPart {
    Vote(AuthorId),
    Close,
}

impl PollPart {
    /// Only the last of its kind counts, so a new one replaces what was noted.
    pub(crate) fn note(self, parts: &mut BTreeSet<Self>, half: bool) {
        if half {
            parts.insert(self);
        } else {
            parts.remove(&self);
        }
    }
}

/// A poll with its votes, as a row saves it. Each voter stands here once.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PollView {
    #[n(0)]
    pub choices: Vec<String>,
    /// How many choices one person may take, from 1 to all of them.
    #[n(1)]
    pub most: u32,
    /// Bit n stands for choice n. At least one bit is set.
    #[n(2)]
    pub votes: BTreeMap<AuthorId, u32>,
    #[n(3)]
    pub closed: bool,
    /// The votes for each choice that the creator saw when closing.
    #[n(4)]
    pub seen: Option<Vec<u32>>,
    /// The poll itself has a part that this version does not know. Its
    /// numbers could be wrong, and nobody can vote here.
    #[n(5)]
    pub newer: bool,
}

impl PollView {
    pub(crate) fn new(poll: &Poll, newer: bool) -> Self {
        let choices: Vec<_> = poll.choices.iter().map(|c| c.text.clone()).collect();
        let all = u32::try_from(choices.len()).unwrap_or(u32::MAX);
        Self {
            most: poll.most.unwrap_or(1).clamp(1, all.max(1)),
            choices,
            votes: BTreeMap::new(),
            closed: false,
            seen: None,
            newer,
        }
    }

    /// Whether these choices exist and are not too many.
    pub(crate) fn allows(&self, vote: u32) -> bool {
        let last = (u32::BITS - vote.leading_zeros()) as usize;
        last <= self.choices.len() && vote.count_ones() <= self.most
    }

    /// The last vote of a person is their whole vote. One that this poll
    /// does not allow is none, and the earlier one does not come back.
    pub(crate) fn cast(&mut self, voter: AuthorId, vote: u32) {
        if vote != 0 && self.allows(vote) {
            self.votes.insert(voter, vote);
        } else {
            self.votes.remove(&voter);
        }
    }

    pub(crate) fn close(&mut self, closed: bool, seen: Option<&Vec<u32>>) {
        self.closed = closed;
        self.seen = seen
            .filter(|seen| closed && seen.len() == self.choices.len())
            .cloned();
    }

    /// The votes for each choice. A poll has at most `MAX_POLL_CHOICES`, as
    /// many as a vote has bits, so the shift stays in range.
    pub fn tally(&self) -> Vec<u32> {
        let mut counts = vec![0; self.choices.len()];
        for vote in self.votes.values() {
            for (n, count) in counts.iter_mut().enumerate() {
                *count += (vote >> n) & 1;
            }
        }
        counts
    }
}
