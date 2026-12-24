//! Audience sync. One writer owns the store, authority and all handoffs.
pub mod app;
mod commands;
mod commit;
mod facts;
pub mod files;
mod network;
#[cfg(any(test, feature = "test-support"))]
mod observe;
mod one_way;
#[cfg(any(test, feature = "test-support"))]
pub use observe::Observation;
#[cfg(not(any(test, feature = "test-support")))]
mod observe {
    #[derive(Default)]
    pub(super) struct Observer;

    impl Observer {
        #[inline(always)]
        pub(super) fn record<'a>(&self, _: impl FnOnce() -> super::facts::Observation<'a>) {}
    }
}
mod pairs;
pub mod profile;
mod recovery;
mod relays;
mod stream;
mod work;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use iroh::{Endpoint, protocol::Router};
use lalia_contract::{
    ChatStatus, CommandRefusal, FeatureDef, WindowCursor, WindowPage, WindowReadError,
};
pub use lalia_core::sync::Confirmation;
use lalia_core::sync::{Action, Config, Damaged, Limits, Waiting};
use lalia_core::{
    Clock, CommitError, CommitPlanResult, CoreConfig, CoreStore, RebuildWorker, TxPlan,
    WindowVerifyCtx,
};
use lalia_proto::ids::{AudienceId, DeviceId, EventId, NetworkId};
use lalia_proto::personal::ItemRef;
use lalia_proto::sender_keys::{CryptoError, SenderKeyState, X25519Secret};
use lalia_proto::sync::discovery::Lists;
pub use lalia_proto::sync::discovery::Recovery;
use lalia_proto::trust::{self, Change, Readers, Trust};
use lalia_proto::wire::SignedEnvelope;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::device_links::{Driver, Links};
use crate::tasks::{NodeLock, NodeTasks};
use crate::{LinkClock, RouterShutdown, SigningKey, builtin_features, link_io, os_bytes};
pub use recovery::{ReaderReport, RecoveredDm, RecoveryRun};
pub use work::{Class, WorkItem};

pub struct Setup {
    pub store: CoreConfig,
    pub limits: Limits,
    pub network: NetworkId,
    pub service: DeviceId,
    pub signing: SigningKey,
    pub encryption: Option<X25519Secret>,
    pub endpoint: Endpoint,
    pub transport: Arc<dyn link_io::Transport>,
    pub deadlines: Arc<dyn LinkClock>,
    pub clock: Arc<dyn Clock>,
}

type Input = Box<dyn FnOnce(&mut State) + Send>;

pub struct Node {
    pub(crate) state: NodeLock<State>,
    pub(crate) tasks: Arc<NodeTasks>,
    pub(crate) driver: Driver,
    endpoint: Endpoint,
    router: Router,
    shutdown: tokio::sync::Mutex<RouterShutdown>,
    clock: Arc<dyn Clock>,
    inputs: mpsc::Sender<Input>,
    files: Arc<files::Files>,
}

pub(crate) struct State {
    pub(crate) store: CoreStore,
    observer: observe::Observer,
    devices: Links,
    lists: Lists,
    pairs: pairs::Pairs,
    network_wake: watch::Sender<()>,
    local: DeviceId,
    network: NetworkId,
    signing: SigningKey,
    encryption: Option<X25519Secret>,
    cached_keys: Option<Arc<SenderKeyState>>,
    recovery_run: std::sync::Weak<recovery::Run>,
    stream_id: [u8; 16],
    pub(crate) worker: RebuildWorker,
    pub(crate) work: work::Work,
    clock: Arc<dyn Clock>,
    progress: watch::Sender<()>,
    link_wake: Arc<Notify>,
    files: Arc<files::Files>,
    stopped: bool,
}

impl Node {
    pub async fn open(setup: Setup) -> Result<Arc<Self>> {
        let node = Self::launch(setup).await?;
        node.start_worker();
        Ok(node)
    }

    pub(crate) async fn launch(setup: Setup) -> Result<Arc<Self>> {
        Self::launch_with_writer(setup, None, None).await
    }

    async fn launch_with_writer(
        mut setup: Setup,
        writer: Option<lalia_core::Writer>,
        relays: Option<profile::Relays>,
    ) -> Result<Arc<Self>> {
        NodeTasks::launch(move |tasks| async move {
            let local = DeviceId::from_bytes(setup.signing.verifying_key().to_bytes());
            ensure!(
                setup.endpoint.id().as_bytes() == local.as_bytes(),
                "wrong endpoint identity"
            );
            for ops in builtin_features() {
                if !setup
                    .store
                    .features
                    .iter()
                    .any(|f| f.label.to_tag() == ops.label.to_tag())
                {
                    setup.store.features.push(ops);
                }
            }
            let config = Config {
                local,
                network: setup.network,
                service: setup.service,
                limits: setup.limits,
            };
            let path = setup.store.path.clone();
            let mut store = match writer {
                Some(writer) => CoreStore::open_locked(setup.store, config, writer)?,
                None => CoreStore::open(setup.store, config)?,
            };
            let stream_id = store.load_or_create_stream_id(os_bytes)?;
            let driver = Driver {
                transport: setup.transport,
                clock: setup.deadlines,
                wake: Arc::default(),
                registered: Arc::default(),
            };
            let relays = relays.map(Arc::new);
            let trust = store.sync()?.shared_trust();
            let files = Arc::new(files::Files::new(path.as_deref(), local, trust));
            let mut state = State {
                observer: Default::default(),
                devices: Links::new(local, store.sync()?.trust().roster(), relays.clone())?,
                lists: Lists::default(),
                pairs: pairs::Pairs::default(),
                network_wake: watch::Sender::default(),
                local,
                network: setup.network,
                signing: setup.signing,
                encryption: setup.encryption,
                cached_keys: None,
                recovery_run: Default::default(),
                stream_id,
                worker: RebuildWorker::from_store(&store)?,
                work: work::Work::default(),
                store,
                clock: setup.clock.clone(),
                progress: watch::Sender::default(),
                link_wake: driver.wake.clone(),
                files: files.clone(),
                stopped: false,
            };
            state.authority_changed(true);
            state.cached_keys = state.keys()?;
            state.restore_rooms()?;
            let (inputs, mut rx) = mpsc::channel::<Input>(64);
            let handler = Arc::new(link_io::Handler::default());
            let give = Arc::new(files::Give(files.clone()));
            let router = {
                let _network = crate::tasks::network().enter();
                Router::builder(setup.endpoint.clone())
                    .accept(link_io::ALPN, handler.clone())
                    .accept(iroh_blobs::ALPN, give)
                    .spawn()
            };
            let node = Arc::new(Self {
                state: NodeLock::new(state),
                tasks,
                driver,
                endpoint: setup.endpoint,
                router,
                shutdown: tokio::sync::Mutex::new(RouterShutdown::Running),
                clock: setup.clock,
                inputs,
                files,
            });
            // Once enqueued, cancellation of a caller only drops its answer.
            // Run SQLite off the node executor; join each input before the next.
            let weak = Arc::downgrade(&node);
            node.state.lock().unwrap().pairs.owner = weak.clone();
            handler.0.set(weak.clone()).expect("fresh link handler");
            Driver::start(&node);
            node.start_files();
            if let Some(relays) = relays {
                node.tasks.spawn(relays::track(
                    weak.clone(),
                    node.driver.clock.clone(),
                    node.endpoint.clone(),
                    relays,
                ));
            }
            node.tasks.spawn(async move {
                while let Some(input) = rx.recv().await {
                    let Some(node) = weak.upgrade() else { return };
                    let tasks = node.tasks.clone();
                    if let Err(error) = tasks
                        .blocking(move || {
                            let mut state = node.state.lock().unwrap();
                            if !state.stopped {
                                input(&mut state);
                            }
                        })
                        .await
                    {
                        tracing::error!(?error, "sync writer stopped");
                        return;
                    }
                }
            });
            Ok(node)
        })
        .await
    }

    async fn input<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (answer, rx) = oneshot::channel();
        self.inputs
            .send(Box::new(move |state| {
                drop(answer.send(run(state)));
            }))
            .await
            .map_err(|_| anyhow::anyhow!("writer closed"))?;
        rx.await.context("writer stopped")?
    }

    pub async fn barrier(&self) -> Result<()> {
        self.input(|_| Ok(())).await
    }

    /// Finish the inputs that came before and take no more. After this
    /// nothing is left to save, so the process may end at any moment.
    pub async fn stop(&self) -> Result<()> {
        let _one = self.shutdown.lock().await;
        self.stop_inputs().await
    }

    async fn stop_inputs(&self) -> Result<()> {
        if self.state.lock().unwrap().stopped {
            return Ok(());
        }
        self.input(|s| {
            s.stopped = true;
            s.devices.stop();
            s.pairs.stop();
            Ok(())
        })
        .await
    }

    pub async fn shutdown(&self) -> Result<()> {
        let mut shutdown = self.shutdown.lock().await;
        match &*shutdown {
            RouterShutdown::Running => {
                self.stop_inputs().await?;
                self.tasks.shutdown().await;
                self.state.lock().unwrap().devices.drained();
                *shutdown = RouterShutdown::Interrupted;
                if let Err(error) = self.router.shutdown().await {
                    let error = Arc::new(error);
                    *shutdown = RouterShutdown::Failed(error.clone());
                    return Err(error.into());
                }
                *shutdown = RouterShutdown::Stopped;
            }
            RouterShutdown::Interrupted => bail!("router shutdown was interrupted"),
            RouterShutdown::Failed(error) => return Err(error.clone().into()),
            RouterShutdown::Stopped => {}
        }
        self.state.lock().unwrap().store.release_writer()
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn device_id(&self) -> DeviceId {
        self.state.lock().unwrap().local
    }

    pub fn trust(&self) -> Result<Trust> {
        Ok(self.state.lock().unwrap().store.sync()?.trust().clone())
    }

    pub fn readers(&self, a: AudienceId) -> Result<Readers> {
        self.state
            .lock()
            .unwrap()
            .restage(|s| s.store.sync()?.readers(a))
    }

    pub fn unconfirmed(&self, a: AudienceId) -> Result<u64> {
        self.state.lock().unwrap().store.sync()?.unconfirmed(a)
    }

    pub fn waiting(
        &self,
        a: AudienceId,
        after: Option<(DeviceId, DeviceId)>,
    ) -> Result<Vec<Waiting>> {
        self.state.lock().unwrap().store.sync()?.waiting(a, after)
    }

    pub fn recovery(&self) -> Result<Recovery> {
        self.state.lock().unwrap().recovery()
    }

    pub fn watch_state(&self) -> watch::Receiver<u64> {
        self.state.lock().unwrap().store.watch_state()
    }

    /// The read marks that rise when the member saw a window that ends at
    /// `item`, in a frame with this `arrival`.
    pub fn read_marks(
        &self,
        a: AudienceId,
        item: &ItemRef,
        arrival: i64,
    ) -> Result<Vec<(DeviceId, i64)>, CommandRefusal<Infallible>> {
        let s = self.state.lock().unwrap();
        s.worker.read_marks(&s.store, a, item, arrival)
    }

    pub fn timeline_token(&self, a: AudienceId) -> Result<app::TimelineToken> {
        self.state.lock().unwrap().timeline_token(a)
    }

    pub fn window<F: FeatureDef>(
        &self,
        chat: AudienceId,
        before: Option<&WindowCursor>,
        limit: usize,
    ) -> Result<WindowPage, WindowReadError> {
        Ok(self.window_with_names::<F>(chat, None, before, limit)?.page)
    }

    /// Page and names come from one lock acquisition.
    pub fn window_with_names<F: FeatureDef>(
        &self,
        chat: AudienceId,
        item: Option<&[u8]>,
        before: Option<&WindowCursor>,
        limit: usize,
    ) -> Result<app::Window, WindowReadError> {
        let mut s = self.state.lock().unwrap();
        // Until this read has succeeded.
        let failed = std::mem::replace(&mut s.work.window_failed, true);
        let storage = |e: anyhow::Error| WindowReadError::Store(e.to_string());
        let keys = s.keys().map_err(storage)?;
        let read = |s: &State, show_damaged| {
            let ctx = WindowVerifyCtx {
                network_id: s.network,
                keys: keys.as_deref(),
                show_damaged,
            };
            s.store
                .window_with_worker::<F>(chat, &s.worker, item, before, limit, Some(ctx))
        };
        let mut result = read(&s, false);
        let mut whole = true;
        if let Err(WindowReadError::StoreIntegrity(rows)) = &result
            && s.view_damaged(chat, rows).map_err(storage)?
        {
            result = read(&s, true);
            whole = false;
        }
        let page = result?;
        s.work.window_failed = failed || !whole;
        Ok(app::Window {
            page,
            directory: s.directory(),
        })
    }
}

impl State {
    // A failed post-commit read must never leave the old selection usable.
    // The next key operation then loads directly from the committed book.
    fn reload_keys(&mut self) {
        self.cached_keys = None;
        match self.keys() {
            Ok(keys) => self.cached_keys = keys,
            Err(error) => tracing::error!(?error, "reload committed key book"),
        }
    }

    fn keys(&self) -> Result<Option<Arc<SenderKeyState>>> {
        if let Some(keys) = &self.cached_keys {
            return Ok(Some(keys.clone()));
        }
        let Some(secret) = &self.encryption else {
            return Ok(None);
        };
        let read = self.store.sync()?;
        let roster = read.trust().roster();
        if roster.is_blind_peer(self.local) {
            return Ok(None);
        }
        let mut keys = SenderKeyState::new_device(self.signing.clone(), secret.clone());
        let book = self.store.load_key_book()?;
        keys.restore_persisted_key_book(book);
        Ok(Some(Arc::new(keys)))
    }
}
