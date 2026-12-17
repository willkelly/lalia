//! One owner of the private stage per offer, across route changes.

use super::sharing::BlobRoute;
use std::{collections::HashMap, io, sync::Arc};

use iroh::{Endpoint, EndpointAddr};
use lalia::{
    blob::{Blob, BlobStore},
    blob_transport::{ALPN, FetchError, Staged},
    files::{self, Key, Transfer},
};
use tokio::{
    sync::{Semaphore, mpsc, watch},
    task::{JoinSet, spawn_blocking},
};

pub(super) struct Downloads {
    shared: Arc<Shared>,
    workers: JoinSet<()>,
    offers: HashMap<Key, Offer>,
    updates: mpsc::Receiver<Update>,
}

struct Shared {
    store: Arc<BlobStore>,
    endpoint: Endpoint,
    target: EndpointAddr,
    max_bytes: u64,
    fetches: Semaphore,
    commits: Semaphore,
    updates: mpsc::Sender<Update>,
}

struct Offer {
    blob: Blob,
    plan: Plan,
    worker: Option<watch::Sender<Plan>>,
}

#[derive(Clone)]
struct Plan {
    attempt: u64,
    action: Action,
    route: Option<Arc<BlobRoute>>,
    // A quick cancel + download may coalesce into one watch notification.
    // The new attempt must nevertheless discard the old stage first.
    discard_through: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Fetch(u64),
    Pause,
    Discard,
    Publish,
}

pub(super) struct Update {
    key: Key,
    attempt: u64,
    result: Outcome,
}

enum Outcome {
    Progress(u64),
    Measured(Blob),
    Failed(io::ErrorKind),
    StageFailed,
    Published,
    Discarded(io::Result<()>),
}

impl Update {
    pub(super) fn apply(self, files: &mut files::Coordinator) -> files::Effects {
        let stopped = matches!(
            self.result,
            Outcome::Failed(_) | Outcome::StageFailed | Outcome::Discarded(_)
        );
        let mut effects = match self.result {
            Outcome::Progress(n) => files.progress(&self.key, self.attempt, n),
            Outcome::Measured(blob) => files.measured(&self.key, self.attempt, blob),
            Outcome::Failed(kind) => files.failed(&self.key, self.attempt, kind),
            Outcome::StageFailed => files.stage_failed(&self.key, self.attempt),
            Outcome::Published => files.published(&self.key, self.attempt),
            Outcome::Discarded(result) => files::Effects {
                error: result.err().map(Into::into),
                ..Default::default()
            },
        };
        // A failed route may still have an active reservation. The book
        // decides whether the lease actually ended, after committing it.
        if stopped && let Err(e) = files.stage_closed(&self.key, self.attempt) {
            effects.error.get_or_insert(e);
        }
        effects
    }
}

impl Downloads {
    pub(super) fn new(
        store: Arc<BlobStore>,
        endpoint: Endpoint,
        target: EndpointAddr,
        max_bytes: u64,
    ) -> Self {
        let (tx, updates) = mpsc::channel(32);
        Self {
            shared: Arc::new(Shared {
                store,
                endpoint,
                target,
                max_bytes,
                fetches: Semaphore::new(4),
                // Stalled dials cannot starve publication or cleanup.
                commits: Semaphore::new(2),
                updates: tx,
            }),
            workers: JoinSet::new(),
            offers: HashMap::new(),
            updates,
        }
    }

    pub(super) fn apply(&mut self, transfer: Transfer, route: Option<&Arc<BlobRoute>>) {
        let (key, attempt, action, blob) = match transfer {
            Transfer::Fetch {
                key,
                attempt,
                blob,
                offset,
            } => {
                // A full checkpoint is measured locally, including at startup.
                if offset != blob.size && route.is_none() {
                    return;
                }
                (key, attempt, Action::Fetch(offset), blob)
            }
            Transfer::Stop {
                key,
                blob,
                attempt,
                discard,
            } => (
                key,
                attempt,
                if discard {
                    Action::Discard
                } else {
                    Action::Pause
                },
                blob,
            ),
            Transfer::Publish { key, attempt, blob } => (key, attempt, Action::Publish, blob),
        };
        if let Some(offer) = self.offers.get_mut(&key) {
            let plan = &mut offer.plan;
            if blob != offer.blob {
                return;
            }
            match action {
                Action::Fetch(_) if attempt > plan.attempt => plan.attempt = attempt,
                Action::Fetch(_) => return,
                _ if attempt != plan.attempt => return,
                // An offline renewal after a failed measurement may close
                // without a new Fetch. It needs its own acknowledgment if
                // the previous discard has already been delivered.
                _ if plan.action == Action::Discard
                    && (action != Action::Discard || offer.worker.is_some()) =>
                {
                    return;
                }
                Action::Publish if !matches!(plan.action, Action::Fetch(_)) => return,
                Action::Discard => plan.discard_through = attempt,
                _ => (),
            }
            plan.action = action;
            plan.route = route.cloned();
            if let Some(worker) = &offer.worker {
                worker.send_replace(plan.clone());
                return;
            }
        }
        // An offline cancellation can be the first event after restart.
        if matches!(action, Action::Fetch(_) | Action::Discard) {
            let plan = Plan {
                attempt,
                action,
                route: route.cloned(),
                discard_through: if action == Action::Discard {
                    attempt
                } else {
                    0
                },
            };
            let (worker, rx) = watch::channel(plan.clone());
            self.workers
                .spawn(self.shared.clone().run(key.clone(), blob, rx));
            self.offers.insert(
                key,
                Offer {
                    blob,
                    plan,
                    worker: Some(worker),
                },
            );
        }
    }

    #[cfg(test)]
    pub(super) async fn shutdown(&mut self) {
        self.workers.shutdown().await;
    }

    pub(super) async fn next(&mut self) -> Update {
        loop {
            let update = tokio::select! {
                Some(result) = self.workers.join_next(), if !self.workers.is_empty() => {
                    result.expect("download worker panicked");
                    continue;
                }
                Some(update) = self.updates.recv() => update,
            };
            let Some(offer) = self.offers.get_mut(&update.key) else {
                continue;
            };
            if update.attempt != offer.plan.attempt || offer.worker.is_none() {
                continue;
            }
            match (&update.result, offer.plan.action) {
                (Outcome::Discarded(_), Action::Discard)
                | (Outcome::Published, Action::Publish) => {
                    // Retain the attempt number to reject replays, not the task.
                    offer.worker = None;
                }
                (_, Action::Discard | Action::Pause) => continue,
                _ => (),
            }
            return update;
        }
    }
}

impl Shared {
    async fn run(self: Arc<Self>, key: Key, blob: Blob, mut rx: watch::Receiver<Plan>) {
        let mut stage: Option<Staged> = None;
        let mut discarded = 0;
        loop {
            let plan = rx.borrow_and_update().clone();
            let update = |result| Update {
                key: key.clone(),
                attempt: plan.attempt,
                result,
            };
            if plan.discard_through > discarded {
                let _permit = self.commits.acquire().await.unwrap();
                let store = self.store.clone();
                let key = key.clone();
                let mut old = stage.take();
                if let Some(stage) = &mut old {
                    stage.drain().await;
                }
                let result = spawn_blocking(move || match old {
                    Some(stage) => stage.discard(),
                    None => store.discard_stage(&key, blob),
                })
                .await
                .map_err(io::Error::other)
                .and_then(|r| r);
                discarded = plan.discard_through;
                if plan.action == Action::Discard || result.is_err() {
                    let _ = self.updates.send(update(Outcome::Discarded(result))).await;
                }
            }
            let outcome = match plan.action {
                Action::Discard | Action::Pause => None,
                Action::Fetch(offset) => {
                    let _permit = tokio::select! {
                        biased;
                        Ok(()) = rx.changed() => continue,
                        permit = self.fetches.acquire() => permit.unwrap(),
                    };
                    // Never cancel a blocking operation that owns the lock.
                    if stage.is_none() {
                        let key = key.clone();
                        let store = self.store.clone();
                        let limit = self.max_bytes;
                        stage = spawn_blocking(move || {
                            Staged::resume(store, blob, limit, &key, offset)
                        })
                        .await
                        .ok()
                        .and_then(Result::ok);
                    }
                    match stage.as_mut() {
                        None => Some(Outcome::StageFailed),
                        Some(stage) => Some(tokio::select! {
                            biased;
                            Ok(()) = rx.changed() => continue,
                            result = self.fetch(stage, blob, offset, plan.route.as_deref(), &update) => result,
                        }),
                    }
                }
                Action::Publish => {
                    let _permit = self.commits.acquire().await.unwrap();
                    if rx.has_changed().unwrap_or(true) {
                        continue;
                    }
                    Some(match stage.take() {
                        Some(stage) if stage.measured() == Some(blob) => {
                            match spawn_blocking(move || stage.publish()).await {
                                Ok(Ok(_)) => Outcome::Published,
                                _ => Outcome::Failed(io::ErrorKind::Other),
                            }
                        }
                        _ => Outcome::Failed(io::ErrorKind::Other),
                    })
                }
            };
            if let Some(outcome) = outcome {
                if matches!(
                    outcome,
                    Outcome::StageFailed | Outcome::Failed(io::ErrorKind::PermissionDenied)
                ) && let Some(mut failed) = stage.take()
                {
                    failed.drain().await;
                }
                let _ = self.updates.send(update(outcome)).await;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    async fn fetch(
        &self,
        stage: &mut Staged,
        blob: Blob,
        offset: u64,
        route: Option<&BlobRoute>,
        update: impl Fn(Outcome) -> Update,
    ) -> Outcome {
        // Only a committed full checkpoint may skip the GET. A previous
        // attempt could have finished just as its route was lost.
        if offset == blob.size {
            return stage
                .measured()
                .map_or(Outcome::StageFailed, Outcome::Measured);
        }
        let Some(route) = route.filter(|r| r.open()) else {
            return Outcome::Failed(io::ErrorKind::NotConnected);
        };
        let Ok(connection) = self.endpoint.connect(self.target.clone(), ALPN).await else {
            return Outcome::Failed(io::ErrorKind::Other);
        };
        if !route.register(&connection) {
            return Outcome::Failed(io::ErrorKind::NotConnected);
        }
        let start = offset.min(stage.offset());
        let result = stage
            .fetch(&connection, self.target.id, start, |n| {
                // Checkpoints are absolute; a later one subsumes a skipped update.
                let _ = self.updates.try_send(update(Outcome::Progress(n)));
                Ok(())
            })
            .await;
        match result {
            Ok(actual) => Outcome::Measured(actual),
            Err(FetchError::Denied) => Outcome::Failed(io::ErrorKind::PermissionDenied),
            Err(FetchError::Local(_)) => Outcome::StageFailed,
            Err(_) => Outcome::Failed(io::ErrorKind::Other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restored_offline_cancel_releases_the_stage_before_a_new_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = crate::tests::local(dir.path()).await;
        let store = Arc::new(BlobStore::open(dir.path().join("cache")).unwrap());
        let key = ("#dev".into(), "peer".into(), "first".into());
        let blob = store.import(&b"pending"[..], 32).unwrap();
        drop(Staged::resume(store.clone(), blob, 32, &key, 0).unwrap());
        let mut downloads = Downloads::new(store.clone(), endpoint.clone(), endpoint.addr(), 32);
        for _ in 0..2 {
            downloads.apply(
                Transfer::Stop {
                    key: key.clone(),
                    blob,
                    attempt: 1,
                    discard: true,
                },
                None,
            );
            let update = downloads.next().await;
            assert!(matches!(update.result, Outcome::Discarded(Ok(()))));
        }
        assert_eq!(store.sweep_stages([]).unwrap(), 0);
        store.verify(blob).unwrap();
        endpoint.close().await;
    }

    #[tokio::test]
    async fn offline_recovery_measures_complete_bytes_on_either_side_of_rename() {
        use lalia::{
            Peer,
            files::{Coordinator, Message, Policy, Reference},
        };
        use lalia_core::files::Access;
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let endpoint = crate::tests::local(dir.path()).await;
        for (id, renamed) in [("stage", false), ("installed", true)] {
            let dir = tempfile::tempdir().unwrap();
            let cache = dir.path().join("cache");
            let store = Arc::new(BlobStore::open(&cache).unwrap());
            let open = || {
                Coordinator::open(
                    dir.path(),
                    Peer::new("b".into(), "a".into()),
                    "b",
                    "a",
                    store.clone(),
                    Policy {
                        max_bytes: 32,
                        recorder: true,
                        trust_recorder: false,
                    },
                )
                .unwrap()
            };
            let mut downloads =
                Downloads::new(store.clone(), endpoint.clone(), endpoint.addr(), 32);
            let mut files = open();
            files.connected();
            let blob = store.import(id.as_bytes(), 32).unwrap();
            let file = Reference {
                chat: "#dev".into(),
                id: id.into(),
                hash: blob.id,
                size: blob.size,
            };
            files.receive(
                "a",
                Message::Offer {
                    file: file.clone(),
                    filename: id.into(),
                    access: Access::Open,
                },
            );
            let start = files.receive("a", Message::Approve { file, lease: 0 });
            let [Transfer::Fetch { key, attempt, .. }] = &start.transfers[..] else {
                panic!("{start:?}");
            };
            files.measured(key, *attempt, blob);
            drop(files);
            let installed = cache.join(blob.id.to_string());
            let path = if renamed {
                installed
            } else {
                drop(Staged::resume(store.clone(), blob, 32, key, 0).unwrap());
                let stage = fs::read_dir(&cache)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|p| {
                        p.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".lalia-stage-")
                    })
                    .unwrap();
                fs::rename(installed, &stage).unwrap();
                stage
            };
            // The length is correct, but neither a checkpoint nor a digest
            // filename proves that the interrupted transfer is intact.
            fs::write(path, vec![0; id.len()]).unwrap();
            let mut files = open();
            let mut recovery = files.recover_stages().unwrap();
            assert!(
                matches!(&recovery[..], [Transfer::Fetch { offset, .. }] if *offset == blob.size)
            );
            downloads.apply(recovery.pop().unwrap(), None);
            let update = downloads.next().await;
            assert!(matches!(update.result, Outcome::Measured(actual) if actual != blob));
            let lost = update.apply(&mut files);
            assert!(lost.send.is_empty());
            assert_eq!(files.view()[0]["failure"], "integrity");
            assert_eq!(files.view()[0]["retention"], "saving");
            downloads.apply(lost.transfers.into_iter().next().unwrap(), None);
            assert!(matches!(
                downloads.next().await.result,
                Outcome::Discarded(Ok(()))
            ));
        }
        endpoint.close().await;
    }
}
