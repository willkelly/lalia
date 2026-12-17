//! One raw Iroh Blob per stream. The caller supplies the blob authorized for
//! the peer, either by paired policy or by a General event on a full link.
//! Keep one [`Staged`] per offer across attempts, including source switches.
//! Only the driver can decide whether a recorder is authorized, whether an
//! attempt is current, and when a committed retention policy merits a receipt.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::{self, Error, ErrorKind, SeekFrom, Write},
    sync::{Arc, Mutex},
};

use bao_tree::{
    BaoTree, ChunkNum, ChunkRanges,
    io::{
        BaoContentItem,
        fsm::{ResponseDecoder, ResponseDecoderNext},
        outboard::PostOrderOutboard,
        sync::{encode_ranges_validated, outboard_post_order},
    },
};
use iroh::{
    EndpointId,
    endpoint::{Connection, ReadError, ReadExactError, RecvStream, SendStream},
};
pub use iroh_blobs::ALPN;
use iroh_blobs::{
    Hash,
    protocol::{ERR_INTERNAL, ERR_PERMISSION, GetRequest, Request},
    store::IROH_BLOCK_SIZE,
    util::RecvStreamAsyncStreamReader,
};
use lalia_core::{files::Key, history::channel::FileObject};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
    sync::{oneshot, watch},
    task::spawn_blocking,
};
use tokio_util::io::SyncIoBridge;

use crate::blob::{
    Blob, BlobStore, Import, StageName,
    network::{self, ReviewedSource},
};

pub const BLOCK: u64 = IROH_BLOCK_SIZE.bytes() as u64;
const CHECKPOINT: u64 = 64 * BLOCK;

/// Only `Denied` is an access decision. `Connection` can be retried after
/// reconnect; `Source` identifies a failed reader; `Local` is not a peer fault.
#[derive(Debug)]
pub enum FetchError {
    Source(io::Error),
    Connection(io::Error),
    Denied,
    Local(io::Error),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(e) => write!(f, "blob source: {e}"),
            Self::Connection(e) => write!(f, "blob connection: {e}"),
            Self::Denied => f.write_str("blob access denied"),
            Self::Local(e) => write!(f, "local blob: {e}"),
        }
    }
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(e) | Self::Connection(e) | Self::Local(e) => Some(e),
            Self::Denied => None,
        }
    }
}

impl From<io::Error> for FetchError {
    fn from(e: io::Error) -> Self {
        Self::Local(e)
    }
}

impl FetchError {
    fn received(e: io::Error) -> Self {
        // Iroh's Bao stream reader wraps the transport error in io::Error.
        match e.get_ref().and_then(|e| e.downcast_ref::<ReadError>()) {
            Some(ReadError::Reset(ERR_PERMISSION)) => Self::Denied,
            Some(ReadError::Reset(_)) | None => Self::Source(e),
            Some(_) => Self::Connection(e),
        }
    }
}

fn authorized(connection: &Connection, paired: EndpointId) -> bool {
    connection.alpn() == ALPN && connection.remote_id() == paired
}

fn valid_offset(blob: Blob, offset: u64) -> bool {
    offset.is_multiple_of(BLOCK) && (offset == 0 || offset < blob.size)
}

fn suffix<'a>(
    request: Request,
    allowed: impl IntoIterator<Item = &'a Blob>,
) -> Option<(Blob, u64)> {
    let Request::Get(get) = request else {
        return None;
    };
    let blob = *allowed
        .into_iter()
        .find(|blob| blob.id.as_bytes() == get.hash.as_bytes())?;
    let (0, ranges) = get.ranges.as_single()? else {
        return None;
    };
    let [start] = ranges.boundaries() else {
        return None;
    };
    let offset = start.to_bytes();
    valid_offset(blob, offset).then_some((blob, offset))
}

/// One grant per digest for a single paired peer. Dropping the last offer
/// closes that grant permanently, even if the same bytes are reoffered
/// before the provider task can run again.
#[derive(Default, Clone)]
pub struct Grants(Arc<Mutex<HashMap<Blob, watch::Sender<()>>>>);

impl Grants {
    pub fn replace(&self, blobs: Vec<Blob>) {
        let allowed: HashSet<_> = blobs.into_iter().collect();
        let mut grants = self.0.lock().unwrap();
        grants.retain(|blob, _| allowed.contains(blob));
        for blob in allowed {
            grants.entry(blob).or_insert_with(|| watch::channel(()).0);
        }
    }

    pub async fn serve(
        &self,
        connection: &Connection,
        paired: EndpointId,
        store: Arc<BlobStore>,
    ) -> io::Result<u64> {
        serve_guarded(connection, paired, store, |request| {
            let grants = self.0.lock().unwrap();
            let (blob, offset) = suffix(request, grants.keys())?;
            Some((blob, offset, Some(grants[&blob].subscribe())))
        })
        .await
    }
}

/// Serve one whole-blob or aligned suffix GET from the current local allowlist
/// for `paired`. No collection, child, push, or other digest is authorized.
pub async fn serve(
    connection: &Connection,
    paired: EndpointId,
    store: Arc<BlobStore>,
    allowed: &[Blob],
) -> io::Result<u64> {
    serve_guarded(connection, paired, store, |request| {
        let (blob, offset) = suffix(request, allowed)?;
        Some((blob, offset, None))
    })
    .await
}

// The first pass can read gigabytes before it touches the duplex stream.
// Stop at the next block if the provider has gone away during that pass.
struct ProviderRead<'a> {
    file: &'a mut std::fs::File,
    provider: oneshot::Sender<()>,
}

impl io::Read for ProviderRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.provider.is_closed() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        self.file.read(buf)
    }
}

/// Obtain authorization after reading the GET, not when accepting the
/// connection: an offer may be revoked while a stream is idle.
async fn serve_guarded(
    connection: &Connection,
    paired: EndpointId,
    store: Arc<BlobStore>,
    authorize: impl FnOnce(Request) -> Option<(Blob, u64, Option<watch::Receiver<()>>)>,
) -> io::Result<u64> {
    if !authorized(connection, paired) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let (mut send, mut recv) = connection.accept_bi().await?;
    let (request, _) = Request::read_async(&mut recv).await?;
    let Some((offered, offset, grant)) = authorize(request) else {
        send.reset(ERR_PERMISSION)?;
        return Err(ErrorKind::PermissionDenied.into());
    };
    serve_suffix(
        connection,
        send,
        Source::Stored(store),
        offered,
        offset,
        grant,
    )
    .await
}

/// Answer an authorized General file request on its original full link.
/// Closing or changing the grant revokes this transfer.
pub async fn serve_file(
    connection: &Connection,
    send: SendStream,
    store: Arc<BlobStore>,
    offered: Blob,
    offset: u64,
    grant: watch::Receiver<()>,
) -> io::Result<u64> {
    serve_general(
        connection,
        send,
        Source::Stored(store),
        offered,
        offset,
        grant,
    )
    .await
}

/// Serve an approved folder entry on the full link. The caller reopens
/// the original and checks its identity before handing over the file.
pub async fn serve_reviewed(
    connection: &Connection,
    send: SendStream,
    source: std::fs::File,
    approved: Arc<ReviewedSource>,
    offset: u64,
    grant: watch::Receiver<()>,
) -> io::Result<u64> {
    let offered = network::network_blob(approved.object())?;
    serve_general(
        connection,
        send,
        Source::Reviewed(source, approved),
        offered,
        offset,
        grant,
    )
    .await
}

enum Source {
    Stored(Arc<BlobStore>),
    Reviewed(std::fs::File, Arc<ReviewedSource>),
}

async fn serve_general(
    connection: &Connection,
    mut send: SendStream,
    source: Source,
    offered: Blob,
    offset: u64,
    grant: watch::Receiver<()>,
) -> io::Result<u64> {
    if connection.alpn() != crate::transport::ALPN || !valid_offset(offered, offset) {
        let _ = send.reset(ERR_PERMISSION);
        return Err(ErrorKind::PermissionDenied.into());
    }
    serve_suffix(connection, send, source, offered, offset, Some(grant)).await
}

async fn serve_suffix(
    connection: &Connection,
    mut send: SendStream,
    source: Source,
    offered: Blob,
    offset: u64,
    mut grant: Option<watch::Receiver<()>>,
) -> io::Result<u64> {
    let (mut reader, writer) = tokio::io::duplex(64 * 1024);
    let (provider, guard) = oneshot::channel();
    let encode = spawn_blocking(move || -> io::Result<()> {
        let mut writer = SyncIoBridge::new(writer);
        let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset)..);
        let store = match source {
            Source::Reviewed(file, approved) => {
                writer.write_all(&offered.size.to_le_bytes())?;
                return approved.encode(file, &ranges, writer, &mut |_| {
                    if provider.is_closed() {
                        return Err(ErrorKind::ConnectionAborted.into());
                    }
                    Ok(())
                });
            }
            Source::Stored(store) => store,
        };
        // Stored blobs have no review index. Verify the whole file before
        // sending any bytes, then validate the requested data against it.
        let mut file = store.open_sized(offered)?;
        let tree = BaoTree::new(offered.size, IROH_BLOCK_SIZE);
        let mut data = store.outboard()?;
        let source = ProviderRead {
            file: &mut file,
            provider,
        };
        let root = outboard_post_order(source, tree, &mut data)?;
        if root.as_bytes() != offered.id.as_bytes() {
            return Err(Error::new(ErrorKind::InvalidData, "blob content mismatch"));
        }
        let outboard = PostOrderOutboard { tree, root, data };
        writer.write_all(&offered.size.to_le_bytes())?;
        encode_ranges_validated(file, outboard, &ranges, writer)?;
        Ok(())
    });
    let revoked = async {
        if let Some(grant) = &mut grant {
            let _ = grant.changed().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let copied = tokio::select! {
        biased;
        _ = connection.closed() => Err(ErrorKind::ConnectionAborted.into()),
        () = revoked => {
            let _ = send.reset(ERR_PERMISSION);
            Err(ErrorKind::PermissionDenied.into())
        }
        result = tokio::io::copy(&mut reader, &mut send) => result,
    };
    // A disconnect or revocation must release any blocked encoder write.
    // Hold the provider slot until the job actually releases its file.
    drop((guard, reader));
    let encoded = encode.await.map_err(Error::other).and_then(|r| r);
    copied?;
    if let Err(e) = encoded {
        // Missing and damaged authorized blobs are source failures, not an
        // access decision and not a lost connection.
        let _ = send.reset(ERR_INTERNAL);
        return Err(e);
    }
    send.finish()?;
    // A one-GET provider can drop its last connection handle on return.
    // Keep it alive through acknowledgment of the final bytes.
    send.stopped().await.map_err(Error::other)?;
    Ok(offset)
}

/// One exclusively owned staging file. `new` is ephemeral. `resume` survives
/// drop and process restart until explicitly discarded, swept or published.
pub struct Staged {
    store: Arc<BlobStore>,
    expected: Blob,
    writer: File,
    temp: Import,
    offset: u64,
    measured: Option<Blob>,
    durable: bool,
    installed: bool,
}

impl Staged {
    /// For a new download or an explicitly approved recorder save.
    pub fn new(store: Arc<BlobStore>, expected: Blob, limit: u64) -> io::Result<Self> {
        if expected.size > limit {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "blob exceeds byte limit",
            ));
        }
        let temp = store.staging_file()?;
        Self::open(store, expected, temp, false)
    }

    fn open(
        store: Arc<BlobStore>,
        expected: Blob,
        temp: Import,
        durable: bool,
    ) -> io::Result<Self> {
        Ok(Self {
            store,
            expected,
            // A cancelled outstanding Tokio write must retain the stage lock.
            writer: File::from_std(temp.file.as_file().try_clone()?),
            temp,
            offset: 0,
            measured: None,
            durable,
            installed: false,
        })
    }

    fn checkpoint_file(
        store: &BlobStore,
        expected: Blob,
        limit: u64,
        name: StageName,
        committed: u64,
    ) -> io::Result<(Import, u64, Option<std::fs::File>)> {
        if expected.size > limit || committed > expected.size {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "invalid blob checkpoint",
            ));
        }
        let temp = store.resume_named(name)?;
        let available = committed.min(temp.file.as_file().metadata()?.len());
        let offset = if available == expected.size {
            available
        } else {
            available - available % BLOCK
        };
        // A crash may have occurred after rename but before Published.
        if committed == expected.size && offset < committed {
            match store.open_sized(expected) {
                Ok(file) => return Ok((temp, offset, Some(file))),
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => (),
                Err(e) => return Err(e),
            }
        }
        Ok((temp, offset, None))
    }

    /// Inspect lengths only. EOF asks the download worker to measure locally,
    /// including after a crash between rename and the metadata commit.
    pub(crate) fn recovery_offset(
        store: &BlobStore,
        expected: Blob,
        limit: u64,
        key: &Key,
        committed: u64,
    ) -> io::Result<u64> {
        let (_, offset, installed) = Self::checkpoint_file(
            store,
            expected,
            limit,
            StageName::offer(key, expected),
            committed,
        )?;
        Ok(if installed.is_some() {
            expected.size
        } else {
            offset
        })
    }

    /// Recover only bytes covered by both the committed journal and disk.
    /// This is blocking: a full checkpoint is measured again before publish.
    /// Pass `offset()` to `fetch` unless `measured()` is already available.
    pub fn resume(
        store: Arc<BlobStore>,
        expected: Blob,
        limit: u64,
        key: &Key,
        committed: u64,
    ) -> io::Result<Self> {
        Self::resume_named(
            store,
            expected,
            limit,
            StageName::offer(key, expected),
            committed,
        )
    }

    pub fn resume_named(
        store: Arc<BlobStore>,
        expected: Blob,
        limit: u64,
        name: StageName,
        committed: u64,
    ) -> io::Result<Self> {
        let (temp, offset, installed) =
            Self::checkpoint_file(&store, expected, limit, name, committed)?;
        temp.file.as_file().set_len(offset)?;
        let mut stage = Self::open(store, expected, temp, true)?;
        stage.offset = offset;
        if offset == expected.size || installed.is_some() {
            let renamed = installed.is_some();
            let file = match installed {
                Some(file) => file,
                None => stage.temp.file.reopen()?,
            };
            let actual = BlobStore::measure(file, expected.size)?;
            stage.installed = renamed && actual == expected;
            stage.measured = Some(actual);
            stage.offset = if actual == expected { expected.size } else { 0 };
        }
        Ok(stage)
    }

    pub fn measured(&self) -> Option<Blob> {
        self.measured
    }

    /// Absolute verified prefix. The last leaf is withheld until clean FIN.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Drive one `Fetch` effect. Tag progress and the returned local measurement
    /// with the caller's attempt ID. `progress` receives absolute verified block
    /// boundaries (synced in 1 MiB groups for durable stages); the returned
    /// measurement covers the last leaf. To stop, drop
    /// the future or return an error from `progress`. The next source may resume
    /// at a committed offset behind the verified prefix.
    pub async fn fetch(
        &mut self,
        connection: &Connection,
        paired: EndpointId,
        offset: u64,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<Blob, FetchError> {
        if !authorized(connection, paired) {
            return Err(FetchError::Denied);
        }
        self.receive(offset, progress, async |hash, ranges| {
            let request = Request::Get(GetRequest::blob_ranges(hash, ranges));
            let (mut send, recv) = connection
                .open_bi()
                .await
                .map_err(|e| FetchError::Connection(e.into()))?;
            send.write_all(&postcard::to_stdvec(&request).map_err(Error::other)?)
                .await
                .map_err(|e| FetchError::Connection(e.into()))?;
            send.finish()
                .map_err(|e| FetchError::Connection(e.into()))?;
            Ok(recv)
        })
        .await
    }

    /// Verify the raw Bao response to a General file request, using the
    /// same committed prefix and progress rules as [`Self::fetch`].
    pub async fn receive_file(
        &mut self,
        recv: RecvStream,
        offset: u64,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<Blob, FetchError> {
        self.receive(offset, progress, async move |_, _| Ok(recv))
            .await
    }

    async fn receive(
        &mut self,
        offset: u64,
        mut progress: impl FnMut(u64) -> io::Result<()>,
        open: impl AsyncFnOnce(Hash, ChunkRanges) -> Result<RecvStream, FetchError>,
    ) -> Result<Blob, FetchError> {
        if offset == self.expected.size && self.measured == Some(self.expected) {
            return Ok(self.expected);
        }
        if self.installed {
            return Err(FetchError::Local(ErrorKind::InvalidInput.into()));
        }
        self.measured = None;
        let hash = Hash::from_bytes(*self.expected.id.as_bytes());
        let size = self.expected.size;
        if offset > self.offset || !valid_offset(self.expected, offset) {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid resume offset").into());
        }
        self.offset = offset;
        // A cancelled write may have finished beyond the committed prefix.
        // Drain it on the same handle and overwrite from the requested offset.
        self.writer.flush().await?;
        self.writer.seek(SeekFrom::Start(offset)).await?;
        let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset)..);
        let mut recv = open(hash, ranges.clone()).await?;
        let mut header = [0; 8];
        recv.read_exact(&mut header).await.map_err(|e| match e {
            ReadExactError::ReadError(e) => FetchError::received(e.into()),
            ReadExactError::FinishedEarly(_) => FetchError::Source(ErrorKind::UnexpectedEof.into()),
        })?;
        if u64::from_le_bytes(header) != size {
            return Err(FetchError::Source(Error::new(
                ErrorKind::InvalidData,
                "blob size mismatch",
            )));
        }

        // Iroh's high-level GET closing step logs extra bytes but accepts them.
        // Keep the stream so a reset or trailing data cannot authorize publish.
        let mut decoder = ResponseDecoder::new(
            hash.into(),
            ranges,
            BaoTree::new(size, IROH_BLOCK_SIZE),
            RecvStreamAsyncStreamReader::new(&mut recv),
        );
        let mut end = offset;
        while let ResponseDecoderNext::More((next, item)) = decoder.next().await {
            decoder = next;
            if let BaoContentItem::Leaf(leaf) = item.map_err(|e| FetchError::received(e.into()))? {
                if leaf.offset != end {
                    return Err(FetchError::Source(Error::new(
                        ErrorKind::InvalidData,
                        "noncontiguous blob",
                    )));
                }
                self.writer.write_all(&leaf.data).await?;
                end += leaf.data.len() as u64;
                if end < size && (!self.durable || end - self.offset >= CHECKPOINT) {
                    self.checkpoint().await?;
                    self.offset = end;
                    progress(end)?;
                }
            }
        }
        if end != size
            || recv
                .read(&mut [0])
                .await
                .map_err(|e| FetchError::received(e.into()))?
                .is_some()
        {
            return Err(FetchError::Source(Error::new(
                ErrorKind::InvalidData,
                "invalid blob end",
            )));
        }
        self.checkpoint().await?;
        let file = self.temp.file.reopen()?;
        let actual = spawn_blocking(move || BlobStore::measure(file, size))
            .await
            .map_err(Error::other)??;
        self.measured = Some(actual);
        if actual == self.expected {
            self.offset = size;
        } else {
            self.offset = 0;
        }
        Ok(actual)
    }

    async fn checkpoint(&mut self) -> io::Result<()> {
        self.writer.flush().await?;
        if self.durable {
            self.writer.sync_all().await?;
        }
        Ok(())
    }

    /// Wait out a cancelled write before dropping or discarding a failed
    /// stage and acknowledging closure. No new checkpoint is being claimed.
    pub async fn drain(&mut self) {
        let _ = self.writer.flush().await;
    }

    /// On the blocking worker, authenticate the exact measured network object
    /// before publishing it. After a crash the rename may already have happened;
    /// in that case the new stage is empty and the installed file needs checking.
    pub fn verify_network(&self, object: &FileObject) -> io::Result<()> {
        self.decrypt_network(object, io::sink(), &mut |_| Ok(()))
    }

    /// Before publishing a folder entry, also verify the plaintext identity
    /// from the approved listing against the bytes authenticated by decryption.
    pub fn verify_reviewed(&self, object: &FileObject, digest: [u8; 32]) -> io::Result<()> {
        let mut hash = blake3::Hasher::new();
        self.decrypt_network(object, &mut hash, &mut |_| Ok(()))?;
        if hash.finalize() != digest {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "reviewed plaintext digest mismatch",
            ));
        }
        Ok(())
    }

    /// Decrypt the measured stage directly into a private export. Output is
    /// unverified until this returns success, even after the last write.
    /// `check` can cancel before each chunk and at completion. A folder
    /// export must also check the listed plaintext digest before publishing.
    pub fn decrypt_network(
        &self,
        object: &FileObject,
        output: impl Write,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.measured != Some(self.expected) || network::network_blob(object)? != self.expected {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "no matching network file",
            ));
        }
        let file = if self.installed {
            self.store.open_sized(self.expected)?
        } else {
            self.temp.file.reopen()?
        };
        network::decrypt(file, object, output, check)
    }

    /// Run only for the current `Publish` effect. Synchronously sync and install
    /// the measured file. Success is a local cache result, not retention proof.
    pub fn publish(self) -> io::Result<Blob> {
        if self.measured != Some(self.expected) {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "no matching measurement",
            ));
        }
        if self.installed {
            self.store.verify(self.expected)?;
            let expected = self.expected;
            self.discard()?;
            return Ok(expected);
        }
        drop(self.writer);
        self.store.install_verified(self.temp, self.expected)
    }

    /// `Stop { discard: true }`. For a source switch, retain the handle instead.
    pub fn discard(self) -> io::Result<()> {
        drop(self.writer);
        self.store.discard_import(self.temp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blob::BlobId,
        network_sync::{Action, Feed, FileRequest},
        transport,
    };
    use hegel::{TestCase, generators as gs};
    use iroh::{
        Endpoint,
        endpoint::{NetReportConfig, PortmapperConfig, presets},
    };
    use std::{fs, io::Read};

    async fn loopback() -> Endpoint {
        loopback_with(iroh::endpoint::QuicTransportConfig::builder().build()).await
    }

    async fn loopback_with(config: iroh::endpoint::QuicTransportConfig) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .transport_config(config)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap()
    }

    async fn connect(client: &Endpoint, server: &Endpoint) -> (Connection, Connection) {
        connect_on(client, server, ALPN).await
    }

    async fn connect_on(
        client: &Endpoint,
        server: &Endpoint,
        alpn: &[u8],
    ) -> (Connection, Connection) {
        let (outgoing, incoming) = tokio::join!(client.connect(server.addr(), alpn), async {
            server.accept().await.unwrap().await.unwrap()
        });
        (outgoing.unwrap(), incoming)
    }

    fn key(id: &str) -> Key {
        ("../../chat".into(), "sender\0".into(), id.into())
    }

    #[tokio::test]
    async fn reviewed_original_resumes_without_rereading_the_verified_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let size = 3 * CHECKPOINT + 37;
        io::copy(&mut io::repeat(42).take(size), &mut file).unwrap();
        let approved = Arc::new(
            ReviewedSource::measure(file.reopen().unwrap(), size, None, &mut |_| Ok(())).unwrap(),
        );
        let blob = network::network_blob(approved.object()).unwrap();
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let (client, server) = (loopback().await, loopback().await);
        server.set_alpns(transport::alpns());
        let (out, incoming) = connect_on(&client, &server, transport::ALPN).await;
        let resume = 2 * CHECKPOINT;
        for (attempt, offset) in [0, resume, 0].into_iter().enumerate() {
            let (mut request, recv) = out.open_bi().await.unwrap();
            request.finish().unwrap();
            let (send, _) = incoming.accept_bi().await.unwrap();
            let (_grant, allowed) = watch::channel(());
            let mut stage =
                Staged::resume(dest.clone(), blob, blob.size, &key("reviewed"), offset).unwrap();
            let (served, received) = tokio::join!(
                serve_reviewed(
                    &incoming,
                    send,
                    file.reopen().unwrap(),
                    approved.clone(),
                    offset,
                    allowed
                ),
                stage.receive_file(recv, offset, |n| {
                    if attempt == 0 && n == resume {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    Ok(())
                })
            );
            if offset == resume {
                assert_eq!(served.unwrap(), resume);
                assert_eq!(received.unwrap(), blob);
                let mut export = blake3::Hasher::new();
                let cancelled = stage.decrypt_network(approved.object(), &mut export, &mut |n| {
                    if n == size {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    Ok(())
                });
                assert_eq!(cancelled.unwrap_err().kind(), ErrorKind::Interrupted);
                assert_eq!(export.finalize(), approved.digest());
                let mut wrong = approved.digest();
                wrong[0] ^= 1;
                assert_eq!(
                    stage
                        .verify_reviewed(approved.object(), wrong)
                        .unwrap_err()
                        .kind(),
                    ErrorKind::InvalidData
                );
                assert_eq!(dest.verify(blob).unwrap_err().kind(), ErrorKind::NotFound);
                stage
                    .verify_reviewed(approved.object(), approved.digest())
                    .unwrap();
                stage.publish().unwrap();
            } else if attempt == 0 {
                assert!(
                    matches!(received, Err(FetchError::Local(e)) if e.kind() == ErrorKind::Interrupted)
                );
                assert_eq!(stage.offset(), resume);
                // The suffix must not touch the first plaintext block.
                file.reopen().unwrap().write_all(b"!").unwrap();
            } else {
                assert_eq!(served.unwrap_err().kind(), ErrorKind::InvalidData);
                assert!(matches!(received, Err(FetchError::Source(_))));
                assert!(stage.publish().is_err());
            }
        }
        let mut clear = Vec::new();
        dest.decrypt_network(approved.object(), &mut clear, &mut |_| Ok(()))
            .unwrap();
        assert_eq!(clear.len() as u64, size);
        assert!(clear.iter().all(|&byte| byte == 42));
    }

    #[tokio::test]
    async fn general_file_resumes_from_a_durable_prefix_over_the_sync_link() {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let size = 2 * CHECKPOINT + 7;
        let blob = source.import(io::repeat(19).take(size), size).unwrap();
        let (client, server) = (loopback().await, loopback().await);
        server.set_alpns(transport::alpns());
        let (out, incoming) = connect_on(&client, &server, transport::ALPN).await;
        let (safe, chat) = (Feed::default(), Feed::default());
        let (tx, mut events) = tokio::sync::mpsc::channel(1);
        let session = tokio::spawn(safe.session_full(&chat, incoming.clone(), tx));
        let Action::Controls { answer, .. } = events.recv().await.unwrap().action else {
            panic!("expected control inventory");
        };
        answer.send(vec![]).unwrap();
        let mut via: Vec<_> = (0..7)
            .map(|_| iroh::SecretKey::generate().public())
            .collect();
        via.push(client.id());
        let mut progress = vec![];
        for offset in [0, CHECKPOINT] {
            let mut stage =
                Staged::resume(dest.clone(), blob, size, &key("general"), offset).unwrap();
            let request = FileRequest {
                event: [42; 32],
                offset,
                via: via.clone(),
            };
            let recv = request.open(&out).await.unwrap();
            let event = events.recv().await.unwrap();
            assert_eq!(event.source.connection, incoming.stable_id());
            assert_eq!(event.source.endpoint, client.id());
            let Action::ChatFile(found, send) = event.action else {
                panic!("expected a file request");
            };
            assert_eq!(found, request);
            let (_grant, allowed) = watch::channel(());
            let (served, measured) = tokio::join!(
                serve_file(&incoming, send, source.clone(), blob, found.offset, allowed),
                stage.receive_file(recv, offset, |bytes| {
                    progress.push(bytes);
                    if offset == 0 {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    Ok(())
                })
            );
            if offset == 0 {
                assert!(
                    matches!(measured, Err(FetchError::Local(e)) if e.kind() == ErrorKind::Interrupted)
                );
                assert_eq!(stage.offset(), CHECKPOINT);
                assert!(stage.measured().is_none());
            } else {
                assert_eq!(served.unwrap(), CHECKPOINT);
                assert_eq!(measured.unwrap(), blob);
                stage.publish().unwrap();
            }
        }
        assert_eq!(progress, [CHECKPOINT, 2 * CHECKPOINT]);
        dest.verify(blob).unwrap();
        out.close(0u32.into(), b"done");
        session.await.unwrap();
    }

    #[tokio::test]
    async fn safe_links_refuse_general_file_requests_in_both_directions() {
        let (client, server) = (loopback().await, loopback().await);
        server.set_alpns(transport::alpns());
        let (out, incoming) = connect_on(&client, &server, transport::TEXT_ALPN).await;
        let request = FileRequest {
            event: [42; 32],
            offset: 0,
            via: vec![client.id()],
        };
        assert_eq!(
            request.open(&out).await.unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let (safe, chat) = (Feed::default(), Feed::default());
        let (tx, mut events) = tokio::sync::mpsc::channel(1);
        let session = tokio::spawn(safe.session_full(&chat, incoming, tx));
        let Action::Controls { answer, .. } = events.recv().await.unwrap().action else {
            panic!("expected control inventory");
        };
        answer.send(vec![]).unwrap();
        let raw = serde_json::json!({
            "chat_file":hex::encode(request.event), "offset":0, "via":[hex::encode(client.id().as_bytes())]
        });
        let (mut send, mut recv) = out.open_bi().await.unwrap();
        send.write_all(&serde_json::to_vec(&raw).unwrap())
            .await
            .unwrap();
        send.finish().unwrap();
        let mut byte = [0];
        tokio::select! {
            result = recv.read(&mut byte) => assert!(matches!(result, Err(ReadError::Reset(ERR_PERMISSION)))),
            _ = events.recv() => panic!("file reached the Safe driver"),
        }
        out.close(0u32.into(), b"done");
        session.await.unwrap();
    }

    #[tokio::test]
    async fn general_provider_refuses_safe_invalid_ranges_and_revoked_grants() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path()).unwrap());
        let blob = store.import(io::repeat(42).take(BLOCK), BLOCK).unwrap();
        let (client, server) = (loopback().await, loopback().await);
        server.set_alpns(transport::alpns());
        for (alpn, offset, revoke) in [
            (transport::TEXT_ALPN, 0, false),
            (transport::ALPN, 1, false),
            (transport::ALPN, BLOCK, false),
            (transport::ALPN, 0, true),
        ] {
            let (out, incoming) = connect_on(&client, &server, alpn).await;
            let (mut request, mut recv) = out.open_bi().await.unwrap();
            request.finish().unwrap();
            let (send, _) = incoming.accept_bi().await.unwrap();
            let (grant, allowed) = watch::channel(());
            if revoke {
                drop(grant);
            }
            let result = serve_file(&incoming, send, store.clone(), blob, offset, allowed).await;
            assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert!(matches!(
                recv.read(&mut [0]).await,
                Err(ReadError::Reset(ERR_PERMISSION))
            ));
        }
    }

    #[hegel::test]
    fn recovery_never_skips_uncommitted_or_missing_bytes(tc: TestCase) {
        let blocks = tc.draw(gs::integers::<u64>().max_value(5));
        let tail = tc.draw(gs::sampled_from(&[0, 1, BLOCK - 1]));
        let size = blocks * BLOCK + tail;
        let len = tc.draw(gs::integers::<u64>().max_value(size + BLOCK));
        let committed = tc.draw(gs::integers::<u64>().max_value(size));
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path()).unwrap());
        let blob = Blob {
            id: BlobId::from_bytes(*blake3::hash(&vec![0; size as usize]).as_bytes()),
            size,
        };
        let key = key("file");
        let stage = Staged::resume(store.clone(), blob, size, &key, 0).unwrap();
        stage.temp.file.as_file().set_len(len).unwrap();
        drop(stage);
        let stage = Staged::resume(store, blob, size, &key, committed).unwrap();
        let offset = stage.offset();
        assert!(offset <= committed && offset <= len);
        if committed == size && len >= size {
            assert_eq!(stage.measured(), Some(blob));
            assert_eq!(offset, size);
        } else {
            assert!(stage.measured().is_none());
            assert!(offset.is_multiple_of(BLOCK));
            assert!(offset + BLOCK > committed.min(len));
        }
        assert_eq!(stage.temp.file.as_file().metadata().unwrap().len(), offset);
    }

    #[test]
    fn sweep_keeps_active_and_live_stages_and_leaves_unrelated_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path()).unwrap());
        let blob = store.import(&b"known"[..], 5).unwrap();
        let (active, live, orphan) = (key("../active"), key("live"), key("orphan"));
        let open = |k| Staged::resume(store.clone(), blob, 5, k, 0);
        let held = open(&active).unwrap();
        let held_path = held.temp.file.path().to_owned();
        assert_eq!(held_path.parent(), Some(dir.path()));
        assert!(matches!(open(&active), Err(e) if e.kind() == ErrorKind::WouldBlock));
        assert_eq!(
            store.discard_stage(&active, blob).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        let live_path = open(&live).unwrap().temp.file.path().to_owned();
        let orphan_path = open(&orphan).unwrap().temp.file.path().to_owned();
        let other = dir.path().join(".lalia-stage-not-a-checkpoint");
        fs::write(&other, b"unrelated").unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let second = BlobStore::open(dir.path()).unwrap();
                    assert!(orphan_path.exists());
                    assert_eq!(second.sweep_stages([(&live, blob)]).unwrap(), 1);
                })
                .join()
                .unwrap();
        });
        assert!(held_path.exists() && live_path.exists() && !orphan_path.exists());
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
        held.discard().unwrap();
        store.discard_stage(&live, blob).unwrap();
        store.discard_stage(&live, blob).unwrap();
        assert!(!held_path.exists() && !live_path.exists());
        store.verify(blob).unwrap();
    }

    #[tokio::test]
    async fn durable_progress_survives_restart_and_both_sides_of_publish() {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
        let reopen = || Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let size = 2 * CHECKPOINT + 1;
        let blob = source.import(io::repeat(42).take(size), size).unwrap();
        let allowed = [blob];
        let key = key("download");
        let (client, server) = (loopback().await, loopback().await);
        let (out, incoming) = connect(&client, &server).await;
        let mut first = Staged::resume(reopen(), blob, size, &key, 0).unwrap();
        let mut progress = Vec::new();
        let (_, stopped) = tokio::join!(
            serve(&incoming, client.id(), source.clone(), &allowed),
            first.fetch(&out, server.id(), 0, |bytes| {
                progress.push(bytes);
                Err(ErrorKind::Interrupted.into())
            })
        );
        assert!(matches!(stopped, Err(FetchError::Local(_))));
        assert_eq!(progress, [CHECKPOINT]);
        drop(first);
        let mut second = Staged::resume(reopen(), blob, size, &key, progress[0]).unwrap();
        let offset = second.offset();
        let (served, measured) = tokio::join!(
            serve(&incoming, client.id(), source, &allowed),
            second.fetch(&out, server.id(), offset, |bytes| {
                progress.push(bytes);
                Ok(())
            })
        );
        assert_eq!(served.unwrap(), CHECKPOINT);
        assert_eq!(measured.unwrap(), blob);
        assert_eq!(progress, [CHECKPOINT, 2 * CHECKPOINT]);
        drop(second);
        assert_eq!(
            reopen().verify(blob).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        for _ in 0..2 {
            let recovered = Staged::resume(reopen(), blob, size, &key, size).unwrap();
            assert_eq!(recovered.offset(), size);
            assert_eq!(recovered.measured(), Some(blob));
            assert_eq!(recovered.publish().unwrap(), blob);
            reopen().verify(blob).unwrap();
        }
        assert_eq!(reopen().sweep_stages([]).unwrap(), 0);
    }

    #[tokio::test]
    async fn revoking_the_last_offer_interrupts_only_that_get_even_if_reoffered() {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let size = 2 * CHECKPOINT;
        let blob = source.import(io::repeat(7).take(size), size).unwrap();
        let grants = Grants::default();
        grants.replace(vec![blob, blob]);
        // Bound both windows so the first checkpoint precedes the last send.
        let config = iroh::endpoint::QuicTransportConfig::builder()
            .stream_receive_window(65536u32.into())
            .receive_window(65536u32.into())
            .send_window(65536)
            .build();
        let (client, server) = (
            loopback_with(config.clone()).await,
            loopback_with(config).await,
        );
        let (out, incoming) = connect(&client, &server).await;
        let mut stage = Staged::new(dest, blob, size).unwrap();
        let mut revoked = false;
        let (served, fetched) = tokio::join!(
            grants.serve(&incoming, client.id(), source.clone()),
            stage.fetch(&out, server.id(), 0, |_| {
                if !revoked {
                    grants.replace(vec![]);
                    grants.replace(vec![blob, blob]);
                    revoked = true;
                }
                Ok(())
            })
        );
        assert!(revoked);
        assert_eq!(served.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert!(matches!(fetched, Err(FetchError::Denied)), "{fetched:?}");
        assert!(stage.measured().is_none());
        let offset = stage.offset();
        assert!(offset > 0 && offset < size);
        let (served, fetched) = tokio::join!(
            grants.serve(&incoming, client.id(), source),
            stage.fetch(&out, server.id(), offset, |_| {
                grants.replace(vec![blob]);
                Ok(())
            })
        );
        assert_eq!(served.unwrap(), offset);
        assert_eq!(fetched.unwrap(), blob);
    }

    #[tokio::test]
    async fn multiple_offers_and_source_failures_share_one_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        let source = Arc::new(BlobStore::open(&path).unwrap());
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let sizes = [0, BLOCK - 1, BLOCK, BLOCK + 1, BLOCK + 2, BLOCK + 3];
        let allowed = sizes.map(|size| source.import(io::repeat(7).take(size), size).unwrap());
        fs::remove_file(path.join(allowed[4].id.to_string())).unwrap();
        fs::write(
            path.join(allowed[5].id.to_string()),
            vec![8; sizes[5] as usize],
        )
        .unwrap();
        let (client, server) = (loopback().await, loopback().await);
        let (out, incoming) = connect(&client, &server).await;
        for i in [4, 5, 2, 0, 3, 1] {
            let blob = allowed[i];
            let mut stage = Staged::new(dest.clone(), blob, blob.size).unwrap();
            let (served, fetched) = tokio::join!(
                serve(&incoming, client.id(), source.clone(), &allowed),
                stage.fetch(&out, server.id(), 0, |_| Ok(()))
            );
            if i >= 4 {
                assert!(served.is_err());
                assert!(
                    matches!(fetched, Err(FetchError::Source(e)) if e.kind() == ErrorKind::ConnectionReset)
                );
                assert!(stage.publish().is_err());
            } else {
                assert_eq!(served.unwrap(), 0);
                assert_eq!(fetched.unwrap(), blob);
                stage.publish().unwrap();
                dest.verify(blob).unwrap();
            }
        }
        incoming.close(0u32.into(), b"offline");
        out.closed().await;
        let mut stage = Staged::new(dest, allowed[1], BLOCK).unwrap();
        let result = stage.fetch(&out, server.id(), 0, |_| Ok(())).await;
        assert!(matches!(result, Err(FetchError::Connection(_))));
    }

    #[hegel::test]
    fn adding_any_child_to_a_permitted_request_denies_it(tc: TestCase) {
        let index = tc.draw(gs::integers::<u64>().max_value(128));
        let hash = Hash::new(b"offered");
        let get = GetRequest::builder()
            .root(ChunkRanges::all())
            .child(index, ChunkRanges::all())
            .build(hash);
        let blob = Blob {
            id: BlobId::from_bytes(*hash.as_bytes()),
            size: 7,
        };
        assert_eq!(suffix(Request::Get(get), &[blob]), None);
    }

    #[tokio::test]
    async fn resume_from_an_authorized_recorder_then_explicitly_publish() {
        let dir = tempfile::tempdir().unwrap();
        let store = |name| Arc::new(BlobStore::open(dir.path().join(name)).unwrap());
        let (source, vault, dest) = (store("source"), store("vault"), store("dest"));
        let size = 16 * BLOCK + 7;
        let blob = source.import(io::repeat(42).take(size), size).unwrap();
        let allowed = [blob];
        let (sender, recorder, recipient) = (loopback().await, loopback().await, loopback().await);

        let (out, incoming) = connect(&recorder, &sender).await;
        let mut save = Staged::new(vault.clone(), blob, size).unwrap();
        let (start, actual) = tokio::join!(
            serve(&incoming, recorder.id(), source.clone(), &allowed),
            save.fetch(&out, sender.id(), 0, |_| Ok(()))
        );
        assert_eq!((start.unwrap(), actual.unwrap()), (0, blob));
        assert_eq!(vault.verify(blob).unwrap_err().kind(), ErrorKind::NotFound);
        save.publish().unwrap();

        let (out, incoming) = connect(&recipient, &sender).await;
        let mut stage = Staged::new(dest.clone(), blob, size).unwrap();
        let mut progress = Vec::new();
        let (_, stopped) = tokio::join!(
            serve(&incoming, recipient.id(), source, &allowed),
            stage.fetch(&out, sender.id(), 0, |bytes| {
                progress.push(bytes);
                if bytes == 2 * BLOCK {
                    return Err(ErrorKind::Interrupted.into());
                }
                Ok(())
            })
        );
        assert!(matches!(stopped, Err(FetchError::Local(e)) if e.kind() == ErrorKind::Interrupted));
        assert_eq!(stage.offset(), 2 * BLOCK);
        assert_eq!(progress, [BLOCK, 2 * BLOCK]);

        let (out, incoming) = connect(&recipient, &recorder).await;
        for offset in [1, 3 * BLOCK] {
            let bad = stage.fetch(&out, recorder.id(), offset, |_| Ok(())).await;
            assert!(
                matches!(bad, Err(FetchError::Local(e)) if e.kind() == ErrorKind::InvalidInput)
            );
        }
        let (start, actual) = tokio::join!(
            serve(&incoming, recipient.id(), vault, &allowed),
            stage.fetch(&out, recorder.id(), 2 * BLOCK, |bytes| {
                progress.push(bytes);
                Ok(())
            })
        );
        assert_eq!(start.unwrap(), 2 * BLOCK);
        assert_eq!(progress, (1..=16).map(|n| n * BLOCK).collect::<Vec<_>>());
        assert_eq!(actual.unwrap(), blob);
        assert_eq!(dest.verify(blob).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(stage.publish().unwrap(), blob);
        dest.verify(blob).unwrap();
    }

    #[tokio::test]
    async fn only_the_paired_peer_can_get_the_authorized_raw_digest() {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let offered = source.import(&b"offered"[..], 7).unwrap();
        let allowed = [offered];
        let private = source.import(&b"private"[..], 7).unwrap();
        let (server, client) = (loopback().await, loopback().await);
        let (out, incoming) = connect(&client, &server).await;
        let stranger = iroh::SecretKey::generate().public();
        let denied = serve(&incoming, stranger, source.clone(), &allowed).await;
        assert_eq!(denied.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert!(Staged::new(dest.clone(), private, 6).is_err());
        let mut stage = Staged::new(dest.clone(), private, 7).unwrap();
        let denied = stage.fetch(&out, stranger, 0, |_| Ok(())).await;
        assert!(matches!(denied, Err(FetchError::Denied)));
        let (served, fetched) = tokio::join!(
            serve(&incoming, client.id(), source.clone(), &allowed),
            stage.fetch(&out, server.id(), 0, |_| Ok(()))
        );
        assert_eq!(served.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert!(matches!(fetched, Err(FetchError::Denied)));
        assert!(stage.publish().is_err());

        // An independent Iroh Blobs client can download the permitted raw blob.
        let (served, bytes) =
            tokio::join!(serve(&incoming, client.id(), source, &allowed), async {
                iroh_blobs::get::request::get_blob(out, Hash::new(b"offered")).await
            });
        assert_eq!(served.unwrap(), 0);
        assert_eq!(bytes.unwrap().as_ref(), b"offered");
    }

    #[tokio::test]
    async fn failure_after_the_last_leaf_and_discard_never_publish() {
        let dir = tempfile::tempdir().unwrap();
        let source = BlobStore::open(dir.path().join("source")).unwrap();
        let path = dir.path().join("dest");
        let dest = Arc::new(BlobStore::open(&path).unwrap());
        let blob = source.import(&b"offered"[..], 7).unwrap();
        let (server, client) = (loopback().await, loopback().await);
        let (out, incoming) = connect(&client, &server).await;
        for (size, data) in [
            (8u64, b"offered".as_slice()),
            (7, b"damaged"),
            (7, b"offered!"),
            (7, b"offe"),
            (7, b"offered"),
        ] {
            let mut stage = Staged::new(dest.clone(), blob, 7).unwrap();
            let response = async {
                let (mut send, mut recv) = incoming.accept_bi().await.unwrap();
                Request::read_async(&mut recv).await.unwrap();
                send.write_all(&size.to_le_bytes()).await.unwrap();
                send.write_all(data).await.unwrap();
                send.finish().unwrap();
            };
            let ((), fetched) =
                tokio::join!(response, stage.fetch(&out, server.id(), 0, |_| Ok(())));
            if size == blob.size && data == b"offered" {
                assert_eq!(fetched.unwrap(), blob);
                stage.discard().unwrap();
            } else {
                assert!(matches!(fetched, Err(FetchError::Source(_))));
                assert_eq!(stage.offset(), 0);
                assert!(stage.publish().is_err());
            }
            assert!(
                fs::read_dir(&path)
                    .unwrap()
                    .all(|entry| entry.unwrap().file_name() == ".imports.lock")
            );
        }
    }

    #[tokio::test]
    async fn truncated_response_keeps_only_verified_blocks_and_remeasures_them() {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(BlobStore::open(dir.path().join("source")).unwrap());
        let dest = Arc::new(BlobStore::open(dir.path().join("dest")).unwrap());
        let size = BLOCK + 3;
        let blob = source.import(io::repeat(42).take(size), size).unwrap();
        let (server, client) = (loopback().await, loopback().await);
        let (out, incoming) = connect(&client, &server).await;
        let mut stage = Staged::new(dest.clone(), blob, size).unwrap();
        let truncate = async {
            let (mut send, mut recv) = incoming.accept_bi().await.unwrap();
            Request::read_async(&mut recv).await.unwrap();
            let mut wire = size.to_le_bytes().to_vec();
            let tree = BaoTree::new(size, IROH_BLOCK_SIZE);
            let file = source.open_verified(blob).unwrap();
            let mut data = Vec::new();
            let root = outboard_post_order(&file, tree, &mut data).unwrap();
            let proof = PostOrderOutboard { tree, root, data };
            encode_ranges_validated(file, proof, &ChunkRanges::all(), &mut wire).unwrap();
            send.write_all(&wire[..wire.len() - 1]).await.unwrap();
            send.finish().unwrap();
        };
        let ((), result) = tokio::join!(truncate, stage.fetch(&out, server.id(), 0, |_| Ok(())));
        assert!(matches!(result, Err(FetchError::Source(_))));
        assert_eq!(stage.offset(), BLOCK);
        // Simulate local damage while disconnected. A valid remaining suffix
        // cannot vouch for the bytes already on disk.
        stage.temp.file.reopen().unwrap().write_all(b"!").unwrap();
        let allowed = [blob];
        let (offset, measured) = tokio::join!(
            serve(&incoming, client.id(), source, &allowed),
            stage.fetch(&out, server.id(), BLOCK, |_| Ok(()))
        );
        assert_eq!(offset.unwrap(), BLOCK);
        assert_ne!(measured.unwrap().id, blob.id);
        assert!(stage.publish().is_err());
        assert_eq!(dest.verify(blob).unwrap_err().kind(), ErrorKind::NotFound);
    }
}
