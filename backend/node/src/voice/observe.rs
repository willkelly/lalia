//! A receipt goes through the queue it observes. The driver takes the
//! next item only after settling and publishing the preceding turn.
use super::{Arc, View, forward::Settings, watch};
#[cfg(feature = "test-support")]
use tokio::sync::{mpsc, oneshot};

pub(super) enum Input<T> {
    Event(T),
    #[cfg(feature = "test-support")]
    Heard(oneshot::Sender<()>),
}

impl<T> Input<T> {
    pub(super) fn take(self) -> Option<T> {
        match self {
            Self::Event(input) => Some(input),
            #[cfg(feature = "test-support")]
            Self::Heard(answer) => {
                answer.send(()).ok();
                None
            }
        }
    }
}

#[cfg(feature = "test-support")]
fn heard<T>(queue: Option<&mpsc::UnboundedSender<Input<T>>>) -> oneshot::Receiver<()> {
    let (answer, heard) = oneshot::channel();
    if let Some(queue) = queue {
        queue.send(Input::Heard(answer)).ok();
    }
    heard
}

/// Only view numbers, never the values to expect on reopening.
#[derive(Clone, Default)]
pub(super) struct Probe {
    #[cfg(feature = "test-support")]
    views: std::sync::Arc<std::sync::Mutex<Views>>,
    #[cfg(feature = "test-support")]
    trial: Arc<std::sync::OnceLock<(Settings, watch::Sender<Trial>)>>,
}

#[cfg(feature = "test-support")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trial {
    pub server: Option<u8>,
    pub links: usize,
    pub flowing: usize,
    pub received: u64,
    pub sound: u64,
    pub voice: u64,
    pub voice_links: usize,
    pub voice_server: Option<u8>,
    pub voices: [(usize, usize, usize); 2],
}

#[cfg(feature = "test-support")]
impl super::Node {
    /// Override both operators with loopback addresses before joining.
    pub fn forward_on_loopback(
        self: &Arc<Self>,
        servers: [(iroh::EndpointId, std::net::SocketAddr); 2],
        preferred: u8,
    ) -> watch::Receiver<Trial> {
        assert!(preferred < 2 && servers.iter().all(|(_, addr)| addr.ip().is_loopback()));
        assert!(
            self.endpoint()
                .bound_sockets()
                .iter()
                .all(|a| a.ip().is_loopback())
        );
        let (trial, rx) = watch::channel(Trial::default());
        let settings = Settings {
            node: Arc::downgrade(self),
            servers: servers.map(|(id, addr)| iroh::EndpointAddr::new(id).with_ip_addr(addr)),
            hosts: None,
            preferred,
        };
        assert!(self.voice().probe.trial.set((settings, trial)).is_ok());
        rx
    }
}

#[cfg(feature = "test-support")]
#[derive(Default)]
struct Views {
    changed: u64,
    saved: u64,
    refused: bool,
}

impl Probe {
    pub(super) fn forwarder(&self) -> Option<Settings> {
        #[cfg(feature = "test-support")]
        if let Some((settings, _)) = self.trial.get() {
            return Some(settings.clone());
        }
        None
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn routes(&self, _: (Option<u8>, usize), _: usize) {}

    #[cfg(feature = "test-support")]
    pub(super) fn routes(&self, (server, flowing): (Option<u8>, usize), links: usize) {
        if let Some((_, trial)) = self.trial.get() {
            trial.send_if_modified(|t| {
                if (t.server, t.links, t.flowing) == (server, links, flowing) {
                    return false;
                }
                (t.server, t.links, t.flowing) = (server, links, flowing);
                true
            });
        }
    }

    pub(super) fn opened_picture(&self) {
        #[cfg(feature = "test-support")]
        if let Some((_, trial)) = self.trial.get() {
            trial.send_modify(|t| t.received += 1);
        }
    }

    pub(super) fn opened_sound(&self) {
        #[cfg(feature = "test-support")]
        if let Some((_, trial)) = self.trial.get() {
            trial.send_modify(|t| t.sound += 1);
        }
    }

    pub(super) fn opened_voice(&self) {
        #[cfg(feature = "test-support")]
        if let Some((_, trial)) = self.trial.get() {
            trial.send_modify(|t| t.voice += 1);
        }
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn voices(&self, _: &lalia_proto::live::forward::Voices) {}

    #[cfg(not(feature = "test-support"))]
    pub(super) fn speaking(&self, _: Option<u8>, _: usize) {}

    #[cfg(feature = "test-support")]
    pub(super) fn voices(&self, v: &lalia_proto::live::forward::Voices) {
        if let Some((_, trial)) = self.trial.get() {
            let counts = [v.counts(0), v.counts(1)];
            trial.send_if_modified(|t| {
                let changed = t.voices != counts;
                t.voices = counts;
                changed
            });
        }
    }

    #[cfg(feature = "test-support")]
    pub(super) fn speaking(&self, server: Option<u8>, links: usize) {
        if let Some((_, trial)) = self.trial.get() {
            trial.send_if_modified(|t| {
                let changed = (t.voice_server, t.voice_links) != (server, links);
                (t.voice_server, t.voice_links) = (server, links);
                changed
            });
        }
    }

    #[cfg(feature = "test-support")]
    pub(super) fn publishing(&self, view: &watch::Sender<Arc<View>>, next: &View) {
        if super::choices(&view.borrow()) != super::choices(next) {
            self.views.lock().unwrap().changed = next.number;
        }
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn publishing(&self, _: &watch::Sender<Arc<View>>, _: &View) {}

    #[cfg(feature = "test-support")]
    pub(super) fn saved(&self, number: u64) {
        self.views.lock().unwrap().saved = number;
    }

    #[cfg(not(feature = "test-support"))]
    pub(super) fn saved(&self, _: u64) {}
}

impl super::Voice {
    pub(crate) fn last_save_failed(&self) {
        #[cfg(feature = "test-support")]
        {
            self.probe.views.lock().unwrap().refused = true;
        }
    }
}

#[cfg(feature = "test-support")]
impl super::Voice {
    /// Answers even for a click that changed nothing. Closes without an
    /// answer if the driver stopped taking clicks.
    pub fn clicks_heard(&self) -> oneshot::Receiver<()> {
        heard(self.commands.lock().unwrap().as_ref())
    }

    pub fn notes_heard(&self) -> oneshot::Receiver<()> {
        heard(Some(&self.lines.events))
    }

    /// Last change of choice, and only if shutdown failed to save it,
    /// the view of the last successful save. Zero means the initial state.
    pub fn choice_views(&self) -> (u64, Option<u64>) {
        let views = self.probe.views.lock().unwrap();
        (views.changed, views.refused.then_some(views.saved))
    }
}
