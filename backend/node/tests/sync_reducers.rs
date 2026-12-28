//! §2–§6. Exercise the public reducers with memory frames and store facts.
#[path = "../../test_common.rs"]
mod common;
#[path = "support/sync_reducer_discovery.rs"]
mod discovery;
#[path = "support/sync_evidence.rs"]
pub mod evidence;
#[path = "support/sync_reducer_pairs.rs"]
mod pairs;
#[path = "support/sync_peer_history.rs"]
mod peers;
#[path = "support/sync_reducer_register.rs"]
mod register;
#[path = "support/sync_reducer_retry.rs"]
mod retry;
#[path = "support/sync_reducer_walk.rs"]
mod walk;
#[path = "support/sync_reducer_writer.rs"]
mod writer;

use common::{TestRosterBuilder, seed_dev, seed_member, seed_sk};
use evidence::Trace;
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, NetworkId};
use lalia_proto::link::{Failure, Frame, Handle, Keeper};
use lalia_proto::roster::{DeviceKind, DeviceRecord, Role};
use lalia_proto::sync::pair::{Binding, Effect, Event, Facts, Pair, Reason, Stage, Start, State};
use lalia_proto::sync::{Head, Network, Open, Session};
use lalia_proto::trust::{self, DmBody, Source, SyncScope, Trust, sign_attestation};
use lalia_proto::wire::SignedEnvelope;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

fn pick<T: Copy>(tc: &TestCase, choices: &[T]) -> T {
    choices[tc.draw(gs::integers::<usize>().max_value(choices.len() - 1))]
}

fn network() -> NetworkId {
    NetworkId::from_bytes([61; 32])
}

// Put the same member on L for both holders. This lets recovery exercise
// simultaneous pairs with the very same session counter and different peers.
static SEEDS: LazyLock<[u8; 4]> = LazyLock::new(|| {
    let mut seeds = [1, 2, 3, 4];
    seeds.sort_by_key(|&s| seed_dev(s));
    seeds
});
static DEVICES: LazyLock<[DeviceId; 4]> = LazyLock::new(|| SEEDS.map(seed_dev));
const START: [u8; 16] = [42; 16];

fn roster(version: u64, holders: &[DeviceId]) -> (Head, SignedEnvelope) {
    let mut builder = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(SEEDS[0], 1, true)
        .member(2, Role::Member, true)
        .device(SEEDS[1], 2, true);
    for &device_id in holders {
        builder.devices.push(DeviceRecord {
            device_id,
            kind: DeviceKind::BlindPeer,
            active: true,
        });
    }
    let signed = builder.sign();
    let hash = *blake3::hash(&signed.payload).as_bytes();
    (Head { version, hash }, signed)
}

static INITIAL: LazyLock<(Head, SignedEnvelope)> = LazyLock::new(|| roster(1, &DEVICES[2..]));

fn trust_for(local: DeviceId) -> Trust {
    let mut t = Trust::new(network(), seed_dev(250), local);
    trust::step_mut(&mut t, trust::Event::Roster(INITIAL.1.clone())).unwrap();
    assert_eq!(Head::current(&t), Some(INITIAL.0));
    t
}

fn keeper(local: DeviceId, t: &Trust) -> Keeper {
    let mut k = Keeper::new(local, network(), START);
    assert!(k.configure(t.roster(), |_| true).is_empty());
    k
}

fn hello(
    k: &mut Keeper,
    peer: DeviceId,
    start: [u8; 16],
    head: Head,
    replaced: &[Handle],
) -> Handle {
    let h = k.incoming(peer).unwrap();
    k.quic_up(h, 0).unwrap();
    let frame = Frame::Hello {
        network: network(),
        start,
        version: head.version,
        body_hash: head.hash,
        capabilities: None,
    };
    assert_eq!(k.connected(h, &frame, 0).unwrap(), replaced);
    for &old in replaced {
        k.ended(old, 0, 0, Failure::StaleStart);
    }
    h
}

fn group(n: u32) -> DmBody {
    let mut nonce = [0; 32];
    nonce[..4].copy_from_slice(&n.to_be_bytes());
    DmBody::group(network(), vec![seed_member(1), seed_member(2)], nonce).unwrap()
}

fn record_id(env: &SignedEnvelope) -> EntryHash {
    let mut bytes = u64::try_from(env.domain.len())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(env.domain.as_bytes());
    bytes.extend_from_slice(env.signer.as_bytes());
    bytes.extend_from_slice(env.signature.as_ref());
    bytes.extend(u64::try_from(env.payload.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&env.payload);
    blake3::derive_key("lalia/entry-envelope-hash/v1", &bytes).into()
}

fn introduction(body: &DmBody, signer: usize, peer: DeviceId) -> trust::Event {
    trust::Event::Introduce {
        audience: body.id(),
        body: body.clone(),
        attestation: sign_attestation(&seed_sk(SEEDS[signer]), body.id()).unwrap(),
        source: Source::Peer(peer),
    }
}
