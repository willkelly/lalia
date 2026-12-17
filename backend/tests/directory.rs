use hegel::{TestCase, generators as gs};
use lalia::{Ack, Chat, Input, Peer, driver::Driver};
use serde_json::json;

#[hegel::test]
fn delivery_facts_require_local_and_remote_agreement(tc: TestCase) {
    let mut local = vec![];
    let mut remote = vec![];
    let kinds = tc.draw(
        gs::vecs(gs::tuples!(gs::booleans(), gs::booleans()))
            .min_size(1)
            .max_size(8),
    );
    for (i, &(a, b)) in kinds.iter().enumerate() {
        let chat = |dm| Chat {
            id: format!("pair:{i}"),
            name: format!("Room {i}"),
            kind: if dm {
                lalia::Kind::Dm
            } else {
                lalia::Kind::Channel
            },
        };
        local.push(chat(a));
        remote.push(chat(b));
    }
    let trust = tc.draw(gs::booleans());
    let recorder = tc.draw(gs::booleans());
    let a = Peer::new("a".into(), "b".into())
        .with_chats(local)
        .unwrap()
        .recording(false, trust);
    let b = Peer::new("b".into(), "a".into())
        .with_chats(remote)
        .unwrap()
        .recording(recorder, false);
    let mut state = a
        .restore(Default::default())
        .unwrap()
        .step(Input::Connected)
        .unwrap()
        .0;
    for (i, (dm, other_dm)) in kinds.into_iter().enumerate() {
        let chat = format!("pair:{i}");
        let post = serde_json::from_value(json!({"op":"submit","chat":chat,"id":"m","text":"hi"}))
            .unwrap();
        let (next, mut effects) = state.step(post).unwrap();
        let mut answer = Input::Handoff {
            send: effects.pop().unwrap(),
            response: Some(b.acknowledgment(&chat)),
        };
        a.filter(&mut answer);
        state = next.step(answer).unwrap().0;
        let row = state.rows()[i].view();
        assert_eq!(row["device"], dm && other_dm);
        assert_eq!(row["history"], trust && recorder);
    }
}

#[test]
fn receipts_extend_the_original_acceptance_without_changing_its_meaning() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "result", rename_all = "lowercase")]
    enum Legacy {
        Accepted,
    }
    let original = json!({"result":"accepted"});
    assert_eq!(
        serde_json::from_value::<Ack>(original.clone()).unwrap(),
        Ack::ACCEPTED
    );
    assert_eq!(json!(Ack::ACCEPTED), original);
    let extended = json!({"result":"accepted","device":true,"future":3});
    let ack: Ack = serde_json::from_value(extended).unwrap();
    assert_eq!(
        ack,
        Ack::Accepted {
            device: true,
            history: false
        }
    );
    assert!(matches!(
        serde_json::from_value::<Legacy>(json!(ack)),
        Ok(Legacy::Accepted)
    ));
    assert!(serde_json::from_value::<Ack>(json!({"result":"unknown"})).is_err());
}

fn chats() -> Vec<Chat> {
    serde_json::from_value(json!([
        {"id":"space:team","name":"The team","kind":"channel"},
        {"id":"dm:12","name":"Direct","kind":"dm"}
    ]))
    .unwrap()
}

#[test]
fn only_configured_chats_can_be_restored_or_used() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pair");
    let peer = Peer::new("a".into(), "b".into());
    assert!(peer.clone().with_chats(vec![]).is_err());
    let mut repeated = chats();
    repeated[0].id = repeated[1].id.clone();
    assert!(peer.clone().with_chats(repeated).is_err());
    let paired = peer.clone().with_chats(chats()).unwrap();
    let mut driver = Driver::paired(&path, paired.clone()).unwrap();
    let (view, _) = driver.line(br#"{"op":"submit","chat":"dm:12","id":"1","text":"private"}"#);
    assert_eq!(view["chats"], json!(chats()));
    assert_eq!(view["rows"][0]["status"], "queued");
    let (bad, sends) = driver.line(br##"{"op":"submit","chat":"#dev","id":"1","text":"leak"}"##);
    assert!(bad["error"].is_string());
    assert!(sends.is_empty());
    drop(driver);
    assert!(Driver::paired(&path, peer).is_err());
    let mut restored = Driver::paired(&path, paired).unwrap();
    let sends = restored.apply(Input::Connected).unwrap();
    assert_eq!(sends[0].post().unwrap().chat, "dm:12");
}

#[test]
fn only_a_trusted_recorder_confirms_history_and_only_a_dm_confirms_device() {
    for recorder in [true, false] {
        for trust in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let peer = Peer::new("a".into(), "b".into())
                .with_chats(chats())
                .unwrap()
                .recording(false, trust);
            let remote = Peer::new("b".into(), "a".into())
                .with_chats(chats())
                .unwrap()
                .recording(recorder, false);
            let path = dir.path().join("a");
            let mut a = Driver::paired(&path, peer.clone()).unwrap();
            let mut b = Driver::paired(&dir.path().join("b"), remote).unwrap();
            a.apply(Input::Connected).unwrap();
            b.apply(Input::Connected).unwrap();
            for chat in chats() {
                let cmd = json!({"op":"submit","id":"1","chat":chat.id,"text":chat.name});
                let send = a.line(cmd.to_string().as_bytes()).1.pop().unwrap();
                let response = b.receive_frame(send.frame.clone()).unwrap();
                assert_eq!(response, b.receive_frame(send.frame.clone()).unwrap());
                assert_eq!(
                    serde_json::from_value::<Ack>(json!(response)).unwrap(),
                    response
                );
                a.apply(Input::Handoff {
                    send,
                    response: Some(response),
                })
                .unwrap();
            }
            drop(a);
            let mut a = Driver::paired(&path, peer).unwrap();
            let view = a.snapshot(None, None);
            for (i, row) in view["rows"].as_array().unwrap().iter().enumerate() {
                assert_eq!(row["peer"], true);
                assert_eq!(row["history"], recorder && trust);
                assert_eq!(row["device"], i == 1);
            }
            assert_eq!(
                view["rows"][0]["status"],
                if recorder && trust {
                    "retained"
                } else {
                    "sent"
                }
            );
            assert_eq!(view["rows"][1]["status"], "delivered");
        }
    }
}
