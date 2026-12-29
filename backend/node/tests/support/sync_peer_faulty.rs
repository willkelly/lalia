//! A version of the app whose rules panic on one kind of entry. The device
//! that runs it keeps such an entry and passes it on. It shows everything
//! else, and in this place that something cannot be shown.
use super::probe::Counter;
use super::*;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, ItemAim, ItemEntry, ItemRowView, ReductionPlan,
    SummaryEffectFn,
};
use lalia_node::PersonalFeature;
use lalia_proto::chat::{ChatPayload, ReactionState};
use std::marker::PhantomData;

const TEXT: &str = "a rule fails on this";
const VALUE: u8 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Post,
    Counter,
    /// A Slot that has no Create.
    Label,
    Silence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fault {
    pub kind: Kind,
    /// The rules panic while they read the entry, not in the fold.
    pub reading: bool,
}

trait Planted: FeatureDef {
    fn strikes(payload: &[u8]) -> bool;
}

impl Planted for ChatFeature {
    fn strikes(payload: &[u8]) -> bool {
        matches!(lalia_proto::wire::decode(payload), Ok(ChatPayload::Post { text, .. }) if text == TEXT)
    }
}

impl Planted for Counter {
    fn strikes(payload: &[u8]) -> bool {
        payload.get(9) == Some(&VALUE)
    }
}

impl Planted for PersonalFeature {
    fn strikes(payload: &[u8]) -> bool {
        settings::silences(payload)
    }
}

/// The hook is not called, so a real panic still ends the history.
fn strike<F: Planted>(payload: &[u8]) {
    if F::strikes(payload) {
        std::panic::resume_unwind(Box::new("planted"));
    }
}

struct Faulty<F, const READING: bool>(PhantomData<F>);

impl<F: Planted, const READING: bool> FeatureDef for Faulty<F, READING> {
    type State = F::State;
    type Decoded = F::Decoded;
    type Command = F::Command;
    type Refuse = F::Refuse;
    const LABEL: FeatureLabel = F::LABEL;
    const VIEW_VERSION: u32 = F::VIEW_VERSION;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = F::REDUCTION;
    const SHOWS_WITHOUT_CREATE: bool = F::SHOWS_WITHOUT_CREATE;
    const COUNTS_CREATES: bool = F::COUNTS_CREATES;
    const NEEDS_GRANT: bool = F::NEEDS_GRANT;
    const WRITES_FOLLOW: bool = F::WRITES_FOLLOW;
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = F::SUMMARY_EFFECT;

    fn command_originals(cmd: &Self::Command) -> Vec<lalia_proto::ids::EntryRef> {
        F::command_originals(cmd)
    }
    fn erase_post(cmd: &Self::Command) -> Option<lalia_proto::chat::MessageRef> {
        F::erase_post(cmd)
    }
    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        if READING {
            strike::<F>(payload);
        }
        F::aim(payload)
    }
    fn count(decoded: &Self::Decoded) -> Option<i64> {
        F::count(decoded)
    }
    fn who(entry: &ItemEntry<'_, Self::Decoded>) -> lalia_contract::WriteWho {
        F::who(entry)
    }
    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        if let Some(create) = create {
            strike::<F>(create.payload);
        }
        F::start(create)
    }
    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        strike::<F>(entry.payload);
        F::add(state, entry);
    }
    fn show(state: &Self::State, local: Option<AuthorId>) -> ItemRowView {
        F::show(state, local)
    }
    fn recipients(state: &Self::State, local: AuthorId) -> Option<lalia_contract::Recipients> {
        F::recipients(state, local)
    }
    fn mentioned(state: &Self::State) -> Option<&[lalia_proto::ids::MemberId]> {
        F::mentioned(state)
    }
    fn writer(data: &[u8]) -> Option<(u64, Option<String>)> {
        F::writer(data)
    }
    fn files(state: &Self::State) -> Vec<lalia_contract::FileRef> {
        F::files(state)
    }
    fn file_names(data: &[u8]) -> Option<Vec<String>> {
        F::file_names(data)
    }
    fn view_fingerprint(view: &ItemRowView) -> [u8; 32] {
        F::view_fingerprint(view)
    }
    fn command_op(command: &Self::Command) -> &'static str {
        F::command_op(command)
    }
    fn command_target(command: &Self::Command) -> CommandTarget {
        F::command_target(command)
    }
    fn requested_time_ms(command: &Self::Command) -> Option<i64> {
        F::requested_time_ms(command)
    }
    fn command_fingerprint(command: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        F::command_fingerprint(command)
    }
    fn decide(
        now: Option<&Self::State>,
        base: Option<&Self::State>,
        context: &CommandContext<'_>,
        command: &Self::Command,
    ) -> DecideResult<Self::Refuse> {
        F::decide(now, base, context, command)
    }
}

impl Kind {
    fn label(self) -> FeatureLabel {
        match self {
            Self::Post => FeatureLabel::Chat,
            Self::Counter | Self::Label => <Counter>::LABEL,
            Self::Silence => FeatureLabel::Personal,
        }
    }

    /// The entry that the rules cannot take.
    pub fn fact(self, id: Id, muted: AudienceId) -> Fact<Payload> {
        let counter = |op: u8, key: &[u8]| [&[op][..], &[0; 8], &[VALUE], key].concat();
        let label = self.label();
        match self {
            Self::Post => post(id, TEXT.into()),
            Self::Counter => Fact {
                id,
                item: Some(Key(id.0, label, personal::key((label, id.1)))),
                value: counter(0, &[]),
            },
            Self::Label => Fact {
                id,
                item: Some(Key(id.0, label, b"label".to_vec())),
                value: counter(3, b"label"),
            },
            Self::Silence => settings::silencing(id, muted),
        }
    }
}

impl Fault {
    /// A later entry of the same item, which the rules can take.
    pub fn after(self, first: &Fact<Payload>, id: Id) -> Fact<Payload> {
        let (item, label) = (first.item.clone(), self.kind.label());
        let value = match self.kind {
            Kind::Post => {
                return Fact {
                    id,
                    item,
                    value: lalia_proto::wire::encode(&ChatPayload::Reaction {
                        posted_time_ms: 0,
                        target: first.id.1,
                        emoji: "👍".into(),
                        desired: ReactionState::Present,
                    })
                    .unwrap(),
                };
            }
            Kind::Counter => {
                let key = personal::key((label, first.id.1));
                [&[1][..], &[0; 8], &[1], &key].concat()
            }
            Kind::Label => [&[3][..], &[0; 8], &[1], b"label"].concat(),
            Kind::Silence => return settings::unsilencing(id, first),
        };
        Fact { id, item, value }
    }

    /// Does that later entry replace the one that the rules cannot take?
    pub fn ends(self) -> bool {
        !self.reading && matches!(self.kind, Kind::Label | Kind::Silence)
    }

    pub fn ops(self) -> Vec<FeatureOps> {
        let faulty = match (self.kind, self.reading) {
            (Kind::Post, true) => FeatureOps::of::<Faulty<ChatFeature, true>>(),
            (Kind::Post, false) => FeatureOps::of::<Faulty<ChatFeature, false>>(),
            (Kind::Counter | Kind::Label, true) => FeatureOps::of::<Faulty<Counter, true>>(),
            (Kind::Counter | Kind::Label, false) => FeatureOps::of::<Faulty<Counter, false>>(),
            (Kind::Silence, true) => FeatureOps::of::<Faulty<PersonalFeature, true>>(),
            (Kind::Silence, false) => FeatureOps::of::<Faulty<PersonalFeature, false>>(),
        };
        let mut all = super::ops();
        let slot = all.iter_mut().find(|ops| ops.label == faulty.label);
        *slot.unwrap() = faulty;
        all
    }

    fn strikes(self, label: FeatureLabel, payload: &[u8]) -> bool {
        label == self.kind.label()
            && match self.kind {
                Kind::Post => ChatFeature::strikes(payload),
                Kind::Counter | Kind::Label => <Counter as Planted>::strikes(payload),
                Kind::Silence => PersonalFeature::strikes(payload),
            }
    }

    pub fn unread(self, label: FeatureLabel, payload: &[u8]) -> bool {
        self.reading && self.strikes(label, payload)
    }

    /// The items that cannot be folded, each with its place and its newest
    /// row. A later entry of the same writer in a Slot ends that.
    pub fn failed(self, tape: &Inputs, stamps: &BTreeMap<Id, i64>) -> BTreeMap<Key, (i64, u64)> {
        let mut failed = BTreeMap::new();
        if self.reading {
            return failed;
        }
        let numbers = tape.live_numbers();
        let label = self.kind.label();
        let entries: Vec<_> = of_feature(tape, label).collect();
        for &(id, key, payload) in &entries {
            let author = fixture_author(id.1.device);
            let creates = key.2 == personal::key((label, id.1));
            let of_item = || entries.iter().filter(|(_, k, _)| *k == key);
            let replaced = !creates
                && of_item().any(|(other, ..)| {
                    fixture_author(other.1.device) == author
                        && (stamps[other], other.1) > (stamps[&id], id.1)
                });
            if replaced || !self.strikes(label, payload) {
                continue;
            }
            let newest = of_item().map(|(id, ..)| (numbers[id], *id)).max().unwrap();
            let shown = if creates { id } else { newest.1 };
            failed.insert(key.clone(), (stamps[&shown], newest.0));
        }
        failed
    }
}

/// Take the items that failed out of the rows of one feature. They must be
/// what the core shows in their place.
pub fn split<'a>(
    items: impl Iterator<Item = &'a sql::Item>,
    wanted: &BTreeMap<Key, (i64, u64)>,
) -> Vec<&'a sql::Item> {
    let (failed, healthy): (Vec<_>, Vec<_>) = items.partition(|i| i.failed());
    let found: BTreeMap<_, _> = failed
        .iter()
        .map(|i| {
            assert_eq!((i.unread, i.stamp, i.time), (0, i.place, i.place));
            assert!(i.text.is_none() && i.parent.is_none());
            let key = Key(i.chat, i.feature, i.key.clone());
            (key, (i.place, i.changed))
        })
        .collect();
    assert_eq!(&found, wanted, "the items that a rule failed on");
    healthy
}

impl Kit {
    /// The device runs the given version from now on. Entries that it could
    /// not read before are new to it.
    pub fn switch(&mut self, p: &Peer, fault: Option<Fault>, chunk: usize) -> CoreConfig {
        let version = Version::of(p);
        self.learns(p, &version);
        let mut core = p.core.clone();
        core.view_version += 1;
        core.chunk_size = chunk;
        core.features = fault.map_or_else(super::ops, Fault::ops);
        core
    }

    /// The device refuses to write what it could not show, and saves nothing.
    pub async fn refuses(&self, p: &Peer, rooms: &[AudienceId], fact: &Fact<Payload>) {
        let (a, id) = fact.id;
        let version = Version::of(p);
        let read = || Device::read(&p.node, &version, self, None).saved;
        let count = |saved: &sql::Saved| (saved.nr, saved.entries.len(), saved.sent.len());
        let before = count(&read());
        let place = Place {
            key: None,
            peer: p,
            node: &p.node,
            a,
            rooms,
            shut: &[],
            version: &version,
            kit: self,
            by: Writer {
                author: fixture_author(id.device),
                now: p.now,
                id: Some(id),
                last: 0,
            },
        };
        let label = fact.item.as_ref().unwrap().1;
        let feature = self.features.iter().find(|f| f.ops().label == label);
        feature.unwrap().refuses(fact, place).await;
        assert_eq!(count(&read()), before, "a refused command was saved");
    }

    /// The setting that its owner has read up to this post.
    pub fn read_up_to(&self, at: Id, post: Id) -> Fact<Payload> {
        let payload = lalia_proto::wire::decode(&self.facts[&post].value).unwrap();
        let ChatPayload::Post { count: Some(n), .. } = payload else {
            panic!("a post without a count: {payload:?}")
        };
        seen(at, post.0, (post.1.device, n.now))
    }

    /// Does this device show the item of the entry as failed?
    pub fn fails(&self, p: &Peer, id: Id) -> bool {
        let device = Device::read(&p.node, &Version::of(p), self, None);
        let nr = device.tape.live_numbers()[&id];
        let item = self.facts[&id].item.as_ref();
        device.saved.items.iter().any(|i| {
            let status = i.status == ItemStatus::Failed;
            let row = i.own_row().is_some_and(|(_, at, _)| at == nr);
            status && (row || item == Some(&Key(i.chat, i.feature, i.key.clone())))
        })
    }
}
