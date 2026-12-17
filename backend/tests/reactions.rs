use hegel::{TestCase, generators as gs};
use lalia::{Ack, Frame, Input, Membership, Peer, State, driver::Driver};
use serde_json::json;

fn change(msg: &str, want: bool, op: usize) -> Input {
    serde_json::from_value(json!({"op":"react","chat":"#dev","msg":msg,
        "emoji":"👍","want":want,"opid":op.to_string()}))
    .unwrap()
}

fn post() -> Input {
    serde_json::from_value(json!({"op":"submit","chat":"#dev","id":"1","text":"hello"})).unwrap()
}

fn connected(peer: &Peer) -> State {
    peer.restore(State::default())
        .unwrap()
        .step(Input::Connected)
        .unwrap()
        .0
}

#[test]
fn one_person_can_send_hundreds_of_distinct_reactions_on_one_post() {
    let a = Peer::new("a".into(), "b".into());
    let b = Peer::new("b".into(), "a".into());
    let (alice, mut sends) = connected(&a).step(post()).unwrap();
    let send = sends.pop().unwrap();
    let mut bob = b
        .receive(&connected(&b), send.post().unwrap().clone())
        .unwrap();
    let mut alice = alice
        .step(Input::Handoff {
            send,
            response: Some(Ack::ACCEPTED),
        })
        .unwrap()
        .0;
    let mut expected = json!({});
    let pictographs = ('🌀'..='🗿').map(|c| c.to_string());
    for emoji in pictographs.chain(["👩🏽‍🚀".into(), "🇬🇧".into(), "custom label".into()])
    {
        let (next, sends) = alice
            .step(Input::React {
                chat: "#dev".into(),
                msg: "1".into(),
                opid: emoji.clone(),
                emoji: emoji.clone(),
                want: true,
            })
            .unwrap();
        alice = next;
        let [send] = sends.as_slice() else {
            panic!("expected one handoff")
        };
        let Frame::Reaction { reaction } = &send.frame else {
            panic!("expected reaction")
        };
        bob = b.receive_reaction(&bob, reaction.clone()).unwrap();
        expected[emoji] = json!({"members":["a"],"pending":false});
    }
    assert_eq!(bob.rows()[0].view()["reactions"], expected);
}

// Sixteen legitimate-sized frames together fill the row's key budget.
fn large_key(i: usize) -> String {
    format!("{i:04}{}", "👍".repeat((64 * 1024 - 128 - 4) / 4))
}

fn remote(emoji: String, generation: u64, want: bool) -> Membership {
    Membership {
        chat: "#dev".into(),
        msg: "1".into(),
        emoji,
        want,
        generation,
    }
}

fn full_receiver(path: &std::path::Path) -> Driver {
    let peer = Peer::new("b".into(), "a".into());
    let Input::Submit { message } = post() else {
        unreachable!()
    };
    let mut state = peer.receive(&connected(&peer), message).unwrap();
    for i in 0..16 {
        let reaction = remote(large_key(i), 2, false);
        assert!(
            json!(Frame::Reaction {
                reaction: reaction.clone()
            })
            .to_string()
            .len()
                <= lalia::MAX_ENVELOPE
        );
        state = peer.receive_reaction(&state, reaction).unwrap();
    }
    assert_eq!(state.rows()[0].view()["reactions"], json!({}));

    std::fs::write(path, serde_json::to_vec(&state).unwrap()).unwrap();
    let mut driver = Driver::paired(path, peer).unwrap();
    driver.apply(Input::Connected).unwrap();
    driver
}

#[test]
fn removal_only_frames_consume_space_but_duplicates_and_existing_keys_keep_working() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = full_receiver(&path);
    for want in [true, false] {
        let frame = Frame::Reaction {
            reaction: remote("new".into(), 1, want),
        };
        assert!(matches!(
            driver.receive_update(frame).unwrap(),
            (Ack::Rejected { .. }, false)
        ));
    }
    let (reply, sends) = driver.line(
        br##"{"op":"react","chat":"#dev","msg":"a:1","emoji":"new","want":true,"opid":"again"}"##,
    );
    assert!(reply["error"].is_string() && reply.get("storage_error").is_none());
    assert!(sends.is_empty());
    let known = |generation, want| Frame::Reaction {
        reaction: remote(large_key(0), generation, want),
    };
    assert_eq!(
        driver.receive_update(known(1, true)).unwrap(),
        (Ack::ACCEPTED, false)
    );
    assert_eq!(driver.writes(), 0);
    assert_eq!(
        driver.receive_update(known(3, true)).unwrap(),
        (Ack::ACCEPTED, true)
    );

    // A refusal doesn't consume the opid. Share a key already in the map.
    let command = json!({"op":"react","chat":"#dev","msg":"a:1","emoji":large_key(0),"want":true,"opid":"again"});
    let (reply, sends) = driver.line(command.to_string().as_bytes());
    assert_eq!(sends.len(), 1);
    assert_eq!(
        reply["rows"][0]["reactions"][large_key(0)]["members"],
        json!(["a", "will"])
    );
    drop(driver);
    let mut driver = Driver::paired(&path, Peer::new("b".into(), "a".into())).unwrap();
    assert_eq!(driver.apply(Input::Connected).unwrap(), sends);
    assert_eq!(
        driver.receive_update(known(2, false)).unwrap(),
        (Ack::ACCEPTED, false)
    );
    assert!(driver.apply(change("a:1", true, 1)).is_err());
}

#[test]
fn legacy_rows_over_budget_can_still_remove_and_restore_existing_reactions() {
    let mut saved = json!(State::default().step(post()).unwrap().0);
    for i in 0..16 {
        saved["rows"][0]["reactions"][large_key(i)] = json!({"members":[],"settled":false});
    }
    saved["rows"][0]["reactions"]["👍"] = json!({"members":[["will",true]],"settled":true});
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    std::fs::write(&path, saved.to_string()).unwrap();
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(Input::Online { value: true }).unwrap();
    driver.apply(change("1", false, 1)).unwrap();
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    assert_eq!(
        driver.snapshot(None, None)["rows"][0]["reactions"],
        json!({})
    );
    let react = |emoji: &str| Input::Reacted {
        chat: "#dev".into(),
        msg: "1".into(),
        member: "mira".into(),
        emoji: emoji.into(),
        want: true,
        opid: "new".into(),
    };
    assert!(driver.apply(react("new")).is_err());
    driver.apply(react("👍")).unwrap();
    driver.apply(change("1", true, 2)).unwrap();
    driver.apply(change("1", false, 1)).unwrap();
    assert_eq!(
        driver.snapshot(None, None)["rows"][0]["reactions"]["👍"]["members"],
        json!(["will", "mira"])
    );
}

#[hegel::test]
fn refusal_ends_only_the_current_change_and_success_retries_uncertainty(tc: TestCase) {
    let peer = Peer::new("a".into(), "b".into());
    let (state, mut posts) = connected(&peer).step(post()).unwrap();
    let post = posts.pop().unwrap();
    let accepted = Input::Handoff {
        send: post,
        response: Some(Ack::ACCEPTED),
    };
    let mut state = state.step(accepted.clone()).unwrap().0;
    // A refusal can restore a previously accepted add, not just discard one.
    let mut settled = tc.draw(gs::booleans());
    if settled {
        let (added, mut sends) = state.step(change("1", true, 0)).unwrap();
        state = added
            .step(Input::Handoff {
                send: sends.pop().unwrap(),
                response: Some(Ack::ACCEPTED),
            })
            .unwrap()
            .0;
    }
    let mut expected = json!({});
    if settled {
        expected["👍"] = json!({"members":["will"],"pending":false});
    }
    assert_eq!(state.rows()[0].view()["reactions"], expected);
    let refused = Ack::Rejected {
        reason: "not permitted".into(),
    };
    let deferred = Ack::Deferred {
        reason: "not ready".into(),
    };
    let stale = |state: &State, send| {
        let response = tc.draw(gs::sampled_from(&[
            None,
            Some(refused.clone()),
            Some(deferred.clone()),
            Some(Ack::ACCEPTED),
        ]));
        let old = Input::Handoff { send, response };
        assert!(state.reaction_error(&old).is_none());
        assert_eq!(state.step(old).unwrap(), (state.clone(), vec![]));
    };
    let mut history = Vec::<lalia::Send>::new();
    let mut want = settled;
    let count = tc.draw(gs::integers::<usize>().min_value(2).max_value(15));
    for op in 1..=count {
        want = !want;
        let (next, mut sends) = state.step(change("1", want, op)).unwrap();
        assert_eq!(sends.len(), 1);
        let send = sends.pop().unwrap();
        state = next;
        if !history.is_empty() {
            let i = tc.draw(gs::integers::<usize>().max_value(history.len() - 1));
            stale(&state, history[i].clone());
        }
        if op < count && tc.draw(gs::booleans()) {
            state = state
                .step(Input::Handoff {
                    send: send.clone(),
                    response: Some(Ack::ACCEPTED),
                })
                .unwrap()
                .0;
            settled = want;
        }
        history.push(send);
    }
    let current = history.pop().unwrap();
    // Leave another emoji on the same message in flight across the refusal.
    let heart = json!({"op":"react","chat":"#dev","msg":"1","emoji":"❤️",
                       "want":true,"opid":"heart"});
    let (state, hearts) = state.step(serde_json::from_value(heart).unwrap()).unwrap();
    assert_eq!(hearts.len(), 1);
    let response = tc.draw(gs::booleans()).then_some(deferred.clone());
    let (state, effects) = state
        .step(Input::Handoff {
            send: current.clone(),
            response,
        })
        .unwrap();
    assert!(effects.is_empty());
    let members = if want { vec!["will"] } else { vec![] };
    assert_eq!(
        state.rows()[0].view()["reactions"]["👍"],
        json!({"members":members,"pending":true})
    );
    // Either a replayed acceptance or progress on another post wakes
    // exactly one retry on this route. The second acceptance does not.
    let other = json!({"op":"submit","chat":"#dev","id":"2","text":"other"});
    let (state, mut sends) = state.step(serde_json::from_value(other).unwrap()).unwrap();
    assert_eq!(sends.len(), 1);
    let progress = Input::Handoff {
        send: sends.pop().unwrap(),
        response: Some(Ack::ACCEPTED),
    };
    let (first, second) = if tc.draw(gs::booleans()) {
        (progress, accepted)
    } else {
        (accepted, progress)
    };
    let (state, retry) = state.step(first).unwrap();
    assert_eq!(retry, std::slice::from_ref(&current));
    let (state, effects) = state.step(second).unwrap();
    assert!(effects.is_empty());
    let reject = Input::Handoff {
        send: current,
        response: Some(refused.clone()),
    };
    assert_eq!(state.reaction_error(&reject), Some("not permitted"));
    let (state, effects) = state.step(reject).unwrap();
    assert!(effects.is_empty());
    for send in history {
        stale(&state, send);
    }
    let mut expected = json!({"❤️":{"members":["will"],"pending":true}});
    if settled {
        expected["👍"] = json!({"members":["will"],"pending":false});
    }
    assert_eq!(state.rows()[0].view()["reactions"], expected);
    let (offline, _) = state.step(Input::Disconnected).unwrap();
    let (_, retried) = offline.step(Input::Connected).unwrap();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].frame, hearts[0].frame);
}

#[test]
fn a_full_peer_rolls_back_the_sender_with_one_unsolicited_notice() {
    let dir = tempfile::tempdir().unwrap();
    // The peers agree on the post but have different retained key sets.
    let mut receiver = full_receiver(&dir.path().join("receiver"));
    let peer = Peer::new("a".into(), "b".into());
    let path = dir.path().join("chat");
    let mut driver = Driver::paired(&path, peer.clone()).unwrap();
    driver.apply(Input::Connected).unwrap();
    let post = driver.apply(post()).unwrap().pop().unwrap();
    let receipt = receiver.receive_frame(post.frame.clone()).unwrap();
    assert_eq!(receipt, Ack::ACCEPTED);
    driver
        .apply(Input::Handoff {
            send: post,
            response: Some(receipt),
        })
        .unwrap();
    let send = driver.apply(change("1", true, 1)).unwrap().pop().unwrap();
    assert_eq!(
        driver.snapshot(None, None)["rows"][0]["reactions"]["👍"],
        json!({"members":["will"],"pending":true})
    );
    let response = receiver.receive_frame(send.frame.clone()).unwrap();
    let Ack::Rejected { reason } = &response else {
        panic!("full peer should refuse the new key")
    };
    let expected = format!("Reaction refused: {reason}");
    assert_eq!(receiver.writes(), 0);
    assert_eq!(
        receiver.snapshot(None, None)["rows"][0]["reactions"],
        json!({})
    );
    let effects = driver
        .apply(Input::Handoff {
            send,
            response: Some(response),
        })
        .unwrap();
    assert!(effects.is_empty());

    for line in [
        r#"{"op":"snapshot","seq":1}"#,
        r#"{"op":"snapshot"}"#,
        r##"{"op":"retry","chat":"#dev","id":"1"}"##,
    ] {
        let (reply, _) = driver.line(line.as_bytes());
        assert!(reply["error"].is_null(), "{reply}");
        assert_eq!(reply["rows"][0]["reactions"], json!({}));
        assert_eq!(reply["rows"][0]["status"], "sent");
    }
    let notice = driver.snapshot(None, None);
    assert_eq!(notice["error"], expected);
    assert!(notice.get("storage_error").is_none());
    assert!(driver.snapshot(None, None)["error"].is_null());
    drop(driver);
    let mut reopened = Driver::paired(&path, peer).unwrap();
    assert!(reopened.apply(Input::Connected).unwrap().is_empty());
    // The sender already applied this command before the peer refused it.
    assert!(reopened.apply(change("1", true, 1)).unwrap().is_empty());
    assert_eq!(
        reopened.snapshot(None, None)["rows"][0]["reactions"],
        json!({})
    );
}

#[test]
fn waiting_reactions_are_cancelled_when_a_post_is_rejected() {
    let peer = Peer::new("a".into(), "b".into());
    let (state, mut sends) = connected(&peer).step(post()).unwrap();
    let (state, _) = state.step(change("1", true, 1)).unwrap();
    let (state, _) = state
        .step(Input::Handoff {
            send: sends.pop().unwrap(),
            response: Some(Ack::Rejected {
                reason: "denied".into(),
            }),
        })
        .unwrap();
    assert_eq!(state.rows()[0].view()["reactions"], json!({}));
    assert!(state.step(change("1", true, 2)).is_err());
}

#[hegel::test]
fn last_intent_survives_reordered_frames_lost_acks_and_reconnect(tc: TestCase) {
    let a = Peer::new("a".into(), "b".into());
    let b = Peer::new("b".into(), "a".into());
    let (alice, mut sends) = connected(&a).step(post()).unwrap();
    let send = sends.pop().unwrap();
    let mut bob = b
        .receive(&connected(&b), send.post().unwrap().clone())
        .unwrap();
    let mut alice = alice
        .step(Input::Handoff {
            send,
            response: Some(Ack::ACCEPTED),
        })
        .unwrap()
        .0;
    let on_own = tc.draw(gs::booleans());
    let (sender, receiver, peer, msg, author) = if on_own {
        (&mut alice, &mut bob, &b, "1", "a")
    } else {
        (&mut bob, &mut alice, &a, "a:1", "b")
    };
    let mut history = vec![];
    let mut latest = false;
    let mut remote = false;
    let mut delivered = 0;
    let trace = tc.draw(
        gs::vecs(gs::tuples!(gs::booleans(), gs::booleans(), gs::booleans()))
            .min_size(3)
            .max_size(32),
    );
    for (i, (want, deliver, answer)) in trace.into_iter().enumerate() {
        let (next, effects) = sender.step(change(msg, want, i)).unwrap();
        assert_eq!(effects.len(), usize::from(latest != want));
        latest = want;
        *sender = next;
        history.extend(effects);
        let (again, effects) = sender.step(change(msg, !want, i)).unwrap();
        assert!(effects.is_empty());
        assert_eq!(&again, sender);
        if deliver && !history.is_empty() {
            let index = tc.draw(gs::integers::<usize>().max_value(history.len() - 1));
            let send = history[index].clone();
            let Frame::Reaction { reaction } = serde_json::from_value(json!(send.frame)).unwrap()
            else {
                panic!("expected reaction")
            };
            *receiver = peer.receive_reaction(receiver, reaction).unwrap();
            if index + 1 > delivered {
                delivered = index + 1;
                // Every emitted intent alternates, starting with an add.
                remote = delivered % 2 == 1;
            }
            if answer {
                *sender = sender
                    .step(Input::Handoff {
                        send,
                        response: Some(Ack::ACCEPTED),
                    })
                    .unwrap()
                    .0;
            }
        }
        let remote_row = receiver.rows()[0].view();
        assert_eq!(
            remote_row["reactions"]["👍"]["members"] == json!([author]),
            remote
        );
        let local = sender.rows()[0].view();
        assert_eq!(
            local["reactions"]["👍"]["members"] == json!(["will"]),
            latest
        );
        if latest != remote {
            assert_eq!(local["reactions"]["👍"]["pending"], true);
        }
    }
    let offline = sender.step(Input::Disconnected).unwrap().0;
    let (next, effects) = offline.step(Input::Connected).unwrap();
    *sender = next;
    for send in effects {
        let Frame::Reaction { reaction } = send.frame.clone() else {
            panic!("unexpected post")
        };
        *receiver = peer.receive_reaction(receiver, reaction).unwrap();
        *sender = sender
            .step(Input::Handoff {
                send,
                response: Some(Ack::ACCEPTED),
            })
            .unwrap()
            .0;
    }
    assert_eq!(
        receiver.rows()[0].view()["reactions"]["👍"]["members"] == json!([author]),
        latest
    );
    assert_ne!(sender.rows()[0].view()["reactions"]["👍"]["pending"], true);
}

#[test]
fn reactions_wait_for_posts_and_recover_after_a_lost_removal_ack() {
    let dir = tempfile::tempdir().unwrap();
    let a = Peer::new("a".into(), "b".into());
    let b = Peer::new("b".into(), "a".into());
    let mut alice = Driver::paired(&dir.path().join("a"), a.clone()).unwrap();
    let mut bob = Driver::paired(&dir.path().join("b"), b.clone()).unwrap();
    alice.apply(post()).unwrap();
    assert!(alice.apply(change("1", true, 1)).unwrap().is_empty());
    let mut sends = alice.apply(Input::Connected).unwrap();
    assert_eq!(sends.len(), 1);
    bob.apply(Input::Connected).unwrap();
    let send = sends.pop().unwrap();
    let response = Some(bob.receive_frame(send.frame.clone()).unwrap());
    let add = alice
        .apply(Input::Handoff { send, response })
        .unwrap()
        .pop()
        .unwrap();
    bob.receive_frame(add.frame.clone()).unwrap();
    let remove = alice.apply(change("1", false, 2)).unwrap().pop().unwrap();
    bob.receive_frame(remove.frame.clone()).unwrap();
    drop((alice, bob));
    let mut alice = Driver::paired(&dir.path().join("a"), a).unwrap();
    let mut bob = Driver::paired(&dir.path().join("b"), b).unwrap();
    let retry = alice.apply(Input::Connected).unwrap().pop().unwrap();
    assert_eq!(remove, retry);
    bob.apply(Input::Connected).unwrap();
    bob.receive_frame(add.frame).unwrap();
    let response = Some(bob.receive_frame(retry.frame.clone()).unwrap());
    assert_eq!(bob.writes(), 0);
    alice
        .apply(Input::Handoff {
            send: retry,
            response,
        })
        .unwrap();
    for driver in [&mut alice, &mut bob] {
        assert_eq!(
            driver.snapshot(None, None)["rows"][0]["reactions"],
            json!({})
        );
    }
}
