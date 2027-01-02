//! The call forwarder. Public operation requires the operator's admission
//! service. An explicit device list is only available on loopback.
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use iroh::endpoint::{Connection as Quic, QuicTransportConfig, RecvStream, VarInt, presets};
use iroh::{Endpoint, EndpointId, RelayMode, SecretKey};
use lalia_forward::{Channel, control, header, picture};
use lalia_proto::ids::DeviceId;
use lalia_proto::live::forward::{
    ALPN, Carries, Connection, Declaration, Media, Server, Source, Status, Tells,
};
use lalia_screen::Queue;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
mod admission;

const CONNECTIONS: usize = 256;
const PENDING: usize = 64;
const VALIDATE: usize = 16;
const PORT: u16 = 443;

enum Policy {
    Local(BTreeSet<EndpointId>),
    #[cfg(target_os = "linux")]
    Operator(admission::Admission),
}

trait Admits: Send + Sync + 'static {
    fn admits(&self, id: EndpointId) -> impl Future<Output = bool> + Send;
}

impl Admits for Policy {
    async fn admits(&self, id: EndpointId) -> bool {
        match self {
            Self::Local(devices) => devices.contains(&id),
            #[cfg(target_os = "linux")]
            Self::Operator(approval) => approval.admits(id).await,
        }
    }
}

fn read_key(path: &Path) -> Result<SecretKey> {
    let key = Zeroizing::new(std::fs::read(path)?);
    Ok(SecretKey::from_bytes(
        key.as_slice().try_into().context("expected 32 bytes")?,
    ))
}

// A fresh endpoint must get an explicit refusal on each listener. In
// the isolated deployment trial also exercise a known, admitted device.
async fn check(server: EndpointId, member: Option<SecretKey>) -> Result<()> {
    use iroh::{EndpointAddr, endpoint::ConnectionError};
    use std::net::{IpAddr, Ipv6Addr, SocketAddr};
    for ip in [
        IpAddr::from(Ipv4Addr::LOCALHOST),
        IpAddr::from(Ipv6Addr::LOCALHOST),
    ] {
        let client = Endpoint::builder(presets::Minimal)
            .secret_key(member.clone().unwrap_or_else(SecretKey::generate))
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr((ip, 0))?
            .bind()
            .await?;
        let addr = EndpointAddr::new(server).with_ip_addr(SocketAddr::new(ip, PORT));
        let conn = client.connect(addr, ALPN).await?;
        let reply = async {
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&Tells::default().encode(1)?).await?;
            let report = Carries::decode(&control(&mut recv).await?)?;
            ensure!(
                report.number == 1 && report.gives.is_empty() && report.takes.is_empty(),
                "invalid reply"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if member.is_some() {
            reply?;
        } else {
            ensure!(reply.is_err(), "unknown device admitted");
            ensure!(
                matches!(conn.closed().await, ConnectionError::ApplicationClosed(close)
                if close.error_code == 1u32.into() && close.reason == b"not admitted"[..]),
                "expected an explicit refusal"
            );
        }
        client.close().await;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_key(path: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let key = SecretKey::generate();
    let mut file = std::fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&*Zeroizing::new(key.to_bytes()))?;
    file.sync_all()?;
    println!("{}", key.public());
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let builder = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports();
    let (builder, key, policy) = match args.as_slice() {
        [
            mode @ ("--loopback" | "--loopback-dual"),
            port,
            path,
            devices @ ..,
        ] => {
            let devices = devices
                .iter()
                .map(|s| s.parse::<EndpointId>())
                .collect::<Result<BTreeSet<_>, _>>()?;
            ensure!(!devices.is_empty(), "no devices admitted");
            let builder = builder.bind_addr((Ipv4Addr::LOCALHOST, port.parse::<u16>()?))?;
            let builder = if *mode == "--loopback-dual" {
                builder.bind_addr((std::net::Ipv6Addr::LOCALHOST, 0))?
            } else {
                builder
            };
            (builder, read_key(Path::new(path))?, Policy::Local(devices))
        }
        #[cfg(target_os = "linux")]
        ["--serve"] => {
            let dir = std::env::var_os("CREDENTIALS_DIRECTORY").context("missing credentials")?;
            let key = read_key(&Path::new(&dir).join("host.key"))?;
            let admission = admission::Admission::open()?;
            (
                builder
                    .bind_addr((Ipv4Addr::UNSPECIFIED, PORT))?
                    .bind_addr((std::net::Ipv6Addr::UNSPECIFIED, PORT))?,
                key,
                Policy::Operator(admission),
            )
        }
        #[cfg(target_os = "linux")]
        ["--create-key", path] => return install_key(Path::new(path)),
        ["--id", path] => {
            println!("{}", read_key(Path::new(path))?.public());
            return Ok(());
        }
        ["--check", id] => return check(id.parse()?, None).await,
        ["--check", id, path] => return check(id.parse()?, Some(read_key(Path::new(path))?)).await,
        _ => anyhow::bail!(
            "expected --serve, --create-key FILE, --id FILE, --check ID [MEMBER_FILE] or --loopback PORT KEY_FILE DEVICE..."
        ),
    };
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(4))
        .receive_window(VarInt::from_u32(8 << 20))
        .send_window(2 << 20)
        .datagram_send_buffer_size(4096)
        .build();
    let endpoint = builder
        .secret_key(key)
        .transport_config(transport)
        .bind()
        .await?;
    if !matches!(policy, Policy::Local(_)) {
        let bound = endpoint.bound_sockets();
        ensure!(
            bound.len() == 2
                && bound.iter().all(|addr| addr.port() == PORT)
                && bound[0].is_ipv4() != bound[1].is_ipv4(),
            "need UDP 443 on both families"
        );
        #[cfg(target_os = "linux")]
        if let Some(path) = std::env::var_os("NOTIFY_SOCKET") {
            std::os::unix::net::UnixDatagram::unbound()?.send_to(b"READY=1", path)?;
        }
    }
    let sockets = endpoint.bound_sockets();
    let v4 = sockets.iter().find(|a| a.is_ipv4()).context("need IPv4")?;
    if args[0] == "--loopback-dual" {
        let v6 = sockets.iter().find(|a| a.is_ipv6()).context("need IPv6")?;
        println!("{} {v4} {v6}", endpoint.id());
    } else {
        println!("{} {v4}", endpoint.id());
    }
    let operator = !matches!(policy, Policy::Local(_));
    serve(endpoint, policy, operator).await
}

async fn serve(endpoint: Endpoint, policy: impl Admits, operator: bool) -> Result<()> {
    let pending = Arc::new(Semaphore::new(PENDING));
    let admitted = Arc::new(Semaphore::new(CONNECTIONS));
    let policy = Arc::new(policy);
    let state = Arc::new(Mutex::new(State::new(operator)));
    let mut jobs = JoinSet::new();
    loop {
        tokio::select! {
            Some(result)=jobs.join_next()=>result?,
            incoming=endpoint.accept()=>{
                let Some(incoming)=incoming else {return Ok(())};
                if PENDING - pending.available_permits() >= VALIDATE && !incoming.remote_addr_validated() {
                    incoming.retry().ok();
                    continue;
                }
                let Ok(check) = pending.clone().try_acquire_owned() else {
                    incoming.refuse();
                    state.lock().unwrap().rejected();
                    continue;
                };
                let admitted = admitted.clone();
                let policy=policy.clone();
                let state=state.clone();
                jobs.spawn(async move {
                    let Ok(quic)=incoming.await else {return};
                    let allowed = policy.admits(quic.remote_id()).await;
                    drop(check);
                    let Some(_place) = allowed.then(|| admitted.try_acquire_owned()).and_then(Result::ok) else {
                        state.lock().unwrap().rejected();
                        quic.close(1u32.into(),b"not admitted");
                        return;
                    };
                    let device=DeviceId::from_bytes(*quic.remote_id().as_bytes());
                    let (id,reports)=state.lock().unwrap().connect(device,quic.clone());
                    let result=run(&state,id,&quic,reports).await;
                    state.lock().unwrap().end(id);
                    quic.close(u32::from(result.is_err()).into(),b"session ended");
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::EndpointAddr;

    struct Checks(tokio::sync::mpsc::Sender<tokio::sync::oneshot::Sender<bool>>);

    impl Admits for Checks {
        async fn admits(&self, _: EndpointId) -> bool {
            let (answer, wait) = tokio::sync::oneshot::channel();
            self.0.send(answer).await.unwrap();
            wait.await.unwrap()
        }
    }

    async fn endpoint() -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .bind()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn pending_checks_do_not_displace_a_call_or_block_the_next_friend() {
        let server = endpoint().await;
        let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
        let (checks, mut answers) = tokio::sync::mpsc::channel(1);
        let job = tokio::spawn(serve(server.clone(), Checks(checks), false));
        let friend = endpoint().await;
        let call = friend.connect(addr.clone(), ALPN).await.unwrap();
        let group = lalia_node::link_io::key_exchange(&call).map(u16::from);
        assert_eq!(group, Some(0x11ec), "not X25519MLKEM768");
        answers.recv().await.unwrap().send(true).unwrap();
        let (mut send, mut recv) = call.open_bi().await.unwrap();
        send.write_all(&Tells::default().encode(1).unwrap())
            .await
            .unwrap();
        assert_eq!(
            Carries::decode(&control(&mut recv).await.unwrap())
                .unwrap()
                .number,
            1
        );

        let mut held = Vec::new();
        for _ in 0..PENDING {
            let stranger = endpoint().await;
            let quic = stranger.connect(addr.clone(), ALPN).await.unwrap();
            held.push((stranger, quic, answers.recv().await.unwrap()));
        }
        let next = endpoint().await;
        assert!(next.connect(addr.clone(), ALPN).await.is_err());
        send.write_all(&Tells::default().encode(2).unwrap())
            .await
            .unwrap();
        assert_eq!(
            Carries::decode(&control(&mut recv).await.unwrap())
                .unwrap()
                .number,
            2
        );
        for (_, quic, answer) in held {
            answer.send(false).unwrap();
            quic.closed().await;
        }
        let joined = next.connect(addr, ALPN).await.unwrap();
        answers.recv().await.unwrap().send(true).unwrap();
        let (mut send, mut recv) = joined.open_bi().await.unwrap();
        send.write_all(&Tells::default().encode(1).unwrap())
            .await
            .unwrap();
        assert_eq!(
            Carries::decode(&control(&mut recv).await.unwrap())
                .unwrap()
                .number,
            1
        );
        server.close().await;
        job.await.unwrap().unwrap();
    }
}

type Shared = Arc<Mutex<State>>;
struct State {
    start: Instant,
    table: Server,
    peers: BTreeMap<Connection, Peer>,
    totals: Totals,
}

#[derive(Default)]
struct Totals {
    next: Option<u64>,
    admitted: u64,
    rejected: u64,
    discarded: u64,
    media_bytes: u64,
    voice_bytes: u64,
}
struct Peer {
    channel: Arc<Channel>,
    reports: watch::Sender<Option<Carries>>,
    sends: BTreeMap<Source, (u64, Queue)>,
}

impl State {
    fn new(operator: bool) -> Self {
        Self {
            start: Instant::now(),
            table: Server::default(),
            peers: BTreeMap::new(),
            totals: Totals {
                next: operator.then_some(60),
                ..Totals::default()
            },
        }
    }
    fn rejected(&mut self) {
        self.totals.rejected += 1;
        self.log();
    }

    // Cumulative totals, at most once a minute on activity. No addresses,
    // device ids, media, bearer tokens or key material.
    fn log(&mut self) {
        let totals = &mut self.totals;
        let Some(next) = totals.next else { return };
        let seconds = self.start.elapsed().as_secs();
        if seconds < next {
            return;
        }
        totals.next = Some(seconds + 60);
        let queues: usize = self.peers.values().map(|p| p.sends.len()).sum();
        eprintln!(
            "seconds={seconds} active={} admitted={} rejected={} queues={queues} discarded={} media_bytes={} voice_bytes={}",
            self.peers.len(),
            totals.admitted,
            totals.rejected,
            totals.discarded,
            totals.media_bytes,
            totals.voice_bytes
        );
    }
    fn connect(
        &mut self,
        device: DeviceId,
        quic: Quic,
    ) -> (Connection, watch::Receiver<Option<Carries>>) {
        let (id, old) = self.table.connect(device);
        self.totals.admitted += 1;
        if let Some(old) = old.and_then(|old| self.peers.remove(&old)) {
            old.channel.0.close(2u32.into(), b"replaced");
        }
        let (reports, rx) = watch::channel(None);
        self.peers.insert(
            id,
            Peer {
                channel: Arc::new(Channel(quic)),
                reports,
                sends: BTreeMap::new(),
            },
        );
        self.publish();
        (id, rx)
    }
    fn end(&mut self, id: Connection) {
        self.peers.remove(&id);
        self.table.end(id);
        self.publish();
    }
    fn publish(&mut self) {
        self.log();
        self.table.reports_changed();
        for (&id, peer) in &mut self.peers {
            let Some(report) = self.table.carries(id) else {
                continue;
            };
            // Withdraw the queue, including outstanding QUIC writes, as
            // soon as either declaration of interest goes away.
            peer.sends
                .retain(|source, _| report.takes.get(source) == Some(&Status::Flows));
            if report.number != 0 {
                peer.reports.send_if_modified(|last| {
                    if last.as_ref() == Some(&report) {
                        return false;
                    }
                    *last = Some(report);
                    true
                });
            }
        }
    }

    fn copy(&mut self, id: Connection, media: Media, first: bool, packet: Bytes) -> bool {
        let sent = self.forward(id, media, first, packet);
        self.totals.discarded += u64::from(!sent);
        self.log();
        if self.table.reports_changed() {
            self.publish();
        }
        sent
    }

    fn forward(&mut self, id: Connection, media: Media, first: bool, packet: Bytes) -> bool {
        let bytes = packet.len() + if first { Media::LEN } else { 0 };
        let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(to) = self.table.recipients(
            id,
            media.source.route,
            now,
            u64::try_from(bytes).unwrap_or(u64::MAX),
        ) else {
            return false;
        };
        let prefix = first.then(|| Bytes::copy_from_slice(&media.encode()));
        let outgoing = u64::try_from(bytes * to.len()).unwrap();
        self.totals.media_bytes += outgoing;
        if media.source.route.stream == 0 {
            self.totals.voice_bytes += outgoing;
        }
        for target in to {
            let Some(peer) = self.peers.get_mut(target) else {
                continue;
            };
            if media.group == 0 {
                if peer.channel.0.send_datagram(packet.clone()).is_err() {
                    self.totals.discarded += 1;
                }
                continue;
            }
            if first {
                let (latest, queue) = peer
                    .sends
                    .entry(media.source)
                    .or_insert_with(|| (0, Queue::new(Handle::current(), peer.channel.clone())));
                if media.group > *latest {
                    *latest = media.group;
                    queue.push(prefix.clone(), packet.clone());
                }
            } else if let Some((latest, queue)) = peer.sends.get_mut(&media.source)
                && *latest == media.group
            {
                queue.push(None, packet.clone());
            }
        }
        true
    }
}

async fn group(state: Shared, id: Connection, mut recv: RecvStream) {
    let Ok(media) = header(&mut recv).await else {
        return;
    };
    if media.source.giver != id.device || media.source.route.stream == 0 {
        return;
    }
    let mut first = true;
    while let Ok(packet) = picture(&mut recv).await {
        if !state
            .lock()
            .unwrap()
            .copy(id, media, first, packet.freeze())
        {
            return;
        }
        first = false;
    }
}

async fn run(
    state: &Shared,
    id: Connection,
    quic: &Quic,
    mut reports: watch::Receiver<Option<Carries>>,
) -> Result<()> {
    let (mut send, mut recv) = quic.accept_bi().await?;
    let read = async {
        loop {
            let (number, tells) = Tells::decode(&control(&mut recv).await?)?;
            let mut state = state.lock().unwrap();
            let now = u64::try_from(state.start.elapsed().as_millis()).unwrap_or(u64::MAX);
            state.table.advance(now);
            match state.table.tell(id, number, tells) {
                Declaration::Applied => state.publish(),
                Declaration::Stale => {
                    if state.table.reports_changed() {
                        state.publish();
                    }
                }
                Declaration::TooLarge => anyhow::bail!("oversized declaration"),
            }
        }
    };
    let write = async {
        loop {
            reports.changed().await?;
            let raw = reports
                .borrow_and_update()
                .as_ref()
                .context("missing report")?
                .encode()?;
            send.write_all(&raw).await?;
        }
    };
    let pictures = async {
        let mut groups = JoinSet::new();
        loop {
            tokio::select! {
                Some(done)=groups.join_next()=>done?,
                recv=quic.accept_uni(), if groups.len()<4=>{
                    groups.spawn(group(state.clone(),id,recv?));
                }
            }
        }
    };
    let sound = async {
        loop {
            let packet = quic.read_datagram().await?;
            if let Some((media, body)) = Media::split(&packet)
                && media.source.giver == id.device
                && media.group == 0
                && body.len() > Media::OVERHEAD
            {
                state.lock().unwrap().copy(id, media, false, packet);
            }
        }
    };
    tokio::select! {
        result=read=>result,
        result=write=>result,
        result=pictures=>result,
        result=sound=>result,
        _=quic.closed()=>Ok(()),
    }
}
