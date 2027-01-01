//! Audience sync. One writer owns the store, authority and all handoffs.
pub mod alerts;
pub mod app;
pub mod app_reader;
pub mod app_writer;
mod commands;
pub use commands::PostingConsent;
mod commit;
mod discord;
mod facts;
pub mod files;
pub mod folders;
mod network;
#[cfg(any(test, feature = "test-support"))]
mod observe;
mod one_way;
pub(crate) mod online;
mod own;
#[cfg(any(test, feature = "test-support"))]
pub use observe::{Observation, Pulse, SignOfLife};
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
pub mod readers;
mod recovery;
mod relays;
pub mod search;
mod shared;
mod stream;
mod work;
mod writer_names;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use iroh::Endpoint;
use lalia_contract::{
    ChatStatus, CommandRefusal, FeatureDef, WindowCursor, WindowPage, WindowPart, WindowReadError,
};
pub use lalia_core::sync::Confirmation;
use lalia_core::sync::{Action, Config, Damaged, Limits, Waiting};
use lalia_core::window::VoiceChoices;
use lalia_core::{
    Clock, CommitError, CommitPlanResult, CoreConfig, CoreStore, RebuildWorker, TxPlan,
    WindowVerifyCtx,
};
use lalia_proto::ids::{AudienceId, DeviceId, EventId, NetworkId};
use lalia_proto::sender_keys::{CryptoError, SenderKeyState, X25519Secret};
use lalia_proto::sync::discovery::Lists;
pub use lalia_proto::sync::discovery::Recovery;
use lalia_proto::trust::{self, Change, Readers, Trust};
use lalia_proto::wire::SignedEnvelope;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::device_links::{Driver, Links};
use crate::tasks::{self, NodeTasks};
use crate::voice::{self, Voice};
use crate::{Entropy, LinkClock, RouterShutdown, SigningKey, builtin_features, link_io};
pub use lalia_core::WriterName;
pub use recovery::{ReaderReport, RecoveredDm, RecoveryRun};
pub(crate) use shared::AfterStop;
pub use shared::Ended;
use shared::{Shared, is_failure};
pub use work::{Class, WorkItem};

/// Up to which count the member has now seen each writer.
pub type RisenMarks = Result<Vec<(DeviceId, i64)>, CommandRefusal<Infallible>>;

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
    pub screen: Arc<dyn lalia_screen::Screen>,
    pub entropy: Entropy,
}

type Input = Box<dyn FnOnce(&mut State) + Send>;

/// A change of authority invalidates this observation even if access
/// returns. Like voice, use the writer's existing publication of Trust.
#[derive(Clone)]
pub struct AccessWatch {
    node: std::sync::Weak<Node>,
    trust: watch::Receiver<Arc<Trust>>,
    ended: watch::Receiver<()>,
    files: watch::Receiver<u64>,
}

impl AccessWatch {
    /// Check synchronously with the writer. A stop need not have woken
    /// the waiter yet, and the stopped node can outlive its writer.
    /// Takes the state lock; never call from a writer input.
    pub fn current(&self) -> bool {
        self.check(|| true)
    }

    fn check(&self, condition: impl FnOnce() -> bool) -> bool {
        let Some(node) = self.node.upgrade() else {
            return false;
        };
        node.state.lock().is_ok_and(|state| {
            !state.stopped && matches!(self.trust.has_changed(), Ok(false)) && condition()
        })
    }

    /// Waiting must not renew the observation.
    pub async fn invalidated(&self) {
        let mut trust = self.trust.clone();
        let mut ended = self.ended.clone();
        // stop_inputs wakes file readers even when shutdown hasn't begun.
        // Other file activity just prompts another look at the writer.
        let mut files = self.files.clone();
        while self.current() {
            tokio::select! {
                _ = trust.changed() => return,
                _ = ended.changed() => return,
                news = files.changed() => if news.is_err() { return },
            }
        }
    }
}

pub struct Node {
    pub(crate) state: Shared,
    local: DeviceId,
    watch_state: watch::Receiver<u64>,
    watch_writer_names: watch::Receiver<u64>,
    pub(crate) tasks: Arc<NodeTasks>,
    pub(crate) driver: Driver,
    /// None until another one stands, after it closed by itself. The lock is
    /// taken only to read or replace it.
    online: std::sync::Mutex<Option<online::Online>>,
    shutdown: tokio::sync::Mutex<RouterShutdown>,
    clock: Arc<dyn Clock>,
    inputs: mpsc::Sender<Input>,
    files: Arc<files::Files>,
    voice: Voice,
    piece: tokio::sync::Mutex<()>,
    folders: Arc<folders::Folders>,
}

pub(crate) struct State {
    pub(crate) store: CoreStore,
    observer: observe::Observer,
    devices: Links,
    /// Only the latest direct Hello of an active House can set this.
    keeping: BTreeSet<DeviceId>,
    meetings: readers::Meetings,
    lists: Lists,
    pairs: pairs::Pairs,
    network_wake: watch::Sender<()>,
    local: DeviceId,
    network: NetworkId,
    signing: SigningKey,
    encryption: Option<X25519Secret>,
    cached_keys: Option<Arc<SenderKeyState>>,
    recovery_run: std::sync::Weak<recovery::Run>,
    // A loss, even between two observations, ends every subscription
    // to this scope. None watches membership for a directory.
    extension_reads: BTreeMap<Option<AudienceId>, watch::Sender<()>>,
    app_grants: app_writer::Permissions,
    stream_id: [u8; 16],
    pub(crate) worker: RebuildWorker,
    pub(crate) work: work::Work,
    retry: work::Timer,
    clock: Arc<dyn Clock>,
    entropy: Entropy,
    progress: watch::Sender<()>,
    link_wake: Arc<Notify>,
    files: Arc<files::Files>,
    /// A copy for those who must not wait for this state.
    trust: watch::Sender<Arc<Trust>>,
    stopped: bool,
    /// Readers can notice a stop between pages without taking the writer.
    readers: tokio_util::sync::CancellationToken,
    catch_up: alerts::CatchUp,
    discord: Option<discord::Choice>,
    /// This device's key signed an entry that this store did not write.
    elsewhere: bool,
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
        writer: Option<(lalia_core::Writer, profile::Opening)>,
        relays: Option<Arc<profile::Relays>>,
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
            let house = setup.store.house;
            let (mut store, opening) = match writer {
                Some((writer, opening)) => (
                    CoreStore::open_locked(setup.store, config, writer)?,
                    opening,
                ),
                None => (
                    CoreStore::open(setup.store, config)?,
                    profile::Opening::Peer,
                ),
            };
            let stream_id = store.load_or_create_stream_id(|| setup.entropy.bytes())?;
            let driver = Driver {
                clock: setup.deadlines,
                wake: Arc::default(),
                registered: Arc::default(),
            };
            let trust = store.sync()?.shared_trust();
            let mut keeping = BTreeSet::new();
            let mut meetings = readers::Meetings::default();
            for peer in trust.roster().known_devices() {
                if let Some((met, list)) = store.last_hello(peer)? {
                    if network::is_house(trust.roster(), peer)
                        && list.as_ref().is_some_and(|list| list.keeps_files())
                    {
                        keeping.insert(peer);
                    }
                    meetings.met(peer, met, list);
                }
            }
            let mut files = files::Files::new(path.as_deref(), local, trust);
            files.house = house.then(Default::default);
            let files = Arc::new(files);
            let catch_up = alerts::CatchUp::new(store.arrival()?);
            let mut state = State {
                observer: Default::default(),
                keeping,
                meetings,
                devices: Links::new(
                    local,
                    store.sync()?.trust().roster(),
                    relays.clone(),
                    &setup.entropy,
                )?,
                lists: Lists::default(),
                pairs: pairs::Pairs::default(),
                network_wake: watch::Sender::default(),
                local,
                network: setup.network,
                signing: setup.signing,
                encryption: setup.encryption,
                cached_keys: None,
                recovery_run: Default::default(),
                extension_reads: BTreeMap::new(),
                app_grants: Default::default(),
                stream_id,
                worker: RebuildWorker::from_store(&store)?,
                trust: watch::Sender::new(store.sync()?.shared_trust()),
                work: work::Work::default(),
                retry: work::Timer::new(driver.clock.clone()),
                store,
                clock: setup.clock.clone(),
                entropy: setup.entropy,
                progress: watch::Sender::default(),
                link_wake: driver.wake.clone(),
                files: files.clone(),
                stopped: false,
                readers: tokio_util::sync::CancellationToken::new(),
                catch_up,
                discord: None,
                elsewhere: false,
            };
            if house {
                state
                    .devices
                    .keeper
                    .declare(lalia_proto::link::Capabilities::house());
            } else if opening == profile::Opening::AppWithLists {
                state
                    .devices
                    .keeper
                    .declare(lalia_proto::link::Capabilities::lists());
            } else if opening == profile::Opening::AppWithListsAndDates {
                state
                    .devices
                    .keeper
                    .declare(lalia_proto::link::Capabilities::lists_and_dates());
            }
            state.authority_changed(true);
            state.cached_keys = state.keys()?;
            state.mend_records()?;
            state.restore_rooms()?;
            ensure!(!state.store.is_unreadable(), lalia_core::Unreadable);
            let voice = voice::Setup {
                local,
                relays: relays.clone(),
                clock: setup.clock.clone(),
                deadlines: driver.clock.clone(),
                trust: state.trust.subscribe(),
                choices: state.store.load_voice_choices()?,
                screen: setup.screen,
                first: u32::from_be_bytes(crate::os_bytes()?),
            };
            let app = matches!(
                opening,
                profile::Opening::App
                    | profile::Opening::AppWithLists
                    | profile::Opening::AppWithListsAndDates
            );
            let (inputs, mut rx) = mpsc::channel::<Input>(64);
            let network = (setup.endpoint, setup.transport);
            let node = Arc::new_cyclic(|weak| Self {
                voice: Voice::start(&tasks, voice, app.then(|| weak.clone())),
                local,
                watch_state: state.store.watch_state(),
                watch_writer_names: state.store.watch_writer_names(),
                state: Shared::new(state, tasks.clone()),
                tasks,
                driver,
                online: Some(online::Online::new(network, weak, files.clone())).into(),
                shutdown: tokio::sync::Mutex::new(RouterShutdown::Running),
                clock: setup.clock,
                inputs,
                files,
                piece: tokio::sync::Mutex::new(()),
                folders: Arc::new(folders::Folders::new(path.as_deref())),
            });
            // Once enqueued, cancellation of a caller only drops its answer.
            // Run SQLite off the node executor; join each input before the next.
            let weak = Arc::downgrade(&node);
            node.state.lock()?.pairs.owner = weak.clone();
            node.start_timer();
            node.start_writer_names();
            Driver::start(&node);
            node.start_files()?;
            node.start_folder_lists();
            node.start_folder_views();
            node.start_folder_timer();
            let (clock, tasks) = (node.driver.clock.clone(), node.tasks.clone());
            node.tasks
                .spawn(online::keep(weak.clone(), clock, tasks, relays));
            let voice = &node.voice;
            let choices = voice::keep_choices(weak.clone(), voice.view(), voice.kept());
            node.tasks.spawn(choices);
            // `tasks::answer` relies on this: an input that runs has answered
            // before this task is dropped. The tasks end only after the stop
            // input, or once a panic has poisoned the lock.
            node.tasks.spawn(async move {
                while let Some(input) = rx.recv().await {
                    let Some(node) = weak.upgrade() else { return };
                    let tasks = node.tasks.clone();
                    if let Err(error) = tasks
                        .blocking(move || {
                            if let Ok(mut state) = node.state.lock()
                                && !state.stopped
                            {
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
        let place = self.inputs.reserve().await;
        let place = place.map_err(|_| self.refused("writer closed"))?;
        self.input_at(place, run).await
    }

    /// The writer can end between taking the place and this.
    async fn input_at<T: Send + 'static>(
        &self,
        place: mpsc::Permit<'_, Input>,
        run: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (answer, rx) = oneshot::channel();
        place.send(Box::new(move |state| {
            drop(answer.send(run(state)));
        }));
        // The writer ends after the stop input, or once the lock is poisoned.
        // What ran before that has its answer, and what comes later never runs.
        let answer = tasks::answer(rx, self.inputs.closed()).await;
        answer.ok_or_else(|| self.refused("writer stopped"))?
    }

    /// A panic drops the answer first and lets go of the state after that.
    /// Only the lock tells for certain which of the two ends this was. It can
    /// wait here for a commit, so not for a thread that must never wait.
    fn refused(&self, why: &'static str) -> anyhow::Error {
        match self.state.lock() {
            Ok(_) => AfterStop(why).into(),
            Err(ended) => ended.into(),
        }
    }

    /// Every other call answers with an error then. Only closing still works.
    pub fn ended(&self) -> Option<Ended> {
        self.state.ended()
    }

    pub fn watch_ended(&self) -> watch::Receiver<()> {
        self.state.watch_ended()
    }

    pub async fn barrier(&self) -> Result<()> {
        self.input(|_| Ok(())).await
    }

    /// Finish the inputs that came before and take no more. After this
    /// nothing is left to save, so the process may end at any moment.
    pub async fn stop(&self) -> Result<()> {
        match &*self.shutdown.lock().await {
            RouterShutdown::Running => self.stop_inputs().await,
            RouterShutdown::Interrupted | RouterShutdown::Stopped | RouterShutdown::Failed(_) => {
                Ok(())
            }
        }
    }

    /// Called again it goes on where a caller gave up.
    async fn stop_inputs(&self) -> Result<()> {
        self.voice.close();
        let running = self.state.lock().is_ok_and(|s| !s.stopped);
        let stopped = if running {
            // Nothing is awaited before this, so what is asked after the call
            // comes too late.
            self.input(|s| {
                s.stopped = true;
                s.readers.cancel();
                // The caller may drop the future after enqueueing.
                s.files.view_changed();
                s.devices.stop();
                s.pairs.stop();
                Ok(())
            })
            .await
        } else {
            Ok(())
        };
        // Whoever waits for a file or a film asks again and hears the end, also
        // of a node that could not take this in, or whose first caller gave up.
        self.files.view_changed();
        // It can end while this waits. Then nothing is left to stop.
        if self.ended().is_none() {
            stopped?;
        }
        // The clicks on voice from before still count. The queue takes no more
        // choices, so the last ones are saved here.
        self.voice.ended().await;
        let last = self.voice.choices();
        // After a panic nothing is saved any more.
        let Ok(mut state) = self.state.lock() else {
            return Ok(());
        };
        let store = &mut state.store;
        let saved = store.load_voice_choices().and_then(|saved| {
            if saved == last {
                return Ok(());
            }
            store.save_voice_choices(&last)
        });
        if let Err(error) = saved {
            self.voice.last_save_failed();
            tracing::warn!(%error, "the last choices for voice were not saved");
        }
        Ok(())
    }

    pub async fn shutdown(&self) -> Result<()> {
        let mut shutdown = self.shutdown.lock().await;
        match &*shutdown {
            RouterShutdown::Running => {
                self.stop_inputs().await?;
                self.tasks.drain().await;
                if let Ok(mut state) = self.state.lock() {
                    state.devices.drained();
                }
                *shutdown = RouterShutdown::Interrupted;
                let ended = match self.online() {
                    Some(online) => online.router.shutdown().await,
                    None => Ok(()),
                };
                self.files.close_store().await;
                if let Err(error) = ended {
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
        let released = self.state.release_writer();
        // A failed history can still need the profile to inspect the fault.
        self.tasks.check_panics();
        released
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub(crate) fn online(&self) -> Option<online::Online> {
        self.online.lock().unwrap().clone()
    }

    pub(crate) async fn save_voice_choices(&self, choices: VoiceChoices) -> Result<()> {
        self.input(move |s| s.store.save_voice_choices(&choices))
            .await
    }

    pub fn voice(&self) -> &Voice {
        &self.voice
    }

    pub fn device_id(&self) -> DeviceId {
        self.local
    }

    pub fn trust(&self) -> Result<Trust> {
        Ok(self.state.lock()?.store.sync()?.trust().clone())
    }

    pub fn watch_access(self: &Arc<Self>) -> Result<AccessWatch> {
        let state = self.state.lock()?;
        self.access_watch(&state)
    }

    fn access_watch(self: &Arc<Self>, state: &State) -> Result<AccessWatch> {
        ensure!(!state.stopped, "writer stopped");
        Ok(AccessWatch {
            trust: state.trust.subscribe(),
            ended: self.watch_ended(),
            files: self.watch_files(),
            node: Arc::downgrade(self),
        })
    }

    pub fn readers(&self, a: AudienceId) -> Result<Readers> {
        self.state.lock()?.restage(|s| s.store.sync()?.readers(a))
    }

    pub fn unconfirmed(&self, a: AudienceId) -> Result<u64> {
        self.state.lock()?.store.sync()?.unconfirmed(a)
    }

    pub fn waiting(
        &self,
        a: AudienceId,
        after: Option<(DeviceId, DeviceId)>,
    ) -> Result<Vec<Waiting>> {
        self.state.lock()?.store.sync()?.waiting(a, after)
    }

    pub fn recovery(&self) -> Result<Recovery> {
        self.state.lock()?.recovery()
    }

    pub fn watch_state(&self) -> watch::Receiver<u64> {
        let mut state = self.watch_state.clone();
        state.mark_unchanged();
        state
    }

    /// Whether the author erased this record for good. False says nothing
    /// about a record that is missing for another reason.
    pub fn erased(&self, a: AudienceId, target: lalia_proto::chat::MessageRef) -> Result<bool> {
        let s = self.state.lock()?;
        s.store.sync()?.erased(a, target.device, target.event_id)
    }

    /// The read marks that rise when the member saw a window that ends at
    /// `end`, in a frame with this `arrival`.
    pub fn read_marks(
        &self,
        a: AudienceId,
        end: &WindowCursor,
        arrival: i64,
    ) -> Result<RisenMarks, Ended> {
        let s = self.state.lock()?;
        Ok(s.worker.read_marks(&s.store, a, end, arrival))
    }

    pub fn seen_edits(&self, rows: Vec<(AudienceId, Vec<u8>, i64)>) -> Result<(), Ended> {
        self.state.lock()?.store.seen_edits(rows);
        Ok(())
    }

    pub fn timeline_token(&self, a: AudienceId) -> Result<app::TimelineToken> {
        self.state.lock()?.timeline_token(a)
    }

    pub fn window<F: FeatureDef>(
        &self,
        chat: AudienceId,
        before: Option<&WindowCursor>,
        limit: usize,
    ) -> Result<WindowPage, WindowReadError> {
        let part = before.map_or(WindowPart::Newest, WindowPart::Before);
        Ok(self.window_with_names::<F>(chat, None, part, limit)?.page)
    }

    /// Page and names come from one lock acquisition.
    pub fn window_with_names<F: FeatureDef>(
        &self,
        chat: AudienceId,
        item: Option<&[u8]>,
        part: WindowPart<'_>,
        limit: usize,
    ) -> Result<app::Window, WindowReadError> {
        let mut s = self
            .state
            .lock()
            .map_err(|ended| WindowReadError::Store(ended.to_string()))?;
        let (page, _) = s.window_page::<F>(chat, item, part, limit)?;
        let directory = s.directory();
        s.named_window::<F>(chat, page, directory)
    }
}

impl State {
    /// The flag is false if the page leaves out a damaged item.
    fn window_page<F: FeatureDef>(
        &mut self,
        chat: AudienceId,
        item: Option<&[u8]>,
        part: WindowPart<'_>,
        limit: usize,
    ) -> Result<(WindowPage, bool), WindowReadError> {
        let failed = std::mem::replace(&mut self.work.read_failed, true);
        let read = self.verified_page::<F>(chat, item, part, limit);
        if matches!(read, Err(WindowReadError::Store(_))) {
            self.retry.fault();
        }
        let (page, whole) = read?;
        self.work.read_failed = failed || !whole;
        Ok((page, whole))
    }

    fn verified_page<F: FeatureDef>(
        &mut self,
        chat: AudienceId,
        item: Option<&[u8]>,
        part: WindowPart<'_>,
        limit: usize,
    ) -> Result<(WindowPage, bool), WindowReadError> {
        let storage = |e: anyhow::Error| WindowReadError::Store(e.to_string());
        let read = |s: &State, show_damaged| {
            let ctx = WindowVerifyCtx {
                network_id: s.network,
                show_damaged,
            };
            s.store
                .window_with_worker::<F>(chat, &s.worker, item, part, limit, Some(ctx))
        };
        let mut result = read(self, false);
        let mut whole = true;
        if let Err(WindowReadError::StoreIntegrity(rows)) = &result
            && self.view_damaged(chat, rows).map_err(storage)?
        {
            whole = false;
            result = read(self, true);
        }
        Ok((result?, whole))
    }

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

#[cfg(test)]
#[path = "sync/input_tests.rs"]
mod input_tests;
