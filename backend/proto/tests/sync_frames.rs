//! Every sync frame survives the wire. The reducer histories send most kinds,
//! but only with the values their stores produce, never at the limits.
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::{
    AUDIENCE_TAG_CHANNEL, AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM, AudienceId, DeviceId,
    EntryHash, NetworkId,
};
use lalia_proto::link::{Capabilities, Frame, MAX_FRAME_BYTES, MAX_SENT_FRAME_BYTES};
use lalia_proto::sync::{
    Ack, Fingerprint, Head, Hour, Key, ListPage, Message, Network, Open, Outcome, Range,
    RecordBatch, Set, T,
};
use lalia_proto::trust::SyncScope;
use lalia_proto::wire::{EnvelopeFields, MAX_RECORD_BYTES, SignedEnvelope};
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decoder, Encoder};
use std::collections::BTreeSet;
use std::fmt::Debug;

/// The most devices a roster of maximum size can hold (see `Frame::encode`).
const MAX_DEVICES: usize = 6241;
/// Room for a future field on receive, less its key and length.
const MAX_EXTRA: usize = MAX_FRAME_BYTES - MAX_SENT_FRAME_BYTES - 12;

fn pick<V: Copy + Debug + Send + Sync>(tc: &TestCase, values: &[V]) -> V {
    tc.draw(gs::sampled_from(values))
}

/// Both sides of each length step of a CBOR integer, or any number.
fn number(tc: &TestCase, min: u64) -> u64 {
    let edges = [0, 23, 24, 255, 256, 65_535, 65_536, u64::MAX];
    if tc.draw(gs::booleans()) {
        pick(tc, &edges).max(min)
    } else {
        tc.draw(gs::integers::<u64>().min_value(min))
    }
}

fn size(tc: &TestCase, min: usize, max: usize) -> usize {
    if tc.draw(gs::booleans()) {
        pick(tc, &[min, max])
    } else {
        tc.draw(gs::integers::<usize>().min_value(min).max_value(max))
    }
}

/// Long pages take their contents from one drawn seed.
fn hash(tc: &TestCase) -> impl Fn(usize) -> [u8; 32] + use<> {
    let seed = tc.draw(gs::integers::<u64>());
    move |i| {
        let mut input = [0; 16];
        input[..8].copy_from_slice(&seed.to_be_bytes());
        input[8..].copy_from_slice(&(i as u64).to_be_bytes());
        blake3::hash(&input).into()
    }
}

fn bytes32(tc: &TestCase) -> [u8; 32] {
    let any = hash(tc)(0);
    pick(tc, &[[0; 32], [255; 32], any])
}

fn start(tc: &TestCase) -> [u8; 16] {
    *bytes32(tc).first_chunk().unwrap()
}

fn audience(tc: &TestCase, tags: &[u8]) -> AudienceId {
    let mut id = bytes32(tc);
    id[0] = pick(tc, tags);
    AudienceId::from_bytes(id)
}

fn dm(tc: &TestCase) -> AudienceId {
    audience(tc, &[AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM])
}

fn any_audience(tc: &TestCase) -> AudienceId {
    if tc.draw(gs::booleans()) {
        audience(tc, &[AUDIENCE_TAG_CHANNEL])
    } else {
        dm(tc)
    }
}

fn fingerprint(tc: &TestCase) -> Fingerprint {
    Fingerprint {
        count: number(tc, 0),
        digest: bytes32(tc),
    }
}

fn hour(tc: &TestCase) -> Hour {
    let (min, max) = (Hour::MIN.value(), Hour::MAX.value());
    let value = if tc.draw(gs::booleans()) {
        pick(tc, &[min, -1, 0, 1, max])
    } else {
        tc.draw(gs::integers::<i64>().min_value(min).max_value(max))
    };
    Hour::new(value).unwrap()
}

fn range(tc: &TestCase) -> Range {
    let set = pick(tc, &[Set::Membership, Set::Keys, Set::Entries]);
    let key = || {
        let id = EntryHash::from_bytes(bytes32(tc));
        match set {
            Set::Entries => Key::Entry(hour(tc), id),
            Set::Membership | Set::Keys => Key::Id(id),
        }
    };
    let mut ends = [key(), key()];
    ends.sort();
    let [lower, upper] = ends.map(|k| tc.draw(gs::booleans()).then_some(k));
    Range::new(set, lower, upper).unwrap()
}

/// One set per page, latest first.
fn keys(tc: &TestCase, min: usize) -> Vec<Key> {
    let n = size(tc, min, T);
    let id = hash(tc);
    let hours = tc
        .draw(gs::booleans())
        .then(|| [hour(tc), hour(tc), hour(tc)]);
    let keys: BTreeSet<_> = (0..n)
        .map(|i| {
            let id = EntryHash::from_bytes(id(i));
            hours.map_or(Key::Id(id), |h| Key::Entry(h[i % h.len()], id))
        })
        .collect();
    assert_eq!(keys.len(), n);
    keys.into_iter().rev().collect()
}

fn envelope(tc: &TestCase, len: usize) -> SignedEnvelope {
    let (signer, byte) = (bytes32(tc), tc.draw(gs::integers::<u8>()));
    let build = |payload: usize| {
        SignedEnvelope::from_fields(EnvelopeFields {
            domain: "lalia/test".into(),
            signer: DeviceId::from_bytes(signer),
            payload: ByteVec::from(vec![byte; payload]),
            signature: ByteArray::from([byte; 64]),
        })
        .unwrap()
    };
    // A longer payload also needs a longer length, so shrink to fit.
    let mut payload = len.saturating_sub(build(0).as_bytes().len());
    let mut env = build(payload);
    while env.as_bytes().len() > len && payload > 0 {
        payload -= 1;
        env = build(payload);
    }
    env
}

fn record(tc: &TestCase) -> SignedEnvelope {
    let len = size(tc, 0, MAX_RECORD_BYTES);
    envelope(tc, len)
}

/// A page full by count, a page full by size, or a short one.
fn records(tc: &TestCase) -> RecordBatch {
    let len = pick(tc, &[0, MAX_RECORD_BYTES / T, 4096, MAX_RECORD_BYTES]);
    let env = envelope(tc, len);
    let mut batch = RecordBatch::default();
    for _ in 0..size(tc, 1, T) {
        if !batch.push(&env).unwrap() {
            break;
        }
    }
    batch
}

fn list(tc: &TestCase) -> ListPage {
    let n = size(tc, 0, T);
    let id = hash(tc);
    let mut audiences: Vec<_> = (0..=n)
        .map(|i| {
            let mut id = id(i);
            id[0] = [AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM][i % 2];
            AudienceId::from_bytes(id)
        })
        .collect();
    audiences.sort();
    let previous = audiences.remove(0);
    ListPage {
        head: Head {
            version: number(tc, 0),
            hash: bytes32(tc),
        },
        generation: number(tc, 1),
        previous: tc.draw(gs::booleans()).then_some(previous),
        // Only the last page may be empty.
        last: audiences.is_empty() || tc.draw(gs::booleans()),
        audiences,
        partial: tc.draw(gs::booleans()),
    }
}

/// The place of each kind in `networks`. A new kind must be drawn there too.
fn network_kind(frame: &Network) -> usize {
    match frame {
        Network::Link(Frame::Hello { .. }) => 0,
        Network::Link(Frame::Presence { .. }) => 1,
        Network::Roster(_) => 2,
        Network::List(_) => 3,
        Network::Request(..) => 4,
        Network::Body(..) => 5,
        Network::Witness(..) => 6,
        Network::Want(..) => 7,
    }
}

fn networks(tc: &TestCase) -> [Network; 8] {
    let device = hash(tc);
    let capabilities = tc.draw(gs::booleans()).then(|| {
        let pairs: Vec<_> = (1..=size(tc, 0, 32))
            .map(|id| (u64::try_from(id).unwrap(), number(tc, 1)))
            .collect();
        let raw = minicbor::to_vec(&pairs).unwrap();
        let list = Capabilities::decode(&raw).unwrap();
        let keeps = pairs.iter().any(|&(id, rev)| id == 3 && rev > 0);
        assert_eq!(list.keeps_files(), keeps);
        for id in [Capabilities::LISTS, Capabilities::GROUPS] {
            for revision in [1, 2, u64::MAX] {
                assert_eq!(
                    list.supports(id, revision),
                    pairs.iter().any(|&(k, r)| k == id && r >= revision)
                );
            }
        }
        assert_eq!(list.encode(), raw);
        list
    });
    [
        Network::Link(Frame::Hello {
            network: NetworkId::from_bytes(bytes32(tc)),
            start: start(tc),
            version: number(tc, 0),
            body_hash: bytes32(tc),
            capabilities,
        }),
        Network::Link(Frame::Presence {
            start: start(tc),
            number: number(tc, 0),
            devices: (0..size(tc, 0, MAX_DEVICES))
                .map(|i| DeviceId::from_bytes(device(i)))
                .collect(),
            version: number(tc, 0),
            body_hash: bytes32(tc),
        }),
        Network::Roster(record(tc)),
        Network::List(list(tc)),
        Network::Request(dm(tc), number(tc, 1)),
        // The frame keeps both answers opaque.
        Network::Body(dm(tc), number(tc, 1), record(tc).as_bytes().to_vec()),
        Network::Witness(dm(tc), number(tc, 1), record(tc).as_bytes().to_vec()),
        Network::Want(any_audience(tc), number(tc, 1)),
    ]
}

/// The place of each kind in `messages`. A new kind must be drawn there too.
fn message_kind(message: &Message) -> usize {
    match message {
        Message::Open(_) => 0,
        Message::Select(..) => 1,
        Message::Equal => 2,
        Message::Split(_) => 3,
        Message::Difference(_) => 4,
        Message::Ids(_) => 5,
        Message::Request(_) => 6,
        Message::Records(_) => 7,
        Message::Superseded(_) => 8,
        Message::Ack(_) => 9,
        Message::End(_) => 10,
        Message::Scope(_) => 11,
        Message::Done { .. } => 12,
    }
}

fn messages(tc: &TestCase) -> [Message; 13] {
    let outcomes = [Outcome::Stored, Outcome::Superseded, Outcome::RefusedCap];
    let first = pick(tc, &[0, 1, 2]);
    let id = hash(tc);
    [
        Message::Open(Open {
            audience: any_audience(tc),
            opener: DeviceId::from_bytes(bytes32(tc)),
            start: start(tc),
            counter: number(tc, 1),
            covers: number(tc, 0),
        }),
        Message::Select(range(tc), fingerprint(tc)),
        Message::Equal,
        Message::Split([fingerprint(tc), fingerprint(tc)]),
        Message::Difference([tc.draw(gs::booleans()), tc.draw(gs::booleans())]),
        Message::Ids(keys(tc, 0)),
        Message::Request(keys(tc, 1)),
        Message::Records(records(tc)),
        Message::Superseded(EntryHash::from_bytes(bytes32(tc))),
        Message::Ack(
            (0..size(tc, 1, T))
                .map(|i| Ack {
                    id: EntryHash::from_bytes(id(i)),
                    outcome: outcomes[(first + i) % outcomes.len()],
                })
                .collect(),
        ),
        Message::End(range(tc)),
        Message::Scope(pick(tc, &[SyncScope::Controls, SyncScope::Full])),
        Message::Done {
            complete: tc.draw(gs::booleans()),
        },
    ]
}

/// Append one field to a map, keeping every other byte.
fn extend_map(map: &[u8], key: u64, value: &[u8]) -> Vec<u8> {
    let mut d = Decoder::new(map);
    let n = d.map().unwrap().unwrap();
    let mut out = Encoder::new(Vec::new());
    out.map(n + 1).unwrap();
    out.writer_mut().extend_from_slice(&map[d.position()..]);
    out.u64(key).unwrap().bytes(value).unwrap();
    out.into_writer()
}

/// The frame a later version would send: one more field in the header map
/// or, where the body is also a map, in that one.
fn extend(raw: &[u8], in_body: bool, key: u64, value: &[u8]) -> Vec<u8> {
    let cbor = &raw[4..];
    // The body is the last field of the header.
    let mut d = Decoder::new(cbor);
    let mut body = 0;
    for _ in 0..d.map().unwrap().unwrap() {
        d.skip().unwrap();
        body = d.position();
        d.skip().unwrap();
    }
    let map = Decoder::new(&cbor[body..]).datatype().unwrap() == minicbor::data::Type::Map;
    let cbor = if in_body && map {
        [&cbor[..body], &extend_map(&cbor[body..], key, value)].concat()
    } else {
        extend_map(cbor, key, value)
    };
    let len = u32::try_from(cbor.len()).unwrap();
    [&len.to_be_bytes(), cbor.as_slice()].concat()
}

macro_rules! round_trip {
    ($tc:expr, $type:ty, $frame:expr) => {{
        let (tc, frame) = ($tc, $frame);
        let raw = frame.encode().unwrap();
        assert!(raw.len() <= MAX_SENT_FRAME_BYTES);
        let decoded = <$type>::decode(&raw).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded.encode().unwrap(), raw);

        let key = number(tc, 64);
        let value = vec![0xff; size(tc, 0, MAX_EXTRA)];
        let extended = extend(&raw, tc.draw(gs::booleans()), key, &value);
        assert_eq!(<$type>::decode(&extended).unwrap(), frame);
    }};
}

#[hegel::test]
fn every_frame_round_trips_and_ignores_new_fields(tc: TestCase) {
    for (i, frame) in networks(&tc).into_iter().enumerate() {
        assert_eq!(network_kind(&frame), i);
        if let Network::Link(Frame::Hello { .. }) = &frame {
            check_declaration(frame.clone());
        }
        round_trip!(&tc, Network, frame);
    }
    for (i, message) in messages(&tc).into_iter().enumerate() {
        assert_eq!(message_kind(&message), i);
        round_trip!(&tc, Message, message);
    }
}

fn check_declaration(mut frame: Network) {
    let mut app = frame.clone();
    let Network::Link(Frame::Hello { capabilities, .. }) = &mut app else {
        unreachable!()
    };
    *capabilities = Some(Capabilities::lists());
    let raw = app.encode().unwrap();
    assert!(raw.ends_with(&[5, 0x81, 0x82, 1, 1]));
    assert_eq!(Network::decode(&raw).unwrap(), app);
    assert!(!Capabilities::lists().supports(Capabilities::DATED, 1));
    let Network::Link(Frame::Hello { capabilities, .. }) = &mut app else {
        unreachable!()
    };
    *capabilities = Some(Capabilities::lists_and_dates());
    let raw = app.encode().unwrap();
    assert!(raw.ends_with(&[5, 0x82, 0x82, 1, 1, 0x82, 5, 1]));
    assert_eq!(Network::decode(&raw).unwrap(), app);
    let Network::Link(Frame::Hello { capabilities, .. }) = &mut frame else {
        unreachable!()
    };
    *capabilities = Some(Capabilities::house());
    let mut raw = frame.encode().unwrap();
    assert_eq!(Network::decode(&raw).unwrap(), frame);
    assert!(raw.ends_with(&[5, 0x81, 0x82, 3, 1]));
    for (revision, keeps) in [(0, false), (2, true)] {
        let list = Capabilities::decode(&[0x81, 0x82, 3, revision]).unwrap();
        assert_eq!(list.keeps_files(), keeps);
    }
    raw.truncate(raw.len() - 4);
    let Network::Link(Frame::Hello { capabilities, .. }) = &mut frame else {
        unreachable!()
    };
    *capabilities = None;
    let long: Vec<_> = (0..32).map(|i| (u64::MAX - i, u64::MAX)).collect();
    let many: Vec<_> = (0..33).map(|i| (i, 1)).collect();
    for bad in [
        vec![0x82, 0x82, 3, 1, 0x82, 3, 2],
        vec![0x81, 0x83, 3, 1, 0],
        vec![0x81, 0x82, 3, 0xf5],
        minicbor::to_vec(long).unwrap(),
        minicbor::to_vec(many).unwrap(),
    ] {
        let mut extended = raw.clone();
        extended.extend(bad);
        let len = u32::try_from(extended.len() - 4).unwrap();
        extended[..4].copy_from_slice(&len.to_be_bytes());
        assert_eq!(Network::decode(&extended).unwrap(), frame);
    }
}
