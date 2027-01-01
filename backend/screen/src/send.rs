//! From one encoder to each viewer, one stream for each group of pictures.
//! Nothing here waits for a viewer: what one cannot take is cut off, and they
//! go on with the next group.
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::task::AbortOnDropHandle;

use crate::wire::{self, Header};
use crate::{GROUP, IoFuture, Picture};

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
/// All outstanding groups on one lane together, including writes waiting
/// for transport credit. Large keyframes must not fill 60 slots each.
const BYTES: usize = 2 << 20;

/// A Link, or the one upload to the forwarder.
pub trait Lane: Send + Sync {
    /// Start a stream for a group.
    fn open(&self) -> IoFuture<'_, Box<dyn Group>>;

    /// Direct Links use the existing plaintext framing inside QUIC. An
    /// upload seals before queuing. None cuts off a retired upload.
    fn prepare(
        &self,
        header: Header,
        position: u64,
        _regular: bool,
        raw: Bytes,
    ) -> Option<(Option<Bytes>, Bytes)> {
        Some(((position == 0).then(|| header.encode()), raw))
    }
}

/// Dropping it cuts the rest of the group off, unless all of it has arrived.
pub trait Group: AsyncWrite + Send {
    /// After the shutdown: the viewer has everything, or wants no more.
    fn arrived(self: Pin<&mut Self>) -> IoFuture<'_, ()>;
}

struct Sending {
    /// None: the group has ended.
    waiting: Option<mpsc::Sender<(Bytes, OwnedSemaphorePermit)>>,
    /// Pictures since its end.
    since: u32,
    task: AbortOnDropHandle<()>,
}

/// One recipient of one stream. Used for both direct and sealed pictures.
pub struct Queue {
    runtime: Handle,
    lane: Arc<dyn Lane>,
    room: Arc<Semaphore>,
    /// Only the last one can be present. If it has ended too, this viewer
    /// waits for the next group.
    groups: VecDeque<Sending>,
}

/// `K` names a viewer. One who comes back over another Link is a new one.
pub(crate) struct Fan<K> {
    runtime: Handle,
    number: u64,
    stream: u64,
    pub group: Arc<AtomicU64>,
    start: Option<Duration>,
    position: u64,
    viewers: BTreeMap<K, Queue>,
}

impl<K: Ord + Clone> Fan<K> {
    pub fn new(runtime: Handle, number: u64, stream: u64) -> Self {
        Self {
            runtime,
            number,
            stream,
            group: Arc::default(),
            start: None,
            position: 0,
            viewers: BTreeMap::new(),
        }
    }

    /// Whether somebody is new and waits for a group.
    pub fn settle(&mut self, lanes: &BTreeMap<K, Arc<dyn Lane>>) -> bool {
        self.viewers.retain(|k, _| lanes.contains_key(k));
        let before = self.viewers.len();
        for (key, lane) in lanes {
            self.viewers
                .entry(key.clone())
                .or_insert_with(|| Queue::new(self.runtime.clone(), lane.clone()));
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
        let mut regular = false;
        if picture.starts_group {
            self.group.fetch_add(1, Ordering::Relaxed);
            // The encoder rounds elapsed time to the nearest frame
            // (moq_video::FrameRate::frames). At 30 fps a full group
            // can therefore be half a frame short of two seconds.
            let full = GROUP - Duration::from_nanos(1_000_000_000 / 60);
            regular = self
                .start
                .is_some_and(|start| picture.at.saturating_sub(start) >= full);
            self.start = Some(picture.at);
            self.position = 0;
        } else if self.start.is_none() {
            return;
        }
        let header = Header {
            number: self.number,
            stream: self.stream,
            group: self.group.load(Ordering::Relaxed),
        };
        for viewer in self.viewers.values_mut() {
            if let Some((prefix, packet)) =
                viewer
                    .lane
                    .prepare(header, self.position, regular, raw.clone())
            {
                viewer.push(prefix, packet);
            } else {
                viewer.groups.clear();
            }
        }
        self.position += 1;
    }
}

impl Queue {
    pub fn new(runtime: Handle, lane: Arc<dyn Lane>) -> Self {
        Self {
            runtime,
            lane,
            room: Arc::new(Semaphore::new(BYTES)),
            groups: VecDeque::new(),
        }
    }

    /// Supply a header only on the first packet of a group. Never waits.
    pub fn push(&mut self, header: Option<Bytes>, raw: Bytes) {
        self.groups.retain_mut(|sending| {
            if sending.waiting.is_none() {
                sending.since += 1;
            }
            sending.since < LATE && !sending.task.is_finished()
        });
        if let Some(header) = header {
            if let Some(present) = self.groups.back_mut()
                && present.waiting.take().is_some()
            {
                present.since = 1;
            }
            while self.groups.len() >= OPEN {
                self.groups.pop_front();
            }
            let (waiting, pictures) = mpsc::channel(WAITING);
            let job = send(self.lane.clone(), header, pictures);
            self.groups.push_back(Sending {
                waiting: Some(waiting),
                since: 0,
                task: AbortOnDropHandle::new(self.runtime.spawn(job)),
            });
        }
        let Some(waiting) = self.groups.back().and_then(|g| g.waiting.as_ref()) else {
            return;
        };
        let count = u32::try_from(raw.len()).unwrap_or(u32::MAX);
        if let Ok(permit) = self.room.clone().try_acquire_many_owned(count)
            && waiting.try_send((raw, permit)).is_ok()
        {
            return;
        }
        self.groups.pop_back();
    }
}

async fn send(
    lane: Arc<dyn Lane>,
    header: Bytes,
    mut pictures: mpsc::Receiver<(Bytes, OwnedSemaphorePermit)>,
) {
    let sent: io::Result<()> = async {
        let mut group = Box::into_pin(lane.open().await?);
        group.write_all(&header).await?;
        while let Some((raw, _permit)) = pictures.recv().await {
            group.write_all(&raw).await?;
        }
        group.shutdown().await?;
        group.as_mut().arrived().await
    }
    .await;
    if let Err(error) = sent {
        // The viewer went on to another group, or their Link has ended.
        tracing::debug!(%error, "a group was not sent");
    }
}
