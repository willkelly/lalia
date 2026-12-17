use hegel::{TestCase, generators as gs};
use lalia::{Ack, Envelope, Frame, Input, Peer, Send, driver::Driver};
use serde_json::json;

#[path = "support/text.rs"]
mod text;

const SAFE: &str = "#safe-mode";
const ORDINARY: [&str; 2] = ["#dev", "@mira"];
const LINK: &str = "https://example.org/";

fn open(dir: &tempfile::TempDir, local: &str, remote: &str) -> Driver {
    let chats = lalia::directory().filter(|c| ORDINARY.contains(&c.id.as_str()));
    let peer = Peer::new(text::endpoint(local), text::endpoint(remote))
        .with_chats(chats.collect())
        .unwrap()
        .with_safe_chat()
        .unwrap()
        .recording(true, true);
    Driver::paired(&dir.path().join(local), peer).unwrap()
}

fn post(chat: &str, id: &str, text: &str) -> Envelope {
    Envelope {
        chat: chat.into(),
        id: id.into(),
        text: text.into(),
        ts: Some(123),
        reply: None,
        extensions: Default::default(),
    }
}

fn reply(chat: &str) -> Envelope {
    let mut message = post(chat, "child", "reply");
    message.reply = Some("root".into());
    message
}

fn plain(frame: &Frame) -> bool {
    matches!(frame, Frame::Post(m) if m.chat == SAFE && m.reply.is_none()
        && m.extensions.len() == 1 && m.extensions.contains_key("lalia_safe_record")
        && m.text.chars().any(|c| !c.is_whitespace() && c != '\u{feff}'))
}

#[track_caller]
fn quiet(driver: &mut Driver, input: Input) {
    let sends = driver.apply(input).unwrap();
    assert!(sends.is_empty(), "{sends:?}");
}

#[track_caller]
fn one(driver: &mut Driver, input: Input) -> Send {
    let [send] = driver.apply(input).unwrap().try_into().unwrap();
    send
}

fn handoff(send: Send, response: Option<Ack>) -> Input {
    Input::Handoff { send, response }
}

fn preview(chat: &str) -> Input {
    serde_json::from_value(json!({"op":"preview","chat":chat,"id":"root",
        "url":LINK,"title":"Example","description":""}))
    .unwrap()
}

fn react(chat: &str) -> Input {
    Input::React {
        chat: chat.into(),
        msg: "root".into(),
        emoji: "👍".into(),
        want: true,
        opid: "r".into(),
    }
}

#[hegel::test]
fn inbound_admission_follows_the_current_route_even_on_replay(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    let mut b = open(&dir, "b", "a");
    quiet(&mut a, Input::ConnectedText);
    quiet(&mut b, Input::ConnectedText);
    let message = text::signed(post(SAFE, "root", LINK));
    let send = one(
        &mut a,
        Input::Submit {
            message: message.clone(),
        },
    );
    assert_eq!(send.post(), Some(&message));
    assert_eq!(
        b.receive_update(send.frame.clone()).unwrap(),
        (Ack::ACCEPTED, true)
    );
    quiet(&mut a, handoff(send, Some(Ack::ACCEPTED)));

    let blank = tc.draw(gs::sampled_from(&["", " \t\n", "\u{a0}\u{feff}"]));
    let text = tc.draw(gs::sampled_from(&["hello", "\u{feff} 🌍\n", LINK]));
    let mut frames = vec![Frame::Post(text::signed(post(SAFE, "new", text)))];
    for message in [
        post(SAFE, "blank", blank),
        reply(SAFE),
        post(SAFE, "unsigned", text),
    ]
    .into_iter()
    .chain(ORDINARY.map(|chat| post(chat, "new", text)))
    {
        frames.push(Frame::Post(message.clone()));
        assert!(a.apply(Input::Submit { message }).is_err());
    }

    // Give replies, previews and reactions real targets before changing routes.
    quiet(&mut a, Input::Connected);
    quiet(&mut b, Input::Connected);
    for chat in ORDINARY {
        let message = post(chat, "root", LINK);
        let send = one(&mut a, Input::Submit { message });
        let ack = b.receive_frame(send.frame.clone()).unwrap();
        assert!(matches!(ack, Ack::Accepted { .. }));
        quiet(&mut a, handoff(send, Some(ack)));
    }

    let chat = tc.draw(gs::sampled_from(&ORDINARY));
    for input in [
        Input::Submit {
            message: reply(chat),
        },
        react(chat),
        preview(chat),
        Input::DocSelection {
            chat: chat.into(),
            id: "notes".into(),
            base: 0,
            anchor: Some(0),
            head: Some(0),
        },
        Input::Edit {
            chat: chat.into(),
            id: "notes".into(),
            base: 0,
            text: text.into(),
            edit_token: None,
        },
    ] {
        frames.push(one(&mut a, input).frame);
    }
    for frame in tc.draw(gs::permutations(&frames)) {
        let mut routes = tc.draw(gs::permutations(&[
            Input::ConnectedText,
            Input::Disconnected,
            Input::Connected,
        ]));
        routes.push(Input::ConnectedText);
        let mut seen = false;
        for route in routes {
            let allowed = match route {
                Input::ConnectedText => plain(&frame),
                Input::Connected => {
                    !matches!(&frame, Frame::Post(m) if m.chat == SAFE) || plain(&frame)
                }
                _ => false,
            };
            quiet(&mut b, route);
            let before = b.writes();
            let (ack, changed) = b.receive_update(frame.clone()).unwrap();
            let fresh = allowed && !seen;
            let durable = fresh && !matches!(frame, Frame::Selection { .. });
            assert_eq!(changed, fresh, "{frame:?}: {ack:?}");
            assert_eq!(b.writes() - before, u64::from(durable));
            if allowed {
                assert!(matches!(ack, Ack::Accepted { .. }), "{frame:?}: {ack:?}");
                if plain(&frame) {
                    assert_eq!(ack, Ack::ACCEPTED);
                }
                seen = true;
            } else {
                assert!(matches!(ack, Ack::Deferred { .. }), "{frame:?}: {ack:?}");
            }
        }
    }
    drop(b);
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, Input::ConnectedText);
    for frame in frames {
        let (ack, changed) = b.receive_update(frame.clone()).unwrap();
        assert_eq!(matches!(ack, Ack::Accepted { .. }), plain(&frame));
        assert!(!changed);
    }
    assert_eq!(b.writes(), 0);
}

fn retry(chat: &str) -> Input {
    Input::Retry {
        chat: chat.into(),
        id: "root".into(),
    }
}

fn lost(tc: &TestCase) -> Option<Ack> {
    tc.draw(gs::booleans()).then(|| Ack::Deferred {
        reason: "busy".into(),
    })
}

fn take(sends: &mut Vec<Send>, message: &Envelope) -> Send {
    let index = sends
        .iter()
        .position(|s| s.post() == Some(message))
        .unwrap_or_else(|| panic!("missing {message:?} in {sends:?}"));
    sends.swap_remove(index)
}

#[hegel::test]
fn late_answers_and_retries_release_work_only_on_the_right_route(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    let chats = tc.draw(gs::permutations(&ORDINARY));
    let delayed = chats[0];
    let retrying = chats[1];
    let safe = text::signed(post(SAFE, "root", LINK));
    let root = post(delayed, "root", LINK);
    let other = post(retrying, "root", LINK);
    for message in tc.draw(gs::permutations(&[
        safe.clone(),
        root.clone(),
        other.clone(),
    ])) {
        quiet(&mut a, Input::Submit { message });
    }
    quiet(
        &mut a,
        Input::Submit {
            message: reply(delayed),
        },
    );
    quiet(&mut a, react(delayed));
    quiet(&mut a, preview(delayed));

    let first = one(&mut a, Input::ConnectedText);
    assert_eq!(first.post(), Some(&safe));
    quiet(&mut a, handoff(first, lost(&tc)));
    let second = one(&mut a, retry(SAFE));
    assert_eq!(second.post(), Some(&safe));
    assert_eq!(second.attempt, 2);
    let mut batch = a.apply(Input::Connected).unwrap();
    let late = take(&mut batch, &root);
    let failed = take(&mut batch, &other);
    let third = take(&mut batch, &safe);
    assert!(batch.is_empty());
    quiet(&mut a, handoff(failed, lost(&tc)));
    let fourth = one(&mut a, Input::ConnectedText);
    assert_eq!(fourth.post(), Some(&safe));

    // A full-route receipt can establish the parent, but cannot release its
    // queued dependents here. Nor can a manual retry bypass the route.
    let accepted = Ack::Accepted {
        history: true,
        device: true,
    };
    for input in tc.draw(gs::permutations(&[
        handoff(late, Some(accepted.clone())),
        retry(retrying),
        Input::Submit {
            message: safe.clone(),
        },
    ])) {
        quiet(&mut a, input);
    }
    let mut attempts = vec![second, third, fourth];
    let mut status = "sending";
    let steps = tc.draw(gs::integers::<usize>().min_value(2).max_value(8));
    for _ in 0..steps {
        let send = tc.draw(gs::sampled_from(&attempts));
        let response = tc.draw(gs::sampled_from(&[
            lost(&tc),
            Some(Ack::Rejected {
                reason: "denied".into(),
            }),
            Some(accepted.clone()),
        ]));
        // Any success settles a post. Only the current attempt can fail it.
        match response {
            Some(Ack::Accepted { .. }) => status = "sent",
            Some(Ack::Rejected { .. }) if status == "sending" && Some(&send) == attempts.last() => {
                status = "rejected";
            }
            _ => {}
        }
        quiet(&mut a, handoff(send, response));
        quiet(&mut a, Input::Disconnected);
        if tc.draw(gs::booleans()) {
            drop(a);
            a = open(&dir, "a", "b");
        }
        let sends = a.apply(Input::ConnectedText).unwrap();
        assert_eq!(sends.len(), usize::from(status == "sending"));
        for send in sends {
            assert!(plain(&send.frame));
            assert_eq!(send.post(), Some(&safe));
            assert_eq!(send.attempt, attempts.last().unwrap().attempt + 1);
            attempts.push(send);
        }
        let view = a.snapshot(None, None);
        let rows = view["rows"].as_array().unwrap();
        let safe_row = rows.iter().find(|r| r["chat"] == SAFE).unwrap();
        assert_eq!(safe_row["status"], status);
        assert_eq!(safe_row["history"], false);
        assert_eq!(safe_row["device"], false);
    }

    let mut resumed = a.apply(Input::Connected).unwrap();
    if status == "sending" {
        take(&mut resumed, &safe);
    }
    assert_eq!(take(&mut resumed, &other).attempt, 2);
    assert_eq!(take(&mut resumed, &reply(delayed)).attempt, 1);
    assert_eq!(resumed.len(), 2);
    assert!(
        resumed
            .iter()
            .any(|s| matches!(s.frame, Frame::Reaction { .. }))
    );
    assert!(
        resumed
            .iter()
            .any(|s| matches!(s.frame, Frame::Preview { .. }))
    );
}
