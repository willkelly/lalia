//! A push begins at the actual mutual Done. Both directions can have
//! records in flight. Compare each emitted batch to an independent scan
//! of the inclusion history and require the first unsent key next time.
use super::*;
use lalia_proto::ids::{EventId, KeyId, Nonce};
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sync::{Ack, Credit, Outcome, Push};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};

#[path = "sync_reducer_competing.rs"]
mod competing;
#[path = "sync_reducer_contact.rs"]
mod contact;
#[path = "sync_reducer_scripted_push.rs"]
mod scripted;

struct End {
    session: Session,
    push: Push,
    cursor: i64,
    local: DeviceId,
    full: bool,
    reader: bool,
}

fn endpoints(body: &DmBody, full: bool, cut: i64, trace: &mut Trace) -> [(End, Trust); 2] {
    let mut l = Side::new(0, body, !full, cut);
    let mut h = Side::new(1, body, !full, cut + 1);
    let witness = sign_attestation(&seed_sk(SEEDS[0]), body.id()).unwrap();
    equal(
        &mut l,
        &mut h,
        &[Range::whole(Set::Membership)],
        &[],
        &[Key::Id(record_id(&witness))],
        trace,
    );
    let scope = if full {
        SyncScope::Full
    } else {
        SyncScope::Controls
    };
    let frame = l.send(Message::Scope(scope), &[]);
    h.frame(frame, &[]);
    let keys = [Range::whole(Set::Keys)];
    let next: &[Range] = if full { &keys } else { &[] };
    let reply = h.send(Message::Scope(scope), next);
    l.frame(reply, next);
    if full {
        let entries = [Range::whole(Set::Entries)];
        equal(&mut l, &mut h, &keys, &entries, &[], trace);
        equal(&mut l, &mut h, &entries, &[], &[], trace);
    }
    let frame = l.send(Message::Done { complete: true }, &[]);
    h.frame(frame, &[]);
    let reply = h.send(Message::Done { complete: true }, &[]);
    l.frame(reply, &[]);
    let mut finish = |s: Side, local: usize| {
        s.check_completion(full, true);
        let Work::Complete(c) = s.work else {
            unreachable!()
        };
        trace.observed(
            "R",
            "qualify",
            "undecided",
            if full { "cleanReader" } else { "controls" },
            if c.full_cut.is_some() {
                "proof"
            } else {
                "noProof"
            },
        );
        (
            End {
                session: s.start.binding.id,
                push: c.push,
                cursor: s.start.cut,
                local: DEVICES[local],
                full,
                reader: full,
            },
            s.trust,
        )
    };
    [finish(l, 0), finish(h, 1)]
}

#[derive(Clone)]
struct Row {
    seq: i64,
    origin: Option<Session>,
    set: Set,
    key: Key,
    env: SignedEnvelope,
    outcome: Outcome,
}

fn entry(a: AudienceId, author: usize, n: i64, size: usize) -> (Key, SignedEnvelope) {
    let mut event = [0; 16];
    event[..8].copy_from_slice(&n.to_be_bytes());
    let hour = n % 9 - 4;
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&n.to_be_bytes());
    let body = EncryptedEntryBody {
        network_id: network(),
        audience_id: a,
        event_id: EventId::from_bytes(event),
        key_id: KeyId::from_bytes([SEEDS[author]; 16]),
        nonce: Nonce::from_bytes(nonce),
        ciphertext: vec![71; size].into(),
        blob_hash: None,
        feature: Some(FeatureLabel::Chat),
        author_seq: Some(u64::try_from(n).unwrap()),
        stream_id: None,
        hour: Some(hour),
    };
    let env = sign_encrypted_entry(&seed_sk(SEEDS[author]), &body).unwrap();
    (Key::Entry(Hour::new(hour).unwrap(), record_id(&env)), env)
}

fn control(a: AudienceId, author: usize, n: i64) -> (Key, SignedEnvelope) {
    let mut event = [0; 16];
    event[..8].copy_from_slice(&n.to_be_bytes());
    let env = sign_history_seal(
        &seed_sk(SEEDS[author]),
        &HistorySealBody {
            network_id: network(),
            audience_id: a,
            revoked_device: DEVICES[3],
            chunk_index: Some(0),
            sealed_entries: vec![(EventId::from_bytes(event), EntryHash::from_bytes([13; 32]))],
        },
    )
    .unwrap();
    (Key::Id(record_id(&env)), env)
}

fn cbor_header(n: usize) -> usize {
    match n {
        0..=23 => 1,
        24..=255 => 2,
        256..=65535 => 3,
        _ => 5,
    }
}

struct Flight {
    message: Message,
    sent: Vec<Row>,
    through: i64,
}

impl End {
    fn send(&mut self, rows: &[Row], high: i64, t: &mut Trace) -> Option<Flight> {
        assert!(self.push.ready());
        assert_eq!(self.push.cursor(), self.cursor);
        let mut sent: Vec<&Row> = vec![];
        let mut size = 0;
        let mut through = self.cursor;
        let mut end = Some(high);
        let mut skipped = false;
        for r in rows.iter().filter(|r| r.seq > self.cursor) {
            assert!(self.push.ready());
            let same = r.origin == Some(self.session);
            let due = !same && (self.full || r.set == Set::Membership);
            assert_eq!(self.push.due(r.origin, r.set), due);
            let n = r.env.as_bytes().len();
            let bytes = size + cbor_header(n) + n;
            let fits = sent.len() < 256
                && 8 + cbor_header(sent.len() + 1) + bytes <= 262_144 + 77
                && (sent.is_empty()
                    || (r.set != Set::Membership && sent[0].set != Set::Membership));
            let accepted = self
                .push
                .include(r.seq, r.origin, r.set, r.key, due.then_some(&r.env))
                .unwrap();
            assert_eq!(accepted, !due || fits);
            assert_eq!(self.push.cursor(), self.cursor);
            if !accepted {
                end = None;
                break;
            }
            through = r.seq;
            if due {
                size = bytes;
                sent.push(r);
            } else {
                skipped = true;
                assert!(self.push.ready());
                t.observed(
                    "R",
                    "push",
                    "ready",
                    if same {
                        "sameSession"
                    } else {
                        "controlsSkipData"
                    },
                    "ready",
                );
            }
        }
        let through = end.unwrap_or(through);
        assert!(self.push.ready());
        let msg = self.push.flush(end).unwrap();
        if sent.is_empty() {
            assert!(msg.is_none() && self.push.ready());
            self.cursor = high;
            assert_eq!(self.push.cursor(), self.cursor);
            t.observed(
                "R",
                "push",
                "ready",
                if skipped { "allSkipped" } else { "caughtUp" },
                "idle",
            );
            return None;
        }
        assert!(!self.push.ready());
        assert_eq!(self.push.cursor(), self.cursor);
        let message = msg.unwrap();
        let raw = message.encode().unwrap();
        assert_eq!(raw.len(), 8 + cbor_header(sent.len()) + size);
        let decoded = Message::decode(&raw).unwrap();
        assert_eq!(decoded, message);
        let Message::Records(batch) = &decoded else {
            panic!("expected records")
        };
        assert_eq!(batch.records().len(), sent.len());
        for (env, r) in batch.records().iter().zip(&sent) {
            assert_eq!(env.as_bytes(), r.env.as_bytes());
        }
        let mut emitted = BTreeSet::new();
        for r in &sent {
            emitted.insert(if r.origin.is_none() {
                "local"
            } else {
                "otherSession"
            });
        }
        match (sent.len(), sent[0].set) {
            (1, Set::Membership) if end.is_none() => {
                assert_eq!(batch.records().len(), 1);
                emitted.insert("membershipAlone");
            }
            (1, Set::Membership) => {}
            (1, _) if end.is_some() => {
                emitted.insert("singleton");
            }
            (1, _) => {}
            (256, _) => {
                emitted.insert("maximum");
            }
            _ => {
                emitted.insert("several");
            }
        }
        for event in emitted {
            t.observed("R", "push", "ready", event, "outstanding");
        }
        Some(Flight {
            message: decoded,
            sent: sent.into_iter().cloned().collect(),
            through,
        })
    }

    fn answer(&mut self, trust: &Trust, f: &Flight, commit: impl FnOnce(&[Row])) -> Vec<Ack> {
        let Message::Records(batch) = &f.message else {
            unreachable!()
        };
        let incoming = self.push.receive(trust, batch.clone()).unwrap();
        assert_eq!(incoming.batch, *batch);
        assert_eq!(incoming.membership, f.sent[0].set == Set::Membership);
        assert!(!self.push.ready());
        let outcomes: Vec<_> = f.sent.iter().map(|r| r.outcome).collect();
        commit(&f.sent);
        let response = self.push.committed(&outcomes).unwrap();
        assert!(!self.push.ready());
        let expected: Vec<_> = f
            .sent
            .iter()
            .map(|r| Ack {
                id: record_id(&r.env),
                outcome: r.outcome,
            })
            .collect();
        assert_eq!(response, Message::Ack(expected.clone()));
        let decoded = Message::decode(&response.encode().unwrap()).unwrap();
        assert_eq!(decoded, response);
        let Message::Ack(acks) = decoded else {
            unreachable!()
        };
        self.push.answered();
        acks
    }

    fn settle(&mut self, keeper: &Keeper, trust: &Trust, f: Flight, acks: &[Ack], t: &mut Trace) {
        assert!(!self.push.ready());
        assert_eq!(self.push.cursor(), self.cursor);
        assert_eq!(acks.len(), f.sent.len());
        for (ack, row) in acks.iter().zip(&f.sent) {
            assert_eq!((ack.id, ack.outcome), (record_id(&row.env), row.outcome));
        }
        let refused = f
            .sent
            .iter()
            .filter(|r| r.outcome == Outcome::RefusedCap)
            .count();
        let ids = f
            .sent
            .iter()
            .filter(|r| {
                self.reader
                    && r.set == Set::Entries
                    && r.env.signer == self.local
                    && r.outcome == Outcome::Stored
            })
            .map(|r| record_id(&r.env))
            .collect();
        assert_eq!(
            self.push.acknowledge(keeper, trust, acks),
            Ok(Credit {
                ids,
                refused: refused > 0
            })
        );
        self.cursor = f.through;
        assert_eq!(self.push.cursor(), self.cursor);
        assert!(self.push.ready());
        let event = if acks[0].outcome == Outcome::Superseded {
            assert_eq!(f.sent.len(), 1);
            assert_eq!(f.sent[0].set, Set::Membership);
            "superseded"
        } else if refused == 0 {
            "stored"
        } else if refused == f.sent.len() {
            "refused"
        } else {
            "mixedRefusal"
        };
        t.observed("R", "push", "outstanding", event, "ready");
    }

    fn backpressure(&mut self, pending: &Flight, next: &Row, t: &mut Trace) {
        assert!(next.seq > pending.through);
        assert!(self.push.due(next.origin, next.set));
        assert!(!self.push.ready());
        assert_eq!(self.push.cursor(), self.cursor);
        assert_eq!(
            self.push
                .include(next.seq, next.origin, next.set, next.key, Some(&next.env)),
            Err(Reason::Local)
        );
        assert!(!self.push.ready());
        assert_eq!(self.push.cursor(), self.cursor);
        t.observed("R", "push", "outstanding", "backpressure", "outstanding");
    }
}

#[test]
fn full_push_leaves_record_257_for_the_next_round() {
    let mut trace = Trace::default();
    let [(mut l, lt), (mut h, ht)] = endpoints(&group(256), true, 43, &mut trace);
    let k = keeper(DEVICES[0], &lt);
    let rows: Vec<_> = (1..=257)
        .map(|i| {
            let seq = l.cursor + i;
            let relayed = matches!(i, 1 | 256);
            let (key, env) = entry(l.session.audience, if relayed { 3 } else { 0 }, seq, 32);
            Row {
                seq,
                origin: relayed.then_some(Session {
                    peer: DEVICES[2],
                    ..l.session
                }),
                set: Set::Entries,
                key,
                env,
                outcome: if relayed {
                    Outcome::RefusedCap
                } else {
                    Outcome::Stored
                },
            }
        })
        .collect();
    let high = rows[256].seq;
    // The receiver has a pending charge recount for the relayed
    // signer. Commit every other original before handing off its Ack.
    let mut saved = BTreeMap::new();
    let mut commit = |batch: &[Row]| {
        for row in batch {
            if row.env.signer == DEVICES[3] {
                assert_eq!(row.outcome, Outcome::RefusedCap);
                assert!(!saved.contains_key(&row.key));
            } else {
                assert_eq!(row.outcome, Outcome::Stored);
                assert!(saved.insert(row.key, row.env.clone()).is_none());
            }
        }
    };
    let first = l.send(&rows, high, &mut trace).unwrap();
    assert_eq!(first.sent.len(), 256);
    assert_eq!(first.through, rows[255].seq);
    l.backpressure(&first, &rows[256], &mut trace);
    let replies = h.answer(&ht, &first, &mut commit);
    l.settle(&k, &lt, first, &replies, &mut trace);
    let last = l.send(&rows, high, &mut trace).unwrap();
    assert_eq!(last.sent.len(), 1);
    assert_eq!(last.sent[0].key, rows[256].key);
    let replies = h.answer(&ht, &last, commit);
    l.settle(&k, &lt, last, &replies, &mut trace);
    assert!(l.send(&rows, high, &mut trace).is_none());
    assert_eq!(saved.len(), 255);
    assert_eq!(saved[&rows[256].key], rows[256].env);
    trace.emit("push-limit");
}
