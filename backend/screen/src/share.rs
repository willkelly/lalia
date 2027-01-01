//! My own stream, from the picker to the viewers.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lalia_proto::live::Quality;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use crate::send::{Fan, Lane};
use crate::{Captured, Demand, PickedSound, Screen};

/// What the person or the desktop decided: first the picker, and at most once
/// the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// The size of the stream. It comes again whenever the size changes.
    Picked {
        width: u32,
        height: u32,
    },
    /// It is a window, with the process that has it if the desktop says so.
    /// At most once, after `Picked`.
    Window {
        process: Option<u32>,
    },
    /// The person closed the picker.
    Cancelled,
    /// The window was closed, or the person stopped it at the desktop.
    Ended,
    Failed(String),
}

type Viewers<K> = (Option<Quality>, BTreeMap<K, Arc<dyn Lane>>);

/// I share a screen or a window. Dropping it closes the picker or the capture, and cuts
/// off what is still on its way.
pub struct Share<K> {
    group: Arc<AtomicU64>,
    viewers: watch::Sender<Viewers<K>>,
    limited: watch::Receiver<bool>,
    sound: Option<PickedSound>,
    _task: AbortOnDropHandle<()>,
}

impl<K> Drop for Share<K> {
    fn drop(&mut self) {
        // Don't wait for the task, the encoder or a picker completion.
        if let Some(sound) = &self.sound {
            sound.end();
        }
    }
}

impl<K: Ord + Clone + Send + Sync + 'static> Share<K> {
    /// Opens the picker. `number` is that of my join. `said` must return at
    /// once, and may be called once more while this is dropped.
    pub fn start(
        screen: &Arc<dyn Screen>,
        runtime: &Handle,
        number: u64,
        stream: u64,
        said: impl Fn(Said) + Send + 'static,
    ) -> Self {
        let (viewers, change) = watch::channel((None, BTreeMap::new()));
        let (demand, wanted) = watch::channel(Demand::default());
        // The encoder waits for this queue, and the capture then drops.
        let (out, captured) = mpsc::channel(4);
        let sound = screen.share_with_sound(wanted, out);
        let fan = Fan::new(runtime.clone(), number, stream);
        let group = fan.group.clone();
        let (tell, limited) = watch::channel(false);
        let job = run(fan, change, demand, captured, tell, said);
        Self {
            group,
            viewers,
            limited,
            sound,
            _task: AbortOnDropHandle::new(runtime.spawn(job)),
        }
    }

    pub fn picked_sound(&self) -> Option<PickedSound> {
        self.sound.clone()
    }

    /// Includes groups started before any forwarder was connected.
    pub fn group(&self) -> u64 {
        self.group.load(Ordering::Relaxed)
    }

    /// True when the relay lowers the frame rate of the active encoder.
    pub fn relay_limited(&self) -> watch::Receiver<bool> {
        self.limited.clone()
    }

    /// Who gets pictures now. Someone new starts a group for all.
    pub fn settle(&self, quality: Option<Quality>, lanes: BTreeMap<K, Arc<dyn Lane>>) {
        self.viewers.send_if_modified(|(old, viewers)| {
            let same = *old == quality && viewers.keys().eq(lanes.keys());
            if !same {
                (*old, *viewers) = (quality, lanes);
            }
            !same
        });
    }
}

async fn run<K: Ord + Clone>(
    mut fan: Fan<K>,
    mut change: watch::Receiver<Viewers<K>>,
    demand: watch::Sender<Demand>,
    mut captured: mpsc::Receiver<Captured>,
    limited: watch::Sender<bool>,
    said: impl Fn(Said),
) {
    loop {
        tokio::select! {
            changed = change.changed() => {
                if changed.is_err() {
                    return;
                }
                let (quality, lanes) = change.borrow_and_update().clone();
                let new = fan.settle(&lanes);
                demand.send_modify(|demand| {
                    demand.quality = quality.filter(|_| !lanes.is_empty());
                    demand.groups += u64::from(new);
                });
            }
            event = captured.recv() => match event {
                Some(Captured::Picture(picture)) => fan.send(&picture),
                Some(Captured::RelayLimited(now)) => { limited.send_replace(now); }
                Some(Captured::Opened { width, height }) => said(Said::Picked { width, height }),
                Some(Captured::Window { process }) => said(Said::Window { process }),
                Some(Captured::Cancelled) => {
                    said(Said::Cancelled);
                    return;
                }
                Some(Captured::Ended) => {
                    said(Said::Ended);
                    return;
                }
                Some(Captured::Failed(reason)) => {
                    said(Said::Failed(reason));
                    return;
                }
                None => {
                    said(Said::Failed("the encoder's thread is gone".into()));
                    return;
                }
            }
        }
    }
}
