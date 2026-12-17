use super::signal::{Exchange, Message};
use super::*;
use lalia_core::voice::room::{
    Audience, Author, Error, Evidence, Record, Room, Verifier,
    gossip::{Ask, Cursor, Entry, Page},
};

fn packet(message: Message) -> Control {
    Control::Room(Signal {
        root: [2; 32],
        message,
    })
}

#[test]
fn the_largest_pages_fit_one_control_and_keep_the_exact_signed_bytes() {
    let cursor = |ask| Cursor {
        connection: [1; 32],
        digest: [2; 32],
        sequence: u64::MAX,
        ask,
    };
    let key = [7; 32];
    let record = |len| Record {
        author: Author {
            revision: [0xab; 32],
            device: [0xcd; 32],
        },
        wire: (0..=255).cycle().take(len).collect(),
    };
    let entries = (0..32)
        .map(|n| Entry {
            key: [n; 32],
            tenure: Some((key, u64::MAX)),
        })
        .collect();
    for (ask, page) in [
        (Ask::Range(None), Page::Gone),
        (Ask::Statement { key, part: 0 }, Page::Absent),
        (Ask::Range(Some(key)), Page::Range(entries, false)),
        (
            Ask::Departures {
                key,
                offset: usize::MAX,
            },
            Page::Departures(vec![key; 32]),
        ),
        (
            Ask::Frontier {
                key,
                offset: usize::MAX,
            },
            Page::Frontier(vec![key; 64], true),
        ),
        (
            Ask::Statement { key, part: 2 },
            Page::Statement(record(4096)),
        ),
    ] {
        let bytes = encode(packet(Message::Page {
            cursor: cursor(ask),
            page,
        }))
        .unwrap();
        assert!(bytes.len() <= MAX_CONTROL);
        let parsed = decode(&bytes[2..]).unwrap().unwrap();
        let Control::Room(Signal {
            root,
            message: Message::Page { cursor: pos, page },
        }) = &parsed
        else {
            panic!()
        };
        assert_eq!(*root, [2; 32]);
        assert_eq!(*pos, cursor(ask));
        if let Page::Statement(r) = page {
            assert_eq!(r.wire, record(4096).wire);
            assert!(r.author == record(1).author);
        }
        assert_eq!(encode(parsed).unwrap(), bytes);
    }
    let pair = encode(packet(Message::Replacement {
        retirement: record(4096),
        acceptance: record(512),
    }))
    .unwrap();
    assert_eq!(encode(decode(&pair[2..]).unwrap().unwrap()).unwrap(), pair);
    for size in [0, 4097] {
        assert!(
            encode(packet(Message::Invite {
                record: record(size)
            }))
            .is_none()
        );
    }
    let mut json = serde_json::to_value(packet(Message::Invite { record: record(1) })).unwrap();
    json["future"] = json!(123);
    json["message"]["future"] = json!([1, 2, 3]);
    assert!(matches!(
        decode(json.to_string().as_bytes()),
        Ok(Some(Control::Room(_)))
    ));
    json["requires"] = json!(["future"]);
    assert!(decode(json.to_string().as_bytes()).is_err());
    json["requires"] = json!([]);
    json["message"]["type"] = json!("future");
    assert!(matches!(decode(json.to_string().as_bytes()), Ok(None)));
    json["message"]["type"] = json!("invite");
    assert_eq!(json["message"]["record"]["data"], "AA==");
    for data in ["", "AA", "AB==", "AA==\n", &"A".repeat(5464)] {
        json["message"]["record"]["data"] = json!(data);
        assert!(decode(json.to_string().as_bytes()).is_err());
    }
    json["message"]["record"]["data"] = json!("AA==");
    json["message"]["record"]["device"] = json!("AB".repeat(32));
    assert!(decode(json.to_string().as_bytes()).is_err());
    let cursor = cursor(Ask::Range(None));
    for page in [
        json!({"frontier": [vec![hex::encode(key); 65], true]}),
        json!({"range": [vec![json!({"key": hex::encode(key)}); 33], true]}),
    ] {
        let mut json = serde_json::to_value(packet(Message::Page {
            cursor,
            page: Page::Gone,
        }))
        .unwrap();
        json["message"]["page"] = page;
        assert!(decode(json.to_string().as_bytes()).is_err());
    }
}

async fn read_signal(channel: &mut Channel, access: Access<'_>, root: Id) -> Signal {
    let mut input = channel.next().await.unwrap();
    let signal = channel.take_signal(&mut input, access).unwrap();
    assert!(channel.take_signal(&mut input, access).is_none());
    assert_eq!(signal.root, root);
    signal
}

#[tokio::test]
async fn direct_ring_and_confirmed_seat_cross_the_live_lane_with_chat_parked() {
    let roster = roster().invite(&key(5), account(9)).unwrap();
    let (alice, bob, eve) = tokio::join!(endpoint(4), endpoint(7), endpoint(10));
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let (other, third) = connect(&alice, &eve, transport::ALPN).await;
    let mut left = Session::start(&alice, out, &roster);
    let mut right = Session::start(&bob, inc, &roster);
    let mut extra = Session::start(&alice, other, &roster);
    let mut outsider = Session::start(&eve, third, &roster);
    tokio::join!(
        left.controls(),
        right.controls(),
        extra.controls(),
        outsider.controls()
    );
    let (mut a, mut b, mut e, _third) =
        tokio::try_join!(left.ready, right.ready, extra.ready, outsider.ready).unwrap();
    let call = Call::default();
    let access = Access {
        call: &call,
        roster: &roster,
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let account = |ep: &Endpoint| {
        Seat::current(&roster, *ep.id().as_bytes(), [0; 32])
            .unwrap()
            .account()
    };
    let blocked = Access {
        blocked: &BTreeSet::from([account(&alice)]),
        ..access
    };
    let root = Evidence::start(
        &roster,
        *alice.id().as_bytes(),
        &key(5),
        Audience::Direct {
            recipient: account(&bob),
        },
        [9; 32],
        [10; 32],
    )
    .unwrap();
    let id = root.id();
    let mut caller = Room::new(root, *alice.id().as_bytes()).unwrap();
    let mut first = Verifier::default();
    let mut second = Verifier::default();
    let invite = || Message::Invite {
        record: caller.root_record(),
    };
    assert!(!e.signal(&caller, access, NOW, invite()));
    assert!(e.is_open());
    assert!(a.signal(&caller, access, NOW, invite()));
    let mut pending = b.next().await.unwrap();
    assert!(b.take_signal(&mut pending, blocked).is_none());
    assert!(a.signal(&caller, access, NOW, invite()));
    let mut pending = b.next().await.unwrap();
    assert!(e.take_signal(&mut pending, access).is_none());
    let mut signal = b.take_signal(&mut pending, access).unwrap();
    let peer = b.peer(access, NOW).unwrap();
    let (pin, dir) = Directory::genesis([1; 32], [44; 32], &key(3), self::account(3)).unwrap();
    let other_genesis = dir
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), self::account(6))
        .unwrap();
    let wrong_network = b
        .peer(
            Access {
                roster: &other_genesis,
                ..access
            },
            NOW,
        )
        .unwrap();
    assert!(signal.open(&mut second, wrong_network, &[]).is_err());
    signal.root[0] ^= 1;
    assert!(matches!(
        signal.open(&mut second, peer, &[]),
        Err(Error::Invalid)
    ));
    signal.root[0] ^= 1;
    assert!(matches!(
        signal.open(&mut second, e.peer(access, NOW).unwrap(), &[]),
        Err(Error::Ineligible)
    ));
    let (mut listener, ring) = signal.open(&mut second, peer, &[]).unwrap();
    assert_eq!(ring, Some(account(&alice)));
    assert!(matches!(
        signal.open(&mut second, peer, &[]),
        Err(Error::Replay)
    ));
    signal.root[0] ^= 1;
    assert!(matches!(
        signal.open(&mut second, peer, &[]),
        Err(Error::Invalid)
    ));
    assert_eq!(listener.members(&roster).len(), 1);
    let record = listener.request(&roster, &key(8), [11; 32], NOW).unwrap();
    assert!(b.signal(&listener, access, NOW, Message::Join { record }));
    let Message::Join { record } = read_signal(&mut a, access, id).await.message else {
        panic!()
    };
    let record = caller
        .propose(&mut first, a.peer(access, NOW).unwrap(), &key(5), &record)
        .unwrap();
    assert!(a.signal(&caller, access, NOW, Message::Proposal { record }));
    let Message::Proposal { record } = read_signal(&mut b, access, id).await.message else {
        panic!()
    };
    listener
        .confirm(b.peer(access, NOW).unwrap(), &key(8), &record)
        .unwrap();
    assert_eq!(caller.members(&roster).len(), 1);
    assert_eq!(listener.members(&roster).len(), 2);

    let mut receive = Exchange::default();
    let mut send = Exchange::default();
    let fetch = |root| Signal {
        root,
        message: Message::Fetch {
            cursor: Cursor {
                connection: [42; 32],
                digest: listener.digest(),
                sequence: 0,
                ask: Ask::Range(None),
            },
        },
    };
    assert!(matches!(
        receive.receive(
            &mut caller,
            &mut first,
            a.peer(access, NOW).unwrap(),
            fetch([0; 32])
        ),
        Err(Error::Invalid)
    ));
    assert!(matches!(
        receive.receive(
            &mut caller,
            &mut first,
            e.peer(access, NOW).unwrap(),
            fetch(id)
        ),
        Err(Error::Ineligible)
    ));
    let fetch_root = Signal {
        root: id,
        message: Message::RootFetch {
            tip: roster.tip(),
            offset: 0,
        },
    };
    assert!(matches!(
        receive.receive(
            &mut caller,
            &mut first,
            e.peer(access, NOW).unwrap(),
            fetch_root
        ),
        Err(Error::Ineligible)
    ));
    let (digest, announce) = send
        .advertise(&listener, b.peer(access, NOW).unwrap(), true)
        .unwrap();
    assert_eq!(digest, listener.digest());
    let wrong_cursor = fetch(id);
    assert!(matches!(
        send.receive(
            &mut listener,
            &mut second,
            b.peer(access, NOW).unwrap(),
            wrong_cursor
        ),
        Ok((
            Some(Message::Page {
                page: Page::Gone,
                ..
            }),
            _
        ))
    ));
    assert!(b.signal(&listener, access, NOW, announce));
    let mut input = read_signal(&mut a, access, id).await;
    assert_eq!(
        input
            .open(&mut first, a.peer(access, NOW).unwrap(), &[])
            .unwrap()
            .1,
        None
    );
    // One range and three individually signed statements.
    for count in 0..=4 {
        let (next, progress) = receive
            .receive(&mut caller, &mut first, a.peer(access, NOW).unwrap(), input)
            .unwrap();
        assert_eq!(progress.deferred, None);
        if count == 4 {
            assert!(next.is_none() && progress.finished && progress.changed);
            break;
        }
        assert!(!progress.changed);
        assert_eq!(caller.members(&roster).len(), 1);
        assert!(a.signal(&caller, access, NOW, next.unwrap()));
        let query = read_signal(&mut b, access, id).await;
        let (answer, served) = send
            .receive(
                &mut listener,
                &mut second,
                b.peer(access, NOW).unwrap(),
                query,
            )
            .unwrap();
        assert!(!served.changed);
        assert!(b.signal(&listener, access, NOW, answer.unwrap()));
        input = read_signal(&mut a, access, id).await;
    }
    assert!(receive.deadline().is_none());
    let expiry = send.deadline().unwrap();
    assert!(!send.expire(expiry));
    assert!(send.deadline().is_none());
    assert_eq!(caller.digest(), listener.digest());
    assert_eq!(caller.members(&roster).len(), 2);
    // Hold the writer's room permits, leaving only the readiness window.
    let queue = a.outgoing.clone();
    let permits = queue.try_reserve_many(QUEUE).unwrap();
    assert!(!a.signal(
        &caller,
        access,
        NOW,
        Message::Digest {
            digest: caller.digest()
        }
    ));
    assert!(a.is_open());
    let ready = Ready {
        call: [9; 32],
        commitment: [42; 32],
        receive: 1,
        echo: None,
    };
    a.outgoing.try_send(Control::Ready(ready)).unwrap();
    assert!(matches!(b.next().await.unwrap().data, Data::Control(r) if r == ready));
    b.outgoing.try_send(Control::Ready(ready)).unwrap();
    assert!(matches!(a.next().await.unwrap().data, Data::Control(r) if r == ready));
    assert!(b.signal(&listener, access, NOW, Message::Refresh));
    // A full reply window must not stall datagrams, regardless of which
    // transport delivered first. The request must survive the wakeup.
    b.connection.send_datagram(vec![13].into()).unwrap();
    assert!(matches!(a.next().await.unwrap().data, Data::Datagram(bytes) if bytes == [13]));
    drop(permits);
    let mut input = a.next().await.unwrap();
    assert!(matches!(
        a.take_signal(&mut input, access).unwrap().message,
        Message::Refresh
    ));
    assert!(a.service(true).await.unwrap().writable());
    assert!(a.signal(&caller, access, NOW, Message::Refresh));
    assert!(matches!(
        read_signal(&mut b, access, id).await.message,
        Message::Refresh
    ));
    assert!(!b.signal(
        &listener,
        blocked,
        NOW,
        Message::Digest {
            digest: listener.digest()
        }
    ));
    // Drop the listener and let four later roots displace it from the
    // verifier's recent proofs. Only the verified ID remains at Bob.
    drop(listener);
    for n in 1..=4 {
        let proof = Evidence::start(
            &roster,
            *alice.id().as_bytes(),
            &key(5),
            Audience::General,
            [n; 32],
            [10; 32],
        )
        .unwrap();
        second
            .verify(
                &roster,
                proof.author(),
                proof.wire(),
                &[],
                Duration::from_secs(u64::from(n) * 15),
            )
            .unwrap();
    }
    // After reconnect the session verifier checks the invitation
    // independently of the call reducer's ring throttle.
    let original = b.source();
    a.connection.close(0u32.into(), b"reconnect");
    tokio::try_join!(left.task, right.task).unwrap();
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let mut left = Session::start(&alice, out.clone(), &roster);
    let mut right = Session::start(&bob, inc, &roster);
    tokio::join!(left.controls(), right.controls());
    let (mut a, mut b) = tokio::try_join!(left.ready, right.ready).unwrap();
    assert_ne!(b.source().connection, original.connection);
    let later = Duration::from_secs(90);
    assert!(a.signal(
        &caller,
        access,
        later,
        Message::Invite {
            record: caller.root_record()
        }
    ));
    let replay = read_signal(&mut b, access, id).await;
    assert!(matches!(
        b.introduce(&mut second, access, later, replay),
        Err(Error::Replay)
    ));
    let fresh = Evidence::start(
        &roster,
        *alice.id().as_bytes(),
        &key(5),
        Audience::Direct {
            recipient: account(&bob),
        },
        [21; 32],
        [22; 32],
    )
    .unwrap();
    let new = Room::new(fresh, *alice.id().as_bytes()).unwrap();
    assert!(a.signal(
        &new,
        access,
        later,
        Message::Invite {
            record: new.root_record()
        }
    ));
    let invite = read_signal(&mut b, access, new.id()).await;
    let intro = b
        .introduce(&mut second, access, later, invite)
        .unwrap()
        .unwrap();
    assert_eq!(intro.caller, Some(account(&alice)));
    out.close(0u32.into(), b"done");
    tokio::try_join!(left.task, right.task).unwrap();
}

#[tokio::test]
async fn detached_invitation_uses_its_original_commitment_connection_and_deadline() {
    let mut past = roster();
    for n in (9..=198).step_by(3) {
        past = past.invite(&key(5), account(n)).unwrap();
    }
    let later = past.invite(&key(5), account(201)).unwrap();
    let (alice, bob) = tokio::join!(endpoint(4), endpoint(7));
    let (out, inc) = connect(&alice, &bob, transport::ALPN).await;
    let mut left = Session::start(&alice, out, &past);
    let mut right = Session::start(&bob, inc, &later);
    tokio::join!(left.controls(), right.controls());
    let (mut a, mut b) = tokio::try_join!(left.ready, right.ready).unwrap();
    let call = Call::default();
    let access = Access {
        roster: &later,
        blocked: &BTreeSet::new(),
        call: &call,
        unrestricted: true,
    };
    let recipient = Seat::current(&past, *bob.id().as_bytes(), [0; 32])
        .unwrap()
        .account();
    let root = Evidence::start(
        &past,
        *alice.id().as_bytes(),
        &key(5),
        Audience::Direct { recipient },
        [1; 32],
        [2; 32],
    )
    .unwrap();
    let id = root.id();
    let mut caller = Room::new(root, *alice.id().as_bytes()).unwrap();
    let mut verifier = Verifier::default();
    let mut owner = Verifier::default();
    let mut send = Exchange::default();
    let general = Evidence::start(
        &past,
        *alice.id().as_bytes(),
        &key(5),
        Audience::General,
        [5; 32],
        [6; 32],
    )
    .unwrap();
    let general = Room::new(general, *alice.id().as_bytes()).unwrap();
    let announce = || Signal {
        root: general.id(),
        message: Message::Announce {
            record: general.root_record(),
            digest: general.digest(),
        },
    };
    let tip = past.tip();
    let page = |tip, offset, heads, end| Signal {
        root: general.id(),
        message: Message::RootPage {
            tip,
            offset,
            heads,
            end,
        },
    };
    let valid = past.history_frontier();
    let first_page = || valid[..64].to_vec();
    assert!(
        b.introduce(&mut verifier, access, NOW, announce())
            .unwrap()
            .is_none()
    );
    let _ = read_signal(&mut a, access, general.id()).await;
    for bad in [
        page([0; 32], 0, first_page(), false),
        page(tip, 64, first_page(), false),
    ] {
        assert!(matches!(
            b.introduce(&mut verifier, access, NOW, bad),
            Err(Error::Invalid)
        ));
    }
    let mut unsorted = first_page();
    unsorted.swap(0, 1);
    assert!(matches!(
        b.introduce(&mut verifier, access, NOW, page(tip, 0, unsorted, false)),
        Err(Error::Invalid)
    ));
    assert_eq!(b.introduction_deadline(), None);
    assert!(
        b.introduce(&mut verifier, access, NOW, announce())
            .unwrap()
            .is_none()
    );
    let _ = read_signal(&mut a, access, general.id()).await;
    let wrong = later.history_frontier();
    assert!(
        b.introduce(
            &mut verifier,
            access,
            NOW,
            page(tip, 0, wrong[..64].to_vec(), false)
        )
        .unwrap()
        .is_none()
    );
    let _ = read_signal(&mut a, access, general.id()).await;
    assert!(matches!(
        b.introduce(
            &mut verifier,
            access,
            NOW,
            page(tip, 64, wrong[64..].to_vec(), true)
        ),
        Err(Error::Invalid)
    ));
    assert!(
        b.introduce(&mut verifier, access, NOW, announce())
            .unwrap()
            .is_none()
    );
    let _ = read_signal(&mut a, access, general.id()).await;
    for offset in [1, 128, usize::MAX] {
        let bad = Signal {
            root: id,
            message: Message::RootFetch { tip, offset },
        };
        assert!(matches!(
            send.receive(&mut caller, &mut owner, a.peer(access, NOW).unwrap(), bad),
            Err(Error::Invalid)
        ));
    }
    let direct_announcement = Signal {
        root: id,
        message: Message::Announce {
            record: caller.root_record(),
            digest: caller.digest(),
        },
    };
    assert!(
        b.introduce(&mut verifier, access, NOW, direct_announcement)
            .is_err()
    );
    assert!(a.signal(
        &caller,
        access,
        NOW,
        Message::Invite {
            record: caller.root_record()
        }
    ));
    let first = read_signal(&mut b, access, id).await;
    assert!(
        b.introduce(&mut verifier, access, NOW, first)
            .unwrap()
            .is_none()
    );
    let seconds = Duration::from_secs;
    // Discovery was already in progress. A stale page for that root
    // cannot satisfy the invite, even when both use the very same tip.
    assert!(matches!(
        b.introduce(
            &mut verifier,
            access,
            NOW,
            page(tip, 0, first_page(), false)
        ),
        Err(Error::Invalid)
    ));
    let repeat = Signal {
        root: id,
        message: Message::Invite {
            record: caller.root_record(),
        },
    };
    assert!(matches!(
        b.introduce(&mut verifier, access, seconds(20), repeat),
        Err(Error::Busy)
    ));
    for offset in [0, 64] {
        let fetch = read_signal(&mut a, access, id).await;
        assert!(
            matches!(fetch.message, Message::RootFetch { tip, offset: n } if n == offset && tip == past.tip())
        );
        let (reply, _) = send
            .receive(&mut caller, &mut owner, a.peer(access, NOW).unwrap(), fetch)
            .unwrap();
        assert!(a.signal(&caller, access, NOW, reply.unwrap()));
        let response = read_signal(&mut b, access, id).await;
        assert_eq!(b.introduction_deadline(), Some(seconds(30)));
        let result = b
            .introduce(&mut verifier, access, seconds(29), response)
            .unwrap();
        if offset == 0 {
            assert!(result.is_none());
        } else {
            let opened = result.unwrap();
            assert_eq!(opened.room.root().frontier(), past.history_frontier());
            let mut local = Call::default();
            assert_eq!(
                local.invite(opened.caller.unwrap(), seconds(100), opened.elapsed),
                [Effect::Ring]
            );
            assert_eq!(local.deadline(), Some(seconds(101)));
        }
    }
    assert!(b.introduction_deadline().is_none());
    assert!(
        b.introduce(&mut verifier, access, seconds(30), announce())
            .unwrap()
            .is_none()
    );
    let _ = read_signal(&mut a, access, general.id()).await;
    assert!(matches!(
        b.introduce(
            &mut verifier,
            access,
            seconds(60),
            page(tip, 0, first_page(), false)
        ),
        Err(Error::Expired)
    ));
    assert!(b.introduction_deadline().is_none());
    let mut fresh = Verifier::default();
    let direct = Signal {
        root: id,
        message: Message::Announce {
            record: caller.root_record(),
            digest: caller.digest(),
        },
    };
    assert!(
        b.introduce(&mut fresh, access, seconds(61), direct)
            .unwrap()
            .is_none()
    );
    let _ = read_signal(&mut a, access, id).await;
    let invite = Signal {
        root: id,
        message: Message::Invite {
            record: caller.root_record(),
        },
    };
    assert!(
        b.introduce(&mut fresh, access, seconds(80), invite)
            .unwrap()
            .is_none()
    );
    assert_eq!(b.introduction_deadline(), Some(seconds(91)));
    for (offset, heads, end) in [(0, first_page(), false), (64, valid[64..].to_vec(), true)] {
        let response = Signal {
            root: id,
            message: Message::RootPage {
                tip,
                offset,
                heads,
                end,
            },
        };
        let result = b
            .introduce(&mut fresh, access, seconds(90), response)
            .unwrap();
        if end {
            let opened = result.unwrap();
            assert!(opened.caller.is_some());
            assert_eq!(opened.elapsed, seconds(29));
        } else {
            assert!(result.is_none());
            let _ = read_signal(&mut a, access, id).await;
        }
    }
}
