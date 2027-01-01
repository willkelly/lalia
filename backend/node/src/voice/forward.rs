//! The voice driver owns the route decisions. The network tasks only
//! report facts about a particular connection and carry sealed packets.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bytes::Bytes;
use iroh::{EndpointAddr, Watcher, endpoint::Connection};
use lalia_forward::Channel;
use lalia_proto::ids::DeviceId;
use lalia_proto::link::Backoff;
use lalia_proto::live::forward::{
    Carries, Change, Epoch, Keys, Media, Opener, Plan, Route, Sealer, Status, Tells, VoiceKey,
    Voices,
};
use lalia_proto::live::{Access, AppSound, Effect, Event as Step, Live};
use lalia_screen::{Group, Header, IoFuture, Lane, Reader};
use tokio::sync::mpsc;

use super::{Driver, LinkClock, Node};
use crate::os_bytes;
use crate::sync::profile::Relays;
mod session;
use session::{Receiving, Session};

#[derive(Clone)]
pub(super) struct Settings {
    pub node: Weak<Node>,
    pub servers: [EndpointAddr; 2],
    pub hosts: Option<[String; 2]>,
    pub preferred: u8,
}

impl Settings {
    fn operators(node: &Weak<Node>, relays: &Relays) -> Option<Self> {
        if !relays.forward {
            return None;
        }
        let mut pins = include_str!("forward/operators.txt").lines();
        let ids = [pins.next()?, pins.next()?];
        // These two public ids are local fixtures only. The pack checks
        // them too; a development build must not dial a test identity.
        if pins.next().is_some()
            || ids[0] == ids[1]
            || ids.iter().any(|id| {
                matches!(
                    *id,
                    "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c"
                        | "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394"
                )
            })
        {
            return None;
        }
        let [a, b] = ids.map(|id| id.parse().ok().map(EndpointAddr::new));
        let endpoint = node.upgrade()?.online()?.endpoint;
        let home = endpoint
            .net_report()
            .get()
            .and_then(|report| report.preferred_relay);
        let status = endpoint.home_relay_status().get();
        let connected = relays
            .operators
            .each_ref()
            .map(|url| status.iter().any(|s| s.url() == url && s.is_connected()));
        let [first, second] = relays
            .operators
            .each_ref()
            .map(|url| url.host_str().map(str::to_owned));
        Some(Self {
            node: node.clone(),
            servers: [a?, b?],
            hosts: Some([first?, second?]),
            preferred: u8::from(if connected[0] != connected[1] {
                connected[1]
            } else {
                home.as_ref() == Some(&relays.operators[1])
            }),
        })
    }
}

pub(super) struct Input(u64, Event);
enum Event {
    Up(Connection),
    Down,
    Report(Carries),
    Opened(Media, Reader),
    Sound(Media, Bytes),
    Voice(Media, Vec<u8>),
    Group(Epoch, u64, bool),
    Due,
}

#[derive(Default)]
struct Slot {
    session: Option<Session>,
    retry: Backoff,
    due: u64,
}

pub(super) struct Network {
    local: DeviceId,
    owner: Option<Weak<Node>>,
    ready: bool,
    settings: Option<Settings>,
    tx: mpsc::Sender<Input>,
    rx: mpsc::Receiver<Input>,
    slots: [Slot; 2],
    serial: u64,
    wake: Option<u64>,
    upload: Option<Arc<Upload>>,
    lane: u64,
    flowing: BTreeSet<DeviceId>,
    receive: Option<Receiving>,
    pub(super) voices: Option<Voices>,
}

fn fresh() -> anyhow::Result<Keys> {
    Ok(Keys::new(os_bytes()?, os_bytes()?))
}

struct Upload {
    channel: Channel,
    connection: u64,
    epoch: Epoch,
    sealer: Mutex<Option<Sealer>>,
    tx: mpsc::Sender<Input>,
}

impl Lane for Upload {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        self.channel.open()
    }
    fn prepare(
        &self,
        header: Header,
        position: u64,
        regular: bool,
        raw: Bytes,
    ) -> Option<(Option<Bytes>, Bytes)> {
        let mut guard = self.sealer.lock().unwrap();
        let seal = guard.as_mut()?;
        let prefix = (position == 0).then(|| {
            self.tx
                .try_send(Input(
                    self.connection,
                    Event::Group(self.epoch, header.group, regular),
                ))
                .ok();
            Bytes::copy_from_slice(&seal.header(header.group).encode())
        });
        Some((prefix, seal.seal(header.group, position, &raw)?.into()))
    }
}

impl Network {
    pub fn new(local: DeviceId, owner: Option<Weak<Node>>) -> Self {
        let (tx, rx) = mpsc::channel(64);
        Self {
            local,
            owner,
            ready: false,
            settings: None,
            tx,
            rx,
            slots: Default::default(),
            serial: 0,
            wake: None,
            upload: None,
            lane: 0,
            flowing: BTreeSet::new(),
            receive: None,
            voices: None,
        }
    }
    pub fn enabled(&self) -> bool {
        self.ready
    }
    pub fn join(&mut self, relays: Option<&Relays>, trial: Option<Settings>) {
        if self.settings.is_none() {
            self.settings = trial.or_else(|| Settings::operators(self.owner.as_ref()?, relays?));
        }
    }
    pub fn enable(&mut self, live: &mut Live, preferred: u8) {
        if !self.enabled() {
            if let Ok(spare) = fresh() {
                live.enable_forwarder(preferred, spare);
            }
            if let Ok(bytes) = os_bytes() {
                self.voices = Some(Voices::new(self.local, preferred, VoiceKey::new(bytes)));
            }
            self.ready = true;
        }
    }

    pub fn step(
        &mut self,
        live: &mut Live,
        access: &impl Access,
        slept: Duration,
        event: Step,
    ) -> Vec<Effect> {
        if self.settings.is_none() && !self.ready {
            return live.step(access, slept, event);
        }
        // Exclude the capture task while deciding whether a key survives.
        let mut guard = self.upload.as_ref().map(|u| u.sealer.lock().unwrap());
        if let Step::Forward(change) = &event
            && let Some(v) = &mut self.voices
        {
            v.change(change);
        }
        let mut effects = live.step(access, slept, event);
        if live.mine().is_none() {
            if self.ready {
                live.forwarder_failed();
            }
            self.voices = None;
            self.ready = false;
            self.settings = None;
            self.slots = Default::default();
            self.receive = None;
            self.flowing.clear();
            self.wake = None;
        }
        let mut plan = live.forward_plan();
        if plan.need_keys {
            if let Ok(keys) = fresh() {
                live.refill(keys);
            } else if let Some((give, _)) = &plan.upload {
                live.forwarder_failed();
                effects.extend(live.step(
                    access,
                    slept,
                    Step::ShareFailed {
                        stream: give.route.stream,
                    },
                ));
                plan = live.forward_plan();
                self.receive = None;
                self.flowing.clear();
            }
        }
        if let Some(v) = &mut self.voices {
            v.settle(live, access);
            if v.needs_key() {
                if let Ok(bytes) = os_bytes() {
                    v.refill(VoiceKey::new(bytes));
                } else {
                    self.voices = None;
                }
            }
        }
        if let Some(upload) = &self.upload
            && !plan.upload.as_ref().is_some_and(|(_, via)| {
                via.route == upload.epoch.route && via.epoch == upload.epoch.number
            })
        {
            if let Some(keys) = guard.as_mut() {
                **keys = None;
            }
            drop(guard);
            self.upload = None;
        }
        effects
    }

    pub async fn next(&mut self, clock: &dyn LinkClock) -> Input {
        let wake = async {
            if let Some(at) = self.wake {
                clock.until(at).await;
            } else {
                std::future::pending().await
            }
        };
        tokio::select! {
            Some(input)=self.rx.recv()=>input,
            ()=wake=>Input(0,Event::Due),
        }
    }

    pub fn connect(&self, live: &Live, group: u64, now: u64) -> [Option<Change>; 2] {
        let plan = live.forward_plan();
        let pictures = plan.dial.filter(|_| plan.upload.is_none());
        let voice = self
            .voices
            .as_ref()
            .filter(|v| v.sending().is_none())
            .and_then(Voices::dial);
        [pictures, voice].map(|dial| {
            let (route, due) = dial?;
            self.socket(route)?;
            (now >= due).then_some(Change::Connected { route, group })
        })
    }

    fn socket(&self, route: Route) -> Option<&Connection> {
        self.slots[usize::from(route.server)]
            .session
            .as_ref()?
            .socket
            .as_ref()
    }

    pub fn speak(&mut self, now: u64, raw: &[u8]) -> bool {
        let Some(v) = &mut self.voices else {
            return false;
        };
        let Some(route) = v.sending() else {
            return false;
        };
        let Some(packet) = v.packet(now, raw) else {
            return false;
        };
        self.socket(route)
            .is_some_and(|s| s.send_datagram(packet.into()).is_ok())
    }

    pub fn settle(
        &mut self,
        plan: &Plan,
        handover: bool,
        now: u64,
    ) -> Option<(u64, Arc<dyn Lane>)> {
        let settings = self.settings.as_ref()?;
        if handover {
            self.lane += 1;
        }
        self.wake = None;
        if !matches!((&plan.take,&self.receive),(Some((source,via)),Some(r)) if *source==r.source && via.epoch==r.epoch)
        {
            self.receive = plan.take.as_ref().and_then(|(source, via)| {
                Some(Receiving {
                    source: *source,
                    epoch: via.epoch,
                    opener: Arc::new(Mutex::new(Opener::new(source.giver, via)?)),
                })
            });
        }
        // Ask one server for an empty declaration on joining. The first
        // accepted reply enables both media. A failed attempt leaves all
        // ordinary call traffic alone and gives the other slot its turn.
        let preferred = usize::from(settings.preferred);
        let bootstrap = if !self.ready {
            [preferred, 1 - preferred]
                .into_iter()
                .min_by_key(|&i| self.slots[i].due)
        } else {
            None
        };
        for (server, slot) in [0u8, 1].into_iter().zip(&mut self.slots) {
            let index = usize::from(server);
            let here = |server: u8| usize::from(server) == index;
            let voice = self.voices.as_ref().and_then(Voices::dial);
            let mut tells = Tells::default();
            if let Some(v) = &self.voices {
                v.declare(server, &mut tells);
            }
            let take = self
                .receive
                .as_ref()
                .filter(|r| here(r.source.route.server));
            if let Some(r) = take {
                tells.takes.insert(r.source);
            }
            let dials = [plan.dial, voice]
                .into_iter()
                .flatten()
                .filter(|(r, _)| here(r.server))
                .map(|(_, due)| due);
            let Some(due) = dials
                .clone()
                .chain((!tells.takes.is_empty()).then_some(slot.due))
                .chain((bootstrap == Some(index)).then_some(slot.due))
                .min()
            else {
                if self.ready
                    && index == preferred
                    && let Some(s) = &slot.session
                {
                    s.receiving.send_replace(None);
                    s.tell(tells);
                } else {
                    slot.session = None;
                }
                continue;
            };
            let mut later = |at: u64| {
                self.wake = Some(self.wake.map_or(at, |t| t.min(at)));
            };
            for at in dials.filter(|&at| at > now) {
                later(at);
            }
            if slot.session.is_none() {
                if due > now {
                    later(due);
                    continue;
                }
                // A wake or an iroh failure can replace the whole endpoint.
                // A later join must dial with the replacement.
                let endpoint = settings.node.upgrade()?.online()?.endpoint;
                self.serial += 1;
                slot.session = Some(Session::new(
                    endpoint,
                    settings.servers[index].clone(),
                    settings.hosts.as_ref().map(|hosts| hosts[index].clone()),
                    self.serial,
                    self.tx.clone(),
                ));
            }
            let session = slot.session.as_ref().unwrap();
            session.receiving.send_if_modified(|old| {
                if let Some(before) = old
                    && !take.is_some_and(|r| before.source == r.source && before.epoch == r.epoch)
                {
                    *old = take.filter(|r| r.source == before.source).cloned();
                    return true;
                }
                false
            });
            if let Some((give, via)) = plan.upload.as_ref().filter(|(g, _)| here(g.route.server))
                && let Some(socket) = &session.socket
            {
                tells.gives.insert(give.route, give.viewers.clone());
                if self.upload.is_none() {
                    self.lane += 1;
                    self.flowing.retain(|d| give.viewers.contains(d));
                    self.upload = Some(Arc::new(Upload {
                        channel: Channel(socket.clone()),
                        connection: session.serial,
                        epoch: Epoch {
                            route: give.route,
                            number: via.epoch,
                        },
                        sealer: Mutex::new(Sealer::new(self.local, via)),
                        tx: self.tx.clone(),
                    }));
                }
            }
            session.tell(tells);
        }
        if plan.upload.is_none() {
            self.flowing.clear();
        }
        self.upload
            .as_ref()
            .map(|u| (self.lane, u.clone() as Arc<dyn Lane>))
    }

    pub fn status(&self) -> (Option<u8>, usize) {
        (
            self.upload.as_ref().map(|u| u.epoch.route.server),
            self.flowing.len(),
        )
    }

    pub fn sound(&self, raw: &[u8]) {
        if let Some(upload) = &self.upload
            && let Some(seal) = upload.sealer.lock().unwrap().as_mut()
            && let Some(packet) = seal.seal(0, 0, raw)
        {
            upload.channel.0.send_datagram(packet.into()).ok();
        }
    }
}

impl Driver {
    pub(super) fn forwarded(&mut self, Input(connection, event): Input) -> bool {
        if self.woke() || matches!(event, Event::Due) {
            return true;
        }
        let net = &mut self.forward;
        let Some(index) = net
            .slots
            .iter()
            .position(|s| s.session.as_ref().is_some_and(|s| s.serial == connection))
        else {
            return false;
        };
        let slot = &mut net.slots[index];
        let session = slot.session.as_ref().unwrap();
        let here = |server: u8| usize::from(server) == index;
        let now_ms = self.deadlines.now();
        let failed = |route| Change::Failed {
            route,
            now_ms,
            jitter: self.deadlines.jitter(),
        };
        match event {
            Event::Due => {}
            Event::Up(socket) => {
                slot.session.as_mut().unwrap().socket = Some(socket);
                if !net.ready {
                    let preferred = u8::try_from(index).unwrap();
                    net.settings.as_mut().unwrap().preferred = preferred;
                    net.enable(&mut self.live, preferred);
                    let paths: Vec<_> = self
                        .links
                        .iter_mut()
                        .map(|(&link, line)| line.forward_path(link))
                        .collect();
                    for path in paths {
                        self.step(Step::Forward(path));
                    }
                    self.step(Step::AccessChanged);
                }
            }
            Event::Down => {
                slot.session = None;
                slot.due = slot
                    .retry
                    .failed([1000, 60_000], now_ms, self.deadlines.jitter());
                let failure = self
                    .live
                    .forward_plan()
                    .dial
                    .filter(|(r, due)| here(r.server) && *due <= now_ms)
                    .map(|(route, _)| failed(route));
                let voice = net
                    .voices
                    .as_ref()
                    .and_then(Voices::dial)
                    .filter(|(r, due)| here(r.server) && *due <= now_ms)
                    .map(|(route, _)| failed(route));
                self.step(Step::Forward(Change::Disconnected(connection)));
                for change in [failure, voice].into_iter().flatten() {
                    self.step(Step::Forward(change));
                }
            }
            Event::Group(epoch, group, regular) => {
                let jitter = self.deadlines.jitter();
                self.step(Step::Forward(Change::Group {
                    epoch,
                    group,
                    regular,
                    now_ms,
                    jitter,
                }));
            }
            Event::Report(report) => {
                if report.number != session.declaration.borrow().0 {
                    return false;
                }
                let mut changes = Vec::new();
                if let Some(v) = &mut net.voices
                    && let Some(route) = v.report(u8::try_from(index).unwrap(), connection, &report)
                {
                    changes.push(failed(route));
                }
                if report.takes.values().any(|s| *s == Status::Flows) {
                    slot.retry = Backoff::default();
                    slot.due = 0;
                }
                if let Some(r) = &net.receive
                    && here(r.source.route.server)
                    && let Some(&status) = report.takes.get(&r.source)
                {
                    changes.push(Change::Pair {
                        source: r.source,
                        connection,
                        status,
                    });
                    let flows = status == Status::Flows;
                    session.receiving.send_if_modified(|old| {
                        if old.is_some() == flows {
                            return false;
                        }
                        *old = flows.then(|| r.clone());
                        true
                    });
                }
                if let Some(upload) = &net.upload
                    && upload.connection == connection
                    && let Some(pairs) = report.gives.get(&upload.epoch.route)
                {
                    if pairs
                        .values()
                        .any(|s| matches!(s, Status::TooFast | Status::Full))
                    {
                        changes.push(failed(upload.epoch.route));
                    } else {
                        let flows: BTreeSet<_> = pairs
                            .iter()
                            .filter_map(|(&d, &s)| (s == Status::Flows).then_some(d))
                            .collect();
                        if !flows.is_subset(&net.flowing) {
                            net.lane += 1;
                        }
                        net.flowing = flows;
                        changes.push(Change::Flows(upload.epoch, net.flowing.clone()));
                    }
                }
                for change in changes {
                    self.step(Step::Forward(change));
                }
            }
            Event::Opened(media, reader) => {
                if !session.accepts(media) {
                    return false;
                }
                let source = media.source;
                let header = Header {
                    number: source.route.join,
                    stream: source.route.stream,
                    group: media.group,
                };
                self.step(Step::Forward(Change::Opened {
                    source,
                    connection,
                    epoch: media.epoch,
                    group: media.group,
                }));
                self.screens.arrive(source.giver, header, reader);
                self.probe.opened_picture();
            }
            Event::Voice(media, mut body) => {
                let giver = media.source.giver;
                let Some((voice, progress)) = net
                    .voices
                    .as_mut()
                    .and_then(|v| v.open(connection, media, &mut body))
                else {
                    return false;
                };
                if let Some(p) = progress
                    && let Some((link, _)) = self.live.best(giver)
                    && let Some(socket) =
                        self.links.get(&link).and_then(|line| line.socket.upgrade())
                {
                    socket.send_datagram(p.encode());
                }
                self.probe.opened_voice();
                if let Some(worker) = &mut self.worker
                    && worker.play(giver, voice.sequence, voice.opus).is_err()
                {
                    self.step(Step::SoundFailed);
                    return true;
                }
                return false;
            }
            Event::Sound(media, raw) => {
                if !session.accepts(media) {
                    return false;
                }
                let Some(app) = AppSound::decode(&raw) else {
                    return false;
                };
                if app.number != media.source.route.join
                    || app.stream != media.source.route.stream
                    || self.live.heard_app(&*self.trust) != Some((media.source.giver, app.sound))
                {
                    return false;
                }
                self.probe.opened_sound();
                if let Some(worker) = &mut self.worker
                    && worker.play_app(app.sequence, app.opus).is_err()
                {
                    self.step(Step::SoundFailed);
                    return true;
                }
                return false;
            }
        }
        true
    }
}
