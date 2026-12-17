//! Exercise the session boundary. The application would verify the signed
//! record here; an opaque, distinct payload per ID suffices for transport.
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, NetReportConfig, PortmapperConfig, presets},
};
use lalia::{
    Ack,
    network_routes::{self, Event as Route, Routes},
    network_sync::{Action, ChatPacket, Event, Feed, Fetch, Source, fetch, notify_removal},
    transport,
};
use lalia_core::{history::Id, safe::Wire};
use serde_json::{Value, json};
use std::{ops::RangeInclusive, time::Duration};
use tokio::{sync::mpsc, task::JoinHandle};

#[path = "network_sync/chat.rs"]
mod chat;

fn wire(id: Id) -> Wire {
    serde_json::from_value(json!({"safe": hex::encode(id)})).unwrap()
}

async fn loopback() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .portmapper_config(PortmapperConfig::Disabled)
        .net_report_config(NetReportConfig::minimal())
        .alpns(network_routes::alpns())
        .bind()
        .await
        .unwrap()
}

fn routes(local: &Endpoint, peers: &[&Endpoint]) -> Routes {
    let targets = peers.iter().map(|peer| peer.addr()).collect();
    Routes::start(local.clone(), targets, [17; 32], 1).unwrap()
}

async fn online(routes: &mut Routes) -> Connection {
    let Some(Route::Online {
        endpoint,
        connection,
        text_generation,
    }) = routes.next().await
    else {
        panic!("expected an online route");
    };
    assert_eq!(connection.remote_id(), endpoint);
    assert_eq!(
        text_generation,
        (connection.alpn() == transport::TEXT_ALPN).then_some(1)
    );
    connection
}

async fn neighbors(routes: &mut Routes, peers: [&Endpoint; 2]) -> [Connection; 2] {
    let mut links = [online(routes).await, online(routes).await];
    links.sort_by_key(|link| link.remote_id());
    assert_eq!(
        links.each_ref().map(|link| link.remote_id()),
        peers.map(Endpoint::id)
    );
    links
}

async fn replacement(routes: &mut Routes, peer: EndpointId) -> Connection {
    assert!(matches!(routes.next().await, Some(Route::Offline { endpoint }) if endpoint == peer));
    let link = online(routes).await;
    assert_eq!(link.remote_id(), peer);
    link
}

struct Session {
    source: Source,
    events: mpsc::Receiver<Event>,
    task: JoinHandle<()>,
}

impl Session {
    fn start(feed: &Feed, link: Connection) -> Self {
        Self::connect(feed, None, link)
    }

    fn connect(feed: &Feed, ordinary: Option<&Feed>, link: Connection) -> Self {
        Self::open(feed, ordinary.map(|chat| (chat, false)), link)
    }

    fn hpke(feed: &Feed, chat: &Feed, link: Connection) -> Self {
        Self::open(feed, Some((chat, true)), link)
    }

    fn open(feed: &Feed, ordinary: Option<(&Feed, bool)>, link: Connection) -> Self {
        let source = Source {
            endpoint: link.remote_id(),
            connection: link.stable_id(),
        };
        let (send, events) = mpsc::channel(1);
        let task = match ordinary {
            Some((chat, true)) => tokio::spawn(feed.session_full_with_hpke(chat, link, send, true)),
            Some((chat, false)) => tokio::spawn(feed.session_full(chat, link, send)),
            None => tokio::spawn(feed.session(link, send)),
        };
        Self {
            source,
            events,
            task,
        }
    }

    async fn next(&mut self) -> Action {
        let event = self.events.recv().await.expect("session ended early");
        assert_eq!(event.source, self.source);
        event.action
    }

    async fn controls(&mut self, ids: &[Id]) {
        let Action::Controls {
            offset: 0, answer, ..
        } = self.next().await
        else {
            panic!("expected a request for controls");
        };
        answer.send(ids.to_vec()).unwrap();
    }

    async fn offer_proof(&mut self, reader: &mut Self, proof: &str) {
        self.controls(&[[1; 32], [2; 32]]).await;
        let Action::OfferControls(offer, answer) = reader.next().await else {
            panic!("expected control inventory");
        };
        assert_eq!(offer, [[1; 32], [2; 32]]);
        answer.send(vec![[2; 32]]).unwrap();
        let Action::Proof(id, answer) = self.next().await else {
            panic!("expected a single proof request");
        };
        assert_eq!(id, [2; 32]);
        answer.send(Some(proof.into())).unwrap();
    }
}

async fn with_links(test: impl AsyncFnOnce(Connection, Connection)) {
    with_protocol(transport::ALPN, test).await;
}

async fn connected(alpn: &[u8]) -> (Routes, Routes, Connection, Connection) {
    let (a, b) = (loopback().await, loopback().await);
    if alpn == transport::TEXT_ALPN {
        let mut protocols = network_routes::alpns();
        protocols.retain(|p| p != transport::ALPN);
        a.set_alpns(protocols.clone());
        b.set_alpns(protocols);
    }
    let mut left = routes(&a, &[&b]);
    let mut right = routes(&b, &[&a]);
    let (ab, ba) = tokio::join!(online(&mut left), online(&mut right));
    assert_eq!(ab.alpn(), alpn);
    (left, right, ab, ba)
}

async fn checked(test: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(60), test)
        .await
        .expect("sync with independent peer stalled");
}

async fn with_protocol(alpn: &[u8], test: impl AsyncFnOnce(Connection, Connection)) {
    let (_left, _right, ab, ba) = connected(alpn).await;
    checked(test(ab, ba)).await;
}

// A courier batch lasts as long as QUIC's idle timeout. Jump only the
// session clock: the transport must continue to process real loopback I/O.
fn with_courier_clock(feed: &Feed, test: impl AsyncFnOnce(Session, Connection)) {
    use tokio::runtime::Builder;
    let transport = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (_left, _right, ab, ba) = transport.block_on(connected(transport::ALPN));
    Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async { checked(test(Session::start(feed, ab), ba)).await });
}

// Only one end runs a sync session. The other speaks JSON directly so it
// can use a different dialect or interrupt an individual request.
async fn with_peer(feed: &Feed, test: impl AsyncFnOnce(Session, Connection)) {
    with_links(async |ab, ba| test(Session::start(feed, ab), ba).await).await;
}

async fn reply(peer: &Connection, expected: Value, response: Value) {
    transport::answer(
        peer,
        |request: Value| async move {
            assert_eq!(request, expected);
            response
        },
        || panic!("invalid sync request"),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn refused_and_abandoned_fetch_selectors_preserve_control_parts() {
    with_peer(&Feed::default(), async |mut reader, peer| {
        reader.controls(&[]).await;
        let part = "ab".repeat(30 * 1024);
        let packet = json!({"control_part":part});
        assert_eq!(
            transport::exchange(&peer, &packet).await.unwrap(),
            Ack::ACCEPTED
        );

        let (mut send, mut recv) = peer.open_bi().await.unwrap();
        send.write_all(br#"{"fetch":"optional"}"#).await.unwrap();
        recv.stop(1u32.into()).unwrap();
        send.finish().unwrap();

        let reply: Value = transport::query(&peer, &json!({"fetch":"optional"}))
            .await
            .unwrap();
        assert_eq!(reply["result"], "deferred");
        assert_eq!(reply["code"], "refused");

        let last = json!({"control":"cd"});
        let (ack, ()) = tokio::join!(transport::exchange(&peer, &last), async {
            let Action::Control(proof, answer) = reader.next().await else {
                panic!("expected the assembled control");
            };
            assert_eq!(proof, part + "cd");
            answer.send(Ack::ACCEPTED).unwrap();
        });
        assert_eq!(ack.unwrap(), Ack::ACCEPTED);
    })
    .await;
}

#[tokio::test]
async fn isolated_lookups_follow_gaps_without_repeating_misses_or_blocking_sync() {
    let feed = Feed::default();
    with_peer(&feed, async |mut client, peer| {
        client.controls(&[]).await;
        let [old, filled, fresh, last] = [1, 2, 3, 4].map(|i| [i; 32]);
        let request = |id: Id| json!({"fetch":hex::encode(id)});
        feed.seek([old, filled].into_iter());
        reply(
            &peer,
            request(old),
            json!({"result":"deferred","reason":"not held"}),
        )
        .await;
        // Resolve the gap by another path while the lookup is in flight.
        transport::answer(
            &peer,
            |body: Value| {
                assert_eq!(body, request(filled));
                feed.seek([old, fresh].into_iter());
                std::future::ready(json!(wire(filled)))
            },
            || panic!("expected a lookup"),
        )
        .await
        .unwrap();
        reply(&peer, request(fresh), json!(wire(fresh))).await;
        let Action::Recovered(id, post) = client.next().await else {
            panic!("missing isolated response")
        };
        assert_eq!(id, fresh);
        assert_eq!(json!(post), json!(wire(fresh)));
        feed.seek([old, last].into_iter());
        reply(
            &peer,
            request(last),
            json!({"result":"deferred","reason":"unsupported network packet"}),
        )
        .await;
        feed.refresh();
        client.controls(&[]).await;
    })
    .await;
}

fn chat_lookup(id: Id) -> Value {
    json!({"chat_fetch":format!("id:{}", hex::encode(id))})
}

fn hpke_lookup(id: Id) -> Value {
    json!({"chat_fetch":format!("id:{}", hex::encode(id)), "chat_hpke":true})
}

#[tokio::test]
async fn ordinary_lookups_follow_successive_predecessors_without_handoff_receipts() {
    with_links(async |ab, ba| {
        let safe = Feed::default();
        let incoming = Feed::default();
        let outgoing = Feed::default();
        let [absent, tip, previous] = [1, 2, 3].map(|n| [n; 32]);
        incoming.seek_chat([absent, tip].into_iter());
        let mut holder = Session::connect(&safe, Some(&outgoing), ba);
        holder.controls(&[]).await;
        let mut client = Session::hpke(&safe, &incoming, ab);
        client.controls(&[]).await;

        let Action::ChatRead(id, true, answer) = holder.next().await else {
            panic!("expected isolated ordinary lookup");
        };
        assert_eq!(id, absent);
        answer.send(None).unwrap();
        for expected in [tip, previous] {
            let Action::ChatRead(id, true, answer) = holder.next().await else {
                panic!("expected the next predecessor, not a receipt");
            };
            assert_eq!(id, expected);
            let packet = ChatPacket {
                packet: vec![id[0]; 30 * 1024],
                archive: (id == tip).then(|| vec![0xab; 768]),
                epoch: None,
            };
            answer.send(Some(packet.clone())).unwrap();
            let Action::ChatReceive(id, bytes, answer) = client.next().await else {
                panic!("expected normal encrypted admission");
            };
            assert_eq!((id, bytes), (expected, packet));
            if id == tip {
                // The verified tip reveals a new gap. Don't repeat the miss.
                incoming.seek_chat([absent, previous].into_iter());
            }
            answer.send(Ack::ACCEPTED).unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn ordinary_lookups_reach_older_parents_past_misses_and_drop_withdrawn_work() {
    with_links(async |ab, ba| {
        let safe = Feed::default();
        let incoming = Feed::default();
        let outgoing = Feed::default();
        let [stale, withdrawn, parent, new] = [128, 129, 130, 131].map(|n| [n; 32]);
        let misses = || (0..128).map(|n| [n; 32]);
        let initial = || misses().chain([stale, withdrawn, parent, parent]);
        incoming.seek_chat(initial());
        let mut holder = Session::connect(&safe, Some(&outgoing), ba);
        let mut client = Session::connect(&safe, Some(&incoming), ab);
        holder.controls(&[]).await;
        client.controls(&[]).await;

        // Neither an identical snapshot nor newly cited parents should
        // restart the search at the first page.
        for expected in misses() {
            let Action::ChatRead(id, false, answer) = holder.next().await else {
                panic!("expected a missing parent");
            };
            assert_eq!(id, expected);
            if id == [63; 32] {
                incoming.seek_chat(initial());
            }
            if id == [64; 32] {
                incoming.seek_chat([new].into_iter().chain(initial()));
            }
            answer.send(None).unwrap();
        }

        let packet = |byte| ChatPacket {
            packet: vec![byte],
            archive: None,
            epoch: None,
        };
        let Action::ChatRead(id, false, answer) = holder.next().await else {
            panic!("expected an in-flight lookup");
        };
        assert_eq!(id, stale);
        // Withdraw both the in-flight and next ID. Reintroduce the first
        // before the link wakes: the old reply must no longer qualify.
        incoming.seek_chat(misses().chain([new, parent]));
        incoming.seek_chat(misses().chain([stale, new, parent]));
        answer.send(Some(packet(0))).unwrap();
        for expected in [parent, new, stale] {
            let action = tokio::select! {
                action = holder.next() => action,
                _ = client.next() => panic!("admitted a withdrawn response"),
            };
            let Action::ChatRead(id, false, answer) = action else {
                panic!("expected the next current lookup");
            };
            assert_eq!(id, expected);
            answer.send(Some(packet(id[0]))).unwrap();
            let Action::ChatReceive(found, post, answer) = client.next().await else {
                panic!("expected the requested post");
            };
            assert_eq!((found, post), (expected, packet(expected[0])));
            answer.send(Ack::ACCEPTED).unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn ordinary_lookups_only_deliver_a_current_exact_bounded_chat_packet() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut client = Session::connect(&safe, Some(&chat), ab);
        client.controls(&[]).await;
        let stale = [1; 32];
        chat.seek_chat([stale].into_iter());
        let interrupted = [2; 32];
        let last = [3; 32];
        let malformed = [
            (0xaa, json!({"safe":"00"})),
            (0xab, json!({"result":"accepted"})),
            (
                0xac,
                json!({"result":"deferred","reason":"unsupported network packet","code":"refused"}),
            ),
            (0xad, json!({"chat":[hex::encode(stale),"00"]})),
            (0xae, json!({"chat":["AE".repeat(32),"00"]})),
            (0xaf, json!({"chat":["af".repeat(32),""]})),
            (0xb0, json!({"chat":["b0".repeat(32),"AB"]})),
            (
                0xb1,
                json!({"chat":["b1".repeat(32),"00".repeat(30 * 1024 + 1)]}),
            ),
            (0xb2, json!({"chat":["b2".repeat(32),"00","extra"]})),
            (0xb3, json!({"chat":["b3".repeat(32),"00"],"safe":"00"})),
            (
                0xb4,
                json!({"chat":["b4".repeat(32),"00"],"requires":["unknown"]}),
            ),
            (
                0xb5,
                json!({"chat":["b5".repeat(32),"00"],"chat_archive":null}),
            ),
            (
                0xb6,
                json!({"chat":["b6".repeat(32),"00"],"chat_archive":"FF"}),
            ),
            (
                0xb7,
                json!({"chat":["b7".repeat(32),"00"],"chat_archive":""}),
            ),
            (
                0xb8,
                json!({"chat":["b8".repeat(32),"00"],"chat_archive":"00".repeat(769)}),
            ),
            (
                0xb9,
                json!({"chat":["b9".repeat(32),"00"],"chat_epoch_id":null}),
            ),
            (
                0xba,
                json!({"chat":["ba".repeat(32),"00"],"chat_epoch_id":"AB".repeat(32)}),
            ),
        ];
        transport::answer(
            &peer,
            |request: Value| {
                assert_eq!(request, chat_lookup(stale));
                chat.seek_chat(
                    malformed
                        .iter()
                        .map(|&(n, _)| [n; 32])
                        .chain([interrupted, last]),
                );
                std::future::ready(json!({"chat":[hex::encode(stale),"00"]}))
            },
            || panic!("expected ordinary lookup"),
        )
        .await
        .unwrap();
        tokio::select! {
            _ = client.next() => panic!("unsolicited or invalid reply reached the driver"),
            () = async {
                for (n, response) in malformed {
                    reply(&peer, chat_lookup([n; 32]), response).await;
                }
                reset(&peer, chat_lookup(interrupted)).await;
            } => {}
        }
        reply(
            &peer,
            chat_lookup(last),
            json!({"chat":[hex::encode(last),"ff"]}),
        )
        .await;
        let Action::ChatReceive(id, packet, answer) = client.next().await else {
            panic!("expected only the valid reply");
        };
        assert_eq!(id, last);
        assert_eq!(packet.packet, [255]);
        assert_eq!(packet.archive, None);
        assert_eq!(packet.epoch, None);
        answer.send(Ack::ACCEPTED).unwrap();
    })
    .await;
}

#[tokio::test]
async fn ordinary_lookups_require_a_full_session_in_both_directions() {
    for protocol in [transport::TEXT_ALPN, transport::ALPN] {
        with_protocol(protocol, async |ab, peer| {
            let safe = Feed::default();
            let chat = Feed::default();
            let id = [0xab; 32];
            chat.seek_chat([id].into_iter());
            let mut session = if protocol == transport::TEXT_ALPN {
                Session::connect(&safe, Some(&chat), ab)
            } else {
                Session::start(&safe, ab)
            };
            session.controls(&[]).await;
            let result: Value = transport::query(&peer, &chat_lookup(id)).await.unwrap();
            assert_eq!(result["code"], "unsupported");
            let id = [1; 32];
            safe.seek([id].into_iter());
            reply(&peer, json!({"fetch":hex::encode(id)}), json!(wire(id))).await;
            assert!(matches!(session.next().await, Action::Recovered(found, _) if found == id));
        })
        .await;
    }
}

#[tokio::test]
async fn ordinary_lookups_refuse_invalid_selectors_and_invalid_local_packets() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut holder = Session::connect(&safe, Some(&chat), ab);
        holder.controls(&[]).await;
        let id = [0xab; 32];
        let selector = format!("id:{}", hex::encode(id));
        for invalid in [
            json!({"chat_fetch":"id:ab"}),
            json!({"chat_fetch":format!("id:{}", "AB".repeat(32))}),
            json!({"chat_fetch":[selector]}),
            json!({"chat_fetch":selector,"fetch":hex::encode(id)}),
            json!({"chat_fetch":selector,"requires":["other"]}),
            json!({"chat_fetch":selector,"chat_hpke":null}),
            json!({"chat_fetch":selector,"chat_hpke":1}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:0", hex::encode(id))}),
            json!({"chat_fetch":format!("epoch:ab:{}:0", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{}:ab:0", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:1", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:+0", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:00", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:0:0", hex::encode(id)),"chat_hpke":true}),
            json!({"chat_fetch":format!("epoch:{0}:{0}:134246400", hex::encode(id)),"chat_hpke":true}),
        ] {
            let result: Value = transport::query(&peer, &invalid).await.unwrap();
            assert_eq!(result["code"], "refused");
        }
        let local = |packet, archive| {
            Some(ChatPacket {
                packet,
                archive,
                epoch: None,
            })
        };
        for (packet, code) in [
            (None, "not_held"),
            (local(vec![], None), "refused"),
            (local(vec![0; 30 * 1024 + 1], None), "refused"),
            (local(vec![0], Some(vec![])), "refused"),
            (local(vec![0], Some(vec![0; 769])), "refused"),
            (
                Some(ChatPacket {
                    packet: vec![0],
                    archive: None,
                    epoch: Some([].into()),
                }),
                "refused",
            ),
        ] {
            let request = hpke_lookup(id);
            let (result, ()) = tokio::join!(transport::query::<Value>(&peer, &request), async {
                let Action::ChatRead(found, true, answer) = holder.next().await else {
                    panic!("expected ordinary lookup");
                };
                assert_eq!(found, id);
                answer.send(packet).unwrap();
            });
            assert_eq!(result.unwrap()["code"], code);
        }
    })
    .await;
}

#[tokio::test]
async fn stalled_and_unsupported_ordinary_lookups_leave_safe_and_ordinary_inventory_live() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let mut chat = Feed::default();
        let mut client = Session::connect(&safe, Some(&chat), ab);
        client.controls(&[]).await;
        let id = [1; 32];
        chat.seek_chat([id, [2; 32]].into_iter());
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let request: Value =
            serde_json::from_slice(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap()).unwrap();
        assert_eq!(request, chat_lookup(id));
        let other = [3; 32];
        safe.seek([other].into_iter());
        reply(
            &peer,
            json!({"fetch":hex::encode(other)}),
            json!(wire(other)),
        )
        .await;
        assert!(matches!(client.next().await, Action::Recovered(found, _) if found == other));
        send.write_all(
            br#"{"result":"deferred","reason":"unknown selector","code":"unsupported"}"#,
        )
        .await
        .unwrap();
        send.finish().unwrap();
        chat.publish(id);
        let Action::ChatPage { answer, .. } = client.next().await else {
            panic!("expected ordinary inventory");
        };
        answer.send(vec![(1, id, true)]).unwrap();
        reply(
            &peer,
            json!({"chat_offer":[hex::encode(id)],"chat_archived":"0000000000000001"}),
            json!({"chat_want":[]}),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn optional_hop_fields_preserve_opaque_signed_requirements() {
    use lalia_core::signed::{self, SigningKey, Value as Field};

    let key = SigningKey::from_bytes(&[7; 32]);
    let signed = signed::sign(
        "future",
        &[
            Field::Array(vec![Field::Text("unknown".into())]),
            Field::Map(vec![("hint".into(), Field::Bytes(vec![0, 255]))]),
        ],
        &[&key],
    )
    .unwrap();
    let packet = json!({"future":{"offer":[]}, "safe":hex::encode(&signed), "requires":[]});
    with_peer(&Feed::default(), async |mut reader, peer| {
        reader.controls(&[]).await;
        let (ack, ()) = tokio::join!(transport::exchange(&peer, &packet), async {
            let Action::Receive(wire, answer) = reader.next().await else {
                panic!("expected the original post");
            };
            assert_eq!(wire.bytes().unwrap(), signed);
            answer.send(Ack::ACCEPTED).unwrap();
        });
        assert_eq!(ack.unwrap(), Ack::ACCEPTED);
    })
    .await;
    with_links(async |client, peer| {
        let id = [4; 32];
        let (result, ()) = tokio::join!(
            fetch(&client, &id),
            reply(&peer, json!({"fetch": hex::encode(id)}), packet)
        );
        let Fetch::Found(wire) = result.unwrap() else {
            panic!("expected the original post");
        };
        assert_eq!(wire.bytes().unwrap(), signed);
    })
    .await;
}

#[tokio::test]
async fn fetch_distinguishes_legacy_and_coded_failures_from_invalid_answers() {
    with_links(async |client, peer| {
        let lookup = async |response| {
            let id = [4; 32];
            let (result, ()) = tokio::join!(
                fetch(&client, &id),
                reply(&peer, json!({"fetch": hex::encode(id)}), response)
            );
            result
        };
        for response in [
            json!({"result":"deferred","reason":"unsupported network packet"}),
            json!({"result":"deferred","reason":"lookup unavailable","code":"unsupported"}),
        ] {
            assert!(matches!(
                lookup(response).await.unwrap(),
                Fetch::Unsupported
            ));
        }
        for response in [
            json!({"result":"deferred","reason":"not held"}),
            json!({"result":"deferred","reason":"absent","code":"not_held","hint":42}),
        ] {
            assert!(matches!(lookup(response).await.unwrap(), Fetch::NotHeld));
        }
        for response in [
            json!({"result":"rejected","reason":"not held"}),
            json!({"result":"deferred","reason":"busy"}),
            json!({"result":"deferred","reason":"unsupported network packet","code":"refused"}),
            json!({"result":"deferred","reason":"not held","code":"future"}),
        ] {
            let expected: Ack = serde_json::from_value(response.clone()).unwrap();
            assert!(
                matches!(lookup(response).await.unwrap(), Fetch::Refused(ack) if ack == expected)
            );
        }
        for response in [
            json!({"result":"accepted"}),
            json!({"want":[]}),
            json!({"safe":"00","result":"deferred","reason":"not held"}),
            json!({"safe":"00","requires":["stronger-signature"]}),
        ] {
            assert_eq!(
                lookup(response).await.unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    })
    .await;
}

#[tokio::test]
async fn coded_lookup_replies_remain_readable_as_deferred_receipts() {
    with_peer(&Feed::default(), async |mut reader, peer| {
        reader.controls(&[]).await;
        let id = [4; 32];
        let lookup = json!({"fetch":hex::encode(id), "trace":42});
        let (response, ()) = tokio::join!(transport::query::<Value>(&peer, &lookup), async {
            let Action::Read(request, answer) = reader.next().await else {
                panic!("expected lookup");
            };
            assert_eq!(request, id);
            answer.send(None).unwrap();
        });
        let missing = response.unwrap();
        assert_eq!(missing["code"], "not_held");
        assert_eq!(
            serde_json::from_value::<Ack>(missing).unwrap(),
            Ack::Deferred {
                reason: "not held".into()
            }
        );
        for (request, code) in [
            (json!({"future_lookup":hex::encode(id)}), "unsupported"),
            (json!({"fetch":"invalid"}), "refused"),
            (json!({"fetch":hex::encode(id),"offer":[]}), "refused"),
            (
                json!({"fetch":hex::encode(id),"requires":["private"]}),
                "refused",
            ),
        ] {
            let response: Value = transport::query(&peer, &request).await.unwrap();
            assert_eq!(response["code"], code);
            assert!(matches!(
                serde_json::from_value::<Ack>(response),
                Ok(Ack::Deferred { .. })
            ));
        }
    })
    .await;
}

#[tokio::test]
async fn legacy_peer_receives_ordered_proofs_across_pages_then_history() {
    let mut feed = Feed::default();
    let post = [7; 32];
    feed.publish(post);
    with_peer(&feed, async |mut writer, peer| {
        let ids: Vec<Id> = (1..=65).rev().map(|n| [n; 32]).collect();
        writer.controls(&ids[..64]).await;
        reply(
            &peer,
            json!({"controls": ids[..64].iter().map(hex::encode).collect::<Vec<_>>()}),
            json!({"result": "deferred", "reason": "unsupported network packet"}),
        )
        .await;
        for (index, expected) in ids.into_iter().enumerate() {
            if index == 64 {
                let Action::Controls { offset, answer, .. } = writer.next().await else {
                    panic!("expected another page of proofs");
                };
                assert_eq!(offset, index);
                answer.send(vec![expected]).unwrap();
            }
            let Action::Proof(id, answer) = writer.next().await else {
                panic!("expected proof before history");
            };
            assert_eq!(id, expected);
            answer.send(Some(hex::encode(id))).unwrap();
            reply(
                &peer,
                json!({"control": hex::encode(id)}),
                json!(Ack::ACCEPTED),
            )
            .await;
        }
        let Action::Page {
            after,
            through,
            answer,
        } = writer.next().await
        else {
            panic!("expected history after proofs");
        };
        answer.send(feed.page(after, through)).unwrap();
        reply(
            &peer,
            json!({"offer": [hex::encode(post)]}),
            json!({"want": [hex::encode(post)]}),
        )
        .await;
        let Action::Read(id, answer) = writer.next().await else {
            panic!("expected the requested post");
        };
        assert_eq!(id, post);
        answer.send(Some(wire(id))).unwrap();
        reply(&peer, json!(wire(post)), json!(Ack::ACCEPTED)).await;
        assert!(matches!(writer.next().await, Action::Result(id, _, Ack::ACCEPTED) if id == post));
    })
    .await;
}

#[tokio::test]
async fn only_unsupported_control_inventories_trigger_direct_proofs() {
    let feed = Feed::default();
    with_peer(&feed, async |mut writer, peer| {
        let id = [1; 32];
        let inventory = json!({"controls":[hex::encode(id)]});
        for response in [
            json!({"result":"deferred","reason":"busy"}),
            json!({"result":"deferred","reason":"unsupported network packet","code":"refused"}),
            json!({"result":"deferred","reason":"unsupported network packet","code":"not_held"}),
            json!({"result":"rejected","reason":"unsupported network packet","code":"unsupported"}),
            json!({"result":"deferred","reason":"unsupported network packet","requires":["veto"]}),
            json!({"result":"deferred","reason":"unsupported network packet","want":[]}),
        ] {
            writer.controls(&[id]).await;
            reply(&peer, inventory.clone(), response).await;
            // A refusal must return to inventory on refresh. Sending a
            // direct proof would ask for Action::Proof instead.
            feed.refresh();
        }
        writer.controls(&[id]).await;
        reply(
            &peer,
            inventory,
            json!({"result":"deferred","reason":"unavailable","code":"unsupported"}),
        )
        .await;
        let Action::Proof(request, answer) = writer.next().await else {
            panic!("expected legacy proof transfer");
        };
        assert_eq!(request, id);
        answer.send(Some("ab".into())).unwrap();
        reply(&peer, json!({"control":"ab"}), json!(Ack::ACCEPTED)).await;
    })
    .await;
}

#[tokio::test]
async fn writer_waits_after_stream_reset_then_wakes_on_publish() {
    with_links(async |link, peer| {
        let mut feed = Feed::default();
        let first = [1; 32];
        let second = [2; 32];
        feed.publish(first);
        let mut writer = Session::start(&feed, link);
        writer.controls(&[]).await;
        let Action::Page { answer, .. } = writer.next().await else {
            panic!("expected first inventory");
        };
        answer.send(feed.page(0, 1)).unwrap();
        reset(&peer, json!({"offer":[hex::encode(first)]})).await;

        // The reader remains live. A spontaneous restart of the writer
        // would enqueue a controls request before the next publish.
        let (result, ()) = tokio::join!(fetch(&peer, &first), async {
            let Action::Read(id, answer) = writer.next().await else {
                panic!("unexpected writer retry");
            };
            assert_eq!(id, first);
            answer.send(None).unwrap();
        });
        assert!(matches!(result.unwrap(), Fetch::NotHeld));
        assert!(writer.events.is_empty());

        feed.publish(second);
        writer.controls(&[]).await;
        let Action::Page {
            after,
            through,
            answer,
        } = writer.next().await
        else {
            panic!("expected recovery on the original link");
        };
        assert_eq!((after, through), (0, 2));
        answer.send(feed.page(after, through)).unwrap();
        reply(
            &peer,
            json!({"offer":[hex::encode(second),hex::encode(first)]}),
            json!({"want":[hex::encode(second)],"future":true}),
        )
        .await;
        let Action::Read(id, answer) = writer.next().await else {
            panic!("expected the newly published post");
        };
        assert_eq!(id, second);
        answer.send(Some(wire(id))).unwrap();
        reply(
            &peer,
            json!(wire(id)),
            json!({"result":"accepted","extra":1}),
        )
        .await;
        assert!(
            matches!(writer.next().await, Action::Result(id, _, Ack::ACCEPTED) if id == second)
        );
    })
    .await;
}

#[tokio::test]
async fn reset_discards_an_unfinished_proof_without_replacing_the_link() {
    with_peer(&Feed::default(), async |mut reader, peer| {
        reader.controls(&[]).await;
        let part = json!({"control_part": "ab".repeat(30 * 1024)});
        assert_eq!(
            transport::exchange(&peer, &part).await.unwrap(),
            Ack::ACCEPTED
        );
        let (mut send, _recv) = peer.open_bi().await.unwrap();
        send.write_all(br#"{"control":"cd"#).await.unwrap();
        send.reset(1u32.into()).unwrap();

        let fresh = json!({"control": "ef"});
        let (ack, ()) = tokio::join!(transport::exchange(&peer, &fresh), async {
            let Action::Control(proof, answer) = reader.next().await else {
                panic!("expected a fresh proof");
            };
            assert_eq!(proof, "ef");
            answer.send(Ack::ACCEPTED).unwrap();
        });
        assert_eq!(ack.unwrap(), Ack::ACCEPTED);
    })
    .await;
}

#[tokio::test]
async fn passive_removal_gets_its_receipt_after_normal_sync_is_gone() {
    use lalia_core::{
        roster::{Account, Device, Directory},
        signed::SigningKey,
    };

    let (admin, member) = (loopback().await, loopback().await);
    let key = |n| SigningKey::from_bytes(&[n; 32]);
    let account = |n, peer: &Endpoint| {
        Account::certify(
            [1; 32],
            &key(n),
            &[Device {
                incarnation: [n; 32],
                endpoint: &SigningKey::from_bytes(&peer.secret_key().to_bytes()),
                signing_key: &key(n + 10),
            }],
        )
        .unwrap()
    };
    let (pin, directory) =
        Directory::genesis([1; 32], [2; 32], &key(3), account(3, &admin)).unwrap();
    let before = directory
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(13), account(4, &member))
        .unwrap();
    let grant = before.active(member.id().as_bytes()).unwrap();
    let after = before.remove(&key(3), grant.account, &[]).unwrap();

    let mut passive = Routes::start(admin.clone(), vec![], pin.genesis, 1).unwrap();
    passive.set_removed(vec![member.addr()]).unwrap();
    let mut live = Routes::start(member.clone(), vec![admin.addr()], pin.genesis, 1).unwrap();
    let (notice, link) = tokio::join!(passive.next(), online(&mut live));
    let Some(Route::Removed { route, .. }) = notice else {
        panic!("expected a proof-only route");
    };
    let feed = Feed::default();
    let mut reader = Session::start(&feed, link.clone());
    reader.controls(&[]).await;
    let receive = async {
        let Action::OfferControls(ids, answer) = reader.next().await else {
            panic!("expected proof inventory");
        };
        let missing = ids.into_iter().filter(|id| !before.has_control(id));
        answer.send(missing.collect()).unwrap();
        let Action::Control(proof, answer) = reader.next().await else {
            panic!("expected removal proof");
        };
        let verified = before.append(&hex::decode(proof).unwrap()).unwrap();
        assert!(verified.active(member.id().as_bytes()).is_none());

        let retired = live.retire(admin.id()).unwrap();
        reader.task.abort();
        assert!(reader.task.await.unwrap_err().is_cancelled());
        assert!(reader.events.recv().await.is_none());
        // The sender closes immediately upon reading the receipt, possibly
        // before QUIC reports its acknowledgement to the receiver.
        let _ = answer.accept_removal(retired).await;
        link.closed().await;
    };
    let (delivered, ()) = tokio::join!(notify_removal(route, &after), receive);
    delivered.unwrap();
}

#[tokio::test]
async fn a_peer_that_leaves_before_the_final_receipt_ends_the_handoff() {
    let (a, b) = (loopback().await, loopback().await);
    let mut left = routes(&a, &[&b]);
    let mut right = routes(&b, &[&a]);
    let (peer, link) = tokio::join!(online(&mut left), online(&mut right));
    let feed = Feed::default();
    let mut reader = Session::start(&feed, link);
    reader.controls(&[]).await;
    let (mut send, _recv) = peer.open_bi().await.unwrap();
    send.write_all(br#"{"control":"ab"}"#).await.unwrap();
    send.finish().unwrap();
    let Action::Control(_, answer) = reader.next().await else {
        panic!("expected a proof");
    };
    let retired = right.retire(a.id()).unwrap();
    peer.close(0u32.into(), b"leaving before receipt");
    reader.task.await.unwrap();
    assert!(answer.accept_removal(retired).await.is_err());
}

#[tokio::test]
async fn dropping_a_control_decision_defers_and_keeps_reading() {
    with_peer(&Feed::default(), async |mut reader, peer| {
        reader.controls(&[]).await;
        let request = json!({"control": "ab"});
        for retry in [false, true] {
            let (ack, ()) = tokio::join!(transport::exchange(&peer, &request), async {
                let Action::Control(_, answer) = reader.next().await else {
                    panic!("expected a proof");
                };
                if retry {
                    answer.send(Ack::ACCEPTED).unwrap();
                }
            });
            if retry {
                assert_eq!(ack.unwrap(), Ack::ACCEPTED);
            } else {
                assert!(matches!(ack.unwrap(), Ack::Deferred { .. }));
            }
        }
    })
    .await;
}

struct History {
    feed: Feed,
    ids: RangeInclusive<u8>,
}

#[tokio::test]
async fn a_refused_large_control_does_not_block_a_known_author_or_an_isolated_fetch() {
    let (a, b) = (loopback().await, loopback().await);
    let mut left = routes(&a, &[&b]);
    let mut right = routes(&b, &[&a]);
    let (ab, ba) = tokio::join!(online(&mut left), online(&mut right));
    let mut feed = Feed::default();
    feed.publish([7; 32]);
    let mut sender = Session::start(&feed, ab);
    let empty = Feed::default();
    let mut reader = Session::start(&empty, ba.clone());
    let proof = "ab".repeat(80_000);
    reader.controls(&[]).await;
    sender.offer_proof(&mut reader, &proof).await;
    let Action::Control(received, answer) = reader.next().await else {
        panic!("expected a single reassembled proof");
    };
    assert_eq!(received, proof);
    answer
        .send(Ack::Deferred {
            reason: "future authority".into(),
        })
        .unwrap();
    let Action::Page {
        after,
        through,
        answer,
    } = sender.next().await
    else {
        panic!("expected sender to read the inventory");
    };
    answer.send(feed.page(after, through)).unwrap();
    let Action::Offer(ids, answer) = reader.next().await else {
        panic!("expected inventory for other authors");
    };
    assert_eq!(ids, [[7; 32]]);
    answer.send(vec![]).unwrap();
    let lookup = fetch(&ba, &[3; 32]);
    let serve = async {
        let Action::Read(id, answer) = sender.next().await else {
            panic!("expected an isolated read");
        };
        assert_eq!(id, [3; 32]);
        answer.send(Some(wire(id))).unwrap();
    };
    let (fetched, ()) = tokio::join!(lookup, serve);
    let Fetch::Found(post) = fetched.unwrap() else {
        panic!("expected a post");
    };
    assert_eq!(post.bytes().unwrap(), [3; 32]);
}

impl History {
    fn new(ids: RangeInclusive<u8>) -> Self {
        let mut feed = Feed::default();
        for n in ids.clone() {
            feed.publish([n; 32]);
        }
        Self { feed, ids }
    }

    // Read and write events may interleave arbitrarily. Check each direction
    // independently, including that neither side reads the shared history.
    async fn recover(&self, link: Connection, peer: &Self) {
        let mut session = Session::start(&self.feed, link);
        let mut proofs = ["genesis", "admission"].into_iter();
        let mut offers = peer.ids.clone().rev().map(|n| [n; 32]).peekable();
        let mut incoming = offers
            .clone()
            .filter(|id| !self.ids.contains(&id[0]))
            .peekable();
        let mut reads = self.ids.clone().rev().filter(|n| !peer.ids.contains(n));
        let mut receipts = reads.clone().peekable();
        while offers.peek().is_some() || incoming.peek().is_some() || receipts.peek().is_some() {
            match session.next().await {
                Action::Controls {
                    offset,
                    limit,
                    answer,
                } => {
                    assert_eq!((offset, limit), (0, 64));
                    answer.send(vec![[1; 32], [2; 32]]).unwrap();
                }
                Action::OfferControls(mut ids, answer) => {
                    ids.reverse();
                    answer.send(ids).unwrap();
                }
                Action::Proof(id, answer) => {
                    let proof = if id == [1; 32] {
                        "genesis"
                    } else {
                        "admission"
                    };
                    answer.send(Some(proof.into())).unwrap();
                }
                Action::Control(proof, answer) => {
                    assert_eq!(Some(proof.as_str()), proofs.next());
                    answer.send(Ack::ACCEPTED).unwrap();
                }
                Action::Page {
                    after,
                    through,
                    answer,
                } => {
                    answer.send(self.feed.page(after, through)).unwrap();
                }
                Action::Offer(ids, answer) => {
                    assert_eq!(proofs.len(), 0, "inventory before control proofs");
                    assert!((1..=64).contains(&ids.len()));
                    let mut want = Vec::new();
                    for id in ids {
                        assert_eq!(Some(id), offers.next());
                        if !self.ids.contains(&id[0]) {
                            want.push(id);
                        }
                    }
                    answer.send(want).unwrap();
                }
                Action::Read(id, answer) => {
                    assert_eq!(id, [reads.next().unwrap(); 32]);
                    answer.send(Some(wire(id))).unwrap();
                }
                Action::Receive(post, answer) => {
                    let expected = incoming.next().unwrap();
                    assert_eq!(json!(post), json!(wire(expected)));
                    answer.send(Ack::ACCEPTED).unwrap();
                }
                Action::Recovered(..) => panic!("no isolated lookup requested"),
                Action::Direct(..)
                | Action::Copies(..)
                | Action::Courier(..)
                | Action::Name(..)
                | Action::ChatPage { .. }
                | Action::ChatRead(..)
                | Action::ChatFile(..)
                | Action::ChatBlock(..)
                | Action::FolderPage(..)
                | Action::ChatLive(..)
                | Action::ChatOffer(..)
                | Action::ChatReceive(..)
                | Action::ChatResult(..) => panic!("Safe-only link"),
                Action::Result(id, packet, ack) => {
                    assert_eq!(id, [receipts.next().unwrap(); 32]);
                    assert_eq!(packet, wire(id));
                    assert_eq!(ack, Ack::ACCEPTED);
                }
            }
        }
        assert_eq!(reads.next(), None);
    }
}

#[tokio::test]
async fn simultaneous_writers_page_past_a_stalled_link_and_recover_on_replacement() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let mut peers = [loopback().await, loopback().await, loopback().await];
        peers.sort_by_key(Endpoint::id);
        let [a, b, c] = peers;
        // The highest ID always listens for chat. Keep its ready protocol.
        let mut protocols = network_routes::alpns();
        protocols.retain(|alpn| alpn != transport::ALPN);
        c.set_alpns(protocols);
        let mut left = routes(&a, &[&b, &c]);
        let mut middle = routes(&b, &[&a, &c]);
        let mut right = routes(&c, &[&a, &b]);
        let [ab, ac] = neighbors(&mut left, [&b, &c]).await;
        let [ba, bc] = neighbors(&mut middle, [&a, &c]).await;
        let [ca, cb] = neighbors(&mut right, [&a, &b]).await;
        assert_eq!(ab.alpn(), transport::ALPN);
        assert_eq!(ac.alpn(), transport::TEXT_ALPN);
        assert_eq!(bc.alpn(), transport::TEXT_ALPN);

        let a = History::new(1..=130);
        let b = History::new(100..=180);
        let c = History::new(160..=255);
        let mut slow = Session::start(&c.feed, ca.clone());
        let mut waiting = Session::start(&a.feed, ac.clone());
        let Action::Controls {
            answer: outbound, ..
        } = slow.next().await
        else {
            panic!("expected the slow writer to ask for proofs");
        };
        waiting.offer_proof(&mut slow, "admission").await;
        let Action::Control(_, stale) = slow.next().await else {
            panic!("expected control on the slow link");
        };

        tokio::join!(
            a.recover(ab, &b),
            b.recover(ba, &a),
            b.recover(bc, &c),
            c.recover(cb, &b),
        );
        assert!(!stale.is_closed());
        ac.close(0u32.into(), b"replace stalled session");
        slow.task.await.unwrap();
        waiting.task.await.unwrap();
        let new_ac = replacement(&mut left, ac.remote_id()).await;
        let new_ca = replacement(&mut right, ca.remote_id()).await;
        assert_ne!(slow.source.connection, new_ca.stable_id());
        assert_ne!(waiting.source.connection, new_ac.stable_id());
        assert!(outbound.send(vec![]).is_err());
        assert!(stale.send(Ack::ACCEPTED).is_err());
        tokio::join!(a.recover(new_ac, &c), c.recover(new_ca, &a));
    })
    .await
    .expect("three-way recovery stalled");
}

async fn transfer(
    feed: &Feed,
    writer: &mut Session,
    reader: &mut Session,
    offered: &[Id],
    missing: Id,
    ack: Ack,
) {
    inventory(feed, writer, reader, offered, vec![missing]).await;
    deliver(writer, reader, missing, ack).await;
}

async fn inventory(
    feed: &Feed,
    writer: &mut Session,
    reader: &mut Session,
    offered: &[Id],
    want: Vec<Id>,
) {
    let Action::Page {
        after,
        through,
        answer,
    } = writer.next().await
    else {
        panic!("expected an inventory page");
    };
    answer.send(feed.page(after, through)).unwrap();
    let Action::Offer(ids, answer) = reader.next().await else {
        panic!("expected an offer");
    };
    assert_eq!(ids, offered);
    answer.send(want).unwrap();
}

async fn deliver(writer: &mut Session, reader: &mut Session, missing: Id, ack: Ack) {
    let Action::Read(id, answer) = writer.next().await else {
        panic!("expected a read");
    };
    assert_eq!(id, missing);
    answer.send(Some(wire(id))).unwrap();
    let Action::Receive(post, answer) = reader.next().await else {
        panic!("expected a post");
    };
    assert_eq!(json!(post), json!(wire(missing)));
    answer.send(ack.clone()).unwrap();
    let Action::Result(id, _, result) = writer.next().await else {
        panic!("expected a receipt");
    };
    assert_eq!((id, result), (missing, ack));
}

fn busy() -> Ack {
    Ack::Deferred {
        reason: "busy".into(),
    }
}

#[tokio::test]
async fn receiver_changes_recover_more_than_a_staging_share_across_pages() {
    with_links(async |ab, ba| {
        let mut feed = History::new(1..=132).feed;
        let local = Feed::default();
        let mut writer = Session::start(&feed, ab);
        let mut reader = Session::start(&local, ba);
        reader.controls(&[]).await;
        writer.controls(&[]).await;

        for round in 0..=1 {
            let newest = if round == 0 {
                132
            } else {
                // Only the receiver learned the grant. It promoted its
                // 16 staged posts and needs the rest from this courier.
                local.refresh();
                reader.controls(&[]).await;
                130
            };
            let ids: Vec<_> = (1..=newest).rev().map(|n| [n; 32]).collect();
            for page in ids.chunks(64) {
                let want: Vec<_> = page
                    .iter()
                    .copied()
                    .filter(|id| round == 0 || id[0] <= 114)
                    .collect();
                inventory(&feed, &mut writer, &mut reader, page, want.clone()).await;
                for id in want {
                    let ack = match (round, id[0]) {
                        (0, 132) => Ack::ACCEPTED,
                        (0, 131) => Ack::Rejected {
                            reason: "bad".into(),
                        },
                        (0, _) | (1, 1) => busy(),
                        _ => Ack::ACCEPTED,
                    };
                    deliver(&mut writer, &mut reader, id, ack).await;
                }
            }
        }

        // One post remains over budget. No immediate retry and no
        // rewind on a new publication; expiry frees capacity later.
        let fresh = [133; 32];
        feed.publish(fresh);
        transfer(
            &feed,
            &mut writer,
            &mut reader,
            &[fresh],
            fresh,
            Ack::ACCEPTED,
        )
        .await;
        local.refresh();
        reader.controls(&[]).await;
        let last = [1; 32];
        transfer(
            &feed,
            &mut writer,
            &mut reader,
            &[last],
            last,
            Ack::ACCEPTED,
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn simultaneous_reoffers_do_not_wait_on_each_others_reader() {
    async fn sync(session: &mut Session, ours: Id, theirs: Id) {
        for _ in 0..5 {
            match session.next().await {
                Action::Page { answer, .. } => answer.send(vec![(1, ours)]).unwrap(),
                Action::Offer(ids, answer) => {
                    assert_eq!(ids, [theirs]);
                    answer.send(ids).unwrap();
                }
                Action::Read(id, answer) => {
                    assert_eq!(id, ours);
                    answer.send(Some(wire(id))).unwrap();
                }
                Action::Receive(post, answer) => {
                    assert_eq!(post, wire(theirs));
                    answer.send(busy()).unwrap();
                }
                Action::Result(id, _, ack) => assert_eq!((id, ack), (ours, busy())),
                _ => panic!("unexpected activity while exchanging deferred posts"),
            }
        }
    }

    with_links(async |ab, ba| {
        let a = History::new(1..=1);
        let b = History::new(2..=2);
        let mut left = Session::start(&a.feed, ab.clone());
        let mut right = Session::start(&b.feed, ba.clone());
        left.controls(&[]).await;
        right.controls(&[]).await;
        let mut exchange = async || {
            tokio::join!(
                sync(&mut left, [1; 32], [2; 32]),
                sync(&mut right, [2; 32], [1; 32])
            )
        };
        exchange().await;
        let request = json!({"fetch":"deferred"});
        let (a, b, _) = tokio::join!(
            transport::exchange(&ab, &request),
            transport::exchange(&ba, &request),
            exchange(),
        );
        // The two pass receipts do not change either delivery decision.
        assert_eq!(a.unwrap(), Ack::ACCEPTED);
        assert_eq!(b.unwrap(), Ack::ACCEPTED);
        assert!(left.events.is_empty() && right.events.is_empty());
    })
    .await;
}

async fn reset(peer: &Connection, expected: Value) {
    let (mut send, mut recv) = peer.accept_bi().await.unwrap();
    let request: Value =
        serde_json::from_slice(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap()).unwrap();
    assert_eq!(request, expected);
    send.reset(1u32.into()).unwrap();
}

#[tokio::test]
async fn dropped_nudges_and_old_readers_leave_lookups_and_sync_independent() {
    for refusal in [
        json!({"result":"deferred","reason":"unsupported network packet"}),
        json!({"result":"deferred","reason":"unknown selector","code":"unsupported"}),
        json!({"result":"rejected","reason":"invalid network packet"}),
    ] {
        let feed = Feed::default();
        with_peer(&feed, async |mut client, peer| {
            client.controls(&[]).await;
            let post = wire([1; 32]);
            let (result, ()) = tokio::join!(transport::exchange(&peer, &post), async {
                let Action::Receive(_, answer) = client.next().await else {
                    panic!("expected a post");
                };
                // Change the revision before the link sees the decision.
                answer.send(busy()).unwrap();
                feed.refresh();
            });
            assert_eq!(result.unwrap(), busy());
            client.controls(&[]).await;
            let nudge = json!({"fetch":"deferred"});
            reset(&peer, nudge.clone()).await;
            for transient in [
                json!({"result":"deferred","reason":"invalid network packet","code":"refused"}),
                json!({"result":"deferred","reason":"reoffer pending","code":"refused"}),
                json!({"result":"deferred","reason":"unsupported network packet","code":"refused"}),
                json!({"result":"deferred","reason":"busy"}),
            ] {
                feed.refresh();
                client.controls(&[]).await;
                reply(&peer, nudge.clone(), transient).await;
            }
            feed.refresh();
            client.controls(&[]).await;
            reply(&peer, nudge, refusal).await;
            feed.refresh();
            client.controls(&[]).await;
            let gap = [3; 32];
            feed.seek([gap].into_iter());
            reply(&peer, json!({"fetch":hex::encode(gap)}), json!(wire(gap))).await;
            assert!(matches!(client.next().await, Action::Recovered(id, _) if id == gap));
        })
        .await;
    }
}

#[tokio::test]
async fn a_rejected_post_never_arms_a_receiver_nudge() {
    let feed = Feed::default();
    with_peer(&feed, async |mut client, peer| {
        client.controls(&[]).await;
        let post = wire([1; 32]);
        let rejected = Ack::Rejected {
            reason: "permanent".into(),
        };
        let (result, ()) = tokio::join!(transport::exchange(&peer, &post), async {
            let Action::Receive(_, answer) = client.next().await else {
                panic!("expected a post");
            };
            answer.send(rejected.clone()).unwrap();
        });
        assert_eq!(result.unwrap(), rejected);
        // Ordered requests on this link form a barrier after each refresh.
        for id in [[2; 32], [3; 32]] {
            feed.refresh();
            client.controls(&[id]).await;
            reply(
                &peer,
                json!({"controls":[hex::encode(id)]}),
                json!({"want":[]}),
            )
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn sparse_replays_skip_rejections_and_prune_unrequested_positions() {
    with_links(async |ab, ba| {
        let feed = History::new(1..=130).feed;
        let local = Feed::default();
        let mut writer = Session::start(&feed, ab);
        let mut reader = Session::start(&local, ba.clone());
        reader.controls(&[]).await;
        writer.controls(&[]).await;
        let ids: Vec<_> = (1..=130).rev().map(|n| [n; 32]).collect();
        let rejected = Ack::Rejected {
            reason: "permanent".into(),
        };
        for page in ids.chunks(64) {
            inventory(&feed, &mut writer, &mut reader, page, page.to_vec()).await;
            for &id in page {
                let ack = if id[0] % 2 == 0 {
                    busy()
                } else {
                    rejected.clone()
                };
                deliver(&mut writer, &mut reader, id, ack).await;
            }
        }
        // More than a page of isolated deferrals must not collapse into
        // an inventory of the rejected positions between them.
        local.refresh();
        reader.controls(&[]).await;
        for page in ids.chunks(64) {
            let offered: Vec<_> = page.iter().copied().step_by(2).collect();
            let first = offered[0];
            inventory(&feed, &mut writer, &mut reader, &offered, vec![first]).await;
            let ack = if first[0] == 66 {
                busy()
            } else {
                rejected.clone()
            };
            deliver(&mut writer, &mut reader, first, ack).await;
        }
        local.refresh();
        reader.controls(&[]).await;
        let last = [66; 32];
        transfer(&feed, &mut writer, &mut reader, &[last], last, rejected).await;
        // Even an explicit request cannot revive the last rejection.
        let request = json!({"fetch":"deferred"});
        assert_eq!(
            transport::exchange(&ba, &request).await.unwrap(),
            Ack::ACCEPTED
        );
        assert!(writer.events.is_empty());
        // Even an ordinary sender refresh skips permanently rejected
        // posts. Unrequested posts are eligible for normal inventory.
        feed.refresh();
        writer.controls(&[]).await;
        for page in ids.chunks(64).take(2) {
            let offered: Vec<_> = page.iter().copied().step_by(2).skip(1).collect();
            inventory(&feed, &mut writer, &mut reader, &offered, vec![]).await;
        }
        let Action::Page {
            after,
            through,
            answer,
        } = writer.next().await
        else {
            panic!("expected the last page");
        };
        answer.send(feed.page(after, through)).unwrap();
        // Both posts on this page were rejected. The writer can finish
        // without asking for an inventory decision on either of them.
        assert_eq!(
            transport::exchange(&ba, &request).await.unwrap(),
            Ack::ACCEPTED
        );
        assert!(reader.events.is_empty());
    })
    .await;
}

#[tokio::test]
async fn lost_post_receipt_and_reset_reoffer_preserve_the_deferred_cursor() {
    let feed = History::new(1..=1).feed;
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        let id = [1; 32];
        let offer = json!({"offer":[hex::encode(id)]});
        let request = json!({"fetch":"deferred"});
        let page = async |writer: &mut Session| {
            let Action::Page {
                after,
                through,
                answer,
            } = writer.next().await
            else {
                panic!("expected an inventory without another controls pass");
            };
            answer.send(feed.page(after, through)).unwrap();
        };
        page(&mut writer).await;
        reply(&peer, offer.clone(), json!({"want":[hex::encode(id)]})).await;
        let Action::Read(_, answer) = writer.next().await else {
            panic!("expected a read");
        };
        answer.send(Some(wire(id))).unwrap();
        reset(&peer, json!(wire(id))).await;
        let (failed, ()) = tokio::join!(transport::exchange(&peer, &request), async {
            page(&mut writer).await;
            // Do not run another pass for a duplicate arriving while the
            // original replay is stalled. The reader remains independent.
            let duplicate: Value = transport::query(&peer, &request).await.unwrap();
            assert_eq!(duplicate["result"], "deferred");
            assert_eq!(duplicate["code"], "refused");
            reset(&peer, offer.clone()).await;
        });
        assert!(failed.is_err());
        let (retried, ()) = tokio::join!(transport::exchange(&peer, &request), async {
            page(&mut writer).await;
            reply(&peer, offer, json!({"want":[]})).await;
        });
        assert_eq!(retried.unwrap(), Ack::ACCEPTED);
        // The reader no longer wants it. Another nudge must not re-offer
        // it or manufacture a delivery receipt.
        assert_eq!(
            transport::exchange(&peer, &request).await.unwrap(),
            Ack::ACCEPTED
        );
        assert!(writer.events.is_empty());
    })
    .await;
}

#[tokio::test]
async fn deferred_posts_wait_for_refresh_while_new_posts_flow() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let a = loopback().await;
        let b = loopback().await;
        let mut left = routes(&a, &[&b]);
        let mut right = routes(&b, &[&a]);
        let mut feed = Feed::default();
        let empty = Feed::default();
        let first = [1; 32];
        let second = [2; 32];
        feed.publish(first);
        let mut writer = Session::start(&feed, online(&mut left).await);
        let mut reader = Session::start(&empty, online(&mut right).await);
        reader.controls(&[]).await;
        writer.controls(&[]).await;
        transfer(&feed, &mut writer, &mut reader, &[first], first, busy()).await;

        feed.publish(second);
        transfer(
            &feed,
            &mut writer,
            &mut reader,
            &[second],
            second,
            Ack::ACCEPTED,
        )
        .await;

        feed.refresh();
        writer.offer_proof(&mut reader, "updated").await;
        let Action::Control(proof, answer) = reader.next().await else {
            panic!("expected updated controls before replay");
        };
        assert_eq!(proof, "updated");
        answer.send(Ack::ACCEPTED).unwrap();
        transfer(
            &feed,
            &mut writer,
            &mut reader,
            &[second, first],
            first,
            Ack::ACCEPTED,
        )
        .await;
    })
    .await
    .expect("deferred recovery stalled");
}

#[tokio::test]
async fn courier_capability_requires_an_opted_in_full_link_and_valid_framing() {
    use lalia::network_sync::courier::{Courier, Response};
    for (protocol, enabled) in [
        (transport::TEXT_ALPN, true),
        (transport::ALPN, false),
        (transport::ALPN, true),
    ] {
        with_protocol(protocol, async |ab, ba| {
            let mut feed = Feed::default();
            if enabled {
                feed.enable_couriers(true);
            }
            let mut reader = Session::start(&feed, ab);
            let Action::Controls { answer, .. } = reader.next().await else {
                panic!()
            };
            let packet = json!({"courier_deposit":"0001aabb"});
            let early: Value = transport::query(&ba, &packet).await.unwrap();
            if enabled && protocol == transport::ALPN {
                assert_eq!(early, json!({"courier":"later"}));
            } else {
                assert_eq!(early["code"], "unsupported");
            }
            let ready: Value = transport::query(&ba, &json!({"courier_sync":false}))
                .await
                .unwrap();
            if enabled && protocol == transport::ALPN {
                assert_eq!(ready, json!({"courier_ready":true}));
                let pending: Value = transport::query(&ba, &packet).await.unwrap();
                assert_eq!(pending, json!({"courier":"later"}));
                answer.send(vec![]).unwrap();
                reply(
                    &ba,
                    json!({"courier_sync":true}),
                    json!({"courier_ready":false}),
                )
                .await;
                let Action::Courier(Courier::Next { answer, .. }) = reader.next().await else {
                    panic!()
                };
                assert!(answer.send(None).is_ok());
                for bad in ["0000aabb", "0002aabb", "0003aabb", "0001AABB", "01"] {
                    let rejected: Value = transport::query(&ba, &json!({"courier_offer":bad}))
                        .await
                        .unwrap();
                    assert_eq!(rejected, json!({"courier":"refused"}));
                }
                let (stored, ()) = tokio::join!(transport::query::<Value>(&ba, &packet), async {
                    let Action::Courier(Courier::Receive {
                        deposit,
                        parcel,
                        answer,
                        ..
                    }) = reader.next().await
                    else {
                        panic!()
                    };
                    assert!(deposit);
                    assert_eq!(parcel.ticket, [0xaa]);
                    assert_eq!(parcel.body, [0xbb]);
                    answer.send(Response::Stored).unwrap();
                });
                assert_eq!(stored.unwrap(), json!({"courier":"stored"}));
            } else {
                assert_eq!(ready["code"], "unsupported");
                drop(answer);
            }
        })
        .await;
    }
}

#[tokio::test]
async fn copy_inventory_needs_verified_progress_and_local_sends_skip_discovery() {
    use lalia::network_sync::copies::{Offer, Placement, Step};
    let mut feed = Feed::default();
    feed.enable_copies();
    with_links(async |ab, peer| {
        let chat = Feed::default();
        let mut writer = Session::connect(&feed, Some(&chat), ab);
        writer.controls(&[]).await;
        let ids: Vec<Id> = (0..64).map(|n| [n; 32]).collect();
        let start = async |writer: &mut Session| {
            let Action::Copies(Step::Start(None, answer)) = writer.next().await else {
                panic!("an incomplete inventory must not start deposits")
            };
            answer.send(vec![]).unwrap();
        };
        let heads = |epoch| json!({"copy_sync":{"heads":[null,epoch]}});
        let inventory = |page: &[Id]| {
            json!({"copy_reply":{"heads":[8192,
                page.iter().map(hex::encode).collect::<Vec<_>>()
            ]}})
        };
        let mut oversized = ids.clone();
        oversized.push([64; 32]);
        for (epoch, bad) in [oversized, vec![ids[0]; 2], vec![ids[1], ids[0]]]
            .iter()
            .enumerate()
        {
            start(&mut writer).await;
            feed.copy_capacity_changed();
            reply(&peer, heads(epoch), inventory(bad)).await;
        }
        start(&mut writer).await;
        reply(&peer, heads(3), inventory(&ids)).await;
        let Action::Copies(Step::Select(list, answer)) = writer.next().await else {
            panic!()
        };
        assert_eq!(list, ids);
        answer.send(list).unwrap();
        // No pin can be verified. A second invented page must never be requested.
        feed.copy_capacity_changed();
        for id in &ids {
            reply(
                &peer,
                json!({"copy_sync":{"fetch":hex::encode(id)}}),
                json!({"copy_reply":{"page":[]}}),
            )
            .await;
        }
        start(&mut writer).await;
        reply(&peer, heads(4), inventory(&ids)).await;
        let Action::Copies(Step::Select(_, answer)) = writer.next().await else {
            panic!()
        };
        answer.send(vec![]).unwrap();
        reply(
            &peer,
            json!({"copy_sync":{"heads":[ids.last(),4]}}),
            inventory(&[]),
        )
        .await;
        let Action::Copies(Step::Next(0, 8192, answer)) = writer.next().await else {
            panic!()
        };
        assert!(answer.send(None).is_ok());
        for expected in [
            Placement::Interrupted,
            Placement::Refused,
            Placement::Stored,
        ] {
            feed.wake_copies();
            let Action::Copies(Step::Next(0, 8192, answer)) = writer.next().await else {
                panic!("a new DM should wake placement alone")
            };
            let address = [7; 32];
            assert!(
                answer
                    .send(Some(Offer {
                        next: 1,
                        address,
                        wire: vec![8]
                    }))
                    .is_ok()
            );
            let request = json!({"copy_sync":{"deposit":"08"}});
            match expected {
                Placement::Interrupted => reset(&peer, request).await,
                Placement::Refused => reply(&peer, request, json!({"copy_reply":"refused"})).await,
                Placement::Stored => {
                    reply(
                        &peer,
                        request,
                        json!({"copy_reply":{"stored":hex::encode(address)}}),
                    )
                    .await
                }
            }
            let Action::Copies(Step::Placed(id, outcome)) = writer.next().await else {
                panic!()
            };
            assert_eq!((id, outcome), (address, expected));
        }
    })
    .await;
}

#[tokio::test]
async fn courier_deposits_recover_once_and_explicit_full_is_not_storage() {
    use lalia::network_sync::courier::{Courier, Job, Parcel, Response};
    let mut feed = Feed::default();
    feed.enable_couriers(false);
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        for interrupted in [true, false] {
            reply(
                &peer,
                json!({"courier_sync":false}),
                json!({"courier_ready":true}),
            )
            .await;
            let Action::Courier(Courier::Next {
                deposit: 0,
                storing: true,
                answer,
                ..
            }) = writer.next().await
            else {
                panic!()
            };
            let job = Job::Deposit {
                position: 0,
                ticket: [8; 32],
            };
            assert!(
                answer
                    .send(Some((
                        job,
                        Parcel {
                            ticket: vec![7],
                            body: vec![9]
                        }
                    )))
                    .is_ok()
            );
            let request = json!({"courier_deposit":"00010709"});
            if interrupted {
                reset(&peer, request).await;
            } else {
                reply(&peer, request, json!({"courier":"full"})).await;
                let Action::Courier(Courier::Result(Job::Deposit { ticket, .. }, Response::Full)) =
                    writer.next().await
                else {
                    panic!()
                };
                assert_eq!(ticket, [8; 32]);
            }
            let Action::Courier(Courier::Next {
                deposit: 1, answer, ..
            }) = writer.next().await
            else {
                panic!()
            };
            assert!(answer.send(None).is_ok());
        }
    })
    .await;
}

#[test]
fn courier_route_churn_never_resends_interrupted_full_or_deferred_bodies() {
    use lalia::network_sync::courier::{Courier, Job, Parcel, Response};
    let mut feed = Feed::default();
    feed.enable_couriers(false);
    with_courier_clock(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        let mut sent = [0; 3];
        for pass in 0..2 {
            // The only repeat is the recovery probe for the lost reply.
            reply(
                &peer,
                json!({"courier_sync":false}),
                json!({"courier_ready":true}),
            )
            .await;
            for position in 0..3 {
                let Action::Courier(Courier::Next {
                    deposit, answer, ..
                }) = writer.next().await
                else {
                    panic!()
                };
                assert_eq!(deposit, position);
                let job = Job::Deposit {
                    position,
                    ticket: [position as u8; 32],
                };
                let parcel = Parcel {
                    ticket: vec![7],
                    body: vec![position as u8],
                };
                assert!(answer.send(Some((job, parcel))).is_ok());
                let request = json!({"courier_deposit":format!("000107{position:02x}")});
                sent[deposit] += 1;
                match (pass, position) {
                    (0, 0) => reset(&peer, request).await,
                    (_, 2) => reply(&peer, request, json!({"courier":"later"})).await,
                    _ => {
                        reply(&peer, request, json!({"courier":"full"})).await;
                        let Action::Courier(Courier::Result(
                            Job::Deposit {
                                position: result, ..
                            },
                            Response::Full,
                        )) = writer.next().await
                        else {
                            panic!()
                        };
                        assert_eq!(result, position);
                    }
                }
            }
            // Interleave each notification with a completed scan request,
            // so watch coalescing alone cannot hide a replay.
            for change in 0..=32 {
                let Action::Courier(Courier::Next {
                    deposit, answer, ..
                }) = writer.next().await
                else {
                    panic!()
                };
                assert_eq!(deposit, 3, "replayed a body after {change} route changes");
                if change < 32 {
                    feed.courier_routes_changed();
                }
                assert!(answer.send(None).is_ok());
            }
        }
        assert_eq!(sent, [2, 2, 2]);
        let _: Value = transport::query(&peer, &json!({"courier_sync":true}))
            .await
            .unwrap();
        let Action::Courier(Courier::Next {
            deposit: 3, answer, ..
        }) = writer.next().await
        else {
            panic!("churn rearmed the peer's probe")
        };
        tokio::time::pause();
        assert!(answer.send(None).is_ok());
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::time::resume();
        let Action::Courier(Courier::Next {
            deposit: 0, answer, ..
        }) = writer.next().await
        else {
            panic!("lost pending readiness")
        };
        assert!(answer.send(None).is_ok());
    });
}

#[test]
fn courier_probe_rewinds_both_scans_once_then_preserves_a_second_wake() {
    use lalia::network_sync::courier::{Courier, Job, Parcel};
    let mut feed = Feed::default();
    feed.enable_couriers(true);
    with_courier_clock(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        reply(
            &peer,
            json!({"courier_sync":true}),
            json!({"courier_ready":true}),
        )
        .await;
        let wake = async || {
            let ready: Value = transport::query(&peer, &json!({"courier_sync":true}))
                .await
                .unwrap();
            assert_eq!(ready, json!({"courier_ready":true}));
        };
        for round in 0..2 {
            if round == 1 {
                wake().await;
            }
            for (i, response) in ["later", "park", "later"].into_iter().enumerate() {
                let Action::Courier(Courier::Next {
                    offer,
                    deposit,
                    parked,
                    answer,
                    ..
                }) = writer.next().await
                else {
                    panic!()
                };
                assert_eq!((offer, deposit), (i.min(2), 0));
                assert_eq!(parked.contains(&[1; 32]), i == 2);
                let (job, field) = if i == 2 {
                    (
                        Job::Deposit {
                            position: 0,
                            ticket: [4; 32],
                        },
                        "courier_deposit",
                    )
                } else {
                    (
                        Job::Offer {
                            position: i,
                            sender: [i as u8; 32],
                            ticket: [3; 32],
                        },
                        "courier_offer",
                    )
                };
                assert!(
                    answer
                        .send(Some((
                            job,
                            Parcel {
                                ticket: vec![7],
                                body: vec![9]
                            }
                        )))
                        .is_ok()
                );
                reply(
                    &peer,
                    json!({(field):"00010709"}),
                    json!({"courier":response}),
                )
                .await;
            }
            let Action::Courier(Courier::Next {
                offer: 2,
                deposit: 1,
                answer,
                ..
            }) = writer.next().await
            else {
                panic!()
            };
            assert!(answer.send(None).is_ok());
        }
        // Even a legitimate second writer's signal must wait. No new
        // local work or third signal is needed to release it.
        wake().await;
        let Action::Courier(Courier::Next {
            offer: 2,
            deposit: 1,
            parked,
            answer,
            ..
        }) = writer.next().await
        else {
            panic!("peer probe replayed a body")
        };
        assert!(parked.contains(&[1; 32]));
        tokio::time::pause();
        assert!(answer.send(None).is_ok());
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::time::resume();
        let Action::Courier(Courier::Next {
            offer: 0,
            deposit: 0,
            parked,
            answer,
            ..
        }) = writer.next().await
        else {
            panic!("lost second wake")
        };
        assert!(parked.is_empty());
        assert!(answer.send(None).is_ok());
    });
}

#[tokio::test]
async fn courier_park_passes_other_accounts_and_resumes_on_readiness() {
    use lalia::network_sync::courier::{Courier, Job, Parcel, Response};
    let mut feed = Feed::default();
    feed.enable_couriers(true);
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        reply(
            &peer,
            json!({"courier_sync":true}),
            json!({"courier_ready":false}),
        )
        .await;
        for (cursor, sender, park) in [(0, 1, true), (1, 2, false), (0, 1, false)] {
            let Action::Courier(Courier::Next {
                offer,
                deposit,
                storing,
                parked,
                answer,
            }) = writer.next().await
            else {
                panic!("expected an offer")
            };
            assert_eq!(offer, cursor);
            assert_eq!(deposit, 0);
            assert!(!storing);
            assert_eq!(parked.contains(&[1; 32]), cursor == 1);
            let job = Job::Offer {
                position: cursor,
                sender: [sender; 32],
                ticket: [8; 32],
            };
            assert!(
                answer
                    .send(Some((
                        job,
                        Parcel {
                            ticket: vec![sender],
                            body: vec![9]
                        }
                    )))
                    .is_ok()
            );
            let request = json!({"courier_offer":hex::encode([0,1,sender,9])});
            if park {
                // First pass: one full account must not stop the second.
                reply(&peer, request, json!({"courier":"park"})).await;
                continue;
            }
            reply(&peer, request, json!({"courier":"taken"})).await;
            let Action::Courier(Courier::Result(Job::Offer { position, .. }, Response::Taken)) =
                writer.next().await
            else {
                panic!()
            };
            assert_eq!(position, cursor);
            let Action::Courier(Courier::Next { offer, answer, .. }) = writer.next().await else {
                panic!()
            };
            assert_eq!(offer, cursor + 1);
            assert!(answer.send(None).is_ok());
            if sender == 2 {
                let ready: Value = transport::query(&peer, &json!({"courier_sync":false}))
                    .await
                    .unwrap();
                assert_eq!(ready, json!({"courier_ready":true}));
            }
        }
    })
    .await;
}

#[tokio::test]
async fn block_probe_requires_a_full_enabled_link_and_current_controls() {
    use lalia::network_sync::{
        Direct,
        blocks::{Request, Response, Step},
    };
    for (protocol, enabled) in [
        (transport::TEXT_ALPN, true),
        (transport::ALPN, false),
        (transport::ALPN, true),
    ] {
        with_protocol(protocol, async |ab, ba| {
            let mut feed = Feed::default();
            feed.enable_direct();
            if enabled {
                feed.enable_blocks();
            }
            let mut reader = Session::start(&feed, ab);
            let Action::Controls { answer, .. } = reader.next().await else {
                panic!("expected control convergence first")
            };
            let probe = json!({"block_sync":"probe"});
            let early: Value = transport::query(&ba, &probe).await.unwrap();
            assert_eq!(early["code"], "unsupported");
            answer.send(vec![]).unwrap();
            if !enabled || protocol != transport::ALPN {
                let reply: Value = transport::query(&ba, &probe).await.unwrap();
                assert_eq!(reply, early);
                return;
            }
            let Action::Direct(Direct::Blocks(Step::Write(None, tx))) = reader.next().await else {
                panic!("expected driver authorization")
            };
            // The ordinary probe proceeds while authorization is pending.
            reply(&ba, json!({"direct_sync":true}), early.clone()).await;
            assert!(tx.send(Some(Request::Probe)).is_ok());
            reply(&ba, probe, early).await;
            let Action::Direct(Direct::Blocks(Step::Write(Some(Response::Unsupported), tx))) =
                reader.next().await
            else {
                panic!("unsupported policy must reach the driver")
            };
            assert!(tx.send(None).is_ok());
        })
        .await;
    }
}

#[tokio::test]
async fn block_probe_revision_change_during_a_sibling_read_defers_the_writer() {
    use lalia::network_sync::{
        Direct,
        blocks::{Request, Response, Step},
    };

    async fn policy(session: &mut Session) -> Step {
        loop {
            match session.next().await {
                Action::Direct(Direct::Blocks(step)) => return step,
                Action::Direct(Direct::Next(_, answer)) => assert!(answer.send(None).is_ok()),
                _ => panic!("unexpected activity during sibling transfer"),
            }
        }
    }
    with_links(async |ab, ba| {
        let mut a = Feed::default();
        let mut b = Feed::default();
        for feed in [&mut a, &mut b] {
            feed.enable_direct();
            feed.enable_blocks();
        }
        let mut writer = Session::start(&a, ab);
        let mut reader = Session::start(&b, ba);
        writer.controls(&[]).await;
        reader.controls(&[]).await;
        let Step::Write(None, probe) = policy(&mut writer).await else {
            panic!()
        };
        let Step::Write(None, reverse) = policy(&mut reader).await else {
            panic!()
        };
        assert!(reverse.send(None).is_ok());
        assert!(probe.send(Some(Request::Probe)).is_ok());
        let Step::Read(Request::Probe, tx) = policy(&mut reader).await else {
            panic!()
        };
        assert!(tx.send(Some(Response::Challenge([1; 32]))).is_ok());
        let Step::Write(Some(Response::Challenge(_)), tx) = policy(&mut writer).await else {
            panic!()
        };
        assert!(tx.send(Some(Request::View(vec![7].into()))).is_ok());
        loop {
            match policy(&mut reader).await {
                Step::Write(None, reverse) => assert!(reverse.send(None).is_ok()),
                Step::Read(Request::View(_), tx) => {
                    b.refresh();
                    assert!(tx.send(Some(Response::Committed([2; 32]))).is_ok());
                    break;
                }
                _ => panic!("expected a sibling view"),
            }
        }
        let Step::Write(Some(Response::Deferred), tx) = policy(&mut writer).await else {
            panic!("an interrupted pass is not evidence of an obsolete peer")
        };
        assert!(tx.send(None).is_ok());
        a.wake_blocks();
        assert!(matches!(policy(&mut writer).await, Step::Write(None, _)));
    })
    .await;
}

#[tokio::test]
async fn direct_text_requires_a_full_link_and_explicit_opt_in() {
    for (protocol, enabled) in [
        (transport::TEXT_ALPN, true),
        (transport::ALPN, false),
        (transport::ALPN, true),
    ] {
        with_protocol(protocol, async |ab, ba| {
            let mut feed = Feed::default();
            if enabled {
                feed.enable_direct();
            }
            let mut reader = Session::start(&feed, ab);
            // Keep the outbound control pass pending while probing the
            // incoming half. It cannot authorize any inbound text.
            let Action::Controls { answer, .. } = reader.next().await else {
                panic!()
            };
            let post = json!({"direct_text":"aa"});
            let probe = json!({"direct_sync":true});
            let early: Value = transport::query(&ba, &post).await.unwrap();
            assert_ne!(early["result"], "accepted");
            let ready: Value = transport::query(&ba, &probe).await.unwrap();
            if enabled && protocol == transport::ALPN {
                assert_eq!(ready, json!({"direct_ready":true}));
                let (ack, ()) = tokio::join!(transport::query::<Value>(&ba, &post), async {
                    let Action::Direct(lalia::network_sync::Direct::Receive(wire, tx)) =
                        reader.next().await
                    else {
                        panic!()
                    };
                    assert_eq!(&*wire, &[0xaa]);
                    tx.send(Ok(lalia::network_sync::DirectAck::Accepted {
                        via_courier: true,
                    }))
                    .unwrap();
                });
                assert_eq!(
                    ack.unwrap(),
                    json!({"result":"accepted","via_courier":true})
                );
            } else {
                assert_eq!(ready["code"], "unsupported");
                let denied: Value = transport::query(&ba, &post).await.unwrap();
                assert_eq!(denied["code"], "unsupported");
            }
            drop(answer);
        })
        .await;
    }
}

#[tokio::test]
async fn a_publish_during_an_interrupted_direct_probe_negotiates_before_sending() {
    use lalia::network_sync::Direct;
    let mut feed = Feed::default();
    feed.enable_direct();
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        let probe = json!({"direct_sync":true});
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let request: Value =
            serde_json::from_slice(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap()).unwrap();
        assert_eq!(request, probe);
        feed.wake_direct(false);
        send.reset(1u32.into()).unwrap();
        reply(&peer, probe, json!({"direct_ready":true})).await;
        let Action::Direct(Direct::Next(0, tx)) = writer.next().await else {
            panic!("expected initial scan after renewed readiness")
        };
        assert!(tx.send(None).is_ok());
    })
    .await;
}

#[tokio::test]
async fn a_full_direct_queue_defers_then_announces_a_free_slot() {
    use lalia::network_sync::Direct;
    let mut feed = Feed::default();
    feed.enable_direct();
    with_peer(&feed, async |mut reader, peer| {
        reader.controls(&[]).await;
        let probe = json!({"direct_sync":true});
        let ready = json!({"direct_ready":true});
        reply(&peer, probe.clone(), ready.clone()).await;
        let Action::Direct(Direct::Next(0, tx)) = reader.next().await else {
            panic!("expected initial scan")
        };
        assert!(tx.send(None).is_ok());
        assert_eq!(
            transport::query::<Value>(&peer, &probe).await.unwrap(),
            ready
        );
        let Action::Direct(Direct::Next(0, tx)) = reader.next().await else {
            panic!("expected peer readiness scan")
        };
        assert!(tx.send(None).is_ok());
        let push = async |byte: u8| {
            let (mut send, recv) = peer.open_bi().await.unwrap();
            send.write_all(
                &serde_json::to_vec(&json!({"direct_text":hex::encode([byte])})).unwrap(),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            recv
        };
        let mut first = push(1).await;
        let Action::Direct(Direct::Receive(wire, one)) = reader.next().await else {
            panic!("expected first push")
        };
        assert_eq!(&*wire, &[1]);
        let mut second = push(2).await;
        let mut excess = push(3).await;
        let ack = async |recv: &mut iroh::endpoint::RecvStream| {
            serde_json::from_slice::<Ack>(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap())
                .unwrap()
        };
        assert!(matches!(ack(&mut excess).await, Ack::Deferred { .. }));
        one.send(Ok(lalia::network_sync::DirectAck::Accepted {
            via_courier: false,
        }))
        .unwrap();
        assert_eq!(ack(&mut first).await, Ack::ACCEPTED);
        let Action::Direct(Direct::Receive(wire, two)) = reader.next().await else {
            panic!("expected queued push")
        };
        assert_eq!(&*wire, &[2]);
        // No UI display or delivery of the second message is needed.
        reply(&peer, probe, ready).await;
        two.send(Ok(lalia::network_sync::DirectAck::Accepted {
            via_courier: false,
        }))
        .unwrap();
        assert_eq!(ack(&mut second).await, Ack::ACCEPTED);
    })
    .await;
}

#[tokio::test]
async fn a_quiet_direct_link_recovers_one_lost_reply_without_an_external_wake() {
    use lalia::network_sync::{Direct, Push};
    let mut feed = Feed::default();
    feed.enable_direct();
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        for interrupted in [true, false] {
            reply(
                &peer,
                json!({"direct_sync":true}),
                json!({"direct_ready":true}),
            )
            .await;
            let Action::Direct(Direct::Next(0, tx)) = writer.next().await else {
                panic!("expected the original statement")
            };
            assert!(
                tx.send(Some(Push {
                    next: 1,
                    event: [9; 32],
                    wire: vec![9].into()
                }))
                .is_ok()
            );
            let post = json!({"direct_text":"09"});
            if interrupted {
                reset(&peer, post).await;
                let Action::Direct(Direct::Next(1, tx)) = writer.next().await else {
                    panic!("expected the pass to finish before probing")
                };
                assert!(tx.send(None).is_ok());
            } else {
                reply(&peer, post, json!({"result":"accepted","via_courier":true})).await;
                let Action::Direct(Direct::Accepted {
                    event: id,
                    via_courier: true,
                }) = writer.next().await
                else {
                    panic!("expected acceptance after renewed readiness")
                };
                assert_eq!(id, [9; 32]);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn direct_publish_revisits_interrupted_streams_without_blocking_later_posts() {
    use lalia::network_sync::{Direct, Push};
    let mut feed = Feed::default();
    feed.enable_direct();
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        reply(
            &peer,
            json!({"direct_sync":true}),
            json!({"direct_ready":true}),
        )
        .await;
        for (index, interrupted) in [(0, true), (1, false), (0, false)] {
            let Action::Direct(Direct::Next(cursor, tx)) = writer.next().await else {
                panic!("expected direct scan")
            };
            assert_eq!(cursor, index);
            let wire = vec![u8::try_from(index + 1).unwrap()];
            let event = [wire[0]; 32];
            let post = json!({"direct_text":hex::encode(&wire)});
            assert!(
                tx.send(Some(Push {
                    next: cursor + 1,
                    event,
                    wire: wire.into()
                }))
                .is_ok()
            );
            if interrupted {
                // No reconnect, retry, remote probe or roster change. A
                // publish racing the failed exchange must not be consumed
                // by the later successful push on this same connection.
                feed.wake_direct(false);
                reset(&peer, post).await;
                continue;
            }
            reply(&peer, post, json!(Ack::ACCEPTED)).await;
            let Action::Direct(Direct::Accepted {
                event: id,
                via_courier: false,
            }) = writer.next().await
            else {
                panic!("missing acceptance")
            };
            assert_eq!(id, event);
            if index == 1 {
                let Action::Direct(Direct::Next(2, tx)) = writer.next().await else {
                    panic!("expected end of pass")
                };
                assert!(tx.send(None).is_ok());
            }
        }
    })
    .await;
}

#[tokio::test]
async fn direct_refusals_do_not_stall_later_work_or_survive_peer_convergence() {
    use lalia::network_sync::{Direct, Push};
    let mut feed = Feed::default();
    feed.enable_direct();
    with_peer(&feed, async |mut writer, peer| {
        writer.controls(&[]).await;
        let probe = json!({"direct_sync":true});
        let ready = json!({"direct_ready":true});
        reply(&peer, probe.clone(), ready.clone()).await;
        for (index, code) in [
            (0, "deferred"),
            (1, "rejected"),
            (2, "accepted"),
            (0, "accepted"),
            (1, "accepted"),
        ] {
            let Action::Direct(Direct::Next(cursor, tx)) = writer.next().await else {
                panic!("expected direct scan")
            };
            assert_eq!(cursor, index);
            let wire = vec![u8::try_from(index + 1).unwrap()];
            let event = [wire[0]; 32];
            let post = json!({"direct_text":hex::encode(&wire)});
            assert!(
                tx.send(Some(Push {
                    next: cursor + 1,
                    event,
                    wire: wire.into()
                }))
                .is_ok()
            );
            let receipt = if code == "accepted" {
                json!(Ack::ACCEPTED)
            } else {
                json!({"result":code,"reason":"not ready"})
            };
            reply(&peer, post, receipt).await;
            if code == "accepted" {
                let Action::Direct(Direct::Accepted {
                    event: id,
                    via_courier: false,
                }) = writer.next().await
                else {
                    panic!("missing receipt")
                };
                assert_eq!(id, event);
            }
            if index == 2 {
                let Action::Direct(Direct::Next(3, tx)) = writer.next().await else {
                    panic!("expected end of pass")
                };
                assert!(tx.send(None).is_ok());
                // Only the other side's authority changed. No local publish,
                // explicit retry, reconnect or timer should be needed.
                assert_eq!(
                    transport::query::<Value>(&peer, &probe).await.unwrap(),
                    ready
                );
            }
        }
    })
    .await;
}
