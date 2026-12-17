//! Random access to an authorized General offer. Cache ciphertext proofs,
//! not an export, and never treat possession of a block as permission.
use super::*;
use lalia::{
    blob::network::{MAX_PROOF, PLAY_BLOCK, PlayIndex, decode_block},
    network_sync::BlockRequest,
};
use std::{
    collections::VecDeque,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{sync::OnceCell, task::spawn_blocking};

const KEEP: usize = 32;

#[cfg(all(test, target_os = "linux"))]
#[path = "rename_transfers.rs"]
mod rename_transfers;

type Proof = Arc<Vec<u8>>;
type Index = Arc<OnceCell<PlayIndex>>;

#[derive(Default)]
struct Cache {
    proofs: VecDeque<(Id, u64, Proof)>,
    indexes: VecDeque<(Id, Index)>,
}

impl Cache {
    fn proof(&self, event: Id, index: u64) -> Option<Proof> {
        self.proofs
            .iter()
            .find(|(id, n, _)| (*id, *n) == (event, index))
            .map(|(_, _, proof)| proof.clone())
    }

    fn index(&mut self, event: Id) -> Index {
        if let Some((_, old)) = self.indexes.iter().find(|(id, _)| *id == event) {
            return old.clone();
        }
        let cell = Index::default();
        self.indexes.push_front((event, cell.clone()));
        self.indexes.truncate(2);
        cell
    }
}

#[derive(Default)]
pub(super) struct Playback {
    cache: Arc<Mutex<Cache>>,
    player: Option<Player>,
}

struct Player {
    event: Id,
    media: String,
    verified: Arc<AtomicBool>,
    local: Arc<OnceLock<Local>>,
    // Detaching consumes the only sender. Re-admission cannot supply
    // routes to this reader, even when the media identity is unchanged.
    routes: Option<watch::Sender<Sources>>,
    task: tokio::task::JoinHandle<()>,
}

enum Sources {
    // The old routes have been revoked but the new projection has not
    // yet decided between fresh routes and permanent local playback.
    Pending,
    LocalOnly,
    Ready {
        peers: Vec<Connection>,
        // A new projection after revocation gets a fresh token, even if
        // it supplies the very same connections immediately.
        epoch: Arc<()>,
    },
}

impl Sources {
    fn ready(links: &BTreeMap<EndpointId, Live>) -> Self {
        Self::Ready {
            peers: full_links(links),
            epoch: Arc::new(()),
        }
    }

    fn permits(&self, token: &Arc<()>) -> bool {
        matches!(self, Self::Ready { epoch, .. } if Arc::ptr_eq(epoch, token))
    }
}

impl Player {
    fn detach(&mut self) {
        if let Some(routes) = self.routes.take() {
            routes.send_replace(Sources::LocalOnly);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.detach();
        self.task.abort();
    }
}

impl Playback {
    pub(super) fn playing(&self, event: Id) -> bool {
        self.player.as_ref().is_some_and(|p| {
            p.routes.is_some()
                && p.event == event
                && !p.task.is_finished()
                && p.verified.load(Ordering::Acquire)
        })
    }

    pub(super) fn invalidate_except(&mut self, permitted: &BTreeSet<Id>) {
        if let Some(player) = &self.player
            && let Some(routes) = &player.routes
            && !permitted.contains(&player.event)
        {
            routes.send_replace(Sources::Pending);
        }
    }

    pub(super) fn refresh(
        &mut self,
        permitted: &BTreeSet<Id>,
        links: &BTreeMap<EndpointId, Live>,
        solo: Option<&str>,
    ) -> bool {
        if let Some(player) = &mut self.player {
            let watching = solo == Some(player.media.as_str());
            if player.task.is_finished() || player.routes.is_none() && !watching {
                self.player = None;
            } else if let Some(routes) = &player.routes {
                if permitted.contains(&player.event) {
                    routes.send_modify(|r| match r {
                        Sources::Ready { peers, .. } => *peers = full_links(links),
                        Sources::Pending => *r = Sources::ready(links),
                        Sources::LocalOnly => unreachable!("detached player has no sender"),
                    });
                } else {
                    player.detach();
                    if watching && player.verified.load(Ordering::Acquire) {
                        // Only this already-open socket keeps its local
                        // source and proofs. Future providers and players
                        // use a different cache, even after re-admission.
                        let old = std::mem::take(&mut self.cache);
                        let mut cache = old.lock().unwrap();
                        cache.proofs.retain(|(event, ..)| *event == player.event);
                        cache.indexes.clear();
                    } else {
                        self.player = None;
                    }
                }
            }
        }
        let mut cache = self.cache.lock().unwrap();
        cache.proofs.retain(|(event, ..)| permitted.contains(event));
        cache.indexes.retain(|(event, _)| permitted.contains(event));
        self.player.as_ref().is_some_and(|p| p.routes.is_none())
    }
}

fn full_links(links: &BTreeMap<EndpointId, Live>) -> Vec<Connection> {
    links
        .values()
        .map(|l| &l.connection)
        .filter(|c| c.alpn() == transport::ALPN && c.close_reason().is_none())
        .cloned()
        .collect()
}

struct Local {
    store: Arc<BlobStore>,
    object: FileObject,
    index: Index,
}

impl Local {
    async fn encode(&self, block: u64) -> io::Result<Proof> {
        let index = self.index.clone();
        let store = self.store.clone();
        let object = self.object.clone();
        // Coalesce simultaneous reads by local and remote viewers. If the
        // last waiter goes away, don't keep indexing a movie in the background.
        self.index
            .get_or_try_init(|| async move {
                let (cancel, alive) = oneshot::channel::<()>();
                let built =
                    spawn_blocking(move || PlayIndex::new(&store, &object, || cancel.is_closed()))
                        .await?;
                drop(alive);
                built
            })
            .await?;
        let store = self.store.clone();
        spawn_blocking(move || index.get().unwrap().encode(&store, block).map(Arc::new)).await?
    }
}

impl Files {
    pub(super) fn refresh_player(
        &mut self,
        links: &BTreeMap<EndpointId, Live>,
        allowed: bool,
        solo: Option<&str>,
    ) -> bool {
        // A separate download can finish after the stream was opened.
        if let Some(player) = &self.playback.player
            && player.routes.is_some()
            && player.local.get().is_none()
            && let Some(card) = self.cards.get(&player.event)
            && let Some(source) = self.play_source(card)
        {
            let _ = player.local.set(source);
        }
        let empty = BTreeSet::new();
        self.playback
            .refresh(if allowed { &self.permitted } else { &empty }, links, solo)
    }

    fn play_source(&self, card: &Card) -> Option<Local> {
        matches!(self.saved.get(&card.event), Some(Saved::Cached)).then(|| Local {
            store: self.store.clone(),
            object: card.object.clone(),
            index: self.playback.cache.lock().unwrap().index(card.event),
        })
    }

    pub(in crate::network) fn serve_block(
        &mut self,
        local: EndpointId,
        connection: &Connection,
        request: BlockRequest,
        mut send: SendStream,
    ) {
        let BlockRequest { event, index } = request;
        let Some(card) = self.cards.get(&event) else {
            return;
        };
        if !self.permitted.contains(&event)
            || !card.public_post()
            || index >= card.object.size.div_ceil(PLAY_BLOCK)
            || card.author != local && !self.reshare()
        {
            return;
        }
        let proof = self.playback.cache.lock().unwrap().proof(event, index);
        let source = self.play_source(card);
        if proof.is_none() && source.is_none() {
            return;
        }
        let Some(slot) = self.slots.acquire(connection.remote_id()) else {
            return;
        };
        let mut grant = self.grants.entry(event).or_default().subscribe();
        let stopped = send.stopped();
        let connection = connection.clone();
        while self.serving.try_join_next().is_some() {}
        self.serving.spawn(async move {
            let _slot = slot;
            let serve = async {
                let proof = match proof {
                    Some(proof) => proof,
                    None => source.unwrap().encode(index).await?,
                };
                send.write_all(&proof).await?;
                send.finish()?;
                Ok::<_, io::Error>(())
            };
            tokio::select! {
                biased;
                _ = grant.changed() => { let _ = send.reset(iroh_blobs::protocol::ERR_PERMISSION); }
                _ = connection.closed() => (),
                _ = stopped => (),
                result = serve => if result.is_err() {
                    let _ = send.reset(iroh_blobs::protocol::ERR_INTERNAL);
                },
            }
        });
    }

    #[cfg(target_os = "linux")]
    pub(super) fn stream(
        &mut self,
        action: &Value,
        links: &BTreeMap<EndpointId, Live>,
    ) -> Result<bool> {
        use std::os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixListener},
        };
        let mut event = [0; 32];
        hex::decode_to_slice(
            action["id"].as_str().ok_or(Error::InvalidCommand)?,
            &mut event,
        )
        .map_err(|_| Error::InvalidCommand)?;
        let card = self.cards.get(&event).ok_or(Error::Unavailable)?;
        if action["chat"] != card.chat()
            || action["sender"] != card.author.to_string()
            || !self.permitted.contains(&event)
            || !card.public_post()
            || card.object.size == 0
        {
            return Err(Error::NotTrusted.into());
        }
        let token = format!("lalia-stream:{}", hex::encode(rand::random::<Id>()));
        let address = SocketAddr::from_abstract_name(token.as_bytes())?;
        let socket = UnixListener::bind_addr(&address)?;
        socket.set_nonblocking(true)?;
        let listener = tokio::net::UnixListener::from_std(socket)?;
        let uid = rustix::process::geteuid().as_raw();
        let (sources, routes) = watch::channel(Sources::ready(links));
        let verified = Arc::new(AtomicBool::new(false));
        let local = Arc::new(OnceLock::new());
        if let Some(source) = self.play_source(card) {
            let _ = local.set(source);
        }
        let mut reader = Reader {
            card: card.clone(),
            local: local.clone(),
            routes,
            cache: self.playback.cache.clone(),
            verified: verified.clone(),
            last: None,
        };
        let task = tokio::spawn(async move {
            if let Ok(stream) = accept_player(listener, || uid).await {
                let _ = reader.respond(stream).await;
            }
        });
        self.playback.player = Some(Player {
            event,
            media: format!("general:{}:{}", hex::encode(event), card.blob.id),
            routes: Some(sources),
            local,
            verified,
            task,
        });
        self.opened = Some((token, Some(format!("stream:{}", card.object.size))));
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
async fn accept_player(
    listener: tokio::net::UnixListener,
    mut expected_uid: impl FnMut() -> u32,
) -> io::Result<tokio::net::UnixStream> {
    loop {
        let (stream, _) = listener.accept().await?;
        let uid = expected_uid();
        if stream.peer_cred().is_ok_and(|cred| cred.uid() == uid) {
            return Ok(stream);
        }
    }
}

#[cfg(target_os = "linux")]
struct Reader {
    card: Card,
    local: Arc<OnceLock<Local>>,
    routes: watch::Receiver<Sources>,
    cache: Arc<Mutex<Cache>>,
    verified: Arc<AtomicBool>,
    last: Option<(u64, zeroize::Zeroizing<Vec<u8>>)>,
}

#[cfg(target_os = "linux")]
impl Reader {
    async fn respond(&mut self, stream: tokio::net::UnixStream) -> io::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut input, mut output) = stream.into_split();
        loop {
            let mut offset = input.read_u64_le().await?;
            let len = u64::from(input.read_u32_le().await?);
            if len == 0 || len > PLAY_BLOCK || offset.saturating_add(len) > self.card.object.size {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let end = offset + len;
            while offset < end {
                let index = offset / PLAY_BLOCK;
                if !matches!(&self.last, Some((n, _)) if *n == index) {
                    // No pipelining: EOF while waiting for a peer cancels
                    // the request even if no network bytes have arrived yet.
                    let bytes = tokio::select! {
                        _ = input.read_u8() => return Ok(()),
                        bytes = self.read(index) => bytes?,
                    };
                    self.last = Some((index, zeroize::Zeroizing::new(bytes)));
                    self.verified.store(true, Ordering::Release);
                }
                let block = &self.last.as_ref().unwrap().1;
                let start = (offset % PLAY_BLOCK) as usize;
                let take = (block.len() - start).min((end - offset) as usize);
                output.write_all(&block[start..start + take]).await?;
                offset += take as u64;
            }
        }
    }

    async fn read(&self, index: u64) -> io::Result<Vec<u8>> {
        let event = self.card.event;
        let cached = self.cache.lock().unwrap().proof(event, index);
        if let Some(proof) = cached {
            return self.decode(index, proof).await;
        }
        let mut changes = self.routes.clone();
        loop {
            // Losing a route cancels outstanding requests immediately.
            // Keep the socket alive for the new projection: it may now
            // have a complete download, or need to report a local gap.
            let network = {
                let routes = changes
                    .wait_for(|r| !matches!(r, Sources::Pending))
                    .await
                    .map_err(|_| io::ErrorKind::Interrupted)?;
                match &*routes {
                    Sources::Ready { peers, epoch } => Some((peers.clone(), epoch.clone())),
                    Sources::LocalOnly => None,
                    Sources::Pending => unreachable!(),
                }
            };
            if let Some(source) = self.local.get()
                && let Ok(proof) = source.encode(index).await
                && let Ok(bytes) = self.decode(index, proof).await
            {
                return Ok(bytes);
            }
            let (peers, epoch) = network.ok_or(io::ErrorKind::NotFound)?;
            tokio::select! {
                biased;
                changed = changes.wait_for(|r| !r.permits(&epoch)) => {
                    drop(changed.map_err(|_| io::ErrorKind::Interrupted)?);
                }
                result = self.fetch(index, peers, &epoch) => {
                    if result.is_ok() || self.routes.borrow().permits(&epoch) {
                        return result;
                    }
                }
            }
        }
    }

    async fn fetch(
        &self,
        index: u64,
        mut peers: Vec<Connection>,
        epoch: &Arc<()>,
    ) -> io::Result<Vec<u8>> {
        let event = self.card.event;
        // A helper may have just this block. Race two independent full
        // links and only accept the first *verified* response.
        peers.sort_by_key(|p| p.remote_id() == self.card.author);
        let mut active = JoinSet::new();
        loop {
            while active.len() < 2
                && let Some(peer) = peers.pop()
            {
                let object = self.card.object.clone();
                let routes = self.routes.clone();
                let epoch = epoch.clone();
                active.spawn(async move {
                    let mut fetch = std::pin::pin!(async {
                        let mut stream = BlockRequest { event, index }.open(&peer).await?;
                        stream
                            .read_to_end(MAX_PROOF)
                            .await
                            .map_err(io::Error::other)
                    });
                    // Serialize each network poll with withdrawal. Do not
                    // hold the guard across a yield or during verification.
                    let proof = std::future::poll_fn(|cx| {
                        let current = routes.borrow();
                        if !current.permits(&epoch) {
                            return std::task::Poll::Ready(Err(
                                io::ErrorKind::PermissionDenied.into()
                            ));
                        }
                        fetch.as_mut().poll(cx)
                    })
                    .await?;
                    let (bytes, proof) = spawn_blocking(move || {
                        let bytes = decode_block(&object, index, &proof)?;
                        Ok::<_, io::Error>((bytes, Arc::new(proof)))
                    })
                    .await??;
                    Ok::<_, io::Error>((bytes, proof))
                });
            }
            match active.join_next().await {
                Some(Ok(Ok((bytes, proof)))) => {
                    let current = self.routes.borrow();
                    if !current.permits(epoch) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    let mut cache = self.cache.lock().unwrap();
                    cache.proofs.push_front((event, index, proof));
                    cache.proofs.truncate(KEEP);
                    return Ok(bytes);
                }
                Some(_) => (),
                None => return Err(io::ErrorKind::NotFound.into()),
            }
        }
    }

    async fn decode(&self, index: u64, proof: Proof) -> io::Result<Vec<u8>> {
        let object = self.card.object.clone();
        spawn_blocking(move || decode_block(&object, index, &proof)).await?
    }
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn foreign_uid_cannot_claim_the_player_socket_first() -> io::Result<()> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{UnixListener, UnixStream},
    };

    let address = format!("\0lalia-stream:{}", hex::encode(rand::random::<Id>()));
    let listener = UnixListener::bind(&address)?;
    let mut foreign = UnixStream::connect(&address).await?;
    let mut player = UnixStream::connect(&address).await?;

    // The private loopback maps only one UID. Vary the expected UID for
    // the first connection so both checks use real kernel credentials.
    let uid = rustix::process::geteuid().as_raw();
    let mut expected = [uid ^ 1, uid].into_iter();
    let mut stream = tokio::select! {
        result = accept_player(listener, || expected.next().unwrap()) => result?,
        _ = player.read_u8() => panic!("rejected the legitimate player"),
    };
    stream.write_u8(42).await?;
    drop(stream);
    assert_eq!(foreign.read(&mut [0]).await?, 0);
    assert_eq!(player.read_u8().await?, 42);
    Ok(())
}
