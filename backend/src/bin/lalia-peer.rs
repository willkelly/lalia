//! Network profiles and explicitly paired development peers. The local
//! client cannot inject incoming messages or receipts into either driver.

#[path = "lalia-peer/account.rs"]
mod account;
#[path = "lalia-peer/cinema.rs"]
mod cinema;
#[path = "lalia-peer/downloads.rs"]
mod downloads;
#[path = "lalia-peer/handoff.rs"]
mod handoff;
#[path = "lalia-peer/invite.rs"]
mod invite;
#[path = "lalia-peer/library.rs"]
mod library;
#[path = "lalia-peer/network.rs"]
mod network;
#[path = "lalia-peer/publications.rs"]
mod publications;
#[path = "lalia-peer/recorder.rs"]
mod recorder;
#[path = "lalia-peer/recovery.rs"]
mod recovery;
#[path = "lalia-peer/references.rs"]
mod references;
#[path = "lalia-peer/registration.rs"]
mod registration;
#[path = "lalia-peer/safe.rs"]
mod safe;
#[path = "lalia-peer/sharing.rs"]
mod sharing;

use std::{
    env, fs,
    io::{self, Read, Write},
    net::SocketAddr,
    path::Path,
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr, Watcher,
    endpoint::{Connection, ConnectionError, IncomingAddr, presets},
};
use lalia::route::{Boot, Effect, Event as Signal, Route};
use lalia::watch::Reset;
use lalia::{Ack, Chat, Input, Peer, Send, blob_transport, driver::Driver, files, transport};
use serde::Deserialize;
use sharing::Sharing;
use tokio::{
    io::BufReader,
    sync::{mpsc, oneshot},
    task::{JoinSet, block_in_place},
};
use zeroize::Zeroizing;

#[derive(Deserialize, serde::Serialize)]
struct Pair {
    bind: Option<SocketAddr>,
    remote: EndpointId,
    address: Option<SocketAddr>,
    #[serde(default)]
    addresses: Vec<SocketAddr>,
    relay: Option<RelayUrl>,
    registration_origin: Option<String>,
    chats: Option<Vec<Chat>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    recorder: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    trust_recorder: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    file_recorder: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    trust_file_recorder: bool,
}

impl Pair {
    fn direct(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.address
            .into_iter()
            .chain(self.addresses.iter().copied())
    }

    fn validate(&self, local: EndpointId) -> Result<(), &'static str> {
        if local == self.remote {
            return Err("choose a different remote endpoint");
        }
        if self.direct().next().is_some() && self.bind.is_none() {
            return Err("direct addresses require bind in peer.json");
        }
        lalia::invitation::validate_routes(
            self.direct(),
            self.relay.as_ref(),
            self.registration_origin.as_deref(),
        )
    }

    fn relay_mode(&self) -> RelayMode {
        match &self.relay {
            Some(url) => RelayMode::custom([url.clone()]),
            None => RelayMode::Disabled,
        }
    }

    fn target(&self) -> EndpointAddr {
        let ips = self.direct().map(TransportAddr::Ip);
        let relay = self.relay.iter().cloned().map(TransportAddr::Relay);
        EndpointAddr::from_parts(self.remote, ips.chain(relay))
    }

    fn allows(&self, source: IncomingAddr) -> bool {
        match source {
            IncomingAddr::Ip(ip) => self.direct().any(|addr| addr == ip),
            IncomingAddr::Relay { url, endpoint_id } => {
                self.relay.as_ref() == Some(&url) && endpoint_id == self.remote
            }
            _ => false,
        }
    }
}

fn existing_identity(dir: &Path) -> io::Result<SecretKey> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(33));
    fs::File::open(dir.join("identity"))?
        .take(33)
        .read_to_end(&mut bytes)?;
    Ok(SecretKey::from_bytes(bytes.as_slice().try_into().map_err(
        |_| io::Error::other("expected a 32-byte Iroh identity"),
    )?))
}

use lalia::publication::{parent_dir, publish, stage};

fn install_identity(dir: &Path, key: &SecretKey) -> io::Result<()> {
    let path = dir.join("identity");
    let seed = Zeroizing::new(key.to_bytes());
    publish(&path, stage(&path, &seed[..])?)
}

fn identity(dir: &Path) -> io::Result<SecretKey> {
    match existing_identity(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            install_identity(dir, &key)?;
            Ok(key)
        }
        result => result,
    }
}

// Only the lower endpoint ID opens chat connections. The other endpoint
// announces its availability with a short authenticated connection so a
// restart is observable even if the last chat connection looks healthy.
const READY: &[u8] = b"lalia/ready";
const PAUSED: u32 = 1;

enum Event {
    Local(account::Local),
    Open(Connection, Boot, Mode),
    Signal(Signal),
    Message(usize, Packet, oneshot::Sender<Ack>),
    Blob(Connection),
    Files(files::Effects),
    Feedback(usize, handoff::Feedback),
    Replayed(usize),
    Watch(lalia::watch::Effects),
    Result(Input),
}

enum Outbound {
    Chat(Send),
    Control(Control, handoff::Attempt),
    Replayed,
}

struct Active {
    connection: Connection,
    tx: mpsc::UnboundedSender<Outbound>,
    mode: Mode,
}

impl Active {
    fn text_only(&self) -> bool {
        matches!(self.mode, Mode::Text { .. })
    }

    fn full(&self) -> Option<&mpsc::UnboundedSender<Outbound>> {
        (!self.text_only()).then_some(&self.tx)
    }
}

// Increase only on an incompatible full-protocol change. A peer's
// generation is advice about updates, never evidence of permissions.
const CHAT_GENERATION: u32 = transport::CHAT_GENERATION;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Full,
    Text { peer_generation: u32 },
}

impl Mode {
    async fn negotiate(connection: &Connection) -> Option<Self> {
        match connection.alpn() {
            transport::ALPN => Some(Self::Full),
            transport::TEXT_ALPN => {
                // A separate stream leaves the existing boot token intact.
                // Both peers write before reading, only after authentication.
                let mut send = connection.open_uni().await.ok()?;
                send.write_all(&CHAT_GENERATION.to_be_bytes()).await.ok()?;
                send.finish().ok()?;
                let mut recv = connection.accept_uni().await.ok()?;
                let bytes = recv.read_to_end(4).await.ok()?;
                let peer_generation = u32::from_be_bytes(bytes.try_into().ok()?);
                Some(Self::Text { peer_generation })
            }
            _ => None,
        }
    }

    fn decorate(self, view: &mut serde_json::Value) {
        if let Self::Text { peer_generation } = self {
            view["safe_mode"] = "text_only".into();
            // Offline watch normally offers to wake the dialer. This link
            // is already up, and cannot carry a watch negotiation.
            view["watch_can_retry"] = false.into();
            if let Some(controls) = view
                .get_mut("watch")
                .and_then(|watch| watch.get_mut("controls"))
                .and_then(serde_json::Value::as_array_mut)
            {
                controls.retain(|control| control != "retry");
            }
            match CHAT_GENERATION.cmp(&peer_generation) {
                std::cmp::Ordering::Less => view["update_needed"] = "local".into(),
                std::cmp::Ordering::Greater => view["update_needed"] = "remote".into(),
                std::cmp::Ordering::Equal => {}
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Incoming {
    Safe(safe::Wire),
    Ordinary {
        // A malformed signed wrapper must never fall through to a
        // permissive ordinary packet, even on a full route.
        #[serde(default, rename = "safe", deserialize_with = "reserved")]
        _reserved: (),
        #[serde(flatten)]
        packet: Packet,
    },
}

fn reserved<'de, D: serde::Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom("invalid Safe mode wrapper"))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Packet {
    #[serde(skip)]
    Safe(safe::Wire),
    Chat(lalia::Frame),
    Control(Control),
    Probe(cinema::Probe),
}

#[derive(Deserialize, serde::Serialize)]
#[serde(untagged)]
enum Control {
    File(sharing::Control),
    Publication(publications::Message),
}

fn protocols() -> Vec<Vec<u8>> {
    let mut protocols = transport::alpns();
    protocols.extend([READY.to_vec(), blob_transport::ALPN.to_vec()]);
    protocols
}

async fn identify(connection: &Connection, boot: Boot) -> io::Result<()> {
    let mut stream = connection.open_uni().await?;
    stream.write_all(&boot).await?;
    stream.finish()?;
    Ok(())
}

async fn read_boot(connection: &Connection) -> Option<Boot> {
    let mut stream = connection.accept_uni().await.ok()?;
    stream.read_to_end(16).await.ok()?.try_into().ok()
}

async fn dial(endpoint: Endpoint, target: EndpointAddr, boot: Boot, effect: Effect) -> Event {
    if effect == Effect::Announce {
        if let Ok(connection) = endpoint.connect(target, READY).await
            && identify(&connection, boot).await.is_ok()
        {
            connection.closed().await;
        }
        return Event::Signal(Signal::Announced);
    }
    if let Ok(connection) = transport::connect(&endpoint, target).await
        && let Some(peer) = read_boot(&connection).await
        && let Some(mode) = Mode::negotiate(&connection).await
    {
        return Event::Open(connection, peer, mode);
    }
    Event::Signal(Signal::DialFailed)
}

async fn listen(endpoint: Endpoint, pair: Pair, events: mpsc::Sender<Event>, boot: Boot) {
    let initiator = endpoint.id() < pair.remote;
    let mut addresses = endpoint.watch_addr();
    let mut previous = addresses.get();
    let mut relays = endpoint.home_relay_status();
    let mut handshakes = JoinSet::new();
    loop {
        let request = tokio::select! {
            _ = events.closed() => break,
            // A relay can reconnect without changing the endpoint's addresses.
            update = relays.updated(), if pair.relay.is_some() => {
                let Ok(status) = update else { break };
                if status.iter().any(|relay| relay.is_connected()) {
                    let _ = events.send(Event::Signal(Signal::NetworkChanged)).await;
                }
                continue;
            }
            update = addresses.updated() => {
                let Ok(address) = update else { break };
                if previous != address {
                    previous = address;
                    let _ = events.send(Event::Signal(Signal::NetworkChanged)).await;
                }
                continue;
            }
            Some(_) = handshakes.join_next(), if !handshakes.is_empty() => continue,
            request = endpoint.accept() => match request {
                Some(request) => request,
                None => break,
            }
        };
        // Route hints never replace the authenticated remote_id check below.
        if !pair.allows(request.remote_addr()) {
            // Iroh can send the same initial packet on multiple paths. Don't
            // refuse a dial racing a permitted path via an unlisted address.
            request.ignore();
            continue;
        }
        if handshakes.len() >= 8 {
            request.refuse();
            continue;
        }
        let events = events.clone();
        handshakes.spawn(async move {
            let Ok(connection) = request.await else {
                return;
            };
            if connection.remote_id() != pair.remote {
                return;
            }
            if connection.alpn() == blob_transport::ALPN {
                let _ = events.send(Event::Blob(connection)).await;
            } else if initiator && connection.alpn() == READY {
                if let Some(peer) = read_boot(&connection).await {
                    let _ = events.send(Event::Signal(Signal::Ready(peer))).await;
                }
                connection.close(0u32.into(), b"ready");
            } else if !initiator
                && transport::is_chat_alpn(connection.alpn())
                && identify(&connection, boot).await.is_ok()
                && let Some(mode) = Mode::negotiate(&connection).await
            {
                let _ = events.send(Event::Open(connection, boot, mode)).await;
            }
        });
    }
}

async fn session(
    connection: Connection,
    events: mpsc::Sender<Event>,
    mut queue: mpsc::UnboundedReceiver<Outbound>,
) {
    let id = connection.stable_id();
    let text_only = connection.alpn() == transport::TEXT_ALPN;
    let read = || async {
        loop {
            let result = transport::accept_message(&connection, |message| async {
                let message = match message {
                    Incoming::Safe(wire) => Packet::Safe(wire),
                    Incoming::Ordinary {
                        packet: Packet::Chat(lalia::Frame::Post(post)),
                        ..
                    } if post.chat == lalia_core::SAFE_CHAT => {
                        return Ack::Deferred {
                            reason: "signed Safe mode post required".into(),
                        };
                    }
                    Incoming::Ordinary { .. } if text_only => {
                        return Ack::Deferred {
                            reason: "text only".into(),
                        };
                    }
                    Incoming::Ordinary { packet, .. } => packet,
                };
                let (ack, result) = oneshot::channel();
                let _ = events.send(Event::Message(id, message, ack)).await;
                let response = result.await.unwrap_or_else(|_| Ack::Deferred {
                    reason: "session closed".into(),
                });
                peer_receipt(response, text_only)
            })
            .await;
            if result.is_err() && connection.close_reason().is_some() {
                break;
            }
        }
    };
    let write = async {
        // One stream at a time keeps replies behind their originals.
        while let Some(item) = queue.recv().await {
            // Fence the actual writer, including control packets. If a
            // stale batch ever disagrees with the negotiated route, end
            // the session: Closed requeues the interrupted attempts.
            if text_only && !matches!(&item, Outbound::Chat(send) if send.frame.is_plain_text()) {
                break;
            }
            let send = match item {
                Outbound::Chat(send) => send,
                Outbound::Control(control, attempt) => {
                    let response = transport::exchange(&connection, &control).await;
                    if response.is_err() && connection.close_reason().is_some() {
                        break;
                    }
                    if let Some(change) = attempt.finish(response.ok())
                        && events.send(Event::Feedback(id, change)).await.is_err()
                    {
                        break;
                    }
                    continue;
                }
                Outbound::Replayed => {
                    if events.send(Event::Replayed(id)).await.is_err() {
                        break;
                    }
                    continue;
                }
            };
            let result = if let Some(post) = send.post().filter(|p| p.chat == lalia_core::SAFE_CHAT)
            {
                let Some(wire) = safe::Wire::stored(post) else {
                    break;
                };
                transport::exchange(&connection, &wire).await
            } else {
                transport::exchange(&connection, &send.frame).await
            };
            let response = match result {
                Ok(ack) => Some(peer_receipt(ack, text_only)),
                // Closed requeues the batch. An isolated stream error on an
                // otherwise live connection leaves just this send uncertain.
                Err(_) if connection.close_reason().is_some() => break,
                Err(_) => None,
            };
            if events
                .send(Event::Result(Input::Handoff { send, response }))
                .await
                .is_err()
            {
                break;
            }
        }
    };
    tokio::select! {
        // One ordinary exchange and one independent parent recovery.
        // Crossed replies must not block the very replays that settle them.
        () = read() => (),
        () = read() => (),
        () = write => (),
        _ = connection.closed() => (),
    }
    let signal = match connection.close_reason() {
        Some(ConnectionError::ApplicationClosed(reason)) if reason.error_code == PAUSED.into() => {
            Signal::Paused(id)
        }
        _ => Signal::Closed(id),
    };
    connection.close(0u32.into(), b"session ended");
    let _ = events.send(Event::Signal(signal)).await;
}

// Scope the receipt to the connection that actually carried the post,
// even if a full route replaces it before the driver handles the result.
fn peer_receipt(ack: Ack, text_only: bool) -> Ack {
    if text_only && matches!(ack, Ack::Accepted { .. }) {
        Ack::ACCEPTED
    } else {
        ack
    }
}

async fn recover_parent(connection: Connection, send: Send) -> Event {
    let response = transport::exchange(&connection, &send.frame).await.ok();
    Event::Result(Input::Handoff { send, response })
}

struct Paired {
    chat: Driver,
    peer: Peer,
    cinema: cinema::Cinema,
    boot: Boot,
    service: Option<recorder::Service>,
}

impl Paired {
    fn open(path: &Path, peer: Peer) -> io::Result<Self> {
        let boot = rand::random();
        Ok(Self {
            // Only the chat driver speaks the shared fallback channel.
            // Never grant file, publication or watch access on that basis.
            chat: Driver::paired(
                path,
                peer.clone().with_safe_chat().map_err(io::Error::other)?,
            )?,
            cinema: cinema::Cinema::new(peer.clone(), boot),
            peer,
            boot,
            service: None,
        })
    }
}

#[tokio::main]
async fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    use std::process::ExitCode;
    match dispatch().await {
        Ok(()) => Ok(ExitCode::SUCCESS),
        // A definite refusal before signing, unlike a lost publication
        // result. The desktop must never have to parse private diagnostics.
        Err(error) if error.is::<network::StaleDeviceReview>() => {
            eprintln!("{error}");
            Ok(ExitCode::from(3))
        }
        Err(error) if error.is::<network::ProfileBusy>() => {
            eprintln!("{error}");
            Ok(ExitCode::from(4))
        }
        #[cfg(target_os = "linux")]
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .is_some_and(|cause| cause.is::<lalia::network_log::database::EarlierTrial>()) =>
        {
            eprintln!("{error}");
            Ok(ExitCode::from(5))
        }
        Err(error) => Err(error),
    }
}

async fn dispatch() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "usage: lalia-peer PROFILE_DIRECTORY [setup | network ... | recorder [FILE_BYTES] | invite ... | register begin|status|finish https://origin | recovery export|restore FILE]";
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args
        .first()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    // Also guard paired setup when network.json is missing. The log
    // repeats this check under the exclusive lock before legacy replay.
    if let Some(dir) = args.first() {
        if !matches!(&args[1..], [cmd, op, _, _, _] if cmd == "network" && op == "sign-in") {
            network::require_settled_sign_in(Path::new(dir))?;
        }
        if matches!(&args[1..], [cmd, op, _] if cmd == "network" && op == "disable-holder") {
            // Emergency opt-out checks the selector under lock and never opens a writer.
            lalia::network_log::require_member_or_pair(Path::new(dir))?;
        } else {
            network::require_storage(Path::new(dir))?;
        }
    }
    if let [dir, command, rest @ ..] = args.as_slice()
        && command == "network"
    {
        return network::configure(Path::new(dir), rest).await;
    }
    if let Some(dir) = args.first()
        && Path::new(dir).join("network.enrollment").try_exists()?
    {
        return Err("finish network enrollment before opening this device".into());
    }
    if let [dir, rest @ ..] = args.as_slice()
        && Path::new(dir).join("network.json").try_exists()?
    {
        if rest.is_empty() || matches!(rest, [command] if command == "setup") {
            return network::run(Path::new(dir)).await;
        }
        return Err("use network commands with a network profile".into());
    }
    if let Some(dir) = args.first()
        && Path::new(dir).join("network.pair-request").try_exists()?
    {
        return Err("finish network pair-join before opening this device".into());
    }
    if let [dir, command, rest @ ..] = args.as_slice()
        && command == "invite"
    {
        return invite::run(Path::new(dir), rest);
    }
    if let [dir, command, operation, arg] = args.as_slice() {
        if command == "register" {
            return registration::run(Path::new(dir), operation, arg).await;
        }
        if command == "recovery" {
            return recovery::run(Path::new(dir), operation, Path::new(arg));
        }
    }
    let (dir, setup, recording) = match args.as_slice() {
        [dir] => (dir, false, None),
        [dir, command] if command == "setup" => (dir, true, None),
        [dir, command, rest @ ..] if command == "recorder" => (dir, false, Some(rest)),
        _ => return Err(USAGE.into()),
    };
    let dir = Path::new(dir);
    let key = if recording.is_some() {
        existing_identity(dir)?
    } else {
        fs::create_dir_all(dir)?;
        identity(dir)?
    };
    eprintln!("Endpoint ID: {}", key.public());
    let config = dir.join("peer.json");
    let already_paired = config.try_exists()?;
    // Keep both the read-ahead buffer and the process revision across pairing.
    let mut input = BufReader::new(tokio::io::stdin());
    let mut rev = 0_u64;
    let mut output = |mut snapshot: serde_json::Value| {
        if !already_paired {
            rev += 1;
            snapshot["rev"] = rev.into();
        }
        let mut out = io::stdout().lock();
        writeln!(out, "{snapshot}")?;
        out.flush()
    };
    let mut pair: Pair = if already_paired || recording.is_some() {
        serde_json::from_slice(&fs::read(config)?)?
    } else if setup {
        let Some(pair) = invite::setup(dir, key.public(), &mut input, &mut output).await? else {
            return Ok(());
        };
        pair
    } else {
        eprintln!(
            "Set remote and either bind + address or relay in {} to pair.",
            config.display()
        );
        return Ok(());
    };
    pair.validate(key.public())?;
    let service = recording
        .map(|args| recorder::Service::new(&pair, args))
        .transpose()?;
    let mut peer = Peer::new(key.public().to_string(), pair.remote.to_string())
        .recording(pair.recorder, pair.trust_recorder);
    if let Some(chats) = pair.chats.take() {
        peer = peer.with_chats(chats)?;
    }
    let driver = Paired::open(
        &dir.join(format!("{}-{}.json", key.public(), pair.remote)),
        peer,
    )?;
    let mut builder = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .relay_mode(pair.relay_mode());
    if let Some(bind) = pair.bind {
        builder = builder.bind_addr(bind)?;
    }
    let endpoint = builder.secret_key(key).alpns(protocols()).bind().await?;
    if let Some(service) = service {
        return service.run(dir, endpoint, pair, driver).await;
    }
    let post = reqwest::RequestBuilder::send;
    run(dir, endpoint, pair, driver, post, input, output).await
}

async fn run<F>(
    dir: &Path,
    endpoint: Endpoint,
    mut pair: Pair,
    paired: Paired,
    post: impl FnOnce(reqwest::RequestBuilder) -> F + Copy + std::marker::Send + 'static,
    input: impl tokio::io::AsyncBufRead + Unpin,
    mut output: impl FnMut(serde_json::Value) -> io::Result<()>,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: Future<Output = reqwest::Result<reqwest::Response>> + std::marker::Send + 'static,
{
    let mut route = Route::new(endpoint.id() < pair.remote);
    let remote = pair.target();
    let own_posts = safe::pair(endpoint.id(), pair.remote);
    let mut local = account::Session::new(
        input,
        dir,
        pair.registration_origin.take(),
        endpoint.id().to_string(),
    );
    let register = |origin, operation| {
        let key = endpoint.secret_key().clone();
        registration::send(dir.into(), key, origin, operation, post)
    };
    let Paired {
        chat: mut driver,
        peer,
        mut cinema,
        boot,
        service,
    } = paired;
    let mut publications = block_in_place(|| {
        publications::Publications::open(
            dir,
            peer.clone(),
            &endpoint.id().to_string(),
            &pair.remote.to_string(),
        )
    });
    let mut sharing = block_in_place(|| Sharing::open(dir, &endpoint, &pair, peer, service))?;
    // Repair missing posts even when starting offline. A posting failure
    // must not prevent opening chat or revoking a file.
    let mut missing_posts = block_in_place(|| sharing.posts(&mut driver)).is_err();
    let (events, mut inbox) = mpsc::channel(16);
    tokio::spawn(listen(endpoint.clone(), pair, events.clone(), boot));
    let advance = |route: &mut Route, signal| {
        let action = route.step(signal);
        if let Some(effect @ (Effect::Dial | Effect::Announce)) = action {
            let endpoint = endpoint.clone();
            let remote = remote.clone();
            let events = events.clone();
            tokio::spawn(async move {
                let _ = events
                    .send(dial(endpoint, remote, boot, effect).await)
                    .await;
            });
        }
        action
    };
    advance(&mut route, Signal::Start);
    let mut active: Option<Active> = None;
    let mut handoffs = handoff::Handoffs::default();
    let mut references = references::References::default();
    let mut recovery = None;
    loop {
        let event = tokio::select! {
            input = local.next(register) => {
                let Some(input) = input? else { break };
                Event::Local(input)
            }
            Some(event) = inbox.recv() => event,
            event = async { recovery.as_mut().unwrap().await }, if recovery.is_some() => {
                recovery = None;
                event
            }
            update = sharing.next() => Event::Files(update),
            update = cinema.next() => match update {
                Some(reply) => Event::Watch(reply),
                None => continue,
            },
        };
        let mut account_reply = None;
        let mut watch_reply = None;
        let mut file_reply = None;
        let mut replay = None;
        let before = driver.writes();
        let connecting = matches!(event, Event::Open(..));
        let result = match event {
            Event::Local(account::Local::Account(reply)) => {
                let snapshot = block_in_place(|| driver.snapshot(reply.seq, None));
                account_reply = Some(reply);
                Ok((Some(snapshot), vec![]))
            }
            Event::Local(account::Local::Line(line)) => {
                advance(&mut route, Signal::Activity);
                if let Some(snapshot) =
                    block_in_place(|| invite::paired_create(dir, endpoint.id(), &line, &mut driver))
                {
                    Ok((Some(snapshot), vec![]))
                } else if let Some(reply) = cinema.line(&line) {
                    watch_reply = Some(reply);
                    Ok((None, vec![]))
                } else if let Some(reply) = block_in_place(|| sharing.line(&line)) {
                    file_reply = Some(reply);
                    Ok((None, vec![]))
                } else if let Some(reply) = block_in_place(|| {
                    publications.line(&line, |message| {
                        if let Some(tx) = active.as_ref().and_then(Active::full) {
                            handoffs.send(tx, Control::Publication(message));
                        }
                    })
                }) {
                    let mut snapshot =
                        block_in_place(|| driver.snapshot(reply.seq, reply.error.clone()));
                    if let Some(error) = reply.error {
                        snapshot["error_kind"] = error.into();
                    }
                    Ok((Some(snapshot), vec![]))
                } else {
                    let (snapshot, sends) = block_in_place(|| {
                        driver.line_with_signer(&line, |post| {
                            safe::sign(own_posts, endpoint.secret_key(), post)
                        })
                    });
                    Ok((Some(snapshot), sends))
                }
            }
            Event::Blob(connection) => {
                // Sharing only installs a blob route on a full connection.
                sharing.serve(connection);
                continue;
            }
            Event::Files(update) => {
                let mut sends = vec![];
                if update
                    .send
                    .iter()
                    .any(|msg| matches!(msg, files::Message::Offer { .. }))
                {
                    match block_in_place(|| sharing.posts(&mut driver)) {
                        Ok(posts) => {
                            sends = posts;
                            missing_posts = false;
                        }
                        Err(_) => missing_posts = true,
                    }
                }
                file_reply = Some(update);
                Ok((None, sends))
            }
            Event::Feedback(id, feedback) => {
                if !route.current(id) {
                    continue;
                }
                let Some(change) = handoffs.apply(feedback) else {
                    continue;
                };
                let mut notice = block_in_place(|| driver.snapshot(None, change.error()));
                change.decorate(&mut notice);
                Ok((Some(notice), vec![]))
            }
            Event::Replayed(id) => {
                if !route.current(id) || !handoffs.replayed() {
                    continue;
                }
                Ok((Some(block_in_place(|| driver.snapshot(None, None))), vec![]))
            }
            Event::Watch(reply) => {
                watch_reply = Some(reply);
                Ok((None, vec![]))
            }
            Event::Message(id, Packet::Probe(cinema::Probe::WatchRetry), ack) => {
                if route.current(id) {
                    let _ = ack.send(cinema.probe());
                }
                continue;
            }
            Event::Signal(signal) => {
                let lost =
                    matches!(signal, Signal::Closed(id) | Signal::Paused(id) if route.current(id));
                if advance(&mut route, signal) == Some(Effect::Close)
                    && let Some(old) = &active
                {
                    old.connection.close(0u32.into(), b"peer restarted");
                }
                if !lost {
                    continue;
                }
                active = None;
                references = references::References::default();
                file_reply = block_in_place(|| sharing.connection(false));
                watch_reply = Some(cinema.disconnect());
                block_in_place(|| transition(&mut driver, Input::Disconnected))
            }
            Event::Open(connection, peer, mode) => {
                if connection.close_reason().is_some() {
                    if endpoint.id() < remote.id {
                        advance(&mut route, Signal::DialFailed);
                    }
                    continue;
                }
                if route.step(Signal::Opened(connection.stable_id(), peer)) != Some(Effect::Install)
                {
                    connection.close(PAUSED.into(), b"storage unavailable");
                    continue;
                }
                if let Some(old) = &active {
                    old.connection.close(0u32.into(), b"superseded");
                    if let Some(lost) = block_in_place(|| sharing.connection(false)) {
                        sharing.dispatch(lost, |_| {});
                    }
                    block_in_place(|| driver.apply(Input::Disconnected))?;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                references = references::References::default();
                tokio::spawn(session(connection.clone(), events.clone(), rx));
                let link = active.insert(Active {
                    connection,
                    tx,
                    mode,
                });
                if let Some(tx) = link.full() {
                    watch_reply = Some(cinema.install(link.connection.clone()));
                    handoffs.replay();
                    publications
                        .connected(|message| handoffs.send(tx, Control::Publication(message)));
                    file_reply = block_in_place(|| sharing.connection(true));
                    if missing_posts {
                        missing_posts = block_in_place(|| sharing.posts(&mut driver)).is_err();
                    }
                    block_in_place(|| transition(&mut driver, Input::Connected))
                } else {
                    watch_reply = Some(cinema.disconnect());
                    block_in_place(|| transition(&mut driver, Input::ConnectedText))
                }
            }
            Event::Message(id, Packet::Control(Control::Publication(message)), ack) => {
                let Some(Active { connection, tx, .. }) = &active else {
                    continue;
                };
                if !route.current(id) {
                    continue;
                }
                let (response, changed) = block_in_place(|| {
                    publications.receive(&connection.remote_id().to_string(), message, |answer| {
                        handoffs.send(tx, Control::Publication(answer));
                    })
                });
                let _ = ack.send(response);
                if !changed {
                    continue;
                }
                Ok((Some(block_in_place(|| driver.snapshot(None, None))), vec![]))
            }
            Event::Message(id, Packet::Control(Control::File(control)), ack) => {
                if !route.current(id) {
                    continue;
                }
                let reply = block_in_place(|| sharing.receive(control.file));
                let response = match reply.error {
                    None => Ack::ACCEPTED,
                    Some(files::Error::Storage | files::Error::Reopen) => Ack::Deferred {
                        reason: "file storage unavailable".into(),
                    },
                    Some(error) => Ack::Rejected {
                        reason: error.to_string(),
                    },
                };
                let _ = ack.send(response);
                file_reply = Some(reply);
                Ok((None, vec![]))
            }
            Event::Message(id, Packet::Safe(wire), ack) => {
                if !route.current(id) {
                    continue;
                }
                block_in_place(|| {
                    let (response, changed) = driver.receive_safe(wire)?;
                    let _ = ack.send(response);
                    Ok((changed.then(|| driver.snapshot(None, None)), vec![]))
                })
            }
            Event::Message(id, Packet::Chat(message), ack) => {
                if !route.current(id) {
                    continue;
                }
                block_in_place(|| {
                    let (changed, send) = references.receive(&mut driver, message, ack)?;
                    replay = send;
                    Ok((changed.then(|| driver.snapshot(None, None)), vec![]))
                })
            }
            Event::Result(input) => block_in_place(|| {
                let post = matches!(&input, Input::Handoff { send, .. } if send.post().is_some());
                let notify = !input.is_selection();
                let sends = driver.apply(input)?;
                if post {
                    replay = references.progress(&mut driver)?.1;
                }
                Ok((notify.then(|| driver.snapshot(None, None)), sends))
            }),
        };
        if !references.pending() {
            recovery = None;
        } else if let Some(send) = replay
            && let Some(link) = &active
            && !link.text_only()
        {
            recovery = Some(Box::pin(recover_parent(link.connection.clone(), send)));
        }
        let (mut snapshot, sends) = match result {
            Ok(pair) => {
                if !connecting && before != driver.writes() {
                    route.step(Signal::Saved);
                }
                pair
            }
            Err(error) => {
                if route.step(Signal::SaveFailed) == Some(Effect::Close)
                    && let Some(link) = &active
                {
                    let code = if route.suspended() { PAUSED } else { 0 };
                    link.connection.close(code.into(), b"local save failed");
                }
                (
                    Some(block_in_place(|| driver.snapshot(None, Some(error)))),
                    vec![],
                )
            }
        };
        if let Some(link) = &active {
            for send in sends {
                if link.tx.send(Outbound::Chat(send)).is_err() {
                    // The session has already sent Closed; the machine
                    // will requeue this attempt with the rest of the batch.
                    break;
                }
            }
        }
        if let Some(reply) = file_reply {
            let view =
                snapshot.get_or_insert_with(|| block_in_place(|| driver.snapshot(reply.seq, None)));
            if let Some(path) = &reply.file_path {
                view["file_path"] = serde_json::json!(path);
                if let Some(stamp) = &reply.file_stamp {
                    view["file_stamp"] = serde_json::json!(stamp);
                }
            }
            if let Some(error) = reply.error {
                view["file_error"] = error.to_string().into();
                if view["error"].is_null() {
                    view["error"] = error.to_string().into();
                    view["error_kind"] = error.to_string().into();
                }
            }
            sharing.dispatch(reply, |control| {
                if let Some(tx) = active.as_ref().and_then(Active::full) {
                    handoffs.send(tx, Control::File(control));
                }
            });
        }
        if connecting && let Some(tx) = active.as_ref().and_then(Active::full) {
            let _ = tx.send(Outbound::Replayed);
        }
        let mut emit = |driver: &Driver, cinema: &cinema::Cinema, mut view, reply| {
            local.account.decorate(&mut view, reply);
            view["remote_endpoint"] = serde_json::json!(remote.id);
            cinema.decorate(&mut view);
            sharing.decorate(driver, &mut view);
            publications.decorate(&mut view);
            handoffs.decorate(&mut view);
            if driver.online()
                && let Some(link) = &active
            {
                link.mode.decorate(&mut view);
            }
            block_in_place(|| output(view))
        };
        let mut watch_send = None;
        if let Some(reply) = watch_reply {
            if let Some(Reset::Escape {
                interrupted: Some(seq),
            }) = reply.reset
            {
                let mut notice =
                    block_in_place(|| driver.snapshot(Some(seq), Some("disconnected".into())));
                notice["error_kind"] = "disconnected".into();
                emit(&driver, &cinema, notice, None)?;
            }
            watch_send = reply.send;
            // Supersession can interrupt a pending command and encounter
            // a storage failure at the same time. Report both outcomes.
            if reply.error.is_some()
                && snapshot.as_ref().is_some_and(|s| !s["error"].is_null())
                && let Some(notice) = snapshot.take()
            {
                emit(&driver, &cinema, notice, None)?;
            }
            let view =
                snapshot.get_or_insert_with(|| block_in_place(|| driver.snapshot(None, None)));
            if let Some(seq) = reply.seq {
                view["seq"] = seq.into();
            }
            if let Some(error) = reply.error {
                view["error"] = error.to_string().into();
                view["error_kind"] = serde_json::json!(error);
                if reply.retry_notice {
                    view["watch_retry_notice"] = serde_json::json!(error);
                }
            }
        }
        if let Some(snapshot) = snapshot {
            emit(&driver, &cinema, snapshot, account_reply)?;
        }
        if let Some(message) = watch_send
            && let Some(failed) = cinema.send(message)
        {
            let mut snapshot =
                block_in_place(|| driver.snapshot(failed.seq, failed.error.map(|e| e.to_string())));
            snapshot["error_kind"] = serde_json::json!(failed.error);
            emit(&driver, &cinema, snapshot, None)?;
        }
        // A successful chat write is evidence that storage recovered.
        // Finish its own response (possibly a page) before reporting repair.
        if missing_posts
            && !active.as_ref().is_some_and(Active::text_only)
            && !connecting
            && driver.writes() != before
        {
            let saved = driver.writes();
            if let Ok(posts) = block_in_place(|| sharing.posts(&mut driver)) {
                missing_posts = false;
                if let Some(tx) = active.as_ref().and_then(Active::full) {
                    for post in posts {
                        let _ = tx.send(Outbound::Chat(post));
                    }
                }
                if driver.writes() != saved {
                    let snapshot = block_in_place(|| driver.snapshot(None, None));
                    emit(&driver, &cinema, snapshot, None)?;
                }
            }
        }
    }
    endpoint.close().await;
    Ok(())
}

fn transition(
    driver: &mut Driver,
    input: Input,
) -> Result<(Option<serde_json::Value>, Vec<Send>), String> {
    let notify = !input.is_selection();
    let sends = driver.apply(input)?;
    Ok((notify.then(|| driver.snapshot(None, None)), sends))
}

#[cfg(test)]
mod tests {
    #[path = "../tests/crossing.rs"]
    mod crossing;

    use super::*;
    use lalia::{Frame, watch};
    use lalia_core::SAFE_CHAT;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    async fn socket_test(test: impl Future<Output = ()>) {
        tokio::time::timeout(Duration::from_secs(60), test)
            .await
            .expect("loopback peer test stalled");
    }

    pub(super) async fn local(dir: &Path) -> Endpoint {
        let key = identity(dir).unwrap();
        assert_eq!(key.public(), identity(dir).unwrap().public());
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .secret_key(key)
            .alpns(protocols())
            .bind()
            .await
            .unwrap()
    }

    fn pair(local: &Endpoint, remote: &Endpoint) -> Pair {
        serde_json::from_value(json!({
            "bind":local.addr().ip_addrs().next().unwrap(),
            "remote":remote.id().to_string(),
            "address":remote.addr().ip_addrs().next().unwrap(),
        }))
        .unwrap()
    }

    #[test]
    fn relay_pairs_need_no_udp_addresses_and_accept_only_the_configured_route() {
        let local = SecretKey::generate().public();
        let remote = SecretKey::generate().public();
        let url: RelayUrl = "https://relay.example.org/".parse().unwrap();
        let other: RelayUrl = "https://other.example.org/".parse().unwrap();
        let pair: Pair = serde_json::from_value(json!({"remote":remote, "relay":url})).unwrap();
        pair.validate(local).unwrap();
        assert!(pair.validate(remote).is_err());
        let map = pair.relay_mode().relay_map();
        assert_eq!(map.len(), 1);
        assert!(map.contains(&url));
        assert_eq!(
            pair.target(),
            EndpointAddr::new(remote).with_relay_url(url.clone())
        );
        let via = |url, endpoint_id| IncomingAddr::Relay { url, endpoint_id };
        assert!(pair.allows(via(url.clone(), remote)));
        assert!(!pair.allows(via(other, remote)));
        assert!(!pair.allows(via(url, local)));
        assert!(!pair.allows(IncomingAddr::Ip("127.0.0.1:1234".parse().unwrap())));
    }

    #[test]
    fn reject_missing_routes_and_invalid_relay_configuration() {
        let local = SecretKey::generate().public();
        let remote = SecretKey::generate().public();
        for mut config in [
            json!({"bind":"127.0.0.1:1000", "addresses":[]}),
            json!({"addresses":["127.0.0.1:2000"]}),
            json!({"bind":"127.0.0.1:1000", "address":"127.0.0.1:0"}),
            json!({"relay":"file:///relay"}),
            json!({"relay":"https://user@relay.example.org"}),
        ] {
            config["remote"] = json!(remote);
            let pair: Pair = serde_json::from_value(config).unwrap();
            assert!(pair.validate(local).is_err());
        }
    }

    #[tokio::test]
    async fn a_listed_address_does_not_authorize_another_identity() {
        socket_test(async {
            let dirs = std::array::from_fn::<_, 3, _>(|_| tempfile::tempdir().unwrap());
            let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
            ends.sort_by_key(Endpoint::id);
            let [a, b] = ends;
            let other = local(dirs[2].path()).await;
            let ip = |ep: &Endpoint| *ep.addr().ip_addrs().next().unwrap();
            let routes: Pair = serde_json::from_value(json!({
                "bind":ip(&b), "remote":a.id(),
                "address":ip(&other), "addresses":[ip(&a)],
            }))
            .unwrap();
            routes.validate(b.id()).unwrap();
            assert_eq!(routes.relay_mode(), RelayMode::Disabled);
            assert_eq!(routes.target(), a.addr().with_ip_addr(ip(&other)));
            assert!(!routes.allows(IncomingAddr::Ip(ip(&b))));

            let (events, _inbox) = mpsc::channel(16);
            tokio::spawn(listen(b.clone(), routes, events, [1; 16]));
            if let Ok(conn) = other.connect(b.addr(), transport::ALPN).await {
                assert_eq!(read_boot(&conn).await, None);
            }
            let conn = a.connect(b.addr(), transport::ALPN).await.unwrap();
            assert_eq!(read_boot(&conn).await, Some([1; 16]));
        })
        .await;
    }

    #[tokio::test]
    async fn incomplete_announcements_do_not_block_accepts_or_exhaust_unbounded_tasks() {
        socket_test(check_announcements()).await;
    }

    async fn check_announcements() {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
        ends.sort_by_key(Endpoint::id);
        let [a, b] = ends;
        let (events, mut inbox) = mpsc::channel(16);
        tokio::spawn(listen(a.clone(), pair(&a, &b), events, [0; 16]));
        let mut open = Vec::new();
        for _ in 0..8 {
            open.push(b.connect(a.addr(), READY).await.unwrap());
        }
        assert!(b.connect(a.addr(), READY).await.is_err());
        identify(&open[0], [1; 16]).await.unwrap();
        loop {
            match inbox.recv().await.unwrap() {
                Event::Signal(Signal::Ready(peer)) => {
                    assert_eq!(peer, [1; 16]);
                    break;
                }
                Event::Signal(Signal::NetworkChanged) => {}
                _ => panic!("unexpected event"),
            }
        }
    }

    async fn row(
        rx: &mut mpsc::UnboundedReceiver<Value>,
        index: usize,
        text: &str,
        status: &str,
    ) -> Value {
        while let Some(snapshot) = rx.recv().await {
            assert!(snapshot["error"].is_null(), "{snapshot}");
            let rows = snapshot["rows"].as_array().unwrap();
            if rows.len() == index {
                // A connection change may precede either post.
                continue;
            }
            assert_eq!(rows.len(), index + 1, "{snapshot}");
            let row = &rows[index];
            assert_eq!(row["text"], text, "{snapshot}");
            if row["status"] == status {
                return row.clone();
            }
            assert!(
                matches!(
                    (status, row["status"].as_str()),
                    ("sending" | "sent", Some("queued")) | ("sent", Some("sending"))
                ),
                "expected {status}: {snapshot}"
            );
        }
        panic!("peer stopped before {text} was {status}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paired_drivers_exchange_messages_and_replies() {
        socket_test(exchange(false, false)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incompatible_drivers_exchange_text_in_both_directions() {
        socket_test(exchange(false, true)).await;
    }

    #[test]
    fn text_wire_vectors_survive_full_protocol_changes() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../doc/vectors/text.json")).unwrap();
        assert_eq!(
            vectors["generation"],
            hex::encode(CHAT_GENERATION.to_be_bytes())
        );
        let key = |name: &str| {
            SecretKey::from_bytes(&[serde_json::from_value(vectors[name].clone()).unwrap(); 32])
        };
        let author = key("author_seed_byte");
        let other = key("other_seed_byte");
        let scope = safe::pair(author.public(), other.public());
        let mut post = serde_json::from_value(vectors["post"].clone()).unwrap();
        safe::sign(scope, &author, &mut post).unwrap();
        assert_eq!(
            serde_json::to_value(safe::Wire::stored(&post).unwrap()).unwrap(),
            vectors["signed"]
        );
        for name in ["signed", "extended", "alternate_signature"] {
            let Incoming::Safe(wire) = serde_json::from_value(vectors[name].clone()).unwrap()
            else {
                panic!("signed text decoded as ordinary chat");
            };
            let mut decoded = wire.verify(scope).unwrap();
            let id = scope.check(&decoded, None).unwrap();
            assert_eq!(
                hex::encode(id) == vectors["statement_id"],
                name != "extended"
            );
            assert_eq!(
                serde_json::to_value(safe::Wire::stored(&decoded).unwrap()).unwrap(),
                vectors[name]
            );
            decoded.extensions.clear();
            assert_eq!(serde_json::to_value(decoded).unwrap(), vectors["post"]);
        }
        for name in [
            "wrong_network",
            "wrong_signer",
            "unknown_requirement",
            "wrong_kind",
            "colon_id",
            "blank_text",
            "short_timestamp",
            "altered_text",
            "altered_signature",
        ] {
            let Incoming::Safe(wire) = serde_json::from_value(vectors[name].clone()).unwrap()
            else {
                panic!("{name} decoded as ordinary chat");
            };
            let failure = wire.verify(scope).unwrap_err();
            if matches!(
                name,
                "wrong_network" | "wrong_signer" | "unknown_requirement"
            ) {
                assert!(
                    matches!(failure, Ack::Deferred { .. }),
                    "{name}: {failure:?}"
                );
            } else {
                assert!(
                    matches!(failure, Ack::Rejected { .. }),
                    "{name}: {failure:?}"
                );
            }
        }
        let mut mixed = vectors["extra_field"].clone();
        assert!(serde_json::from_value::<Incoming>(mixed.clone()).is_err());
        mixed["chat"] = "#dev".into();
        mixed["id"] = "m1".into();
        assert!(serde_json::from_value::<Incoming>(mixed.clone()).is_err());
        mixed["safe"] = Value::Null;
        assert!(serde_json::from_value::<Incoming>(mixed).is_err());
        let acks = [
            Ack::ACCEPTED,
            Ack::Deferred {
                reason: "text only".into(),
            },
            Ack::Rejected {
                reason: "conflict".into(),
            },
        ];
        assert_eq!(serde_json::to_value(&acks).unwrap(), vectors["acks"]);
        for (i, ack) in acks.into_iter().enumerate() {
            assert_eq!(
                serde_json::from_value::<Ack>(vectors["acks"][i].clone()).unwrap(),
                ack
            );
        }
    }

    #[tokio::test]
    async fn text_requires_exact_generation_before_installing_a_route() {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
            ends.sort_by_key(Endpoint::id);
            let [a, b] = ends;
            let (events, mut inbox) = mpsc::channel(16);
            tokio::spawn(listen(b.clone(), pair(&b, &a), events, [7; 16]));
            for bytes in [
                &[1, 2, 3][..],
                &[1, 2, 3, 4, 5],
                &[0, 0, 0, 0],
                &[0, 0, 0, 1],
            ] {
                let conn = a.connect(b.addr(), b"lalia/text").await.unwrap();
                assert_eq!(read_boot(&conn).await, Some([7; 16]));
                let mut generation = conn.accept_uni().await.unwrap();
                assert_eq!(generation.read_to_end(4).await.unwrap(), [0, 0, 0, 1]);
                let mut send = conn.open_uni().await.unwrap();
                send.write_all(bytes).await.unwrap();
                send.finish().unwrap();
                if bytes.len() != 4 {
                    // A route delivered to the inbox would keep the connection alive.
                    conn.closed().await;
                    continue;
                }
                let mode = loop {
                    match inbox.recv().await.unwrap() {
                        Event::Open(_, _, mode) => break mode,
                        Event::Signal(Signal::NetworkChanged) => continue,
                        _ => panic!("unexpected event while installing text route"),
                    }
                };
                let mut view = json!({});
                mode.decorate(&mut view);
                assert_eq!(view["safe_mode"], "text_only");
                if bytes[3] == 0 {
                    assert_eq!(view["update_needed"], "remote");
                } else {
                    assert!(view.get("update_needed").is_none());
                }
            }
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn text_only_preserves_the_outbox_until_a_full_connection_replaces_it() {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
            ends.sort_by_key(Endpoint::id);
            let [a, b] = ends;
            let addr = b.addr();
            let ba = pair(&b, &a);
            let peer = Peer::new(b.id().to_string(), a.id().to_string()).recording(true, true);
            let from_a = safe::pair(a.id(), b.id());
            let from_b = safe::pair(b.id(), a.id());
            let dir = dirs[1].path();
            let path = dir.join("chat");
            let driver = Paired::open(&path, peer.clone()).unwrap();
            let (mut input, read) = tokio::io::duplex(1024);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let exercise = async move {
                for (id, reply) in [("root", None), ("child", Some("root"))] {
                    line(
                        &mut input,
                        json!({"op":"submit","chat":"#dev","id":id,
                        "text":id,"reply":reply}),
                    )
                    .await;
                }
                until(&mut rx, |s| s["rows"][1]["status"] == "queued").await;
                let text = a.connect(addr.clone(), transport::TEXT_ALPN).await.unwrap();
                assert!(read_boot(&text).await.is_some());
                let mut hello = text.open_uni().await.unwrap();
                hello.write_all(&2_u32.to_be_bytes()).await.unwrap();
                hello.finish().unwrap();
                let mut generation = text.accept_uni().await.unwrap();
                assert_eq!(generation.read_to_end(4).await.unwrap(), [0, 0, 0, 1]);
                let saved = until(&mut rx, |s| s["online"] == true).await;
                assert_eq!(saved["safe_mode"], "text_only");
                assert_eq!(saved["update_needed"], "local");
                assert_eq!(saved["rows"][0]["attempt"], 0);
                assert_eq!(saved["rows"][1]["attempt"], 0);
                assert_eq!(saved["watch_available"], false);
                assert_eq!(saved["watch_can_retry"], false);
                for rich in [
                    json!({"probe":"watch_retry"}),
                    json!({"chat":"#dev","id":"normal","text":"ordinary chat"}),
                    json!({"chat":"#other","id":"x","text":"outside"}),
                    json!({"chat":SAFE_CHAT,"id":"r","text":"reply","reply":"p"}),
                    json!({"chat":SAFE_CHAT,"id":"f","text":"file","lalia_file_id":"x"}),
                    json!({"chat":SAFE_CHAT,"id":"s","text":"protected","requires":["sealed"]}),
                    json!({"chat":SAFE_CHAT,"id":"x","text":"fallback","sealed_v2":true}),
                    json!({"chat":SAFE_CHAT,"id":"p","text":"unsigned"}),
                    json!({"chat":SAFE_CHAT,"id":"p","text":"unsigned","lalia_safe_record":"00"}),
                ] {
                    assert!(
                        matches!(
                            transport::exchange(&text, &rich).await.unwrap(),
                            Ack::Deferred { .. }
                        ),
                        "{rich}"
                    );
                }
                for bad in [
                    json!({"safe":"00"}),
                    json!({"chat":SAFE_CHAT,"id":"x","text":123}),
                ] {
                    assert!(
                        matches!(
                            transport::exchange(&text, &bad).await.unwrap(),
                            Ack::Rejected { .. }
                        ),
                        "{bad}"
                    );
                }
                let mut post =
                    serde_json::from_value(json!({"chat":SAFE_CHAT,"id":"p","text":"incoming"}))
                        .unwrap();
                safe::sign(from_a, a.secret_key(), &mut post).unwrap();
                let incoming = safe::Wire::stored(&post).unwrap();
                for _ in 0..2 {
                    assert_eq!(
                        transport::exchange(&text, &incoming).await.unwrap(),
                        Ack::ACCEPTED
                    );
                }
                line(
                    &mut input,
                    json!({"op":"submit","chat":SAFE_CHAT,"id":"next","text":"next"}),
                )
                .await;
                // A misrouted ordinary post would arrive before the safe one.
                transport::accept_message(&text, |wire: safe::Wire| async move {
                    let post = wire.verify(from_b).unwrap();
                    assert_eq!(post.id, "next");
                    assert_eq!(post.chat, SAFE_CHAT);
                    Ack::Accepted {
                        history: true,
                        device: true,
                    }
                })
                .await
                .unwrap();
                let saved = until(&mut rx, |s| s["rows"][3]["status"] == "sent").await;
                assert_eq!(saved["safe_mode"], "text_only");
                assert_eq!(saved["rows"][3]["history"], false);
                assert_eq!(saved["rows"][2]["text"], "incoming");
                assert_eq!(saved["rows"][0]["attempt"], 0);
                assert_eq!(saved["rows"][1]["attempt"], 0);
                let full = transport::connect(&a, addr).await.unwrap();
                assert_eq!(full.alpn(), transport::ALPN);
                assert!(read_boot(&full).await.is_some());
                transport::accept(&full, |frame| async move {
                    assert!(matches!(frame, Frame::Post(p) if p.id == "root" && p.chat == "#dev"));
                    Ack::ACCEPTED
                })
                .await
                .unwrap();
                transport::accept(&full, |frame| async move {
                    assert!(matches!(frame, Frame::Post(p) if p.id == "child"
                        && p.reply.as_deref() == Some("root")));
                    Ack::ACCEPTED
                })
                .await
                .unwrap();
                let upgraded = until(&mut rx, |s| s["rows"][1]["status"] == "sent").await;
                assert_eq!(
                    transport::exchange(&full, &incoming).await.unwrap(),
                    Ack::ACCEPTED
                );
                assert!(matches!(
                    transport::exchange(&full, &post).await.unwrap(),
                    Ack::Deferred { .. }
                ));
                assert!(upgraded.get("safe_mode").is_none());
                assert!(upgraded.get("update_needed").is_none());
                assert_eq!(upgraded["rows"][1]["attempt"], 1);
                drop(input);
                Ok(())
            };
            tokio::try_join!(
                run(
                    dir,
                    b,
                    ba,
                    driver,
                    reqwest::RequestBuilder::send,
                    BufReader::new(read),
                    move |s| {
                        tx.send(s).ok();
                        Ok(())
                    }
                ),
                exercise
            )
            .unwrap();
            let mut reopened = Paired::open(&path, peer).unwrap();
            let stored = reopened.chat.snapshot(None, None);
            assert_eq!(stored["rows"].as_array().unwrap().len(), 4);
            assert_eq!(stored["rows"][2]["text"], "incoming");
            assert_eq!(stored["online"], false);
        })
        .await;
    }

    #[test]
    fn check_saved_isolates_bad_safe_rows_across_retries_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat");
        let key = SecretKey::generate();
        let remote = SecretKey::generate().public();
        let peer = Peer::new(key.public().to_string(), remote.to_string())
            .with_safe_chat()
            .unwrap();
        let open = || Driver::paired(&path, peer.clone()).unwrap();
        let row = |message: Value| {
            json!({"message":message, "author":lalia_core::LOCAL, "phase":"Unconfirmed",
                "attempt":1, "applied":[], "reactions":{}})
        };
        let signed = |id: &str| {
            let mut post = serde_json::from_value(json!({
                "chat":SAFE_CHAT,"id":id,"text":id
            }))
            .unwrap();
            safe::sign(safe::pair(key.public(), remote), &key, &mut post).unwrap();
            json!(post)
        };
        let mut bad = signed("bad");
        let record = &mut bad[lalia::Envelope::SAFE_RECORD];
        let mut bytes = hex::decode(record.as_str().unwrap()).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        *record = json!(hex::encode(bytes));
        let good = signed("good");
        let mut edited = good.clone();
        edited["text"] = json!("forged");
        let mut wrong_author = row(signed("wrong"));
        wrong_author["author"] = json!("impostor");
        let mut moved = signed("bad");
        moved["chat"] = json!("#dev");
        let original = serde_json::to_vec(&json!({"rows":[
            row(bad), row(edited), row(good), wrong_author, row(moved),
            row(json!({"chat":SAFE_CHAT,"id":"unsigned","text":"old"})),
            row(json!({"chat":SAFE_CHAT,"id":"malformed","text":42})),
            row(json!({"chat":"#dev","id":"bad","text":"ordinary"}))
        ]}))
        .unwrap();
        fs::write(&path, &original).unwrap();

        let mut driver = open();
        let view = driver.snapshot(None, None);
        assert_eq!(view["safe_quarantined"], 6);
        assert_eq!(view["rows"].as_array().unwrap().len(), 2);
        assert_eq!(view["rows"][0]["text"], "good");
        assert_eq!(view["rows"][1]["text"], "ordinary");
        assert_eq!(fs::read(&path).unwrap(), original);
        let retry = |chat: &str, id: &str| Input::Retry {
            chat: chat.into(),
            id: id.into(),
        };
        let sends = driver.apply(Input::Connected).unwrap();
        assert_eq!(sends.len(), 2);
        for id in ["bad", "unsigned", "wrong", "malformed"] {
            assert!(driver.apply(retry(SAFE_CHAT, id)).is_err());
        }
        for send in sends {
            let post = send.post().unwrap().clone();
            assert_eq!(send.attempt, 2);
            driver
                .apply(Input::Handoff {
                    send,
                    response: None,
                })
                .unwrap();
            let [retry] = driver
                .apply(retry(&post.chat, &post.id))
                .unwrap()
                .try_into()
                .unwrap();
            assert_eq!(retry.post(), Some(&post));
            assert_eq!(retry.attempt, 3);
            driver
                .apply(Input::Handoff {
                    send: retry,
                    response: Some(Ack::ACCEPTED),
                })
                .unwrap();
        }
        let (_, appended) =
            driver.line(br##"{"op":"submit","chat":"#dev","id":"new","text":"new"}"##);
        assert_eq!(appended.len(), 1);
        drop(driver);
        let mut driver = open();
        let view = driver.snapshot(None, None);
        assert_eq!(view["safe_quarantined"], 6);
        assert_eq!(view["rows"].as_array().unwrap().len(), 3);
        assert_eq!(view["rows"][0]["status"], "sent");
        assert_eq!(view["rows"][1]["status"], "sent");
        let [send] = driver.apply(Input::Connected).unwrap().try_into().unwrap();
        assert_eq!(send.post().unwrap().id, "new");
        assert!(
            fs::read(dir.path().join("chat.journal"))
                .unwrap()
                .starts_with(&original)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reply_recovers_a_lost_parent_ack_on_the_same_connection() {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
            ends.sort_by_key(Endpoint::id);
            let [a, b] = ends;
            let addr = b.addr();
            let ba = pair(&b, &a);
            let parent = format!("{}:p", b.id());
            let peer = Peer::new(b.id().to_string(), a.id().to_string());
            let dir = dirs[1].path();
            let driver = Paired::open(&dir.join("chat"), peer).unwrap();
            let (mut input, read) = tokio::io::duplex(1024);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let exercise = async move {
                let conn = a.connect(addr, transport::ALPN).await.unwrap();
                assert!(read_boot(&conn).await.is_some());
                line(
                    &mut input,
                    json!({"op":"submit","chat":"#dev","id":"p","text":"parent"}),
                )
                .await;
                let (mut ack, mut recv) = conn.accept_bi().await.unwrap();
                let original: Frame =
                    serde_json::from_slice(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap())
                        .unwrap();
                assert!(matches!(&original, Frame::Post(post) if post.id == "p"));
                ack.reset(1u32.into()).unwrap();
                until(&mut rx, |s| s["rows"][0]["status"] == "unconfirmed").await;
                let reply = json!({"chat":"#dev","id":"r","text":"reply","reply":parent});
                let conn = &conn;
                let (response, ()) = tokio::try_join!(
                    transport::exchange(conn, &reply),
                    transport::accept(conn, |retry| async move {
                        assert_eq!(retry, original);
                        // The response stream is parked, but its peer may
                        // need us to answer a crossing replay before it can ack.
                        let other = json!({"chat":"#dev","id":"other","text":"other"});
                        assert_eq!(
                            transport::exchange(conn, &other).await.unwrap(),
                            Ack::ACCEPTED
                        );
                        Ack::ACCEPTED
                    })
                )
                .unwrap();
                assert_eq!(response, Ack::ACCEPTED);
                let view = until(&mut rx, |s| s["rows"][2]["status"] == "received").await;
                assert_eq!(view["rows"][2]["id"], format!("{}:r", a.id()));
                assert_eq!(view["rows"][0]["status"], "sent");
                assert_eq!(view["rows"][0]["attempt"], 2);
                assert_eq!(view["rows"][2]["reply"], "p");
                drop(input);
                Ok(())
            };
            tokio::try_join!(
                run(
                    dir,
                    b,
                    ba,
                    driver,
                    reqwest::RequestBuilder::send,
                    BufReader::new(read),
                    move |s| {
                        tx.send(s).ok();
                        Ok(())
                    }
                ),
                exercise
            )
            .unwrap();
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transient_save_failure_redials_without_restarting_either_driver() {
        socket_test(exchange(true, false)).await;
    }

    async fn line(input: &mut tokio::io::DuplexStream, cmd: Value) {
        input
            .write_all(format!("{cmd}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn until(
        rx: &mut mpsc::UnboundedReceiver<Value>,
        matches: impl Fn(&Value) -> bool,
    ) -> Value {
        while let Some(s) = rx.recv().await {
            if matches(&s) {
                return s;
            }
            assert!(s["seq"].is_null() && s["error"].is_null(), "{s}");
        }
        panic!("driver ended before expected snapshot");
    }

    fn host() -> Value {
        json!({"op":"watch","seq":1,"action":{"op":"host","chat":"#dev",
               "media_id":"opaque:42","title":"Alpine Light","duration_ms":1690000}})
    }

    async fn retry_header(conn: &Connection, to: u64) -> (iroh::endpoint::RecvStream, u64) {
        let mut stream = conn.accept_uni().await.unwrap();
        let mut header = [0; 28];
        stream.read_exact(&mut header).await.unwrap();
        assert_eq!(&header[..12], b"lalia/retry\n");
        let attempt = u64::from_be_bytes(header[12..20].try_into().unwrap());
        assert_ne!(attempt, 0);
        assert_eq!(&header[20..], &to.to_be_bytes());
        (stream, attempt)
    }

    async fn acknowledge_retry_probe(conn: &Connection) {
        transport::accept_message(conn, |message: Value| async move {
            assert_eq!(message, json!({"probe":"watch_retry"}));
            Ack::ACCEPTED
        })
        .await
        .unwrap();
    }

    async fn answer(conn: &Connection, id: u64, to: u64) -> iroh::endpoint::SendStream {
        let mut stream = conn.open_uni().await.unwrap();
        let mut header = [0; 28];
        header[..12].copy_from_slice(b"lalia/retry\n");
        header[12..20].copy_from_slice(&id.to_be_bytes());
        header[20..].copy_from_slice(&to.to_be_bytes());
        stream.write_all(&header).await.unwrap();
        stream
    }

    #[tokio::test]
    async fn retry_probe_failure_and_cancellation_are_scoped_to_the_attempt() {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let a = local(dirs[0].path()).await;
            let b = local(dirs[1].path()).await;
            let mut peer = cinema::Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
            let retry = br#"{"op":"watch","seq":1,"action":{"op":"retry"}}"#;
            let abandon = br#"{"op":"watch","seq":2,"action":{"op":"abandon"}}"#;
            for _ in 0..2 {
                let (ab, ba) = tokio::join!(a.connect(b.addr(), transport::ALPN), async {
                    b.accept().await.unwrap().await.unwrap()
                });
                peer.install(ab.unwrap());
                assert_eq!(peer.line(abandon).unwrap().reset, Some(Reset::Abandon));
                let mut snapshot = json!({});
                peer.decorate(&mut snapshot);
                assert_eq!(snapshot["watch_can_retry"], true);
                assert!(snapshot.get("watch_retry_error").is_none());

                // Cancel with the request in flight. A late refusal may not
                // disable a newer attempt, or even complete it.
                assert_eq!(peer.line(retry).unwrap().reset, Some(Reset::Retry));
                let (mut held, mut request) = tokio::select! {
                    result = ba.accept_bi() => result.unwrap(),
                    effect = peer.next() => panic!("unexpected effect {effect:?}"),
                };
                let bytes = request.read_to_end(lalia::MAX_ENVELOPE).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).unwrap(),
                    json!({"probe":"watch_retry"})
                );
                assert_eq!(peer.line(abandon).unwrap().reset, Some(Reset::Abandon));
                let refusal = Ack::Rejected {
                    reason: "too late".into(),
                };
                let _ = held.write_all(&serde_json::to_vec(&refusal).unwrap()).await;
                let _ = held.finish();
                for (ack, expected) in [
                    (
                        Some(Ack::Deferred {
                            reason: "watch_retry_busy".into(),
                        }),
                        watch::Error::Busy,
                    ),
                    (
                        Some(Ack::Deferred {
                            reason: "session closed".into(),
                        }),
                        watch::Error::Disconnected,
                    ),
                    (None, watch::Error::Disconnected),
                    (
                        Some(Ack::Rejected {
                            reason: "unknown".into(),
                        }),
                        watch::Error::Unsupported,
                    ),
                ] {
                    assert_eq!(peer.line(retry).unwrap().reset, Some(Reset::Retry));
                    let (_, effect) = tokio::join!(
                        async {
                            if let Some(ack) = ack {
                                transport::accept_message(&ba, |_: cinema::Probe| async { ack })
                                    .await
                                    .unwrap();
                            } else {
                                let (mut response, _) = ba.accept_bi().await.unwrap();
                                response.reset(0u32.into()).unwrap();
                            }
                        },
                        peer.next()
                    );
                    assert_eq!(effect.unwrap().error, Some(expected));
                }
                assert_eq!(
                    peer.line(retry).unwrap().error,
                    Some(watch::Error::Unsupported)
                );
                peer.disconnect();
            }
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_watch_reports_probe_failures_without_interrupting_chat() {
        use std::collections::BTreeSet;
        let notices: Value =
            serde_json::from_str(include_str!("../../../doc/vectors/watch-retry.json")).unwrap();
        let mut used = BTreeSet::new();
        let mut check_notice = |view: &Value, code: &'static str| {
            used.insert(code);
            let fields = notices[code].as_object().unwrap();
            assert!(!fields.is_empty());
            for (key, value) in fields {
                assert_eq!(view.get(key), Some(value), "{code}: {key}");
            }
            for key in ["watch_retry_error", "watch_retry_notice"] {
                assert_eq!(view.get(key), fields.get(key), "{code}: {key}");
            }
        };
        for legacy in [true, false] {
            interrupted_watch(legacy, &mut check_notice).await;
        }
        let names = notices.as_object().unwrap().keys().map(String::as_str);
        assert_eq!(used, names.collect());
    }

    async fn interrupted_watch(
        legacy_peer: bool,
        check_notice: &mut impl FnMut(&Value, &'static str),
    ) {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
            ends.sort_by_key(Endpoint::id);
            let [a, b] = ends;
            let addr = b.addr();
            let ba = pair(&b, &a);
            let peer = Peer::new(b.id().to_string(), a.id().to_string());
            let dir = dirs[1].path();
            let driver = Paired::open(&dir.join("chat"), peer).unwrap();
            let (mut input, read) = tokio::io::duplex(1024);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let exercise = async move {
                let conn = a.connect(addr, transport::ALPN).await.unwrap();
                assert!(read_boot(&conn).await.is_some());
                let mut legacy = conn.accept_uni().await.unwrap();
                let mut preface = [0; 12];
                legacy.read_exact(&mut preface).await.unwrap();
                assert_eq!(&preface, b"lalia/watch\n");
                let mut stream = conn.open_uni().await.unwrap();
                stream.write_all(b"lalia/").await.unwrap();
                let post = |id| {
                    Frame::Post(
                        serde_json::from_value(json!({
                            "id":id,"chat":"#dev","text":"hello"
                        }))
                        .unwrap(),
                    )
                };
                assert_eq!(
                    transport::exchange(&conn, &post("1")).await.unwrap(),
                    Ack::ACCEPTED
                );
                stream.write_all(b"watch\n").await.unwrap();
                until(&mut rx, |s| s["watch_available"] == true).await;
                let mut oversized = host();
                oversized["seq"] = json!(0);
                oversized["action"]["title"] = "x".repeat(lalia::MAX_ENVELOPE).into();
                line(&mut input, oversized).await;
                let refused = until(&mut rx, |s| s["seq"] == 0).await;
                assert_eq!(refused["error"], "invalid_command");
                assert!(refused["watch"].is_null());
                line(&mut input, host()).await;
                until(&mut rx, |s| s["watch"]["pending"] == true).await;
                stream.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
                let interrupted = until(&mut rx, |s| s["seq"] == 1).await;
                assert_eq!(interrupted["error"], "disconnected");
                assert_eq!(interrupted["watch"]["status"], "interrupted");
                assert_eq!(interrupted["watch_available"], false);
                assert_eq!(interrupted["online"], true);
                let retry = |seq| json!({"op":"watch","seq":seq,"action":{"op":"retry"}});
                // The same unsequenced error, but not a failed probe.
                line(&mut input, json!({"op":"watch","action":{"op":"abandon"}})).await;
                let unrelated = until(&mut rx, |s| s["error_kind"] == "busy").await;
                check_notice(&unrelated, "unrelated");
                if legacy_peer {
                    // Older peers handle chat but accept no more uni streams.
                    line(&mut input, retry(11)).await;
                    let started = until(&mut rx, |s| s["seq"] == 11).await;
                    assert_eq!(started["watch_stream"], "negotiating");
                    line(&mut input, retry(13)).await;
                    let pending = until(&mut rx, |s| s["seq"] == 13).await;
                    check_notice(&pending, "busy_reply");
                    // Use the full pre-retry decoder. Both untagged
                    // alternatives must reject the probe.
                    #[derive(Deserialize)]
                    #[serde(untagged)]
                    enum Legacy {
                        Chat(Frame),
                        Control(Control),
                    }
                    transport::accept_message(&conn, |packet: Legacy| async move {
                        match packet {
                            Legacy::Chat(frame) => panic!("probe parsed as chat: {frame:?}"),
                            Legacy::Control(control) => {
                                panic!("probe parsed as {}", json!(control))
                            }
                        }
                    })
                    .await
                    .unwrap();
                    let failed = until(&mut rx, |s| s["error_kind"] == "unsupported").await;
                    check_notice(&failed, "unsupported");
                    assert_eq!(failed["watch"]["status"], "interrupted");
                    assert_eq!(failed["online"], true);
                    line(&mut input, json!({"op":"snapshot","seq":14})).await;
                    let later = until(&mut rx, |s| s["seq"] == 14).await;
                    check_notice(&later, "unsupported_later");
                    line(&mut input, retry(12)).await;
                    let again = until(&mut rx, |s| s["seq"] == 12).await;
                    assert_eq!(again["error_kind"], "unsupported");
                    assert!(again.get("watch_retry_notice").is_none());
                    assert_eq!(again["watch_stream"], "offline");
                    assert_eq!(
                        transport::exchange(&conn, &post("2")).await.unwrap(),
                        Ack::ACCEPTED
                    );
                    let delivered =
                        until(&mut rx, |s| s["rows"].as_array().unwrap().len() == 2).await;
                    assert!(delivered["error"].is_null());
                    assert_eq!(delivered["watch_retry_error"], "unsupported");
                    assert!(delivered.get("watch_retry_notice").is_none());
                    assert_eq!(delivered["watch_can_retry"], false);
                    return Ok(());
                }
                for (seq, reason, code) in [
                    (10, "watch_retry_busy", "busy"),
                    (11, "session closed", "disconnected"),
                ] {
                    line(&mut input, retry(seq)).await;
                    until(&mut rx, |s| s["seq"] == seq).await;
                    transport::accept_message(&conn, |_: cinema::Probe| async {
                        Ack::Deferred {
                            reason: reason.into(),
                        }
                    })
                    .await
                    .unwrap();
                    let notice = until(&mut rx, |s| !s["error_kind"].is_null()).await;
                    check_notice(&notice, code);
                    assert_eq!(notice["online"], true);
                }
                assert_eq!(
                    transport::exchange(&conn, &json!({"probe":"watch_retry"}))
                        .await
                        .unwrap(),
                    Ack::ACCEPTED
                );
                assert_eq!(
                    transport::exchange(&conn, &post("2")).await.unwrap(),
                    Ack::ACCEPTED
                );
                // Accept the timeline post but hold the file control stream
                // open across retry. Its reply must reach the same attempt.
                let path = dir.join("clip");
                fs::write(&path, b"movie").unwrap();
                line(
                    &mut input,
                    json!({"op":"file","seq":7,"action":{"op":"offer",
                        "chat":"#dev","id":"movie","path":path}}),
                )
                .await;
                let offered = until(&mut rx, |s| s["seq"] == 7).await;
                assert!(offered["error"].is_null(), "{offered}");
                transport::accept(&conn, |frame| async move {
                    assert!(matches!(frame, Frame::Post(_)));
                    Ack::ACCEPTED
                })
                .await
                .unwrap();
                let (mut held, mut control) = conn.accept_bi().await.unwrap();
                let bytes = control.read_to_end(lalia::MAX_ENVELOPE).await.unwrap();
                let control: sharing::Control = serde_json::from_slice(&bytes).unwrap();
                assert!(
                    matches!(control.file, files::Message::Offer { file, .. } if file.id == "movie")
                );
                line(
                    &mut input,
                    json!({"op":"watch","seq":2,"action":{"op":"retry"}}),
                )
                .await;
                let retry = until(&mut rx, |s| s["seq"] == 2).await;
                assert!(retry["error"].is_null());
                assert_eq!(retry["watch_stream"], "negotiating");
                acknowledge_retry_probe(&conn).await;
                let (mut first, cancelled) = retry_header(&conn, 0).await;
                assert!(first.read_to_end(0).await.unwrap().is_empty());
                let mut partial = conn.open_uni().await.unwrap();
                partial.write_all(b"lalia/").await.unwrap();
                assert_eq!(
                    transport::exchange(&conn, &post("3")).await.unwrap(),
                    Ack::ACCEPTED
                );
                line(
                    &mut input,
                    json!({"op":"watch","seq":5,"action":{"op":"abandon"}}),
                )
                .await;
                let stopped = until(&mut rx, |s| s["seq"] == 5).await;
                assert_eq!(stopped["watch_stream"], "offline");
                line(
                    &mut input,
                    json!({"op":"watch","seq":6,"action":{"op":"retry"}}),
                )
                .await;
                until(&mut rx, |s| s["seq"] == 6).await;
                acknowledge_retry_probe(&conn).await;
                let (_, current) = retry_header(&conn, 0).await;
                assert_ne!(current, cancelled);
                let stale = answer(&conn, 6, cancelled).await;
                assert!(stale.stopped().await.unwrap().is_some());
                // The peer cancelled its own crossed proposal before
                // seeing ours. Its late header must not consume our retry.
                let _late = answer(&conn, 7, 0).await;
                let (mut provisional, ours) = retry_header(&conn, 7).await;
                assert_eq!(ours, current);
                let mut stalled = conn.open_uni().await.unwrap();
                stalled.write_all(b"lalia/retry\n").await.unwrap();
                let mut stream = conn.open_uni().await.unwrap();
                stream.write_all(b"lalia/retry\n").await.unwrap();
                stream.write_all(&8u64.to_be_bytes()).await.unwrap();
                // Several obsolete answers finish before the valid one.
                // None may displace it, even alongside a stalled header.
                for _ in 0..3 {
                    let obsolete = answer(&conn, 6, cancelled).await;
                    assert!(obsolete.stopped().await.unwrap().is_some());
                }
                stream.write_all(&current.to_be_bytes()).await.unwrap();
                let (mut outgoing, ours) = retry_header(&conn, 8).await;
                assert_eq!(ours, current);
                assert!(provisional.read_exact(&mut [0]).await.is_err());
                let mut echo = [0; 8];
                outgoing.read_exact(&mut echo).await.unwrap();
                assert_eq!(u64::from_be_bytes(echo), 8);
                assert_eq!(
                    transport::exchange(&conn, &post("4")).await.unwrap(),
                    Ack::ACCEPTED
                );
                let waiting = until(&mut rx, |s| s["rows"].as_array().unwrap().len() == 5).await;
                assert_eq!(waiting["watch_stream"], "negotiating");
                stream.write_all(&current.to_be_bytes()).await.unwrap();
                let restored = until(&mut rx, |s| s["watch_available"] == true).await;
                assert_eq!(restored["online"], true);
                let refusal = Ack::Rejected {
                    reason: "not taking this offer".into(),
                };
                held.write_all(&serde_json::to_vec(&refusal).unwrap())
                    .await
                    .unwrap();
                held.finish().unwrap();
                let refused = until(&mut rx, |s| s["error"] == "file_handoff_failed").await;
                assert_eq!(refused["watch_available"], true);
                assert_eq!(
                    refused["files"][0]["handoff_errors"]["offer"]["reason"],
                    "rejected"
                );
                // Let the peer's next proposal overtake the old reset.
                // The healthy pair must not be replaced until it closes.
                let ahead = answer(&conn, 9, 0).await;
                assert!(ahead.stopped().await.unwrap().is_some());
                let room = &restored["watch"];
                line(
                    &mut input,
                    json!({"op":"watch","seq":3,"session":room["session"],
                    "revision":room["revision"],"action":{"op":"resume"}}),
                )
                .await;
                let pending = until(&mut rx, |s| s["watch"]["pending"] == true).await;
                let room = &pending["watch"];
                assert_eq!(room["pending"], true);
                stream.reset(0x57415443u32.into()).unwrap();
                let interrupted = until(&mut rx, |s| s["seq"] == 3).await;
                assert_eq!(interrupted["error_kind"], "disconnected");
                assert_eq!(interrupted["watch"]["session"], room["session"]);
                let (mut response, fresh) = retry_header(&conn, 9).await;
                let mut replacement = answer(&conn, 9, fresh).await;
                replacement.write_all(&fresh.to_be_bytes()).await.unwrap();
                response.read_exact(&mut echo).await.unwrap();
                assert_eq!(u64::from_be_bytes(echo), 9);
                let ready = until(&mut rx, |s| s["watch_available"] == true).await;
                let room = &ready["watch"];
                line(
                    &mut input,
                    json!({"op":"watch","seq":8,"session":room["session"],
                    "revision":room["revision"],"action":{"op":"resume"}}),
                )
                .await;
                let pending = until(&mut rx, |s| s["watch"]["pending"] == true).await;
                let ahead = answer(&conn, 10, 0).await;
                assert!(ahead.stopped().await.unwrap().is_some());
                line(
                    &mut input,
                    json!({"op":"watch","seq":4,"session":pending["watch"]["session"],
                    "action":{"op":"escape"}}),
                )
                .await;
                let cancelled = until(&mut rx, |s| s["seq"] == 8).await;
                assert_eq!(cancelled["error_kind"], "disconnected");
                let escaped = until(&mut rx, |s| s["seq"] == 4).await;
                assert!(escaped["error"].is_null() && escaped["watch"].is_null());
                assert_eq!(escaped["watch_available"], false);
                let (mut response, fresh) = retry_header(&conn, 10).await;
                let mut next = answer(&conn, 10, fresh).await;
                next.write_all(&fresh.to_be_bytes()).await.unwrap();
                response.read_exact(&mut echo).await.unwrap();
                assert_eq!(u64::from_be_bytes(echo), 10);
                let ready = until(&mut rx, |s| s["watch_available"] == true).await;
                assert!(ready["watch"].is_null());
                assert_eq!(
                    transport::exchange(&conn, &post("5")).await.unwrap(),
                    Ack::ACCEPTED
                );
                drop(input);
                Ok(())
            };
            tokio::try_join!(
                run(
                    dir,
                    b,
                    ba,
                    driver,
                    reqwest::RequestBuilder::send,
                    BufReader::new(read),
                    move |s| {
                        tx.send(s).ok();
                        Ok(())
                    }
                ),
                exercise,
            )
            .unwrap();
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watch_commands_cross_and_supersession_interrupts_both_drivers() {
        socket_test(watch_exchange()).await;
    }

    #[tokio::test]
    async fn either_or_both_peers_can_retry_after_escape() {
        socket_test(async {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let a = local(dirs[0].path()).await;
            let b = local(dirs[1].path()).await;
            let (ab, ba) = tokio::join!(a.connect(b.addr(), transport::ALPN), async {
                b.accept().await.unwrap().await.unwrap()
            });
            let mut left = cinema::Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
            let mut right = cinema::Cinema::new(Peer::new("b".into(), "a".into()), [2; 16]);
            let ab = ab.unwrap();
            left.install(ab.clone());
            right.install(ba.clone());
            async fn wait(peer: &mut cinema::Cinema, state: &str) {
                loop {
                    let mut snapshot = json!({});
                    peer.decorate(&mut snapshot);
                    if snapshot["watch_stream"] == state {
                        break;
                    }
                    if let Some(effect) = peer.next().await {
                        assert!(effect.seq.is_none() && effect.error.is_none(), "{effect:?}");
                    }
                }
            }
            tokio::join!(wait(&mut left, "ready"), wait(&mut right, "ready"));
            for (a, b) in [(true, false), (false, true), (true, true)] {
                let command = left.line(&serde_json::to_vec(&host()).unwrap()).unwrap();
                assert!(command.send.is_some());
                let mut snapshot = json!({});
                left.decorate(&mut snapshot);
                let escape = json!({"op":"watch","seq":2,"session":snapshot["watch"]["session"],
                    "action":{"op":"escape"}});
                let done = left.line(&serde_json::to_vec(&escape).unwrap()).unwrap();
                assert_eq!(
                    done.reset,
                    Some(Reset::Escape {
                        interrupted: Some(1)
                    })
                );
                wait(&mut right, "offline").await;
                // Neither side can process the other's proposal until both
                // local actions have run, even on a very fast loopback.
                for (peer, propose) in [(&mut left, a), (&mut right, b)] {
                    if propose {
                        let retry = br#"{"op":"watch","seq":3,"action":{"op":"retry"}}"#;
                        assert_eq!(peer.line(retry).unwrap().reset, Some(Reset::Retry));
                    }
                }
                tokio::join!(
                    wait(&mut left, "ready"),
                    wait(&mut right, "ready"),
                    async {
                        if a {
                            acknowledge_retry_probe(&ba).await
                        }
                    },
                    async {
                        if b {
                            acknowledge_retry_probe(&ab).await
                        }
                    }
                );
            }
        })
        .await;
    }

    async fn watch_exchange() {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut ends = [local(dirs[0].path()).await, local(dirs[1].path()).await];
        ends.sort_by_key(Endpoint::id);
        let [a, b] = ends;
        let ab = pair(&a, &b);
        let ba = pair(&b, &a);
        let pa = Peer::new(a.id().to_string(), b.id().to_string());
        let pb = Peer::new(b.id().to_string(), a.id().to_string());
        let [dir_a, dir_b] = dirs;
        let da = Paired::open(&dir_a.path().join("chat"), pa).unwrap();
        let db = Paired::open(&dir_b.path().join("chat"), pb).unwrap();
        let (mut input_a, read_a) = tokio::io::duplex(1024);
        let (mut input_b, read_b) = tokio::io::duplex(1024);
        let (tx_a, mut rx_a) = mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        let addr = b.addr();
        let dialer = a.clone();
        // Hold B's second command at its pending snapshot, before the writer
        // can send it. A must have issued its own command before B continues.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let mut gate = Some(gate);
        let guest = tokio::spawn(async move {
            run(
                dir_b.path(),
                b,
                ba,
                db,
                reqwest::RequestBuilder::send,
                BufReader::new(read_b),
                move |s| {
                    let stop = s["watch"]["pending"] == true && s["watch"]["revision"] == 1;
                    tx_b.send(s).ok();
                    if stop && let Some(gate) = gate.take() {
                        gate.recv().map_err(io::Error::other)?;
                    }
                    Ok(())
                },
            )
            .await
            .unwrap();
        });
        let exercise = async move {
            let available = |s: &Value| s["watch_available"] == true;
            until(&mut rx_a, available).await;
            until(&mut rx_b, available).await;
            line(&mut input_a, host()).await;
            let preview = until(&mut rx_b, |s| s["watch"]["status"] == "preview").await;
            assert_eq!(preview["watch"]["member_count"], 1);
            let session = &preview["watch"]["session"];
            let cmd = |seq, revision, action: Value| {
                json!({"op":"watch","session":session,
                "seq":seq,"revision":revision,"action":action})
            };
            let offered = until(&mut rx_a, |s| s["seq"] == 1).await;
            assert!(offered["error"].is_null(), "{offered}");
            line(&mut input_b, cmd(2, 0, json!({"op":"join"}))).await;
            let joined = until(&mut rx_b, |s| s["seq"] == 2).await;
            assert_eq!(joined["watch"]["status"], "syncing");
            until(&mut rx_a, |s| s["watch"]["member_count"] == 2).await;

            line(&mut input_b, cmd(3, 1, json!({"op":"request"}))).await;
            until(&mut rx_b, |s| s["watch"]["pending"] == true).await;
            line(
                &mut input_a,
                cmd(4, 1, json!({"op":"seek","position_ms":768000})),
            )
            .await;
            until(&mut rx_a, |s| s["watch"]["pending"] == true).await;
            release.send(()).unwrap();
            let refused = until(&mut rx_b, |s| s["seq"] == 3).await;
            assert_eq!(refused["error"], "stale_revision");
            assert_eq!(refused["error_kind"], "stale_revision");
            assert_eq!(refused["watch"]["position_ms"], 768000);
            let confirmed = until(&mut rx_a, |s| s["seq"] == 4).await;
            assert!(confirmed["error"].is_null(), "{confirmed}");
            assert_eq!(confirmed["watch"]["request_count"], 0);
            line(
                &mut input_b,
                cmd(5, 2, json!({"op":"pause_for_me","position_ms":767999})),
            )
            .await;
            let paused = until(&mut rx_b, |s| s["seq"] == 5).await;
            assert_eq!(paused["watch"]["status"], "paused_here");
            line(
                &mut input_a,
                json!({"op":"submit","chat":"#dev","id":"1","text":"hello"}),
            )
            .await;
            let received = until(&mut rx_b, |s| s["rows"][0]["status"] == "received").await;
            assert_eq!(received["watch"]["position_ms"], 767999);
            row(&mut rx_a, 0, "hello", "sent").await;

            // A second authenticated connection supersedes the first on B.
            // Its late close must not interrupt the reinstalled watch stream.
            let _replacement = dialer.connect(addr, transport::ALPN).await.unwrap();
            let replaced = until(&mut rx_b, |s| s["watch"]["status"] == "interrupted").await;
            assert_eq!(replaced["online"], true);
            let lost = until(&mut rx_a, |s| s["online"] == false).await;
            assert_eq!(lost["watch"]["status"], "interrupted");
            until(&mut rx_a, available).await;
            until(&mut rx_b, available).await;
            line(&mut input_a, cmd(6, 3, json!({"op":"resume"}))).await;
            let resumed = until(&mut rx_a, |s| s["seq"] == 6).await;
            assert!(resumed["error"].is_null(), "{resumed}");
            let again = until(&mut rx_b, |s| s["watch"]["status"] == "preview").await;
            assert_ne!(&again["watch"]["session"], session);
            assert_eq!(again["watch"]["position_ms"], 768000);
            assert_eq!(again["watch"]["member_count"], 1);
            drop((input_a, input_b));
            Ok(())
        };
        tokio::try_join!(
            run(
                dir_a.path(),
                a,
                ab,
                da,
                reqwest::RequestBuilder::send,
                BufReader::new(read_a),
                move |s| {
                    tx_a.send(s).ok();
                    Ok(())
                }
            ),
            exercise,
        )
        .unwrap();
        guest.await.unwrap();
    }

    // Negotiation can succeed or fail before the route reports a loss.
    // Both negotiating and offline have watch_available == false. Check
    // the full stream transition, retaining chat connect and disconnect.
    fn chat_trace(tx: mpsc::UnboundedSender<Value>) -> impl FnMut(Value) -> io::Result<()> {
        let mut online_stream = None;
        let mut rows = Value::Null;
        move |s| {
            let previous = online_stream.take();
            if s["online"] == true {
                online_stream = Some(s["watch_stream"].as_str().unwrap().to_owned());
            }
            if previous.is_some() && online_stream.is_some() && previous != online_stream {
                assert!(s["seq"].is_null() && s["error"].is_null(), "{s}");
                assert_eq!(s["rows"], rows);
            } else {
                rows = s["rows"].clone();
                tx.send(s).ok();
            }
            Ok(())
        }
    }

    async fn exchange(fail_first_save: bool, text_only: bool) {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let a = local(dirs[0].path()).await;
        let b = local(dirs[1].path()).await;
        if text_only {
            let listener = if a.id() < b.id() { &b } else { &a };
            listener.set_alpns(vec![
                b"lalia/other-chat".to_vec(),
                transport::TEXT_ALPN.to_vec(),
            ]);
        }
        let ab = pair(&a, &b);
        let ba = pair(&b, &a);
        let pa = Peer::new(a.id().to_string(), b.id().to_string());
        let pb = Peer::new(b.id().to_string(), a.id().to_string());
        let store_a = dirs[0].path().join("chat");
        let store_b = dirs[1].path().join("chat");
        let da = Paired::open(&store_a, pa.clone()).unwrap();
        let db = Paired::open(&store_b, pb).unwrap();
        if fail_first_save {
            fs::create_dir(&store_b).unwrap();
        }
        let (mut input_a, read_a) = tokio::io::duplex(1024);
        let (mut input_b, read_b) = tokio::io::duplex(1024);
        let (tx_a, mut rx_a) = mpsc::unbounded_channel::<Value>();
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        let exercise = async move {
            let chat = if text_only {
                until(&mut rx_a, |s| s["safe_mode"] == "text_only").await;
                SAFE_CHAT
            } else {
                "#dev"
            };
            line(
                &mut input_a,
                json!({"op":"submit","chat":chat,"id":"1","text":"hello"}),
            )
            .await;
            let (original, sent) = tokio::join!(row(&mut rx_b, 0, "hello", "received"), async {
                if fail_first_save {
                    // Observe loss after a real send, not just a second dial
                    // racing with startup while the message was queued.
                    let sending = row(&mut rx_a, 0, "hello", "sending").await;
                    assert_eq!(sending["attempt"], 1);
                    loop {
                        let s = rx_a.recv().await.unwrap();
                        assert!(s["error"].is_null(), "{s}");
                        let post = &s["rows"][0];
                        assert_eq!(post["attempt"], 1);
                        if s["online"] == false {
                            assert!(matches!(
                                post["status"].as_str(),
                                Some("queued" | "unconfirmed")
                            ));
                            break;
                        }
                        assert_eq!(post["status"], "unconfirmed");
                    }
                }
                row(&mut rx_a, 0, "hello", "sent").await
            },);
            assert_eq!(sent["peer"], true);
            assert_eq!(sent["attempt"], if fail_first_save { 2 } else { 1 });
            if text_only {
                line(
                    &mut input_b,
                    json!({"op":"submit","chat":SAFE_CHAT,"id":"1","text":"hi"}),
                )
                .await;
                let (received, sent) = tokio::join!(
                    row(&mut rx_a, 1, "hi", "received"),
                    row(&mut rx_b, 1, "hi", "sent"),
                );
                assert_eq!(
                    received["id"],
                    format!("{}:1", received["author"].as_str().unwrap())
                );
                assert_eq!(sent["peer"], true);
                for (input, rx) in [(&mut input_a, &mut rx_a), (&mut input_b, &mut rx_b)] {
                    line(input, json!({"op":"snapshot","seq":7})).await;
                    let view = until(rx, |s| s["seq"] == 7).await;
                    assert_eq!(view["online"], true);
                    assert_eq!(view["safe_mode"], "text_only");
                    assert_eq!(view["watch_available"], false);
                }
                return Ok(());
            }
            // Exercise a private response while the other peer is online.
            line(
                &mut input_a,
                json!({"op":"invite_create","seq":3,
                "policy":{"relay":"https://invite.example.org/"}}),
            )
            .await;
            let created = rx_a.recv().await.unwrap();
            assert_eq!(created["seq"], 3);
            assert!(created["invite_created"]["link"].is_string());
            // Same client ID on the second device must not collide.
            let reply =
                json!({"op":"submit","chat":"#dev","id":"1","text":"hi","reply":original["id"]});
            input_b
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
            let (reply, _) = tokio::join!(
                row(&mut rx_a, 1, "hi", "received"),
                row(&mut rx_b, 1, "hi", "sent"),
            );
            assert_eq!(reply["reply"], "1");
            let react = json!({"op":"react","chat":"#dev","msg":original["id"],
                "emoji":"👍","want":true,"opid":"like"});
            input_b
                .write_all(format!("{react}\n").as_bytes())
                .await
                .unwrap();
            let pending = rx_b.recv().await.unwrap();
            assert_eq!(pending["rows"][0]["reactions"]["👍"]["pending"], true);
            let reacted = rx_a.recv().await.unwrap();
            assert_eq!(
                reacted["rows"][0]["reactions"]["👍"]["members"],
                json!([reply["author"]])
            );
            let settled = rx_b.recv().await.unwrap();
            assert_eq!(settled["rows"][0]["reactions"]["👍"]["pending"], false);
            // Presence alone wakes the recipient. A blur sent before
            // the first handoff completes must also reach them, without
            // an extra unsolicited acknowledgment snapshot at the sender.
            for (seq, offset) in [(1, Some(0)), (2, None)] {
                let cmd = json!({"op":"doc_selection","chat":"#dev","id":"notes",
                    "base":0,"anchor":offset,"head":offset,"seq":seq});
                input_a
                    .write_all(format!("{cmd}\n").as_bytes())
                    .await
                    .unwrap();
            }
            for seq in 1..=2 {
                let local = rx_a.recv().await.unwrap();
                assert_eq!(local["seq"], seq, "{local}");
                assert!(local["error"].is_null(), "{local}");
                let received = rx_b.recv().await.unwrap();
                assert!(received["seq"].is_null());
                let doc = &received["docs"][0];
                let expected = if seq == 1 {
                    json!([{"member":doc["editors"][1],"anchor":0,"head":0}])
                } else {
                    json!([])
                };
                assert_eq!(doc["selections"], expected);
            }
            drop((input_a, input_b));
            Ok(())
        };
        let mut recovered = false;
        let recovery = &mut recovered;
        let mut trace_a = chat_trace(tx_a);
        let mut trace_b = chat_trace(tx_b);
        // Each driver owns its sender so even a clean early exit wakes row().
        tokio::try_join!(
            run(
                dirs[0].path(),
                a,
                ab,
                da,
                reqwest::RequestBuilder::send,
                BufReader::new(read_a),
                move |v| {
                    assert_eq!(v.get("invite_created").is_some(), v["seq"] == 3);
                    trace_a(v)
                }
            ),
            run(
                dirs[1].path(),
                b,
                ba,
                db,
                reqwest::RequestBuilder::send,
                BufReader::new(read_b),
                move |v| {
                    assert!(v.get("invite_created").is_none());
                    assert!(!v.to_string().contains("lalia:invite/"));
                    if fail_first_save && !*recovery && v["error"].is_string() {
                        assert_eq!(v["seq"], Value::Null);
                        assert_eq!(v["rows"], json!([]));
                        fs::remove_dir(&store_b)?;
                        *recovery = true;
                        return Ok(());
                    }
                    trace_b(v)
                }
            ),
            exercise,
        )
        .unwrap();
        assert_eq!(recovered, fail_first_save);
        let mut restored = Driver::paired(&store_a, pa.with_safe_chat().unwrap()).unwrap();
        let snapshot = restored.snapshot(None, None);
        assert_eq!(snapshot["rows"].as_array().unwrap().len(), 2);
        if text_only {
            assert_eq!(snapshot["rows"][1]["text"], "hi");
            assert!(snapshot["rows"][1]["reply"].is_null());
        } else {
            assert_eq!(snapshot["rows"][1]["reply"], "1");
        }
    }
}
