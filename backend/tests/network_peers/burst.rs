//! Delay a real invitation past the courier's staging allowance. Only
//! Alice runs the driver; Bob controls the order of his sync traffic.
use super::{Profile, SAFE, current_peer, online, peer_socket, test_endpoint};
use iroh::{EndpointAddr, EndpointId};
use lalia::{
    Ack,
    network_routes::{Event, Routes},
    network_sync::{self, Action, Feed},
    transport,
};
use lalia_core::{
    Envelope,
    history::{Id, channel::Channel},
    roster::{Directory, Pin},
    signed::SigningKey,
};
use serde_json::{Value, json};
use std::{fs, thread, time::SystemTime};

const SHARE: usize = 16;
const COUNT: usize = SHARE + 3;

#[test]
fn late_invite_recovers_a_burst_on_the_original_link() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let ports = [(); 3].map(|_| peer_socket());
    let [a, b, c] = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let file = root.path().join("exchange.json");
    let path = file.to_str().unwrap();
    let bootstrap = alice.network(&["create", &a]);
    let pin: Pin = serde_json::from_slice(&bootstrap).unwrap();
    fs::write(&file, &bootstrap).unwrap();
    fs::write(&file, bob.network(&["request", &b, path])).unwrap();
    fs::write(&file, alice.network(&["invite", path])).unwrap();
    bob.network(&["join", path]);
    fs::write(&file, bootstrap).unwrap();
    let request = carol.network(&["request", &c, path]);
    let contact: Value = serde_json::from_slice(&request).unwrap();
    let author: EndpointId =
        serde_json::from_value(contact["contact"]["endpoint"].clone()).unwrap();
    fs::write(&file, request).unwrap();
    let mut invitation: Value = serde_json::from_slice(&bob.network(&["invite", path])).unwrap();
    let directory: Directory = serde_json::from_value(invitation["directory"].take()).unwrap();
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let grant = roster.active(author.as_bytes()).unwrap();

    let seed = fs::read(carol.dir.join("network.device")).unwrap();
    let key = SigningKey::from_bytes(seed.as_slice().try_into().unwrap());
    let mut channel = Channel::from_roster(&roster).unwrap();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap();
    let mut ids = Vec::new();
    let mut posts = Vec::new();
    for n in 1..=COUNT {
        let post = Envelope {
            chat: SAFE.into(),
            id: n.to_string(),
            text: format!("Before the invitation {n}"),
            reply: None,
            ts: Some(now),
            extensions: Default::default(),
        };
        let wire = channel.compose(&grant, &key, &post).unwrap();
        let signed = channel
            .stage_roster(&roster, &wire, now, false)
            .unwrap()
            .unwrap();
        ids.push(signed.id());
        signed.install();
        posts.push(post);
    }
    let author = author.to_string();
    let expected: Vec<_> = posts
        .iter()
        .map(|p| (author.as_str(), p.id.as_str(), p.text.as_str()))
        .collect();
    drop(ports);
    thread::scope(|scope| {
        let mut reader = alice.start(scope);
        let target = EndpointAddr::new(
            reader.view["local_endpoint"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
        )
        .with_ip_addr(a.parse().unwrap());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let endpoint = test_endpoint(&bob, &b).await;
            let mut routes = Routes::start(
                endpoint.clone(),
                vec![target],
                pin.genesis,
                transport::CHAT_GENERATION,
            )
            .unwrap();
            let Some(Event::Online { connection, .. }) = routes.next().await else {
                panic!("missing authenticated route");
            };
            let bob = endpoint.id().to_string();
            reader.connected(&[(&bob, None)]);

            // Oldest first: the staged prefix has no missing predecessor.
            // Isolated lookups cannot rescue the overflow instead of a nudge.
            let mut feed = Feed::default();
            for &id in ids.iter().rev() {
                feed.publish(id);
            }
            let (tx, events) = tokio::sync::mpsc::channel(1);
            let sync = tokio::spawn(feed.session(connection.clone(), tx));
            let mut courier = Courier {
                connection: connection.stable_id(),
                events,
                feed,
                channel,
            };
            let Action::Controls { answer, .. } = courier.next().await else {
                panic!("expected initial control inventory");
            };
            answer.send(vec![]).unwrap();
            courier.transfer(&ids, false).await;
            reader.send(json!({"op":"snapshot"}));
            assert_eq!(reader.view["rows"], json!([]));

            let invite = grant.membership;
            let controls = json!({"controls":[hex::encode(invite)]});
            let missing: Value = transport::query(&connection, &controls).await.unwrap();
            assert_eq!(missing, json!({"want":[hex::encode(invite)]}));
            let proof = json!({"control":hex::encode(roster.control(&invite).unwrap())});
            assert_eq!(
                transport::exchange(&connection, &proof).await.unwrap(),
                Ack::ACCEPTED
            );
            // Bob hasn't answered the reoffer yet. Only packets staged by
            // Alice can appear in this snapshot.
            reader.send(json!({"op":"snapshot"}));
            assert_eq!(reader.view["rows"].as_array().unwrap().len(), SHARE);
            reader.history(&expected[..SHARE]);

            // Neither publish nor refresh Bob's feed. The only way to get
            // another inventory on this session is Alice's replay request.
            let replay = tokio::spawn(async move {
                courier.transfer(&ids[SHARE..], true).await;
                courier
            });
            reader.history(&expected);
            let courier = replay.await.unwrap();
            assert_eq!(courier.connection, connection.stable_id());
            assert!(online(&reader.view, &bob));
            assert!(connection.close_reason().is_none());
            drop(routes);
            endpoint.close().await;
            sync.await.unwrap();
        });
        reader.stop();
    });
}

struct Courier {
    connection: usize,
    events: tokio::sync::mpsc::Receiver<network_sync::Event>,
    feed: Feed,
    channel: Channel,
}

impl Courier {
    async fn next(&mut self) -> Action {
        loop {
            let event = self.events.recv().await.expect("original session ended");
            assert_eq!(event.source.connection, self.connection);
            match event.action {
                // Bob already holds all of Alice's controls and posts.
                Action::OfferControls(_, answer) | Action::Offer(_, answer) => {
                    answer.send(vec![]).unwrap();
                }
                action => return action,
            }
        }
    }

    async fn transfer(&mut self, expected: &[Id], admitted: bool) {
        let Action::Page {
            after,
            through,
            answer,
        } = self.next().await
        else {
            panic!("expected history inventory on the original session");
        };
        answer.send(self.feed.page(after, through)).unwrap();
        for &id in expected {
            let Action::Read(request, answer) = self.next().await else {
                panic!("expected a request for {}", hex::encode(id));
            };
            assert_eq!(request, id);
            let received = self.channel.received_ms(&id).unwrap();
            answer
                .send(self.channel.relay_at(&id, received).cloned())
                .unwrap();
            let Action::Result(receipt, packet, ack) = self.next().await else {
                panic!("expected a post receipt");
            };
            assert_eq!(receipt, id);
            assert_eq!(Some(&packet), self.channel.relay_at(&id, received));
            if admitted {
                assert_eq!(ack, Ack::ACCEPTED);
            } else {
                assert!(matches!(ack, Ack::Deferred { .. }), "{ack:?}");
            }
        }
    }
}
