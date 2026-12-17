use std::{fs, path::Path};

use hegel::{TestCase, generators as gs};
use lalia::{
    Chat, Kind, MAX_ENVELOPE, Peer,
    calendar::{Coordinator, Effects, Error, Message},
};
use lalia_core::calendar::{Error as Core, MAX_EVENTS_PER_WRITER, State};
use serde_json::{Value, json};
use tempfile::tempdir;

fn open(path: &Path, local: &str, remote: &str) -> Coordinator {
    Coordinator::open(path, Peer::new(local.into(), remote.into()), local, remote).unwrap()
}

fn line(c: &mut Coordinator, action: Value) -> Effects {
    let input = json!({"op":"calendar","seq":7,"action":action});
    let effects = c.line(&serde_json::to_vec(&input).unwrap()).unwrap();
    assert_eq!(effects.seq, Some(7));
    effects
}

fn send(c: &mut Coordinator, action: Value) -> Message {
    let effects = line(c, action);
    assert_eq!(effects.error, None);
    let [message] = effects.send.as_slice() else {
        panic!("expected one message: {effects:?}");
    };
    let bytes = serde_json::to_vec(message).unwrap();
    assert!(bytes.len() < MAX_ENVELOPE);
    serde_json::from_slice(&bytes).unwrap()
}

fn deliver(c: &mut Coordinator, from: &str, message: Message) {
    let effects = c.receive(from, message);
    assert_eq!(effects.error, None);
    assert!(effects.seq.is_none() && effects.send.is_empty());
}

fn stale_reply(c: &mut Coordinator, from: &str, message: Message) {
    let before = c.view();
    let effects = c.receive(from, message);
    assert_eq!(effects.error, Some(Error::Core(Core::StaleRevision)));
    assert!(!effects.changed && effects.send.is_empty());
    assert_eq!(c.view(), before);
}

fn create() -> Value {
    json!({"op":"create","chat":"#dev","id":"α:../中","title":"Review 🌱",
        "description":"one\ntwo","start_ms":100,"end_ms":200})
}

fn edit(revision: u64) -> Value {
    json!({"op":"edit","chat":"#dev","id":"α:../中","revision":revision,
        "title":"Retrospective","start_ms":300,"end_ms":400})
}

fn cancel(revision: u64) -> Value {
    json!({"op":"cancel","chat":"#dev","id":"α:../中","revision":revision})
}

fn rsvp(revision: u64, response: &str) -> Value {
    json!({"op":"rsvp","chat":"#dev","id":"α:../中","revision":revision,"response":response})
}

fn shared(c: &Coordinator, local: &str) -> Value {
    let mut rows = c.view();
    for row in rows.as_array_mut().unwrap() {
        let mine = row["organizer"] == local;
        assert_eq!(row["mine"].take(), mine);
        let controls = if row["cancelled"] == true {
            json!([])
        } else if mine {
            json!(["edit", "cancel"])
        } else {
            json!(["rsvp"])
        };
        assert_eq!(row["controls"].take(), controls);
        if !mine {
            // Replay progress and the guest's answer history are private.
            let fields = row.as_object_mut().unwrap();
            fields.remove("rsvp_waiting");
            fields.remove("rsvp_reset");
        }
    }
    rows
}

#[test]
fn civil_dates_survive_replay_and_are_distinct_from_the_same_midnight_instants() {
    let dir = tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    let mut dates = create();
    dates["start_ms"] = json!(-86_400_000);
    dates["end_ms"] = json!(86_400_000);
    let mut timed = dates.clone();
    dates["all_day"] = true.into();
    let invite = send(&mut a, dates.clone());
    assert_eq!(json!(invite)["details"]["all_day"], true);
    let view = a.view();
    assert_eq!(view[0]["all_day"], true);
    assert_eq!(view[0]["start_date_ms"], -86_400_000);
    assert_eq!(view[0]["end_date_ms"], 86_400_000);
    assert!(view[0].get("start_ms").is_none() && view[0].get("end_ms").is_none());
    deliver(&mut b, "a", invite.clone());
    deliver(&mut a, "b", send(&mut b, rsvp(1, "going")));
    drop(a);
    let mut a = open(dir.path(), "a", "b");
    assert_eq!(a.connected().send, std::slice::from_ref(&invite));
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    let retry = line(&mut a, dates.clone());
    assert!(retry.error.is_none() && retry.send.is_empty());
    assert_eq!(a.view()[0]["rsvp"], "going");
    assert_eq!(
        line(&mut a, timed.clone()).error,
        Some(Error::Core(Core::Conflict))
    );
    let mut conflicting = json!(invite);
    conflicting["details"]
        .as_object_mut()
        .unwrap()
        .remove("all_day");
    assert_eq!(
        b.receive("a", serde_json::from_value(conflicting).unwrap())
            .error,
        Some(Error::Core(Core::Conflict))
    );

    timed["op"] = "edit".into();
    timed["revision"] = 1.into();
    let update = send(&mut a, timed);
    assert!(json!(update)["details"].get("all_day").is_none());
    deliver(&mut b, "a", update);
    assert_eq!(b.view()[0]["start_ms"], -86_400_000);
    assert!(b.view()[0].get("all_day").is_none());
    assert!(b.view()[0]["rsvp"].is_null());

    dates["op"] = "edit".into();
    dates["revision"] = 2.into();
    send(&mut a, dates);
    let closed = send(&mut a, cancel(3));
    deliver(&mut b, "a", closed);
    assert_eq!(b.view()[0]["all_day"], true);
    assert_eq!(b.view()[0]["cancelled"], true);
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
}

#[test]
fn a_legacy_timed_revision_cannot_overwrite_an_all_day_reschedule() {
    let dir = tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    let timed = send(&mut a, create());
    deliver(&mut b, "a", timed.clone());
    let mut change = edit(1);
    change["all_day"] = true.into();
    change["start_ms"] = 0.into();
    change["end_ms"] = 86_400_000.into();
    let dates = send(&mut a, change);
    drop(a);
    let mut a = open(dir.path(), "a", "b");

    // A pending edit from the old app and a guest that refused the new
    // envelope both still refer to the last timed revision.
    let stale = line(&mut a, edit(1));
    assert_eq!(stale.error, Some(Error::Core(Core::StaleRevision)));
    assert!(stale.send.is_empty());
    let previous = send(&mut b, rsvp(1, "going"));
    stale_reply(&mut a, "b", previous.clone());
    assert!(a.view()[0]["rsvp"].is_null());
    assert_eq!(a.connected().send, std::slice::from_ref(&dates));

    // After upgrading, even out-of-order replay can't revert the schedule.
    deliver(&mut b, "a", dates);
    deliver(&mut b, "a", timed);
    assert_eq!(b.view()[0]["all_day"], true);
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    assert!(b.connected().send.is_empty());
    deliver(&mut a, "b", send(&mut b, rsvp(2, "maybe")));
    stale_reply(&mut a, "b", previous);
    assert_eq!(a.view()[0]["rsvp"], "maybe");
}

#[test]
fn civil_date_boundaries_are_checked_on_command_receive_and_restore() {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    let mut action = create();
    action["all_day"] = true.into();
    action["start_ms"] = 0.into();
    action["end_ms"] = 86_400_000.into();
    let invite = a
        .command(serde_json::from_value(action.clone()).unwrap())
        .unwrap()
        .unwrap();
    let saved: Value = serde_json::from_slice(&a.save().unwrap()).unwrap();
    for (field, bad) in [("start_ms", -1), ("end_ms", 86_399_999), ("end_ms", 0)] {
        let mut invalid = action.clone();
        invalid[field] = bad.into();
        assert_eq!(
            a.command(serde_json::from_value(invalid).unwrap()),
            Err(Core::InvalidEvent)
        );
        let mut wire = json!(invite);
        wire["details"][field] = bad.into();
        assert_eq!(
            b.receive("a", serde_json::from_value(wire).unwrap()),
            Err(Core::InvalidEvent)
        );
        let mut snapshot = saved.clone();
        snapshot["rows"][0]["event"]["details"][field] = bad.into();
        assert_eq!(
            a.restore(&serde_json::to_vec(&snapshot).unwrap()),
            Err(Core::InvalidSnapshot)
        );
    }
    for (field, bad) in [
        ("all_day", Value::Null),
        ("all_day", json!("true")),
        ("organizer", json!("b")),
    ] {
        let mut invalid = action.clone();
        invalid[field] = bad.clone();
        assert!(serde_json::from_value::<lalia_core::calendar::Action>(invalid).is_err());
        let mut wire = json!(invite);
        wire["details"][field] = bad;
        assert!(serde_json::from_value::<Message>(wire).is_err());
    }
    assert_eq!(a.replay().collect::<Vec<_>>(), [invite]);
    assert_eq!(b.rows().count(), 0);
}

#[test]
fn offline_changes_replay_only_the_latest_owned_values_after_restart() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let mut a = open(path, "a", "b");
    let mut b = open(path, "b", "a");
    let invite = send(&mut a, create());
    let mut expected = json!([{"chat":"#dev","id":"α:../中","organizer":"a","revision":1,
        "mine":true,"controls":["edit","cancel"],
        "title":"Review 🌱","description":"one\ntwo","start_ms":100,"end_ms":200,
        "cancelled":false,"rsvp":null}]);
    assert_eq!(a.view(), expected);
    deliver(&mut b, "a", invite.clone());
    expected[0]["mine"] = false.into();
    expected[0]["controls"] = json!(["rsvp"]);
    assert_eq!(b.view(), expected);
    assert!(b.connected().send.is_empty());
    let yes = send(&mut b, rsvp(1, "going"));
    drop(b);
    let mut b = open(path, "b", "a");
    let waiting = b.view();
    assert_eq!(waiting[0]["rsvp"], "going");
    assert_eq!(waiting[0]["rsvp_waiting"], true);
    assert!(b.connected().send.is_empty());
    // An unreadable replacement never reaches the coordinator. Unrelated
    // traffic or another connection cannot confirm the old invitation.
    let mut unreadable = json!(invite);
    unreadable["revision"] = 2.into();
    unreadable["details"]["start_ms"] = json!("tomorrow");
    assert!(serde_json::from_value::<Message>(unreadable).is_err());
    assert!(b.connected().send.is_empty());
    let wrong = b.receive("c", invite.clone());
    assert_eq!(wrong.error, Some(Error::Core(Core::WrongPeer)));
    assert!(wrong.send.is_empty());
    let mut other = json!(invite);
    other["details"]["title"] = "Other".into();
    let conflict = b.receive("a", serde_json::from_value(other).unwrap());
    assert_eq!(conflict.error, Some(Error::Core(Core::Conflict)));
    assert!(conflict.send.is_empty());
    assert_eq!(b.view(), waiting);
    let confirmed = b.receive("a", invite.clone());
    assert!(confirmed.changed);
    assert_eq!(confirmed.send, std::slice::from_ref(&yes));
    assert!(b.view()[0].get("rsvp_waiting").is_none());
    // Repeated duplicates cannot elicit an unbounded stream of answers.
    let duplicate = b.receive("a", invite.clone());
    assert!(!duplicate.changed && duplicate.send.is_empty() && duplicate.error.is_none());
    assert!(b.connected().send.is_empty());
    assert_eq!(b.view(), waiting);
    let no = send(&mut b, rsvp(1, "declined"));
    assert!(b.view()[0].get("rsvp_waiting").is_none());
    deliver(&mut a, "b", no.clone());
    deliver(&mut a, "b", yes);
    deliver(&mut b, "a", invite.clone());
    assert_eq!(a.view()[0]["rsvp"], "declined");
    assert_eq!(shared(&a, "a"), shared(&b, "b"));

    let update = send(&mut a, edit(1));
    assert_eq!(
        line(&mut a, cancel(1)).error,
        Some(Error::Core(Core::StaleRevision))
    );
    drop(a);
    let mut a = open(path, "a", "b");
    assert_eq!(a.connected().send, std::slice::from_ref(&update));
    assert!(b.connected().send.is_empty());
    deliver(&mut b, "a", update.clone());
    deliver(&mut b, "a", invite.clone());
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    assert!(b.view()[0]["description"].is_null());
    assert!(b.view()[0]["rsvp"].is_null());
    assert_eq!(b.view()[0]["rsvp_reset"], true);
    assert!(b.view()[0].get("rsvp_waiting").is_none());
    b = restart(b, path, "b", "a");
    assert!(b.connected().send.is_empty());
    assert_eq!(
        line(&mut b, rsvp(1, "maybe")).error,
        Some(Error::Core(Core::StaleRevision))
    );
    let maybe = send(&mut b, rsvp(2, "maybe"));
    assert!(b.view()[0].get("rsvp_reset").is_none());
    assert!(b.connected().send.is_empty());
    deliver(&mut b, "a", invite.clone());
    assert_eq!(b.view()[0]["rsvp_waiting"], true);
    deliver(&mut a, "b", maybe.clone());
    stale_reply(&mut a, "b", no);
    assert_eq!(a.view()[0]["rsvp"], "maybe");

    let closed = send(&mut a, cancel(2));
    stale_reply(&mut a, "b", maybe);
    drop(a);
    let mut a = open(path, "a", "b");
    assert_eq!(a.connected().send, std::slice::from_ref(&closed));
    assert_eq!(
        line(&mut a, create()).error,
        Some(Error::Core(Core::Conflict))
    );
    assert_eq!(
        line(&mut a, edit(3)).error,
        Some(Error::Core(Core::Cancelled))
    );
    // Even a guest who missed every earlier update sees the tombstone.
    let other = tempdir().unwrap();
    let mut guest = open(other.path(), "b", "a");
    for c in [&mut b, &mut guest] {
        for m in [&closed, &invite, &update] {
            deliver(c, "a", m.clone());
        }
        assert_eq!(
            line(c, rsvp(3, "going")).error,
            Some(Error::Core(Core::Cancelled))
        );
        assert!(c.connected().send.is_empty());
        assert_eq!(shared(&a, "a"), shared(c, "b"));
        assert_eq!(c.view()[0]["cancelled"], true);
        assert!(c.view()[0]["rsvp"].is_null());
        assert!(c.view()[0].get("rsvp_reset").is_none());
    }
}

#[test]
fn answers_bind_to_one_occurrence_and_cannot_reserve_a_future_revision() {
    let dir = tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    deliver(&mut b, "a", send(&mut a, create()));
    let late = send(&mut b, rsvp(1, "going"));
    assert_eq!(
        json!(late),
        json!({"op":"rsvp","chat":"#dev","id":"α:../中",
        "revision":1,"reply":{"serial":1,"response":"going"}})
    );
    let mut early = json!(late);
    early["revision"] = json!(2);
    assert_eq!(
        a.receive("b", serde_json::from_value(early).unwrap()).error,
        Some(Error::Core(Core::InvalidReply))
    );
    let mut another = create();
    another["id"] = json!("α:../文");
    deliver(&mut b, "a", send(&mut a, another));
    deliver(&mut a, "b", late.clone());
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    assert!(a.view()[1]["rsvp"].is_null());
    let mut conflict = json!(late);
    conflict["reply"]["response"] = json!("maybe");
    assert_eq!(
        a.receive("b", serde_json::from_value(conflict).unwrap())
            .error,
        Some(Error::Core(Core::Conflict))
    );
    deliver(&mut b, "a", send(&mut a, edit(1)));
    stale_reply(&mut a, "b", late);
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    assert!(
        a.view()
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["rsvp"].is_null())
    );
}

#[test]
fn actors_and_chat_scope_are_bound_by_the_pair() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let mut a = open(path, "a", "b");
    let mut b = open(path, "b", "a");
    let invite = send(&mut a, create());
    assert_eq!(
        b.receive("c", invite.clone()).error,
        Some(Error::Core(Core::WrongPeer))
    );
    assert_eq!(b.view(), json!([]));
    deliver(&mut b, "a", invite.clone());
    for action in [edit(1), cancel(1)] {
        assert_eq!(
            line(&mut b, action).error,
            Some(Error::Core(Core::UnknownEvent))
        );
    }
    assert_eq!(
        line(&mut a, rsvp(1, "going")).error,
        Some(Error::Core(Core::UnknownEvent))
    );
    let mut forged = json!(invite);
    forged["organizer"] = json!("b");
    assert!(serde_json::from_value::<Message>(forged).is_err());
    let mut conflict = json!(invite);
    conflict["details"]["title"] = json!("different");
    assert_eq!(
        b.receive("a", serde_json::from_value(conflict).unwrap())
            .error,
        Some(Error::Core(Core::Conflict))
    );
    deliver(&mut a, "b", send(&mut b, create()));
    deliver(&mut a, "b", send(&mut b, rsvp(1, "going")));
    assert_eq!(shared(&a, "a"), shared(&b, "b"));
    assert_eq!(a.view()[0]["organizer"], "a");
    assert_eq!(a.view()[0]["rsvp"], "going");
    assert!(a.view()[1]["rsvp"].is_null());
    drop(a);

    let open_chats = |ids: &[&str]| {
        let chats = ids
            .iter()
            .map(|&id| Chat {
                id: id.into(),
                name: id.into(),
                kind: Kind::Dm,
            })
            .collect();
        let peer = Peer::new("a".into(), "b".into()).with_chats(chats).unwrap();
        Coordinator::open(path, peer, "a", "b").unwrap()
    };
    let mut restricted = open_chats(&["@team"]);
    assert_eq!(restricted.view(), json!([]));
    assert!(restricted.connected().send.is_empty());
    assert_eq!(
        restricted.receive("b", invite).error,
        Some(Error::Core(Core::NotAllowed))
    );
    assert_eq!(
        line(&mut restricted, edit(1)).error,
        Some(Error::Core(Core::NotAllowed))
    );
    let mut other = create();
    other["chat"] = json!("@team");
    other["start_ms"] = json!(0);
    let dm = send(&mut restricted, other);
    assert_eq!(restricted.connected().send, [dm]);
    drop(restricted);
    let mut all = open_chats(&["@team", "#dev"]);
    assert_eq!(all.view().as_array().unwrap().len(), 3);
    assert_eq!(all.view()[0]["chat"], "@team");
    assert!(all.view()[0]["rsvp"].is_null());
    assert_eq!(all.view()[1]["rsvp"], "going");
    assert_eq!(all.connected().send.len(), 2);
    assert_eq!(open(path, "a", "c").view(), json!([]));
}

#[test]
fn malformed_actions_and_failed_commits_never_publish() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let mut a = open(path, "a", "b");
    assert!(a.line(br#"{"op":"snapshot"}"#).is_none());
    assert_eq!(
        a.line(br#"{"op":"calendar","seq":"7"}"#).unwrap().error,
        Some(Error::InvalidCommand)
    );
    for (field, value) in [
        ("id", json!(" ")),
        ("title", json!("\u{feff}")),
        ("start_ms", json!(200)),
        ("end_ms", json!(99)),
        ("end_ms", json!(8_640_000_000_000_001i64)),
        ("start_ms", json!(1.5)),
        ("description", json!("x".repeat(8193))),
        ("organizer", json!("a")),
    ] {
        let mut invalid = create();
        invalid[field] = value;
        let effects = line(&mut a, invalid);
        assert!(effects.error.is_some() && effects.send.is_empty());
    }
    assert_eq!(a.view(), json!([]));
    let mut worst = create();
    worst["id"] = json!("\\".repeat(512));
    worst["title"] = json!("\"".repeat(512));
    worst["description"] = json!("\n\t".repeat(4096));
    send(&mut a, worst);
    let peer = Peer::new("a".into(), "b".into());
    assert!(Coordinator::open(path, peer.clone(), "a", "b").is_err());
    assert!(Coordinator::open(path, peer.clone(), "b", "a").is_err());
    let state = fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().unwrap() == "state")
        .unwrap();
    let before = a.view();
    fs::remove_file(&state).unwrap();
    fs::create_dir(&state).unwrap();
    let effects = line(&mut a, create());
    assert_eq!(effects.error, Some(Error::Storage));
    assert!(effects.send.is_empty());
    assert_eq!(a.view(), before);
    drop(a);
    fs::remove_dir(&state).unwrap();
    fs::write(&state, b"truncated").unwrap();
    assert!(matches!(
        Coordinator::open(path, peer, "a", "b"),
        Err(Error::Core(Core::InvalidSnapshot))
    ));
}

fn state(local: &str, remote: &str) -> State {
    State::new(Peer::new(local.into(), remote.into()), local, remote).unwrap()
}

fn write_snapshot(dir: &Path, saved: &Value) -> std::path::PathBuf {
    let pair = (&saved["local"], &saved["remote"]);
    let hash = blake3::hash(&serde_json::to_vec(&pair).unwrap());
    let path = dir.join(format!("calendar-{hash}.state"));
    let bytes = serde_json::to_vec(saved).unwrap();
    let checksum = blake3::hash(&bytes);
    fs::write(&path, [&checksum.as_bytes()[..], &bytes].concat()).unwrap();
    path
}

#[test]
fn identical_create_retry_preserves_the_answer_without_a_new_publication() {
    let dir = tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    deliver(&mut b, "a", send(&mut a, create()));
    deliver(&mut a, "b", send(&mut b, rsvp(1, "maybe")));
    drop(a);
    let mut a = open(dir.path(), "a", "b");
    let retry = line(&mut a, create());
    assert_eq!(retry.error, None);
    assert!(retry.send.is_empty());
    assert_eq!(a.view()[0]["rsvp"], "maybe");
    assert_eq!(a.view()[0]["revision"], 1);
    let mut different = create();
    different["title"] = json!("Another");
    assert_eq!(
        line(&mut a, different).error,
        Some(Error::Core(Core::Conflict))
    );
    send(&mut a, edit(1));
    assert_eq!(
        line(&mut a, create()).error,
        Some(Error::Core(Core::Conflict))
    );
}

#[test]
fn controls_and_direction_overrides_are_rejected_at_both_ends() {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    let mut action = create();
    action["description"] = json!("one\n\ttwo");
    let valid = a
        .command(serde_json::from_value(action).unwrap())
        .unwrap()
        .unwrap();
    for field in ["id", "title", "description"] {
        for invalid in [
            "x\0",
            "x\r",
            "x\u{202e}",
            "\u{061c}x",
            "x\u{2066}",
            "x\u{200f}",
            "x\u{2028}",
        ] {
            let mut action = create();
            action[field] = invalid.into();
            assert_eq!(
                state("a", "b").command(serde_json::from_value(action).unwrap()),
                Err(Core::InvalidEvent)
            );
            let mut raw = json!(valid);
            if field == "id" {
                raw[field] = invalid.into();
            } else {
                raw["details"][field] = invalid.into();
            }
            assert_eq!(
                b.receive("a", serde_json::from_value(raw).unwrap()),
                Err(Core::InvalidEvent)
            );
        }
    }
    assert!(b.receive("a", valid).unwrap());
    assert_eq!(
        b.rows()
            .next()
            .unwrap()
            .event
            .schedule
            .details
            .description
            .as_deref(),
        Some("one\n\ttwo")
    );
}

#[test]
fn cancelled_keys_count_against_only_their_organizer_even_after_restart() {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    for i in 0..MAX_EVENTS_PER_WRITER {
        let mut action = create();
        action["id"] = json!(i.to_string());
        a.command(serde_json::from_value(action).unwrap()).unwrap();
        let mut remove = cancel(1);
        remove["id"] = json!(i.to_string());
        let cancelled = a
            .command(serde_json::from_value(remove).unwrap())
            .unwrap()
            .unwrap();
        assert!(b.receive("a", cancelled).unwrap());
    }
    b.restore(&b.save().unwrap()).unwrap();
    assert_eq!(
        a.command(serde_json::from_value(create()).unwrap()),
        Err(Core::CalendarFull)
    );
    let extra = state("a", "b")
        .command(serde_json::from_value(create()).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(b.receive("a", extra), Err(Core::CalendarFull));
    let other = b
        .command(serde_json::from_value(create()).unwrap())
        .unwrap()
        .unwrap();
    assert!(a.receive("b", other).unwrap());
    assert!(a.rows().eq(b.rows()));
}

#[test]
fn optional_fields_follow_only_their_writer_across_rewrites() {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    a.command(serde_json::from_value(create()).unwrap())
        .unwrap();
    let mut saved: Value = serde_json::from_slice(&a.save().unwrap()).unwrap();
    let event = &mut saved["rows"][0]["event"];
    event["color"] = json!("green");
    event["details"]["venue"] = json!({"room":[1,2]});
    a.restore(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let invite = a.replay().next().unwrap();
    assert!(
        b.receive("a", serde_json::from_value(json!(invite)).unwrap())
            .unwrap()
    );
    let mut conflict = json!(invite);
    conflict["color"] = json!("blue");
    assert_eq!(
        b.receive("a", serde_json::from_value(conflict).unwrap()),
        Err(Core::Conflict)
    );
    b.command(serde_json::from_value(rsvp(1, "going")).unwrap())
        .unwrap();
    let mut saved: Value = serde_json::from_slice(&b.save().unwrap()).unwrap();
    let reply = &mut saved["rows"][0]["reply"];
    reply["rsvp_fields"] = json!({"note":"Late"});
    reply["guests"] = json!(2);
    b.restore(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let answer = b
        .command(serde_json::from_value(rsvp(1, "maybe")).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        json!(answer),
        json!({
            "op":"rsvp","chat":"#dev","id":"α:../中","revision":1,"note":"Late",
            "reply":{"serial":2,"response":"maybe","guests":2}
        })
    );
    assert!(
        a.receive("b", serde_json::from_value(json!(answer)).unwrap())
            .unwrap()
    );
    for state in [&mut a, &mut b] {
        state.restore(&state.save().unwrap()).unwrap();
    }
    assert!(a.rows().eq(b.rows()));
    assert_eq!(b.replay().collect::<Vec<_>>(), [answer]);
    for action in [edit(1), cancel(2)] {
        let update = a
            .command(serde_json::from_value(action).unwrap())
            .unwrap()
            .unwrap();
        let wire = json!(update);
        assert_eq!(wire["color"], "green");
        assert_eq!(wire["details"]["venue"], json!({"room":[1,2]}));
        assert!(wire.get("note").is_none());
        assert!(b.receive("a", update).unwrap());
        assert!(b.replay().next().is_none());
        assert_eq!(
            a.rows().next().unwrap().event,
            b.rows().next().unwrap().event
        );
        assert!(a.rows().next().unwrap().reply.is_none());
    }
}

#[test]
fn unsupported_semantics_are_never_treated_as_a_timed_schedule() {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    let mut input = create();
    input["private"] = json!("never publish");
    assert!(serde_json::from_value::<lalia_core::calendar::Action>(input).is_err());
    let event = a
        .command(serde_json::from_value(create()).unwrap())
        .unwrap()
        .unwrap();
    for (key, value) in [
        ("actor", json!("a")),
        ("all_day", json!(true)),
        ("extra", json!("x".repeat(4096))),
        ("nested", (0..20).fold(Value::Null, |v, _| json!([v]))),
    ] {
        let mut bad = json!(event);
        bad[key] = value;
        assert!(serde_json::from_value::<Message>(bad).is_err());
    }
    let mut required = json!(event);
    required["requires"] = json!(["recurrence"]);
    assert!(
        b.receive("a", serde_json::from_value(required).unwrap())
            .unwrap()
    );
    assert!(b.rows().next().unwrap().unsupported());
    assert_eq!(
        b.command(serde_json::from_value(rsvp(1, "going")).unwrap()),
        Err(Core::Unsupported)
    );
    let mut saved: Value = serde_json::from_slice(&a.save().unwrap()).unwrap();
    saved["rows"][0]["event"]["details"]["kind"] = json!("floating");
    let dir = tempdir().unwrap();
    let path = write_snapshot(dir.path(), &saved);
    let mut owner = open(dir.path(), "a", "b");
    let view = owner.view();
    assert_eq!(view[0]["unsupported"], true);
    assert_eq!(view[0]["controls"], json!([]));
    assert!(view[0].get("start_ms").is_none() && view[0].get("start_date_ms").is_none());
    assert_eq!(
        json!(owner.connected().send[0])["details"]["kind"],
        "floating"
    );
    assert_eq!(
        line(&mut owner, edit(1)).error,
        Some(Error::Core(Core::Unsupported))
    );
    let mut another = create();
    another["id"] = json!("other");
    send(&mut owner, another);
    let mut owner = restart(owner, dir.path(), "a", "b");
    assert_eq!(owner.connected().send.len(), 2);
    let rewritten: Value = serde_json::from_slice(&fs::read(path).unwrap()[32..]).unwrap();
    assert_eq!(rewritten["rows"][1], saved["rows"][0]);
    let closed = send(&mut owner, cancel(1));
    assert_eq!(json!(closed)["details"]["kind"], "floating");
    assert!(b.receive("a", closed).unwrap());
    assert!(b.rows().next().unwrap().event.cancelled);
}

#[test]
fn a_required_replacement_retires_the_old_invitation_and_its_answer() {
    let dir = tempdir().unwrap();
    let mut guest = open(dir.path(), "b", "a");
    let old: Message = serde_json::from_str(
        r##"{
        "op":"event","chat":"#dev","id":"α:../中","revision":1,"cancelled":false,
        "details":{"title":"Old","description":null,"start_ms":10,"end_ms":20}
    }"##,
    )
    .unwrap();
    deliver(&mut guest, "a", old.clone());
    send(&mut guest, rsvp(1, "going"));
    let replacement: Message = serde_json::from_str(
        r##"{
        "op":"event","chat":"#dev","id":"α:../中","revision":2,"cancelled":false,
        "details":{"title":"New","start_ms":30,"end_ms":40,"requires":["recurrence"]},
        "recurrence":{"days":[1,3]}
    }"##,
    )
    .unwrap();
    assert_eq!(
        guest.receive("c", replacement.clone()).error,
        Some(Error::Core(Core::WrongPeer))
    );
    assert_eq!(guest.view()[0]["rsvp"], "going");
    deliver(&mut guest, "a", replacement.clone());
    let mut guest = restart(guest, dir.path(), "b", "a");
    deliver(&mut guest, "a", old);
    deliver(&mut guest, "a", replacement.clone());
    assert_eq!(
        guest.view(),
        json!([{
            "chat":"#dev","id":"α:../中","organizer":"a","revision":2,"mine":false,
            "cancelled":false,"title":"New","description":null,"controls":[],
            "unsupported":true,"rsvp":null,"rsvp_reset":true
        }])
    );
    assert!(guest.connected().send.is_empty());
    for (revision, error) in [(1, Core::StaleRevision), (2, Core::Unsupported)] {
        assert_eq!(
            line(&mut guest, rsvp(revision, "maybe")).error,
            Some(Error::Core(error))
        );
    }
    let mut different = json!(replacement);
    different["recurrence"]["days"] = json!([2]);
    assert_eq!(
        guest
            .receive("a", serde_json::from_value(different).unwrap())
            .error,
        Some(Error::Core(Core::Conflict))
    );
    let mut closed = json!(replacement);
    closed["cancelled"] = true.into();
    closed["revision"] = 3.into();
    deliver(&mut guest, "a", serde_json::from_value(closed).unwrap());
    let mut guest = restart(guest, dir.path(), "b", "a");
    deliver(&mut guest, "a", replacement.clone());
    assert_eq!(guest.view()[0]["cancelled"], true);
    assert_eq!(guest.view()[0]["unsupported"], true);
    let mut reopen = json!(replacement);
    reopen["revision"] = 4.into();
    assert_eq!(
        guest
            .receive("a", serde_json::from_value(reopen).unwrap())
            .error,
        Some(Error::Core(Core::Conflict))
    );
}

#[test]
fn future_answers_replace_old_answers_without_poisoning_the_calendar() {
    let old = br##"{"local":"a","remote":"b","rows":[{"organizer":"a","event":{
        "chat":"#dev","id":"e","revision":1,"cancelled":false,
        "details":{"title":"Meeting","description":null,"start_ms":10,"end_ms":20}},
        "reply":{"serial":1,"response":"going"}}]}"##;
    let mut owner = state("a", "b");
    owner.restore(old).unwrap();
    let mut guest = state("b", "a");
    let base = json!({"op":"rsvp","chat":"#dev","id":"e","revision":1,
        "reply":{"serial":2,"response":"maybe"}});
    let mut serial = 2;
    for (in_reply, key, value) in [
        (false, "kind", json!("poll")),
        (true, "requires", json!(["guests"])),
        (true, "response", json!("attending_remotely")),
    ] {
        let mut future = base.clone();
        future["reply"]["serial"] = serial.into();
        let fields = if in_reply {
            &mut future["reply"]
        } else {
            &mut future
        };
        fields[key] = value;
        let message: Message = serde_json::from_value(future).unwrap();
        assert!(owner.receive("b", message.clone()).unwrap());
        let bytes = owner.save().unwrap();
        owner.restore(&bytes).unwrap();
        assert!(!owner.receive("b", message.clone()).unwrap());
        let row = owner.rows().next().unwrap();
        assert!(row.rsvp_unsupported());
        assert!(!row.unsupported());
        assert_eq!(owner.controls(row), ["edit", "cancel"]);
        assert_eq!(owner.replay().count(), 1);
        // A reader of the guest's journal also preserves both levels.
        let mut saved: Value = serde_json::from_slice(&bytes).unwrap();
        saved["local"] = "b".into();
        saved["remote"] = "a".into();
        guest.restore(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(guest.replay().collect::<Vec<_>>(), [message]);
        assert!(guest.controls(guest.rows().next().unwrap()).is_empty());
        let mut replace = rsvp(1, "going");
        replace["id"] = "e".into();
        assert_eq!(
            guest.command(serde_json::from_value(replace).unwrap()),
            Err(Core::Unsupported)
        );
        let mut conflict = base.clone();
        conflict["reply"]["serial"] = serial.into();
        assert_eq!(
            owner.receive("b", serde_json::from_value(conflict).unwrap()),
            Err(Core::Conflict)
        );
        serial += 1;
    }
    assert!(
        serde_json::from_value::<lalia_core::calendar::Action>(rsvp(1, "attending_remotely"))
            .is_err()
    );
    let mut known = base;
    known["reply"]["serial"] = serial.into();
    assert!(
        owner
            .receive("b", serde_json::from_value(known).unwrap())
            .unwrap()
    );
    assert!(!owner.rows().next().unwrap().rsvp_unsupported());
}

#[hegel::test]
fn an_opaque_answer_never_takes_control_of_the_schedule(tc: TestCase) {
    let dir = tempdir().unwrap();
    let mut owner = open(dir.path(), "a", "b");
    let mut action = create();
    if tc.draw(gs::booleans()) {
        action["all_day"] = true.into();
        action["start_ms"] = 0.into();
        action["end_ms"] = 86_400_000.into();
    }
    let invite = send(&mut owner, action);
    let mut expected = owner.view();

    // Downgrade a guest with an answer produced by a newer driver.
    let mut guest = state("b", "a");
    guest.receive("a", invite.clone()).unwrap();
    guest
        .command(serde_json::from_value(rsvp(1, "maybe")).unwrap())
        .unwrap();
    let mut saved: Value = serde_json::from_slice(&guest.save().unwrap()).unwrap();
    let answer = &mut saved["rows"][0]["reply"];
    answer["serial"] = tc
        .draw(gs::integers::<u64>().min_value(1).max_value((1 << 53) - 1))
        .into();
    match tc.draw(gs::sampled_from(vec!["response", "kind", "requires"])) {
        "response" => answer["response"] = "remotely".into(),
        key => {
            let fields = if tc.draw(gs::booleans()) {
                &mut answer["rsvp_fields"]
            } else {
                answer
            };
            fields[key] = json!(["guest-list"]);
        }
    }
    write_snapshot(dir.path(), &saved);
    let mut guest = open(dir.path(), "b", "a");
    assert_eq!(guest.view()[0]["rsvp_unsupported"], true);
    assert_eq!(guest.view()[0]["rsvp_waiting"], true);
    assert_eq!(guest.view()[0]["controls"], json!([]));
    assert!(guest.connected().send.is_empty());
    let replay = guest.receive("a", invite.clone());
    assert!(replay.changed && replay.error.is_none());
    let [answer] = replay.send.as_slice() else {
        panic!()
    };
    assert!(guest.view()[0].get("rsvp_waiting").is_none());
    assert_eq!(guest.view()[0]["rsvp_unsupported"], true);
    deliver(&mut owner, "b", answer.clone());
    expected[0]["rsvp_unsupported"] = true.into();
    assert_eq!(owner.view(), expected);
    owner = restart(owner, dir.path(), "a", "b");
    assert_eq!(owner.connected().send, [invite]);

    let closed = tc.draw(gs::booleans());
    let replacement = send(&mut owner, if closed { cancel(1) } else { edit(1) });
    stale_reply(&mut owner, "b", answer.clone());
    assert!(owner.view()[0].get("rsvp_unsupported").is_none());
    deliver(&mut guest, "a", replacement);
    assert!(guest.view()[0].get("rsvp_unsupported").is_none());
    assert_eq!(guest.view()[0]["rsvp_reset"] == true, !closed);
    assert_eq!(shared(&owner, "a"), shared(&guest, "b"));
}

#[test]
fn snapshot_additions_survive_edit_and_cancellation_but_are_never_published() {
    let mut a = state("a", "b");
    a.command(serde_json::from_value(create()).unwrap())
        .unwrap();
    let mut snapshot: Value = serde_json::from_slice(&a.save().unwrap()).unwrap();
    snapshot["future"] = json!({"settings":[1,2]});
    snapshot["rows"][0]["private"] = json!({"path":"secret/file"});
    a.restore(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
    for action in [edit(1), cancel(2)] {
        let message = a
            .command(serde_json::from_value(action).unwrap())
            .unwrap()
            .unwrap();
        assert!(!json!(message).to_string().contains("secret"));
        assert_eq!(a.replay().collect::<Vec<_>>(), [message]);
        let saved: Value = serde_json::from_slice(&a.save().unwrap()).unwrap();
        assert_eq!(saved["future"], snapshot["future"]);
        assert_eq!(saved["rows"][0]["private"], snapshot["rows"][0]["private"]);
    }
}

#[hegel::test]
fn calendar_validates_utc_intervals_at_both_ends(tc: TestCase) {
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    let mut action = create();
    let start = tc.draw(gs::integers::<i64>());
    let end = tc.draw(gs::integers::<i64>());
    action["start_ms"] = json!(start);
    action["end_ms"] = json!(end);
    let valid = -8_640_000_000_000_000 <= start && start < end && end <= 8_640_000_000_000_000;
    let result = a.command(serde_json::from_value(action).unwrap());
    assert_eq!(result.is_ok(), valid);
    let mut wire = json!(
        state("a", "b")
            .command(serde_json::from_value(create()).unwrap())
            .unwrap()
    );
    wire["details"]["start_ms"] = json!(start);
    wire["details"]["end_ms"] = json!(end);
    assert_eq!(
        b.receive("a", serde_json::from_value(wire).unwrap())
            .is_ok(),
        valid
    );
    assert!(a.rows().eq(b.rows()));
}

#[hegel::test]
fn calendar_arbitrary_offline_histories_converge_without_carrying_answers(tc: TestCase) {
    fn answer(a: &mut State, message: Message, current: u64) {
        let Message::Rsvp { revision, .. } = message else {
            panic!()
        };
        assert_eq!(
            a.receive("b", message).err(),
            (revision < current).then_some(Core::StaleRevision)
        );
    }
    let mut a = state("a", "b");
    let mut b = state("b", "a");
    let invite = a
        .command(serde_json::from_value(create()).unwrap())
        .unwrap()
        .unwrap();
    b.receive("a", invite.clone()).unwrap();
    let mut events = vec![invite];
    let mut replies = vec![];
    let mut revision = 1;
    let mut expected = None;
    let steps = tc.draw(gs::integers::<u8>().min_value(5).max_value(60));
    for _ in 0..steps {
        match tc.draw(gs::integers::<u8>().max_value(7)) {
            0 | 1 => {
                events.push(
                    a.command(serde_json::from_value(edit(revision)).unwrap())
                        .unwrap()
                        .unwrap(),
                );
                revision += 1;
                expected = None;
            }
            2 | 3 => {
                let response = tc.draw(gs::sampled_from(vec!["going", "maybe", "declined"]));
                let seen = b.rows().next().unwrap().event.revision;
                if seen == revision {
                    expected = Some(response);
                }
                replies.push(
                    b.command(serde_json::from_value(rsvp(seen, response)).unwrap())
                        .unwrap()
                        .unwrap(),
                );
            }
            4 if !replies.is_empty() => {
                answer(&mut a, tc.draw(gs::sampled_from(replies.clone())), revision);
            }
            5 => {
                let bytes = b.save().unwrap();
                b = state("b", "a");
                b.restore(&bytes).unwrap();
            }
            _ => {
                b.receive("a", tc.draw(gs::sampled_from(events.clone())))
                    .unwrap();
            }
        }
    }
    for message in b.replay().chain(replies.into_iter().rev()) {
        answer(&mut a, message, revision);
    }
    for message in a.replay().chain(events.into_iter().rev()) {
        b.receive("a", message).unwrap();
    }
    let row = a.rows().next().unwrap();
    let guest = b.rows().next().unwrap();
    assert_eq!(row.event, guest.event);
    assert_eq!(row.reply, guest.reply);
    assert_eq!(row.event.revision, revision);
    assert_eq!(
        json!(row.reply.as_ref().map(|r| &r.reply.response)),
        json!(expected)
    );
}

fn restart(mut c: Coordinator, path: &Path, local: &str, remote: &str) -> Coordinator {
    let replay = c.connected().send;
    let view = c.view();
    drop(c);
    let mut reopened = open(path, local, remote);
    assert_eq!(reopened.view(), view);
    assert_eq!(reopened.connected().send, replay);
    reopened
}

#[hegel::test]
fn independent_occurrences_survive_reordered_edits_and_cancellations(tc: TestCase) {
    let dir = tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    // Leave one invitation answered, reschedule one, and cancel the third.
    let keys = [("a", "one"), ("a", "two"), ("b", "one")];
    let roles = tc.draw(gs::permutations(&keys));
    let mut pending = vec![];
    let mut original_answers = std::collections::BTreeMap::new();
    let mut expected = vec![];
    let mut replay = vec![];
    for (owner, id) in keys {
        let (organizer, guest, other) = if owner == "a" {
            (&mut a, &mut b, "b")
        } else {
            (&mut b, &mut a, "a")
        };
        let action = |mut value: Value| {
            value["id"] = json!(id);
            value
        };
        let invite = send(organizer, action(create()));
        deliver(guest, owner, invite.clone());
        if id == "two" {
            // The guest has no event of its own under this ID.
            let denied = line(guest, action(cancel(1)));
            assert_eq!(denied.error, Some(Error::Core(Core::UnknownEvent)));
            assert!(denied.send.is_empty());
        }
        let yes = send(guest, action(rsvp(1, "going")));
        deliver(organizer, other, yes.clone());
        if (owner, id) == roles[0] {
            // The unchanged start time sorts before both reschedules.
            expected.insert(0, json!([owner, id, 1, false, "Review 🌱", "going"]));
            replay.extend([(owner, invite), (other, yes)]);
            continue;
        }
        original_answers.insert((owner, id.to_owned()), yes.clone());
        pending.extend([(owner, invite), (other, yes)]);

        let edits = tc.draw(gs::integers::<u64>().min_value(1).max_value(4));
        for revision in 1..=edits {
            let mut change = action(edit(revision));
            change["title"] = json!(format!("{owner}-{id}-{revision}"));
            pending.push((owner, send(organizer, change)));
        }
        let stale = line(organizer, action(cancel(edits)));
        assert_eq!(stale.error, Some(Error::Core(Core::StaleRevision)));
        assert!(stale.send.is_empty());
        let closed = (owner, id) == roles[1];
        if closed {
            pending.push((owner, send(organizer, action(cancel(edits + 1)))));
        }
        replay.push(pending.last().unwrap().clone());
        expected.push(json!([
            owner,
            id,
            edits + 1 + u64::from(closed),
            closed,
            format!("{owner}-{id}-{edits}"),
            null
        ]));
    }

    let restart_at = tc.draw(gs::integers::<usize>().max_value(pending.len() - 1));
    for (i, (from, message)) in tc.draw(gs::permutations(&pending)).into_iter().enumerate() {
        if i == restart_at {
            a = restart(a, dir.path(), "a", "b");
            b = restart(b, dir.path(), "b", "a");
        }
        let (receiver, sender, to) = if from == "a" {
            (&mut b, &mut a, "b")
        } else {
            (&mut a, &mut b, "a")
        };
        let before = receiver.view();
        let rejected = receiver.receive("c", message.clone());
        assert_eq!(rejected.error, Some(Error::Core(Core::WrongPeer)));
        assert!(!rejected.changed && rejected.send.is_empty());
        assert_eq!(receiver.view(), before);
        // Only the rescheduled/cancelled occurrences are in this queue.
        if let Message::Event(event) = &message {
            // Each queue contains one duplicate of the original and one
            // copy of each replacement. Only the original arriving first,
            // after reconnect, can elicit the saved revision-one answer.
            let answer = original_answers
                .remove(&(from, event.id.clone()))
                .filter(|_| i >= restart_at && event.revision == 1);
            let held = before.as_array().unwrap().iter().any(|row| {
                row["organizer"] == from
                    && row["id"] == event.id
                    && row["revision"] == event.revision
                    && row["rsvp_waiting"] == true
            });
            assert_eq!(held, answer.is_some());
            let effects = receiver.receive(from, message);
            assert!(effects.seq.is_none() && effects.error.is_none());
            assert_eq!(effects.send, answer.as_slice());
            if let Some(answer) = answer {
                assert!(effects.changed);
                stale_reply(sender, to, answer);
            }
        } else {
            stale_reply(receiver, from, message);
        }
    }
    let rows = shared(&a, "a");
    assert_eq!(rows, shared(&b, "b"));
    let actual: Vec<_> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            json!([
                r["organizer"],
                r["id"],
                r["revision"],
                r["cancelled"],
                r["title"],
                r["rsvp"]
            ])
        })
        .collect();
    assert_eq!(actual, expected);

    // Only the unchanged occurrence can replay an answer.
    let invites = [("a", a.connected().send), ("b", b.connected().send)];
    for client in [&a, &b] {
        for row in client.view().as_array().unwrap() {
            // Same chat and ID can belong to both endpoints.
            let guest = row["mine"] == false;
            assert_eq!(row["rsvp_waiting"] == true, guest && row["revision"] == 1);
            assert_eq!(
                row["rsvp_reset"] == true,
                guest && row["revision"] != 1 && row["cancelled"] == false
            );
        }
    }
    let mut sent = vec![];
    for (from, events) in invites {
        let (to, guest) = if from == "a" {
            ("b", &mut b)
        } else {
            ("a", &mut a)
        };
        for event in events {
            assert!(matches!(event, Message::Event(_)));
            let effects = guest.receive(from, event.clone());
            assert!(effects.error.is_none());
            assert_eq!(effects.changed, !effects.send.is_empty());
            sent.push((from, event));
            sent.extend(effects.send.into_iter().map(|answer| (to, answer)));
        }
    }
    assert_eq!(sent.len(), replay.len());
    assert!(replay.iter().all(|entry| sent.contains(entry)));
}
