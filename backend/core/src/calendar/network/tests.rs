use super::*;

const A: Id = [0xab; 32];
const B: Id = [0xbc; 32];
const C: Id = [0xcd; 32];

fn hex(event: u8) -> String {
    HEXLOWER.encode(&[event; 32])
}

fn create() -> Value {
    json!({"op":"create", "chat":"#general", "id":"α", "title":"Retreat",
        "description":"Bring notes\nand tea", "all_day":true,
        "start_ms":-86_400_000, "end_ms":86_400_000})
}

fn action(op: &str, target: u8, revision: u64) -> Value {
    json!({"op":op, "chat":"#general", "id":"α", "schedule_id":hex(target),
        "revision":revision})
}

fn edit(target: u8, revision: u64, title: &str) -> Value {
    let mut cmd = action("edit", target, revision);
    cmd["title"] = title.into();
    cmd["start_ms"] = 0.into();
    cmd["end_ms"] = 86_400_000.into();
    cmd
}

fn merge(target: u8, revision: u64, ids: &[u8]) -> Value {
    let mut cmd = edit(target, revision, "Merged");
    cmd["resolves"] = json!(ids.iter().copied().map(hex).collect::<Vec<_>>());
    cmd
}

fn cancel_resolving(target: u8, revision: u64, ids: &[u8]) -> Value {
    let mut cmd = action("cancel", target, revision);
    cmd["resolves"] = json!(ids.iter().copied().map(hex).collect::<Vec<_>>());
    cmd
}

fn answer(target: u8, revision: u64, response: &str) -> Value {
    let mut cmd = action("rsvp", target, revision);
    cmd["response"] = response.into();
    cmd
}

fn project(records: &[Record]) -> Agenda {
    Agenda::project(records.iter().cloned())
}

fn publish(records: &[Record], event: u8, account: Id, cmd: Value) -> Record {
    Record {
        event: [event; 32],
        account,
        body: project(records).prepare(account, cmd).unwrap().unwrap(),
    }
}

fn wire(event: u8, account: Id, body: Value) -> Record {
    Record {
        event: [event; 32],
        account,
        body: serde_json::to_vec(&body).unwrap(),
    }
}

fn row(records: &[Record], local: Id) -> Value {
    let mut rows = project(records).rows(local, true);
    assert_eq!(rows.len(), 1);
    rows.pop().unwrap()
}

fn alternative_ids(row: &Value) -> Vec<String> {
    row["alternatives"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["schedule_id"].as_str().unwrap().to_owned())
        .collect()
}

fn permutations(records: &mut [Record], check: impl Fn(&[Record])) {
    fn visit(records: &mut [Record], start: usize, check: &impl Fn(&[Record])) {
        if start == records.len() {
            check(records);
        }
        for i in start..records.len() {
            records.swap(start, i);
            visit(records, start + 1, check);
            records.swap(start, i);
        }
    }
    visit(records, 0, &check);
}

#[test]
fn accounts_own_independent_keys_and_answer_once_across_devices() {
    let mut history = vec![publish(&[], 10, A, create())];
    assert_eq!(
        row(&history, A),
        json!({
            "chat":"#general", "id":"α", "schedule_id":hex(10), "organizer":"ab".repeat(32),
            "mine":true, "controls":["edit","cancel"], "revision":1, "cancelled":false,
            "title":"Retreat", "description":"Bring notes\nand tea", "all_day":true,
            "start_date_ms":-86_400_000, "end_date_ms":86_400_000, "attendees":[], "rsvp":null
        })
    );
    let simultaneous = publish(&history, 2, B, answer(10, 1, "maybe"));
    history.push(publish(&history, 3, B, answer(10, 1, "going")));
    history.push(publish(&history, 1, C, answer(10, 1, "declined")));
    history.push(simultaneous);
    permutations(&mut history, |records| {
        let guest = row(records, B);
        assert_eq!(guest["controls"], json!(["rsvp"]));
        assert_eq!(guest["rsvp"], "maybe");
        assert_eq!(
            guest["attendees"],
            json!([
                {"account":"bc".repeat(32), "response":"maybe"},
                {"account":"cd".repeat(32), "response":"declined"}
            ])
        );
    });
    let replacement = publish(&history, 50, B, answer(10, 1, "going"));
    history.insert(0, replacement.clone());
    history.push(replacement);
    assert_eq!(row(&history, B)["rsvp"], "going");
    assert_eq!(row(&history, C)["rsvp"], "declined");
    assert_eq!(row(&history, A)["rsvp"], Value::Null);
    assert_eq!(project(&history).prepare(A, create()), Ok(None));
    history.push(publish(&history, 4, B, create()));
    let rows = project(&history).rows(B, false);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["mine"], false);
    assert_eq!(rows[1]["mine"], true);
    assert_eq!(rows[1]["attendees"], json!([]));
    assert!(rows.iter().all(|r| r["controls"] == json!([])));
}

#[test]
fn edits_retire_only_answers_on_their_ancestry_and_recover_missing_links() {
    let mut history = vec![publish(&[], 9, A, create())];
    history.push(publish(&history, 8, B, answer(9, 1, "going")));
    history.push(publish(&history, 7, A, edit(9, 1, "Moved")));
    history.push(publish(&history, 6, A, edit(7, 2, "Moved again")));
    history.reverse();
    assert!(project(&history[..3]).rows(A, true).is_empty());
    let missing = row(&[history[0].clone(), history[3].clone()], B);
    assert_eq!(missing["revision"], 1);
    let guest = row(&history, B);
    assert_eq!(guest["revision"], 3);
    assert_eq!(guest["schedule_id"], hex(6));
    assert_eq!(guest["start_ms"], 0);
    assert!(guest.get("all_day").is_none() && guest.get("start_date_ms").is_none());
    assert_eq!(guest["description"], Value::Null);
    assert_eq!(guest["attendees"], json!([]));
    assert_eq!(guest["rsvp_reset"], true);
    assert!(row(&history, C).get("rsvp_reset").is_none());
    assert_eq!(project(&history).prepare(A, create()), Err(Error::Conflict));
    history.push(publish(&history, 5, B, answer(6, 3, "declined")));
    let guest = row(&history, B);
    assert_eq!(guest["rsvp"], "declined");
    assert!(guest.get("rsvp_reset").is_none());
}

#[test]
fn losing_forks_cannot_supply_descendants_or_answers_and_cancel_wins() {
    let root = publish(&[], 1, A, create());
    let base = std::slice::from_ref(&root);
    let winner = publish(base, 2, A, edit(1, 1, "Winner"));
    let loser = publish(base, 3, A, edit(1, 1, "Loser"));
    let cancel = publish(base, 9, A, action("cancel", 1, 1));
    let other_cancel = publish(base, 10, A, action("cancel", 1, 1));
    let alternative = json!({
        "chat":"#general", "id":"α", "schedule_id":hex(3), "organizer":hex(0xab),
        "mine":false, "controls":[], "revision":2, "cancelled":false,
        "title":"Loser", "description":null, "start_ms":0, "end_ms":86_400_000,
        "attendees":[], "rsvp":null
    });
    let mut fork = vec![root, loser];
    fork.push(publish(&fork, 4, B, answer(3, 2, "going")));
    fork.push(publish(&fork, 5, A, action("cancel", 3, 2)));
    fork.push(winner);
    permutations(&mut fork, |records| {
        let guest = row(records, B);
        assert_eq!(guest["title"], "Winner");
        assert_eq!(guest["cancelled"], false);
        assert_eq!(guest["attendees"], json!([]));
        assert_eq!(guest["controls"], json!(["rsvp"]));
        assert!(guest.get("rsvp_reset").is_none());
        assert_eq!(guest["disputed"], true);
        assert_eq!(guest["alternatives"], json!([alternative]));
        assert!(guest.get("alternatives_omitted").is_none());
    });
    let agenda = project(&fork);
    assert_eq!(
        agenda.prepare(B, answer(3, 2, "maybe")),
        Err(Error::StaleRevision)
    );
    assert_eq!(
        agenda.prepare(A, edit(3, 2, "Late")),
        Err(Error::StaleRevision)
    );
    fork.push(cancel);
    fork.push(other_cancel);
    fork.push(publish(&fork[..1], 8, C, answer(1, 1, "going")));
    for event in [6, 7] {
        let mut op = if event == 6 {
            json!({"op":"change","change":{"edit":{"title":"Reopen","start_ms":1,"end_ms":2}}})
        } else {
            json!({"op":"answer","serial":1,"response":"going"})
        };
        op["schedule_id"] = hex(9).into();
        op["revision"] = 2.into();
        fork.push(Record {
            event: [event; 32],
            account: if event == 6 { A } else { C },
            body: serde_json::to_vec(&op).unwrap(),
        });
    }
    for _ in 0..fork.len() {
        fork.rotate_left(1);
        let cancelled = row(&fork, C);
        assert_eq!(cancelled["title"], "Retreat");
        assert_eq!(cancelled["schedule_id"], hex(9));
        assert_eq!(cancelled["revision"], 2);
        assert_eq!(cancelled["cancelled"], true);
        assert_eq!(cancelled["attendees"], json!([]));
        assert!(cancelled.get("rsvp_reset").is_none());
        assert_eq!(cancelled["controls"], json!([]));
        assert_eq!(cancelled["disputed"], true);
        let mut edit = alternative.clone();
        edit["schedule_id"] = hex(2).into();
        edit["title"] = "Winner".into();
        assert_eq!(cancelled["alternatives"], json!([edit, alternative]));
    }
    assert_eq!(
        project(&fork).prepare(A, edit(9, 2, "Late")),
        Err(Error::Cancelled)
    );
}

#[test]
fn losing_creations_and_edits_follow_the_winning_chain_but_their_answers_do_not() {
    let mut other = create();
    other["title"] = "Other".into();
    let mut losing = vec![publish(&[], 9, A, other)];
    losing.push(publish(&losing, 7, B, answer(9, 1, "going")));
    losing.push(publish(&losing, 6, A, action("cancel", 9, 1)));
    let mut history = vec![publish(&[], 8, A, create())];
    let sibling = publish(&history, 4, A, edit(8, 1, "Sibling"));
    history.push(publish(&history, 3, A, edit(8, 1, "First")));
    history.push(publish(&history, 2, A, edit(3, 2, "Latest")));
    history.push(publish(&history, 1, C, answer(2, 3, "declined")));
    history.push(sibling);
    history.extend(losing);
    history.push(history[0].clone());
    history.push(history[5].clone());
    for _ in 0..history.len() {
        history.rotate_left(1);
        let winner = row(&history, A);
        assert_eq!(winner["title"], "Latest");
        assert_eq!(winner["controls"], json!(["edit", "cancel"]));
        assert_eq!(
            winner["attendees"],
            json!([{"account":hex(0xcd),"response":"declined"}])
        );
        assert_eq!(winner["disputed"], true);
        assert_eq!(
            winner["alternatives"],
            json!([
                {
                    "chat":"#general", "id":"α", "schedule_id":hex(9), "organizer":hex(0xab),
                    "mine":true, "controls":[], "revision":1, "cancelled":false,
                    "title":"Other", "description":"Bring notes\nand tea", "all_day":true,
                    "start_date_ms":-86_400_000, "end_date_ms":86_400_000, "attendees":[], "rsvp":null
                },
                {
                    "chat":"#general", "id":"α", "schedule_id":hex(4), "organizer":hex(0xab),
                    "mine":true, "controls":[], "revision":2, "cancelled":false,
                    "title":"Sibling", "description":null, "start_ms":0, "end_ms":86_400_000,
                    "attendees":[], "rsvp":null
                }
            ])
        );
        let guest = row(&history, B);
        assert_eq!(guest["rsvp"], Value::Null);
        assert!(guest.get("rsvp_reset").is_none());
        assert_eq!(row(&history, C)["rsvp"], "declined");
    }
    assert_eq!(
        project(&history).prepare(A, action("cancel", 9, 1)),
        Err(Error::StaleRevision)
    );
}

#[test]
fn identical_creations_share_answers_but_only_the_winner_accepts_commands() {
    let mut records = vec![publish(&[], 10, A, create())];
    records.push(publish(&records, 20, B, answer(10, 1, "going")));
    let cancelled = publish(&records, 11, A, action("cancel", 10, 1));
    records.push(publish(&[], 9, A, create()));
    permutations(&mut records, |records| {
        let guest = row(records, B);
        assert_eq!(guest["schedule_id"], hex(9));
        assert!(guest.get("disputed").is_none());
        assert_eq!(guest["rsvp"], "going");
        assert_eq!(
            guest["attendees"],
            json!([{"account":hex(0xbc),"response":"going"}])
        );
    });
    records.push(cancelled);
    assert_eq!(
        project(&records).prepare(B, answer(10, 1, "maybe")),
        Err(Error::StaleRevision)
    );
    let replacement = publish(&records, 21, B, answer(9, 1, "maybe"));
    let body: Value = serde_json::from_slice(&replacement.body).unwrap();
    assert_eq!(body["schedule_id"], hex(9));
    assert_eq!(body["serial"], 2);
    records.push(replacement);
    assert_eq!(row(&records, B)["rsvp"], "maybe");
}

#[test]
fn twin_edits_pool_answers_by_serial_then_event_id_only_at_that_revision() {
    let mut records = vec![publish(&[], 1, A, create())];
    let left = publish(&records, 2, A, edit(1, 1, "Same"));
    let right = publish(&records, 3, A, edit(1, 1, "Same"));
    records.push(right);
    records.push(publish(&records, 4, B, answer(3, 2, "going")));
    let stale_child = publish(&records, 6, A, edit(3, 2, "Same"));
    records.push(left);
    records.push(wire(
        5,
        B,
        json!({"op":"answer","schedule_id":hex(2),
        "revision":2,"serial":1,"response":"maybe"}),
    ));
    permutations(&mut records, |records| {
        let guest = row(records, B);
        assert_eq!(guest["schedule_id"], hex(2));
        assert!(guest.get("alternatives").is_none());
        assert_eq!(guest["rsvp"], "going");
    });
    records.push(stale_child);
    records.push(wire(
        7,
        B,
        json!({"op":"answer","schedule_id":hex(3),
        "revision":1,"serial":MAX_SERIAL,"response":"declined"}),
    ));
    assert_eq!(row(&records, B)["rsvp"], "going");
    records.push(wire(
        8,
        B,
        json!({"op":"answer","schedule_id":hex(3),
        "revision":2,"serial":MAX_SERIAL,"response":"maybe"}),
    ));
    assert_eq!(row(&records, B)["rsvp"], "maybe");
    assert_eq!(
        project(&records).prepare(B, answer(2, 2, "going")),
        Err(Error::Exhausted)
    );
    records.push(publish(&records, 9, A, edit(2, 2, "Same")));
    records.push(wire(
        10,
        C,
        json!({"op":"answer","schedule_id":hex(6),
        "revision":3,"serial":1,"response":"going"}),
    ));
    let next = row(&records, B);
    assert_eq!(next["schedule_id"], hex(9));
    assert_eq!(next["attendees"], json!([]));
    assert_eq!(next["rsvp_reset"], true);
    assert_eq!(next["controls"], json!(["rsvp"]));
}

#[test]
fn opaque_or_different_schedules_never_share_answers() {
    let winner = publish(&[], 1, A, create());
    let original: Value = serde_json::from_slice(&winner.body).unwrap();
    for (key, value) in [
        ("all_day", json!(false)),
        ("description", json!("Other notes")),
        ("future", json!(true)),
    ] {
        let mut sibling = original.clone();
        sibling["details"][key] = value;
        let records = [
            winner.clone(),
            wire(2, A, sibling),
            wire(
                3,
                B,
                json!({"op":"answer","schedule_id":hex(2),
                "revision":1,"serial":1,"response":"going"}),
            ),
        ];
        let guest = row(&records, B);
        assert_eq!(guest["disputed"], true);
        assert!(guest["rsvp"].is_null());
        assert_eq!(guest["attendees"], json!([]));
    }
}

#[test]
fn alternatives_are_bounded_across_all_forks_of_one_key() {
    let root = publish(&[], 1, A, create());
    let mut other = create();
    other["title"] = "Other".into();
    let mut records = vec![root.clone(), publish(&[], 20, A, other)];
    for event in 2..=13 {
        records.push(publish(
            std::slice::from_ref(&root),
            event,
            A,
            edit(1, 1, &format!("Edit {event}")),
        ));
    }
    records.push(records.last().unwrap().clone());
    records.reverse();
    let winner = row(&records, A);
    assert_eq!(winner["schedule_id"], hex(2));
    assert_eq!(alternative_ids(&winner), [20, 3, 4, 5, 6, 7, 8, 9].map(hex));
    assert_eq!(winner["alternatives_omitted"], 4);

    // A command can only cite shown rows. Clearing a page promotes the
    // remaining siblings in their original order.
    assert_eq!(
        project(&records).prepare(A, merge(2, 2, &[9, 10])),
        Err(Error::StaleRevision)
    );
    records.push(publish(
        &records,
        21,
        A,
        merge(2, 2, &[20, 3, 4, 5, 6, 7, 8, 9]),
    ));
    let next = row(&records, B);
    assert_eq!(alternative_ids(&next), [10, 11, 12, 13].map(hex));
    assert!(next.get("alternatives_omitted").is_none());
}

#[test]
fn signed_merge_resolves_only_seen_forks_across_revisions_and_delivery_orders() {
    let mut other = create();
    other["title"] = "Earlier".into();
    let mut records = vec![publish(&[], 1, A, create()), publish(&[], 9, A, other)];
    let sibling = publish(&records, 3, A, edit(1, 1, "Sibling"));
    let delayed = publish(&records, 6, A, edit(1, 1, "Delayed"));
    records.push(publish(&records, 2, A, edit(1, 1, "First")));
    records.push(sibling);
    let merged = publish(&records, 4, A, merge(2, 2, &[9, 3]));
    let body: Value = serde_json::from_slice(&merged.body).unwrap();
    assert_eq!(
        body,
        json!({"op":"change","schedule_id":hex(2),"revision":2,
        "resolves":[hex(3),hex(9)],"change":{"edit":{"title":"Merged",
        "description":null,"start_ms":0,"end_ms":86_400_000}}})
    );
    let concurrent = publish(&records, 5, A, edit(2, 2, "Concurrent"));
    records.push(merged);
    permutations(&mut records, |history| {
        let winner = row(history, B);
        assert_eq!(winner["schedule_id"], hex(4));
        assert_eq!(winner["revision"], 3);
        assert_eq!(winner["title"], "Merged");
        assert!(winner.get("disputed").is_none());
        assert!(winner.get("alternatives").is_none());
    });
    records.extend([concurrent, delayed]);
    let winner = row(&records, B);
    assert_eq!(alternative_ids(&winner), [6, 5].map(hex));
    assert_eq!(
        project(&records).prepare(A, merge(4, 3, &[3])),
        Err(Error::StaleRevision)
    );
    records.push(publish(&records, 7, A, merge(4, 3, &[5])));
    assert_eq!(alternative_ids(&row(&records, B)), [hex(6)]);
}

#[test]
fn a_delayed_fork_can_displace_but_not_invalidate_a_signed_resolution() {
    let root = publish(&[], 1, A, create());
    let proposal =
        |event, title: &str| publish(std::slice::from_ref(&root), event, A, edit(1, 1, title));
    let mut records = vec![root.clone(), proposal(2, "Winner"), proposal(20, "Other")];
    let merged = publish(&records, 30, A, merge(2, 2, &[20]));
    for event in 3..=11 {
        records.push(proposal(event, &format!("Late {event}")));
    }
    assert_eq!(row(&records, A)["alternatives_omitted"], 2);
    records.insert(0, merged);
    let winner = row(&records, B);
    assert_eq!(alternative_ids(&winner), [3, 4, 5, 6, 7, 8, 9, 10].map(hex));
    assert_eq!(winner["alternatives_omitted"], 1);
    // Identical details at a different signed ID were not acknowledged.
    records.push(proposal(21, "Other"));
    records.push(publish(&records, 31, A, merge(30, 3, &[3, 4])));
    assert_eq!(
        alternative_ids(&row(&records, A)),
        [5, 6, 7, 8, 9, 10, 11, 21].map(hex)
    );
}

#[test]
fn a_cancellation_can_resolve_seen_forks_then_acknowledge_late_ones() {
    let mut records = vec![publish(&[], 1, A, create())];
    for id in [2, 3] {
        let mut other = create();
        other["title"] = id.to_string().into();
        records.push(publish(&[], id, A, other));
    }
    let concurrent = publish(&records, 4, A, edit(1, 1, "Concurrent"));
    let late = publish(&records, 5, A, edit(1, 1, "Late"));
    let cancel = publish(&records, 6, A, cancel_resolving(1, 1, &[3, 2]));
    assert_eq!(
        serde_json::from_slice::<Value>(&cancel.body).unwrap(),
        json!({"op":"change","schedule_id":hex(1),"revision":1,
            "change":"cancel","resolves":[hex(2),hex(3)]})
    );
    records.push(cancel);
    assert_eq!(row(&records, A)["controls"], json!([]));
    records.push(concurrent);
    permutations(&mut records, |history| {
        let cancelled = row(history, A);
        assert_eq!(cancelled["schedule_id"], hex(6));
        assert_eq!(cancelled["cancelled"], true);
        assert_eq!(cancelled["controls"], json!(["cancel"]));
        assert_eq!(alternative_ids(&cancelled), [hex(4)]);
    });
    let agenda = project(&records);
    assert_eq!(agenda.rows(A, false)[0]["controls"], json!([]));
    assert_eq!(agenda.rows(B, true)[0]["controls"], json!([]));
    for (local, cmd, error) in [
        (A, action("cancel", 6, 2), Error::Cancelled),
        (A, cancel_resolving(6, 2, &[]), Error::InvalidEvent),
        (A, cancel_resolving(6, 2, &[2]), Error::StaleRevision),
        (A, edit(6, 2, "Reopen"), Error::Cancelled),
        (A, merge(6, 2, &[4]), Error::Cancelled),
        (B, answer(6, 2, "going"), Error::Cancelled),
        (B, cancel_resolving(6, 2, &[4]), Error::NotAllowed),
    ] {
        assert_eq!(agenda.prepare(local, cmd), Err(error));
    }
    let again = publish(&records, 20, A, cancel_resolving(6, 2, &[4]));
    records.push(late);
    let competing = publish(&records, 21, A, cancel_resolving(6, 2, &[5]));
    records.extend([competing, again]);
    records.reverse();
    let cancelled = row(&records, A);
    assert_eq!(cancelled["schedule_id"], hex(20));
    assert_eq!(cancelled["revision"], 3);
    assert_eq!(cancelled["title"], "Retreat");
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(alternative_ids(&cancelled), [hex(5)]);
    records.push(publish(&records, 22, A, cancel_resolving(20, 3, &[5])));
    let final_row = row(&records, A);
    assert_eq!(final_row["cancelled"], true);
    assert_eq!(final_row["controls"], json!([]));
    assert!(final_row.get("disputed").is_none());
}

#[test]
fn a_cancelled_parent_only_accepts_an_understood_organizer_resolution() {
    let mut records = vec![publish(&[], 1, A, create())];
    let sibling = publish(&records, 2, A, edit(1, 1, "Other"));
    records.push(publish(&records, 3, A, action("cancel", 1, 1)));
    records.push(sibling);
    let original = row(&records, B);
    let mut change = json!({"op":"change","schedule_id":hex(3),"revision":2,"change":"cancel"});
    records.push(wire(4, A, change.clone()));
    change["resolves"] = json!([]);
    records.push(wire(5, A, change.clone()));
    change["resolves"] = json!([hex(2)]);
    records.push(wire(6, B, change.clone()));
    change["future"] = true.into();
    records.push(wire(7, A, change.clone()));
    change.as_object_mut().unwrap().remove("future");
    change["change"] = json!({"edit":{"title":"Revive","start_ms":0,"end_ms":1}});
    records.push(wire(8, A, change));
    records.push(wire(
        9,
        B,
        json!({"op":"answer","schedule_id":hex(3),"revision":2,
        "serial":1,"response":"going"}),
    ));
    assert_eq!(row(&records, B), original);
}

#[test]
fn only_the_winning_understood_organizer_edit_can_resolve() {
    let root = publish(&[], 1, A, create());
    let mut other = create();
    other["title"] = "Other".into();
    let base = [root, publish(&[], 2, A, other)];
    let cmd = merge(1, 1, &[2]);
    assert_eq!(
        project(&base).prepare(B, cmd.clone()),
        Err(Error::NotAllowed)
    );
    let merged = publish(&base, 4, A, cmd);
    let mut forged = merged.clone();
    forged.account = B;
    let mut records = base.to_vec();
    records.push(forged);
    assert_eq!(row(&records, B), row(&base, B));

    let mut opaque: Value = serde_json::from_slice(&merged.body).unwrap();
    opaque["future"] = true.into();
    records[2] = wire(4, A, opaque);
    let winner = row(&records, B);
    assert_eq!(winner["unsupported"], true);
    assert_eq!(alternative_ids(&winner), [hex(2)]);

    records[2] = merged;
    let plain = publish(&base, 3, A, edit(1, 1, "Ordinary"));
    let old_wire: Value = serde_json::from_slice(&plain.body).unwrap();
    assert!(old_wire.get("resolves").is_none());
    records.push(plain);
    permutations(&mut records, |history| {
        let winner = row(history, B);
        assert_eq!(winner["title"], "Ordinary");
        assert_eq!(alternative_ids(&winner), [2, 4].map(hex));
    });
    records.push(publish(&base, 9, A, action("cancel", 1, 1)));
    let winner = row(&records, B);
    assert_eq!(winner["cancelled"], true);
    assert_eq!(alternative_ids(&winner), [2, 3, 4].map(hex));
}

#[test]
fn resolutions_are_scoped_to_readable_alternatives_of_the_exact_parent() {
    let mut other = create();
    other["title"] = "Other".into();
    let mut records = vec![
        publish(&[], 1, A, create()),
        publish(&[], 2, A, other.clone()),
        publish(&[], 3, B, create()),
        publish(&[], 4, B, other),
        wire(
            5,
            A,
            json!({"op":"schedule","id":"α","future":true,
            "details":{"title":"Opaque","start_ms":0,"end_ms":1}}),
        ),
    ];
    let agenda = project(&records);
    for stale in [
        merge(1, 1, &[1]),
        merge(1, 1, &[2, 4]),
        merge(1, 2, &[2]),
        merge(2, 1, &[1]),
    ] {
        assert_eq!(agenda.prepare(A, stale), Err(Error::StaleRevision));
    }
    assert_eq!(
        agenda.prepare(A, merge(1, 1, &[5])),
        Err(Error::Unsupported)
    );
    records.push(publish(&records, 7, A, edit(1, 1, "Sibling")));
    records.push(wire(
        6,
        A,
        json!({"op":"change","schedule_id":hex(1),"revision":1,
        "change":{"edit":{"title":"Merged","start_ms":0,"end_ms":1}},
        "resolves":[hex(4),hex(5),hex(7)]}),
    ));
    let rows = project(&records).rows(A, true);
    let mine = rows.iter().find(|r| r["mine"] == true).unwrap();
    let theirs = rows.iter().find(|r| r["mine"] == false).unwrap();
    assert_eq!(alternative_ids(mine), [2, 5, 7].map(hex));
    assert_eq!(alternative_ids(theirs), [hex(4)]);
}

#[test]
fn malformed_resolutions_are_rejected_locally_but_make_signed_changes_opaque() {
    let mut other = create();
    other["title"] = "Other".into();
    let mut records = vec![publish(&[], 1, A, create()), publish(&[], 10, A, other)];
    let agenda = project(&records);
    let original = row(&records, B);
    let edit_body = json!({"op":"change","schedule_id":hex(1),"revision":1,
        "change":{"edit":{"title":"New","start_ms":0,"end_ms":1}}});
    for value in [
        Value::Null,
        json!([]),
        json!(hex(10)),
        json!([null]),
        json!(["0a"]),
        json!([hex(10).to_uppercase()]),
        json!([hex(10), hex(11), hex(10)]),
        json!([1, 2, 3, 4, 5, 6, 7, 8, 9].map(hex)),
    ] {
        for mut cmd in [edit(1, 1, "New"), action("cancel", 1, 1)] {
            cmd["resolves"] = value.clone();
            assert_eq!(agenda.prepare(A, cmd), Err(Error::InvalidEvent));
        }
        for change in [edit_body["change"].clone(), json!("cancel")] {
            let mut body = edit_body.clone();
            body["change"] = change.clone();
            body["resolves"] = value.clone();
            records.push(wire(20, A, body));
            let opaque = row(&records, A);
            assert_eq!(opaque["schedule_id"], hex(20));
            assert_eq!(opaque["cancelled"], change == "cancel");
            assert_eq!(opaque["unsupported"], true);
            assert_eq!(opaque["controls"], json!([]));
            assert_eq!(alternative_ids(&opaque), [hex(10)]);
            records.pop();
        }
    }
    for (local, mut cmd) in [(A, create()), (B, answer(1, 1, "going"))] {
        cmd["resolves"] = json!([hex(10)]);
        assert_eq!(agenda.prepare(local, cmd), Err(Error::InvalidEvent));
    }
    let mut nested = edit_body.clone();
    nested["change"]["edit"]["resolves"] = json!([hex(10)]);
    records.push(wire(20, A, nested));
    for (event, local, mut body) in [
        (
            21,
            A,
            json!({"op":"schedule","id":"α","details":{"title":"Other","start_ms":0,"end_ms":1}}),
        ),
        (
            24,
            B,
            json!({"op":"answer","schedule_id":hex(1),"revision":1,"serial":1,"response":"going"}),
        ),
    ] {
        body["resolves"] = json!([hex(10)]);
        records.push(wire(event, local, body));
    }
    assert_eq!(row(&records, B), original);
    records.push(wire(
        25,
        A,
        json!({"op":"change","schedule_id":hex(1),
        "revision":1,"change":"future","resolves":[hex(10)]}),
    ));
    let future = row(&records, A);
    assert_eq!(future["unsupported"], true);
    assert_eq!(alternative_ids(&future), [hex(10)]);
}

#[test]
fn commands_are_strict_and_bound_to_the_displayed_general_row() {
    let agenda = Agenda::project([publish(&[], 10, A, create())]);
    assert_eq!(agenda.prepare(B, edit(10, 1, "No")), Err(Error::NotAllowed));
    assert_eq!(
        agenda.prepare(B, action("cancel", 10, 1)),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        agenda.prepare(A, answer(10, 1, "going")),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        agenda.prepare(B, answer(10, 2, "going")),
        Err(Error::StaleRevision)
    );
    for (key, value) in [
        ("organizer", json!(hex(10))),
        ("future", json!(true)),
        ("schedule_id", Value::Null),
        ("revision", json!(1)),
        ("chat", json!("#dev")),
        ("id", json!(" ")),
        ("title", json!("a\u{202e}b")),
        ("description", json!("a".repeat(8193))),
        ("start_ms", json!(1)),
        ("end_ms", json!(-86_400_000)),
        ("all_day", json!("true")),
    ] {
        let mut cmd = create();
        cmd[key] = value;
        assert!(agenda.prepare(B, cmd).is_err(), "{key}");
    }
    for (local, cmd) in [
        (A, edit(10, 1, "Other")),
        (A, action("cancel", 10, 1)),
        (B, answer(10, 1, "maybe")),
    ] {
        for (key, value) in [
            ("account", json!(hex(1))),
            ("actor", json!("A")),
            ("future", json!(true)),
            ("id", json!("other")),
            ("schedule_id", json!(hex(10).to_uppercase())),
            ("schedule_id", json!("0a")),
            ("chat", json!("#dev")),
            ("revision", json!(0)),
            ("response", json!("later")),
            ("response", json!({"going":null})),
        ] {
            let mut invalid = cmd.clone();
            invalid[key] = value;
            assert!(agenda.prepare(local, invalid).is_err(), "{cmd} / {key}");
        }
        let mut missing = cmd;
        missing.as_object_mut().unwrap().remove("schedule_id");
        assert!(agenda.prepare(local, missing).is_err());
    }
}

#[test]
fn duplicate_creates_and_cancellations_count_as_one_key_per_organizer() {
    let first = publish(&[], 0, A, create());
    let cancel = publish(std::slice::from_ref(&first), 1, A, action("cancel", 0, 1));
    let mut history = vec![first, cancel, publish(&[], 2, A, create())];
    for i in 1..=MAX_EVENTS_PER_WRITER {
        let mut cmd = create();
        cmd["id"] = i.to_string().into();
        let mut record = publish(&[], 3, A, cmd);
        let suffix = i.to_be_bytes();
        record.event[32 - suffix.len()..].copy_from_slice(&suffix);
        history.push(record);
    }
    let full = Agenda::project(history.into_iter().rev());
    let rows = full.rows(A, true);
    assert_eq!(rows.len(), MAX_EVENTS_PER_WRITER);
    assert!(
        rows.iter()
            .any(|r| r["id"] == "α" && r["cancelled"] == true)
    );
    let mut extra = create();
    extra["id"] = MAX_EVENTS_PER_WRITER.to_string().into();
    assert_eq!(full.prepare(A, extra), Err(Error::CalendarFull));
    assert_eq!(full.prepare(A, create()), Err(Error::Conflict));
    assert!(full.prepare(B, create()).unwrap().is_some());
}

#[test]
fn an_exhausted_answer_affects_only_that_guest_and_revision() {
    let mut history = vec![publish(&[], 10, A, create())];
    for (event, serial, response) in [(1, MAX_SERIAL, "maybe"), (2, MAX_SERIAL + 1, "going")] {
        history.push(Record {
            event: [event; 32],
            account: B,
            body: serde_json::to_vec(&json!({"op":"answer","schedule_id":hex(10),
                "revision":1,"serial":serial,"response":response}))
            .unwrap(),
        });
    }
    let exhausted = row(&history, B);
    assert_eq!(exhausted["rsvp"], "maybe");
    assert_eq!(exhausted["controls"], json!([]));
    assert_eq!(
        project(&history).prepare(B, answer(10, 1, "going")),
        Err(Error::Exhausted)
    );
    assert_eq!(row(&history, C)["controls"], json!(["rsvp"]));
    let mut other = create();
    other["title"] = "Other".into();
    history.push(publish(&[], 13, A, other));
    history.push(publish(&history, 11, A, merge(10, 1, &[13])));
    assert_eq!(row(&history, B)["rsvp_reset"], true);
    let fresh = publish(&history, 12, B, answer(11, 2, "going"));
    assert_eq!(
        serde_json::from_slice::<Value>(&fresh.body).unwrap()["serial"],
        1
    );
    history.push(fresh);
    assert_eq!(row(&history, B)["rsvp"], "going");
}

#[test]
fn the_last_revision_can_be_answered_but_cannot_advance() {
    fn event(n: u64) -> Id {
        let mut id = [0; 32];
        id[..8].copy_from_slice(&n.to_be_bytes());
        id
    }
    let mut root = publish(&[], 1, A, create());
    root.event = event(1);
    let mut records = vec![root];
    for revision in 1..MAX_REVISION {
        records.push(Record {
            event: event(revision + 1),
            account: A,
            body: serde_json::to_vec(&json!({
                "op":"change","schedule_id":HEXLOWER.encode(&event(revision)), "revision":revision,
                "change":{"edit":{"title":"Last","start_ms":0,"end_ms":1}}
            }))
            .unwrap(),
        });
    }
    let target = HEXLOWER.encode(&event(MAX_REVISION));
    records.push(wire(
        3,
        A,
        json!({
            "op":"change","schedule_id":target, "revision":MAX_REVISION, "change":"cancel"
        }),
    ));
    records.reverse();
    let agenda = project(&records);
    let last = &agenda.rows(A, true)[0];
    assert_eq!(last["revision"], MAX_REVISION);
    assert_eq!(last["cancelled"], false);
    assert_eq!(last["controls"], json!([]));
    assert!(last.get("disputed").is_none());
    for mut cmd in [
        edit(0, MAX_REVISION, "More"),
        merge(0, MAX_REVISION, &[2]),
        action("cancel", 0, MAX_REVISION),
    ] {
        cmd["schedule_id"] = target.clone().into();
        assert_eq!(agenda.prepare(A, cmd), Err(Error::Exhausted));
    }
    assert_eq!(agenda.rows(B, true)[0]["controls"], json!(["rsvp"]));
    let mut cmd = answer(0, MAX_REVISION, "going");
    cmd["schedule_id"] = target.into();
    records.push(publish(&records, 4, B, cmd));
    assert_eq!(row(&records, B)["rsvp"], "going");

    // A cancellation outranks the last edit, which becomes an alternative.
    records.push(wire(
        5,
        A,
        json!({"op":"change","change":"cancel",
        "schedule_id":HEXLOWER.encode(&event(MAX_REVISION - 1)), "revision":MAX_REVISION - 1}),
    ));
    let cancelled = row(&records, A);
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(cancelled["controls"], json!([]));
    let mut cmd = action("cancel", 5, MAX_REVISION);
    cmd["resolves"] = json!(alternative_ids(&cancelled));
    assert_eq!(project(&records).prepare(A, cmd), Err(Error::Exhausted));
}

#[test]
fn unfamiliar_schedules_reserve_their_key_and_changes_replace_the_exact_parent() {
    let root = publish(&[], 10, A, create());
    let schedule: Value = serde_json::from_slice(&root.body).unwrap();
    let change: Value = serde_json::from_slice(
        &publish(std::slice::from_ref(&root), 2, A, edit(10, 1, "Later")).body,
    )
    .unwrap();
    for (base, pointer, revision) in [
        (&schedule, "", 1),
        (&schedule, "/details", 1),
        (&change, "", 2),
        (&change, "/change/edit", 2),
    ] {
        let mut op = base.clone();
        op.pointer_mut(pointer).unwrap()["future"] = json!({"zone":["city", 2]});
        let record = wire(2, A, op.clone());
        let parsed: Operation = serde_json::from_slice(&record.body).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), op);
        let mut history = vec![record];
        if revision == 2 {
            history.push(root.clone());
        }
        let agenda = project(&history);
        assert_eq!(
            row(&history, B),
            json!({
                "chat":"#general", "id":"α", "organizer":hex(0xab), "mine":false,
                "schedule_id":hex(2), "revision":revision, "cancelled":false,
                "unsupported":true, "controls":[], "attendees":[], "rsvp":null
            })
        );
        assert_eq!(row(&history, A)["controls"], json!([]));
        assert_eq!(agenda.prepare(A, create()), Err(Error::Conflict));
        for (who, cmd) in [
            (A, edit(2, revision, "Later")),
            (A, action("cancel", 2, revision)),
            (B, answer(2, revision, "maybe")),
        ] {
            assert_eq!(agenda.prepare(who, cmd), Err(Error::Unsupported));
        }
        history.push(wire(
            3,
            B,
            json!({"op":"answer","schedule_id":hex(2),
            "revision":revision,"serial":1,"response":"going"}),
        ));
        assert_eq!(row(&history, B), agenda.rows(B, true)[0]);
        history.push(wire(
            4,
            A,
            json!({"op":"change","schedule_id":hex(2),
            "revision":revision,"change":{"edit":{"title":"Back","start_ms":0,"end_ms":1}}}),
        ));
        let readable = row(&history, B);
        assert_eq!(readable["title"], "Back");
        assert_eq!(readable["controls"], json!(["rsvp"]));
        assert!(readable.get("rsvp_reset").is_none());
        history.push(wire(
            5,
            A,
            json!({"op":"change","schedule_id":hex(2),
            "revision":revision,"change":"cancel"}),
        ));
        let cancelled = row(&history, B);
        assert_eq!(cancelled["cancelled"], true);
        assert_eq!(cancelled["unsupported"], true);
        assert_eq!(cancelled["alternatives"][0]["title"], "Back");
        assert_eq!(row(&history, A)["controls"], json!([]));
        assert_eq!(
            project(&history).prepare(A, cancel_resolving(5, revision + 1, &[4])),
            Err(Error::Unsupported)
        );
        history.push(wire(
            6,
            A,
            json!({"op":"change","schedule_id":hex(5),
            "revision":revision + 1,"change":"cancel","resolves":[hex(4)]}),
        ));
        assert_eq!(row(&history, B), cancelled);
    }
}

#[test]
fn future_changes_require_organizer_authority_and_compete_with_normal_siblings() {
    let root = publish(&[], 10, A, create());
    let base = std::slice::from_ref(&root);
    let edit = publish(base, 2, A, edit(10, 1, "Ordinary"));
    let cancel = publish(base, 9, A, action("cancel", 10, 1));
    let op = json!({"op":"change","schedule_id":hex(10),"revision":1,
        "change":{"reschedule":{"zone":"new"}}});
    let mut records = vec![root, wire(1, B, op.clone()), wire(3, A, op.clone()), edit];
    permutations(&mut records, |history| {
        let winner = row(history, B);
        assert_eq!(winner["title"], "Ordinary");
        assert_eq!(winner["controls"], json!(["rsvp"]));
        assert_eq!(
            winner["alternatives"],
            json!([{
                "chat":"#general","id":"α","organizer":hex(0xab),"mine":false,
                "schedule_id":hex(3),"revision":2,"cancelled":false,
                "unsupported":true,"controls":[],"attendees":[],"rsvp":null
            }])
        );
    });
    records.push(wire(0, A, op));
    assert_eq!(row(&records, A)["unsupported"], true);
    records.push(cancel);
    let winner = row(&records, B);
    assert_eq!(winner["schedule_id"], hex(9));
    assert_eq!(winner["cancelled"], true);
    assert_eq!(winner["alternatives"][0]["unsupported"], true);
    assert_eq!(row(&records, A)["controls"], json!(["cancel"]));
    assert_eq!(
        project(&records).prepare(A, cancel_resolving(9, 2, &[0, 2])),
        Err(Error::Unsupported)
    );
    records.push(publish(&records, 11, A, cancel_resolving(9, 2, &[2])));
    let opaque_only = row(&records, A);
    assert_eq!(alternative_ids(&opaque_only), [0, 3].map(hex));
    assert_eq!(opaque_only["controls"], json!([]));
}

#[test]
fn unfamiliar_answers_affect_only_their_guest_and_can_be_superseded() {
    let mut records = vec![publish(&[], 10, A, create())];
    records.push(publish(&records, 1, B, answer(10, 1, "going")));
    records.push(wire(
        2,
        B,
        json!({"op":"answer","schedule_id":hex(10),
        "revision":1,"serial":2,"response":"maybe","future":true}),
    ));
    records.push(wire(
        3,
        C,
        json!({"op":"answer","schedule_id":hex(10),
        "revision":1,"serial":1,"response":"tentative"}),
    ));
    permutations(&mut records, |history| {
        let winner = row(history, A);
        assert_eq!(winner["title"], "Retreat");
        assert_eq!(winner["controls"], json!(["edit", "cancel"]));
        assert_eq!(winner["attendees"], json!([]));
        assert!(winner.get("disputed").is_none());
        for guest in [B, C] {
            let own = row(history, guest);
            assert_eq!(own["rsvp_unsupported"], true);
            assert_eq!(own["controls"], json!([]));
            assert_eq!(
                project(history).prepare(guest, answer(10, 1, "going")),
                Err(Error::Unsupported)
            );
        }
    });
    records.push(wire(
        4,
        B,
        json!({"op":"answer","schedule_id":hex(10),
        "revision":1,"serial":3,"response":"declined"}),
    ));
    assert_eq!(row(&records, B)["rsvp"], "declined");
    assert_eq!(row(&records, B)["controls"], json!(["rsvp"]));
    records.push(publish(&records, 5, A, edit(10, 1, "Changed")));
    assert_eq!(row(&records, C)["controls"], json!(["rsvp"]));
}

#[test]
fn malformed_extensions_and_references_are_not_future_schedules() {
    let mut history = vec![publish(&[], 10, A, create())];
    let original = row(&history, B);
    let change = json!({"op":"change","schedule_id":hex(10),"revision":1,
        "change":"later","future":true});
    for (i, (key, value)) in [
        ("schedule_id", json!(hex(10).to_uppercase())),
        ("schedule_id", json!(hex(11))),
        ("schedule_id", json!(false)),
        ("revision", json!(0)),
        ("revision", json!(2)),
        ("revision", json!(u64::MAX)),
        ("account", json!(hex(0xab))),
        ("organizer", json!(hex(0xab))),
        ("change", json!({})),
        ("change", json!(" ")),
        ("change", json!({"edit":null})),
        ("change", json!({"edit":{"title":"bad","future":true}})),
        (
            "change",
            json!({"edit":{"title":"bad","start_ms":1,"end_ms":0,"future":true}}),
        ),
        ("change", json!({"cancel":true})),
        ("change", json!({"cancel":null})),
        ("change", json!({"edit":{},"other":true})),
        (
            "change",
            json!({"edit":{"title":"X","start_ms":0,"end_ms":1},"other":true}),
        ),
        ("change", json!([])),
        ("future", json!("x".repeat(4096))),
    ]
    .into_iter()
    .enumerate()
    {
        let mut body = change.clone();
        body[key] = value;
        history.push(wire(30 + u8::try_from(i).unwrap(), A, body));
    }
    for id in [" ", "a\u{202e}b"] {
        history.push(wire(
            1,
            A,
            json!({"op":"schedule","id":id,"future":true,
            "details":{"title":"bad","start_ms":0,"end_ms":1}}),
        ));
    }
    assert_eq!(row(&history, B), original);
}

#[test]
fn malformed_or_unauthorized_records_cannot_consume_an_invitation() {
    let mut records = vec![publish(&[], 10, A, create())];
    let original = row(&records, B);
    for (event, account, body) in [
        (
            1,
            A,
            json!({"op":"schedule","id":"α","details":{"title":"","start_ms":0,"end_ms":1}}),
        ),
        (
            2,
            B,
            json!({"op":"change","schedule_id":hex(10),"revision":1,"change":"cancel"}),
        ),
        (
            3,
            A,
            json!({"op":"change","schedule_id":hex(10),"revision":2,"change":"cancel"}),
        ),
        (
            4,
            A,
            json!({"op":"change","schedule_id":hex(10),"revision":1,
            "change":{"edit":{"title":"X","start_ms":1,"end_ms":2,"all_day":true}}}),
        ),
        (
            5,
            A,
            json!({"op":"answer","schedule_id":hex(10),"revision":1,"serial":1,"response":"going"}),
        ),
        (
            6,
            B,
            json!({"op":"answer","schedule_id":hex(10),"revision":1,"serial":0,"response":"going"}),
        ),
        (
            7,
            C,
            json!({"op":"answer","schedule_id":hex(10),"revision":1,"serial":1,"response":"going","actor":hex(1)}),
        ),
        (
            8,
            B,
            json!({"op":"answer","schedule_id":hex(10),"revision":2,"serial":1,"response":"going"}),
        ),
        (
            9,
            A,
            json!({"op":"future","schedule_id":hex(10),"revision":1,"change":"cancel"}),
        ),
        (
            12,
            B,
            json!({"op":"answer","schedule_id":hex(10),"revision":1,"serial":1,"response":{"going":null}}),
        ),
    ] {
        records.push(Record {
            event: [event; 32],
            account,
            body: serde_json::to_vec(&body).unwrap(),
        });
    }
    records.push(Record {
        event: [11; 32],
        account: A,
        body: vec![0xff],
    });
    assert_eq!(row(&records, B), original);
    records.push(publish(&records, 13, A, edit(10, 1, "Valid")));
    assert_eq!(row(&records, A)["title"], "Valid");
}
