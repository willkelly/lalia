//! What holds for every set of signed entries of a poll, also for ones that
//! no app of ours writes, and the bytes of the format.
use std::collections::{BTreeMap, BTreeSet};

use hegel::TestCase;
use hegel::generators as gs;
use lalia_contract::{
    CommandActor, CommandContext, DecideResult, EventKey, FeatureDef, RawEntryRow,
    fold_feature_state,
};
use lalia_features::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, PollView, chat_item_key,
};
use lalia_proto::chat::{AuthorId, ChatPayload, MessageRef, Poll, PollChoice};
use lalia_proto::ids::{DeviceId, EventId, MemberId};
use lalia_proto::wire::{decode, encode};

#[path = "../../test_common/test_payload.rs"]
mod test_payload;

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}

fn person(n: u8) -> AuthorId {
    AuthorId::Member(MemberId::from_bytes([n; 32]))
}

fn poll_ref() -> MessageRef {
    MessageRef {
        device: device(1),
        event_id: EventId::from_bytes([0; 16]),
    }
}

#[derive(Clone, Debug)]
struct Entry {
    device: u8,
    event: u8,
    stamp: i64,
    what: What,
    /// A vote or a close with a part that only a later version understands.
    half: bool,
}

#[derive(Clone, Debug)]
enum What {
    Poll { choices: usize, most: Option<u32> },
    Edit,
    Close(bool, Option<Vec<u32>>),
    Vote(u32),
}

impl Entry {
    // Devices 1 and 2 belong to person 1, 3 and 4 to person 2, and so on.
    fn author(&self) -> AuthorId {
        person(self.device.div_ceil(2))
    }
    fn order(&self) -> (i64, u8, u8) {
        (self.stamp, self.device, self.event)
    }
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = encode(&self.payload()).unwrap();
        test_payload::written::<ChatPayload>(&bytes);
        if self.half {
            // One more field in the map of `[kind, {...}]`.
            bytes[2] += 1;
            bytes.extend([0x18, 31, 0xf5]);
        }
        bytes
    }
    fn payload(&self) -> ChatPayload {
        let (posted_time_ms, target) = (self.stamp, poll_ref());
        match &self.what {
            What::Poll { choices, most } => question(posted_time_ms, *choices, *most),
            What::Edit => ChatPayload::Edit {
                mentioned_member_ids: None,
                posted_time_ms,
                target,
                text: "edited".into(),
                link_preview: None,
                origin: None,
            },
            What::Close(closed, seen) => ChatPayload::Close {
                posted_time_ms,
                target,
                closed: *closed,
                seen: seen.clone(),
            },
            What::Vote(choices) => ChatPayload::Vote {
                posted_time_ms,
                target,
                choices: *choices,
            },
        }
    }
}

fn question(posted_time_ms: i64, choices: usize, most: Option<u32>) -> ChatPayload {
    let choice = |n| PollChoice {
        text: format!("choice {n}"),
    };
    ChatPayload::Post {
        label: Default::default(),
        posted_time_ms,
        text: "question".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: Some(Poll {
            choices: (0..choices).map(choice).collect(),
            most,
        }),
    }
}

// Few stamps, so that ties and entries from before the poll occur.
fn stamp(tc: &TestCase) -> i64 {
    tc.draw(gs::integers::<i64>().min_value(0).max_value(8))
}

// The poll comes first. Its choices and its limit are returned as well.
fn draw(tc: &TestCase) -> (usize, usize, Vec<Entry>) {
    let choices = tc.draw(gs::sampled_from(vec![1usize, 2, 3, 5, 31, 32]));
    let (most, limit) = tc.draw(gs::sampled_from(vec![
        (None, 1),
        (Some(0), 1),
        (Some(1), 1),
        (Some(2), 2),
        (Some(32), 32),
        (Some(u32::MAX), 32),
    ]));
    let mut entries = vec![Entry {
        device: 1,
        event: 0,
        stamp: 5,
        what: What::Poll { choices, most },
        half: false,
    }];
    for event in 1..=tc.draw(gs::integers::<u8>().max_value(16)) {
        let what = match tc.draw(gs::integers::<u8>().max_value(7)) {
            0 => What::Edit,
            1 | 2 => {
                let lengths = vec![None, Some(0), Some(choices), Some(choices + 1)];
                let seen = tc.draw(gs::sampled_from(lengths));
                What::Close(tc.draw(gs::booleans()), seen.map(|n| vec![1; n]))
            }
            3 => What::Vote(tc.draw(gs::integers::<u32>())),
            _ => What::Vote(tc.draw(gs::integers::<u32>().max_value(15))),
        };
        entries.push(Entry {
            device: tc.draw(gs::integers::<u8>().min_value(1).max_value(6)),
            event,
            stamp: stamp(tc),
            half: matches!(what, What::Vote(_) | What::Close(..))
                && tc.draw(gs::integers::<u8>().max_value(3)) == 0,
            what,
        });
    }
    (choices, limit, entries)
}

fn fold(entries: &[Entry]) -> (ChatItemState, PollView) {
    let bytes: Vec<_> = (entries.iter()).map(Entry::bytes).collect();
    let rows: Vec<_> = (1..)
        .zip(entries.iter().zip(&bytes))
        .map(|(nr, (e, payload))| RawEntryRow {
            device: device(e.device),
            event_id: EventId::from_bytes([e.event; 16]),
            author: Some(e.author()),
            stamp_ms: e.stamp,
            nr,
            mark: false,
            payload,
        })
        .collect();
    let (state, _, _) = fold_feature_state::<ChatFeature>(&chat_item_key(poll_ref()), &rows);
    let state = state.unwrap();
    let poll = state.poll.clone().unwrap();
    (state, poll)
}

fn taken(vote: u32) -> BTreeSet<usize> {
    (0..32).filter(|n| vote >> n & 1 == 1).collect()
}

/// The last vote of each person, and whether it is only half understood.
fn last_votes(entries: &[Entry]) -> BTreeMap<AuthorId, (u32, bool)> {
    let mut votes: Vec<_> = (entries.iter())
        .filter_map(|e| match e.what {
            What::Vote(vote) => Some((e.order(), e.author(), (vote, e.half))),
            What::Poll { .. } | What::Edit | What::Close(..) => None,
        })
        .collect();
    votes.sort_unstable_by_key(|(order, ..)| *order);
    votes
        .into_iter()
        .map(|(_, who, vote)| (who, vote))
        .collect()
}

/// Each person is counted for exactly the choices of their last vote, or for
/// none if the poll does not allow it or it is only half understood.
#[hegel::test(test_cases = 500)]
fn one_person_has_one_vote(tc: TestCase) {
    let (choices, limit, entries) = draw(&tc);
    let (_, poll) = fold(&entries);
    let mut expected = BTreeMap::new();
    let mut counts = vec![0; choices];
    for (author, (vote, half)) in last_votes(&entries) {
        let vote = taken(vote);
        if !half && !vote.is_empty() && vote.len() <= limit && vote.iter().all(|n| *n < choices) {
            vote.iter().for_each(|n| counts[*n] += 1);
            expected.insert(author, vote);
        }
    }
    let votes: BTreeMap<_, _> = poll.votes.iter().map(|(a, v)| (*a, taken(*v))).collect();
    assert_eq!(votes, expected);
    assert_eq!(poll.tally(), counts);
}

/// The last close or reopening of the creator: whether it closes, its numbers,
/// and whether it is only half understood.
fn last_close(entries: &[Entry]) -> Option<(bool, Option<Vec<u32>>, bool)> {
    (entries.iter())
        .filter(|e| e.author() == person(1))
        .filter_map(|e| match &e.what {
            What::Close(closed, seen) => Some((e.order(), (*closed, seen.clone(), e.half))),
            What::Poll { .. } | What::Edit | What::Vote(_) => None,
        })
        .max_by_key(|(order, _)| *order)
        .map(|(_, close)| close)
}

/// The last close or reopening of the creator decides, and its numbers count
/// only if there is one for each choice. A half understood one closes nothing.
#[hegel::test(test_cases = 500)]
fn the_creators_last_close_decides(tc: TestCase) {
    let (choices, _, entries) = draw(&tc);
    let (_, poll) = fold(&entries);
    let (closed, seen) = match last_close(&entries) {
        Some((closed, seen, false)) => (closed, seen),
        Some((_, _, true)) | None => (false, None),
    };
    assert_eq!(poll.closed, closed);
    assert_eq!(poll.seen, seen.filter(|s| closed && s.len() == choices));
}

/// The row says so exactly while a last vote or the last close is only half
/// understood, since what it does is then not on the screen.
#[hegel::test(test_cases = 500)]
fn the_row_says_what_is_half_understood(tc: TestCase) {
    let (_, _, entries) = draw(&tc);
    let (state, _) = fold(&entries);
    let row = ChatFeature::show(&state, None);
    let half = last_votes(&entries).values().any(|(_, half)| *half)
        || last_close(&entries).is_some_and(|(_, _, half)| half);
    assert_eq!(decode::<ChatItemData>(&row.data).unwrap().newer, half);
}

/// Who closes signs the numbers that they see, or none if they only half
/// understand the last vote of a person.
#[hegel::test(test_cases = 500)]
fn a_close_signs_no_numbers_that_lack_a_vote(tc: TestCase) {
    let (_, _, entries) = draw(&tc);
    let (state, poll) = fold(&entries);
    let context = CommandContext {
        originals: vec![],
        actor: &CommandActor {
            author: person(1),
            device: device(1),
            event_key: EventKey::of(&[1; 32]),
            action_id: "a".into(),
        },
        stamp_ms: 9,
        sent_ms: 9,
        count: None,
    };
    let closed = tc.draw(gs::booleans());
    let command = ChatCommand::Close {
        target: poll_ref(),
        closed,
    };
    let DecideResult::Write(bytes) = ChatFeature::decide(Some(&state), None, &context, &command)
    else {
        panic!("the creator may close and reopen");
    };
    let all = !last_votes(&entries).values().any(|(_, half)| *half);
    let expected = ChatPayload::Close {
        posted_time_ms: 9,
        target: poll_ref(),
        closed,
        seen: (closed && all).then(|| poll.tally()),
    };
    assert_eq!(decode::<ChatPayload>(&bytes).unwrap(), expected);
}

/// No close and no vote of another person changes what a person voted.
#[hegel::test(test_cases = 500)]
fn only_ones_own_votes_matter(tc: TestCase) {
    let (_, _, mut entries) = draw(&tc);
    let voter = person(tc.draw(gs::integers::<u8>().min_value(1).max_value(3)));
    let (_, before) = fold(&entries);
    entries.retain_mut(|e| {
        let own = e.author() == voter && matches!(e.what, What::Vote(_));
        if own || matches!(e.what, What::Poll { .. }) {
            return true;
        }
        e.stamp = stamp(&tc);
        tc.draw(gs::booleans())
    });
    let (_, after) = fold(&entries);
    assert_eq!(before.votes.get(&voter), after.votes.get(&voter));
}

/// An edit changes the question and nothing that was voted for.
#[hegel::test(test_cases = 500)]
fn an_edit_changes_only_the_question(tc: TestCase) {
    let (_, _, mut entries) = draw(&tc);
    let (_, edited) = fold(&entries);
    entries.retain(|e| !matches!(e.what, What::Edit));
    let (state, plain) = fold(&entries);
    assert_eq!(edited, plain);
    assert_eq!(state.text, "question");
}

fn id() -> (MessageRef, String) {
    let id = MessageRef {
        device: device(0xaa),
        event_id: EventId::from_bytes([0xbb; 16]),
    };
    let hex = format!("01a2005820{}0150{}", "aa".repeat(32), "bb".repeat(16));
    (id, hex)
}

/// The bytes are the contract with every other version.
#[test]
fn the_bytes_are_pinned() {
    let (target, id) = id();
    let close = |closed, seen| ChatPayload::Close {
        posted_time_ms: 7,
        target,
        closed,
        seen,
    };
    let vote = ChatPayload::Vote {
        posted_time_ms: 7,
        target,
        choices: 0b101,
    };
    let poll = |choices: &str, most: &str| {
        let question = hex::encode("question");
        format!("8200a300050168{question}09{choices}{most}")
    };
    let choices = format!(
        "0082a10068{}a10068{}",
        hex::encode("choice 0"),
        hex::encode("choice 1")
    );
    for (payload, bytes) in [
        (question(5, 2, None), poll("a1", &choices)),
        (question(5, 2, Some(2)), poll("a2", &(choices + "0102"))),
        (vote, format!("8205a30007{id}0205")),
        (
            close(true, Some(vec![3, 0])),
            format!("8206a40007{id}02f51820820300"),
        ),
        (close(false, None), format!("8206a30007{id}02f4")),
    ] {
        assert_eq!(hex::encode(encode(&payload).unwrap()), bytes, "{payload:?}");
        let read: ChatPayload = decode(&hex::decode(bytes).unwrap()).unwrap();
        assert_eq!(read, payload);
    }
}

/// A poll that nobody could vote in, or with more choices than a vote has
/// bits, is a damaged message. So is a vote that needs more bits.
#[test]
fn an_impossible_poll_is_damaged() {
    for (choices, readable) in [(0, false), (1, true), (32, true), (33, false)] {
        let bytes = encode(&question(5, choices, None)).unwrap();
        assert_eq!(decode::<ChatPayload>(&bytes).is_ok(), readable, "{choices}");
    }
    let (_, id) = id();
    let wide = hex::decode(format!("8205a30007{id}021b0000000100000000")).unwrap();
    assert!(decode::<ChatPayload>(&wide).is_err());
}
