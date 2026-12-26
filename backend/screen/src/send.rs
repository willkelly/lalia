//! From one encoder to each viewer, one stream for each group of pictures.
//! Nothing here waits for a viewer: what one cannot take is cut off, and they
//! go on with the next group.
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio_util::task::AbortOnDropHandle;

use crate::wire::{self, Header};
use crate::{IoFuture, Picture};

/// An ended group is cut off when this many pictures came after its end and
/// the viewer has not all of it. At its end the rest is still on its way to
/// every healthy viewer.
const LATE: u32 = 10;
/// Groups that a viewer has not finished, with the present one. A peer allows
/// only a few streams at once.
const OPEN: usize = 4;
/// Pictures that wait for a slow stream, about a second at the normal
/// setting. The stream itself holds as much again.
const WAITING: usize = 60;

/// Where the pictures for one viewer go: their Link.
pub trait Lane: Send + Sync {
    /// Start a stream for a group.
    fn open(&self) -> IoFuture<'_, Box<dyn Group>>;
}

/// Dropping it cuts the rest of the group off, unless all of it has arrived.
pub trait Group: AsyncWrite + Send {
    /// After the shutdown: the viewer has everything, or wants no more.
    fn arrived(self: Pin<&mut Self>) -> IoFuture<'_, ()>;
}

struct Sending {
    /// None: the group has ended.
    waiting: Option<mpsc::Sender<Bytes>>,
    /// Pictures since its end.
    since: u32,
    task: AbortOnDropHandle<()>,
}

struct Viewer {
    lane: Arc<dyn Lane>,
    /// Only the last one can be present. If it has ended too, this viewer
    /// waits for the next group.
    groups: VecDeque<Sending>,
}

/// `K` names a viewer. One who comes back over another Link is a new one.
pub(crate) struct Fan<K> {
    runtime: Handle,
    number: u64,
    stream: u64,
    group: u64,
    viewers: BTreeMap<K, Viewer>,
}

impl<K: Ord + Clone> Fan<K> {
    pub fn new(runtime: Handle, number: u64, stream: u64) -> Self {
        Self {
            runtime,
            number,
            stream,
            group: 0,
            viewers: BTreeMap::new(),
        }
    }

    /// Whether somebody is new and waits for a group.
    pub fn settle(&mut self, lanes: &BTreeMap<K, Arc<dyn Lane>>) -> bool {
        self.viewers.retain(|k, _| lanes.contains_key(k));
        let before = self.viewers.len();
        for (key, lane) in lanes {
            self.viewers.entry(key.clone()).or_insert_with(|| Viewer {
                lane: lane.clone(),
                groups: VecDeque::new(),
            });
        }
        self.viewers.len() > before
    }

    pub fn send(&mut self, picture: &Picture) {
        let Some(raw) = wire::encode(picture) else {
            tracing::warn!(bytes = picture.data.len(), "a picture cannot be sent");
            // The next ones of the group build on it.
            for viewer in self.viewers.values_mut() {
                viewer.groups.clear();
            }
            return;
        };
        if picture.starts_group {
            self.group += 1;
        }
        let header = Header {
            number: self.number,
            stream: self.stream,
            group: self.group,
        };
        for viewer in self.viewers.values_mut() {
            viewer.groups.retain_mut(|sending| {
                if sending.waiting.is_none() {
                    sending.since += 1;
                }
                sending.since < LATE && !sending.task.is_finished()
            });
            if picture.starts_group {
                if let Some(present) = viewer.groups.back_mut()
                    && present.waiting.take().is_some()
                {
                    present.since = 1;
                }
                while viewer.groups.len() >= OPEN {
                    viewer.groups.pop_front();
                }
                let (waiting, pictures) = mpsc::channel(WAITING);
                let job = send(viewer.lane.clone(), header, pictures);
                viewer.groups.push_back(Sending {
                    waiting: Some(waiting),
                    since: 0,
                    task: AbortOnDropHandle::new(self.runtime.spawn(job)),
                });
            }
            let present = viewer.groups.back().and_then(|g| g.waiting.as_ref());
            if present.is_some_and(|waiting| waiting.try_send(raw.clone()).is_err()) {
                viewer.groups.pop_back();
            }
        }
    }
}

async fn send(lane: Arc<dyn Lane>, header: Header, mut pictures: mpsc::Receiver<Bytes>) {
    let sent: io::Result<()> = async {
        let mut group = Box::into_pin(lane.open().await?);
        group.write_all(&header.encode()).await?;
        while let Some(raw) = pictures.recv().await {
            group.write_all(&raw).await?;
        }
        group.shutdown().await?;
        group.as_mut().arrived().await
    }
    .await;
    if let Err(error) = sent {
        // The viewer went on to another group, or their Link has ended.
        tracing::debug!(%error, group = header.group, "a group was not sent");
    }
}
