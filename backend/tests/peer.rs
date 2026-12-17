use hegel::{TestCase, generators as gs};
use lalia::{Ack, Envelope, Input, Membership, Peer, Send, State, directory};
use serde_json::json;

fn submit(id: &str, reply: Option<&str>) -> Input {
    serde_json::from_value(json!({
        "op":"submit", "chat":"#dev", "id":id, "text":id, "reply":reply,
    }))
    .unwrap()
}

fn deliver(receiver: &mut State, peer: &Peer, message: Envelope) -> Ack {
    match peer.receive(receiver, message) {
        Ok(next) => {
            *receiver = next;
            Ack::ACCEPTED
        }
        Err(ack) => ack,
    }
}

fn answer(sender: &mut State, send: Send, response: Option<Ack>) -> Vec<Send> {
    let (next, sends) = sender.step(Input::Handoff { send, response }).unwrap();
    *sender = next;
    sends
}

fn post(id: &str, text: &str, reply: Option<&str>) -> Envelope {
    serde_json::from_value(json!({"chat":"#dev","id":id,"text":text,"reply":reply})).unwrap()
}

fn reaction(msg: &str) -> Membership {
    serde_json::from_value(json!({"chat":"#dev","msg":msg,"emoji":"👍","generation":1,"want":true}))
        .unwrap()
}

fn reconnect(peer: &Peer, state: State) -> (State, Vec<Send>) {
    peer.restore(state).unwrap().step(Input::Connected).unwrap()
}

#[test]
fn late_failures_cannot_cancel_a_retry_or_erase_a_receipt() {
    let (online, _) = State::default().step(Input::Connected).unwrap();
    let (mut sender, mut sends) = online.step(submit("m", None)).unwrap();
    let first = sends.pop().unwrap();
    answer(&mut sender, first.clone(), None);
    let (mut sender, mut sends) = sender
        .step(Input::Retry {
            chat: "#dev".into(),
            id: "m".into(),
        })
        .unwrap();
    let retry = sends.pop().unwrap();
    let refusal = Some(Ack::Rejected {
        reason: "late".into(),
    });
    let outstanding = sender.clone();
    assert!(answer(&mut sender, first.clone(), refusal.clone()).is_empty());
    assert_eq!(sender, outstanding);

    // A receipt for the first attempt settles the logical message.
    answer(&mut sender, first, Some(Ack::ACCEPTED));
    assert_eq!(sender.rows()[0].view()["peer"], true);
    let confirmed = sender.clone();
    assert!(answer(&mut sender, retry, refusal).is_empty());
    assert_eq!(sender, confirmed);
}

struct Post {
    id: String,
    status: &'static str,
    attempts: Vec<Send>,
    saved: bool,
    confirmed: bool,
}

#[derive(Default)]
struct Machine {
    state: State,
    online: bool,
    posts: Vec<Post>,
}

impl Machine {
    fn route(&mut self, online: bool) {
        if online != self.online {
            let requeue = if online { "unconfirmed" } else { "sending" };
            for post in &mut self.posts {
                if post.status == requeue {
                    post.status = "queued";
                }
            }
            self.online = online;
        }
        self.step(if online {
            Input::Connected
        } else {
            Input::Disconnected
        });
    }

    fn submit(&mut self) {
        // Both authors use the same local IDs.
        let id = self.posts.len().to_string();
        let input = submit(&id, None);
        self.posts.push(Post {
            id,
            status: "queued",
            attempts: vec![],
            saved: false,
            confirmed: false,
        });
        self.step(input);
    }

    fn step(&mut self, input: Input) {
        let (next, sends) = self.state.step(input).unwrap();
        self.state = next;
        assert_eq!(self.state.online(), self.online);
        let mut sends = sends.into_iter();
        for post in &mut self.posts {
            if self.online && post.status == "queued" {
                let send = sends.next().unwrap();
                assert_eq!(send.post().unwrap().id, post.id);
                assert_eq!(send.attempt, post.attempts.len() as u64 + 1);
                post.attempts.push(send);
                post.status = "sending";
            }
        }
        assert_eq!(sends.next(), None);
    }

    fn check(&self, remote: &str, other: &Machine) {
        let rows: Vec<_> = self.state.rows().iter().map(|r| r.view()).collect();
        let saved = other.posts.iter().filter(|p| p.saved);
        assert_eq!(rows.len(), self.posts.len() + saved.clone().count());
        for post in &self.posts {
            let row = rows.iter().find(|r| r["id"] == post.id).unwrap();
            assert_eq!(row["status"], post.status);
            // Count actual sends, including retries, across all transitions.
            assert_eq!(row["attempt"], post.attempts.len());
            // Saved and confirmed are independent, write-once facts.
            assert_eq!(row["peer"], post.confirmed);
            assert_eq!(row["history"], false);
            assert_eq!(row["device"], false);
            if post.confirmed {
                assert!(post.saved);
                assert_eq!(row["status"], "sent");
            }
            if post.status == "sending" {
                assert!(self.online && !post.attempts.is_empty());
            }
        }
        for post in saved {
            let id = format!("{remote}:{}", post.id);
            let row = rows.iter().find(|r| r["id"] == id).unwrap();
            assert_eq!(row["author"], remote);
            assert_eq!(row["text"], post.id);
            assert_eq!(row["status"], "received");
            assert_eq!(row["attempt"], 0);
        }
    }
}

#[hegel::test]
fn paired_attempts_and_receipts_survive_reordering(tc: TestCase) {
    #[derive(Clone, Copy, Debug)]
    enum Action {
        Submit,
        Retry,
        Disconnect,
        Connect,
        Lost,
        Deferred,
        Rejected,
        Deliver,
        Duplicate,
    }
    use Action::*;

    let mut a = Machine::default();
    let mut b = Machine::default();
    for machine in [&mut a, &mut b] {
        machine.route(true);
        machine.submit();
    }
    let actions = gs::sampled_from(&[
        Submit, Retry, Disconnect, Connect, Lost, Deferred, Rejected, Deliver, Duplicate,
    ]);
    let trace = gs::vecs(gs::tuples!(gs::booleans(), actions))
        .min_size(12)
        .max_size(48);
    for (from_a, action) in tc.draw(trace) {
        let (sender, receiver, remote, local) = if from_a {
            (&mut a, &mut b, "a", "b")
        } else {
            (&mut b, &mut a, "b", "a")
        };
        let index = tc.draw(gs::integers::<usize>().max_value(sender.posts.len() - 1));
        let post = &mut sender.posts[index];
        match action {
            Submit => sender.submit(),
            Disconnect => sender.route(false),
            Connect => sender.route(true),
            Retry => {
                let id = post.id.clone();
                if post.status == "unconfirmed" {
                    post.status = "queued";
                }
                sender.step(Input::Retry {
                    chat: "#dev".into(),
                    id,
                });
            }
            _ if post.attempts.is_empty() => continue,
            _ => {
                // Never retire old frames: even a previous route may answer late.
                let n = tc.draw(gs::integers::<usize>().max_value(post.attempts.len() - 1));
                let send = post.attempts[n].clone();
                let response = match action {
                    Lost => None,
                    Deferred => Some(Ack::Deferred {
                        reason: "busy".into(),
                    }),
                    Rejected => Some(Ack::Rejected {
                        reason: "denied".into(),
                    }),
                    Deliver | Duplicate => {
                        let peer = Peer::new(local.into(), remote.into());
                        let ack = deliver(&mut receiver.state, &peer, send.post().unwrap().clone());
                        if receiver.online {
                            assert_eq!(ack, Ack::ACCEPTED);
                            post.saved = true;
                        } else {
                            assert!(matches!(ack, Ack::Deferred { .. }));
                        }
                        if matches!(action, Duplicate) {
                            let saved = receiver.state.clone();
                            assert_eq!(
                                deliver(&mut receiver.state, &peer, send.post().unwrap().clone()),
                                ack
                            );
                            assert_eq!(receiver.state, saved);
                        }
                        // The return leg can be lost even after a successful save.
                        tc.draw(gs::weighted_booleans(0.75)).then_some(ack)
                    }
                    _ => unreachable!(),
                };
                // Success is permanent. Only an outstanding attempt can fail.
                let outstanding = post.status == "sending" && n + 1 == post.attempts.len();
                let accepted = response == Some(Ack::ACCEPTED);
                let unchanged = (!accepted && !outstanding).then(|| sender.state.clone());
                if accepted {
                    post.confirmed = true;
                    post.status = "sent";
                } else if outstanding {
                    post.status = if matches!(response, Some(Ack::Rejected { .. })) {
                        "rejected"
                    } else {
                        "unconfirmed"
                    };
                }
                sender.step(Input::Handoff { send, response });
                if let Some(before) = unchanged {
                    assert_eq!(sender.state, before);
                }
            }
        }
        a.check("b", &b);
        b.check("a", &a);
    }
}

#[hegel::test]
fn pairs_converge_after_loss_reordering_and_replay(tc: TestCase) {
    let mut sender = State::default();
    let peer = Peer::new("b".into(), "a".into());
    let mut receiver = State::default().step(Input::Connected).unwrap().0;
    for (id, parent) in [("first", None), ("second", Some("first"))] {
        sender = sender.step(submit(id, parent)).unwrap().0;
    }
    let (mut sender, mut frames) = sender.step(Input::Connected).unwrap();
    let actions = tc.draw(
        gs::vecs(gs::tuples!(
            gs::integers::<usize>().max_value(15),
            gs::booleans(),
            gs::booleans(),
        ))
        .max_size(32),
    );
    // Keep all old attempts available to the generator, even after a
    // newer send was acknowledged. Either leg of an exchange may drop.
    for (index, deliver_message, deliver_response) in actions {
        let send = frames[index % frames.len()].clone();
        let response =
            deliver_message.then(|| deliver(&mut receiver, &peer, send.post().unwrap().clone()));
        if deliver_response {
            frames.extend(answer(&mut sender, send, response));
        }
        let received = receiver.rows();
        assert!(received.len() <= 2);
        if !received.is_empty() {
            assert_eq!(received[0].view()["text"], "first");
        }
        for (index, row) in sender.rows().iter().enumerate() {
            let view = row.view();
            assert_ne!(view["status"], "rejected");
            if view["peer"] == true {
                assert_eq!(received[index].view()["text"], view["text"]);
            }
        }
    }
    // A fresh authenticated route drains outstanding work without a
    // timer or a manual retry per message.
    sender = sender.step(Input::Disconnected).unwrap().0;
    let (mut sender, outstanding) = sender.step(Input::Connected).unwrap();
    for send in outstanding {
        let response = deliver(&mut receiver, &peer, send.post().unwrap().clone());
        assert_eq!(response, Ack::ACCEPTED);
        assert!(answer(&mut sender, send, Some(response)).is_empty());
    }
    assert_eq!(receiver.rows().len(), 2);
    assert_eq!(
        receiver.rows()[1].view()["reply"],
        receiver.rows()[0].view()["id"]
    );
    assert!(sender.rows().iter().all(|r| r.view()["status"] == "sent"));
}

#[test]
fn a_conflicting_post_stays_rejected_across_restart_while_other_posts_progress() {
    use lalia::driver::Driver;
    let dir = tempfile::tempdir().unwrap();
    let open = |local: &str, remote: &str| {
        Driver::paired(
            &dir.path().join(local),
            Peer::new(local.into(), remote.into()),
        )
        .unwrap()
    };
    let mut a = open("a", "b");
    let mut b = open("b", "a");
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let send = a.apply(submit("same", None)).unwrap().pop().unwrap();
    // B has a different post from this author under the same ID.
    let mut original = send.post().unwrap().clone();
    original.text = "original".into();
    assert_eq!(b.receive(original.clone()).unwrap(), Ack::ACCEPTED);
    drop(b);
    let mut b = open("b", "a");
    b.apply(Input::Connected).unwrap();
    let response = b.receive_frame(send.frame.clone()).unwrap();
    assert!(matches!(response, Ack::Rejected { .. }), "{response:?}");
    assert_eq!(b.receive(original).unwrap(), Ack::ACCEPTED);
    assert_eq!(b.writes(), 0);
    a.apply(Input::Handoff {
        send,
        response: Some(response),
    })
    .unwrap();
    drop(a);

    let mut a = open("a", "b");
    assert!(a.apply(submit("wrong", Some("same"))).is_err());
    a.apply(submit("next", None)).unwrap();
    let [send] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    // B still sees its original. Its references must not attach to A's
    // different post, even when A has reopened the saved rejection.
    let writes = a.writes();
    let reply = post("wrong", "reply", Some("a:same"));
    assert!(matches!(a.receive(reply).unwrap(), Ack::Rejected { .. }));
    let reaction = lalia::Frame::Reaction {
        reaction: reaction("a:same"),
    };
    assert!(matches!(
        a.receive_frame(reaction).unwrap(),
        Ack::Rejected { .. }
    ));
    assert_eq!(a.writes(), writes);
    assert_eq!(send.post().unwrap().id, "next");
    let response = b.receive_frame(send.frame.clone()).unwrap();
    a.apply(Input::Handoff {
        send,
        response: Some(response),
    })
    .unwrap();
    let sent = a.snapshot(None, None);
    assert_eq!(sent["rows"][0]["status"], "rejected");
    assert_eq!(sent["rows"][0]["reactions"], json!({}));
    assert_eq!(sent["rows"][0]["attempt"], 1);
    assert_eq!(sent["rows"][1]["status"], "sent");
    let received = b.snapshot(None, None);
    assert_eq!(received["rows"][0]["text"], "original");
    assert_eq!(received["rows"][1]["text"], "next");
}

#[hegel::test]
fn first_envelope_wins_independently_of_metadata_and_other_chats(tc: TestCase) {
    let peer = Peer::new("b".into(), "a".into())
        .with_chats(directory().take(3).collect())
        .unwrap();
    let (mut state, _) = reconnect(&peer, State::default());
    let mut parent = post("p", "parent", None);
    let mut original = post("m", "https://example.org/", Some("p"));
    let ts = tc.draw(gs::integers::<i64>());
    original.ts = Some(ts);
    original
        .extensions
        .insert("future".into(), json!({"v":[ts]}));
    // Neither a parent nor a conflicting post in another chat counts here.
    for mut other in [parent.clone(), post("m", "other", None)] {
        other.chat = "#general".into();
        assert_eq!(deliver(&mut state, &peer, other), Ack::ACCEPTED);
    }
    assert!(matches!(
        peer.receive(&state, original.clone()),
        Err(Ack::Deferred { .. })
    ));
    assert_eq!(deliver(&mut state, &peer, parent.clone()), Ack::ACCEPTED);
    parent.id = "q".into();
    assert_eq!(deliver(&mut state, &peer, parent), Ack::ACCEPTED);
    let mut other = original.clone();
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => other.text.push_str(" link"),
        1 => other.ts = tc.draw(gs::booleans()).then_some(!ts),
        2 => other.reply = Some("q".into()),
        _ => other.extensions.get_mut("future").unwrap()["v"][0] = json!(!ts),
    }
    if tc.draw(gs::booleans()) {
        std::mem::swap(&mut original, &mut other);
    }
    assert_eq!(deliver(&mut state, &peer, original.clone()), Ack::ACCEPTED);
    for action in tc.draw(gs::permutations(&["preview", "reaction", "restart"])) {
        state = match action {
            "preview" => peer.receive_preview(&state, serde_json::from_value(json!({
                "chat":"#dev","id":"m","url":"https://example.org/","title":"Example","description":""
            })).unwrap()).unwrap(),
            "reaction" => peer.receive_reaction(&state, reaction("m")).unwrap(),
            _ => reconnect(&peer, state).0,
        };
        assert!(matches!(
            peer.receive(&state, other.clone()),
            Err(Ack::Rejected { .. })
        ));
        assert_eq!(peer.receive(&state, original.clone()).unwrap(), state);
    }
}

#[test]
fn reject_impossible_references_but_defer_unknown_content() {
    let peer = Peer::new("b".into(), "a".into());
    let (mut state, _) = reconnect(&peer, State::default());
    let first = post("one", "original", None);
    assert_eq!(deliver(&mut state, &peer, first), Ack::ACCEPTED);
    for invalid in [
        post("one", "original", Some("missing")),
        post("two", "self", Some("two")),
        post("two", "reply", Some("b:missing")),
    ] {
        let ack = peer.receive(&state, invalid).unwrap_err();
        assert!(matches!(ack, Ack::Rejected { .. }), "{ack:?}");
    }
    assert!(matches!(
        peer.receive_reaction(&state, reaction("b:missing")),
        Err(Ack::Rejected { .. })
    ));
    assert!(matches!(
        peer.receive_reaction(&state, reaction("missing")),
        Err(Ack::Deferred { .. })
    ));
    for text in ["", "\u{feff} "] {
        let mut future = post("two", text, None);
        future
            .extensions
            .insert("poll".into(), json!({"choices":["a","b"]}));
        assert!(matches!(
            peer.receive(&state, future),
            Err(Ack::Deferred { .. })
        ));
    }
    // The same bare ID at the other endpoint is a distinct parent.
    let reply = post("two", "reply", Some("b:two"));
    let (mut state, mut sends) = state.step(submit("two", None)).unwrap();
    answer(&mut state, sends.pop().unwrap(), Some(Ack::ACCEPTED));
    let state = peer.receive(&state, reply).unwrap();
    assert_eq!(state.rows()[2].view()["reply"], "two");
}

#[hegel::test]
fn paired_references_wait_for_the_same_parent_on_both_sides(tc: TestCase) {
    let peer = Peer::new("a".into(), "b".into());
    let (state, _) = reconnect(&peer, State::default());
    let (mut state, mut sends) = state.step(submit("p", None)).unwrap();
    let mut parent = sends.pop().unwrap();
    let reply = post("remote", "reply", Some("a:p"));
    let local = submit("local", Some("p"));
    assert!(matches!(
        peer.receive(&state, reply.clone()),
        Err(Ack::Deferred { .. })
    ));
    assert!(matches!(
        peer.receive_reaction(&state, reaction("a:p")),
        Err(Ack::Deferred { .. })
    ));
    let (queued, sends) = state.step(local).unwrap();
    assert!(sends.is_empty());
    state = queued;
    if tc.draw(gs::booleans()) {
        let (restored, sends) = reconnect(&peer, state);
        state = restored;
        [parent] = sends.try_into().unwrap();
        assert_eq!(parent.post().unwrap().id, "p");
    }
    if tc.draw(gs::booleans()) {
        let refusal = Ack::Rejected {
            reason: "conflict".into(),
        };
        assert!(answer(&mut state, parent.clone(), Some(refusal)).is_empty());
        let (restored, sends) = reconnect(&peer, state);
        assert!(sends.is_empty());
        state = restored;
        let child = state.rows()[1].view();
        assert_eq!(child["status"], "rejected");
        assert!(child["reason"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(child["attempt"], 0);
        assert!(state.step(submit("descendant", Some("local"))).is_err());
        assert!(matches!(
            peer.receive_reaction(&state, reaction("a:local")),
            Err(Ack::Rejected { .. })
        ));
        assert!(state.step(submit("another", Some("p"))).is_err());
        assert!(matches!(
            peer.receive(&state, reply.clone()),
            Err(Ack::Rejected { .. })
        ));
        assert!(matches!(
            peer.receive_reaction(&state, reaction("a:p")),
            Err(Ack::Rejected { .. })
        ));
    }
    // Even a late receipt resolves the uncertainty. Release the child once.
    let [child] = answer(&mut state, parent.clone(), Some(Ack::ACCEPTED))
        .try_into()
        .unwrap();
    assert_eq!(child.post().unwrap().id, "local");
    assert_eq!(child.attempt, 1);
    assert!(state.rows()[1].view()["reason"].is_null());
    assert!(answer(&mut state, parent, Some(Ack::ACCEPTED)).is_empty());
    let state = peer.receive(&state, reply).unwrap();
    let state = peer.receive_reaction(&state, reaction("a:p")).unwrap();
    assert_eq!(
        state.rows()[0].view()["reactions"]["👍"]["members"],
        json!(["b"])
    );
}

fn pair(local: &str, remote: &str) -> Peer {
    Peer::new(local.into(), remote.into())
        .with_chats(directory().take(3).collect())
        .unwrap()
}

fn in_chat(chat: &str, id: &str, parent: Option<&str>) -> Input {
    let mut message = post(id, id, parent);
    message.chat = chat.into();
    Input::Submit { message }
}

#[hegel::test]
fn equal_ids_in_two_chats_release_only_the_accepted_thread(tc: TestCase) {
    let a = pair("a", "b");
    let b = pair("b", "a");
    let (mut sender, _) = reconnect(&a, State::default());
    let (mut receiver, _) = reconnect(&b, State::default());
    let chats = tc.draw(gs::permutations(&["#dev", "#general"]));
    let conflict = tc.draw(gs::sampled_from(&["#dev", "#general"]));
    let mut original = post("p", "other", None);
    original.chat = conflict.into();
    assert_eq!(deliver(&mut receiver, &b, original), Ack::ACCEPTED);
    let mut parents = vec![];
    for chat in &chats {
        let (next, sends) = sender.step(in_chat(chat, "p", None)).unwrap();
        sender = next;
        parents.extend(sends);
    }
    // Confirm one chat before composing in either, leaving its namesake
    // pending. Reverse first appearance independently of delivery order.
    let accepted = parents
        .iter()
        .position(|s| s.post().unwrap().chat != conflict)
        .unwrap();
    let first = parents.remove(accepted);
    let ack = deliver(&mut receiver, &b, first.post().unwrap().clone());
    assert_eq!(ack, Ack::ACCEPTED);
    assert!(answer(&mut sender, first, Some(ack)).is_empty());
    for chat in chats {
        let (next, sends) = sender.step(in_chat(chat, "r", Some("p"))).unwrap();
        sender = next;
        assert_eq!(sends.len(), usize::from(chat != conflict));
        let (next, _) = sender.step(in_chat(chat, "s", Some("r"))).unwrap();
        sender = next;
    }
    let (mut sender, sends) = reconnect(&a, sender);
    assert_eq!(sends.len(), 2);
    for index in tc.draw(gs::permutations(&[0usize, 1])) {
        let send = sends[index].clone();
        let message = send.post().unwrap();
        let losing = message.chat == conflict;
        assert_eq!(message.id, if losing { "p" } else { "r" });
        let ack = deliver(&mut receiver, &b, message.clone());
        assert_eq!(matches!(ack, Ack::Rejected { .. }), losing);
        for child in answer(&mut sender, send, Some(ack)) {
            assert!(!losing);
            assert_eq!(child.post().unwrap().id, "s");
            let response = deliver(&mut receiver, &b, child.post().unwrap().clone());
            assert_eq!(response, Ack::ACCEPTED);
            assert!(answer(&mut sender, child, Some(response)).is_empty());
        }
    }
    let saved = serde_json::to_vec(&sender).unwrap();
    let (sender, sends) = reconnect(&a, serde_json::from_slice(&saved).unwrap());
    assert!(sends.is_empty());
    for row in sender.rows() {
        let losing = row.chat() == conflict;
        let view = row.view();
        assert_eq!(view["status"], if losing { "rejected" } else { "sent" });
        assert_eq!(view["reason"].is_string(), losing);
        if losing && row.message().id != "p" {
            assert_eq!(view["attempt"], 0);
        }
    }
    assert_eq!(receiver.rows().len(), 4);
}

#[test]
fn a_legacy_in_flight_reply_stays_blocked_after_parent_refusal() {
    let (state, _) = reconnect(&pair("a", "b"), State::default());
    let (mut state, sends) = state.step(submit("p", None)).unwrap();
    let [parent] = sends.try_into().unwrap();
    // Import the in-flight child an earlier sender could issue before
    // receiving the parent's result.
    let (legacy, _) = State::default().step(Input::Connected).unwrap();
    let (legacy, _) = legacy.step(submit("p", None)).unwrap();
    let (legacy, sends) = legacy.step(submit("r", Some("p"))).unwrap();
    let [child] = sends.try_into().unwrap();
    state.restore_row(1, legacy.rows()[1].clone()).unwrap();
    answer(
        &mut state,
        parent.clone(),
        Some(Ack::Rejected {
            reason: "conflict".into(),
        }),
    );
    for lost in [true, false] {
        let mut current = state.clone();
        if lost {
            answer(&mut current, child.clone(), None);
        } else {
            current = current.step(Input::Disconnected).unwrap().0;
        }
        let (mut current, sends) = current
            .step(Input::Retry {
                chat: "#dev".into(),
                id: "r".into(),
            })
            .unwrap();
        assert!(sends.is_empty());
        let view = current.rows()[1].view();
        assert_eq!(view["status"], "rejected");
        assert!(view["reason"].is_string());
        assert_eq!(view["attempt"], 1);
        assert!(current.step(submit("s", Some("r"))).is_err());
        let (restored, sends) = reconnect(&pair("a", "b"), current.clone());
        assert!(sends.is_empty());
        assert_eq!(view, restored.rows()[1].view());
        current = current.step(Input::Connected).unwrap().0;
        let [released] = answer(&mut current, parent.clone(), Some(Ack::ACCEPTED))
            .try_into()
            .unwrap();
        assert_eq!(released.frame, child.frame);
        assert_eq!(released.attempt, 2);
        assert!(current.rows()[1].rejection().is_none());
    }
}

#[test]
fn retry_cannot_bypass_a_pending_parent_in_a_legacy_outbox() {
    // A previous sender could put the child on the wire before the parent
    // was acknowledged. Import precisely that old, unconfirmed outbox.
    let (mut old, _) = State::default().step(Input::Connected).unwrap();
    let (next, mut other) = old.step(in_chat("#general", "p", None)).unwrap();
    old = next;
    answer(&mut old, other.pop().unwrap(), Some(Ack::ACCEPTED));
    let (old, _) = old.step(submit("p", None)).unwrap();
    let (mut old, mut replies) = old.step(submit("r", Some("p"))).unwrap();
    answer(&mut old, replies.pop().unwrap(), None);
    let (state, sends) = reconnect(&pair("a", "b"), old);
    let [parent] = sends.try_into().unwrap();
    assert_eq!(parent.post().unwrap().id, "p");
    let (mut state, sends) = state
        .step(Input::Retry {
            chat: "#dev".into(),
            id: "r".into(),
        })
        .unwrap();
    assert!(sends.is_empty());
    assert_eq!(state.rows()[2].view()["attempt"], 1);
    let [child] = answer(&mut state, parent, Some(Ack::ACCEPTED))
        .try_into()
        .unwrap();
    assert_eq!(child.post().unwrap().id, "r");
    assert_eq!(child.attempt, 2);
}

#[hegel::test]
fn parent_recovery_respects_the_parents_own_dependency(tc: TestCase) {
    // Import an old outbox where both replies were attempted before the
    // receipts for their own parents. Only one chat's ancestor settled.
    let blocked = tc.draw(gs::sampled_from(&["#dev", "#general"]));
    let chats = tc.draw(gs::permutations(&["#dev", "#general"]));
    let (mut old, _) = State::default().step(Input::Connected).unwrap();
    for chat in &chats {
        let (mut next, sends) = old.step(in_chat(chat, "root", None)).unwrap();
        let [root] = sends.try_into().unwrap();
        answer(&mut next, root, (*chat != blocked).then_some(Ack::ACCEPTED));
        let (mut next, sends) = next.step(in_chat(chat, "p", Some("root"))).unwrap();
        let [parent] = sends.try_into().unwrap();
        let lost = tc.draw(gs::booleans()).then_some(Ack::Deferred {
            reason: "busy".into(),
        });
        answer(&mut next, parent, lost);
        old = next;
    }
    let (mut state, sends) = reconnect(&pair("a", "b"), old);
    let root = sends
        .into_iter()
        .find(|s| s.post().unwrap().chat == blocked)
        .unwrap();
    assert_eq!(root.post().unwrap().id, "root");
    for chat in chats {
        let reference = if tc.draw(gs::booleans()) {
            let mut change = reaction("a:p");
            change.chat = chat.into();
            lalia::Frame::Reaction { reaction: change }
        } else {
            let mut reply = post("r", "reply", Some("a:p"));
            reply.chat = chat.into();
            lalia::Frame::Post(reply)
        };
        let recover = Input::RecoverParent {
            chat: chat.into(),
            id: "p".into(),
        };
        // Check the admission and dispatch gates independently. Removing
        // either guard must fail even when the other still blocks the wire.
        if chat == blocked {
            assert!(state.pending_parent(&reference).is_none());
            assert_eq!(
                state.step(recover.clone()).unwrap(),
                (state.clone(), vec![])
            );
            let [released] = answer(&mut state, root.clone(), Some(Ack::ACCEPTED))
                .try_into()
                .unwrap();
            assert_eq!(released.post().unwrap().chat, chat);
            assert_eq!(released.post().unwrap().id, "p");
        }
        assert!(state.pending_parent(&reference).is_some());
        let [send] = state.step(recover).unwrap().1.try_into().unwrap();
        assert_eq!(send.post().unwrap().chat, chat);
        assert_eq!(send.post().unwrap().id, "p");
        assert_eq!(send.attempt, 3);
    }
}

#[test]
fn the_local_chat_author_cannot_be_a_remote_member() {
    let peer = Peer::new("a".into(), "will".into());
    assert!(peer.restore(State::default()).is_err());
}

#[test]
fn deferred_reply_retries_when_the_parent_arrives() {
    let (state, _) = State::default().step(Input::Connected).unwrap();
    let (state, mut parent) = state.step(submit("a", None)).unwrap();
    let (mut state, mut child) = state.step(submit("b", Some("a"))).unwrap();
    let peer = Peer::new("receiver".into(), "sender".into());
    let mut receiver = State::default().step(Input::Connected).unwrap().0;
    let reply = child.pop().unwrap();
    let ack = deliver(&mut receiver, &peer, reply.post().unwrap().clone());
    assert!(matches!(ack, Ack::Deferred { .. }));
    answer(&mut state, reply, Some(ack));
    let first = parent.pop().unwrap();
    let ack = deliver(&mut receiver, &peer, first.post().unwrap().clone());
    let retry = answer(&mut state, first, Some(ack));
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].post().unwrap().id, "b");
    assert_eq!(retry[0].attempt, 2);
}

#[test]
fn only_explicit_refusal_is_terminal() {
    let (online, _) = State::default().step(Input::Connected).unwrap();
    let (mut sender, mut sends) = online.step(submit("a", None)).unwrap();
    let send = sends.pop().unwrap();
    let peer = Peer::new("b".into(), "a".into());
    assert!(matches!(
        peer.receive(&State::default(), send.post().unwrap().clone()),
        Err(Ack::Deferred { .. })
    ));
    let mut private = send.post().unwrap().clone();
    private.chat = "@mira".into();
    let refusal = peer.receive(&online, private).unwrap_err();
    let Ack::Rejected { ref reason } = refusal else {
        panic!("missing refusal")
    };
    let reason = reason.clone();
    answer(&mut sender, send, Some(refusal));
    assert_eq!(sender.rows()[0].view()["reason"], reason);
    let disconnected = sender.step(Input::Disconnected).unwrap().0;
    assert!(disconnected.step(Input::Connected).unwrap().1.is_empty());
}

#[test]
fn failed_incoming_save_is_recoverable_without_false_confirmation() {
    use lalia::driver::Driver;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut receiver = Driver::paired(&path, Peer::new("b".into(), "a".into())).unwrap();
    receiver.apply(Input::Connected).unwrap();
    let Input::Submit { message } = submit("a", None) else {
        unreachable!()
    };
    std::fs::create_dir(&path).unwrap();
    let error = receiver.receive(message.clone()).unwrap_err();
    let failed = receiver.snapshot(None, Some(error.clone()));
    assert_eq!(failed["rows"], json!([]));
    assert_eq!(failed["error"], error);
    assert_eq!(failed["storage_error"], error);
    receiver.apply(Input::Disconnected).unwrap();
    assert!(!receiver.online());
    let offline = receiver.snapshot(None, None);
    assert!(offline["error"].is_null());
    assert_eq!(offline["storage_error"], error);
    std::fs::remove_dir(&path).unwrap();
    receiver.apply(Input::Connected).unwrap();
    assert_eq!(receiver.snapshot(None, None)["storage_error"], error);
    assert_eq!(receiver.receive(message).unwrap(), Ack::ACCEPTED);
    assert!(receiver.snapshot(None, None).get("storage_error").is_none());
    assert!(path.is_file());
}
