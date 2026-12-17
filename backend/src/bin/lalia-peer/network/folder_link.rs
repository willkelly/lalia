//! A subscription lives on one authenticated full connection. It carries
//! the latest state only. A reconnect starts over with a fresh challenge.
use super::*;
use lalia::network_sync::FolderSupport;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

pub(super) struct Link {
    connection: usize,
    signing: Id,
    reader: JoinHandle<()>,
    writer: Option<JoinHandle<()>>,
    pages: Option<watch::Receiver<Option<Id>>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(writer) = &self.writer {
            writer.abort();
        }
    }
}

pub(super) struct Change {
    pub sender: EndpointId,
    pub connection: usize,
    pub share: Option<Share>,
}

impl Link {
    pub(super) fn matches(&self, connection: usize) -> bool {
        self.connection == connection
    }
    pub(super) fn current(&self, connection: &Connection, signing: Id) -> bool {
        self.connection == connection.stable_id() && self.signing == signing
    }

    pub(super) fn subscribed(&self) -> bool {
        self.writer.as_ref().is_some_and(|task| !task.is_finished())
    }

    pub(super) fn pages(&self, connection: &Connection) -> Option<watch::Receiver<Option<Id>>> {
        if !self.matches(connection.stable_id()) || !self.subscribed() {
            return None;
        }
        self.pages.clone()
    }

    pub(super) fn new(
        connection: Connection,
        genesis: Id,
        signing: Id,
        tx: mpsc::Sender<Change>,
    ) -> Self {
        let sender = connection.remote_id();
        let id = connection.stable_id();
        let reader = tokio::spawn(async move {
            let challenge = rand::random();
            let change = |share| Change {
                sender,
                connection: id,
                share,
            };
            let receive = async {
                let mut input = lalia::network_sync::subscribe_folders(&connection, challenge)
                    .await
                    .ok()?;
                // A peer may replace a listing, not use the subscription
                // as an unbounded queue of historical revisions.
                let mut credit = Duration::from_secs(4);
                let mut last = tokio::time::Instant::now();
                for sequence in 1..=u64::MAX {
                    let len = input.read_u32().await.ok()? as usize;
                    if len == 0 || len > folders::MAX_WIRE {
                        return None;
                    }
                    let now = tokio::time::Instant::now();
                    credit = (credit + (now - last))
                        .min(Duration::from_secs(4))
                        .checked_sub(Duration::from_millis(100 + (len / 2048) as u64))?;
                    last = now;
                    let mut bytes = zeroize::Zeroizing::new(vec![0; len]);
                    input.read_exact(&mut bytes).await.ok()?;
                    let listing = folders::verify(
                        signing,
                        genesis,
                        *sender.as_bytes(),
                        challenge,
                        sequence,
                        &bytes,
                    )
                    .ok()?;
                    let share = match listing {
                        Some((listing, automatic)) => {
                            Some(Share::new(Arc::new(listing), automatic)?)
                        }
                        None => None,
                    };
                    tx.send(change(share)).await.ok()?;
                }
                Some(())
            };
            let _ = receive.await;
            let _ = tx.send(change(None)).await;
        });
        Self {
            connection: id,
            signing,
            reader,
            writer: None,
            pages: None,
        }
    }

    pub(super) fn subscribe(
        &mut self,
        stream: SendStream,
        (challenge, features): (Id, FolderSupport),
        local: EndpointId,
        genesis: Id,
        key: &SigningKey,
        mut state: watch::Receiver<Announcement>,
    ) {
        // Never let repeated subscriptions allocate unbounded tasks or
        // induce repeated signatures for an unchanged, large listing.
        if self.writer.is_some() {
            return;
        }
        let key = key.clone();
        let (published, active) = watch::channel(None);
        if features == FolderSupport::Pages {
            self.pages = Some(active);
        }
        self.writer = Some(tokio::spawn(async move {
            // Reset rather than implicitly finishing pending writes when
            // membership or local sharing authority is withdrawn.
            struct Output(SendStream);
            impl Drop for Output {
                fn drop(&mut self) {
                    let _ = self.0.reset(iroh_blobs::protocol::ERR_PERMISSION);
                }
            }
            let mut output = Output(stream);
            for sequence in 1..=u64::MAX {
                let listing = state.borrow_and_update().clone();
                let Ok(bytes) = features.sign(
                    &key,
                    genesis,
                    *local.as_bytes(),
                    challenge,
                    sequence,
                    listing.offer(),
                ) else {
                    return;
                };
                let bytes = zeroize::Zeroizing::new(bytes);
                if output.0.write_u32(bytes.len() as u32).await.is_err()
                    || output.0.write_all(&bytes).await.is_err()
                {
                    return;
                }
                drop(bytes);
                // Do not serve a guessed next revision ahead of its signed
                // announcement. Ending the writer closes this grant too.
                published.send_replace(match &listing {
                    Announcement::Paged(tree, _) if features == FolderSupport::Pages => {
                        Some(tree.revision())
                    }
                    _ => None,
                });
                drop(listing);
                tokio::select! {
                    _ = output.0.stopped() => return,
                    result = state.changed() => if result.is_err() { return },
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_subscribers_see_a_complete_listing_or_a_withdrawal() {
        let entry = |name: &str, size| folders::Entry {
            path: name.into(),
            file: FileObject {
                ciphertext: [1; 32],
                key: [2; 32],
                size,
            },
            digest: [3; 32],
        };
        let listing = Arc::new(Listing {
            name: "Movies".into(),
            entries: vec![entry("feature", (8 << 30) + 1), entry("short", 8 << 30)],
        });
        let message = Announcement::Inline(listing.clone(), true);
        let key = SigningKey::from_bytes(&[3; 32]);
        let receive = |message: &Announcement, support: FolderSupport| {
            let wire = support
                .sign(&key, [1; 32], [2; 32], [3; 32], 1, message.offer())
                .unwrap();
            folders::verify(
                key.verifying_key().to_bytes(),
                [1; 32],
                [2; 32],
                [3; 32],
                1,
                &wire,
            )
            .unwrap()
        };
        assert_eq!(
            receive(&message, FolderSupport::LargeFiles),
            Some(((*listing).clone(), true))
        );
        assert_eq!(receive(&message, FolderSupport::Legacy), None);
        let compatible = Arc::new(Listing {
            name: listing.name.clone(),
            entries: vec![entry("feature", 8 << 30), entry("short", 8 << 30)],
        });
        let message = Announcement::Inline(compatible.clone(), true);
        assert_eq!(
            receive(&message, FolderSupport::Legacy),
            Some(((*compatible).clone(), false))
        );
        for support in [FolderSupport::LargeFiles, FolderSupport::Pages] {
            assert_eq!(
                receive(&message, support),
                Some(((*compatible).clone(), true))
            );
        }
    }

    #[tokio::test]
    async fn reconnect_uses_a_new_challenge_and_rejects_captured_announcements() {
        let local = async || crate::tests::local(tempfile::tempdir().unwrap().path()).await;
        let (client, publisher) = tokio::join!(local(), local());
        let key = SigningKey::from_bytes(&rand::random());
        let genesis = [5; 32];
        let listing = Listing {
            name: "Photos".into(),
            entries: vec![],
        };
        let mut captured = None;
        let mut queued = None;
        for reconnect in [false, true] {
            let (out, incoming) =
                tokio::join!(client.connect(publisher.addr(), transport::ALPN), async {
                    publisher.accept().await.unwrap().await.unwrap()
                });
            let (tx, mut rx) = mpsc::channel(2);
            let link = Link::new(out.unwrap(), genesis, key.verifying_key().to_bytes(), tx);
            let (mut send, mut recv) = incoming.accept_bi().await.unwrap();
            let request: Value =
                serde_json::from_slice(&recv.read_to_end(1024).await.unwrap()).unwrap();
            let mut challenge = [0; 32];
            hex::decode_to_slice(
                request["chat_live"]["challenge"].as_str().unwrap(),
                &mut challenge,
            )
            .unwrap();
            let (first, bytes) = captured.get_or_insert_with(|| {
                (
                    challenge,
                    folders::sign(
                        &key,
                        genesis,
                        *publisher.id().as_bytes(),
                        challenge,
                        1,
                        Some((&listing, false)),
                    )
                    .unwrap(),
                )
            });
            assert_eq!(*first != challenge, reconnect);
            send.write_u32(bytes.len().try_into().unwrap())
                .await
                .unwrap();
            send.write_all(bytes).await.unwrap();
            let update = rx.recv().await.unwrap();
            assert_eq!(update.share.is_none(), reconnect);
            if !reconnect {
                queued = Some(update);
                // A replay on the original stream has the wrong sequence.
                send.write_u32(bytes.len().try_into().unwrap())
                    .await
                    .unwrap();
                send.write_all(bytes).await.unwrap();
                assert!(rx.recv().await.unwrap().share.is_none());
            } else {
                // A verified update queued before disconnection must
                // not populate the new link, even for the same device.
                let mut state = Folders::default();
                state.links.insert(publisher.id(), link);
                state.tx.send(queued.take().unwrap()).await.unwrap();
                let mut slot = Some(state);
                Folders::next(&mut slot).await;
                assert!(slot.unwrap().shares.is_empty());
            }
            incoming.close(0u32.into(), b"finished");
        }
    }
}
