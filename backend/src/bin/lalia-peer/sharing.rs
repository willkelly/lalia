//! File control envelopes use the authenticated chat route. Raw bytes
//! travel on separate, independently authenticated Iroh Blobs connections.
use super::{Pair, downloads::Downloads, library, recorder::Service};
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, WeakConnectionHandle},
};
use lalia::{
    Peer, Send,
    blob::BlobStore,
    blob_transport::Grants,
    driver::Driver,
    files::{
        CacheCheck, Checked, Coordinator, Effects, Error, Job, Local, Message, Policy, Prepared,
        Review,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::{
    sync::{oneshot, watch},
    task::{JoinHandle, JoinSet, block_in_place, spawn_blocking},
};

#[derive(Deserialize, Serialize)]
pub(super) struct Control {
    pub file: Message,
}

const MAX_BYTES: u64 = i64::MAX as u64;

pub(super) struct Sharing {
    active: Option<Active>,
    remote: EndpointId,
    offer_chats: Vec<String>,
}

struct Active {
    files: Coordinator,
    downloads: Downloads,
    checks: Checks,
    store: Arc<BlobStore>,
    remote: EndpointId,
    allowed: Grants,
    route: Option<Arc<BlobRoute>>,
    providers: JoinSet<()>,
    library: library::Library,
    pending: Option<Pending>,
}

/// One compatible chat route. A dial completing across a disconnect must
/// never join the replacement route, even when the peer ID is unchanged.
pub(super) struct BlobRoute(Mutex<Option<Vec<WeakConnectionHandle>>>);

impl BlobRoute {
    fn new() -> Self {
        Self(Mutex::new(Some(vec![])))
    }

    pub(super) fn open(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    pub(super) fn register(&self, connection: &Connection) -> bool {
        let mut guard = self.0.lock().unwrap();
        let Some(live) = guard.as_mut() else {
            connection.close(0u32.into(), b"file route lost");
            return false;
        };
        live.retain(|handle| handle.upgrade().is_some());
        live.push(connection.weak_handle());
        true
    }

    fn close(&self) {
        // Close the transports, not the grants. ERR_PERMISSION would
        // permanently deny the source and could end a recorder lease.
        let Some(live) = self.0.lock().unwrap().take() else {
            return;
        };
        for connection in live.iter().filter_map(WeakConnectionHandle::upgrade) {
            connection.close(0u32.into(), b"file route lost");
        }
    }
}

/// Keep the blocking pool available for downloads and local commands even
/// when reconnecting with a large book. Only start work as slots free up.
#[derive(Default)]
struct Checks {
    urgent: VecDeque<Arc<CacheCheck>>,
    queued: VecDeque<Arc<CacheCheck>>,
    running: JoinSet<Checked>,
    jobs: std::collections::HashMap<tokio::task::Id, Arc<CacheCheck>>,
}

impl Checks {
    fn schedule(&mut self, jobs: Vec<Arc<CacheCheck>>) {
        for job in jobs {
            if job.urgent() {
                self.urgent.push_back(job);
            } else {
                self.queued.push_back(job);
            }
        }
        self.start_ready();
    }

    fn start_ready(&mut self) {
        while self.running.len() < 2 {
            let Some(job) = self.urgent.pop_front().or_else(|| self.queued.pop_front()) else {
                break;
            };
            let task = self.running.spawn_blocking({
                let job = job.clone();
                move || job.run()
            });
            self.jobs.insert(task.id(), job);
        }
    }

    async fn next(&mut self) -> Checked {
        let Some(done) = self.running.join_next_with_id().await else {
            return std::future::pending().await;
        };
        let checked = match done {
            Ok((id, result)) => {
                self.jobs.remove(&id);
                result
            }
            Err(error) => self
                .jobs
                .remove(&error.id())
                .expect("scheduled check")
                .failed(),
        };
        self.start_ready();
        checked
    }
}

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Copying,
    Verifying,
    Finishing,
}

struct Preparation {
    progress: watch::Receiver<(u64, Option<u64>)>,
    accept: oneshot::Sender<()>,
}

// Bound even a fast consumer to at most 100 byte advances. Size discovery
// is independent of advances: zero is also a useful measurement.
fn report(updates: &watch::Sender<(u64, Option<u64>)>, bytes: u64, total: u64) -> bool {
    let step = (1024 * 1024).max(total.div_ceil(100));
    updates.send_if_modified(|(last, known)| {
        if known.is_none() || (bytes > *last && (bytes == total || bytes - *last >= step)) {
            *known = Some(total);
            *last = bytes;
            true
        } else {
            false
        }
    });
    !updates.is_closed()
}

#[derive(Serialize)]
pub(crate) struct Pending {
    pub(crate) seq: Option<u64>,
    pub(crate) op: &'static str,
    pub(crate) chat: String,
    pub(crate) sender: String,
    pub(crate) id: String,
    pub(crate) filename: String,
    bytes: u64,
    total: Option<u64>,
    phase: Phase,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    cancelling: bool,
    #[serde(skip)]
    preparation: Option<Preparation>,
    #[serde(skip)]
    worker: JoinHandle<Result<Prepared, Error>>,
}

impl Pending {
    pub(crate) fn start(job: Job) -> Self {
        let (updates, progress) = watch::channel((0, job.total));
        let (accept, decision) = oneshot::channel();
        Self {
            seq: job.seq,
            op: job.op,
            chat: job.chat.clone(),
            sender: job.sender.clone(),
            id: job.id.clone(),
            filename: job.filename.clone(),
            bytes: 0,
            total: job.total,
            phase: if matches!(job.op, "open" | "preview") {
                Phase::Verifying
            } else {
                Phase::Copying
            },
            cancelling: false,
            preparation: Some(Preparation { progress, accept }),
            worker: spawn_blocking(move || {
                if updates.is_closed() {
                    return Err(Error::Cancelled);
                }
                let prepared = match job.run_with(|bytes, total| report(&updates, bytes, total)) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        drop(decision);
                        return Err(error);
                    }
                };
                // Closing progress signals readiness. Keep the temporary
                // file here: even unlink on cancel or shutdown may stall.
                drop(updates);
                decision.blocking_recv().map_err(|_| Error::Cancelled)?;
                prepared.publish_export()
            }),
        }
    }

    fn stop(&mut self) {
        self.cancelling = true;
        self.preparation = None;
    }

    // After acceptance an export can already be on disk. An open still
    // owns a temporary file whose path has not been handed to the player.
    pub(crate) fn withdraw_copy(&mut self) {
        if matches!(self.op, "open" | "preview" | "offer")
            || self.op == "export" && self.phase != Phase::Finishing
        {
            self.stop();
        }
    }

    pub(crate) fn cancel(slot: &mut Option<Self>, seq: Option<u64>, target: u64) -> Effects {
        let cancelled = slot.as_mut().is_some_and(|job| {
            if job.seq != Some(target) || job.phase == Phase::Finishing {
                return false;
            }
            job.stop();
            true
        });
        Effects {
            seq,
            error: (!cancelled).then_some(Error::StalePending),
            ..Default::default()
        }
    }

    /// Wait for a visible update. Progress and acceptance leave the job in
    /// the slot; completion takes it along with the worker result.
    pub(crate) async fn poll_job(
        slot: &mut Option<Self>,
    ) -> Option<(Self, Result<Prepared, Error>)> {
        let Some(job) = slot else {
            return std::future::pending().await;
        };
        if let Some(preparation) = &mut job.preparation {
            if preparation.progress.changed().await.is_ok() {
                (job.bytes, job.total) = *preparation.progress.borrow_and_update();
                return None;
            }
            // No await between accepting the copy and closing cancellation.
            if job.preparation.take().unwrap().accept.send(()).is_ok() {
                job.phase = Phase::Finishing;
                return None;
            }
        }
        // Keep the slot busy through cleanup or publication, including the
        // destination directory sync. Acknowledged cancellation wins errors.
        let mut result = (&mut job.worker).await.unwrap_or(Err(Error::Storage));
        if job.cancelling {
            result = Err(Error::Cancelled);
        }
        Some((slot.take().unwrap(), result))
    }

    async fn next(slot: &mut Option<Self>, files: &mut Coordinator) -> Effects {
        let Some((job, result)) = Self::poll_job(slot).await else {
            return Effects::default();
        };
        block_in_place(|| files.complete(job.seq, result))
    }
}

impl Sharing {
    pub fn open(
        dir: &Path,
        endpoint: &Endpoint,
        pair: &Pair,
        peer: Peer,
        service: Option<Service>,
    ) -> io::Result<Self> {
        // Never replace an unreadable book with an empty one: it may hold
        // revocations. Disable transfers until reopen without losing chat.
        let offer_chats = peer.chat_ids().map(str::to_owned).collect();
        let (active, offer_chats) = match Active::open(dir, endpoint, pair, peer, service.as_ref())
        {
            Ok(active) => (Some(active), offer_chats),
            Err(error) if service.is_some() => return Err(error),
            Err(error) => {
                eprintln!("File storage unavailable: {error}");
                (None, vec![])
            }
        };
        Ok(Self {
            active,
            offer_chats,
            remote: pair.remote,
        })
    }

    pub async fn next(&mut self) -> Effects {
        match &mut self.active {
            Some(active) => active.next().await,
            None => std::future::pending().await,
        }
    }

    pub fn line(&mut self, line: &[u8]) -> Option<Effects> {
        if let Some(active) = &mut self.active {
            return active.line(line);
        }
        let command: Value = serde_json::from_slice(line).ok()?;
        matches!(command["op"].as_str(), Some("file" | "library")).then(|| Effects {
            seq: command["seq"].as_u64(),
            error: Some(Error::Storage),
            ..Default::default()
        })
    }

    /// Only an active, compatible chat route counts as online for files.
    pub fn connection(&mut self, online: bool) -> Option<Effects> {
        Some(self.active.as_mut()?.connection(online))
    }

    pub fn posts(&self, driver: &mut Driver) -> Result<Vec<Send>, String> {
        let Some(active) = &self.active else {
            return Ok(vec![]);
        };
        let mut offers = active.files.attachments().peekable();
        if offers.peek().is_none() {
            return Ok(vec![]);
        }
        // Offline chat can queue a local post normally. An online text-only
        // driver would release a send immediately; defer repair to reconnect.
        if driver.online() && active.route.is_none() {
            return Err("file route unavailable".into());
        }
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        let timestamp = i64::try_from(now.as_millis()).map_err(|e| e.to_string())?;
        driver.post_attachments(offers, timestamp)
    }

    pub fn receive(&mut self, file: Message) -> Effects {
        match &mut self.active {
            Some(active) if active.route.is_none() => Effects {
                error: Some(Error::Unavailable),
                ..Default::default()
            },
            Some(active) => active.files.receive(&self.remote.to_string(), file),
            None => Effects {
                error: Some(Error::Storage),
                ..Default::default()
            },
        }
    }

    pub fn serve(&mut self, connection: Connection) {
        if let Some(active) = &mut self.active {
            active.serve(connection);
        } else {
            connection.close(0u32.into(), b"file storage unavailable");
        }
    }

    pub fn dispatch(&mut self, effects: Effects, send: impl FnMut(Control)) {
        if let Some(active) = &mut self.active {
            active.dispatch(effects, send);
        }
    }

    pub fn decorate(&self, driver: &Driver, snapshot: &mut Value) {
        snapshot["file_peer"] = json!(self.remote.to_string());
        snapshot["file_max_bytes"] = json!(MAX_BYTES);
        snapshot["file_offer_chats"] = json!(self.offer_chats);
        if let Some(active) = &self.active {
            snapshot["file_free_bytes"] = active.store.free_bytes().into();
            snapshot["files"] = active.files.view();
            if let Some(reasons) = active.files.recorder_policy_refusals() {
                snapshot["policy_refusals"] = reasons;
            }
            if let Some(quota) = active.files.recorder_quota() {
                snapshot["file_quota"] = quota;
            }
            driver.link_attachments(snapshot);
            snapshot["library"] = active.library.view();
            if let Some(pending) = &active.pending {
                snapshot["file_pending"] = json!(pending);
            }
        } else {
            snapshot["files"] = json!([]);
            snapshot["file_error"] = json!("storage");
        }
    }
}

impl Active {
    fn open(
        dir: &Path,
        endpoint: &Endpoint,
        pair: &Pair,
        peer: Peer,
        service: Option<&Service>,
    ) -> io::Result<Self> {
        let local = endpoint.id().to_string();
        let remote = pair.remote.to_string();
        // A sweep must never touch the staging files of another pair.
        let store = Arc::new(BlobStore::open(
            dir.join(format!("blobs-{local}-{remote}")),
        )?);
        let policy = Policy {
            max_bytes: MAX_BYTES,
            recorder: pair.file_recorder,
            trust_recorder: pair.trust_file_recorder,
        };
        let library = library::Library::new(peer.chat_ids(), Some(remote.clone()), MAX_BYTES);
        let mut files = Coordinator::open(dir, peer, &local, &remote, store.clone(), policy)
            .map_err(io::Error::other)?;
        let mut downloads =
            Downloads::new(store.clone(), endpoint.clone(), pair.target(), MAX_BYTES);
        let transfers = match service {
            Some(service) => files.recover_recorder(service.limit),
            None => files.recover_stages(),
        }
        .map_err(io::Error::other)?;
        for transfer in transfers {
            downloads.apply(transfer, None);
        }
        let mut checks = Checks::default();
        checks.schedule(files.check_caches());
        let allowed = Grants::default();
        allowed.replace(files.authorized(&remote));
        Ok(Self {
            files,
            downloads,
            checks,
            store,
            remote: pair.remote,
            allowed,
            route: None,
            providers: JoinSet::new(),
            library,
            pending: None,
        })
    }

    fn line(&mut self, bytes: &[u8]) -> Option<Effects> {
        let line = serde_json::from_slice(bytes).ok()?;
        let request = if let Some(library::Reply { seq, result }) =
            self.library.dispatch(line, self.pending.is_some())
        {
            match result {
                Ok(Some(offer)) => self.files.prepare_offer(
                    seq,
                    offer.chat,
                    offer.id,
                    offer.path,
                    Some(Review {
                        recipient: offer.recipient,
                        expected: offer.expected,
                        open: library::open_file,
                    }),
                ),
                _ => {
                    return Some(Effects {
                        seq,
                        error: result.err().map(Error::Library),
                        ..Default::default()
                    });
                }
            }
        } else {
            self.files.begin(bytes)?
        };
        Some(match request {
            Local::Reply(reply) => reply,
            Local::CancelPending { seq, target } => Pending::cancel(&mut self.pending, seq, target),
            Local::Work(job) if self.pending.is_some() => Effects {
                seq: job.seq,
                error: Some(Error::Busy),
                ..Default::default()
            },
            Local::Work(job) => {
                self.pending = Some(Pending::start(job));
                // Notify progress without acknowledging the command early.
                Effects::default()
            }
        })
    }

    async fn next(&mut self) -> Effects {
        tokio::select! {
            update = self.downloads.next() => block_in_place(|| update.apply(&mut self.files)),
            done = self.checks.next() => block_in_place(|| self.files.checked(done)),
            update = Pending::next(&mut self.pending, &mut self.files) => update,
            error = self.library.next() => Effects { error: error.map(Error::Library), ..Default::default() },
        }
    }

    fn connection(&mut self, online: bool) -> Effects {
        if online {
            self.route.get_or_insert_with(|| Arc::new(BlobRoute::new()));
            self.files.connected()
        } else {
            if let Some(route) = self.route.take() {
                route.close();
            }
            self.files.disconnected()
        }
    }

    fn serve(&mut self, connection: Connection) {
        let Some(route) = &self.route else {
            connection.close(0u32.into(), b"file route unavailable");
            return;
        };
        while self.providers.try_join_next().is_some() {}
        if self.providers.len() >= 8
            || connection.remote_id() != self.remote
            || !route.register(&connection)
        {
            return;
        }
        let allowed = self.allowed.clone();
        let store = self.store.clone();
        let remote = self.remote;
        self.providers.spawn(async move {
            if let Err(error) = allowed.serve(&connection, remote, store).await
                && error.kind() == io::ErrorKind::PermissionDenied
            {
                // Dropping the last handle can overtake the permission reset.
                // The one-GET client closes after reading it; route suspension
                // also closes this socket, even if the client stays idle.
                connection.closed().await;
            }
        });
    }

    fn dispatch(&mut self, effects: Effects, mut send: impl FnMut(Control)) {
        // Publish policy before announcing offers, even on a failed metadata
        // commit: uncertain books revoke access until reopened.
        self.allowed
            .replace(self.files.authorized(&self.remote.to_string()));
        if self.route.is_some() {
            for file in effects.send {
                send(Control { file });
            }
        }
        for transfer in effects.transfers {
            self.downloads.apply(transfer, self.route.as_ref());
        }
        self.checks.schedule(effects.checks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia::blob_transport::Staged;
    use lalia::files::{Reference, Transfer};
    use lalia_core::files::{Access, Refusal, Retention};

    async fn recorder_pair(dir: &Path, source: &Path) -> (Endpoint, Endpoint, Pair) {
        let endpoint = crate::tests::local(dir).await;
        let sender = crate::tests::local(source).await;
        let pair = serde_json::from_value(json!({
            "bind":endpoint.addr().ip_addrs().next().unwrap(),
            "remote":sender.id(), "address":sender.addr().ip_addrs().next().unwrap(),
            "file_recorder":true
        }))
        .unwrap();
        (endpoint, sender, pair)
    }

    fn open_recorder(dir: &Path, endpoint: &Endpoint, pair: &Pair, limit: u64) -> Sharing {
        let peer = Peer::new(endpoint.id().to_string(), pair.remote.to_string());
        Sharing::open(dir, endpoint, pair, peer, Some(Service { limit })).unwrap()
    }

    fn quota(sharing: &Sharing) -> Value {
        let mut snapshot = json!({});
        sharing.decorate(&Driver::default(), &mut snapshot);
        snapshot["file_quota"].take()
    }

    async fn serve_one(sharing: &mut Sharing, server: &Endpoint, client: &Endpoint) -> Connection {
        let (out, incoming) = tokio::join!(
            client.connect(server.addr(), lalia::blob_transport::ALPN),
            async { server.accept().await.unwrap().await.unwrap() }
        );
        sharing.serve(incoming);
        out.unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn suspension_interrupts_serving_without_revoking_the_grant() {
        use iroh::endpoint::{QuicTransportConfig, presets};
        use lalia::blob_transport::FetchError;

        let dir = tempfile::tempdir().unwrap();
        let server = crate::tests::local(dir.path()).await;
        // Keep the last leaf outside the window until the first checkpoint.
        let client = Endpoint::builder(presets::Minimal)
            .transport_config(
                QuicTransportConfig::builder()
                    .stream_receive_window(65536u32.into())
                    .receive_window(65536u32.into())
                    .build(),
            )
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let pair = serde_json::from_value(json!({"remote":client.id()})).unwrap();
        let peer = Peer::new(server.id().to_string(), client.id().to_string());
        let mut driver = Driver::paired(&dir.path().join("chat"), peer.clone()).unwrap();
        driver.apply(lalia::Input::Connected).unwrap();
        let mut sharing = Sharing::open(dir.path(), &server, &pair, peer, None).unwrap();
        let path = dir.path().join("movie");
        std::fs::write(&path, vec![7; 256 * 1024]).unwrap();
        let action = json!({"op":"offer","chat":"#dev","id":"f","path":path});
        let command = json!({"op":"file","seq":1,"action":action});
        sharing
            .line(&serde_json::to_vec(&command).unwrap())
            .unwrap();
        loop {
            let update = sharing.next().await;
            let finished = update.seq == Some(1);
            assert_eq!(update.error, None);
            sharing.dispatch(update, |_| panic!("announced while negotiating"));
            if finished {
                break;
            }
        }
        assert!(sharing.posts(&mut driver).is_err());
        let blob = sharing
            .active
            .as_ref()
            .unwrap()
            .files
            .authorized(&client.id().to_string())[0];
        let store = Arc::new(BlobStore::open(dir.path().join("client")).unwrap());
        let mut stage = Staged::new(store.clone(), blob, MAX_BYTES).unwrap();
        let out = serve_one(&mut sharing, &server, &client).await;
        assert!(matches!(
            stage.fetch(&out, server.id(), 0, |_| Ok(())).await,
            Err(FetchError::Connection(_))
        ));

        let replay = sharing.connection(true).unwrap();
        assert!(matches!(
            replay.send[..],
            [Message::Offer {
                access: Access::Open,
                ..
            }]
        ));
        assert_eq!(sharing.posts(&mut driver).unwrap().len(), 1);
        let out = serve_one(&mut sharing, &server, &client).await;
        let mut interrupted = false;
        let result = stage
            .fetch(&out, server.id(), 0, |_| {
                if !interrupted {
                    interrupted = true;
                    sharing.connection(false).unwrap();
                    sharing.connection(true).unwrap();
                }
                Ok(())
            })
            .await;
        assert!(
            interrupted && matches!(result, Err(FetchError::Connection(_))),
            "{result:?}"
        );
        let out = serve_one(&mut sharing, &server, &client).await;
        assert_eq!(
            stage
                .fetch(&out, server.id(), stage.offset(), |_| Ok(()))
                .await
                .unwrap(),
            blob
        );

        sharing.connection(false).unwrap();
        let revoke = sharing
            .line(br##"{"op":"file","action":{"op":"revoke","chat":"#dev","id":"f"}}"##)
            .unwrap();
        assert_eq!(revoke.error, None);
        sharing.dispatch(revoke, |_| panic!("sent while suspended"));
        let replay = sharing.connection(true).unwrap();
        assert!(matches!(
            replay.send[..],
            [Message::Offer {
                access: Access::Revoked,
                ..
            }]
        ));
        let out = serve_one(&mut sharing, &server, &client).await;
        let mut fresh = Staged::new(store, blob, MAX_BYTES).unwrap();
        let denied = fresh.fetch(&out, server.id(), 0, |_| Ok(())).await;
        assert!(matches!(denied, Err(FetchError::Denied)), "{denied:?}");
        server.close().await;
        client.close().await;
    }

    async fn deny_and_lock(
        sharing: &mut Sharing,
        start: Effects,
        sender: &Endpoint,
        paired: EndpointId,
        store: Arc<BlobStore>,
    ) -> Staged {
        let [
            Transfer::Fetch {
                key, blob, offset, ..
            },
        ] = &start.transfers[..]
        else {
            panic!("{start:?}");
        };
        let (key, blob, offset) = (key.clone(), *blob, *offset);
        sharing.dispatch(start, |_| {});
        let connection = sender.accept().await.unwrap().await.unwrap();
        let denied = Grants::default().serve(&connection, paired, store).await;
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);

        // The worker must already have dropped its writer when it reports
        // denial. Take the lock before the driver accounts for that stop.
        let active = sharing.active.as_mut().unwrap();
        let stopped = active.downloads.next().await;
        let writer = Staged::resume(active.store.clone(), blob, MAX_BYTES, &key, offset).unwrap();
        assert_eq!(writer.offset(), offset);
        let end = stopped.apply(&mut active.files);
        assert_eq!(end.error, Some(Error::Storage));
        assert!(matches!(
            end.send[..],
            [Message::Retention {
                retention: Retention::Refused,
                reason: Some(Refusal::SourceDenied),
                ..
            }]
        ));
        sharing.dispatch(end, |_| {});
        writer
    }

    #[tokio::test]
    async fn denied_saves_release_quota_on_the_first_reconnect_after_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let (endpoint, sender, pair) = recorder_pair(dir.path(), source.path()).await;
        let store = Arc::new(BlobStore::open(source.path().join("blobs")).unwrap());
        let blob = store.import(&b"movie"[..], MAX_BYTES).unwrap();
        let mut sharing = open_recorder(dir.path(), &endpoint, &pair, blob.size);
        assert_eq!(sharing.connection(true).unwrap().error, None);
        let held = json!({"limit":5,"charged":5,"remaining":0,"unsettled":1});
        let free = json!({"limit":5,"charged":0,"remaining":5,"unsettled":0});

        // Place unlock at every boundary across two reconnects and a
        // duplicate online notification. Each save needs the entire budget.
        let changes = [false, true, true, false, true];
        for unlock in 0..changes.len() {
            let file = Reference {
                chat: "#dev".into(),
                id: format!("save-{unlock}"),
                hash: blob.id,
                size: blob.size,
            };
            let offer = sharing.receive(Message::Offer {
                file: file.clone(),
                filename: "movie".into(),
                access: Access::Open,
            });
            assert_eq!(offer.error, None);
            let start = sharing.receive(Message::Approve { file, lease: 0 });
            let mut writer = Some(
                deny_and_lock(&mut sharing, start, &sender, endpoint.id(), store.clone()).await,
            );
            assert_eq!(quota(&sharing), held);

            let mut online = true;
            let mut expected = &held;
            for (step, next) in changes.into_iter().enumerate() {
                if step == unlock {
                    drop(writer.take());
                }
                if !online && next && writer.is_none() {
                    expected = &free;
                }
                online = next;
                let replay = sharing.connection(online).unwrap();
                assert!(replay.error.is_none() && replay.transfers.is_empty());
                assert_eq!(&quota(&sharing), expected, "unlock {unlock}, step {step}");
            }
        }
        endpoint.close().await;
        sender.close().await;
    }

    // Withhold the last leaf so exactly one durable checkpoint can arrive.
    async fn send_prefix(
        sender: &Endpoint,
        store: &BlobStore,
        blob: lalia::blob::Blob,
    ) -> (Connection, iroh::endpoint::SendStream) {
        use bao_tree::{
            BaoTree, ChunkRanges,
            io::{
                outboard::PostOrderOutboard,
                sync::{encode_ranges_validated, outboard_post_order},
            },
        };
        use iroh_blobs::{protocol::Request, store::IROH_BLOCK_SIZE};

        let incoming = sender.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = incoming.accept_bi().await.unwrap();
        Request::read_async(&mut recv).await.unwrap();
        let mut wire = blob.size.to_le_bytes().to_vec();
        let tree = BaoTree::new(blob.size, IROH_BLOCK_SIZE);
        let source_file = store.open_verified(blob).unwrap();
        let mut data = Vec::new();
        let root = outboard_post_order(&source_file, tree, &mut data).unwrap();
        let proof = PostOrderOutboard { tree, root, data };
        encode_ranges_validated(source_file, proof, &ChunkRanges::all(), &mut wire).unwrap();
        send.write_all(&wire[..wire.len() - 1]).await.unwrap();
        (incoming, send)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn suspension_closes_the_get_and_resumes_the_same_lease_at_its_checkpoint() {
        use lalia::blob_transport::serve;

        let dir = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let (endpoint, sender, pair) = recorder_pair(dir.path(), source.path()).await;
        let store = Arc::new(BlobStore::open(source.path().join("blobs")).unwrap());
        const PREFIX: u64 = 1024 * 1024;
        let blob = store
            .import(&vec![9; 1024 * 1024 + 17][..], MAX_BYTES)
            .unwrap();
        let file = Reference {
            chat: "#dev".into(),
            id: "save".into(),
            hash: blob.id,
            size: blob.size,
        };
        let mut sharing = open_recorder(dir.path(), &endpoint, &pair, blob.size);
        sharing.connection(true).unwrap();
        let offer = Message::Offer {
            file: file.clone(),
            filename: "movie".into(),
            access: Access::Open,
        };
        assert_eq!(sharing.receive(offer).error, None);
        let start = sharing.receive(Message::Approve { file, lease: 7 });
        sharing.dispatch(start, |_| {});
        let (incoming, _send) = send_prefix(&sender, &store, blob).await;
        let progress = sharing.next().await;
        let charged = quota(&sharing);
        let paused = sharing.connection(false).unwrap();
        // Even before Stop reaches the stage owner, its socket must close.
        incoming.closed().await;
        sharing.dispatch(paused, |_| panic!("sent on suspended route"));
        sharing.dispatch(progress, |_| panic!("leaked a late receipt"));
        assert_eq!(quota(&sharing), charged);
        let replay = sharing.connection(true).unwrap();
        assert!(matches!(
            replay.send[..],
            [Message::Retention {
                lease: 7,
                retention: Retention::Saving(PREFIX),
                ..
            }]
        ));
        sharing.dispatch(replay, |_| {});
        let incoming = sender.accept().await.unwrap().await.unwrap();
        assert_eq!(
            serve(&incoming, endpoint.id(), store, &[blob])
                .await
                .unwrap(),
            PREFIX
        );
        let measured = sharing.next().await;
        assert!(matches!(measured.transfers[..], [Transfer::Publish { .. }]));
        sharing.dispatch(measured, |_| {});
        let published = sharing.next().await;
        sharing.dispatch(published, |_| {});
        assert!(matches!(
            sharing.next().await.send[..],
            [Message::Retention {
                lease: 7,
                retention: Retention::Retained,
                ..
            }]
        ));
        endpoint.close().await;
        sender.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn denied_save_refunds_only_the_suffix_on_reconnect_and_restart() {
        use lalia::blob_transport::serve;
        use std::io::Read;

        let dir = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let (endpoint, sender, pair) = recorder_pair(dir.path(), source.path()).await;
        let store = Arc::new(BlobStore::open(source.path().join("blobs")).unwrap());
        // The pattern does not restart at a block boundary. A duplicated
        // prefix or an off-by-one suffix will change the installed bytes.
        let movie: Vec<_> = (0u8..=250).cycle().take(1024 * 1024 + 17).collect();
        let size = u64::try_from(movie.len()).unwrap();
        let blob = store.import(&movie[..], size).unwrap();
        let open = || open_recorder(dir.path(), &endpoint, &pair, size);
        let full = json!({"limit":size,"charged":size,"remaining":0,"unsettled":0});
        let file = Reference {
            chat: "#dev".into(),
            id: "partial".into(),
            hash: blob.id,
            size,
        };
        let offer = Message::Offer {
            file: file.clone(),
            filename: "movie".into(),
            access: Access::Open,
        };
        let mut sharing = open();
        assert_eq!(sharing.connection(true).unwrap().error, None);
        assert_eq!(sharing.receive(offer.clone()).error, None);
        let start = sharing.receive(Message::Approve {
            file: file.clone(),
            lease: 0,
        });
        assert!(matches!(
            start.transfers[..],
            [Transfer::Fetch { offset: 0, .. }]
        ));
        sharing.dispatch(start, |_| {});

        // Truncate the last leaf. Even if the writer outruns the driver, it
        // can report one synced checkpoint but never a complete measurement.
        let (incoming, mut send) = send_prefix(&sender, &store, blob).await;
        send.finish().unwrap();

        let progress = sharing.next().await;
        assert_eq!(progress.error, None);
        let prefix = 1024 * 1024;
        assert_eq!(
            progress.send,
            [Message::Retention {
                file: file.clone(),
                lease: 0,
                retention: Retention::Saving(prefix),
                reason: None,
            }]
        );

        // Restart after committing progress, before handling the failed GET.
        // Dropping the JoinSet alone would race reopening the locked stage.
        sharing.active.as_mut().unwrap().downloads.shutdown().await;
        drop((send, incoming));
        drop(sharing);

        // Startup must reserve the missing bytes while the lease is live.
        let mut sharing = open();
        assert_eq!(quota(&sharing), full);
        let resumed = sharing.connection(true).unwrap();
        assert!(
            matches!(&resumed.transfers[..], [Transfer::Fetch { offset, .. }] if *offset == prefix)
        );
        let writer =
            deny_and_lock(&mut sharing, resumed, &sender, endpoint.id(), store.clone()).await;
        assert_eq!(
            quota(&sharing),
            json!({"limit":size,"charged":size,"remaining":0,"unsettled":1})
        );
        assert_eq!(sharing.connection(false).unwrap().error, None);
        drop(writer);
        let replay = sharing.connection(true).unwrap();
        assert!(replay.error.is_none() && replay.transfers.is_empty());
        let partial =
            json!({"limit":size,"charged":prefix,"remaining":size - prefix,"unsettled":0});
        assert_eq!(quota(&sharing), partial);
        drop(sharing);

        // An independent startup recount must agree. A fresh lease can then
        // finish at the exact limit, without paying for the prefix twice.
        let mut sharing = open();
        assert_eq!(quota(&sharing), partial);
        let replay = sharing.connection(true).unwrap();
        assert!(replay.error.is_none() && replay.transfers.is_empty());
        assert_eq!(sharing.receive(offer).error, None);
        let renewed = sharing.receive(Message::Approve { file, lease: 1 });
        assert!(
            matches!(&renewed.transfers[..], [Transfer::Fetch { offset, .. }] if *offset == prefix)
        );
        assert_eq!(quota(&sharing), full);
        sharing.dispatch(renewed, |_| {});
        let connection = sender.accept().await.unwrap().await.unwrap();
        assert_eq!(
            serve(&connection, endpoint.id(), store, &[blob])
                .await
                .unwrap(),
            prefix
        );
        let measured = sharing.next().await;
        assert!(matches!(measured.transfers[..], [Transfer::Publish { .. }]));
        sharing.dispatch(measured, |_| {});
        let published = sharing.next().await;
        assert_eq!(published.checks.len(), 1);
        sharing.dispatch(published, |_| {});
        assert!(matches!(
            sharing.next().await.send[..],
            [Message::Retention {
                lease: 1,
                retention: Retention::Retained,
                ..
            }]
        ));
        assert_eq!(quota(&sharing), full);
        let active = sharing.active.as_ref().unwrap();
        let mut installed = Vec::new();
        active
            .store
            .open_verified(blob)
            .unwrap()
            .read_to_end(&mut installed)
            .unwrap();
        assert!(installed == movie, "resumed file differs from source");
        endpoint.close().await;
        sender.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn startup_verification_is_bounded_and_drains_while_connected() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = crate::tests::local(dir.path()).await;
        let remote = iroh::SecretKey::generate().public().to_string();
        let pair = serde_json::from_value(json!({"remote":remote,"file_recorder":true})).unwrap();
        let open = || {
            let peer = Peer::new(endpoint.id().to_string(), remote.clone());
            Active::open(dir.path(), &endpoint, &pair, peer, None).unwrap()
        };
        let mut active = open();
        active.connection(true);
        for id in ["one", "two", "three"] {
            let blob = active.store.import(id.as_bytes(), MAX_BYTES).unwrap();
            let file = Reference {
                chat: "#dev".into(),
                id: id.into(),
                hash: blob.id,
                size: blob.size,
            };
            active.files.receive(
                &remote,
                Message::Offer {
                    file: file.clone(),
                    filename: id.into(),
                    access: Access::Open,
                },
            );
            let start = active
                .files
                .receive(&remote, Message::Approve { file, lease: 0 });
            let [Transfer::Fetch { key, attempt, .. }] = &start.transfers[..] else {
                panic!("{start:?}");
            };
            active.files.measured(key, *attempt, blob);
            let pending = active.files.published(key, *attempt);
            active.dispatch(pending, |_| panic!("unverified receipt"));
        }
        for _ in 0..3 {
            assert!(matches!(
                active.next().await.send[..],
                [Message::Retention {
                    retention: Retention::Retained,
                    ..
                }]
            ));
        }
        drop(active);
        let mut active = open();
        let replay = active.connection(true);
        assert!(replay.send.is_empty() && replay.checks.is_empty());
        assert_eq!(active.checks.running.len(), 2);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let receipt = active.next().await;
            active.dispatch(receipt, |control| {
                let Message::Retention {
                    file,
                    retention: Retention::Retained,
                    ..
                } = control.file
                else {
                    panic!("expected verified receipt");
                };
                ids.push(file.id);
            });
        }
        ids.sort();
        assert_eq!(ids, ["one", "three", "two"]);
        endpoint.close().await;
    }
}

#[cfg(test)]
mod copy_tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use lalia::files::Transfer;
    use std::fs;

    fn command(sharing: &mut Sharing, seq: u64, action: Value) -> Effects {
        let line = json!({"op":"file","seq":seq,"action":action});
        sharing.line(&serde_json::to_vec(&line).unwrap()).unwrap()
    }

    fn pending(sharing: &Sharing) -> Value {
        let mut snapshot = json!({});
        sharing.decorate(&Driver::default(), &mut snapshot);
        snapshot["file_pending"].take()
    }

    #[test]
    fn progress_is_bounded_even_when_every_chunk_is_observed() {
        const MIB: u64 = 1024 * 1024;
        for total in [0, 17, 3 * MIB, 100 * MIB + 1, 9 << 30, MAX_BYTES] {
            let (updates, mut seen) = watch::channel((0, None));
            assert!(report(&updates, 0, total));
            assert!(seen.has_changed().unwrap());
            assert_eq!(*seen.borrow_and_update(), (0, Some(total)));
            let mut advances = Vec::new();
            let step = usize::try_from((total / 100_000).max(65536)).unwrap();
            for bytes in (0..total).step_by(step).chain([total, total]) {
                assert!(report(&updates, bytes, total));
                if seen.has_changed().unwrap() {
                    advances.push(seen.borrow_and_update().0);
                }
            }
            assert!(advances.len() <= 100);
            assert_eq!(advances.last().copied().unwrap_or(0), total);
            if total == 3 * MIB {
                assert_eq!(advances, [MIB, 2 * MIB, 3 * MIB]);
            }
            drop(seen);
            assert!(!report(&updates, total, total));
        }
    }

    fn coordinator(dir: &Path) -> (Coordinator, Arc<BlobStore>) {
        let store = Arc::new(BlobStore::open(dir.join("blobs")).unwrap());
        let files = Coordinator::open(
            dir,
            Peer::new("a".into(), "b".into()),
            "a",
            "b",
            store.clone(),
            Policy {
                max_bytes: MAX_BYTES,
                recorder: false,
                trust_recorder: false,
            },
        )
        .unwrap();
        (files, store)
    }

    #[test]
    fn validate_before_open_and_interrupt_a_multichunk_offer() {
        use lalia_core::files::Error::{InvalidFilename, InvalidOffer};
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        let (files, _) = coordinator(dir.path());
        let prepare = |chat: &str, name: &str| {
            files.prepare_offer(
                Some(7),
                chat.into(),
                "f".into(),
                dir.path().join(name),
                None,
            )
        };
        for (chat, name, error) in [
            ("#dev", "bad:name", InvalidFilename),
            ("#unknown", "f", InvalidOffer),
        ] {
            let Local::Reply(reply) = prepare(chat, name) else {
                panic!()
            };
            assert_eq!(reply.error, Some(Error::Core(error)));
        }
        fs::write(dir.path().join("f"), vec![0; 250_000]).unwrap();
        let Local::Work(job) = prepare("#dev", "f") else {
            panic!()
        };
        let mut stopped = 0;
        let result = job.run_with(|n, _| {
            stopped = n;
            n == 0
        });
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(stopped > 0 && stopped < 250_000);
        assert!(
            fs::read_dir(blobs)
                .unwrap()
                .all(|e| e.unwrap().file_name() == ".imports.lock")
        );
    }

    fn cache(files: &mut Coordinator, remote: &str, blob: lalia::blob::Blob) {
        use lalia::files::Reference;
        use lalia_core::files::Access;
        files.connected();
        files.receive(
            remote,
            Message::Offer {
                file: Reference {
                    chat: "#dev".into(),
                    id: "f".into(),
                    hash: blob.id,
                    size: blob.size,
                },
                filename: "example".into(),
                access: Access::Open,
            },
        );
        let fetch = files
            .line(br##"{"op":"file","action":{"op":"download","chat":"#dev","id":"f"}}"##)
            .unwrap();
        let [Transfer::Fetch { key, attempt, .. }] = &fetch.transfers[..] else {
            panic!("{fetch:?}")
        };
        files.measured(key, *attempt, blob);
        let mut effects = files.published(key, *attempt);
        files.checked(effects.checks.pop().unwrap().run());
    }

    // Wait for preparation without letting the chat loop accept the result.
    async fn prepared(slot: &mut Option<Pending>) {
        let job = slot.as_mut().unwrap();
        let preparation = job.preparation.as_mut().unwrap();
        assert!(preparation.progress.changed().await.is_err());
    }

    #[tokio::test]
    async fn network_offer_returns_command_and_waits_for_private_publication() {
        use lalia::files::{NetworkResult, network_blob};

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        let path = dir.path().join("example");
        fs::write(&path, b"abc").unwrap();
        let key = ("General".into(), "sender".into(), "attachment".into());
        let job = Job::network_offer(store.clone(), 7, key.clone(), path, 3, None).unwrap();
        let mut slot = Some(Pending::start(job));
        let (pending, result) = loop {
            if let Some(done) = Pending::poll_job(&mut slot).await {
                break done;
            }
            assert!(slot.is_some());
        };
        assert!(slot.is_none());
        assert_eq!((pending.seq, pending.op), (Some(7), "offer"));
        assert_eq!((pending.chat, pending.sender, pending.id), key);
        assert_eq!(pending.filename, "example");
        assert_eq!((pending.bytes, pending.total), (3, Some(3)));
        let staged: Vec<_> = fs::read_dir(dir.path().join("blobs"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let NetworkResult::Imported(object) = result.unwrap().finish_network(&store).unwrap()
        else {
            panic!("offer did not import a file");
        };
        let blob = network_blob(&object).unwrap();
        assert_eq!((object.size, blob.size), (3, 19));
        assert!(!staged.contains(&std::ffi::OsString::from(blob.id.to_string())));
        store.verify(blob).unwrap();
        tokio::select! {
            biased;
            _ = Pending::poll_job(&mut slot) => panic!("empty slot woke the loop"),
            _ = std::future::ready(()) => {}
        }
    }

    #[hegel::test]
    fn only_an_accepted_export_can_create_a_destination(tc: TestCase) {
        let data = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(64));
        let occupied = tc.draw(gs::booleans());
        // Interleave cancels targeting this job or another with the
        // acceptance point. No scheduling assumption about the disk thread.
        let before = tc.draw(gs::vecs(gs::booleans()).max_size(5));
        let after = tc.draw(gs::vecs(gs::booleans()).max_size(5));
        let cancelled = before.contains(&true);
        let dir = tempfile::tempdir().unwrap();
        let (mut files, store) = coordinator(dir.path());
        cache(&mut files, "b", store.import(&data[..], MAX_BYTES).unwrap());
        let dest = tempfile::tempdir().unwrap();
        let out = dest.path().join("copy");
        let line =
            json!({"op":"file","seq":1,"action":{"op":"export","chat":"#dev","id":"f","path":out}});
        let Some(Local::Work(job)) = files.begin(&serde_json::to_vec(&line).unwrap()) else {
            panic!()
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut slot = Some(Pending::start(job));
            if !data.is_empty() {
                assert_eq!(Pending::next(&mut slot, &mut files).await.seq, None);
            }
            prepared(&mut slot).await;
            assert!(!out.exists());
            if occupied {
                fs::write(&out, b"other").unwrap();
            }
            for matches in before {
                let reply = Pending::cancel(&mut slot, Some(2), if matches { 1 } else { 9 });
                assert_eq!(reply.error, (!matches).then_some(Error::StalePending));
            }
            if !cancelled {
                let accepted = Pending::next(&mut slot, &mut files).await;
                assert_eq!((accepted.seq, accepted.error), (None, None));
            }
            for matches in after {
                let reply = Pending::cancel(&mut slot, Some(3), if matches { 1 } else { 9 });
                assert_eq!(
                    reply.error,
                    (!(matches && cancelled)).then_some(Error::StalePending)
                );
            }
            let done = Pending::next(&mut slot, &mut files).await;
            assert_eq!(done.seq, Some(1));
            assert!(slot.is_none());
            assert_eq!(
                Pending::cancel(&mut slot, Some(4), 1).error,
                Some(Error::StalePending)
            );
            let error = if cancelled {
                Some(Error::Cancelled)
            } else {
                occupied.then_some(Error::DestinationExists)
            };
            assert_eq!(done.error, error);
        });
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            usize::from(occupied || !cancelled)
        );
        if occupied {
            assert_eq!(fs::read(out).unwrap(), b"other");
        } else if !cancelled {
            assert_eq!(fs::read(out).unwrap(), data);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn an_empty_offer_reports_a_measured_zero_before_completion() {
        let dir = tempfile::tempdir().unwrap();
        let (mut files, _) = coordinator(dir.path());
        let path = dir.path().join("empty");
        fs::write(&path, []).unwrap();
        let Local::Work(job) = files.prepare_offer(Some(1), "#dev".into(), "f".into(), path, None)
        else {
            panic!()
        };
        let mut slot = Some(Pending::start(job));
        assert_eq!(slot.as_ref().unwrap().total, None);
        assert_eq!(Pending::next(&mut slot, &mut files).await.seq, None);
        let job = slot.as_ref().unwrap();
        assert_eq!((job.bytes, job.total), (0, Some(0)));
        assert_eq!(Pending::cancel(&mut slot, Some(2), 1).error, None);
        assert_eq!(
            Pending::next(&mut slot, &mut files).await.error,
            Some(Error::Cancelled)
        );
        assert_eq!(files.view(), json!([]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn cancellation_wins_even_after_local_copies_finish() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = crate::tests::local(dir.path()).await;
        let remote = iroh::SecretKey::generate().public();
        let pair = serde_json::from_value(json!({"remote":remote})).unwrap();
        let peer = Peer::new(endpoint.id().to_string(), remote.to_string());
        let mut sharing = Sharing::open(dir.path(), &endpoint, &pair, peer, None).unwrap();
        let path = dir.path().join("example");
        let out = dir.path().join("private-destination");
        fs::write(&path, b"abc").unwrap();
        let offer = json!({"op":"offer","chat":"#dev","id":"f","path":path});
        let export = json!({"op":"export","chat":"#dev","id":"f","path":out});
        let open = json!({"op":"open","chat":"#dev","id":"f","sender":remote});
        // Both peers offered the same bytes under the same name and ID.
        // Only the sender distinguishes which copy is being opened.
        let local = endpoint.id();
        let own = json!({"op":"open","chat":"#dev","id":"f","sender":local});
        for (seq, action, sender) in [
            (1, offer.clone(), local),
            (11, open, remote),
            (21, export.clone(), remote),
            (51, own, local),
        ] {
            let started = command(&mut sharing, seq, action.clone());
            assert_eq!((started.seq, started.error), (None, None));
            let phase = if action["op"] == "open" {
                "verifying"
            } else {
                "copying"
            };
            let mut expected = json!({"seq":seq,"op":action["op"],"phase":phase,"chat":"#dev","id":"f",
                "sender":sender,"filename":"example","bytes":0,"total":(seq != 1).then_some(3)});
            assert_eq!(pending(&sharing), expected);
            let busy = command(&mut sharing, seq + 4, offer.clone());
            assert_eq!((busy.seq, busy.error), (Some(seq + 4), Some(Error::Busy)));
            expected["total"] = json!(3);
            // Discovery can coalesce with the final byte count.
            for _ in 0..2 {
                let progress = sharing.next().await;
                assert_eq!((progress.seq, progress.error), (None, None));
                assert!(progress.send.is_empty() && progress.file_path.is_none());
                if pending(&sharing)["bytes"] == 3 {
                    break;
                }
                assert_eq!(pending(&sharing), expected);
            }
            expected["bytes"] = json!(3);
            assert_eq!(pending(&sharing), expected);
            prepared(&mut sharing.active.as_mut().unwrap().pending).await;
            assert!(!out.exists());
            let cancel = |target| json!({"op":"cancel_pending","seq":target});
            let stale = command(&mut sharing, seq + 1, cancel(seq + 5));
            assert_eq!(
                (stale.seq, stale.error),
                (Some(seq + 1), Some(Error::StalePending))
            );
            let ack = command(&mut sharing, seq + 2, cancel(seq));
            assert_eq!((ack.seq, ack.error), (Some(seq + 2), None));
            expected["cancelling"] = json!(true);
            assert_eq!(pending(&sharing), expected);
            let repeat = command(&mut sharing, seq + 3, cancel(seq));
            assert_eq!((repeat.seq, repeat.error), (Some(seq + 3), None));
            let busy = command(&mut sharing, seq + 6, offer.clone());
            assert_eq!((busy.seq, busy.error), (Some(seq + 6), Some(Error::Busy)));
            let stopped = sharing.next().await;
            assert_eq!(
                (stopped.seq, stopped.error),
                (Some(seq), Some(Error::Cancelled))
            );
            assert!(stopped.send.is_empty() && stopped.file_path.is_none());
            assert!(pending(&sharing).is_null() && !out.exists());
            if seq == 1 {
                let active = sharing.active.as_mut().unwrap();
                assert_eq!(active.files.view(), json!([]));
                let blob = lalia::blob::Blob {
                    id: blake3::hash(b"abc").to_string().parse().unwrap(),
                    size: 3,
                };
                assert_eq!(
                    active.store.verify(blob).unwrap_err().kind(),
                    io::ErrorKind::NotFound
                );
                // Install a cached incoming copy to exercise open and export.
                let sent = active
                    .files
                    .line(&serde_json::to_vec(&json!({"op":"file","action":offer})).unwrap())
                    .unwrap();
                assert_eq!(sent.error, None);
                cache(&mut active.files, &remote.to_string(), blob);
            }
        }

        // A destination can appear after the copy, before the commit.
        command(&mut sharing, 31, export);
        assert_eq!(sharing.next().await.seq, None);
        fs::write(&out, b"mine").unwrap();
        assert_eq!(sharing.next().await.seq, None);
        assert_eq!(pending(&sharing)["phase"], "finishing");
        let late = command(&mut sharing, 41, json!({"op":"cancel_pending","seq":31}));
        assert_eq!(
            (late.seq, late.error),
            (Some(41), Some(Error::StalePending))
        );
        let busy = command(&mut sharing, 42, offer);
        assert_eq!((busy.seq, busy.error), (Some(42), Some(Error::Busy)));
        let occupied = sharing.next().await;
        assert_eq!(
            (occupied.seq, occupied.error),
            (Some(31), Some(Error::DestinationExists))
        );
        assert_eq!(fs::read(&out).unwrap(), b"mine");

        // Finish preparing another export, then close the session before the
        // event loop accepts it. Dropping the owner must discard the result.
        fs::remove_file(&out).unwrap();
        let export = json!({"op":"export","chat":"#dev","id":"f","path":out});
        command(&mut sharing, 32, export);
        assert_eq!(sharing.next().await.seq, None);
        prepared(&mut sharing.active.as_mut().unwrap().pending).await;
        drop(sharing);
        endpoint.close().await;
        assert!(!out.exists());
    }
}
