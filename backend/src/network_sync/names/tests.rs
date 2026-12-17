use super::*;
use hegel::{TestCase, generators as gs};
use iroh::endpoint::{NetReportConfig, PortmapperConfig, presets};
use lalia_core::{
    roster::{Account, Device, Directory},
    signed::{self, SigningKey},
};
use serde_json::json;

fn founder() -> (Roster, Id, SigningKey) {
    let root = SigningKey::from_bytes(&[3; 32]);
    let account = Account::certify(
        [1; 32],
        &root,
        &[
            Device {
                incarnation: [4; 32],
                endpoint: &SigningKey::from_bytes(&[5; 32]),
                signing_key: &SigningKey::from_bytes(&[6; 32]),
            },
            Device {
                incarnation: [7; 32],
                endpoint: &SigningKey::from_bytes(&[8; 32]),
                signing_key: &SigningKey::from_bytes(&[9; 32]),
            },
        ],
    )
    .unwrap();
    let (pin, directory) = Directory::genesis([1; 32], [2; 32], &root, account).unwrap();
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let revision = roster.revisions().next().unwrap();
    (roster, revision, root)
}

#[hegel::test(test_cases = 32)]
fn only_the_requested_statement_matches_its_verified_offer(tc: TestCase) {
    let (roster, revision, root) = founder();
    let names = CurrentNames::default()
        .set(&roster, revision, &root, "Ada")
        .unwrap();
    let name = names.get(&roster, &revision).unwrap();
    let mut offer = Offer::from(name);
    if tc.draw(gs::booleans()) {
        offer.2 = tc.draw(gs::integers::<u64>().min_value(2));
    }
    if tc.draw(gs::booleans()) {
        offer.3[0] ^= 1;
    }
    let mut wire = name.wire().to_vec();
    if tc.draw(gs::booleans()) {
        let index = tc.draw(gs::integers::<usize>().max_value(wire.len() - 1));
        wire[index] ^= 1;
    }
    let feed = Feed::default();
    feed.set_names(&roster, &CurrentNames::default());
    let (lane, _work) = Lane::subscribe(&feed.names).unwrap();
    let mut reader = Reader::default();
    let record = || Request::Record {
        name: Record(offer.3, hex::encode(&wire)),
    };
    assert!(
        reader
            .receive(
                Request::Offer {
                    name_offer: vec![offer]
                },
                &lane
            )
            .is_none()
    );
    reader
        .receive(Request::Sync { name_sync: false }, &lane)
        .unwrap();
    assert!(reader.receive(record(), &lane).is_none());
    let request = json!({"name_offer":[offer]});
    let Packet(super::super::Request::Names(request)) = serde_json::from_value(request).unwrap()
    else {
        panic!("unrecognized inventory");
    };
    assert!(matches!(reader.receive(request, &lane),
        Some(Incoming::Reply(Reply::Names { name_want })) if name_want == [offer.3]));
    let received = reader.receive(record(), &lane);
    assert_eq!(
        matches!(received, Some(Incoming::Name(found, bytes)) if found == revision && bytes == wire),
        offer.2 == name.counter() && offer.3 == name.id() && wire == name.wire()
    );
    assert!(reader.receive(record(), &lane).is_none());
}

#[test]
fn only_a_rescan_request_wakes_the_reverse_writer() {
    let (roster, _, _) = founder();
    let feed = Feed::default();
    feed.set_names(&roster, &CurrentNames::default());
    let (lane, _work) = Lane::subscribe(&feed.names).unwrap();
    let mut reader = Reader::default();
    let mut rescan = lane.rescan.subscribe();
    let updates = lane.snapshot.clone();
    for (request, wake) in [
        (Request::Sync { name_sync: false }, false),
        (Request::Sync { name_sync: true }, true),
        (Request::Offer { name_offer: vec![] }, false),
        (Request::Sync { name_sync: false }, false),
    ] {
        assert!(matches!(reader.receive(request, &lane),
            Some(Incoming::Reply(Reply::Names { name_want })) if name_want.is_empty()));
        assert_eq!(rescan.has_changed().unwrap(), wake);
        rescan.borrow_and_update();
        assert!(!updates.has_changed().unwrap());
    }
    feed.set_names(&roster, &CurrentNames::default());
    assert!(!updates.has_changed().unwrap());
}

#[test]
fn term_change_between_offer_and_record_rechecks_the_roster() {
    let (roster, revision, root) = founder();
    let names = CurrentNames::default()
        .set(&roster, revision, &root, "Old")
        .unwrap();
    let old = names.get(&roster, &revision).unwrap();
    let next = SigningKey::from_bytes(&[42; 32]);
    let rotated = roster.rotate_root(revision, &root, &next).unwrap();
    let new = names.set(&rotated, revision, &next, "New").unwrap();
    let current = new.get(&rotated, &revision).unwrap();
    let feed = Feed::default();
    feed.set_names(&roster, &CurrentNames::default());
    let (lane, _work) = Lane::subscribe(&feed.names).unwrap();
    let mut reader = Reader::default();
    reader
        .receive(Request::Sync { name_sync: false }, &lane)
        .unwrap();
    let offer = |name: &AccountName| Request::Offer {
        name_offer: vec![Offer::from(name)],
    };
    let record = |name: &AccountName| Request::Record {
        name: Record(name.id(), hex::encode(name.wire())),
    };
    assert!(matches!(reader.receive(offer(current), &lane),
        Some(Incoming::Reply(Reply::Names { name_want })) if name_want.is_empty()));
    assert!(matches!(reader.receive(offer(old), &lane),
        Some(Incoming::Reply(Reply::Names { name_want })) if name_want == [old.id()]));
    feed.set_names(&rotated, &names);
    assert!(reader.receive(record(old), &lane).is_none());
    reader.receive(offer(current), &lane).unwrap();
    assert!(matches!(
        reader.receive(record(current), &lane),
        Some(Incoming::Name(..))
    ));
    feed.set_names(&rotated, &new);
    lane.view(|s| {
        let mut sent = ControlsSent {
            revision: 0,
            names_tip: Some(roster.tip()),
        };
        assert!(s.page(sent, 0, s.generation, None).is_err());
        sent.names_tip = Some(rotated.tip());
        let page = s.page(sent, 0, s.generation, None).unwrap();
        assert_eq!(page[0].1.3, current.id());
        assert!(
            s.page(sent, s.generation, s.generation, None)
                .unwrap()
                .is_empty()
        );
    });
    assert!(matches!(reader.receive(offer(current), &lane),
        Some(Incoming::Reply(Reply::Names { name_want })) if name_want.is_empty()));
}

#[test]
fn pages_are_bounded_and_exclude_newer_changes_until_the_next_pass() {
    let (roster, _, _) = founder();
    let mut snapshot = Snapshot {
        roster: Arc::new(roster),
        names: CurrentNames::default(),
        generation: 1,
        accounts: BTreeMap::new(),
    };
    let offer = |n| Offer([n; 32], [n; 32], 1, [n; 32]);
    for n in 1..=66 {
        snapshot.accounts.insert([n; 32], (1, offer(n)));
    }
    let sent = ControlsSent {
        revision: 0,
        names_tip: Some(snapshot.roster.tip()),
    };
    let first = snapshot.page(sent, 0, 1, None).unwrap();
    assert_eq!(first.len(), 64);
    snapshot.accounts.insert([65; 32], (2, offer(99)));
    let second = snapshot
        .page(sent, 0, 1, Some(first.last().unwrap().0))
        .unwrap();
    assert_eq!(second.iter().map(|x| x.0).collect::<Vec<_>>(), [[66; 32]]);
    assert_eq!(snapshot.page(sent, 1, 2, None).unwrap()[0].1.3, [99; 32]);
    assert!(snapshot.want((1..=65).map(offer).collect()).is_none());
    assert!(snapshot.want(vec![offer(1), offer(1)]).is_none());
    assert!(snapshot.want(vec![offer(1), offer(2)]).unwrap().is_empty());
}

async fn controls(events: &mut mpsc::Receiver<Event>) {
    let Action::Controls { answer, .. } = events.recv().await.unwrap().action else {
        panic!("expected controls first");
    };
    answer.send(vec![]).unwrap();
}

async fn received(
    events: &mut mpsc::Receiver<Event>,
    expected: &AccountName,
) -> oneshot::Sender<Ack> {
    let Action::Name(revision, wire, answer) = events.recv().await.unwrap().action else {
        panic!("expected a name");
    };
    assert_eq!(revision, expected.revision());
    assert_eq!(wire, expected.wire());
    answer
}

#[tokio::test]
async fn full_links_coalesce_during_bootstrap_and_repair_on_receiver_refresh() {
    let endpoint = |seed| {
        iroh::Endpoint::builder(presets::Minimal)
            .secret_key(iroh::SecretKey::from_bytes(&[seed; 32]))
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .alpns(transport::alpns())
            .bind()
    };
    let (client, server) = tokio::try_join!(endpoint(5), endpoint(8)).unwrap();
    let (roster, revision, root) = founder();
    let (a, b, chat) = (Feed::default(), Feed::default(), Feed::default());
    let mut names = CurrentNames::default();
    a.set_names(&roster, &names);
    b.set_names(&roster, &names);
    let (text, incoming) =
        tokio::join!(client.connect(server.addr(), transport::TEXT_ALPN), async {
            server.accept().await.unwrap().await.unwrap()
        });
    let text = text.unwrap();
    let (tx, mut events) = mpsc::channel(1);
    let task = tokio::spawn(b.session_full(&chat, incoming, tx));
    controls(&mut events).await;
    assert!(
        matches!(query(&text, &Request::Sync { name_sync: false }).await,
        Ok(Reply::Receipt(r)) if r.outcome() == Code::Unsupported)
    );
    text.close(0u32.into(), b"done");
    task.await.unwrap();

    let (out, incoming) = tokio::join!(client.connect(server.addr(), transport::ALPN), async {
        server.accept().await.unwrap().await.unwrap()
    });
    let out = out.unwrap();
    let (tx, mut left) = mpsc::channel(1);
    // A full link can exchange names even without a local General feed.
    let sender = tokio::spawn(a.session(out.clone(), tx));
    let (tx, mut right) = mpsc::channel(1);
    let receiver = tokio::spawn(b.session_full(&chat, incoming, tx));
    // Preserve the original bytes, including an optional signed field.
    use signed::Value::{Array, Bytes, Map, Text, Unsigned};
    let wire = signed::sign(
        "accountName",
        &[
            Bytes(roster.network().to_vec()),
            Bytes(roster.pin().genesis.to_vec()),
            Bytes(roster.stable_account(&revision).unwrap().to_vec()),
            Bytes(revision.to_vec()),
            Bytes(revision.to_vec()),
            Unsigned(1),
            Text("First".into()),
            Array(vec![]),
            Map(vec![("future".into(), Bytes(vec![1, 2, 3]))]),
        ],
        &[&root],
    )
    .unwrap();
    names = names.merge(&roster, revision, &wire).unwrap();
    a.set_names(&roster, &names);
    controls(&mut right).await;
    controls(&mut left).await;
    let held = received(&mut right, names.get(&roster, &revision).unwrap()).await;
    for label in ["Second", "Third", "Latest"] {
        names = names.set(&roster, revision, &root, label).unwrap();
        a.set_names(&roster, &names);
    }
    // A blocked name receipt must not block the ordinary reader.
    let request = json!({"chat_offer":[hex::encode([9;32])]});
    let (reply, ()) = tokio::join!(query(&out, &request), async {
        let Action::ChatOffer(_, answer) = right.recv().await.unwrap().action else {
            panic!("expected chat before the next name");
        };
        answer.send(vec![]).unwrap();
    });
    assert!(matches!(reply, Ok(Reply::ChatFetch { .. })));
    held.send(Ack::ACCEPTED).unwrap();
    let latest = names.get(&roster, &revision).unwrap();
    received(&mut right, latest).await.send(replaced()).unwrap();
    b.refresh();
    controls(&mut right).await;
    received(&mut right, latest)
        .await
        .send(Ack::ACCEPTED)
        .unwrap();

    // Install a fresh signing term and a counter-one winner in one turn.
    // The remote cannot verify it until it receives the control proof.
    let next = SigningKey::from_bytes(&[42; 32]);
    let rotated = roster.rotate_root(revision, &root, &next).unwrap();
    let successor = names.set(&rotated, revision, &next, "Successor").unwrap();
    let current = successor.get(&rotated, &revision).unwrap();
    a.set_names(&rotated, &successor);
    a.refresh();
    let Action::Controls { answer, .. } = left.recv().await.unwrap().action else {
        panic!("expected a fresh control pass");
    };
    answer.send(vec![current.term()]).unwrap();
    let Action::OfferControls(ids, answer) = right.recv().await.unwrap().action else {
        panic!("expected a control inventory");
    };
    assert_eq!(ids, [current.term()]);
    answer.send(ids).unwrap();
    let Action::Proof(id, answer) = left.recv().await.unwrap().action else {
        panic!("expected proof request");
    };
    answer
        .send(Some(hex::encode(rotated.control(&id).unwrap())))
        .unwrap();
    let Action::Control(proof, answer) = right.recv().await.unwrap().action else {
        panic!("expected a rotation proof before the name");
    };
    let installed = roster.append(&decode_hex(&proof).unwrap()).unwrap();
    b.set_names(&installed, &names.revalidated(&installed));
    b.refresh();
    controls(&mut right).await;
    answer.send(Ack::ACCEPTED).unwrap();
    let accepted = received(&mut right, current).await;
    b.set_names(&installed, &successor);
    accepted.send(Ack::ACCEPTED).unwrap();
    out.close(0u32.into(), b"done");
    sender.await.unwrap();
    receiver.await.unwrap();
}
