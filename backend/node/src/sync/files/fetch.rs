//! Fetching one file from one device.
use iroh_blobs::api::remote::GetProgressItem;
use iroh_blobs::get::GetError;
use iroh_blobs::get::fsm::DecodeError;
use iroh_blobs::get::request::get_verified_size;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt, ERR_PERMISSION, GetRequest};
use lalia_proto::files::Outcome;
use n0_future::StreamExt;

use super::*;

/// What iroh-blobs proves and stores at once.
pub(super) const PIECE: u64 = 16 << 10;

/// An app that ends without notice loads at most this much again, or one
/// percent of the file.
const NOTE_EACH: u64 = 16 << 20;

/// The attempt ended without the file.
enum End {
    Source(Outcome),
    Own(Fault),
}

impl<E: Into<Fault>> From<E> for End {
    fn from(error: E) -> Self {
        Self::Own(error.into())
    }
}

/// Whose fault it was.
fn judge(error: GetError, progress: bool) -> End {
    if error.iroh_error_code() == Some(ERR_PERMISSION) {
        return End::Source(Outcome::Refused);
    }
    if let GetError::LocalFailure { .. } | GetError::IrpcSend { .. } = &error {
        return End::Own(error.into());
    }
    if error.local_write().is_some() {
        return End::Own(error.into());
    }
    if let GetError::Decode { source, .. } = &error
        && matches!(
            source,
            DecodeError::ParentHashMismatch { .. } | DecodeError::LeafHashMismatch { .. }
        )
    {
        return End::Source(Outcome::Wrong);
    }
    tracing::debug!(?error, "a file connection ended");
    End::Source(Outcome::Lost { progress })
}

/// A connection for one file. Nothing of it stays, however the fetch ends.
struct Dialled(Connection);

impl Drop for Dialled {
    fn drop(&mut self) {
        self.0.close(0u32.into(), b"done");
    }
}

impl Files {
    pub(super) fn start_fetch(self: &Arc<Self>, node: &Arc<Node>, fetch: Fetch) {
        let files = self.clone();
        let weak = Arc::downgrade(node);
        node.tasks.spawn(async move {
            let result = tokio::select! {
                result = files.fetch(&weak, fetch) => result,
                () = files.watch(&weak, fetch) => Err(End::Source(Outcome::Cancelled)),
            };
            let outcome = match result {
                Ok(()) => Outcome::Done,
                Err(End::Source(outcome)) => outcome,
                Err(End::Own(Fault::Folder(error))) => {
                    tracing::error!(?error, "store a file");
                    if let Some(node) = weak.upgrade() {
                        files.store_failed(&node, format!("{error:#}")).await;
                    }
                    Outcome::OwnFault
                }
                Err(End::Own(Fault::Database(error))) => {
                    if is_failure(&error) {
                        tracing::error!(?error, "note a file");
                    }
                    Outcome::OwnFault
                }
            };
            let reached = locked(&files.view).done.remove(&fetch.file);
            if outcome != Outcome::Done
                && let Some(reached) = reached.filter(|&n| n > 0)
            {
                files.remember(&weak, fetch, reached).await;
            }
            if outcome == Outcome::Done {
                locked(&files.view).faults.store = None;
                if let Some(node) = weak.upgrade() {
                    node.folder_worked(1).await;
                }
            }
            // Whoever sees that it has ended also sees that the driver has to
            // look.
            let mut exchange = files.exchange();
            exchange.finished(fetch.link.peer, outcome);
            files.exchange_changed();
        });
    }

    /// Until the person cancels, the message is gone, or a right ends. What
    /// has come meanwhile is noted now and then, for the end of the app.
    async fn watch(&self, node: &Weak<Node>, fetch: Fetch) {
        let mut wake = self.wake.subscribe();
        let mut shown = self.changed.subscribe();
        let mut noted = 0;
        let goes_on = || {
            let starts = locked(&self.view).faults.store.is_none()
                && self.stopped.borrow().database.is_none();
            self.exchange().goes_on(fetch, starts)
        };
        while goes_on() {
            let done = locked(&self.view).done.get(&fetch.file).copied();
            if let Some(done) = done.filter(|&n| n >= noted + NOTE_EACH) {
                noted = done;
                self.remember(node, fetch, done).await;
            }
            // The senders live in `self`.
            tokio::select! {
                _ = wake.changed() => {}
                _ = shown.changed() => {}
            }
        }
    }

    /// A dial to a device that is gone ends only after half a minute, also if it
    /// has long been back on another Link. So it does not wait for that.
    async fn ended(&self, link: LinkId) {
        let mut wake = self.wake.subscribe();
        while self.exchange().is_up(link) {
            if wake.changed().await.is_err() {
                return;
            }
        }
    }

    /// So many bytes from the start have come through this chat. An empty file
    /// has come in full with none, and that has to be noted too.
    async fn remember(&self, node: &Weak<Node>, fetch: Fetch, reached: u64) {
        let Some(node) = node.upgrade() else {
            return;
        };
        let FileId { chat, hash } = fetch.file;
        let noted = node.file_note(move |s| s.store.set_file_reached(chat, hash, reached));
        if let Err(error) = noted.await.map_err(Fault::error)
            && is_failure(&error)
        {
            tracing::error!(?error, "note the pieces of a file");
        }
    }

    async fn fetch(self: &Arc<Self>, node: &Weak<Node>, fetch: Fetch) -> Result<(), End> {
        let FileId { chat, hash } = fetch.file;
        let store = self.store().await?;
        let load = {
            let node = node.upgrade().context("closing")?;
            let reached = node
                .file_input(move |s| s.store.file_reached(chat, hash))
                .await?;
            // Without an endpoint there is no Link, so this fetch ends too.
            let Some(online) = node.online() else {
                return Err(End::Source(Outcome::Cancelled));
            };
            let (files, transport) = (self.clone(), online.transport);
            // The bytes take the network's threads, the row the node's. The
            // load ends when this future is dropped.
            node.tasks
                .network(async move { files.dial_and_load(&*transport, fetch, reached).await })
        };
        // What has come in full is still saved without the Link.
        tokio::select! {
            biased;
            loaded = load => loaded??,
            () = self.ended(fetch.link) => return Err(End::Source(Outcome::Cancelled)),
        }
        self.exchange().saves(fetch.link.peer);
        self.take_bytes()?;
        // First: if the app ends once the bytes are durable, they still count
        // for this chat. Without them this note gives nothing.
        self.remember(node, fetch, fetch.size).await;
        store.sync_db().await?;
        // Its size and every byte were right, so this is no fault of the
        // source. What is damaged now waits until the store has forgotten it.
        // What the store does not call complete is loaded again by the next
        // attempt, as far as it is missing.
        if self.stored(hash).await? != Some(fetch.size) {
            return Err(anyhow::anyhow!("the file store lost a file").into());
        }
        let node = node.upgrade().context("closing")?;
        node.file_input(move |s| s.store.file_arrived(chat, hash, fetch.size))
            .await?;
        Ok(())
    }

    async fn dial_and_load(
        &self,
        transport: &dyn link_io::Transport,
        fetch: Fetch,
        reached: u64,
    ) -> Result<(), End> {
        let conn = transport.files(fetch.link.peer).await.map_err(|error| {
            tracing::debug!(?error, "dial for a file");
            End::Source(Outcome::Lost { progress: false })
        })?;
        let conn = Dialled(conn);
        self.load(self.store().await?, &conn.0, fetch, reached)
            .await
    }

    async fn load(
        &self,
        store: &FsStore,
        conn: &Connection,
        fetch: Fetch,
        reached: u64,
    ) -> Result<(), End> {
        let hash = blob(fetch.file.hash);
        // The last piece proves the size before a byte is stored.
        let (size, _) = get_verified_size(conn, &hash)
            .await
            .map_err(|error| judge(error, false))?;
        if size != fetch.size {
            return Err(End::Source(Outcome::Wrong));
        }
        // What came through another chat is loaded again: this device may
        // offer the file here only after somebody of this chat has shown that
        // they have all of it. The store may also have lost what was noted.
        // At least the last piece is always asked for.
        let here = self.here(fetch.file.hash, reached).await?;
        let before = here.min(size.saturating_sub(1)) / PIECE * PIECE;
        let request = GetRequest::builder()
            .root(ChunkRanges::bytes(before..))
            .build(hash);
        self.progress(fetch, before);
        let mut stream = store.remote().execute_get(conn.clone(), request).stream();
        let mut progress = false;
        while let Some(item) = stream.next().await {
            match item {
                GetProgressItem::Progress(bytes) => {
                    progress |= bytes > 0;
                    self.progress(fetch, before.saturating_add(bytes));
                }
                GetProgressItem::Done(_) => return Ok(()),
                GetProgressItem::Error(error) => return Err(judge(error, progress)),
            }
        }
        Err(End::Source(Outcome::Lost { progress }))
    }

    /// How many of the first `noted` bytes are here. A note says through which
    /// chat bytes came, and it outlives them. What is here only the store knows.
    pub(super) async fn here(&self, hash: BlobHash, noted: u64) -> Result<u64> {
        if noted == 0 {
            return Ok(0);
        }
        let has = self.store().await?.blobs().observe(blob(hash)).await?;
        let has = match has.ranges.boundaries() {
            [first, rest @ ..] if first.0 == 0 => rest.first().map_or(u64::MAX, |n| n.to_bytes()),
            _ => 0,
        };
        Ok(noted.min(has))
    }

    /// The app hears of each percent once.
    fn progress(&self, fetch: Fetch, done: u64) {
        let percent = |done: u64| u128::from(done) * 100 / u128::from(fetch.size.max(1));
        let old = locked(&self.view).done.insert(fetch.file, done);
        if old.map(percent) != Some(percent(done)) {
            self.view_changed();
        }
    }
}
