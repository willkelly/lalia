//! Up to two devices prove the size. Only the first success supplies bytes.
use iroh_blobs::api::remote::GetProgressItem;
use iroh_blobs::get::GetError;
use iroh_blobs::get::fsm::DecodeError;
use iroh_blobs::get::request::get_verified_size;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt, ERR_PERMISSION, GetRequest};
use lalia_proto::files::Outcome;
use n0_future::StreamExt;
use std::ops::Range;

use super::*;

/// What iroh-blobs proves and stores at once.
pub(super) const PIECE: u64 = 16 << 10;

/// An app that ends without notice loads at most this much again, or one
/// percent of the file.
const NOTE_EACH: u64 = 16 << 20;

/// A read so close behind what comes next only waits for it, and a player that
/// has so much before it is in no hurry.
const NEAR: u64 = 1 << 20;

/// One question asks for the size, and each other one for a run of pieces.
/// Those that were cut count too. An answer to one without an end tells the
/// giver that now this device has all of it.
const RUNS: usize = give::MAX_REQUESTS - 5;

/// The pieces with these bytes.
pub(super) fn pieces(bytes: &Range<u64>) -> ChunkRanges {
    let first = bytes.start / PIECE * PIECE;
    ChunkRanges::bytes(first..bytes.end.next_multiple_of(PIECE).max(first))
}

/// The runs in these ranges. The last one can end where the file does.
fn runs(ranges: &ChunkRanges) -> impl Iterator<Item = Range<u64>> {
    ranges.boundaries().chunks(2).map(|run| {
        let end = run.get(1).map_or(u64::MAX, |end| end.to_bytes());
        run[0].to_bytes()..end
    })
}

/// So many bytes of a file of this size.
pub(super) fn len(parts: &ChunkRanges, size: u64) -> u64 {
    let runs = runs(parts).map(|run| run.end.min(size).saturating_sub(run.start));
    runs.sum()
}

/// So many bytes from the start on.
fn beginning(parts: &ChunkRanges, size: u64) -> u64 {
    let first = runs(parts).next().filter(|run| run.start == 0);
    first.map_or(0, |run| run.end.min(size))
}

/// What is asked for next: the first missing bytes from the place on where the
/// player reads, and if there are none, the first of all.
fn next_run(missing: &ChunkRanges, aim: u64) -> Option<Range<u64>> {
    let aim = aim / PIECE * PIECE;
    let after = runs(missing).find(|run| run.end > aim);
    let after = after.map(|run| run.start.max(aim)..run.end);
    after.or_else(|| runs(missing).next())
}

/// Whether the player soon needs something else than what comes next at `at`.
fn is_elsewhere(missing: &ChunkRanges, aim: u64, at: u64) -> bool {
    next_run(missing, aim).is_some_and(|run| {
        (aim / PIECE * PIECE..aim + NEAR).contains(&run.start)
            && !(at..=at + NEAR).contains(&run.start)
    })
}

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
/// The app hears of each one once.
pub(super) fn percent(done: u64, size: u64) -> u128 {
    u128::from(done) * 100 / u128::from(size.max(1))
}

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
                end = files.watch(&weak, fetch) => Err(end),
            };
            let database_failed = matches!(result, Err(End::Own(Fault::Database(_))));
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
            if !database_failed {
                files.note_end(&weak, fetch, outcome).await;
            }
            // Whoever sees that it has ended also sees that the driver has to
            // look.
            let mut exchange = files.exchange();
            exchange.finished(fetch.link.peer, outcome);
            files.exchange_changed();
        });
    }

    async fn note_end(&self, node: &Weak<Node>, fetch: Fetch, outcome: Outcome) {
        if !self.exchange().filling(fetch) {
            return;
        }
        if outcome == Outcome::Done {
            {
                let mut view = locked(&self.view);
                view.parts.remove(&fetch.file);
                view.faults.store = None;
            }
            if let Some(node) = node.upgrade() {
                node.folder_worked(1).await;
            }
        } else {
            let reached = self.reached(fetch);
            if reached > 0
                && let Err(error) = self
                    .remember(node, fetch, reached)
                    .await
                    .map_err(Fault::error)
                && is_failure(&error)
            {
                tracing::error!(?error, "note the pieces of a file");
            }
        }
    }

    /// Until the person cancels, the message is gone, or a right ends. What
    /// has come meanwhile is noted now and then, for the end of the app.
    async fn watch(&self, node: &Weak<Node>, fetch: Fetch) -> End {
        let mut wake = self.wake.subscribe();
        let mut shown = self.changed.subscribe();
        let mut noted = 0;
        let goes_on = || {
            let starts = locked(&self.view).faults.store.is_none()
                && self.stopped.borrow().database.is_none();
            (starts || self.house.is_none()) && self.exchange().goes_on(fetch, starts)
        };
        while goes_on() {
            let done = self.reached(fetch);
            if done >= noted + NOTE_EACH && self.exchange().filling(fetch) {
                noted = done;
                if let Err(fault) = self.remember(node, fetch, done).await {
                    return End::Own(fault);
                }
            }
            // The senders live in `self`.
            tokio::select! {
                _ = wake.changed() => {}
                _ = shown.changed() => {}
            }
        }
        End::Source(Outcome::Cancelled)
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
    async fn remember(&self, node: &Weak<Node>, fetch: Fetch, reached: u64) -> Result<(), Fault> {
        let Some(node) = node.upgrade() else {
            return Ok(());
        };
        let FileId { chat, hash } = fetch.file;
        node.file_note(move |s| s.store.set_file_reached(chat, hash, reached))
            .await
    }

    async fn fetch(self: &Arc<Self>, node: &Weak<Node>, fetch: Fetch) -> Result<(), End> {
        let FileId { chat, hash } = fetch.file;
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
        self.remember(node, fetch, fetch.size).await?;
        self.store().await?.sync_db().await?;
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

    /// Restore the prefix already proved in this chat once per fetch.
    async fn begin(&self, fetch: Fetch, reached: u64) -> Result<(), End> {
        let parts = self.parts(fetch.file, reached).await?;
        self.come_through(fetch, parts, false);
        Ok(())
    }

    async fn dial_and_load(
        &self,
        transport: &dyn link_io::Transport,
        fetch: Fetch,
        reached: u64,
    ) -> Result<(), End> {
        let channel = self.house.is_some()
            && locked(&self.view)
                .rows
                .iter()
                .any(|row| row.key.feature == FeatureLabel::Chat && id(row) == fetch.file);
        // A film too large to race can be read even while the dial waits.
        if self.exchange().filling(fetch) {
            self.begin(fetch, reached).await?;
        }
        loop {
            let conn = transport.files(fetch.link.peer).await.map_err(|error| {
                tracing::debug!(?error, "dial for a file");
                End::Source(Outcome::Lost { progress: false })
            })?;
            let conn = Dialled(conn);
            if self.load(&conn.0, fetch, channel, reached).await? {
                return Ok(());
            }
        }
    }

    /// False if this connection has answered enough questions.
    async fn load(
        &self,
        conn: &Connection,
        fetch: Fetch,
        channel: bool,
        reached: u64,
    ) -> Result<bool, End> {
        let hash = blob(fetch.file.hash);
        // The last piece proves the size before a byte is stored.
        let (size, _) = get_verified_size(conn, &hash)
            .await
            .map_err(|error| judge(error, false))?;
        if size != fetch.size {
            return Err(End::Source(Outcome::Wrong));
        }
        if !self.exchange().filling(fetch) {
            if !self.exchange().proved(fetch) {
                return Err(End::Source(Outcome::Cancelled));
            }
            // Wake the other dial before doing anything that belongs to the file.
            self.exchange_changed();
            self.begin(fetch, reached).await?;
        }
        let store = self.store().await?;
        let all = ChunkRanges::bytes(0..size);
        let mut aims = self.aims.subscribe();
        let (mut progress, mut told) = (false, false);
        for _ in 0..RUNS {
            // The store may have lost what has come.
            let mut missing = &all - &self.parts(fetch.file, 0).await?;
            if missing.is_empty() {
                if told {
                    return Ok(true);
                }
                missing = pieces(&(size.saturating_sub(1)..size));
            }
            let place = aims.borrow_and_update().place(fetch.file.hash).unwrap_or(0);
            let run = next_run(&missing, place).unwrap_or(0..u64::MAX);
            let rest = &missing - &ChunkRanges::bytes(run.clone());
            // The giver is done with a request long before its bytes are here. So
            // of a large file only the last piece is asked for without an end.
            let is_last = rest.is_empty() && (size <= NEAR || run.start + PIECE >= size);
            let request = GetRequest::builder().root(if is_last {
                ChunkRanges::bytes(run.start..)
            } else {
                ChunkRanges::bytes(run.clone())
            });
            let request = request.build(hash);
            let mut stream = store.remote().execute_get(conn.clone(), request).stream();
            self.requested(fetch.link.peer, fetch.file.hash, run.start);
            let mut at = run.start;
            let mut permitted = at;
            loop {
                let item = tokio::select! {
                    biased;
                    // The sender lives in `self`.
                    _ = aims.changed() => {
                        let place = aims.borrow_and_update().place(fetch.file.hash);
                        missing = &missing - &pieces(&(run.start..at));
                        if place.is_some_and(|place| is_elsewhere(&missing, place, at)) {
                            break;
                        }
                        continue;
                    }
                    item = async {
                        // The proof of a piece can send several progress
                        // reports with no new payload. They share one permit.
                        if at >= permitted && at < run.end.min(size) {
                            self.before_piece().await;
                            permitted += PIECE;
                        }
                        stream.next().await
                    } => item,
                };
                match item {
                    Some(GetProgressItem::Progress(bytes)) => {
                        progress |= bytes > 0;
                        at = run.start.saturating_add(bytes);
                        let whole = if at >= size { size } else { at / PIECE * PIECE };
                        self.come_through(fetch, pieces(&(run.start..whole)), channel);
                    }
                    Some(GetProgressItem::Done(_)) => {
                        self.come_through(fetch, pieces(&(run.start..run.end.min(size))), channel);
                        told = is_last;
                        break;
                    }
                    Some(GetProgressItem::Error(error)) => return Err(judge(error, progress)),
                    None => return Err(End::Source(Outcome::Lost { progress })),
                }
            }
        }
        Ok(false)
    }

    /// What the store has of a file, whichever way it came.
    pub(super) async fn stored_parts(&self, hash: BlobHash) -> Result<ChunkRanges> {
        let has = self.store().await?.blobs().observe(blob(hash)).await?;
        Ok(has.ranges)
    }

    pub(super) async fn has_part(&self, hash: BlobHash, bytes: &Range<u64>) -> Result<bool> {
        let wanted = ChunkRanges::bytes(bytes.clone());
        Ok(self.stored_parts(hash).await?.is_superset(&wanted))
    }

    /// What has come through this chat and is here. The table has noted that
    /// the first `noted` bytes came. A note outlives the bytes, and what is here
    /// only the store knows.
    ///
    /// What came through another chat is loaded again: this device may offer the
    /// file here only after somebody of this chat has shown that they have all
    /// of it.
    pub(super) async fn parts(&self, file: FileId, noted: u64) -> Result<ChunkRanges> {
        let known = self.proved(file, noted);
        if known.is_empty() {
            return Ok(known);
        }
        Ok(known & self.stored_parts(file.hash).await?)
    }

    pub(super) fn proved(&self, file: FileId, noted: u64) -> ChunkRanges {
        let known = locked(&self.view).parts.get(&file).cloned();
        known.unwrap_or_default() | pieces(&(0..noted / PIECE * PIECE))
    }

    fn reached(&self, fetch: Fetch) -> u64 {
        let view = locked(&self.view);
        let parts = view.parts.get(&fetch.file);
        parts.map_or(0, |parts| beginning(parts, fetch.size))
    }

    /// The app hears of each percent once, and of the first bytes.
    fn come_through(&self, fetch: Fetch, come: ChunkRanges, channel: bool) {
        let percent = |done: u64| {
            let done = u128::from(done);
            (done > 0, done * 100 / u128::from(fetch.size.max(1)))
        };
        let mut view = locked(&self.view);
        let old = view
            .parts
            .get(&fetch.file)
            .map(|parts| len(parts, fetch.size));
        let parts = view.parts.entry(fetch.file).or_default();
        *parts |= come;
        let done = len(parts, fetch.size);
        let news = old.map(percent) != Some(percent(done));
        if channel {
            view.downloaded = view
                .downloaded
                .saturating_add(done - old.unwrap_or_default());
        }
        drop(view);
        if news {
            self.view_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{input_tests, relays::tests::peers};
    use lalia_proto::files::Note;
    use lalia_proto::ids::AUDIENCE_TAG_CHANNEL;

    async fn members(dir: &Path) -> (Arc<Node>, AudienceId) {
        let node = input_tests::open(&dir.join("store.db")).await;
        node.apply_roster(peers::roster(
            1,
            &[(1, true), (2, true), (3, true)],
            &[1, 2, 3],
        ))
        .await
        .unwrap();
        node.files_ready().await.unwrap();
        let mut channel = [1; 32];
        channel[0] = AUDIENCE_TAG_CHANNEL;
        (node, AudienceId::from_bytes(channel))
    }

    #[tokio::test]
    async fn a_large_file_shows_its_prefix_on_restart_even_while_the_dial_waits() {
        use link_io::{IoFuture, Socket, Transport};
        use tokio::sync::Notify;

        struct Silent(Notify);
        impl Transport for Silent {
            fn dial(
                &self,
                _: lalia_proto::link::Handle,
                _: Vec<iroh::TransportAddr>,
            ) -> IoFuture<'_, Arc<dyn Socket>> {
                unreachable!()
            }

            fn files(&self, _: DeviceId) -> IoFuture<'_, Connection> {
                self.0.notify_one();
                Box::pin(std::future::pending())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (node, chat) = members(dir.path()).await;
        let db = dir.path().join("other.db");
        let open = || {
            Files::new(
                Some(&db),
                peers::device(1),
                node.files.exchange().access().clone(),
            )
        };
        // The store has the file, but only the first half has come through this chat.
        let size = 20 << 20;
        let hash = {
            let files = open();
            let store = files.store().await.unwrap();
            let tag = store
                .blobs()
                .add_bytes(vec![7; size])
                .temp_tag()
                .await
                .unwrap();
            let hash = BlobHash::from_bytes(*tag.hash().as_bytes());
            drop(tag);
            store.sync_db().await.unwrap();
            files.close_store().await;
            hash
        };
        let size = u64::try_from(size).unwrap();
        let files = open();
        let fetch = {
            let file = FileId { chat, hash };
            let mut exchange = files.exchange();
            exchange.set_wanted(vec![(file, size, Turn::First)]);
            let link = exchange.link_up(peers::device(2));
            assert!(exchange.note(link, Note::Answer(file, true)));
            exchange.next_fetch(|_| false).unwrap()
        };
        let silent = Silent(Notify::new());
        tokio::select! {
            _ = files.dial_and_load(&silent, fetch, size / 2) => panic!("the dial ended"),
            () = silent.0.notified() => assert_eq!(files.reached(fetch), size / 2),
        }
        files.close_store().await;
        node.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_late_dial_never_notes_the_writers_bytes_or_clears_a_store_fault() {
        let dir = tempfile::tempdir().unwrap();
        let (node, chat) = members(dir.path()).await;
        for saved in [false, true] {
            let hash = BlobHash::from_bytes([u8::from(saved); 32]);
            let file = FileId { chat, hash };
            // Keep the driver out of this exchange. A note would still
            // reach the real database of the node.
            let files = Files::new(
                None,
                peers::device(1),
                node.files.exchange().access().clone(),
            );
            let (slow, fast) = {
                let mut exchange = files.exchange();
                exchange.set_wanted(vec![(file, 30_000, Turn::First)]);
                for peer in [2, 3] {
                    let link = exchange.link_up(peers::device(peer));
                    assert!(exchange.note(link, Note::Answer(file, true)));
                }
                let slow = exchange.next_fetch(|_| false).unwrap();
                let fast = exchange.next_fetch(|_| false).unwrap();
                assert!(exchange.proved(fast));
                (slow, fast)
            };
            files.come_through(fast, pieces(&(0..PIECE)), false);
            let weak = Arc::downgrade(&node);
            if saved {
                files.exchange().saves(fast.link.peer);
                files.note_end(&weak, fast, Outcome::Done).await;
                files.exchange().finished(fast.link.peer, Outcome::Done);
            }
            locked(&files.view).faults.store = Some("no disk".into());
            files.note_end(&weak, slow, Outcome::Cancelled).await;
            files
                .exchange()
                .finished(slow.link.peer, Outcome::Cancelled);
            assert_eq!(files.reached(fast), if saved { 0 } else { PIECE });
            assert_eq!(locked(&files.view).faults.store.as_deref(), Some("no disk"));
            assert_eq!(
                node.input(move |s| s.store.file_reached(chat, hash))
                    .await
                    .unwrap(),
                0
            );
        }
        node.shutdown().await.unwrap();
    }
}
