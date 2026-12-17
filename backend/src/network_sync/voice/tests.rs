use super::*;
use hegel::{TestCase, generators as gs};
use iroh::{
    Endpoint,
    endpoint::{NetReportConfig, PortmapperConfig, presets},
};
use lalia_core::{
    roster::{Account, Device, Directory},
    signed::SigningKey,
    voice::{
        Call, Effect, Event as Local, Route,
        pair::{Scope, Seat, State},
    },
};
use serde_json::json;

const NOW: Duration = Duration::ZERO;

#[cfg(target_os = "linux")]
mod playback;
mod rooms;

fn decode_ready(bytes: &[u8]) -> Result<Option<Ready>, ()> {
    match decode(bytes)? {
        Some(Control::Ready(ready)) => Ok(Some(ready)),
        Some(Control::Room(_)) => Err(()),
        None => Ok(None),
    }
}

#[test]
fn only_unambiguous_bounded_controls_with_understood_requirements_are_accepted() {
    let ready = Ready {
        call: [42; 32],
        commitment: [0xaa; 32],
        receive: pair::MAX_INDEX,
        echo: Some(3),
    };
    let bytes = encode(Control::Ready(ready)).unwrap();
    assert_eq!(
        usize::from(u16::from_be_bytes([bytes[0], bytes[1]])),
        bytes.len() - 2
    );
    assert_eq!(decode_ready(&bytes[2..]), Ok(Some(ready)));
    let mut padded = bytes[2..].to_vec();
    padded.resize(MAX_CONTROL - 2, b' ');
    assert_eq!(decode_ready(&padded), Ok(Some(ready)));
    padded.push(b' ');
    assert!(decode(&padded).is_err());
    assert_eq!(
        decode_ready(br#"{"op":"future","receive":"new type"}"#),
        Ok(None)
    );
    assert!(decode(br#"{"op":"future","requires":["x"]}"#).is_err());
    let mut future =
        json!({"op":"room","root":hex::encode([9;32]),"message":{"type":"future","extra":123}});
    assert!(matches!(decode(future.to_string().as_bytes()), Ok(None)));
    future["message"]["type"] = json!("move");
    assert!(decode(future.to_string().as_bytes()).is_err());
    assert!(decode(br#"["future",[]]"#).is_err());
    let mut value: Value = serde_json::from_slice(&bytes[2..]).unwrap();
    value["requires"] = json!([]);
    value["extensions"] = json!({"future":[1,2,3]});
    value["future"] = json!(true);
    assert_eq!(decode_ready(value.to_string().as_bytes()), Ok(Some(ready)));
    for (name, bad) in [
        ("requires", json!(["future"])),
        ("critical", json!(true)),
        ("must_understand", json!(["future"])),
        ("requires", json!(null)),
        ("op", json!(42)),
        ("receive", json!(0)),
        ("receive", json!(1u64 << 62)),
        ("echo", json!(null)),
        ("echo", json!(0)),
        ("echo", json!(-1)),
        ("call", json!("AB".repeat(32))),
        ("commitment", json!("a".repeat(63))),
        ("extensions", json!("a".repeat(MAX_CONTROL))),
    ] {
        let mut copy = value.clone();
        copy[name] = bad;
        assert!(decode(copy.to_string().as_bytes()).is_err(), "{name}");
    }
    for field in [r#""op":"ready""#, r#""receive":3"#, r#""requires":[]"#] {
        let duplicate = format!("{{{field},{}", &value.to_string()[1..]);
        assert!(decode(duplicate.as_bytes()).is_err());
    }
    for bad in [
        r#"{"voice_sync":true,"controls":[]}"#,
        r#"{"voice_sync":true,"voice_sync":true}"#,
        r#"{"voice_sync":true,"requires":["future"]}"#,
    ] {
        assert!(serde_json::from_str::<Packet<Request>>(bad).is_err());
    }
}

#[hegel::test]
fn readiness_matches_the_wire_model(tc: TestCase) {
    let index = || {
        gs::integers::<u64>()
            .min_value(1)
            .max_value(pair::MAX_INDEX)
    };
    let ready = Ready {
        call: std::array::from_fn(|_| tc.draw(gs::integers::<u8>())),
        commitment: std::array::from_fn(|_| tc.draw(gs::integers::<u8>())),
        receive: tc.draw(index()),
        echo: tc.draw(gs::booleans()).then(|| tc.draw(index())),
    };
    let mut model = json!({"op":"ready","call":hex::encode(ready.call),
                           "commitment":hex::encode(ready.commitment),"receive":ready.receive});
    if let Some(echo) = ready.echo {
        model["echo"] = json!(echo);
    }
    let bytes = encode(Control::Ready(ready)).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes[2..]).unwrap(), model);
    model["additional"] = json!({"next":true});
    assert_eq!(decode_ready(model.to_string().as_bytes()), Ok(Some(ready)));
    let pos = tc.draw(gs::integers::<usize>().max_value(63));
    for field in ["call", "commitment"] {
        for replacement in ["A", "g", ""] {
            let mut bad = model.clone();
            let mut text = bad[field].as_str().unwrap().to_owned();
            text.replace_range(pos..pos + 1, replacement);
            bad[field] = json!(text);
            assert!(decode(bad.to_string().as_bytes()).is_err());
        }
    }
    model["requires"] = json!(["additional"]);
    assert!(decode(model.to_string().as_bytes()).is_err());
}

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn account(n: u8) -> Account {
    Account::certify(
        [1; 32],
        &key(n),
        &[Device {
            incarnation: [n; 32],
            endpoint: &key(n + 1),
            signing_key: &key(n + 2),
        }],
    )
    .unwrap()
}

fn roster() -> Roster {
    let (pin, dir) = Directory::genesis([1; 32], [2; 32], &key(3), account(3)).unwrap();
    dir.verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), account(6))
        .unwrap()
}

async fn endpoint(n: u8) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(&[n; 32]))
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .portmapper_config(PortmapperConfig::Disabled)
        .net_report_config(NetReportConfig::minimal())
        .alpns(transport::alpns())
        .bind()
        .await
        .unwrap()
}

async fn connect(a: &Endpoint, b: &Endpoint, alpn: &[u8]) -> (Connection, Connection) {
    let (out, inc) = tokio::join!(a.connect(b.addr(), alpn), async {
        b.accept().await.unwrap().await.unwrap()
    });
    (out.unwrap(), inc)
}

struct Session {
    task: tokio::task::JoinHandle<()>,
    ready: oneshot::Receiver<Channel>,
    events: mpsc::Receiver<Event>,
    _safe: Feed,
    _chat: Feed,
}

impl Session {
    fn start(endpoint: &Endpoint, connection: Connection, roster: &Roster) -> Self {
        let (tx, events) = mpsc::channel(1);
        let (sender, ready) = oneshot::channel();
        let (enable, subscription) = oneshot::channel();
        assert!(
            enable
                .send(Subscription {
                    local: endpoint.id(),
                    genesis: roster.pin().genesis,
                    ready: sender,
                })
                .is_ok()
        );
        let safe = Feed::default();
        let chat = Feed::default();
        let task = tokio::spawn(safe.session_with_voice(
            Some(&chat),
            connection,
            tx,
            ChatKeys::default(),
            subscription,
        ));
        Self {
            task,
            ready,
            events,
            _safe: safe,
            _chat: chat,
        }
    }

    async fn controls(&mut self) {
        let Action::Controls { answer, .. } = self.events.recv().await.unwrap().action else {
            panic!("expected controls before voice");
        };
        assert!(self.ready.is_empty());
        answer.send(vec![]).unwrap();
    }
}

fn listen() -> Call {
    let mut call = Call::default();
    for event in [
        Local::Join,
        Local::SeatConfirmed,
        Local::RouteChanged(Route::Headphones),
    ] {
        let _ = call.step(call.generation(), event, NOW);
    }
    call
}

fn unmute(call: &mut Call) -> Mic {
    let [Effect::PrepareMic(mic)] = call.step(call.generation(), Local::Unmute, NOW)[..] else {
        panic!()
    };
    assert_eq!(
        call.step(call.generation(), Local::MicReady(mic), NOW),
        [Effect::OpenCapture(mic)]
    );
    mic
}

async fn signal(channel: &mut Channel, pair: &mut Pair, access: Access<'_>) {
    let input = channel.next().await.unwrap();
    let (effects, media) = channel.apply(pair, access, &input, NOW);
    assert!(!effects.reconcile && effects.flush.is_none() && media.is_none());
}

async fn bind(
    a: &mut Channel,
    ab: &mut Pair,
    first: Access<'_>,
    b: &mut Channel,
    ba: &mut Pair,
    second: Access<'_>,
) {
    let _ = a.offer(ab, first, NOW);
    let _ = b.offer(ba, second, NOW);
    tokio::join!(signal(a, ab, first), signal(b, ba, second));
    assert_eq!((ab.state(), ba.state()), (State::Offered, State::Offered));
    tokio::join!(signal(a, ab, first), signal(b, ba, second));
    assert_eq!((ab.state(), ba.state()), (State::Ready, State::Ready));
}

#[tokio::test]
async fn block_and_removal_stop_both_directions_including_in_flight_audio() {
    let roster = roster();
    let (alice, bob) = tokio::join!(endpoint(4), endpoint(7));
    let a_seat = Seat::current(&roster, *alice.id().as_bytes(), [1; 32]).unwrap();
    let b_seat = Seat::current(&roster, *bob.id().as_bytes(), [2; 32]).unwrap();
    let bob_revision = roster.active(bob.id().as_bytes()).unwrap().account;
    let removed = roster.remove(&key(3), bob_revision, &[]).unwrap();
    let blocked = BTreeSet::from([b_seat.account()]);
    let clear = BTreeSet::new();
    for (view, deny, receive_first) in [
        (&roster, &blocked, true),
        (&roster, &blocked, false),
        (&removed, &clear, true),
        (&removed, &clear, false),
    ] {
        let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
        let mut left = Session::start(&alice, out.clone(), &roster);
        let mut right = Session::start(&bob, inc, &roster);
        tokio::join!(left.controls(), right.controls());
        let (mut a, mut b) = tokio::try_join!(left.ready, right.ready).unwrap();
        let (mut caller, mut guest) = (listen(), listen());
        let (mic, other) = (unmute(&mut caller), unmute(&mut guest));
        let local = Access {
            call: &caller,
            roster: &roster,
            blocked: &clear,
            unrestricted: true,
        };
        let remote = Access {
            call: &guest,
            ..local
        };
        let mut ab = Pair::new(
            local,
            [55; 32],
            Scope::General,
            a_seat.clone(),
            b_seat.clone(),
        )
        .unwrap();
        let mut ba = Pair::new(
            remote,
            [55; 32],
            Scope::General,
            b_seat.clone(),
            a_seat.clone(),
        )
        .unwrap();
        bind(&mut a, &mut ab, local, &mut b, &mut ba, remote).await;
        let (forward, reverse) = (ab.binding().unwrap(), ba.binding().unwrap());
        let audio = |sequence| Frame {
            sequence,
            opus: &[0x78; 80],
        };
        assert!(a.send(&mut ab, local, forward, mic, audio(1), NOW).1);
        let first = b.next().await.unwrap();
        assert_eq!(
            b.apply(&mut ba, remote, &first, NOW).1.unwrap().frame,
            audio(1)
        );
        assert!(b.send(&mut ba, remote, reverse, other, audio(1), NOW).1);
        let first = a.next().await.unwrap();
        let permit = a.apply(&mut ab, local, &first, NOW).1.unwrap().permit;
        assert!(a.permits_render(&ab, local, permit));

        // Bob has not learned of Alice's decision. His packet really
        // crosses QUIC, but neither this nor queued audio can play.
        let denied = Access {
            roster: view,
            blocked: deny,
            ..local
        };
        assert!(b.send(&mut ba, remote, reverse, other, audio(2), NOW).1);
        let late = a.next().await.unwrap();
        assert!(!a.permits_render(&ab, denied, permit));
        // Exercise both transitions as the first observation of the
        // change. The first one must flush the live binding.
        for receive in [receive_first, !receive_first] {
            let effects = if receive {
                let (effects, received) = a.apply(&mut ab, denied, &late, NOW);
                assert!(received.is_none());
                effects
            } else {
                let (effects, sent) = a.send(&mut ab, denied, forward, mic, audio(2), NOW);
                assert!(!sent);
                effects
            };
            assert!(effects.flush == (receive == receive_first).then_some(forward));
        }
        assert!(!a.permits_render(&ab, local, permit));
        assert!(a.apply(&mut ab, local, &late, NOW).1.is_none());
        out.close(0u32.into(), b"done");
        tokio::try_join!(left.task, right.task).unwrap();
    }
}

#[tokio::test]
async fn full_links_exchange_opus_while_chat_is_parked_and_mute_closes_the_gate() {
    let roster = roster();
    let prior = roster.history_view(&[roster.pin().genesis]).unwrap();
    let (alice, bob) = tokio::join!(endpoint(4), endpoint(7));
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let mut left = Session::start(&alice, out.clone(), &prior);
    let mut right = Session::start(&bob, inc.clone(), &roster);
    tokio::join!(left.controls(), right.controls());
    let (mut a, mut b) = tokio::try_join!(left.ready, right.ready).unwrap();
    let duplicate = json!({"voice_sync":true});
    assert!(
        matches!(query(&out,&duplicate).await, Ok(Reply::Receipt(r)) if r.outcome()==Code::Unsupported)
    );

    let queued =
        tokio::spawn(
            async move { query(&inc, &json!({"chat_offer":[hex::encode([9;32])]})).await },
        );
    let Action::ChatOffer(_, answer) = left.events.recv().await.unwrap().action else {
        panic!()
    };
    let mut caller = listen();
    let mic = unmute(&mut caller);
    let mut listener = listen();
    let blocked = BTreeSet::new();
    let a_access = Access {
        call: &caller,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    let b_access = Access {
        call: &listener,
        ..a_access
    };
    let seat = |endpoint: &Endpoint, id| {
        Seat::current(&roster, *endpoint.id().as_bytes(), [id; 32]).unwrap()
    };
    // Capability survives roster lag. The very same channel can be used
    // once this driver receives Bob's admission, but not before.
    assert!(
        Pair::new(
            Access {
                roster: &prior,
                ..a_access
            },
            [77; 32],
            Scope::Direct,
            seat(&alice, 1),
            seat(&bob, 2)
        )
        .is_none()
    );
    let mut ab = Pair::new(
        a_access,
        [77; 32],
        Scope::Direct,
        seat(&alice, 1),
        seat(&bob, 2),
    )
    .unwrap();
    let mut ba = Pair::new(
        b_access,
        [77; 32],
        Scope::Direct,
        seat(&bob, 2),
        seat(&alice, 1),
    )
    .unwrap();
    bind(&mut a, &mut ab, a_access, &mut b, &mut ba, b_access).await;
    let binding = ab.binding().unwrap();
    // First 960 samples of a synthetic 440 Hz sine, 0.2 peak, encoded
    // with libopus 1.6.1, 48 kHz mono VOIP, 32 kbit/s CBR.
    let opus = hex::decode(concat!(
        "78820283362b5e090000a618cb3e36cfe8427e417c1eb0530af016ef0879ea3697f36415e456e24f",
        "32818ac31cc536085637f99a06549ab3b1a0041ecc52c8acf81c2180a1327f362d23685a7060737a"
    ))
    .unwrap();
    let frame = Frame {
        sequence: 11,
        opus: &opus,
    };
    assert!(a.send(&mut ab, a_access, binding, mic, frame, NOW).1);
    let input = b.next().await.unwrap();
    let (effects, received) = b.apply(&mut ba, b_access, &input, NOW);
    let received = received.unwrap();
    assert_eq!(received.frame, frame);
    assert_eq!(received.frame.position(), 10560);
    assert!(effects.flush.is_none() && b.permits_render(&ba, b_access, received.permit));
    assert!(b.apply(&mut ba, b_access, &input, NOW).1.is_none());
    let _ = caller.step(caller.generation(), Local::Mute, NOW);
    let muted = Access {
        call: &caller,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    assert!(
        !a.send(
            &mut ab,
            muted,
            binding,
            mic,
            Frame {
                sequence: 12,
                ..frame
            },
            NOW
        )
        .1
    );
    let return_mic = unmute(&mut listener);
    let talking = Access {
        call: &listener,
        ..muted
    };
    let reverse = ba.binding().unwrap();
    assert!(b.send(&mut ba, talking, reverse, return_mic, frame, NOW).1);
    let reply = a.next().await.unwrap();
    assert_eq!(a.apply(&mut ab, muted, &reply, NOW).1.unwrap().frame, frame);
    let limited = Access {
        unrestricted: false,
        ..talking
    };
    assert!(b.check(&mut ba, limited, NOW).flush.is_some());
    assert!(!b.permits_render(&ba, talking, received.permit));
    assert_eq!(ba.state(), State::Paused);
    answer.send(vec![]).unwrap();
    assert!(matches!(queued.await.unwrap(), Ok(Reply::ChatFetch { .. })));

    // A new authenticated connection may reuse both the numeric index
    // and sequence. Delayed input from the old one must not win that race.
    let (new_out, new_inc) = connect(&alice, &bob, transport::ALPN).await;
    let mut new_left = Session::start(&alice, new_out.clone(), &roster);
    let mut new_right = Session::start(&bob, new_inc, &roster);
    tokio::join!(new_left.controls(), new_right.controls());
    let (mut next_a, mut next_b) = tokio::try_join!(new_left.ready, new_right.ready).unwrap();
    assert!(next_a.check(&mut ab, muted, NOW).flush == Some(binding));
    bind(&mut next_a, &mut ab, muted, &mut next_b, &mut ba, talking).await;
    assert!(!next_b.permits_render(&ba, talking, received.permit));
    assert!(next_a.apply(&mut ab, muted, &reply, NOW).1.is_none());
    assert!(
        !next_b
            .send(&mut ba, talking, reverse, return_mic, frame, NOW)
            .1
    );
    let current = ba.binding().unwrap();
    assert!(
        next_b
            .send(&mut ba, talking, current, return_mic, frame, NOW)
            .1
    );
    let fresh = next_a.next().await.unwrap();
    assert_eq!(
        next_a.apply(&mut ab, muted, &fresh, NOW).1.unwrap().frame,
        frame
    );
    let (effects, sent) = next_b.send(
        &mut ba,
        talking,
        current,
        return_mic,
        Frame {
            sequence: u32::MAX,
            ..frame
        },
        NOW,
    );
    assert!(!sent && effects.flush == Some(current));
    assert_eq!(ba.state(), State::Offered);
    let rebind = next_a.next().await.unwrap();
    assert!(next_a.apply(&mut ab, muted, &rebind, NOW).0.flush.is_some());
    signal(&mut next_b, &mut ba, talking).await;
    signal(&mut next_a, &mut ab, muted).await;
    let rebound = ba.binding().unwrap();
    let zero = Frame {
        sequence: 0,
        ..frame
    };
    assert!(
        next_b
            .send(&mut ba, talking, rebound, return_mic, zero, NOW)
            .1
    );
    let first = next_a.next().await.unwrap();
    assert_eq!(
        next_a.apply(&mut ab, muted, &first, NOW).1.unwrap().frame,
        zero
    );
    drop(next_b);
    assert!(next_a.next().await.is_none());
    let failure = next_a.check(&mut ab, muted, NOW);
    assert!(failure.flush.is_some());
    assert_eq!(failure.disabled, Some(pair::Failure::ControlStream));
    assert_eq!(ab.state(), State::Paused);
    new_out.close(0u32.into(), b"done");
    let (l, r) = tokio::join!(new_left.task, new_right.task);
    l.unwrap();
    r.unwrap();
    // Cancelling the replaced session also retires its Channel even
    // when a caller still holds the connection for a retirement notice.
    left.task.abort();
    assert!(left.task.await.unwrap_err().is_cancelled());
    assert!(a.next().await.is_none());
    out.close(0u32.into(), b"done");
    right.task.await.unwrap();
}

#[tokio::test]
async fn broken_voice_framing_retires_only_voice_and_cannot_reset_the_allocator() {
    let roster = roster();
    let (alice, bob) = tokio::join!(endpoint(4), endpoint(7));
    for bad in [b"".as_slice(), b"\x20\x00", b"\x00\x01{"] {
        let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
        let mut left = Session::start(&alice, out.clone(), &roster);
        left.controls().await;
        let (mut send, request) = transport::request::<Value>(&inc).await.unwrap();
        assert_eq!(request, Some(json!({"voice_sync":true})));
        let (mut subscribe, mut receive) = inc.open_bi().await.unwrap();
        subscribe
            .write_all(br#"{"voice_sync":true}"#)
            .await
            .unwrap();
        subscribe.finish().unwrap();
        let mut preface = [0; PREFACE.len()];
        receive.read_exact(&mut preface).await.unwrap();
        assert_eq!(preface, PREFACE);
        if bad.is_empty() {
            send.write_all(b"wrong stream").await.unwrap();
            assert!(left.ready.await.is_err());
        } else {
            send.write_all(PREFACE).await.unwrap();
            let mut channel = left.ready.await.unwrap();
            send.write_all(bad).await.unwrap();
            assert!(channel.next().await.is_none());
        }
        assert!(matches!(query(&inc,&json!({"voice_sync":true})).await,
                         Ok(Reply::Receipt(r)) if r.outcome()==Code::Unsupported));
        let request = Request::Inventory { offer: vec![] };
        let ask = query(&inc, &request);
        let handle = async {
            let Action::Offer(_, answer) = left.events.recv().await.unwrap().action else {
                panic!()
            };
            answer.send(vec![]).unwrap();
        };
        let (reply, ()) = tokio::join!(ask, handle);
        assert!(matches!(reply, Ok(Reply::Fetch { .. })));
        let request = json!({"chat_offer":[hex::encode([12;32])]});
        let handle = async {
            let Action::ChatOffer(_, answer) = left.events.recv().await.unwrap().action else {
                panic!()
            };
            answer.send(vec![]).unwrap();
        };
        let (reply, ()) = tokio::join!(query(&inc, &request), handle);
        assert!(matches!(reply, Ok(Reply::ChatFetch { .. })));
        out.close(0u32.into(), b"done");
        left.task.await.unwrap();
    }
}

#[tokio::test]
async fn text_only_or_restricted_sessions_never_subscribe() {
    let roster = roster();
    let (alice, bob, outsider) = tokio::join!(endpoint(4), endpoint(7), endpoint(10));
    let (out, inc) = connect(&alice, &bob, transport::TEXT_ALPN).await;
    let mut left = Session::start(&alice, out.clone(), &roster);
    let mut right = Session::start(&bob, inc.clone(), &roster);
    tokio::join!(left.controls(), right.controls());
    assert!(left.ready.await.is_err() && right.ready.await.is_err());
    for link in [&out, &inc] {
        assert!(
            matches!(query(link,&json!({"voice_sync":true})).await, Ok(Reply::Receipt(r)) if r.outcome()==Code::Unsupported)
        );
    }
    out.close(0u32.into(), b"done");
    let (l, r) = tokio::join!(left.task, right.task);
    l.unwrap();
    r.unwrap();
    // A removed or restricted peer gets only the ordinary Safe reader.
    let (out, inc) = connect(&alice, &outsider, transport::ALPN).await;
    let (tx, mut events) = mpsc::channel(1);
    let safe = Feed::default();
    let task = tokio::spawn(safe.session(out.clone(), tx));
    let Action::Controls { answer, .. } = events.recv().await.unwrap().action else {
        panic!()
    };
    answer.send(vec![]).unwrap();
    assert!(
        matches!(query(&inc,&json!({"voice_sync":true})).await, Ok(Reply::Receipt(r)) if r.outcome()==Code::Unsupported)
    );
    out.close(0u32.into(), b"done");
    task.await.unwrap();
}

#[tokio::test]
async fn a_parked_driver_resumes_in_order_after_more_than_one_window() {
    let (alice, bob) = tokio::join!(endpoint(4), endpoint(7));
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let (mut send, _recv) = out.open_bi().await.unwrap();
    let optional = br#"{"op":"future"}"#;
    send.write_all(&u16::try_from(optional.len()).unwrap().to_be_bytes())
        .await
        .unwrap();
    send.write_all(optional).await.unwrap();
    let count = u64::try_from(QUEUE * 3).unwrap();
    let ready = |index| Ready {
        call: [1; 32],
        commitment: [2; 32],
        receive: index,
        echo: None,
    };
    for n in 1..=count {
        send.write_all(&encode(Control::Ready(ready(n))).unwrap())
            .await
            .unwrap();
    }
    send.finish().unwrap();
    let (_reply, recv) = inc.accept_bi().await.unwrap();
    let (tx, mut rx) = mpsc::channel(QUEUE);
    let drain = async {
        for n in 1..=count {
            assert!(matches!(rx.recv().await, Some(Control::Ready(r)) if r == ready(n)));
        }
    };
    tokio::join!(read(recv, tx), drain);
    out.close(0u32.into(), b"done");
}

#[tokio::test]
async fn a_completed_probe_never_grants_a_nonmember_or_blocked_peer_audio() {
    let roster = roster();
    let (alice, bob, other) = tokio::join!(endpoint(4), endpoint(7), endpoint(10));
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let (extra, incoming) = connect(&alice, &other, transport::ALPN).await;
    let mut left = Session::start(&alice, out.clone(), &roster);
    let mut right = Session::start(&bob, inc, &roster);
    let mut probe = Session::start(&alice, extra.clone(), &roster);
    let mut unknown = Session::start(&other, incoming, &roster);
    tokio::join!(
        left.controls(),
        right.controls(),
        probe.controls(),
        unknown.controls()
    );
    let (mut a, mut b, mut outsider, remote) =
        tokio::try_join!(left.ready, right.ready, probe.ready, unknown.ready).unwrap();
    let listener = listen();
    let mut caller = listen();
    let mic = unmute(&mut caller);
    let open = Access {
        call: &listener,
        roster: &roster,
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let talking = Access {
        call: &caller,
        ..open
    };
    let seat = |who: &Endpoint, n| Seat::current(&roster, *who.id().as_bytes(), [n; 32]);
    assert!(seat(&other, 3).is_none());
    let ab = || {
        Pair::new(
            open,
            [42; 32],
            Scope::Direct,
            seat(&alice, 1).unwrap(),
            seat(&bob, 2).unwrap(),
        )
        .unwrap()
    };
    let mut accepted = ab();
    let mut ba = Pair::new(
        talking,
        [42; 32],
        Scope::Direct,
        seat(&bob, 2).unwrap(),
        seat(&alice, 1).unwrap(),
    )
    .unwrap();
    bind(&mut a, &mut accepted, open, &mut b, &mut ba, talking).await;
    let binding = ba.binding().unwrap();
    let frame = Frame {
        sequence: 1,
        opus: &[0xf8, 0xff, 0xfe],
    };
    assert!(b.send(&mut ba, talking, binding, mic, frame, NOW).1);
    let audio = a.next().await.unwrap();
    let permit = a.apply(&mut accepted, open, &audio, NOW).1.unwrap().permit;
    assert!(a.permits_render(&accepted, open, permit));
    let blocked = BTreeSet::from([roster
        .stable_account(&roster.active(bob.id().as_bytes()).unwrap().account)
        .unwrap()]);
    let denied = Access {
        blocked: &blocked,
        ..open
    };
    let mut claimed = ab();
    for (local, sender, pair, access) in [
        (&mut outsider, &remote, &mut claimed, open),
        (&mut a, &b, &mut accepted, denied),
    ] {
        let _ = local.offer(pair, access, NOW);
        assert!(pair.binding().is_none());
        // Even a correct digest for Bob's public seat on this connection
        // cannot substitute for Bob as the authenticated endpoint.
        let mut exporter = [0; 32];
        sender
            .connection
            .export_keying_material(
                &mut exporter,
                b"EXPORTER-lalia-voice",
                &roster.pin().genesis,
            )
            .unwrap();
        let mut claimed_link = pair::Link::new(
            exporter,
            *bob.id().as_bytes(),
            *alice.id().as_bytes(),
            pair::MAX_DATAGRAM,
        );
        let mut claimed_seats = Pair::new(
            talking,
            [42; 32],
            Scope::Direct,
            seat(&bob, 2).unwrap(),
            seat(&alice, 1).unwrap(),
        )
        .unwrap();
        let offer = claimed_seats
            .step(talking, Some(&mut claimed_link), pair::Event::Offer, NOW)
            .send
            .unwrap();
        sender
            .outgoing
            .send(Control::Ready(Ready {
                echo: Some(1),
                ..offer
            }))
            .await
            .unwrap();
        let ctl = local.next().await.unwrap();
        let (effects, media) = local.apply(pair, access, &ctl, NOW);
        assert!(!effects.reconcile && media.is_none() && pair.binding().is_none());
        sender
            .connection
            .send_datagram(vec![1, 0, 0, 0, 2, 0xf8, 0xff, 0xfe].into())
            .unwrap();
        let packet = local.next().await.unwrap();
        assert!(local.apply(pair, access, &packet, NOW).1.is_none());
        assert!(!local.permits_render(pair, access, permit));
    }
    assert_eq!(accepted.state(), State::Revoked);
    assert!(!a.permits_render(&accepted, open, permit));
    out.close(0u32.into(), b"done");
    extra.close(0u32.into(), b"done");
    tokio::try_join!(left.task, right.task, probe.task, unknown.task).unwrap();
}
