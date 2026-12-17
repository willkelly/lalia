//! General schedules and per-account answers travel through a relay, outside chat.
use super::{Peer, Profile, SAFE, chain, current_peer, online, pairing};
use lalia_core::{
    Envelope, GENERAL_CHAT as GENERAL,
    history::{Id, channel::General},
    signed::{self, SigningKey},
};
use serde_json::{Value, json};
use std::{fs, io::Write, thread};

fn calendar(action: Value) -> Value {
    json!({"op":"calendar","action":action})
}

fn create(id: &str, title: &str, start: i64) -> Value {
    calendar(json!({"op":"create","chat":GENERAL,"id":id,"title":title,
        "start_ms":start,"end_ms":start + 1_800_000}))
}

fn edit(schedule: &str, revision: u64, title: &str, start: i64) -> Value {
    calendar(
        json!({"op":"edit","chat":GENERAL,"id":"meet","revision":revision,
        "schedule_id":schedule,"title":title,"start_ms":start,"end_ms":start + 1_800_000}),
    )
}

fn rsvp(schedule: &str, revision: u64, response: &str) -> Value {
    calendar(
        json!({"op":"rsvp","chat":GENERAL,"id":"meet","schedule_id":schedule,
                    "revision":revision,"response":response}),
    )
}

#[track_caller]
fn reject(peer: &mut Peer, mut command: Value) {
    let before = peer.view["calendar"].clone();
    peer.seq += 1;
    command["seq"] = peer.seq.into();
    writeln!(peer.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    // Peer::until accepts only file and network-wide errors.
    loop {
        peer.view = serde_json::from_str(&peer.updates.recv().unwrap()).unwrap();
        if !peer.view["seq"].is_null() {
            break;
        }
        assert!(peer.view["error"].is_null(), "{}", peer.view);
    }
    assert_eq!(peer.view["seq"], peer.seq);
    assert!(peer.view["error"].is_string(), "{}", peer.view);
    if command["op"] == "calendar" {
        assert!(peer.view["error_kind"].is_string(), "{}", peer.view);
    }
    assert!(peer.view["calendar_error"].is_null());
    assert_eq!(peer.view["calendar"], before);
    assert_eq!(peer.view["rows"], json!([]));
}

// The CLI only writes schedules it understands. Leave a newer writer's
// checkpoint for the real peer to recover and forward.
fn future_schedule(writer: &Profile) -> String {
    let roster = pairing::roster(writer);
    let grant = pairing::grant(&roster, writer);
    let signer = SigningKey::from_bytes(&pairing::secret(writer, "network.device"));
    let mut room = General::open(&roster).unwrap();
    let time = 1_800_000_000_000_i64;
    let message = Envelope {
        chat: GENERAL.into(),
        id: "calendar-future".into(),
        text: "calendar".into(),
        reply: None,
        ts: Some(time),
        extensions: Default::default(),
    };
    let operation = json!({"op":"schedule","id":"meet","details":{
        "title":"Private planning","start_ms":time,"end_ms":time + 1_800_000,
        "recurrence":{"weekdays":[1,3,5]}}});
    let body = serde_json::to_vec(&operation).unwrap();
    let inner = room
        .compose_calendar(&roster, &grant, &signer, &message, body)
        .unwrap();
    let event = room.stage(&roster, &inner, time).unwrap().id();
    let key = pairing::secret(writer, "network.archive");
    let record = checkpoint(&roster, &signer, &key, grant.device, event, time, &inner);
    fs::write(writer.dir.join("network.general.stream"), record).unwrap();
    hex::encode(event)
}

// The CLI's sealer is private. Encode one exact-roster deposit without
// a detached grant, as specified in doc/history.md (Sender epochs).
fn checkpoint(
    roster: &lalia_core::roster::Roster,
    signer: &SigningKey,
    key: &Id,
    device: Id,
    event: Id,
    time: i64,
    inner: &[u8],
) -> Vec<u8> {
    use lalia_core::signed::Value::{Array, Bytes, Map, Unsigned};
    use ring::{
        aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
        digest::{SHA256, digest},
        hkdf::{HKDF_SHA256, Salt},
    };

    let genesis = roster.pin().genesis;
    let controls = roster.tip();
    let secret = rand::random::<Id>();
    let content = rand::random::<Id>();
    let derive = |info: &[&[u8]]| {
        let mut out = [0; 32];
        Salt::new(HKDF_SHA256, &genesis)
            .extract(&secret)
            .expand(info, HKDF_SHA256)
            .unwrap()
            .fill(&mut out)
            .unwrap();
        out
    };
    let seal = |key: &Id, aad: &[&[u8]], data: &[u8]| {
        let cipher = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).unwrap());
        let nonce = rand::random::<[u8; 12]>();
        let mut body = data.to_vec();
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad.concat()),
                &mut body,
            )
            .unwrap();
        [nonce.as_slice(), &body].concat()
    };
    let post = seal(
        &content,
        &[b"lalia/general/post\0", &genesis, &event],
        inner,
    );
    let hash = digest(&SHA256, &post);
    let handle = derive(&[b"lalia/general/handle\0", &device, &controls]);
    let boxed = seal(
        &derive(&[b"lalia/general/box-key\0", &handle]),
        &[b"lalia/general/box\0", &genesis, &handle, hash.as_ref()],
        &[device, controls, event, content].concat(),
    );
    let header = signed::sign(
        "generalDeposit",
        &[
            Bytes(handle.to_vec()),
            Bytes(boxed),
            Bytes(hash.as_ref().to_vec()),
            Unsigned(post.len().try_into().unwrap()),
            Array(vec![]),
            Map(vec![]),
        ],
        &[signer],
    )
    .unwrap();
    let header_hash = digest(&SHA256, &header);
    let mut archive = seal(
        key,
        &[
            b"lalia/general/epoch\0",
            &genesis,
            &event,
            header_hash.as_ref(),
        ],
        &secret,
    );
    archive.extend(header);
    let wrap = seal(
        key,
        &[b"lalia/general/wrap\0", &genesis, &event, hash.as_ref()],
        &content,
    );
    let mut record = vec![10];
    record.extend(time.to_be_bytes());
    record.extend(event);
    record.extend(u16::try_from(archive.len()).unwrap().to_be_bytes());
    record.extend(archive);
    record.extend(wrap);
    record.extend(post);
    record
}

#[test]
fn unfamiliar_schedule_survives_delivery_restart_and_shared_archive() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    let event = future_schedule(&bob);
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        let organizer = account(&b).to_owned();
        let check = |peer: &Peer| {
            assert_eq!(peer.view["rows"], json!([]));
            assert_eq!(
                peer.view["calendar"],
                json!([{
                    "chat":GENERAL,"id":"meet","schedule_id":event,"revision":1,
                    "organizer":organizer,"mine":account(peer) == organizer,
                    "unsupported":true,"cancelled":false,"controls":[],"attendees":[],"rsvp":null
                }])
            );
        };
        check(&b);
        reject(&mut b, edit(&event, 1, "Replacement", 1800003600000));
        assert_eq!(b.view["error_kind"], "unsupported");
        let mut a = alice.start(scope);
        a.until(|s| s["calendar"][0]["schedule_id"] == event);
        check(&a);
        reject(&mut a, rsvp(&event, 1, "going"));
        assert_eq!(a.view["error_kind"], "unsupported");
        reject(
            &mut a,
            json!({"op":"displayed","chat":GENERAL,"event_id":event}),
        );
        a.stop();
        b.stop();

        let a = alice.start(scope);
        check(&a);
        a.stop();
        let share = root.path().join("share");
        let path = share.to_str().unwrap();
        alice.network(&["share-archive", path]);
        assert_eq!(
            carol.network(&["read-archive", path]),
            b"Recovered 1 missing General messages.\n"
        );
        let c = carol.start(scope);
        check(&c);
        c.stop();
    });
}

#[track_caller]
fn digest(value: &Value) -> &str {
    let id = value.as_str().unwrap();
    assert_eq!(id.len(), 64);
    assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    id
}

fn schedule(peer: &Peer) -> String {
    digest(&peer.view["calendar"][0]["schedule_id"]).to_owned()
}

fn account(peer: &Peer) -> &str {
    let endpoint = peer.view["local_endpoint"].as_str().unwrap();
    digest(&peer.view["network_names"][endpoint]["account"])
}

#[track_caller]
fn answers(peer: &Peer, schedule: &str, expected: &[(&str, &str)], reset: bool) {
    assert_eq!(peer.view["rows"], json!([]));
    let row = &peer.view["calendar"][0];
    assert_eq!(row["schedule_id"], schedule);
    let attendees = row["attendees"].as_array().unwrap();
    assert_eq!(attendees.len(), expected.len(), "{row}");
    for &(who, response) in expected {
        assert!(
            attendees
                .iter()
                .any(|a| a["account"] == who && a["response"] == response),
            "{row}"
        );
    }
    let local = expected.iter().find(|(who, _)| *who == account(peer));
    assert_eq!(row.get("rsvp"), Some(&json!(local.map(|a| a.1))));
    assert_eq!(row["rsvp_reset"] == true, reset, "{row}");
}

#[test]
fn concurrent_answers_follow_the_exact_general_schedule_across_restarts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut c = carol.start(scope);
        for peer in [&a, &c] {
            assert_eq!(peer.view["online"], false);
            assert_eq!(peer.view["calendar"], json!([]));
        }
        let create = |chat: &str| {
            calendar(json!({"op":"create","chat":chat,"id":"meet",
            "title":"Planning","start_ms":1800000000000_i64,"end_ms":1800001800000_i64}))
        };
        reject(&mut a, create(SAFE));
        a.send(create(GENERAL));
        c.send(calendar(
            json!({"op":"create","chat":GENERAL,"id":"meet","title":"Dinner",
            "start_ms":1800010000000_i64,"end_ms":1800013600000_i64}),
        ));
        let first = schedule(&a);
        let dinner = schedule(&c);
        assert_ne!(first, dinner);

        let mut b = bob.start(scope);
        let [aid, bid, cid] =
            [&a, &b, &c].map(|p| p.view["local_endpoint"].as_str().unwrap().to_owned());
        let [alice_id, bob_id, carol_id] = [&a, &b, &c].map(|p| account(p).to_owned());
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None), (&cid, None)]);
        c.connected(&[(&bid, None)]);
        let check_meetings = |peer: &Peer| {
            let [planning, meal] = peer.view["calendar"].as_array().unwrap().as_slice() else {
                panic!("expected two meetings: {}", peer.view);
            };
            for (row, organizer) in [(planning, &alice_id), (meal, &carol_id)] {
                assert_eq!(row["chat"], GENERAL);
                assert_eq!(row["id"], "meet");
                assert_eq!(row["organizer"], *organizer);
                assert_eq!(row["mine"], account(peer) == organizer);
            }
            assert_eq!(meal["schedule_id"], dinner);
            assert_eq!(meal["title"], "Dinner");
            assert_eq!(meal["revision"], 1);
            assert_eq!(meal["cancelled"], false);
            assert_eq!(meal["attendees"], json!([]));
        };
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"].as_array().unwrap().len() >= 2);
            check_meetings(peer);
            answers(peer, &first, &[], false);
            let row = &peer.view["calendar"][0];
            assert_eq!(row["title"], "Planning");
            assert_eq!(row["revision"], 1);
            assert_eq!(
                row["controls"],
                if row["mine"] == true {
                    json!(["edit", "cancel"])
                } else {
                    json!(["rsvp"])
                }
            );
        }

        // Carol owns a different "meet" at the same revision. Neither key may change.
        let edit = edit(&first, 1, "Planning", 1800003600000);
        reject(&mut c, edit.clone());
        reject(
            &mut c,
            calendar(json!({"op":"cancel","chat":GENERAL,"id":"meet",
            "revision":1,"schedule_id":first})),
        );
        reject(
            &mut c,
            calendar(json!({"op":"rsvp","chat":GENERAL,"id":"meet",
            "revision":1,"response":"going"})),
        );

        // Neither guest can see the other's answer when they sign. Only
        // Bob's journal can supply his answer to the restarted network.
        a.stop();
        c.stop();
        b.send(rsvp(&first, 1, "maybe"));
        answers(&b, &first, &[(&bob_id, "maybe")], false);
        b.stop();
        let mut c = carol.start(scope);
        check_meetings(&c);
        answers(&c, &first, &[], false);
        c.send(rsvp(&first, 1, "going"));
        answers(&c, &first, &[(&carol_id, "going")], false);
        let mut b = bob.start(scope);
        let mut a = alice.start(scope);
        let attending = [(bob_id.as_str(), "maybe"), (carol_id.as_str(), "going")];
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["attendees"].as_array().unwrap().len() >= 2);
            answers(peer, &first, &attending, false);
        }
        c.send(rsvp(&first, 1, "declined"));
        let changed = [(bob_id.as_str(), "maybe"), (carol_id.as_str(), "declined")];
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| {
                s["calendar"][0]["attendees"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a["response"] == "declined")
            });
            answers(peer, &first, &changed, false);
        }

        a.send(edit);
        let moved = schedule(&a);
        assert_ne!(moved, first);
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["revision"] == 2);
            assert_eq!(peer.view["calendar"][0]["start_ms"], 1800003600000_i64);
            answers(peer, &moved, &[], account(peer) != alice_id);
        }
        reject(&mut c, rsvp(&first, 1, "going"));
        reject(&mut c, rsvp(&first, 2, "going"));
        reject(&mut c, rsvp(&moved, 1, "going"));
        c.send(rsvp(&moved, 2, "going"));
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["attendees"][0]["response"] == "going");
            answers(
                peer,
                &moved,
                &[(&carol_id, "going")],
                account(peer) == bob_id,
            );
        }
        a.send(calendar(json!({"op":"cancel","chat":GENERAL,"id":"meet",
            "revision":2,"schedule_id":moved})));
        let cancelled = schedule(&a);
        assert_ne!(cancelled, moved);
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["cancelled"] == true);
            check_meetings(peer);
            answers(peer, &cancelled, &[], false);
            let row = &peer.view["calendar"][0];
            assert_eq!(row["revision"], 3);
            assert_eq!(row["start_ms"], 1800003600000_i64);
            assert_eq!(row["controls"], json!([]));
        }
        a.stop();
        b.stop();
        c.stop();
    });
}

#[test]
fn offline_edits_by_paired_devices_need_explicit_resolution_across_restarts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [old, new, third] = pairing::paired(root.path(), &binary);
    // The guest must recognize its own RSVP without a display name or label.
    thread::scope(|scope| {
        let mut a = old.start(scope);
        let organizer = account(&a).to_owned();
        a.send(create("meet", "Planning", 1800000000000));
        let first = schedule(&a);
        let mut b = new.start(scope);
        b.until(|s| s["calendar"][0]["schedule_id"] == first);
        assert_eq!(account(&b), organizer);
        assert_eq!(a.view["calendar"], b.view["calendar"]);
        a.stop();

        let offline_edit = |peer: &mut Peer, title: &str, start| {
            assert_eq!(peer.view["online"], false);
            assert_eq!(schedule(peer), first);
            peer.send(edit(&first, 1, title, start));
            let row = &peer.view["calendar"][0];
            assert_eq!(row["revision"], 2);
            assert_eq!(row["title"], title);
            assert_eq!(row["organizer"], organizer);
            assert_ne!(schedule(peer), first);
            row.clone()
        };
        b.until(|s| s["online"] == false);
        let right = offline_edit(&mut b, "Studio", 1800007200000);
        b.stop();
        let mut a = old.start(scope);
        let left = offline_edit(&mut a, "Library", 1800003600000);
        let mut b = new.start(scope);

        // The lower signed event ID wins. On the losing device the change
        // of schedule proves both edits arrived.
        let left_id = digest(&left["schedule_id"]);
        let right_id = digest(&right["schedule_id"]);
        assert_ne!(left_id, right_id);
        let (winner, mut other, losing, winning) = if left_id < right_id {
            (left, right, &mut b, &mut a)
        } else {
            (right, left, &mut a, &mut b)
        };
        losing.until(|s| s["calendar"][0]["schedule_id"] == winner["schedule_id"]);
        assert_eq!(schedule(losing), schedule(winning));
        let row = &losing.view["calendar"][0];
        assert_eq!(row["title"], winner["title"]);
        assert_eq!(row["organizer"], organizer);
        assert_eq!(row["revision"], 2);
        assert_eq!(row["disputed"], true, "{row}");
        other["controls"] = json!([]);
        assert_eq!(row["alternatives"], json!([other]));
        winning.until(|s| s["calendar"][0]["disputed"] == true);
        assert_eq!(a.view["calendar"], b.view["calendar"]);
        assert_eq!(a.view["calendar"].as_array().unwrap().len(), 1);
        let mut c = third.start(scope);
        c.until(|s| s["calendar"][0]["disputed"] == true);
        assert_eq!(schedule(&c), schedule(&a));

        // Even copying the alternative's details doesn't acknowledge its ID.
        let adopt = |parent: &str, revision| {
            edit(
                parent,
                revision,
                other["title"].as_str().unwrap(),
                other["start_ms"].as_i64().unwrap(),
            )
        };
        a.send(adopt(&schedule(&a), 2));
        let current = schedule(&a);
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["schedule_id"] == current);
            let row = &peer.view["calendar"][0];
            assert_eq!(row["revision"], 3);
            assert_eq!(row["title"], other["title"]);
            assert_eq!(row["disputed"], true);
            let mut alternative = other.clone();
            alternative["mine"] = json!(account(peer) == organizer);
            assert_eq!(row["alternatives"], json!([alternative]));
        }

        let resolve = |parent: &str, revision| {
            let mut command = adopt(parent, revision);
            command["action"]["resolves"] = json!([other["schedule_id"]]);
            command
        };
        reject(&mut c, resolve(&current, 3));
        assert_eq!(c.view["error_kind"], "not_allowed");
        c.send(rsvp(&current, 3, "going"));
        let guest = account(&c).to_owned();
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["calendar"][0]["attendees"][0]["response"] == "going");
            answers(peer, &current, &[(&guest, "going")], false);
        }
        c.stop();

        // The paired writer keeps the details but explicitly retires the fork
        // and the guest's answer. The original installation is the only relay.
        b.send(resolve(&current, 3));
        let resolved = schedule(&b);
        assert_ne!(resolved, current);
        a.until(|s| s["calendar"][0]["schedule_id"] == resolved);
        let check = |peer: &Peer| {
            let mut expected = other.clone();
            expected["schedule_id"] = json!(resolved);
            expected["revision"] = json!(4);
            if account(peer) == guest {
                expected["mine"] = json!(false);
                expected["controls"] = json!(["rsvp"]);
                expected["rsvp_reset"] = json!(true);
            } else {
                expected["controls"] = json!(["edit", "cancel"]);
            }
            assert_eq!(peer.view["calendar"], json!([expected]));
            assert_eq!(peer.view["rows"], json!([]));
        };
        check(&b);
        assert_eq!(a.view["calendar"], b.view["calendar"]);
        reject(&mut a, resolve(&resolved, 4));
        assert_eq!(a.view["error_kind"], "stale_revision");
        a.stop();
        b.stop();

        let a = old.start(scope);
        check(&a);
        let mut c = third.start(scope);
        c.until(|s| s["calendar"][0]["schedule_id"] == resolved);
        check(&c);
        a.stop();
        c.stop();

        let mut c = third.start(scope);
        check(&c);
        reject(&mut c, rsvp(&current, 3, "going"));
        assert_eq!(c.view["error_kind"], "stale_revision");
        c.send(rsvp(&resolved, 4, "going"));
        answers(&c, &resolved, &[(&guest, "going")], false);
        c.stop();
    });
}

#[test]
fn removal_restores_held_schedules_and_excludes_the_organizer_from_new_ones() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [aid, cid] = [&a, &c].map(|p| p.view["local_endpoint"].as_str().unwrap().to_owned());
        c.send(create("meet", "Planning", 1800000000000));
        c.send(create("meal", "Dinner", 1800010000000));
        let first = schedule(&c);
        let dinner = digest(&c.view["calendar"][1]["schedule_id"]).to_owned();
        for peer in [&mut a, &mut b] {
            peer.until(|s| s["calendar"][1]["schedule_id"] == dinner);
            assert_eq!(schedule(peer), first);
        }
        let held = a.view["calendar"].clone();
        assert_eq!(b.view["calendar"], held);
        a.stop();
        b.until(|s| !online(s, &aid) && online(s, &cid));
        alice.network(&["remove", &cid]);

        // Bob has not seen the cut. Both changes must take effect here
        // before we ask him to retract them on learning of Carol's removal.
        c.send(edit(&first, 1, "Moved", 1800003600000));
        c.send(calendar(json!({"op":"cancel","chat":GENERAL,"id":"meal",
            "revision":1,"schedule_id":dinner})));
        b.until(|s| s["calendar"][0]["title"] == "Moved" && s["calendar"][1]["cancelled"] == true);
        let mut local = c.view["calendar"].clone();
        for row in local.as_array_mut().unwrap() {
            row["controls"] = json!([]);
        }
        let mut a = alice.start(scope);
        b.until(|s| online(s, &aid) && s["routes"].get(&cid).is_none());
        assert_eq!(b.view["calendar"], held);
        assert_eq!(a.view["calendar"], held);
        c.check_removed();
        assert_eq!(c.view["calendar"], local);

        a.send(create("later", "Members only", 1800020000000));
        let later = digest(&a.view["calendar"][2]["schedule_id"]);
        b.until(|s| s["calendar"][2]["schedule_id"] == later);
        for peer in [&a, &b] {
            let rows = peer.view["calendar"].as_array().unwrap();
            assert_eq!(&rows[..2], held.as_array().unwrap());
            assert_eq!(rows[2]["title"], "Members only");
        }
        c.send(json!({"op":"snapshot"}));
        assert_eq!(c.view["calendar"], local);
        let relayed = b.view["calendar"].clone();
        a.stop();
        b.stop();
        c.stop();

        // Replay the relay's journal, which holds both out-of-cut changes,
        // and the removed organizer's, which must have no new invitation.
        let b = bob.start(scope);
        assert_eq!(b.view["calendar"], relayed);
        b.stop();
        let mut c = carol.start(scope);
        c.check_removed();
        assert_eq!(c.view["calendar"], local);
        c.stop();
    });
}
