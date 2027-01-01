//! One member shares with six others. The two real forwarder processes
//! can die without taking a node down. No camera, desktop or sound device.
#[path = "../../node/tests/support/relay_server.rs"]
#[allow(dead_code)]
mod relay_server;
#[path = "../../test_common.rs"]
#[allow(dead_code)]
mod test_common;
#[path = "../../node/tests/support/voice_recorder.rs"]
#[allow(dead_code)]
mod voice_recorder;
#[path = "../../node/tests/support/voice_worker.rs"]
#[allow(dead_code)]
mod voice_worker;

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::time::Duration;

use iroh::{Endpoint, EndpointId, RelayMode, SecretKey, endpoint::presets};
use lalia_node::sync::{
    Node, Setup,
    profile::{Member, Opening, Reach, Relays, Writer, endpoint_builder},
};
use lalia_node::voice::{App, Command, Trial};
use lalia_node::{CoreConfig, Entropy, LinkClock, SystemClock, builtin_features};
use lalia_proto::ids::NetworkId;
use lalia_proto::live::forward::{ALPN, Carries, Status, Tells};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::wire::SignedEnvelope;
use lalia_screen::{Captured, Decoded, Demand, Feed, Picture, Screen};
use lalia_voice::wire::Route;
use test_common::*;
use tokio::sync::{mpsc, watch};
use voice_recorder::Recorder;
use voice_worker::Worker;

type Address = (EndpointId, SocketAddr);
struct Server(Child, Address);

impl Server {
    fn start(dir: &Path, seed: u8, port: u16) -> Self {
        Self::launch(dir, seed, port, false).0
    }

    fn launch(dir: &Path, seed: u8, port: u16, dual: bool) -> (Self, Option<Address>) {
        let key = dir.join(format!("server-{seed}"));
        std::fs::write(&key, [seed; 32]).unwrap();
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_lalia-forward"))
            .arg(if dual {
                "--loopback-dual"
            } else {
                "--loopback"
            })
            .arg(port.to_string())
            .arg(key)
            .args((1..=10).map(|i| SecretKey::from_bytes(&[i; 32]).public().to_string()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let mut fields = line.split_whitespace();
        let id = fields.next().expect("forwarder ready").parse().unwrap();
        let mut address = || {
            let addr: SocketAddr = fields.next().unwrap().parse().unwrap();
            assert!(addr.ip().is_loopback());
            (id, addr)
        };
        (Self(child, address()), dual.then(address))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

struct Display {
    seen: watch::Sender<u64>,
    paused: watch::Receiver<bool>,
}

impl Screen for Display {
    fn share(&self, mut demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        tokio::spawn(async move {
            if out
                .send(Captured::Opened {
                    width: 1280,
                    height: 720,
                })
                .await
                .is_err()
            {
                return;
            }
            let mut clock = tokio::time::interval(Duration::from_millis(20));
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut group = None;
            let mut first = 0;
            for i in 1u64.. {
                clock.tick().await;
                let Ok(now) = demand.wait_for(|w| w.quality.is_some()).await.map(|w| *w) else {
                    break;
                };
                let starts_group = group != Some(now.groups) || i - first >= 100;
                if starts_group {
                    first = i;
                    group = Some(now.groups);
                }
                let data = i.to_be_bytes().repeat(1250);
                let picture = Picture {
                    at: Duration::from_millis(i * 20),
                    starts_group,
                    data: data.into(),
                };
                if out.send(Captured::Picture(picture)).await.is_err() {
                    break;
                }
            }
        });
    }
    fn show(
        &self,
        mut pictures: mpsc::Receiver<Picture>,
        _: Arc<Feed>,
        out: mpsc::Sender<Decoded>,
    ) {
        let seen = self.seen.clone();
        let mut paused = self.paused.clone();
        tokio::spawn(async move {
            let mut previous = 0;
            while let Some(picture) = pictures.recv().await {
                if paused.wait_for(|p| !*p).await.is_err() {
                    break;
                }
                let number = u64::from_be_bytes(picture.data[..8].try_into().unwrap());
                assert!(number > previous);
                assert!(picture.starts_group || number == previous + 1);
                assert_eq!(picture.data, number.to_be_bytes().repeat(1250));
                previous = number;
                seen.send_replace(number);
                if out.send(Decoded::Shown).await.is_err() {
                    break;
                }
            }
        });
    }
}

struct Peer {
    node: Arc<Node>,
    trial: watch::Receiver<Trial>,
    display: watch::Receiver<u64>,
    pause: watch::Sender<bool>,
    worker: Worker,
}

fn roster(network: NetworkId, devices: &[u8]) -> SignedEnvelope {
    let chat = seed_aud(1);
    let mut builder = TestRosterBuilder::new(network, 250).version(1);
    for &i in devices {
        let role = if i == 1 { Role::Founder } else { Role::Member };
        builder = builder.member(i, role, true).device(i, i, true);
    }
    builder
        .audience(chat, AudienceKind::Channel, devices)
        .sign()
}

async fn peers<const N: usize>(
    dir: &Path,
    servers: [Address; 2],
    legacy: Option<u8>,
    speakers: u8,
) -> Vec<Peer> {
    let network = NetworkId::from_bytes([7; 32]);
    let devices: [u8; N] = std::array::from_fn(|i| u8::try_from(i + 1).unwrap());
    let roster = roster(network, &devices);
    let mut peers = Vec::new();
    for seed in devices {
        let member = Member {
            network,
            service: seed_dev(250),
            signing: seed_sk(seed),
            encryption: seed_enc(seed),
        };
        let writer = Writer::acquire(&dir.join(format!("{seed}.sqlite3"))).unwrap();
        let reach = Reach::Local {
            port: Some(0),
            peers: Vec::new(),
        };
        let (seen, display) = watch::channel(0);
        let (pause, paused) = watch::channel(false);
        let node = member
            .open(
                writer,
                reach,
                Some(roster.clone().into()),
                Arc::new(lalia_node::SystemClock),
                Arc::new(Display { seen, paused }),
                Opening::Peer,
            )
            .await
            .unwrap();
        peers.push(
            join(
                node,
                display,
                pause,
                (legacy != Some(seed)).then_some(servers),
                seed <= speakers,
            )
            .await,
        );
    }
    // Tell each device the exact address for each peer. With a list of
    // unlabelled ports a dial has to try every other device in the call.
    for peer in &peers {
        let endpoint = peer.node.endpoint();
        let addr = iroh::EndpointAddr::new(endpoint.id()).with_ip_addr(endpoint.bound_sockets()[0]);
        for other in &peers {
            if peer.node.device_id() != other.node.device_id() {
                other.node.add_address(addr.clone()).unwrap();
            }
        }
    }
    peers
}

async fn join(
    node: Arc<Node>,
    display: watch::Receiver<u64>,
    pause: watch::Sender<bool>,
    servers: Option<[Address; 2]>,
    speaks: bool,
) -> Peer {
    let voice = node.voice();
    let trial = if let Some(servers) = servers {
        node.forward_on_loopback(servers, 0)
    } else {
        // Behave like an older viewer without the forwarding fields.
        watch::channel(Trial::default()).1
    };
    if speaks {
        voice.send(Command::Way(lalia_node::voice::Way::Open));
    }
    voice.send(Command::Join(seed_aud(1).into()));
    let mut view = voice.view();
    let join = view
        .wait_for(|v| v.mine.is_some())
        .await
        .unwrap()
        .mine
        .as_ref()
        .unwrap()
        .number;
    let route = if speaks {
        Route::Duplex
    } else {
        Route::ListenOnly
    };
    let worker = Worker::start(voice.take_lines(join).unwrap(), route);
    Peer {
        node,
        trial,
        display,
        pause,
        worker,
    }
}

async fn both_speak(all: &mut [Peer], sequence: u32) {
    for (i, p) in all[..2].iter_mut().enumerate() {
        let at = p.node.voice().micros();
        let bytes = vec![u8::try_from(i + 1).unwrap(); 80];
        p.worker
            .act(voice_worker::Act::Speak(sequence, bytes, at))
            .await;
    }
    for (i, p) in all.iter_mut().enumerate() {
        for speaker in [1, 2] {
            if i + 1 != usize::from(speaker) {
                p.worker
                    .heard
                    .wait_for(|h| {
                        h.played.iter().any(|(from, _, _, n, bytes)| {
                            from == seed_dev(speaker).as_bytes()
                                && *n == sequence
                                && bytes == &[speaker; 80]
                        })
                    })
                    .await
                    .unwrap();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_speakers_share_a_connection_with_pictures_and_one_old_listener() {
    let dir = tempfile::tempdir().unwrap();
    let first = Server::start(dir.path(), 101, 0);
    let other = Server::start(dir.path(), 102, 0);
    let mut all = peers::<10>(dir.path(), [first.1, other.1], Some(10), 2).await;
    let mut first_process = Some(first);
    all[9]
        .node
        .voice()
        .view()
        .wait_for(|v| {
            v.places.get(&seed_aud(1).into()).is_some_and(|people| {
                [1, 2]
                    .iter()
                    .all(|&seed| people.iter().any(|p| p.device == seed_dev(seed)))
            })
        })
        .await
        .unwrap();
    let (giver, watchers) = all.split_first_mut().unwrap();
    share(giver, &watchers[..3]).await;
    for p in &mut all[..2] {
        p.worker.heard.wait_for(|h| h.mic.is_some()).await.unwrap();
        p.worker
            .act(voice_worker::Act::Mic(lalia_voice::wire::Microphone::Runs))
            .await;
    }
    for server in [0, 1] {
        if server == 1 {
            drop(first_process.take());
        }
        all[0]
            .trial
            .wait_for(|t| t.server == Some(server) && t.flowing == 3 && t.links == 0)
            .await
            .unwrap();
        // Pictures can switch while the idle voices are still paired on
        // the old server. Wait for both directions on the new one.
        let index = usize::from(server);
        for (i, p) in all[..9].iter_mut().enumerate() {
            let pairs = if i < 2 { (1, 8) } else { (2, 0) };
            p.trial
                .wait_for(|t| (t.voices[index].0, t.voices[index].1) == pairs)
                .await
                .unwrap();
        }
        eprintln!("server {server}: both voice uploads paired, three picture viewers");
        let sequence = 1 + u32::from(server) * 100;
        both_speak(&mut all, sequence).await;
        for p in &mut all[..2] {
            p.trial.wait_for(|t| t.voices[index].2 == 8).await.unwrap();
        }
        // A 400 ms pause between the two words of the test utterance.
        let mut words = tokio::time::interval(Duration::from_millis(400));
        words.tick().await;
        words.tick().await;
        both_speak(&mut all, sequence + 20).await;
        for p in &all[..2] {
            let t = p.trial.borrow();
            assert_eq!(t.voice_server, Some(server));
            assert_eq!(t.voice_links, 1);
        }
        eprintln!(
            "server {server}: both words at every worker; only the old listener remains on Links"
        );
    }
    // Drop the last Link-only listener. Neither the pictures nor either
    // speaker now needs a Link copy, but downloads still yield to the call.
    let (old, capable) = all.split_last_mut().unwrap();
    old.node.voice().send(Command::Leave);
    old.node.files_heard_call(false).await.unwrap();
    for speaker in &capable[..2] {
        speaker
            .node
            .voice()
            .view()
            .wait_for(|v| {
                v.places
                    .get(&seed_aud(1).into())
                    .is_some_and(|people| people.iter().all(|p| p.device != seed_dev(10)))
            })
            .await
            .unwrap();
    }
    both_speak(capable, 122).await;
    for peer in &mut *capable {
        peer.trial
            .wait_for(|t| t.voice_links == 0 && t.links == 0)
            .await
            .unwrap();
        peer.node.files_heard_call(true).await.unwrap();
    }
    assert_eq!(capable[0].trial.borrow().flowing, 3);
    for peer in capable {
        peer.node.voice().send(Command::Leave);
        peer.node.files_heard_call(false).await.unwrap();
    }
    eprintln!("files yielded throughout the forwarded call and resumed on leave");
    for p in all {
        p.node.shutdown().await.unwrap();
    }
}

async fn delivered(
    giver: &mut Peer,
    watchers: &mut [Peer],
    server: u8,
    recorder: &Recorder,
    word: u32,
) {
    loop {
        let state = giver.trial.borrow_and_update().clone();
        eprintln!("giver: {state:?}");
        if state.server == Some(server) && state.links == 0 && state.flowing == watchers.len() {
            break;
        }
        giver.trial.changed().await.unwrap();
    }
    let before: Vec<_> = watchers
        .iter()
        .map(|p| (*p.display.borrow(), p.trial.borrow().clone()))
        .collect();
    recorder.word.send_replace(Some(word));
    for (peer, (last, trial)) in watchers.iter_mut().zip(before) {
        peer.trial
            .wait_for(|t| t.received > trial.received && t.sound > trial.sound)
            .await
            .unwrap();
        peer.worker
            .heard
            .wait_for(|h| h.word == Some(word))
            .await
            .unwrap();
        peer.display.wait_for(|n| *n > last + 1).await.unwrap();
    }
    let state = giver.trial.borrow();
    assert_eq!(state.server, Some(server));
    assert_eq!((state.flowing, state.links), (watchers.len(), 0));
    eprintln!(
        "server {server}: {} viewers, authenticated pictures and app word {word}, no Link copies",
        state.flowing
    );
}

async fn share(giver: &Peer, watchers: &[Peer]) -> u64 {
    let place = seed_aud(1).into();
    giver.node.voice().send(Command::Share);
    let mut shared = None;
    for (index, peer) in watchers.iter().enumerate() {
        let offer = |v: &lalia_node::voice::View| {
            v.places
                .get(&place)?
                .iter()
                .find(|p| p.device == seed_dev(1))?
                .shared
                .clone()
        };
        let mut view = peer.node.voice().view();
        let stream = offer(&view.wait_for(|v| offer(v).is_some()).await.unwrap())
            .unwrap()
            .stream;
        assert_eq!(*shared.get_or_insert(stream), stream);
        peer.node
            .voice()
            .send(Command::Watch((seed_dev(1), stream)));
        if index == 0 {
            // Start on the Link. The others now arrive together.
            peer.display.clone().wait_for(|&n| n > 0).await.unwrap();
        }
    }
    eprintln!("{} watches requested", watchers.len());
    shared.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn six_viewers_follow_a_share_across_two_server_deaths() {
    let dir = tempfile::tempdir().unwrap();
    let first = Server::start(dir.path(), 101, 0);
    let other = Server::start(dir.path(), 102, 0);
    let addresses = [first.1, other.1];
    let mut all = peers::<7>(dir.path(), addresses, None, 0).await;
    let (giver, watchers) = all.split_first_mut().unwrap();
    let stream = share(giver, watchers).await;
    let voice = giver.node.voice();
    voice.send(Command::ShareSound(
        Some(App {
            name: "Trial".into(),
            program: "trial".into(),
        }),
        None,
    ));
    let sound =
        |v: &lalia_node::voice::View| Some(v.mine.as_ref()?.share.as_ref()?.sound.as_ref()?.number);
    let mut view = voice.view();
    let number = sound(&view.wait_for(|v| sound(v).is_some()).await.unwrap()).unwrap();
    let recorder = Recorder::start(number, voice.take_recording(number).unwrap());
    delivered(giver, watchers, 0, &recorder, 1).await;
    // Leaving revokes both keys. The five continuing viewers stay on
    // the server, and the one who left gets neither track.
    let (away, remaining) = watchers.split_last_mut().unwrap();
    away.node.voice().send(Command::StopWatching);
    away.node.voice().clicks_heard().await.unwrap();
    let stopped = away.trial.borrow().clone();
    delivered(giver, remaining, 0, &recorder, 2).await;
    assert_eq!(*away.trial.borrow(), stopped);
    away.node
        .voice()
        .send(Command::Watch((seed_dev(1), stream)));
    delivered(giver, watchers, 0, &recorder, 3).await;
    drop(first);
    delivered(giver, watchers, 1, &recorder, 4).await;
    let restarted = Server::start(dir.path(), 101, addresses[0].1.port());
    assert_eq!(restarted.1, addresses[0]);
    drop(other);
    delivered(giver, watchers, 0, &recorder, 5).await;
    giver.node.voice().send(Command::StopShare);
    giver
        .trial
        .wait_for(|t| t.server.is_none() && t.flowing == 0 && t.links == 0)
        .await
        .unwrap();
    for peer in all {
        peer.node.shutdown().await.unwrap();
    }
}

/// A live connection and positive control reports, with no media at all.
/// Even the first picture must make it through before a Link can retire.
async fn silent(endpoint: Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(async move {
            let Ok(socket) = incoming.await else { return };
            let Ok((mut reply, mut input)) = socket.accept_bi().await else {
                return;
            };
            while let Ok(body) = lalia_forward::control(&mut input).await {
                let (number, tells) = Tells::decode(&body).unwrap();
                let report = Carries {
                    number,
                    gives: tells
                        .gives
                        .into_iter()
                        .map(|(route, people)| {
                            (
                                route,
                                people.into_iter().map(|d| (d, Status::Flows)).collect(),
                            )
                        })
                        .collect(),
                    takes: tells
                        .takes
                        .into_iter()
                        .map(|s| (s, Status::Flows))
                        .collect(),
                };
                if reply.write_all(&report.encode().unwrap()).await.is_err() {
                    break;
                }
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_server_a_stalled_decoder_and_a_link_only_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let first = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap();
    let address = (first.id(), first.bound_sockets()[0]);
    let listening = tokio::spawn(silent(first.clone()));
    let other = Server::start(dir.path(), 102, 0);
    let mut all = peers::<7>(dir.path(), [address, other.1], Some(2), 0).await;
    let (giver, watchers) = all.split_first_mut().unwrap();
    watchers.last().unwrap().pause.send_replace(true);
    share(giver, watchers).await;
    giver
        .trial
        .wait_for(|t| t.server == Some(0) && t.links == 3 && t.flowing == 5)
        .await
        .unwrap();
    let (old, capable) = watchers.split_first_mut().unwrap();
    old.display.wait_for(|&n| n > 0).await.unwrap();
    assert!(capable.iter().all(|p| p.trial.borrow().received == 0));
    let (slow, healthy) = capable.split_last_mut().unwrap();
    giver
        .trial
        .wait_for(|t| t.server == Some(1) && t.links == 1 && t.flowing == 5)
        .await
        .unwrap();
    let before = *old.display.borrow();
    // More than the entire decoder queue passes while one decoder is stuck.
    for peer in healthy {
        peer.display.wait_for(|&n| n > before + 60).await.unwrap();
        assert!(peer.trial.borrow().received > 0);
    }
    old.display.wait_for(|&n| n > before + 60).await.unwrap();
    assert_eq!(*slow.display.borrow(), 0);
    slow.pause.send_replace(false);
    slow.display.wait_for(|&n| n > before + 60).await.unwrap();
    assert_eq!(giver.trial.borrow().links, 1);
    eprintln!("silent server replaced; four healthy, one resumed, one Link-only");
    for peer in all {
        peer.node.shutdown().await.unwrap();
    }
    first.close().await;
    listening.await.unwrap();
}

struct Clock(tokio::time::Instant);

impl LinkClock for Clock {
    fn now(&self) -> u64 {
        self.0.elapsed().as_millis().try_into().unwrap()
    }
    fn until(&self, due: u64) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep_until(
            self.0 + Duration::from_millis(due),
        ))
    }
    fn jitter(&self) -> u8 {
        0
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handshake_alone_cannot_move_pictures_off_the_links() {
    let dir = tempfile::tempdir().unwrap();
    let unready = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap();
    let addr = (unready.id(), unready.bound_sockets()[0]);
    let other = Server::start(dir.path(), 102, 0);
    let mut all = peers::<3>(dir.path(), [addr, other.1], None, 0).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let socket = unready.accept().await.unwrap().await.unwrap();
        let (reply, mut input) = socket.accept_bi().await.unwrap();
        let (number, tells) =
            Tells::decode(&lalia_forward::control(&mut input).await.unwrap()).unwrap();
        assert_eq!((number, tells), (1, Tells::default()));
        held.push((socket, reply, input));
    }
    let (giver, watchers) = all.split_first_mut().unwrap();
    share(giver, watchers).await;
    for peer in &mut *watchers {
        peer.display.wait_for(|&n| n > 5).await.unwrap();
    }
    let before = giver.trial.borrow().clone();
    assert_eq!((before.server, before.links), (None, 2));
    for (socket, _, _) in held {
        socket.close(1u32.into(), b"not admitted");
    }
    giver
        .trial
        .wait_for(|t| t.server == Some(1) && t.links == 0 && t.flowing == 2)
        .await
        .unwrap();
    for peer in all {
        peer.node.shutdown().await.unwrap();
    }
    unready.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_only_viewer_and_a_direct_one_watch_beside_forwarded_viewers() {
    relay_viewers(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_without_udp_keep_sharing_over_the_operator_relay() {
    relay_viewers(true).await;
}

async fn relay_viewers(no_udp: bool) {
    use relay_server::{Mode, Relay};
    let dir = tempfile::tempdir().unwrap();
    // First server agrees to all pairs but sends no media. The Link
    // must keep delivering until the other server actually delivers.
    let first = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind_addr((Ipv6Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap();
    let listening = tokio::spawn(silent(first.clone()));
    let (other, six) = Server::launch(dir.path(), 102, 0, true);
    let relay = Relay::start(Mode::Works).await;
    let down = Relay::start(Mode::Down).await;
    let network = NetworkId::from_bytes([7; 32]);
    // The giver has only IPv4. Viewer 4 has only IPv6; TCP to the
    // operator relay and UDP to the two servers are both possible.
    let devices: &[u8] = if no_udp { &[1, 2] } else { &[1, 4, 2, 3, 5] };
    let roster = roster(network, devices);
    let mut all = Vec::new();
    for &seed in devices {
        let relays = Relays::new([relay.url.clone(), down.url.clone()], Vec::new());
        let mut builder = endpoint_builder(Some(&relays))
            .clear_ip_transports()
            .secret_key(SecretKey::from_bytes(&[seed; 32]));
        if seed == 4 {
            builder = builder.bind_addr((Ipv6Addr::LOCALHOST, 0)).unwrap();
        } else if seed != 2 && !no_udp {
            builder = builder.bind_addr((Ipv4Addr::LOCALHOST, 0)).unwrap();
        }
        let endpoint = builder.bind().await.unwrap();
        let (seen, display) = watch::channel(0);
        let (pause, paused) = watch::channel(false);
        let setup = Setup {
            network,
            service: seed_dev(250),
            signing: seed_sk(seed),
            encryption: Some(seed_enc(seed)),
            store: CoreConfig::memory(builtin_features()),
            limits: Default::default(),
            transport: Arc::new(endpoint.clone()),
            endpoint,
            clock: Arc::new(SystemClock),
            deadlines: Arc::new(Clock(tokio::time::Instant::now())),
            screen: Arc::new(Display { seen, paused }),
            entropy: Entropy::system(),
        };
        let node = Node::open_with_relays(setup, relays).await.unwrap();
        node.apply_roster(roster.clone()).await.unwrap();
        let servers = (no_udp || !matches!(seed, 2 | 3)).then(|| {
            let ipv6 = seed == 4;
            let addr = first
                .bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv6() == ipv6)
                .unwrap();
            [
                (first.id(), addr),
                if ipv6 { six.unwrap() } else { other.1 },
            ]
        });
        all.push(join(node, display, pause, servers, false).await);
    }
    let (giver, watchers) = all.split_first_mut().unwrap();
    for peer in &*watchers {
        let endpoint = peer.node.endpoint();
        if let Some(&addr) = endpoint.bound_sockets().first().filter(|a| a.is_ipv4()) {
            giver
                .node
                .add_address(iroh::EndpointAddr::new(endpoint.id()).with_ip_addr(addr))
                .unwrap();
        }
    }
    share(giver, watchers).await;
    if no_udp {
        let before = relay.forwarded();
        let peer = &mut watchers[0];
        let previous = *peer.display.borrow();
        peer.display.wait_for(|&n| n > previous + 10).await.unwrap();
        assert!(relay.forwarded() > before);
        assert!(giver.node.endpoint().bound_sockets().is_empty());
        assert!(peer.node.endpoint().bound_sockets().is_empty());
        assert_eq!(giver.trial.borrow().links, 1);
        assert_eq!(peer.trial.borrow().received, 0);
        for peer in all {
            peer.node.shutdown().await.unwrap();
        }
        first.close().await;
        listening.await.unwrap();
        return;
    }
    giver
        .trial
        .wait_for(|t| t.server == Some(0) && t.links == 3 && t.flowing == 2)
        .await
        .unwrap();
    let mut view = giver.node.voice().view();
    let place = seed_aud(1).into();
    view.wait_for(|v| {
        v.places.get(&place).is_some_and(|people| {
            people.iter().any(|p| p.device == seed_dev(2) && p.relayed)
                && people.iter().any(|p| p.device == seed_dev(3) && !p.relayed)
                && people.iter().any(|p| p.device == seed_dev(4) && p.relayed)
        })
    })
    .await
    .unwrap();
    let offsite = &mut watchers[0];
    let previous = *offsite.display.borrow();
    offsite
        .display
        .wait_for(|&n| n > previous + 5)
        .await
        .unwrap();
    assert_eq!(offsite.trial.borrow().received, 0);
    giver
        .trial
        .wait_for(|t| t.server == Some(1) && t.links == 2 && t.flowing == 2)
        .await
        .unwrap();
    let before = relay.forwarded();
    for peer in &mut *watchers {
        let previous = *peer.display.borrow();
        peer.display.wait_for(|&n| n > previous + 5).await.unwrap();
        if [seed_dev(4), seed_dev(5)].contains(&peer.node.device_id()) {
            assert!(peer.trial.borrow().received > 0);
        }
    }
    assert!(relay.forwarded() > before);
    // Keep one spare Link place, and remove both servers. Viewer 4
    // must resume over the operator while the two old viewers stay.
    watchers[3].node.voice().send(Command::StopWatching);
    giver
        .trial
        .wait_for(|t| t.flowing == 1 && t.links == 2)
        .await
        .unwrap();
    first.close().await;
    listening.await.unwrap();
    drop(other);
    giver
        .trial
        .wait_for(|t| t.flowing == 0 && t.links == 3)
        .await
        .unwrap();
    let offsite = &mut watchers[0];
    let previous = *offsite.display.borrow();
    let opened = offsite.trial.borrow().received;
    offsite
        .display
        .wait_for(|&n| n > previous + 10)
        .await
        .unwrap();
    assert_eq!(offsite.trial.borrow().received, opened);
    eprintln!("IPv6 viewer of IPv4 giver: operator relay, forwarder, operator relay");
    for peer in all {
        peer.node.shutdown().await.unwrap();
    }
}
