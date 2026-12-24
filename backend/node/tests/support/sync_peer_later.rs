//! Entries of a later version of the app: an operation that nobody here
//! knows, an alert level that nobody here knows, and a post with one more
//! field. No device may show the first two, or call them damaged, and every
//! device must keep them and pass them on. The third is a plain post to all.
//! Its writer counts as it likes. Without a count in range it is never unread.
use super::*;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, ItemAim, ItemEntry, ItemRowView, ReductionPlan,
    SummaryEffectFn,
};
use lalia_node::PersonalFeature;
use lalia_proto::chat::{ChatPayload, Count};
use lalia_proto::wire::{decode, encode};
use std::marker::PhantomData;

const OPERATION: &str = "later operation";
const LEVEL: &str = "later alert level";
/// The names of the posts, and the count that each one carries.
const COUNTS: [(&str, Option<i64>); 5] = [
    ("later field, no count", None),
    ("later field, count 0", Some(0)),
    ("later field, count below 0", Some(-1)),
    (
        "later field, count beyond the end",
        Some(model::MAX_STAMP + 1),
    ),
    ("later field, count used before", Some(1)),
];

pub fn all() -> Vec<(&'static str, &'static str)> {
    let mut all = vec![
        ("Chat", OPERATION),
        ("Personal", OPERATION),
        ("Personal", LEVEL),
    ];
    all.extend(COUNTS.map(|(name, _)| ("Chat", name)));
    all
}

/// A feature in its later version. It writes the given bytes.
struct Later<F>(PhantomData<F>);

impl<F: FeatureDef> FeatureDef for Later<F> {
    type State = F::State;
    type Decoded = F::Decoded;
    type Command = Payload;
    type Refuse = &'static str;
    const LABEL: FeatureLabel = F::LABEL;
    const VIEW_VERSION: u32 = F::VIEW_VERSION;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = F::REDUCTION;
    const SHOWS_WITHOUT_CREATE: bool = F::SHOWS_WITHOUT_CREATE;
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = F::SUMMARY_EFFECT;

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let (aim, stamp, decoded) = F::aim(payload);
        // Only the later version can read the time of its own operation.
        let own = decode::<(u32, i64)>(payload).map(|(_, own)| own);
        let stamp = match aim {
            ItemAim::ForwardUnknown { .. } => own.unwrap_or(stamp),
            _ => stamp,
        };
        (aim, stamp, decoded)
    }
    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        F::start(create)
    }
    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        F::add(state, entry);
    }
    fn show(state: &Self::State, local: Option<AuthorId>) -> ItemRowView {
        F::show(state, local)
    }
    fn command_op(_: &Payload) -> &'static str {
        "later"
    }
    fn command_target(_: &Payload) -> CommandTarget {
        CommandTarget::New {
            draft_scope: Vec::new(),
        }
    }
    // The bytes are written before, so their time is the asked one.
    fn requested_time_ms(payload: &Payload) -> Option<i64> {
        Some(Self::aim(payload).1)
    }
    fn command_fingerprint(payload: &Payload) -> Result<Vec<u8>, Self::Refuse> {
        Ok(payload.clone())
    }
    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        _: &CommandContext<'_>,
        payload: &Payload,
    ) -> DecideResult<Self::Refuse> {
        DecideResult::Write(payload.clone())
    }
}

async fn send<F: FeatureDef<Command: Send, Refuse: Send>>(node: &Node, w: &Written) {
    let (chat, id) = w.fact.id;
    let request = CommandRequest {
        chat,
        action_id: hex::encode(id.event_id.as_bytes()),
        explicit_event_id: Some(id.event_id),
        base_nr: None,
        base_fingerprint: None,
        command: w.fact.value.clone(),
    };
    let outcome = node.command::<Later<F>>(request).await.unwrap();
    assert!(
        matches!(
            outcome,
            CommandOutcome::Done {
                replayed: false,
                ..
            }
        ),
        "{outcome:?}"
    );
}

impl Kit {
    pub(super) async fn later(&mut self, mut pick: Pick, p: &Peer, id: Id, home: bool) -> Written {
        let (chat, _) = id;
        let stamp = model::reading(p.now);
        let mut payload = submit::post(format!("later {}", self.facts.len()), None);
        let (name, now) = COUNTS[pick.next(COUNTS.len())];
        if let ChatPayload::Post {
            posted_time_ms,
            count,
            ..
        } = &mut payload
        {
            *posted_time_ms = stamp;
            *count = now.map(|now| Count { now, prev: 0 });
        }
        let mut w = Written {
            stamp,
            feature: "Chat",
            command: name,
            fact: Fact {
                value: encode(&payload).unwrap(),
                ..post(id, String::new())
            },
            early: false,
            overtaken: false,
            cases: Vec::new(),
        };
        if home || pick.next(3) == 0 {
            w.command = OPERATION;
            w.fact.item = None;
            w.fact.value = if home {
                w.feature = "Personal";
                let time = encode(&stamp).unwrap();
                let setting = if pick.next(2) == 0 {
                    vec![0x82, 0x18, 99, 0x80]
                } else {
                    // Level 3 for this chat.
                    w.command = LEVEL;
                    [&[0x82, 5, 0x82, 0x58, 32], &chat.as_bytes()[..], &[3]].concat()
                };
                [&[0xa2, 0], &time[..], &[1], &setting[..]].concat()
            } else {
                encode(&(4u32, stamp)).unwrap()
            };
        } else {
            // One more field at the end of the map in `[0, {...}]`.
            w.fact.value[2] += 1;
            w.fact.value.extend([0x18, 99, 0x81, 7]);
        }
        if home {
            send::<PersonalFeature>(&p.node, &w).await;
        } else {
            send::<ChatFeature>(&p.node, &w).await;
        }
        self.record(&w);
        w
    }
}
