//! The giving side. iroh-blobs serves whatever is asked for, so every
//! request, and every 16 KiB of an answer, first passes `Exchange::gives`.
//! An outsider cannot tell one refusal from another.
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh_blobs::api::Store;
use iroh_blobs::protocol::{ChunkRangesSeq, Request};
use iroh_blobs::protocol::{ERR_PERMISSION, GetRequest};
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
    ThrottleMode,
};
use iroh_blobs::provider::{self, StreamPair};

use super::*;

/// Nothing is served unasked. A kind of request that this version does not
/// use is off.
const MASK: EventMask = EventMask {
    connected: ConnectMode::None,
    get: RequestMode::Intercept,
    get_many: RequestMode::Disabled,
    push: RequestMode::Disabled,
    observe: ObserveMode::Disabled,
    throttle: ThrottleMode::Intercept,
};

/// For one connection, with those that have ended. Whoever fetches counts on
/// it and dials again before (`fetch.rs`), so it may never be less.
pub(super) const MAX_REQUESTS: usize = 64;

pub(in crate::sync) struct Give(pub(in crate::sync) Arc<Files>);

impl std::fmt::Debug for Give {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Give")
    }
}

/// A blob whose size is a multiple of 32 also reads as a list of hashes.
/// Then later offsets would mean the files in that list.
fn names_one_file(request: &GetRequest) -> bool {
    !request.ranges.is_infinite()
        && request
            .ranges
            .iter_non_empty_infinite()
            .all(|(offset, _)| offset == 0)
}

impl ProtocolHandler for Give {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let files = &self.0;
        let peer = DeviceId::from_bytes(*conn.remote_id().as_bytes());
        // First in the list, then the question: a Link that ends between
        // the two closes this connection.
        locked(&files.connections).push(conn.clone());
        // Opened also if there is nothing to give, or the peer could tell.
        if files.exchange().is_linked(peer)
            && let Ok(store) = files.store().await
        {
            let (events, asked) = EventSender::channel(32, MASK);
            let answers = async {
                // The tasks end with the connection.
                let mut answers = tokio::task::JoinSet::new();
                while let Ok(pair) = StreamPair::accept(&conn, events.clone()).await {
                    let (files, store) = (files.clone(), (**store).clone());
                    answers.spawn(async move { files.answer(peer, pair, store).await });
                    while answers.try_join_next().is_some() {}
                }
                drop(events);
            };
            tokio::join!(answers, files.judge(peer, asked));
        }
        conn.close(ERR_PERMISSION, b"permission");
        locked(&files.connections).retain(|c| c.stable_id() != conn.stable_id());
        Ok(())
    }
}

impl Files {
    /// One request. What lies outside the store is given from there, all else
    /// by iroh-blobs.
    async fn answer(self: Arc<Self>, peer: DeviceId, mut pair: StreamPair, store: Store) {
        let answered = async {
            let get = match pair.read_request().await? {
                Request::Get(get) => get,
                Request::GetMany(request) => {
                    return provider::handle_get_many(pair, store, request).await;
                }
                Request::Observe(request) => {
                    return provider::handle_observe(pair, store, request).await;
                }
                Request::Push(request) => {
                    return provider::handle_push(pair, store, request).await;
                }
                Request::Slot2
                | Request::Slot3
                | Request::Slot4
                | Request::Slot5
                | Request::Slot6
                | Request::Slot7 => return Ok(()),
            };
            let hash = BlobHash::from_bytes(*get.hash.as_bytes());
            // Whoever fetches asks without an end only for the last that they lack.
            let mut asked = get.ranges.iter_non_empty_infinite();
            let to_the_end = asked
                .next()
                .is_some_and(|(_, r)| r.boundaries().len() % 2 == 1);
            let is_last = to_the_end && get.ranges != ChunkRangesSeq::verified_size();
            if self.lies_there(hash) {
                let tracker = match pair.get_request(|| get.clone()).await {
                    Ok(tracker) => tracker,
                    // Dropping the stream would not say why.
                    Err(_) => return provider::handle_get(pair, store, get).await,
                };
                let mut writer = pair.into_writer(tracker).await?;
                let ranges = get.ranges.iter_non_empty_infinite().next();
                let ranges = ranges.map(|(_, ranges)| ranges.clone());
                let ranges = ranges.unwrap_or_default();
                let given = self.give_own(peer, hash, &ranges, &mut writer.inner).await;
                if !given.unwrap_or_else(|error| {
                    tracing::warn!(?error, "give a file from where it lies");
                    false
                }) {
                    writer.inner.reset(ERR_PERMISSION).ok();
                    return Ok(());
                }
            } else {
                provider::handle_get(pair, store, get).await?;
            }
            if is_last {
                self.has_given(peer, hash).await;
            }
            Ok(())
        };
        if let Err(error) = answered.await {
            tracing::debug!("an answer failed: {error:#}");
        }
    }

    /// The person sees that a file is not only here any more.
    async fn has_given(&self, peer: DeviceId, hash: BlobHash) {
        let chats = self.exchange().chats_for(peer, hash);
        let lies = {
            let view = locked(&self.view);
            let mut rows = view.rows.iter();
            rows.any(|r| r.file.hash == hash && r.lies.is_some() && !r.given)
        };
        let Some(node) = self.node.get().and_then(Weak::upgrade).filter(|_| lies) else {
            return;
        };
        let tasks = node.tasks.clone();
        let noted = async move {
            let noted = node.file_note(move |s| s.store.file_given(hash, &chats));
            noted.await.map_err(Fault::error)
        };
        if let Err(error) = tasks.node(noted).await.flatten()
            && is_failure(&error)
        {
            tracing::error!(?error, "note that a file was given");
        }
    }

    /// The rows say `here`. A peer that asked hears both answers, so it asks
    /// again if only one read had failed.
    pub(super) async fn has_bytes(&self, hash: BlobHash) -> bool {
        if self.lies_there(hash) {
            // Compared and proven when it is read.
            return true;
        }
        let there = !self.read_fails() && matches!(self.stored(hash).await, Ok(Some(_)));
        if !there {
            self.doubt(hash);
        }
        there
    }

    /// Reading a file that should be here failed. The driver finds out whether
    /// it is gone.
    pub(in crate::sync) fn doubt(&self, hash: BlobHash) {
        let mut exchange = self.exchange();
        locked(&self.view).faults.doubted.insert(hash);
        exchange.withdraw(hash);
        drop(exchange);
        self.exchange_changed();
    }

    /// Answer every question of one connection.
    async fn judge(&self, peer: DeviceId, mut asked: mpsc::Receiver<ProviderMessage>) {
        // They end with the connection, which carries one file.
        let mut running = BTreeMap::new();
        while let Some(message) = asked.recv().await {
            match message {
                ProviderMessage::GetRequestReceived(m) => {
                    let hash = BlobHash::from_bytes(*m.inner.request.hash.as_bytes());
                    let gives = running.len() < MAX_REQUESTS
                        && names_one_file(&m.inner.request)
                        && self.exchange().gives(peer, hash)
                        && self.has_bytes(hash).await;
                    let answer = if gives {
                        running.insert(m.inner.request_id, hash);
                        Ok(())
                    } else {
                        Err(AbortReason::Permission)
                    };
                    m.tx.send(answer).await.ok();
                }
                ProviderMessage::Throttle(m) => {
                    let hash = running.get(&m.inner.request_id);
                    let gives = hash.is_some_and(|&hash| self.exchange().gives(peer, hash));
                    let answer = if gives {
                        Ok(())
                    } else {
                        Err(AbortReason::Permission)
                    };
                    m.tx.send(answer).await.ok();
                }
                // Switched off by the mask. Dropping a question refuses it.
                ProviderMessage::ClientConnected(_)
                | ProviderMessage::ClientConnectedNotify(_)
                | ProviderMessage::ConnectionClosed(_)
                | ProviderMessage::GetRequestReceivedNotify(_)
                | ProviderMessage::GetManyRequestReceived(_)
                | ProviderMessage::GetManyRequestReceivedNotify(_)
                | ProviderMessage::PushRequestReceived(_)
                | ProviderMessage::PushRequestReceivedNotify(_)
                | ProviderMessage::ObserveRequestReceived(_)
                | ProviderMessage::ObserveRequestReceivedNotify(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::input_tests;
    use super::*;
    use lalia_core::OwnPath;

    /// Whoever has got all of it closes the connection at once, and the answer
    /// is dropped with it.
    #[tokio::test]
    async fn what_an_answer_notes_outlives_its_connection() {
        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        let (go, wait) = tokio::sync::oneshot::channel();
        let (done, noted) = tokio::sync::oneshot::channel();
        drop(node.tasks.node(async move {
            wait.await.unwrap();
            done.send(()).unwrap();
        }));
        go.send(()).unwrap();
        noted.await.expect("dropped with its connection");
        node.shutdown().await.unwrap();
    }

    /// The router closes after the last job, so an answer can still come with
    /// one. It would keep the closed node, and nothing waits for it any more.
    #[tokio::test]
    async fn no_job_of_an_answer_starts_after_the_end_of_the_node() {
        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        node.shutdown().await.unwrap();
        let (tasks, kept) = (node.tasks.clone(), node.clone());
        let late = tasks.node(async move {
            std::future::pending::<()>().await;
            drop(kept);
        });
        let left = Arc::downgrade(&node);
        drop(node);
        assert!(left.upgrade().is_none(), "a job keeps the closed node");
        assert_eq!(late.await.unwrap_err().to_string(), "closing");
    }

    /// Closing Lalia does not wait for an answer to another device. Such an
    /// answer runs in the network runtime and may still ask the node then,
    /// which looks into the locked state for the reason of its end. `NodeLock`
    /// ends the program if a network thread does that.
    #[tokio::test]
    async fn an_answer_that_meets_the_end_of_the_node_does_not_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let node = input_tests::open(&dir.path().join("store.db")).await;
        let files = node.files.clone();
        let hash = BlobHash::from_bytes([1; 32]);
        let row = FileRow {
            key: FileKey {
                chat: AudienceId::from_bytes([1; 32]),
                feature: FeatureLabel::Chat,
                item: vec![1],
                part: 0,
            },
            file: FileRef {
                hash,
                size: 1,
                name: "a".into(),
                shape: None,
            },
            bytes: Bytes::Here,
            stored: false,
            lies: Some(PathState::There),
            given: false,
            save: Save::No,
            place: None,
            original_known: false,
        };
        locked(&files.view).rows = Arc::new(vec![row]);
        node.shutdown().await.unwrap();
        let at = OwnPath {
            path: "/a".into(),
            disk: "/".into(),
            size: 1,
            time: 0,
        };
        let answer = node.tasks.network(async move {
            assert!(files.own_paths(hash).await.is_err());
            let known = (at, PathState::There);
            let seen = files.seen(hash, &known, PathState::Changed).await;
            assert!(seen.is_err());
            files.has_given(DeviceId::from_bytes([2; 32]), hash).await;
        });
        answer.await.unwrap();
    }
}
