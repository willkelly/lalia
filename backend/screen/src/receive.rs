//! From the groups of one stream to the decoder. The newest group wins. The
//! reader never waits for the decoder: what lies unread on a Link would hold
//! back its messages too.
use std::collections::BTreeMap;
use std::sync::Arc;

use lalia_proto::live::Pictures;
use tokio::io::AsyncRead;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio_util::task::AbortOnDropHandle;

use crate::patience::Patience;
use crate::wire;
use crate::{Decoded, Feed, Picture, Screen};

/// Pictures between the network and the decoder, half a second at the normal
/// setting. If more come, the decoder goes on with the next group.
const WAITING: usize = 30;
/// Groups whose first picture is under way.
const OPEN: usize = 4;

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;

/// I watch a stream. Dropping it ends that; the last picture stays in the
/// feed as long as somebody holds it.
pub struct Watch {
    groups: mpsc::UnboundedSender<(u64, Reader)>,
    feed: Arc<Feed>,
    _task: AbortOnDropHandle<()>,
}

impl Watch {
    /// `said` gets each change of the state and must return at once. It also
    /// may be called once more while this is dropped.
    pub fn start(
        screen: &Arc<dyn Screen>,
        runtime: &Handle,
        said: impl Fn(Pictures) + Send + 'static,
    ) -> Self {
        let (groups, arriving) = mpsc::unbounded_channel();
        let feed = Arc::<Feed>::default();
        let (decoder, pictures) = mpsc::channel(WAITING);
        let (out, decoded) = mpsc::channel(WAITING);
        screen.show(pictures, feed.clone(), out);
        let job = receive(arriving, decoder, decoded, said);
        Self {
            groups,
            feed,
            _task: AbortOnDropHandle::new(runtime.spawn(job)),
        }
    }

    /// The stream of a group, from behind its header. It is dropped if a
    /// newer one is there.
    pub fn arrive(&self, group: u64, recv: Reader) {
        self.groups.send((group, recv)).ok();
    }

    /// What a texture shows.
    pub fn feed(&self) -> Arc<Feed> {
        self.feed.clone()
    }
}

/// Returns, which stops the stream, when the group ends or breaks, or when
/// the decoder is too slow or gone.
async fn play(first: Picture, mut recv: Reader, decoder: mpsc::Sender<Picture>) {
    let mut next = Ok(first);
    while let Ok(picture) = next {
        if decoder.try_send(picture).is_err() {
            return;
        }
        next = wire::read(&mut recv, false).await;
    }
}

async fn receive(
    mut arriving: mpsc::UnboundedReceiver<(u64, Reader)>,
    decoder: mpsc::Sender<Picture>,
    mut decoded: mpsc::Receiver<Decoded>,
    said: impl Fn(Pictures),
) {
    let mut starting = JoinSet::new();
    let mut waiting = BTreeMap::<u64, AbortHandle>::new();
    let mut newest = None;
    let mut playing = None;
    let mut state = Pictures::Waiting;
    let mut patience = Patience::start();
    loop {
        let now = tokio::select! {
            arrived = arriving.recv() => {
                let Some((group, mut recv)) = arrived else { return };
                if Some(group) > newest {
                    let task = starting.spawn(async move {
                        let first = wire::read(&mut recv, true).await;
                        (group, first.map(|picture| (picture, recv)))
                    });
                    if let Some(twice) = waiting.insert(group, task) {
                        twice.abort();
                    }
                    if waiting.len() > OPEN && let Some((_, oldest)) = waiting.pop_first() {
                        oldest.abort();
                    }
                }
                continue;
            }
            Some(started) = starting.join_next() => {
                // An error: it was aborted.
                let Ok((group, first)) = started else { continue };
                waiting.remove(&group);
                if let Ok((picture, recv)) = first && Some(group) > newest {
                    newest = Some(group);
                    let later = waiting.split_off(&group);
                    for (_, older) in std::mem::replace(&mut waiting, later) {
                        older.abort();
                    }
                    playing = Some(Box::pin(play(picture, recv, decoder.clone())));
                }
                continue;
            }
            () = async {
                match &mut playing {
                    Some(group) => group.await,
                    None => std::future::pending().await,
                }
            } => {
                playing = None;
                continue;
            }
            answer = decoded.recv() => {
                patience.restart();
                match answer {
                    Some(Decoded::Shown) => Pictures::Playing,
                    Some(Decoded::Refused) => Pictures::Undecodable,
                    None => {
                        said(Pictures::Undecodable);
                        return;
                    }
                }
            }
            () = &mut patience, if state != Pictures::Stalled => Pictures::Stalled,
        };
        if now != state {
            state = now;
            said(now);
        }
    }
}
