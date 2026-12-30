//! §11. Feed each signed history to both the pure reducer and a real sync
//! store. The shared expectation uses exhaustive closure and whole products.
#[path = "support/sync_evidence.rs"]
#[allow(dead_code)]
mod evidence;
#[path = "support/sync_share_history.rs"]
mod history;
#[path = "support/sync_share_model.rs"]
mod model;
#[path = "support/sync_share_observe.rs"]
mod observe;
#[path = "support/sync_share_oracle.rs"]
mod oracle;
#[path = "support/sync_share_prefix.rs"]
mod prefix;
#[path = "../../test_common.rs"]
mod test_common;

use evidence::Trace;
use hegel::{TestCase, generators as gs};
use history::History;
use lalia_core::STORE_FORM;
use lalia_core::sync::{Confirmation, JobKind, Need, Position};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, KeyId, NetworkId};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::{
    CryptoError, PersistedKeyBook, PersistedSenderKey, SenderKeyEffect, SenderKeyState,
};
use lalia_proto::sync::Session;
use lalia_proto::trust::{self, Event, Readers, Trust};
use lalia_proto::wire::SignedEnvelope;
use model::{Device::*, Input::*, Room::*, *};
use prefix::{Boundary, Prefix};
use std::collections::{BTreeMap, BTreeSet};
use test_common::*;

#[test]
fn incompatible_layouts_are_refused_without_writing() {
    use lalia_core::sync::{Config, Limits};
    use lalia_core::{CoreConfig, CoreStore};
    use lalia_node::builtin_features;

    // Closed stores from 84a4729c, before-numbers from 0264c7482: open or
    // open_sync with these same ids, drain_checkpoints, drop. No DDL, marker
    // edits or file conversion.
    let mut trace = Trace::default();
    let dir = tempfile::tempdir().unwrap();
    let open = |path| {
        CoreStore::open(
            CoreConfig::persistent(path, builtin_features()),
            Config {
                network: NetworkId::from_bytes([67; 32]),
                service: DeviceId::from_bytes([250; 32]),
                local: DeviceId::from_bytes([1; 32]),
                limits: Limits::default(),
            },
        )
    };
    drop(open(dir.path().join("current")).unwrap());
    let older =
        format!("the store has the form 0 and not {STORE_FORM}: its conversion did not finish");
    for (name, original, reason) in [
        (
            "legacy",
            include_bytes!("fixtures/legacy.sqlite3").as_slice(),
            "incompatible store mode or identity",
        ),
        (
            "pre-recipient",
            include_bytes!("fixtures/pre-recipient.sqlite3").as_slice(),
            &older,
        ),
        (
            "before-numbers",
            include_bytes!("fixtures/before-numbers.sqlite3").as_slice(),
            &older,
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, original).unwrap();
        let error = open(path.clone()).err().expect("opened old layout");
        assert_eq!(error.to_string(), reason);
        assert!(std::fs::read(&path).unwrap() == original, "{name} changed");
        for suffix in ["-wal", "-shm", "-journal"] {
            assert!(!dir.path().join(format!("{name}{suffix}")).exists());
        }
        if name == "pre-recipient" {
            trace.observed(
                "SD",
                "share.mode",
                "preRecipient",
                "openSync",
                "preRecipient",
            );
        }
    }
    trace.emit("share-mode");
}

fn link(e: u8, d: u8) -> Wrap {
    Wrap::new(e, d, Key(W, 11), e * 10 + d)
}
fn personal() -> Head {
    Head::new()
        .with(2, Member(1))
        .with(4, Member(1))
        .with(5, Member(1))
        .with(6, Member(1))
}
fn permutations(edges: &mut [Wrap], at: usize, run: &mut impl FnMut(&[Wrap])) {
    if at == edges.len() {
        run(edges);
        return;
    }
    for i in at..edges.len() {
        edges.swap(i, at);
        permutations(edges, at + 1, run);
        edges.swap(i, at);
    }
}

#[test]
fn every_delivery_order_of_chain_diamond_and_cycle_with_tail() {
    let mut trace = Trace::default();
    for mut edges in [
        vec![link(W, 4), link(4, 5), link(5, 6)],
        vec![link(W, 4), link(W, 5), link(4, 6), link(5, 6)],
        vec![link(4, 5), link(5, 4), link(5, 6)],
        vec![link(W, 4), link(4, 5), link(5, 4), link(5, 6)],
        vec![link(4, W), link(4, 5), link(5, 6)],
    ] {
        let mut final_sets = None;
        permutations(&mut edges, 0, &mut |order| {
            let mut h = History::new(&mut trace);
            h.step(Roster(personal()));
            h.drain();
            for &w in order {
                h.step(Receive(Personal, vec![w], 2));
            }
            let actual = h.seen.stored[&Personal].clone();
            assert_eq!(&actual, final_sets.get_or_insert(actual.clone()));
            h.drain();
        });
    }
    for reverse in [false, true] {
        let mut h = History::new(&mut trace);
        h.step(Roster(personal()));
        h.step(Receive(Personal, vec![link(4, 5), link(5, 4)], 2));
        let mut batch = vec![link(W, 4), link(5, 6)];
        if reverse {
            batch.reverse();
        }
        h.step(Receive(Personal, batch, 2));
        h.step(Reopen);
        h.drain();
    }
    trace.emit("share-orders");
}

#[test]
fn a_tail_longer_than_sixteen_reappears_on_exact_repair() {
    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    let chain: Vec<_> = DEVICES.into_iter().filter(|&d| d != FIDO).collect();
    let head = chain
        .iter()
        .fold(Head::new(), |head, &d| head.with(d, Member(1)));
    h.step(Roster(head));
    h.drain();
    let mut edges: Vec<_> = chain
        .windows(2)
        .map(|pair| link(pair[0], pair[1]))
        .collect();
    let first = edges.remove(0);
    edges.reverse();
    h.step(Receive(Personal, edges, 2));
    h.step(Receive(Personal, vec![first], 2));
    assert_eq!(h.seen.stored[&Personal].eligible.len(), chain.len());
    h.step(Damage(Personal, first));
    h.step(Reopen);
    assert_eq!(h.seen.stored[&Personal].eligible, BTreeSet::from([id(W)]));
    h.step(Receive(Personal, vec![first], 2));
    h.drain();
    trace.emit("share-long-chain");
}

#[test]
fn the_last_bridge_can_disappear_unless_local_work_already_ran() {
    let mut trace = Trace::default();
    for run in [false, true] {
        let mut h = History::new(&mut trace);
        h.step(Roster(personal()));
        h.step(Join(Direct, W));
        h.drain();
        let bridge = link(4, 6);
        let other = link(5, 6);
        h.step(Receive(Personal, vec![link(W, 4), link(W, 5)], 2));
        h.drain();
        h.step(Receive(Personal, vec![bridge], 2));
        h.step(Receive(Personal, vec![bridge], 2));
        h.drain();
        h.step(Click(Personal, 6)); // Must not pin the derived path.
        h.step(Receive(Personal, vec![other], 2));
        h.step(Damage(Personal, other));
        h.drain();
        h.step(Damage(Personal, other));
        h.step(Install(vec![(Personal, Key(W, 12), true)]));
        if run {
            h.step(Share(Personal));
        }
        h.fail(Damage(Personal, bridge));
        h.step(Damage(Personal, bridge));
        assert_eq!(h.seen.stored[&Personal].waiting.contains(&id(6)), !run);
        h.step(Reopen);
        h.drain();
        h.step(Receive(Personal, vec![bridge], 2));
        h.drain();
    }
    trace.emit("share-bridges");
}

#[test]
fn only_committed_intermediate_heads_spend_approvals() {
    let mut trace = Trace::default();
    let first = Head::new().with(4, Member(1)).with(5, Member(1));
    let mut last = first.next().with(4, Approved(1, W));
    last.version = 8;
    for intermediate in [
        None,
        Some(first.next().revoke(4)),
        Some(first.next().with(4, Missing)),
    ] {
        let mut h = History::new(&mut trace);
        h.step(Roster(first.clone()));
        h.fail(Join(Direct, 2));
        h.step(Join(Direct, 2));
        h.step(Join(Direct, 2));
        h.drain();
        h.step(Click(Personal, 4));
        h.step(Click(Direct, 4));
        let old = link(W, 4);
        h.step(Receive(Direct, vec![old], 2));
        h.step(Install(vec![
            (Direct, Key(W, 11), false),
            (Direct, Key(W, 12), true),
            (Personal, Key(W, 12), true),
        ]));
        h.drain();
        h.fail(Roster(first.next().revoke(4)));
        let spent = intermediate.is_some();
        if let Some(changed) = intermediate {
            h.step(Roster(changed.clone()));
            h.step(Reopen);
            h.step(Click(Direct, 4));
            h.step(Roster(changed.next()));
        }
        h.step(Roster(last.clone()));
        h.step(Roster(last.clone()));
        h.step(Roster(first.next().revoke(4)));
        h.step(Reopen);
        h.step(Receive(Direct, vec![old], 2));
        h.step(Receive(Direct, vec![Wrap::new(2, 4, Key(2, 21), 71)], 2));
        assert_eq!(h.seen.stored[&Direct].waiting.contains(&id(4)), spent);
        if spent {
            h.step(Damage(Direct, old));
            h.step(Receive(Direct, vec![old], 2));
            h.step(Click(Personal, 4));
            h.step(Install(vec![
                (Direct, Key(2, 21), false),
                (Direct, Key(2, 22), false),
            ]));
            h.drain();
            h.fail(Click(Direct, 4));
            h.step(Reopen);
            h.step(Click(Direct, 4));
            h.step(Reopen);
            assert!(h.seen.missing[&Direct].contains(&Key(2, 22).need(4)));
            assert!(!h.seen.missing[&Direct].contains(&Key(2, 21).need(4)));
            h.fail(Share(Direct));
            h.step(Share(Direct));
            h.step(Click(Direct, 4));
            h.step(Damage(Direct, Wrap::new(2, 4, Key(2, 21), 71)));
            h.step(Damage(Direct, old));
            h.step(Roster(last.next().revoke(4)));
            h.step(Roster(last.next().next()));
            h.step(Click(Direct, 4));
        } else {
            h.stale_head(last.next().next().with(4, Missing), last.next());
        }
        h.drain();
    }
    trace.emit("share-heads");
}

#[test]
fn equal_version_winner_and_establishment_time() {
    let mut trace = Trace::default();
    for missing in [false, true] {
        let initial = Head::new().with(4, Member(2));
        let change = if missing {
            initial.next().with(4, Missing)
        } else {
            initial.next().revoke(4)
        };
        // Choose two signed, differently ordered heads by the specified tie
        // break before presenting either to a reducer.
        let hash = |h: &Head| *blake3::hash(&h.signed().payload).as_bytes();
        let variants = |head: Head| {
            (0..24).map(move |mut index| {
                let mut v = head.clone();
                for i in 0..4 {
                    v.order.swap(i, i + index % (4 - i));
                    index /= 4 - i;
                }
                v
            })
        };
        let loser = variants(initial.next()).max_by_key(&hash).unwrap();
        let winner = variants(change).min_by_key(&hash).unwrap();
        assert!(hash(&winner) < hash(&loser));
        let mut h = History::new(&mut trace);
        h.step(Roster(initial.clone()));
        h.step(Join(Direct, W));
        h.step(Roster(loser.clone()));
        h.step(Roster(winner));
        assert!(h.seen.spent(4));
        h.step(Roster(loser));
        let sole = initial.next().next().next().with(2, Missing);
        h.step(Roster(sole.clone()));
        h.step(Join(Direct, W));
        h.step(Join(Group, W));
        h.step(Reopen);
        assert!(!h.seen.saved(Group, 4));
        h.drain();
    }
    for (inactive, named) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut h = History::new(&mut trace);
        let mut head = Head::new().with(4, Member(2));
        if !named {
            head = head.unnamed();
        }
        if inactive {
            head = head.revoke(4);
        }
        h.step(Roster(head.clone()));
        h.step(Join(Direct, W));
        if inactive {
            h.step(LoseBody(Direct));
            h.step(Reopen);
        }
        h.step(Roster(head.next().with(4, Missing)));
        h.step(Join(Direct, 2));
        h.step(Join(Group, 2));
        // Without a first device neither of the two is confirmed, alone or not.
        assert_eq!(h.seen.saved(Direct, 2), named);
        assert_eq!(h.seen.saved(Group, 2), named);
        h.step(Roster(head.next().next().with(4, Approved(2, 2))));
        h.step(Reopen);
        h.step(Roster(h.m.head.next().with(2, Missing).with(4, Member(2))));
        h.step(Reopen);
        h.step(Roster(h.m.head.next().revoke(3)));
        h.drain();
    }
    trace.emit("share-establish");
}

#[test]
fn approvals_and_unspent_fido_beyond_a_returning_approver() {
    let mut trace = Trace::default();
    for via_click in [false, true] {
        let mut h = History::new(&mut trace);
        h.step(Roster(Head::new()));
        h.step(Join(Direct, W));
        h.step(Roster(
            h.m.head.next().with(4, Member(1)).with(5, Member(1)),
        ));
        h.drain();
        h.step(Roster(
            h.m.head
                .next()
                .with(W, Approved(1, 4))
                .with(5, Approved(1, 4)),
        ));
        h.step(Roster(h.m.head.next().with(5, Member(1))));
        h.step(Roster(
            h.m.head.next().with(W, Member(1)).with(4, Approved(1, W)),
        ));
        h.step(Roster(h.m.head.next().with(4, Member(1))));
        h.step(Roster(h.m.head.next().with(4, Approved(1, W))));
        h.step(Roster(
            h.m.head
                .next()
                .with(4, Approved(1, W))
                .revoke(4)
                .with(5, Approved(1, 4)),
        ));
        h.step(Roster(
            h.m.head.next().with(4, Member(1)).with(5, Member(1)),
        ));
        h.step(Roster(h.m.head.next().with(4, Approved(1, W))));
        h.step(Click(Direct, 4));
        h.step(Roster(
            h.m.head
                .next()
                .with(5, Approved(1, 4))
                .with(FIDO, Reader(4)),
        ));
        h.step(Reopen);
        h.drain();
        if via_click {
            h.step(Click(Direct, FIDO));
        } else {
            h.step(Receive(Direct, vec![link(2, FIDO)], 2));
        }
        h.step(Install(vec![(Direct, Key(W, 12), true)]));
        h.drain();
    }
    for by in [W, 4] {
        let mut h = History::new(&mut trace);
        h.step(Roster(Head::new()));
        h.step(Join(Direct, W));
        h.step(Roster(
            h.m.head.next().with(4, Member(1)).with(FIDO, Reader(by)),
        ));
        h.step(Reopen);
        h.drain();
    }
    trace.emit("share-approval");
}

#[test]
fn enrollment_warnings_keep_good_peers_and_cannot_create_a_path() {
    let mut trace = Trace::default();
    for (d, claim) in [(FIDO, Reader(8)), (5, Approved(1, 8)), (6, ApprovedLater)] {
        let mut h = History::new(&mut trace);
        h.step(Roster(Head::new()));
        h.step(Join(Direct, W));
        h.step(Roster(h.m.head.next().with(d, claim)));
        h.step(Reopen);
    }
    trace.emit("share-enrollment");
}

#[test]
fn a_wrong_key_cannot_occupy_a_real_key_id() {
    use lalia_proto::sender_keys::{SymmetricKey, seal_key_wrap};

    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    h.step(Roster(Head::new()));
    h.step(Join(Group, W));
    let trust = &h.seen.trust;
    let a = Group.a();
    // The third member shares the second member's key with the first.
    let key = Key(2, 11);
    let wrong = seal_key_wrap(
        &seed_sk(3),
        network(),
        a,
        id(key.0),
        key.k(),
        &SymmetricKey::from_bytes([12; 32]),
        id(W),
        seed_enc_pub(W),
        [13; 32],
    )
    .unwrap();
    assert!(trust.effective(&trust.control(a, &wrong).unwrap()));
    let mut receiver = SenderKeyState::new_device(seed_sk(W), seed_enc(W));
    let before = receiver.export_persisted_key_book();
    let effect = receiver.open_sync_wrap(trust, a, &wrong);
    assert_eq!(
        effect,
        SenderKeyEffect::Rejected(CryptoError::KeyIdCommitmentMismatch)
    );
    assert_eq!(receiver.export_persisted_key_book(), before);

    let right = Wrap::new(3, W, key, 14).signed(Group);
    assert_eq!(
        receiver.open_sync_wrap(trust, a, &right),
        SenderKeyEffect::KeyInstalled {
            audience_id: a,
            sender_device: id(key.0),
            key_id: key.k(),
        }
    );
    assert_eq!(*receiver.export_persisted_keys()[0].key_bytes, [key.1; 32]);
}

#[test]
fn old_private_keys_require_the_enrolled_device() {
    use lalia_proto::roster::{DeviceKind, RosterBody, sign_roster};
    use lalia_proto::sender_keys::open_key_wrap;

    let mut trace = Trace::default();
    let rooms = [(Direct, Key(W, 11)), (Group, Key(W, 12))];
    // The same enrollment, another key, another participant, an absent person.
    for (person, encryption, valid) in [(2, 2, true), (2, 7, false), (1, 2, false), (5, 2, false)] {
        let mut h = History::new(&mut trace);
        h.step(Roster(Head::new()));
        for (r, _) in rooms {
            h.step(Join(r, W));
        }
        h.step(Install(rooms.map(|(r, k)| (r, k, false)).into()));
        for (r, key) in rooms {
            assert!(h.seen.saved(r, 2));
            assert!(h.seen.missing[&r].contains(&key.need(2)));
        }

        // The service signs the new roster. Device 2's own proof stays the same.
        let mut next = h.m.head.next();
        let mut body: RosterBody = lalia_proto::wire::decode(&next.signed().payload).unwrap();
        let d = body
            .devices
            .iter_mut()
            .find(|d| d.device_id == id(2))
            .unwrap();
        let DeviceKind::MemberDevice {
            member_id, enc_key, ..
        } = &mut d.kind
        else {
            unreachable!()
        };
        *member_id = seed_member(person);
        *enc_key = seed_enc_pub(encryption);
        if !valid {
            next = next.with(2, Missing);
        }
        h.signed_roster(sign_roster(&seed_sk(SERVICE), &body).unwrap(), next);
        h.step(Reopen);

        let mut keys = SenderKeyState::new_device(seed_sk(W), seed_enc(W));
        keys.restore_persisted_key_book(h.seen.book.clone());
        for (r, key) in rooms {
            let need = key.need(2);
            assert_eq!(h.seen.missing[&r].contains(&need), valid);
            // Even a request left over from the first roster must be checked again.
            let wrap = keys.share_wrap(&h.seen.trust, r.a(), need, [key.1 + 10; 32]);
            if valid {
                let (_, opened) = open_key_wrap(&seed_enc(2), id(2), &wrap.unwrap()).unwrap();
                assert_eq!(opened.as_bytes(), &[key.1; 32]);
            } else {
                assert_eq!(wrap, Err(CryptoError::UnauthorizedWrapper));
            }
        }
    }
}

#[test]
fn historical_roles_and_inclusions_are_independent() {
    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    let base = Head::new()
        .with(4, Member(1))
        .with(5, Member(1))
        .with(6, Member(1))
        .with(7, Member(1))
        .with(8, Member(4));
    h.step(Roster(base));
    h.step(Join(Direct, W));
    h.step(Join(Group, W));
    let k = Key(6, 22);
    let rooms = [Direct, Personal, Channel];
    for r in rooms {
        h.step(Receive(r, vec![link(W, 5)], 7));
        h.step(Receive(r, vec![Wrap::new(5, 4, k, 73)], 7));
    }
    h.step(Install(rooms.map(|r| (r, k, false)).into()));
    h.step(Roster(h.m.head.next().revoke(6)));
    h.step(Roster(h.m.head.next().with(6, Missing)));
    h.step(Click(Personal, 7));
    h.step(Click(Direct, 7));
    h.drain();
    h.step(Roster(h.m.head.next().with(6, Member(1)).revoke(6)));
    h.drain();
    h.step(Roster(h.m.head.next().with(6, Member(4))));
    h.drain();
    h.step(Roster(h.m.head.next().with(6, Member(1))));
    h.step(Click(Direct, 4));
    h.step(Roster(h.m.head.next().revoke(5)));
    // A new charged control can enter only after the signer's recount.
    h.metadata();
    h.step(Receive(Direct, vec![Wrap::new(5, 7, k, 74)], 2));
    let historical = Key(2, 33);
    h.step(Receive(Direct, vec![Wrap::new(5, W, historical, 75)], 2));
    h.step(Install(vec![(Direct, historical, false)]));
    // A wrap by a revoked device covers nothing until the device is back.
    assert!(h.seen.missing[&Direct].contains(&historical.need(W)));
    h.step(Roster(h.m.head.next().with(5, Member(1))));
    h.metadata();
    assert!(!h.seen.missing[&Direct].contains(&historical.need(W)));
    h.drain();
    h.step(Roster(h.m.head.next().with(5, Missing)));
    h.step(Reopen);
    assert!(h.seen.missing[&Direct].contains(&historical.need(W)));
    h.step(Share(Direct));
    h.metadata();
    h.step(Roster(h.m.head.next().with(5, Member(1)).revoke(5)));
    h.metadata();
    let another = Key(2, 34);
    h.step(Receive(Direct, vec![Wrap::new(5, W, another, 76)], 2));
    h.step(Install(vec![(Direct, another, false)]));
    assert!(h.seen.missing[&Direct].contains(&another.need(W)));
    h.step(Roster(h.m.head.next().with(5, Member(1))));
    h.metadata();
    h.drain();
    h.step(Roster(h.m.head.next().with(5, Blind)));
    assert!(h.seen.missing[&Direct].contains(&another.need(W)));
    h.drain();
    h.step(Roster(h.m.head.next().with(5, Member(1)).revoke(5)));
    h.step(Receive(Group, vec![link(2, 4)], 2));
    h.step(Install(vec![(Group, Key(W, 13), true)]));
    h.step(Depart(2));
    h.step(Reopen);
    h.metadata();
    h.step(Receive(Group, vec![link(2, 7)], 7));
    h.drain();
    // A device added after 2 left still gets the key of its old posts.
    let past = Key(2, 35);
    h.step(Install(vec![(Group, past, false)]));
    h.step(Roster(h.m.head.next().with(10, Approved(1, W))));
    h.step(Click(Group, 10));
    h.drain();
    assert!(h.m.left.is_some() && !h.m.reads(Group, 2) && h.m.reads(Group, 10));
    assert!(
        h.m.effective(Group)
            .any(|(_, w)| (w.by, w.key, w.to) == (W, past, 10))
    );
    // A leaver's wraps still cover. Its revocation ends that, although the
    // device loses no right with it.
    let own = Key(2, 36);
    h.step(Receive(Group, vec![Wrap::new(2, W, own, 77)], 7));
    h.step(Install(vec![(Group, own, false)]));
    h.drain();
    assert!(
        h.m.covering(Group)
            .all(|(_, w)| (w.by, w.key, w.to) != (W, own, W))
    );
    h.step(Roster(h.m.head.next().revoke(2)));
    assert!(h.seen.missing[&Group].contains(&own.need(W)));
    h.metadata();
    h.drain();
    trace.emit("share-roles");
}

#[test]
fn rights_before_repeat_and_rotation_only_on_reader_loss() {
    let mut trace = Trace::default();
    for blind in [false, true] {
        let mut h = History::new(&mut trace);
        h.step(Roster(
            Head::new()
                .with(4, Member(1))
                .with(5, Member(1))
                .with(6, Bridge)
                .with(7, Blind)
                .with(8, Member(4)),
        ));
        h.step(Join(Direct, 2));
        h.drain();
        let keys = vec![
            (Direct, Key(W, 11), true),
            (Personal, Key(W, 11), true),
            (Channel, Key(W, 11), true),
        ];
        h.step(Install(keys.clone()));
        h.drain();
        h.step(Install(keys));
        h.step(Click(Direct, 4));
        h.drain();
        h.step(Roster(h.m.head.next().with(3, Member(2))));
        h.fail(Roster(h.m.head.next().with(5, Missing)));
        h.step(Roster(h.m.head.next().with(5, Missing)));
        h.step(Reopen);
        h.step(Roster(h.m.head.next().with(5, Member(1))));
        h.drain();
        h.step(Install(vec![(Direct, Key(2, 43), false)]));
        let lost = if blind {
            h.m.head.next().with(W, Blind)
        } else {
            h.m.head.next().revoke(W)
        };
        h.step(Roster(lost));
        h.step(Click(Direct, 4));
        h.step(Click(Direct, 5));
        h.drain();
        h.step(Roster(h.m.head.next().with(W, Member(1))));
        h.step(Click(Direct, 4));
        h.drain();
    }
    trace.emit("share-rights");
}

#[test]
fn each_coordinate_matters_and_obsolete_pages_cannot_publish_a_prefix() {
    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    h.step(Roster(Head::new().with(4, Member(1)).with(8, Member(4))));
    h.step(Join(Direct, 2));
    h.step(Join(Group, W));
    h.drain();
    let k = Key(W, 11);
    h.step(Install(vec![
        (Direct, k, true),
        (Direct, Key(W, 12), false),
        (Direct, Key(2, 11), false),
    ]));
    for (r, w) in [
        (Direct, Wrap::new(2, 2, k, 41)),
        (Direct, Wrap::new(2, W, Key(2, 11), 42)),
        (Direct, Wrap::new(2, W, Key(W, 12), 43)),
        (Group, Wrap::new(2, W, k, 44)),
        (Direct, Wrap::new(8, W, k, 45)),
    ] {
        h.step(Receive(r, vec![w], 2));
        assert!(h.seen.missing[&Direct].contains(&k.need(W)));
    }
    h.stale_share(Direct, Roster(h.m.head.next()));
    h.stale_share(Direct, Install(vec![(Group, k, true)]));
    h.stale_share(
        Direct,
        Receive(Direct, vec![Wrap::new(2, 4, Key(2, 13), 46)], 2),
    );
    let missing: Vec<_> = h.m.owed(Direct).into_values().collect();
    let (d, key) = missing[missing.len() / 2];
    let peer = Wrap::new(2, d, key, 47);
    h.stale_share(Direct, Receive(Direct, vec![peer], 2));
    h.fail(Share(Direct));
    h.step(Reopen);
    h.drain();
    h.step(Damage(Direct, peer));
    h.step(Share(Direct));
    h.step(Receive(Direct, vec![peer], 2));
    h.step(Receive(Direct, vec![peer], 2));
    h.drain();
    trace.emit("share-pages");
}

#[test]
fn wrong_outputs_leave_the_same_stage_committable() {
    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    h.step(Roster(Head::new()));
    h.drain();
    h.step(Install(vec![
        (Channel, Key(W, 11), true),
        (Channel, Key(W, 12), false),
    ]));
    h.wrong_outputs();
    h.step(Reopen);
    h.drain();
    trace.emit("share-wrong-outputs");
}

fn choose<T: Copy>(tc: &TestCase, values: &[T]) -> T {
    values[tc.draw(gs::integers::<usize>().max_value(values.len() - 1))]
}

#[test]
fn first_page_at_each_output_boundary() {
    let mut trace = Trace::default();
    for total in [0usize, 1, 255, 256, 257] {
        let mut h = History::paged(&mut trace, Personal);
        h.step(Roster(personal()));
        h.drain();
        // Only W is reached. Use two senders with overlapping key ids
        // and one existing cover so even the zero case has a product.
        let keys: Vec<_> = (0..=255)
            .flat_map(|k| [Key(4, k), Key(5, k)])
            .take(total + 1)
            .map(|k| (Personal, k, false))
            .collect();
        h.step(Receive(Personal, vec![Wrap::new(2, W, keys[0].1, 75)], 2));
        h.step(Install(keys));
        h.bound(Personal, total);
    }
    trace.emit("share-bounds");
}

#[test]
fn pages_cross_keys_senders_and_readers_exclusively() {
    let mut trace = Trace::default();
    for same_reader in [false, true] {
        let mut h = History::paged(&mut trace, Channel);
        let head = if same_reader {
            Head::new().with(4, Member(4))
        } else {
            Head::new().with(4, Member(1))
        };
        h.step(Roster(head));
        h.drain();
        let mut senders = [2, 3, 4];
        senders.sort_by_key(|&s| id(s));
        let mut keys = Vec::new();
        let counts = if same_reader {
            [127, 130, 128]
        } else {
            [128, 64, 64]
        };
        for (s, count) in senders.into_iter().zip(counts) {
            keys.extend((0..=255).take(count).map(|k| (Channel, Key(s, k), false)));
        }
        // With two readers the first cut splits a sender and the
        // second falls between senders. With three it splits readers.
        h.step(Install(keys));
        assert_eq!(h.m.owed(Channel).len(), if same_reader { 770 } else { 768 });
        h.fail(Share(Channel));
        h.stale_share(Channel, Share(Channel));
        h.step(Reopen);
        h.step(Share(Channel));
        h.drain();
        if same_reader {
            h.step(Roster(h.m.head.next().with(4, Missing)));
            h.drain();
        }
    }
    trace.emit("share-product");
}

#[test]
fn one_probe_per_distinct_signer() {
    let mut trace = Trace::default();
    let key = Key(2, 25);
    let mut baseline = None;
    for (ids, signers) in [(1u16, 1u8), (1280, 1), (1, 3)] {
        let mut h = History::paged(&mut trace, Channel);
        h.step(Roster(
            Head::new()
                .with(4, Member(4))
                .with(5, Member(4))
                .with(6, Member(4)),
        ));
        h.drain();
        let batch: Vec<_> = (0..ids)
            .flat_map(|salt| {
                (4..4 + signers).map(move |by| Wrap {
                    by,
                    to: W,
                    key,
                    salt,
                })
            })
            .collect();
        for chunk in batch.chunks(256) {
            h.step(Receive(Channel, chunk.to_vec(), 2));
        }
        h.metadata();
        h.step(Install(vec![
            (Channel, key, false),
            (Channel, Key(2, 26), false),
        ]));
        let actual = &h.seen;
        assert_eq!(actual.roles.len(), batch.len());
        assert!(actual.roles.values().all(|&role| !role));
        let distinct = actual.signers.values().collect::<BTreeSet<_>>().len();
        let records = actual.roles.len();
        assert_eq!(distinct, usize::from(signers));
        assert!(actual.shares[&Channel].cursor.is_empty());
        let missing = actual.missing[&Channel].clone();
        assert!(missing.contains(&key.need(W)));
        let rows = actual.stage_rows[&Channel];
        h.step(Share(Channel));
        assert!(h.seen.shares.is_empty());
        assert!(
            missing
                .iter()
                .all(|&n| h.seen.covers.contains_key(&(Channel, n)))
        );
        let observed = (missing, rows, h.commit_rows);
        let (first, stage, commit) = baseline.get_or_insert_with(|| observed.clone());
        assert_eq!(&observed.0, first);
        let extra = u64::try_from(distinct - 1).unwrap();
        assert_eq!((rows, h.commit_rows), (*stage + extra, *commit + extra));
        let event = match (records, distinct) {
            (1, 1) => continue,
            (1001.., 1) => "duplicateRun",
            (3, 3) => "distinctSigners",
            _ => unreachable!(),
        };
        trace.observed("S", "share.bound", "queued", event, "staged");
    }
    trace.emit("share-probes");
}

#[derive(Clone, Copy, Debug)]
enum Interruption {
    Exhaust,
    LaterCover,
    Behind,
    Ahead,
    CoverAndPath,
    ClickReader,
    LoseCover,
    EarlierKey,
    LoseWrite,
}

fn signer_history(
    trace: &mut Trace,
    change: Interruption,
    prior_page: bool,
    probes: usize,
    outputs: u8,
    salt: u8,
) {
    use Interruption::*;
    let mut h = History::paged(trace, Direct);
    let mut pool: Vec<_> = DEVICES
        .into_iter()
        .filter(|&d| d > 3 && d != FIDO)
        .collect();
    pool.sort_by_key(|&d| id(d));
    let sender = pool.pop().unwrap();
    let behind = pool.remove(1);
    let ahead = pool.pop().unwrap();
    let at = pool[probes - 1];
    assert!(id(pool[0]) < id(behind) && id(behind) < id(at) && id(at) < id(ahead));
    let head = pool
        .iter()
        .fold(Head::new(), |head, &d| head.with(d, Member(4)))
        .with(sender, Member(1))
        .with(behind, Member(1))
        .with(ahead, Member(1));
    h.step(Roster(head));
    h.step(Join(Direct, 2));
    h.metadata();
    h.drain();
    let d = [W, 2].into_iter().min_by_key(|&x| id(x)).unwrap();
    assert_eq!(
        h.seen.stored[&Direct].eligible,
        BTreeSet::from([id(W), id(2)])
    );
    let mut tail: Vec<_> = (0..12).map(|k| Key(sender, k)).collect();
    tail.sort_by_key(|k| k.k());
    let earlier = tail.remove(0);
    let target = tail[0];
    let other = tail[1];
    let mut batch: Vec<_> = pool[..=probes]
        .iter()
        .map(|&e| Wrap::new(e, d, target, salt))
        .collect();
    if matches!(change, LaterCover) {
        batch.push(Wrap::new(ahead, d, target, salt));
    }
    if salt % 2 == 1 {
        batch.reverse();
    }
    h.step(Receive(Direct, batch, 2));
    // Skipped keys from listed outsiders and uncovered keys from `ahead`
    // each cost one row. Reserve one reader, the target and `probes`
    // signers. A preceding page consumes a reader and 998 skipped keys.
    let skip = 1000 - 2 - probes - usize::from(outputs) + if prior_page { 998 } else { 0 };
    let mut keys: Vec<_> = pool
        .iter()
        .flat_map(|&s| (0..=255).map(move |k| Key(s, k)))
        .take(skip)
        .chain((0..outputs).map(|k| Key(ahead, k)))
        .chain(tail)
        .map(|k| (Direct, k, false))
        .collect();
    if salt % 3 == 0 {
        keys.reverse();
    }
    h.step(Install(keys));
    if prior_page {
        assert!(h.seen.missing[&Direct].is_empty());
        h.step(Share(Direct));
        h.step(Reopen);
    }
    assert_eq!(h.seen.pages[&Direct].examined, 1000);
    assert_eq!(h.seen.missing[&Direct].len(), usize::from(outputs));
    assert!(h.seen.missing[&Direct].iter().all(|&n| n < target.need(d)));
    h.step(Share(Direct));
    assert_eq!(
        h.seen.shares[&Direct].partial_share().unwrap(),
        Some((target.need(d), id(at)))
    );
    h.step(Reopen);
    let extra = salt.wrapping_add(1);
    let cover = Wrap::new(2, d, other, extra);
    // Same signer, different signed id; coverage of a different tuple;
    // another audience. None may complete this tuple or restart the page.
    h.step(Receive(Direct, vec![Wrap::new(at, d, target, extra)], 2));
    h.step(Receive(Direct, vec![cover], 2));
    if !matches!(change, LoseCover) {
        h.step(Receive(Direct, vec![Wrap::new(W, d, other, extra)], 2));
    }
    h.step(Receive(Channel, vec![Wrap::new(2, d, target, extra)], 2));
    h.step(Install(vec![(Direct, target, false)]));
    match change {
        Exhaust | LaterCover => {
            assert_eq!(
                h.seen.missing[&Direct].contains(&target.need(d)),
                matches!(change, Exhaust)
            );
            h.fail(Share(Direct));
            h.step(Share(Direct));
            if matches!(change, Exhaust) {
                // Insert a new key behind the now-passed tuple as well.
                h.step(Install(vec![(Direct, earlier, false)]));
            }
        }
        Behind | Ahead | CoverAndPath => {
            let e = if matches!(change, Ahead) {
                ahead
            } else {
                behind
            };
            let mut batch = vec![Wrap::new(e, d, target, extra)];
            if matches!(change, CoverAndPath) {
                batch.push(Wrap::new(2, sender, target, extra));
            }
            h.step(Receive(Direct, batch, 2));
            assert!(!h.seen.missing[&Direct].contains(&target.need(d)));
        }
        ClickReader => h.step(Click(Direct, sender)),
        LoseCover => h.step(Damage(Direct, cover)),
        EarlierKey => h.step(Install(vec![(Direct, earlier, false)])),
        LoseWrite => h.step(Roster(h.m.head.next().revoke(W))),
    }
    h.drain();
}

#[test]
fn changes_on_both_sides_of_a_saved_signer() {
    use Interruption::*;
    let mut trace = Trace::default();
    for change in [
        Exhaust,
        LaterCover,
        Behind,
        Ahead,
        CoverAndPath,
        ClickReader,
        LoseCover,
        EarlierKey,
        LoseWrite,
    ] {
        let outputs = if matches!(change, Behind) { 255 } else { 0 };
        signer_history(
            &mut trace,
            change,
            matches!(change, LaterCover),
            2,
            outputs,
            67,
        );
    }
    trace.emit("share-signers");
}

#[test]
fn generated_signer_intervals() {
    use Interruption::*;
    evidence::histories("share-intervals", 6, |tc, trace| {
        signer_history(
            trace,
            choose(
                &tc,
                &[
                    Exhaust,
                    LaterCover,
                    Behind,
                    Ahead,
                    CoverAndPath,
                    ClickReader,
                    LoseCover,
                    EarlierKey,
                    LoseWrite,
                ],
            ),
            tc.draw(gs::booleans()),
            choose(&tc, &[2, 3, 4, 5]),
            choose(&tc, &[0, 1, 2, 7]),
            tc.draw(gs::integers::<u8>()),
        );
    });
}

/// A member who leaves one channel stays active and keeps every other chat.
/// The next message there needs a key that they do not get.
#[test]
fn a_member_who_leaves_one_channel_ends_its_key_only() {
    let mut trace = Trace::default();
    let mut h = History::new(&mut trace);
    let mut head = Head::new().with(8, Member(4));
    head.guest = true;
    h.step(Roster(head));
    let keys = [(Channel, Key(W, 11), true), (Bridged, Key(W, 12), true)];
    h.step(Install(keys.to_vec()));
    h.drain();
    let mut left = h.m.head.next();
    left.guest = false;
    h.step(Roster(left));
    assert!(h.m.head.active(8) && !h.m.reads(Channel, 8));
    let out = h.m.keys.iter().map(|(&(r, _), &out)| (r, out));
    assert!(out.eq([(Channel, false), (Bridged, true)]));
    h.step(Reopen);
    h.drain();
    // Back in and out again, before the wraps from their first absence are
    // counted. Until then no further one is saved.
    let wrap = |salt| Wrap::new(8, W, Key(8, 13), salt);
    h.step(Receive(Channel, vec![wrap(1)], 2));
    for guest in [true, false] {
        let mut head = h.m.head.next();
        head.guest = guest;
        h.step(Roster(head));
    }
    let late = Receive(Channel, vec![wrap(2), wrap(3)], 2);
    h.step(late.clone());
    assert_eq!(h.m.refused, BTreeSet::from([(Channel, 8, 2)]));
    h.step(Reopen);
    h.metadata();
    h.step(late);
    assert_eq!(h.m.wraps(Channel).filter(|(_, w)| w.by == 8).count(), 3);
    h.drain();
}

/// A copy of the store from before a removal still sends with a key that the
/// removed device has. Nothing here says so until a wrap for it is back.
#[test]
fn a_wrap_for_somebody_who_may_not_read_gives_the_key_up() {
    #[derive(Clone, Copy, PartialEq)]
    enum Other {
        Unlisted,
        Removed,
        /// Removed, back, and nobody here has confirmed it again.
        Back,
        /// Its person left the group and is still in the network.
        Left,
    }
    let owned = [["S", "share.outbound", "current", "wrapOfOther", "retired"]];
    evidence::owning("share-given", 32, &owned, |tc, trace| {
        let mut h = History::new(trace);
        let other = choose(
            &tc,
            &[Other::Unlisted, Other::Removed, Other::Back, Other::Left],
        );
        let r = if other == Other::Left {
            Group
        } else {
            choose(&tc, &[Channel, Direct, Group, Personal])
        };
        h.step(Roster(Head::new().with(7, Member(1)).with(8, Member(4))));
        if r.dm() {
            h.step(Join(r, 2));
        }
        let person = if r == Personal { 1 } else { 2 };
        let there = h.m.head.next().with(4, Member(person));
        let removed = there.next().revoke(4);
        if matches!(other, Other::Removed | Other::Back) {
            h.step(Roster(there));
            h.step(Roster(removed.clone()));
        }
        if other == Other::Back {
            h.step(Roster(removed.next().with(4, Member(person))));
        }
        let mut to = 4;
        if other == Other::Left {
            to = 2;
            h.step(Depart(to));
        }
        // The older key was given up at the removal. It says nothing.
        let (key, older) = (Key(W, 11), Key(W, 12));
        h.step(Install(vec![(r, key, true), (r, older, false)]));
        h.drain();
        // Anybody may have wrapped it, and nothing own need come back.
        let by = choose(&tc, &[W, if to == 2 { 3 } else { 2 }, 7]);
        let peer = 7;
        h.step(Receive(r, vec![Wrap::new(by, to, older, 1)], peer));
        h.step(Receive(r, vec![Wrap::new(by, 7, key, 2)], peer));
        assert!(h.m.keys[&(r, key)], "given up without need");
        let wrap = |by| Receive(r, vec![Wrap::new(by, to, key, 4)], peer);
        if tc.draw(gs::booleans()) {
            h.fail(wrap(by));
        }
        h.step(wrap(by));
        let mut told = true;
        if other == Other::Back {
            // It reads a channel again. In a private chat a friend may have
            // confirmed it, but whoever wraps it here must have done so here.
            told = r.private() && by == W;
            assert_eq!(h.m.keys[&(r, key)], !told);
            if by != W {
                // An own wrap for a right reader comes back, and with it a look
                // at all of them. That of the friend still says nothing.
                h.step(Receive(r, vec![Wrap::new(W, 7, key, 5)], peer));
                assert!(h.m.keys[&(r, key)], "given up for a friend's click");
            }
            h.step(wrap(W));
            told = r.private();
        }
        assert_eq!(h.m.keys[&(r, key)], !told);
        if other == Other::Unlisted {
            h.step(Roster(removed));
        }
        h.step(Reopen);
        h.metadata();
        h.drain();
    });
}

/// In a roster that never came here a device can have come and gone, or a
/// person can have been in one channel for a while. The second leaves no trace.
#[test]
fn a_missed_roster_gives_every_own_key_up() {
    let owned = [["S", "share.outbound", "current", "missedRoster", "retired"]];
    evidence::owning("share-missed", 32, &owned, |tc, trace| {
        let mut h = History::new(trace);
        let first = tc.draw(gs::integers::<u64>().min_value(1).max_value(3));
        let mut head = Head::new().with(7, Member(1)).with(8, Member(4));
        // The first roster of all follows on nothing.
        head.version = first;
        h.step(Roster(head));
        let dm = choose(&tc, &[Direct, Group]);
        h.step(Join(dm, 2));
        let rooms = [Channel, Bridged, Personal, dm];
        let keys = |from: u8| rooms.into_iter().zip(from..).map(|(r, k)| (r, Key(W, k)));
        for (from, missed) in [
            (11, tc.draw(gs::integers::<u64>().max_value(2))),
            (21, tc.draw(gs::integers::<u64>().max_value(2))),
        ] {
            h.step(Install(keys(from).map(|(r, k)| (r, k, true)).collect()));
            h.drain();
            let mut next = h.m.head.next();
            next.version += missed;
            if from == 11 && tc.draw(gs::booleans()) {
                next = next.with(4, Member(4)).revoke(4);
            }
            if tc.draw(gs::booleans()) {
                h.fail(Roster(next.clone()));
                assert!(keys(from).all(|key| h.m.keys[&key]));
            }
            h.step(Roster(next));
            assert!(keys(from).all(|key| h.m.keys[&key] == (missed == 0)));
            h.step(Reopen);
            // Only one key of a chat sends at a time.
            let mut last = h.m.head.next();
            last.version += 1;
            h.step(Roster(last));
        }
        h.metadata();
        h.drain();
    });
}

#[test]
fn mixed_signed_histories() {
    let owned = [
        ["S", "recount", "pending", "newWrap", "refused"],
        ["S", "recount", "pending", "counted", "asksAgain"],
        ["S", "recount", "counted", "offeredAgain", "saved"],
    ];
    evidence::owning("share-mixed", 64, &owned, |tc, trace| {
        let mut h = History::new(trace);
        // 2 and 7 remain valid contacts throughout. W and 7 share an
        // owner. Other devices may change owner, kind and listing.
        let mut head = Head::new().with(7, Member(1)).with(8, Member(4));
        if tc.draw(gs::booleans()) {
            head = head.unnamed();
        }
        for i in 1..usize::from(FIDO) {
            head.order
                .swap(i, tc.draw(gs::integers::<usize>().max_value(i)));
        }
        let kind = || {
            choose(
                &tc,
                &[
                    Member(1),
                    Member(2),
                    Member(3),
                    Member(4),
                    Approved(1, W),
                    Approved(2, 2),
                    Bridge,
                    Blind,
                    Missing,
                ],
            )
        };
        for d in [4, 5, 6] {
            head = head.with(d, kind());
            if tc.draw(gs::booleans()) {
                head = head.revoke(d);
            }
        }
        h.step(Roster(head));
        let first = choose(&tc, &[Direct, Group]);
        let second = if first == Direct { Group } else { Direct };
        h.step(Join(first, choose(&tc, &[W, 2, 7])));
        let late = tc.draw(gs::integers::<usize>().max_value(10));
        let turns = tc.draw(gs::integers::<usize>().min_value(14).max_value(25));
        for turn in 0..turns {
            if turn == late {
                h.step(Join(second, choose(&tc, &[W, 2, 7])));
            }
            let r = choose(
                &tc,
                &[
                    first,
                    Personal,
                    if turn >= late { second } else { first },
                    Channel,
                    Bridged,
                ],
            );
            let d = choose(&tc, &[4, 5, 6]);
            let peer = if r == Personal {
                7
            } else {
                choose(&tc, &[2, 7])
            };
            let key = || Key(choose(&tc, &[W, 2, 4, 7]), choose(&tc, &[11, 12, 13]));
            // While a signer's charges are counted again, nothing new by them
            // is saved. The guest gets there by writing before they leave.
            let mut signers: Vec<_> = h.m.recounts.iter().copied().collect();
            signers.retain(|&(r, by)| h.m.distrusted(r, by));
            if h.m.head.guest {
                signers.push((Channel, 8));
            }
            let input = match tc.draw(gs::integers::<u8>().max_value(14)) {
                0..=2 => {
                    let mut next = h.m.head.next().with(d, kind());
                    // Any person may get another first device or a new list.
                    let person = choose(&tc, &[1, 2, 3, 4]);
                    match tc.draw(gs::integers::<u8>().max_value(7)) {
                        0 => next.first.entry(person).or_default().push(d),
                        1 => _ = next.first.remove(&person),
                        _ => {}
                    }
                    if tc.draw(gs::booleans()) {
                        next = next.revoke(d);
                    }
                    // One channel also gains and loses a member who stays in
                    // the network. That must retire the key of that channel.
                    if tc.draw(gs::booleans()) {
                        next.guest = !next.guest;
                    }
                    Roster(next)
                }
                3 if r.private() => Click(r, d),
                4 | 5 => Install(vec![(r, key(), false)]),
                6 => Reopen,
                7 if h.seen.shares.contains_key(&r) => Share(r),
                8 if h.m.wraps(r).next().is_some() => Damage(
                    r,
                    choose(&tc, &h.m.wraps(r).map(|(_, w)| w).collect::<Vec<_>>()),
                ),
                9 if r.dm() => Join(r, peer),
                10 | 11 if !signers.is_empty() => {
                    let (r, by) = choose(&tc, &signers);
                    let salt = 100 + 3 * u8::try_from(turn).unwrap();
                    Receive(r, vec![Wrap::new(by, d, key(), salt)], 7)
                }
                _ => {
                    let n = tc.draw(gs::integers::<u8>().min_value(1).max_value(3));
                    let by = choose(&tc, &[W, 2, 7, 8]);
                    let k = key();
                    let batch = (0..n)
                        .map(|i| {
                            Wrap::new(
                                by,
                                if tc.draw(gs::booleans()) {
                                    d
                                } else {
                                    choose(&tc, &[W, 2, 4, 5, 7])
                                },
                                if tc.draw(gs::booleans()) { k } else { key() },
                                100 + 3 * u8::try_from(turn).unwrap() + i,
                            )
                        })
                        .collect();
                    Receive(r, batch, peer)
                }
            };
            if matches!(input, Roster(_) | Share(_) | Install(_) | Receive(..))
                && tc.draw(gs::integers::<u8>().max_value(6)) == 0
            {
                h.fail(input);
            } else {
                h.step(input);
            }
        }
        h.metadata();
        h.offer_again();
        h.step(Reopen);
        h.drain();
    });
}
