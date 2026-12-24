//! A test feature with no storage or window code. Each accepted operation
//! contributes a number. A label contributes once per writer, so adding
//! even one losing Slot to the fold is observable.
//!
//! With `ALONE` it is a feature of its own, without labels, that shows an
//! item also while its Create is not here.
use super::saved::{Aim, Who};
use super::*;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, ItemAim, ItemEntry, ItemRowView, WriteWho,
};

const CUT: u8 = 5;
const WRONG: u8 = 6;

fn written(cmd: &[u8], stamp: i64) -> Vec<u8> {
    let time = stamp.to_be_bytes();
    match cmd[0] {
        CUT => [&[1][..], &time].concat(),
        // Too short for the time of an operation. Only the model knows that
        // these bytes are one.
        WRONG => time.to_vec(),
        op => [&[op][..], &time, &cmd[9..]].concat(),
    }
}

pub struct Counter<
    const BROKEN_CREATE: bool = false,
    const PRIOR: bool = false,
    const ALONE: bool = false,
>;
pub type Alone = Counter<false, false, true>;

impl<const BROKEN_CREATE: bool, const PRIOR: bool, const ALONE: bool> FeatureDef
    for Counter<BROKEN_CREATE, PRIOR, ALONE>
{
    /// The time, once an entry gives one, the sum, and if the Create is here.
    type State = (Option<i64>, i64, bool);
    type Decoded = ();
    type Command = Vec<u8>;
    type Refuse = std::convert::Infallible;
    const LABEL: FeatureLabel = FeatureLabel::from_tag(if ALONE { 124 } else { 123 });
    const VIEW_VERSION: u32 = 1;
    const SHOWS_WITHOUT_CREATE: bool = ALONE;

    fn aim(bytes: &[u8]) -> (ItemAim, i64, ()) {
        let stamp = bytes
            .get(1..9)
            .map(|b| i64::from_be_bytes(b.try_into().unwrap()));
        let (Some(stamp), Some(key)) = (stamp, bytes.get(10..)) else {
            return (
                ItemAim::Damaged {
                    // A truncated operation can still include its time.
                    signed_time_ms: stamp,
                },
                // The device that writes it knows the time. It signs the
                // public hour with it, and nobody can read it here.
                stamp
                    .or_else(|| Some(i64::from_be_bytes(bytes.try_into().ok()?)))
                    .unwrap_or_default(),
                (),
            );
        };
        let aim = match bytes[0] {
            // The prior reader can read the time on an unknown increment.
            // Its other increments were all applied to the first counter.
            1 if PRIOR && bytes[9].is_multiple_of(2) => ItemAim::ForwardUnknown {
                signed_time_ms: Some(stamp),
            },
            1 if PRIOR => {
                ItemAim::On([seed_dev(1).as_bytes().as_slice(), seed_event(1).as_bytes()].concat())
            }
            0 => ItemAim::Create,
            1 | 2 => ItemAim::On(key.to_vec()),
            3 => ItemAim::Slot(key.to_vec()),
            _ => ItemAim::ForwardUnknown {
                signed_time_ms: None,
            },
        };
        (aim, stamp, ())
    }
    fn who(entry: &ItemEntry<'_>) -> WriteWho {
        if entry.payload.first() == Some(&2) {
            WriteWho::Creator
        } else {
            WriteWho::Anyone
        }
    }
    fn start(create: Option<&ItemEntry<'_>>) -> Option<Self::State> {
        assert!(
            !BROKEN_CREATE || create.is_none(),
            "synthetic Create fold panic"
        );
        Some(create.map_or((None, 0, false), |e| {
            (Some(e.stamp_ms), i64::from(e.payload[9]), true)
        }))
    }
    fn add((place, sum, _): &mut Self::State, entry: &ItemEntry<'_>) {
        if entry.payload[0] == 3 {
            *place = Some(entry.stamp_ms);
        }
        // Without a Create, the first change gives the time.
        place.get_or_insert(entry.stamp_ms);
        *sum += i64::from(entry.payload[9]);
    }
    fn show((place, sum, created): &Self::State, _: Option<AuthorId>) -> ItemRowView {
        let place = place.expect("an item without an entry");
        ItemRowView {
            status: ItemStatus::Shown,
            // The core must place the item, and must not count it while its
            // Create is not here.
            stamp: 0,
            time: place,
            after: None,
            unread: i64::from(!created),
            count: (!created).then_some(1),
            changed: 0,
            data: [place.to_be_bytes(), sum.to_be_bytes()].concat(),
            text: None,
        }
    }
    fn command_op(cmd: &Vec<u8>) -> &'static str {
        match cmd[0] {
            // An app with a fault cuts off a new counter after its time, or
            // writes something else in its place. Nobody can read these.
            0 | CUT | WRONG => "create",
            3 => "label",
            _ => "increment",
        }
    }
    fn command_target(cmd: &Vec<u8>) -> CommandTarget {
        let key = cmd[10..].to_vec();
        match cmd[0] {
            0 | CUT | WRONG => CommandTarget::New { draft_scope: key },
            3 => CommandTarget::Slot(key),
            _ => CommandTarget::Existing(key),
        }
    }
    fn command_fingerprint(cmd: &Vec<u8>) -> Result<Vec<u8>, Self::Refuse> {
        Ok(vec![cmd[0], cmd[9]])
    }
    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        context: &CommandContext,
        cmd: &Vec<u8>,
    ) -> DecideResult<Self::Refuse> {
        DecideResult::Write(written(cmd, context.stamp_ms))
    }
}

impl<const ALONE: bool> Generate for Counter<false, false, ALONE> {
    const OPERATIONS: &'static [&'static str] = if ALONE {
        &["create", "increment"]
    } else {
        &["create", "increment", "label"]
    };
    const EXAMPLES: Unassigned = Unassigned {
        future: &[4, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        absent: &[0xff],
        zero: &[1, 0, 0, 0, 0, 0, 0, 0, 0],
        zero_source: ZeroSource::Payload,
    };
    fn inputs(tc: &TestCase) -> Vec<Sample> {
        let root = MessageRef {
            device: seed_dev(1),
            event_id: seed_event(1),
        };
        let key = [root.device.as_bytes().as_slice(), root.event_id.as_bytes()].concat();
        let mut inputs = vec![];
        for (i, op) in [0, 1, 2, 2, 3, 3, 3, 3].into_iter().enumerate() {
            let writer = match i {
                0 | 1 | 2 | 4 | 5 => 1,
                3 | 6 => 2,
                _ => tc.draw(gs::integers::<u8>().min_value(1).max_value(2)),
            };
            let id = MessageRef {
                // The same person can contribute from two devices. In
                // particular a creator-only change and a Slot replacement
                // need not come from the original device.
                device: seed_dev(if matches!(i, 2 | 5) { 3 } else { writer }),
                event_id: seed_event(u64::try_from(i + 1).unwrap()),
            };
            let stamp = tc.draw(gs::integers::<u8>().max_value(2));
            let value = tc.draw(gs::integers::<u8>().min_value(1).max_value(9));
            let mut payload = vec![op];
            payload.extend(i64::from(stamp).to_be_bytes());
            payload.push(value);
            match op {
                0 => {}
                1 | 2 => payload.extend(&key),
                _ => payload.extend(b"label"),
            }
            let author = AuthorId::Member(seed_member(writer));
            inputs.push(Self::sample(id, author, payload));
        }
        inputs
    }
    fn sample(id: MessageRef, author: AuthorId, payload: Payload) -> Sample {
        let target = payload[10..].to_vec();
        let (operation, aim) = match payload[0] {
            0 | CUT | WRONG => ("create", Aim::Create(personal::key((Self::LABEL, id)))),
            1 => ("increment", Aim::On(target, Who::Anyone)),
            2 => ("increment", Aim::On(target, Who::Creator)),
            3 => ("label", Aim::Slot(target)),
            op => unreachable!("Counter has no operation {op}"),
        };
        let value = i64::from(payload[9]);
        let mut changed_content = payload.clone();
        changed_content[9] += 1;
        Sample {
            id,
            operation,
            author,
            stamp: i64::from_be_bytes(payload[1..9].try_into().unwrap()),
            aim,
            payload,
            changed_content,
            contribution: value,
            changed_contribution: value + 1,
        }
    }
    fn choose(mut pick: Pick, writer: DeviceId, items: Vec<MessageRef>) -> Payload {
        let op = [0, 1, 1, 2, 3][pick.next(if ALONE { 4 } else { 5 })];
        let value = u8::try_from(pick.next(9)).unwrap() + 1;
        let target = match op {
            1 | 2 => pick.target(items, writer),
            _ => None,
        };
        let (op, key) = match (op, target) {
            (3, _) => (3, b"label".to_vec()),
            (_, Some(id)) => (op, personal::key((Self::LABEL, id))),
            (_, None) => (0, Vec::new()),
        };
        let op = match (op, pick.next(4)) {
            (0, 1) => CUT,
            (0, 2) => WRONG,
            _ => op,
        };
        [&[op][..], &[0; 8], &[value], &key].concat()
    }
    fn on(key: &[u8], who: Who) -> Option<Payload> {
        let op = match who {
            Who::Anyone => 1,
            Who::Creator => 2,
        };
        Some([&[op][..], &[0; 8], &[1], key].concat())
    }
    const NEVER: &'static [(&'static str, &'static str)] = [
        ("command:deleted", "a counter cannot be deleted"),
        (
            "command:creator",
            "a counter ignores the change of another writer",
        ),
        ("fold:slot", "this one has no labels"),
    ]
    .split_at(if ALONE { 3 } else { 2 })
    .0;
    fn value(place: i64, values: impl Iterator<Item = i64>) -> Vec<u8> {
        [place.to_be_bytes(), values.sum::<i64>().to_be_bytes()].concat()
    }
    fn place(data: &[u8]) -> i64 {
        i64::from_be_bytes(data[..8].try_into().unwrap())
    }
    fn stamped(payload: &[u8], stamp: i64) -> Vec<u8> {
        written(payload, stamp)
    }
    fn damaged_at(payload: &[u8]) -> Option<i64> {
        const HOUR: i64 = 3_600_000;
        let time = |bytes: &[u8]| Some(i64::from_be_bytes(bytes.try_into().ok()?));
        match payload.len() {
            10.. => None,
            9 => time(&payload[1..]),
            8 => time(payload).map(|time| time.div_euclid(HOUR) * HOUR),
            _ => Some(0),
        }
    }
    fn asked(payload: &[u8]) -> Payload {
        let op = match payload.len() {
            10.. => return payload.to_vec(),
            9 => CUT,
            _ => WRONG,
        };
        [&[op][..], &[0; 9]].concat()
    }
}
