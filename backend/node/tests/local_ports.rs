//! Two copies on one machine know only each other's port.
#[path = "../../test_common/network_notice.rs"]
mod network_notice;
#[path = "../../test_common.rs"]
#[allow(dead_code)]
mod test_common;
#[path = "support/voice_worker.rs"]
#[allow(dead_code)]
mod voice_worker;

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{QuicTransportConfig, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use lalia_node::sync::Node;
use lalia_node::sync::profile::{Member, Opening, Reach, Writer};
use lalia_node::voice::{
    Command, FilmId, Notice, Person, Pictures, Place, Press, Sign, Tile, View,
};
use lalia_node::{
    ChatCommand, ChatFeature, CommandOutcome, CommandRequest, ItemRowView, WindowRow,
};
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{AudienceId, EventId, NetworkId};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::wire::SignedEnvelope;
use lalia_screen::{Captured, Decoded, Demand, Feed, Picture, Screen};
use lalia_voice::wire::Route;
use test_common::*;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, interval_at};
use voice_worker::{Act, Worker};

const SERVICE: u8 = 250;

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

async fn open_with(
    dir: &std::path::Path,
    seed: u8,
    reach: Reach,
    roster: SignedEnvelope,
    screen: Arc<dyn Screen>,
) -> Arc<Node> {
    network_notice::notice_network_changes();
    let member = Member {
        network: network(),
        service: seed_dev(SERVICE),
        signing: seed_sk(seed),
        encryption: seed_enc(seed),
    };
    let writer = Writer::acquire(&dir.join(format!("{seed}.sqlite3"))).unwrap();
    member
        .open(
            writer,
            reach,
            Some(roster.into()),
            Arc::new(lalia_node::SystemClock),
            screen,
            Opening::Peer,
        )
        .await
        .unwrap()
}

async fn open(dir: &std::path::Path, seed: u8, reach: Reach, roster: SignedEnvelope) -> Arc<Node> {
    open_with(dir, seed, reach, roster, Arc::new(lalia_screen::NoScreen)).await
}

/// Members 1 and 2 with one channel. Each knows the port of the other.
async fn two(dir: &std::path::Path, chat: AudienceId, screen: Arc<dyn Screen>) -> [Arc<Node>; 2] {
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .audience(chat, AudienceKind::Channel, &[1, 2])
        .sign();
    linked(dir, roster, screen).await
}

/// Devices 1 and 2 of this roster.
async fn linked(
    dir: &std::path::Path,
    roster: SignedEnvelope,
    screen: Arc<dyn Screen>,
) -> [Arc<Node>; 2] {
    // Both are held at once, so they differ.
    let sockets = [0; 2].map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let [one, two] = sockets.map(|socket| socket.local_addr().unwrap().port());
    let local = |port, peers: [u16; 2]| Reach::Local {
        port: Some(port),
        peers: peers
            .map(|port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
            .into(),
    };
    // The first peer port has no copy behind it: a dial tries them all.
    let a = open_with(dir, 1, local(one, [9, two]), roster.clone(), screen.clone());
    let a = a.await;
    [
        a,
        open_with(dir, 2, local(two, [9, one]), roster, screen).await,
    ]
}

async fn post(node: &Node, chat: AudienceId, text: &str) {
    let answer = node.command::<ChatFeature>(CommandRequest {
        chat,
        action_id: text.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Post {
            label: Default::default(),
            text: text.into(),
            reply_to: None,
            requested_ms: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    });
    let answer = answer.await.unwrap();
    assert!(matches!(answer, CommandOutcome::Done { .. }), "{answer:?}");
}

async fn shows(node: &Node, chat: AudienceId, texts: &[&str]) {
    let mut state = node.watch_state();
    loop {
        let page = node.window::<ChatFeature>(chat, None, 10).unwrap();
        let mut shown: Vec<_> = (page.rows.iter())
            .filter_map(|row| match row {
                WindowRow::Item {
                    view: ItemRowView { text, .. },
                    ..
                } => text.as_deref(),
                WindowRow::NotShown { .. } => None,
            })
            .collect();
        shown.sort_unstable();
        if shown == texts {
            return;
        }
        state.changed().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copies_reach_each_other_by_port() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let [a, b] = two(dir.path(), chat, Arc::new(lalia_screen::NoScreen)).await;
    post(&a, chat, "from the first").await;
    post(&b, chat, "from the second").await;
    for node in [&a, &b] {
        shows(node, chat, &["from the first", "from the second"]).await;
    }
    // Nobody asked for this. Both go on, and the first one comes back to the
    // port that the second one knows.
    let port = || a.endpoint().bound_sockets()[0].port();
    let before = port();
    a.endpoint().close().await;
    post(&a, chat, "while cut off").await;
    post(&b, chat, "to nobody yet").await;
    for node in [&a, &b] {
        let all = [
            "from the first",
            "from the second",
            "to nobody yet",
            "while cut off",
        ];
        shows(node, chat, &all).await;
    }
    assert_eq!(port(), before);
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

/// The caller of the first stop goes away as soon as no change gets in any
/// more, which can be before voice has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_second_stop_waits_for_the_last_volume() {
    let dir = tempfile::tempdir().unwrap();
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .sign();
    for percent in 1..=40_u8 {
        let alone = Reach::Local {
            port: None,
            peers: Vec::new(),
        };
        let node = open(dir.path(), 1, alone, roster.clone()).await;
        let volumes = node.voice().view().borrow().volumes.clone();
        assert_eq!(
            volumes.get(&seed_member(9)).copied(),
            percent.checked_sub(1).filter(|p| *p > 0)
        );
        node.voice().send(Command::Volume(seed_member(9), percent));
        let refuses = async { while node.barrier().await.is_ok() {} };
        tokio::select! {
            biased;
            stopped = node.stop() => stopped.unwrap(),
            () = refuses => {}
        }
        node.stop().await.unwrap();
        node.shutdown().await.unwrap();
    }
}

/// Paints big pictures as fast as they are taken. Its decoder stands still
/// until it is told to go on.
struct Stuck {
    decodes: watch::Sender<bool>,
    painted: watch::Sender<usize>,
}

const BIG: usize = 200_000;

impl Screen for Stuck {
    fn share(&self, mut demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        let painted = self.painted.clone();
        Handle::current().spawn(async move {
            let (width, height) = (1280, 720);
            let mut next = Captured::Opened { width, height };
            let mut groups = 0;
            while out.send(next).await.is_ok() {
                let wanted = demand.wait_for(|demand| demand.quality.is_some()).await;
                let Ok(wanted) = wanted.map(|demand| *demand) else {
                    return;
                };
                let starts_group = groups != wanted.groups || painted.borrow().is_multiple_of(20);
                groups = wanted.groups;
                painted.send_modify(|painted| *painted += 1);
                next = Captured::Picture(Picture {
                    at: Duration::ZERO,
                    starts_group,
                    data: vec![7; BIG].into(),
                });
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
    }

    fn show(
        &self,
        mut pictures: mpsc::Receiver<Picture>,
        _: Arc<Feed>,
        out: mpsc::Sender<Decoded>,
    ) {
        let mut decodes = self.decodes.subscribe();
        Handle::current().spawn(async move {
            decodes.wait_for(|decodes| *decodes).await.unwrap();
            while pictures.recv().await.is_some() {
                if out.send(Decoded::Shown).await.is_err() {
                    return;
                }
            }
        });
    }
}

/// Waits until the other one in my place shows this.
async fn sees(node: &Node, chat: AudienceId, what: impl Fn(&Person) -> bool) -> Person {
    let mut view = node.voice().view();
    let view = view.wait_for(|view| {
        let people = view.places.get(&chat.into());
        view.mine.is_some() && people.is_some_and(|people| people.iter().any(&what))
    });
    view.await.unwrap().places[&chat.into()][0].clone()
}

/// iroh closes it for good when one of its tasks panics.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_endpoint_ends_voice_until_a_later_join() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let [a, b] = two(dir.path(), chat, Arc::new(lalia_screen::NoScreen)).await;
    for node in [&a, &b] {
        node.voice().send(Command::Join(chat.into()));
    }
    for node in [&a, &b] {
        sees(node, chat, |_| true).await;
    }
    let [mut mine, mut theirs] = [&a, &b].map(|node| node.voice().view());
    assert_eq!(mine.borrow().notice, None);
    a.endpoint().close().await;
    // Whoever is seen after this is seen through the new endpoint.
    let alone = |view: &Arc<View>| view.places.is_empty();
    theirs.wait_for(alone).await.unwrap();
    let out = |view: &Arc<View>| view.mine.is_none() && alone(view);
    let told = mine.wait_for(out).await.unwrap().notice;
    assert!(matches!(told, Some((_, Notice::ConnectionLost))));

    a.voice().send(Command::Join(chat.into()));
    for node in [&a, &b] {
        sees(node, chat, |_| true).await;
    }
    for node in [&a, &b] {
        node.shutdown().await.unwrap();
    }
    // Our own stop is no lost connection.
    assert_eq!(mine.borrow().notice, told);
    assert_eq!(theirs.borrow().notice, None);
}

/// What lies unread on a connection counts against its window, which the
/// messages share. So nobody may wait for the decoder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decoder_that_stands_still_does_not_hold_back_messages() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let screen = Arc::new(Stuck {
        decodes: watch::Sender::new(false),
        painted: watch::Sender::default(),
    });
    let [a, b] = two(dir.path(), chat, screen.clone()).await;
    for node in [&a, &b] {
        node.voice().send(Command::Join(chat.into()));
    }
    sees(&b, chat, |_| true).await;
    a.voice().send(Command::Share);
    let offers = |person: &Person| person.shared.is_some();
    let sharing = sees(&b, chat, offers).await;
    let stream = (sharing.device, sharing.shared.unwrap().stream);
    b.voice().send(Command::Watch(stream));
    let tile = |tile| {
        move |person: &Person| {
            person
                .shared
                .as_ref()
                .is_some_and(|shared| shared.tile == tile)
        }
    };
    sees(&b, chat, tile(Tile::Watching(Pictures::Stalled))).await;
    // Four times what the connection may hold unread.
    let mut painted = screen.painted.subscribe();
    let enough = |painted: &usize| painted * BIG > 32 << 20;
    painted.wait_for(enough).await.unwrap();
    post(&a, chat, "from the first").await;
    post(&b, chat, "from the second").await;
    for node in [&a, &b] {
        shows(node, chat, &["from the first", "from the second"]).await;
    }

    screen.decodes.send_replace(true);
    sees(&b, chat, tile(Tile::Watching(Pictures::Playing))).await;
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

/// The device that a person leaves is out of the call before its clock is asked
/// or its answer counts, mostly. The place of the film must come along anyway.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_film_goes_along_to_my_other_device_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .device(2, 1, true)
        .audience(chat, AudienceKind::Channel, &[1])
        .sign();
    let nodes = linked(dir.path(), roster, Arc::new(lalia_screen::NoScreen)).await;
    let message = MessageRef {
        device: seed_dev(1),
        event_id: EventId::from_bytes([1; 16]),
    };
    let film = Some(FilmId {
        message,
        part: 0,
        file: None,
    });
    let room = Place {
        audience: chat,
        film,
    };
    nodes[0].voice().send(Command::Join(room));
    let mut view = nodes[0].voice().view();
    let first = view.wait_for(|v| v.mine.is_some()).await.unwrap().clone();
    let press = Press {
        playing: true,
        position_ms: 5_000,
        at_us: 0,
        speed_milli: 1500,
    };
    let number = first.mine.as_ref().unwrap().number;
    nodes[0].voice().send(Command::Press(number, press));
    // Without its speaker a device leaves.
    let mut speakers = [None, None];
    for round in 0..20 {
        let [here, there] = [round % 2, (round + 1) % 2].map(|i| &nodes[i]);
        let mut view = here.voice().view();
        let number = view.borrow().mine.as_ref().unwrap().number;
        // Said after the place of the film, so that is known there as well.
        here.voice().send(Command::Sign(number, Some(Sign::Paused)));
        let mut other = there.voice().view();
        let said = |person: &Person| person.sign == Some(Sign::Paused);
        let told = |v: &Arc<View>| v.places.get(&room).is_some_and(|all| all.iter().any(said));
        other.wait_for(told).await.unwrap();

        there.voice().send(Command::Join(room));
        view.wait_for(|v| v.mine.is_none()).await.unwrap();
        let settled = |v: &Arc<View>| {
            let film = v.mine.as_ref().and_then(|mine| mine.film);
            film.is_some_and(|film| film.waits.is_none())
        };
        let alone = |v: &Arc<View>| v.places.get(&room).is_none_or(Vec::is_empty);
        let joined = other.wait_for(|v| v.mine.is_some()).await.unwrap();
        let number = joined.mine.as_ref().unwrap().number;
        drop(joined);
        // Its speaker counts the seconds after which it would begin anew.
        let lines = there.voice().take_lines(number).unwrap();
        let speaker = speakers[(round + 1) % 2].insert(Worker::start(lines, Route::ListenOnly));
        let second = Duration::from_secs(1);
        let mut seconds = interval_at(Instant::now() + second, second);
        let view = loop {
            tokio::select! {
                view = other.wait_for(|v| settled(v) && alone(v)) => break view.unwrap().clone(),
                _ = seconds.tick() => speaker.act(Act::Second).await,
            }
        };
        let step = view.mine.as_ref().unwrap().film.unwrap().step;
        assert_eq!(
            (step.count, step.playing, step.position_ms, step.speed_milli),
            // The press that starts a film counts 2.
            (2, true, 5_000, Some(1500)),
            "move {round} lost the place"
        );
    }
    for node in &nodes {
        node.shutdown().await.unwrap();
    }
}

/// Both the node and a call of the app wait for the lock here. If packets
/// were read on a thread of either, connections would time out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn packets_do_not_wait_for_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .sign();
    let reach = Reach::Local {
        port: Some(0),
        peers: Vec::new(),
    };
    let app = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let path = dir.path().to_owned();
    let node = app.spawn(async move { open(&path, 1, reach, roster).await });
    let node = node.await.unwrap();
    let limit = QuicTransportConfig::builder()
        .max_idle_timeout(Some(VarInt::from_u32(5_000).into()))
        .build();
    let caller = Endpoint::builder(presets::Minimal)
        .transport_config(limit)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .secret_key(SecretKey::from_bytes(&[9; 32]))
        .bind()
        .await
        .unwrap();
    let [addr] = node.endpoint().bound_sockets()[..] else {
        panic!("one address")
    };
    let addr = EndpointAddr::new(node.endpoint().id()).with_ip_addr(addr);
    let (locked, ready) = tokio::sync::oneshot::channel();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let held = node.clone();
    let commit = std::thread::spawn(move || {
        held.while_locked(|| {
            locked.send(()).unwrap();
            wait.recv().ok();
        });
    });
    ready.await.unwrap();
    let (waiting, ready) = tokio::sync::oneshot::channel();
    let asked = node.clone();
    let call = app.spawn(async move {
        waiting.send(()).unwrap();
        asked.while_locked(|| {});
    });
    ready.await.unwrap();
    let mut calls = Vec::new();
    let mut missed = None;
    for _ in 0..4 {
        match caller
            .connect(addr.clone(), lalia_node::link_io::ALPN)
            .await
        {
            Ok(call) => calls.push(call),
            Err(error) => missed = Some(error),
        }
    }
    drop(done);
    commit.join().unwrap();
    call.await.unwrap();
    assert!(missed.is_none(), "after {} calls: {missed:?}", calls.len());
    caller.close().await;
    node.shutdown().await.unwrap();
    app.shutdown_background();
}
