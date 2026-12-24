//! The giving side. iroh-blobs serves whatever is asked for, so every
//! request, and every 16 KiB of an answer, first passes `Exchange::gives`.
//! An outsider cannot tell one refusal from another.
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh_blobs::protocol::{ERR_PERMISSION, GetRequest};
use iroh_blobs::provider;
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
    ThrottleMode,
};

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

/// A fetch of ours asks twice: for the size, and for the bytes.
const MAX_REQUESTS: usize = 64;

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
            tokio::join!(
                provider::handle_connection(conn.clone(), (**store).clone(), events),
                files.judge(peer, asked),
            );
        }
        conn.close(ERR_PERMISSION, b"permission");
        locked(&files.connections).retain(|c| c.stable_id() != conn.stable_id());
        Ok(())
    }

    async fn shutdown(&self) {
        if let Some(store) = self.0.store.get()
            && let Err(error) = store.shutdown().await
        {
            tracing::error!(?error, "close the file store");
        }
    }
}

impl Files {
    /// The rows say `here`. If the bytes cannot be read, nobody is offered them
    /// until the driver has looked. This peer hears both answers, so it asks
    /// again if only one read had failed.
    async fn has_bytes(&self, hash: BlobHash) -> bool {
        let there = !self.read_fails() && matches!(self.stored(hash).await, Ok(Some(_)));
        if !there {
            self.doubt(hash);
        }
        there
    }

    /// Reading a file that should be here failed. The driver finds out whether
    /// it is gone.
    pub(super) fn doubt(&self, hash: BlobHash) {
        let mut exchange = self.exchange();
        locked(&self.view).faults.doubted.insert(hash);
        exchange.withdraw(hash);
        drop(exchange);
        self.exchange_changed();
    }

    fn read_fails(&self) -> bool {
        #[cfg(feature = "test-support")]
        return self
            .read_fault
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(feature = "test-support"))]
        false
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
