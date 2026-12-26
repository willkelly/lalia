//! Signed membership histories. As in trust_history, select the minimum
//! over arrivals since the last current damage, including after restore.
use super::*;
use common::{seed_enc, seed_enc_pub};
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::ids::MemberId;
use lalia_proto::roster::sign_principal_approval;
use lalia_proto::sender_keys::{
    SenderKeyEffect, SenderKeyIgnoreReason, SenderKeyState, SymmetricKey, open_key_wrap,
    seal_key_wrap,
};
use lalia_proto::trust::{Change, Event as Input, Rights};

type Slot = (DeviceId, Option<MemberId>);
type Owners = [Option<MemberId>; 3];

fn owners(moving: Option<u8>) -> Owners {
    [
        Some(seed_member(1)),
        Some(seed_member(2)),
        moving.map(seed_member),
    ]
}

fn builder(version: u64, moving: Option<u8>) -> TestRosterBuilder {
    let b = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(SEEDS[0], 1, true)
        .member(2, Role::Member, true)
        .device(SEEDS[1], 2, true);
    match moving {
        Some(p) => b.device(SEEDS[2], p, true),
        None => b,
    }
}

struct Arrival {
    envelope: SignedEnvelope,
    id: EntryHash,
}

#[derive(Default)]
struct Log {
    saved: bool,
    // An empty interval survives only for a damaged left.
    intervals: BTreeMap<Slot, Vec<Arrival>>,
    retired: Vec<(Slot, EntryHash)>,
}

impl Log {
    fn winner(&self, slot: Slot) -> Option<&Arrival> {
        self.intervals.get(&slot)?.iter().min_by_key(|r| r.id)
    }

    fn available(&self, people: Owners) -> bool {
        people
            .iter()
            .enumerate()
            .any(|(i, p)| p.is_some() && self.winner((DEVICES[i], None)).is_some())
    }

    fn departed(&self, people: Owners) -> [bool; 3] {
        people.map(|person| {
            person.is_some()
                && people.iter().zip(DEVICES.iter()).any(|(&owner, &d)| {
                    owner == person && self.intervals.contains_key(&(d, person))
                })
        })
    }

    fn check(&self, t: &Trust, body: &DmBody, people: Owners) {
        let a = body.id();
        assert_eq!(t.body(a), self.saved.then_some(body));
        let departed = self.departed(people);
        let available = self.available(people);
        assert_eq!(t.witness(a).is_some(), available);
        assert_eq!(
            t.needs_attestation(a),
            self.saved && self.winner((DEVICES[0], None)).is_none()
        );
        for (i, owner) in people.into_iter().enumerate() {
            let d = DEVICES[i];
            assert_eq!(t.roster().device_owner(d), owner);
            for p in [None, Some(seed_member(1)), Some(seed_member(2))] {
                assert_eq!(
                    t.membership_winner(a, d, p),
                    self.winner((d, p)).map(|r| r.id)
                );
            }
            let rights = if !available || owner.is_none() {
                Rights::default()
            } else if departed[i] {
                Rights {
                    syncs: SyncScope::Controls,
                    ..Rights::default()
                }
            } else {
                Rights {
                    reads: true,
                    writes: true,
                    syncs: SyncScope::Full,
                }
            };
            assert_eq!(t.rights(d, a), rights);
        }
    }

    fn restore(&self, t: &mut Trust, body: &DmBody) {
        let controls = self.intervals.keys().filter_map(|&slot| {
            self.winner(slot)
                .map(|r| SignedEnvelope::from_bytes(r.envelope.as_bytes()).unwrap())
        });
        let marks = self
            .intervals
            .iter()
            .filter_map(|(&(s, p), rows)| rows.is_empty().then_some((s, p?)));
        t.restore_dm(body.id(), body.clone(), controls, marks)
            .unwrap();
    }
}

// No public mark iterator. With a sole listed device of the signed
// person in an available DM, its scope tells its mark from an empty slot.
// Never infer a mark from a sibling's departure or the expected log.
fn register(t: &Trust, a: AudienceId, (s, p): Slot) -> Option<&'static str> {
    if t.membership_winner(a, s, p).is_some() {
        return Some("intact");
    }
    if p.is_none() {
        return Some("absent");
    }
    let roster = t.roster();
    if roster.device_owner(s) != p
        || roster
            .known_devices()
            .into_iter()
            .any(|d| d != s && roster.device_owner(d) == p)
    {
        return None;
    }
    match t.rights(s, a).syncs {
        SyncScope::Full => Some("absent"),
        SyncScope::Controls => Some("mark"),
        SyncScope::None => None,
    }
}

enum Turn {
    Offer(Slot, Box<Arrival>),
    Damage(Slot, EntryHash),
    Restore,
    Head(Option<u8>),
}

fn draw(tc: &TestCase, a: AudienceId, log: &Log, people: Owners) -> Turn {
    if !log.saved {
        let envelope = sign_attestation(&seed_sk(SEEDS[0]), a).unwrap();
        return Turn::Offer(
            (DEVICES[0], None),
            Box::new(Arrival {
                id: record_id(&envelope),
                envelope,
            }),
        );
    }
    let current: Vec<_> = log
        .intervals
        .keys()
        .filter_map(|&slot| log.winner(slot).map(|r| (slot, r.id)))
        .collect();
    let stale: Vec<_> = log
        .retired
        .iter()
        .copied()
        .filter(|&(slot, id)| log.winner(slot).is_some_and(|r| r.id != id))
        .collect();
    match tc.draw(gs::integers::<u8>().max_value(11)) {
        0 => return Turn::Restore,
        1 | 2 => return Turn::Head(pick(tc, &[None, Some(1), Some(2)])),
        3 if !stale.is_empty() => {
            let (slot, id) = pick(tc, &stale);
            return Turn::Damage(slot, id);
        }
        4 | 5 if !current.is_empty() => {
            let (slot, id) = pick(tc, &current);
            return Turn::Damage(slot, id);
        }
        _ => {}
    }
    let i = if people[2].is_some() {
        pick(tc, &[0usize, 1, 2, 2])
    } else {
        pick(tc, &[0, 1])
    };
    let s = DEVICES[i];
    let key = seed_sk(SEEDS[i]);
    let (p, envelope) = if tc.draw(gs::integers::<u8>().max_value(4)) == 0 {
        (None, sign_attestation(&key, a).unwrap())
    } else {
        let person = people[i].unwrap();
        let p = if person == seed_member(1) { 1 } else { 2 };
        let n = tc.draw(gs::integers::<u64>().max_value(8));
        let left = common::signed_left(SEEDS[i], a, p, (n > 0).then_some(n));
        (Some(person), left)
    };
    Turn::Offer(
        (s, p),
        Box::new(Arrival {
            id: record_id(&envelope),
            envelope,
        }),
    )
}

fn update(
    trace: &mut Trace,
    t: &mut Trust,
    body: &DmBody,
    log: &mut Log,
    people: Owners,
    turn: Turn,
) {
    let a = body.id();
    let old = t.clone();
    let before = log.departed(people);
    let available = log.available(people);
    let (slot, replaced, offered, input) = match turn {
        Turn::Offer(slot, row) => {
            let id = row.id;
            let replaced = log.winner(slot).map(|r| r.id);
            let input = if log.saved {
                Input::DmControl {
                    audience: a,
                    envelope: row.envelope.clone(),
                }
            } else {
                log.saved = true;
                Input::Introduce {
                    audience: a,
                    body: body.clone(),
                    attestation: row.envelope.clone(),
                    source: Source::Local,
                }
            };
            log.intervals.entry(slot).or_default().push(*row);
            (slot, replaced, Some(id), input)
        }
        Turn::Damage(slot @ (signer, person), record) => {
            let current = log.winner(slot).unwrap().id;
            if current == record {
                if person.is_some() {
                    log.intervals.get_mut(&slot).unwrap().clear();
                } else {
                    log.intervals.remove(&slot);
                }
            }
            (
                slot,
                Some(current),
                None,
                Input::Damage {
                    audience: a,
                    signer,
                    person,
                    record,
                },
            )
        }
        Turn::Head(_) | Turn::Restore => unreachable!(),
    };
    let incumbent = old.membership_winner(a, slot.0, slot.1);
    assert_eq!(incumbent, replaced);
    let record = log.winner(slot).map(|r| r.id);
    let after = log.departed(people);
    let expected = if replaced != record {
        if let Some(id) = replaced {
            log.retired.push((slot, id));
        }
        Change::Dm {
            audience: a,
            record,
            replaced,
            availability_changed: available != log.available(people),
            departure_changed: before != after,
        }
    } else if offered.is_some() && offered != record {
        Change::Superseded {
            winner: record.unwrap(),
        }
    } else {
        Change::Unchanged
    };
    let event = match (offered, incumbent) {
        (Some(_), None) => "valid",
        (Some(id), Some(x)) if x == id => "equal",
        (Some(id), Some(x)) if x < id => "loser",
        (Some(_), Some(_)) => "lower",
        (None, _) if matches!(&input, Input::Damage { record, .. } if Some(*record) != incumbent) => {
            "staleDamage"
        }
        (None, _) if slot.1.is_some() => "damageLeft",
        (None, _) => "damageWitness",
    };
    assert_eq!(trust::step_mut(t, input), Ok(expected));
    assert_eq!(t.membership_winner(a, slot.0, slot.1), record);
    if replaced == record {
        assert_eq!(*t, old);
    }
    if let (Some(b), Some(e)) = (register(&old, a, slot), register(t, a, slot)) {
        trace.observed("R", "register", b, event, e);
    }
}

#[test]
fn signed_membership_histories() {
    evidence::histories("register", 100, |tc, trace| {
        let base = u32::from(tc.draw(gs::integers::<u16>()));
        let rooms = [group(base), group(base + 1), group(base + 2)];
        let mut logs = rooms.each_ref().map(|_| Log::default());
        let mut people = owners(Some(1));
        let mut head = builder(1, Some(1)).sign();
        let mut t = Trust::new(network(), seed_dev(250), DEVICES[0]);
        trust::step_mut(&mut t, Input::Roster(head.clone())).unwrap();
        let focus = pick(&tc, &[0usize, 1, 2]);
        for version in 2..tc.draw(gs::integers::<u64>().min_value(36).max_value(64)) {
            let i = pick(&tc, &[focus, focus, 0, 1, 2]);
            let body = &rooms[i];
            match draw(&tc, body.id(), &logs[i], people) {
                Turn::Head(moving) => {
                    let old = t.clone();
                    head = builder(version, moving).sign();
                    people = owners(moving);
                    let Change::Roster { added, dropped, .. } =
                        trust::step_mut(&mut t, Input::Roster(head.clone())).unwrap()
                    else {
                        panic!("missing roster change")
                    };
                    let listed = old.roster().is_known_device(DEVICES[2]);
                    assert_eq!(
                        added,
                        (!listed && moving.is_some())
                            .then_some(DEVICES[2])
                            .into_iter()
                            .collect()
                    );
                    assert_eq!(
                        dropped,
                        (listed && moving.is_none())
                            .then_some(DEVICES[2])
                            .into_iter()
                            .collect()
                    );
                    assert_eq!(t.roster().version(), version);
                    // The moving signer can stop speaking for either owner.
                    for a in rooms.iter().map(DmBody::id) {
                        for &d in &DEVICES[..2] {
                            let scope = |t: &Trust| t.rights(d, a).syncs;
                            if (scope(&old), scope(&t)) == (SyncScope::Controls, SyncScope::Full) {
                                trace.observed(
                                    "R",
                                    "presence",
                                    "left",
                                    "lostLastSigner",
                                    "present",
                                );
                            }
                        }
                    }
                }
                Turn::Restore => {
                    let mut restored = Trust::new(network(), seed_dev(250), DEVICES[0]);
                    trust::step_mut(&mut restored, Input::Roster(head.clone())).unwrap();
                    for (room, log) in rooms.iter().zip(&logs) {
                        let a = room.id();
                        if log.saved {
                            log.restore(&mut restored, room);
                            for &slot in log.intervals.keys() {
                                if register(&t, a, slot) == Some("mark") {
                                    assert_eq!(register(&restored, a, slot), Some("mark"));
                                    trace.observed("R", "register", "mark", "restore", "mark");
                                }
                            }
                        }
                    }
                    assert_eq!(restored, t);
                    t = restored;
                }
                action => update(trace, &mut t, body, &mut logs[i], people, action),
            }
            for (room, log) in rooms.iter().zip(&logs) {
                log.check(&t, room, people);
            }
        }
    });
}

// A complete pair and possession of a key are separate observations.
// Use one key per DM so an empty book for A and a repeated recovery of
// A's exact key can never be confused with another sender or DM.
#[test]
fn reader_keys_by_dm() {
    evidence::histories("reader_keys", 100, |tc, trace| {
        let local = DEVICES[0];
        let peer = DEVICES[3];
        let reader_key = seed_enc_pub(8);
        let person = seed_member(1);
        let reader = derive_fido2_reader_device_id(network(), person, reader_key);
        let mut b = builder(1, Some(2));
        b.devices.push(DeviceRecord {
            device_id: reader,
            kind: DeviceKind::Fido2Reader {
                member_id: person,
                enc_key: reader_key,
                provenance: sign_principal_approval(
                    &seed_sk(SEEDS[0]),
                    network(),
                    person,
                    reader,
                    reader_key,
                )
                .unwrap(),
            },
            active: true,
        });
        b.devices.push(DeviceRecord {
            device_id: peer,
            kind: DeviceKind::BlindPeer,
            active: true,
        });
        let mut t = Trust::new(network(), seed_dev(250), local);
        trust::step_mut(&mut t, Input::Roster(b.sign())).unwrap();
        assert_eq!(
            t.roster().pinned_fido2_reader(reader),
            Some((person, reader_key))
        );
        let head = Head::current(&t).unwrap();
        let mut k = keeper(local, &t);
        let handle = hello(&mut k, peer, START, head, &[]);
        let mut keys = SenderKeyState::new_device(seed_sk(SEEDS[0]), seed_enc(SEEDS[0]));
        let base = u32::from(tc.draw(gs::integers::<u16>()));
        let rooms = [group(base), group(base + 1), group(base + 2)];
        let mut pairs = rooms.each_ref().map(|body| Pair::new(&k, peer, body.id()));
        let mut started = [false; 3];
        let mut synced = [false; 3];
        let mut installed = [false; 3];
        let wraps = rooms.each_ref().map(|body| {
            let i = pick(&tc, &[1, 2]);
            let a = body.id();
            trust::step_mut(&mut t, introduction(body, i, peer)).unwrap();
            assert!(t.rights(reader, a).reads);
            let key = SymmetricKey::from_bytes(*blake3::hash(a.as_bytes()).as_bytes());
            let wrap = seal_key_wrap(
                &seed_sk(SEEDS[i]),
                network(),
                a,
                DEVICES[i],
                key.key_id(),
                &key,
                reader,
                reader_key,
                blake3::derive_key("lalia/test/reader-wrap", a.as_bytes()),
            )
            .unwrap();
            assert!(t.effective(&t.control(a, &wrap).unwrap()));
            let (opened, secret) = open_key_wrap(&seed_enc(8), reader, &wrap).unwrap();
            assert_eq!(
                (opened.audience_id, opened.sender_device, opened.key_id),
                (a, DEVICES[i], key.key_id())
            );
            assert_eq!(secret.as_bytes(), key.as_bytes());
            let device = seal_key_wrap(
                &seed_sk(SEEDS[i]),
                network(),
                a,
                DEVICES[i],
                key.key_id(),
                &key,
                local,
                seed_enc_pub(SEEDS[0]),
                blake3::derive_key("lalia/test/local-wrap", a.as_bytes()),
            )
            .unwrap();
            assert!(t.effective(&t.control(a, &device).unwrap()));
            (wrap, device, key)
        });
        let facts = Facts {
            keeper: &k,
            trust: &t,
            ready: Ok(true),
            cut: 1,
            observed: 0,
        };
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(12).max_value(28)) {
            let i = pick(&tc, &[0usize, 1, 2]);
            let a = rooms[i].id();
            let (wrap, device, key) = &wraps[i];
            let sender = wrap.signer;
            let id = key.key_id();
            let pair = &mut pairs[i];
            let binding = Binding {
                handle,
                id: Session {
                    peer,
                    audience: a,
                    start: START,
                    counter: 1,
                },
            };
            let before = keys.export_persisted_key_book();
            assert_eq!(keys.has_key(a, sender, id), installed[i]);
            assert_eq!(pair.in_sync(&k, &t), synced[i]);
            if !started[i] {
                let start = Start {
                    binding,
                    head,
                    cut: 1,
                    observed: 0,
                };
                let open = Open {
                    audience: a,
                    opener: local,
                    start: START,
                    counter: 1,
                    covers: 0,
                };
                assert_eq!(
                    pair.step(&facts, Event::Trigger),
                    [Effect::Open(start, open)]
                );
                started[i] = true;
            } else if !synced[i] && tc.draw(gs::booleans()) {
                let missing = !before.keys.iter().any(|r| r.audience_id == a);
                assert!(
                    pair.step(&facts, Event::Done(binding, SyncScope::Full, true))
                        .is_empty()
                );
                assert!(pair.in_sync(&k, &t));
                assert_eq!(keys.export_persisted_key_book(), before);
                synced[i] = true;
                if missing {
                    assert!(!keys.has_key(a, sender, id));
                    trace.observed(
                        "R",
                        "keys",
                        "unavailable",
                        "syncedWithoutKey",
                        "unavailable",
                    );
                }
            } else {
                let effect = keys.open_sync_wrap(&t, a, device);
                if installed[i] {
                    assert_eq!(
                        effect,
                        SenderKeyEffect::Ignored(SenderKeyIgnoreReason::KeyAlreadyInstalled(
                            a, sender, id
                        ))
                    );
                    assert_eq!(keys.export_persisted_key_book(), before);
                    trace.observed("R", "keys", "installed", "repeat", "present");
                } else {
                    assert_eq!(
                        effect,
                        SenderKeyEffect::KeyInstalled {
                            audience_id: a,
                            sender_device: sender,
                            key_id: id
                        }
                    );
                    assert!(keys.has_key(a, sender, id));
                    let saved = keys.export_persisted_keys();
                    assert_eq!(saved.len(), before.keys.len() + 1);
                    let row = saved.iter().find(|r| r.audience_id == a).unwrap();
                    assert_eq!((row.sender_device, row.key_id), (sender, id));
                    assert_eq!(&*row.key_bytes, key.as_bytes());
                    installed[i] = true;
                    trace.observed("R", "keys", "unavailable", "install", "installed");
                }
            }
            for (j, (env, _, key)) in wraps.iter().enumerate() {
                assert_eq!(
                    keys.has_key(rooms[j].id(), env.signer, key.key_id()),
                    installed[j]
                );
                assert_eq!(pairs[j].in_sync(&k, &t), synced[j]);
            }
        }
    });
}
