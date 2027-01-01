//! Voice has no groups. The speaker counts real packets since the last
//! answer arrived; neither microphone silence nor pictures move this clock.
use std::collections::BTreeMap;

use super::{
    Carries, Change, DeviceId, Epoch, Media, Opener, Route, Sealer, Source, Speaking, Status,
    Tells, VoiceKey,
};
use crate::link::{Backoff, Handle, Path};
use crate::live::{Access, Here, Live, Mic, Progress, Voice};

const DIRECT: usize = 8;
const PREPARE: u64 = 10;
// 300 ms round trip, a report every five packets and eight packets of
// speech detection history can put 28 sends ahead of the first answer.
const FALLBACK: u64 = 30;
const SWITCH: u64 = 50;

struct Listener {
    join: u64,
    ready: Option<Epoch>,
    flows: bool,
    /// Highest accepted receipt, or the floor after a failure.
    high: u64,
    /// Local send count at arrival, independent of round trip.
    arrived: Option<u64>,
    /// First send count with both a receipt and a flowing pair.
    since: Option<u64>,
    server_only: bool,
}

impl Listener {
    fn new(join: u64, sent: u64) -> Self {
        Self {
            join,
            ready: None,
            flows: false,
            high: sent,
            arrived: None,
            since: None,
            server_only: false,
        }
    }

    fn restore(&mut self, sent: u64) {
        self.high = sent;
        self.arrived = None;
        self.since = None;
        self.server_only = false;
    }

    fn confirm(&mut self, sent: u64) {
        if self.flows && self.arrived.is_some() {
            self.since.get_or_insert(sent);
        }
    }
}

struct Sending {
    route: Route,
    due: u64,
    listeners: BTreeMap<DeviceId, Listener>,
    /// The latest offer, including a proposal until it becomes active.
    offer: Option<(Epoch, VoiceKey, Option<u64>)>,
    active: Option<(Epoch, Sealer)>,
    deadline: Option<u64>,
    sent: u64,
    last: Option<u64>,
    /// Count from pairing until the first answer.
    paired: Option<u64>,
    wait: Backoff,
    tried_other: bool,
}

impl Sending {
    fn new(route: Route) -> Self {
        Self {
            route,
            due: 0,
            listeners: BTreeMap::new(),
            offer: None,
            active: None,
            deadline: None,
            sent: 0,
            last: None,
            paired: None,
            wait: Backoff::default(),
            tried_other: false,
        }
    }

    fn failed(&mut self, now: u64, jitter: u8) {
        self.route.number += 1;
        self.route.server = 1 - self.route.server;
        self.due = if self.tried_other {
            self.wait.failed([1000, 60_000], now, jitter)
        } else {
            now
        };
        self.tried_other = true;
        self.offer = None;
        self.active = None;
        self.deadline = None;
        self.paired = None;
        self.sent = 0;
        self.last = None;
        for l in self.listeners.values_mut() {
            *l = Listener::new(l.join, 0);
        }
    }

    fn rekey(&mut self, local: DeviceId, spare: &mut Option<VoiceKey>, addition: bool) {
        let number = self.offer.as_ref().map_or(1, |(e, _, _)| e.number + 1);
        let epoch = Epoch {
            route: self.route,
            number,
        };
        let previous = if addition {
            self.deadline.get_or_insert(self.sent + PREPARE);
            self.active.as_ref().map(|(e, _)| e.number)
        } else {
            self.active = None;
            self.deadline = None;
            None
        };
        self.offer = Some((
            epoch,
            spare.take().expect("voice spare before each step"),
            previous,
        ));
        self.promote(local);
    }

    fn promote(&mut self, local: DeviceId) {
        let Some((epoch, key, _)) = &self.offer else {
            return;
        };
        if self
            .active
            .as_ref()
            .is_some_and(|(current, _)| current == epoch)
        {
            return;
        }
        if self.deadline.is_some_and(|due| self.sent < due)
            && self
                .listeners
                .values()
                .any(|l| l.since.is_some() && l.ready != Some(*epoch))
        {
            return;
        }
        for l in self.listeners.values_mut() {
            if l.ready != Some(*epoch) {
                l.restore(self.sent);
            }
        }
        self.active = Some((*epoch, Sealer::voice(local, *epoch, key, self.sent)));
        self.deadline = None;
    }

    fn report(&mut self, report: &Carries) -> bool {
        let Some(pairs) = report.gives.get(&self.route) else {
            return false;
        };
        let mut continuous = false;
        let mut any = false;
        for (d, l) in &mut self.listeners {
            let status = pairs.get(d);
            if matches!(status, Some(Status::TooFast | Status::Full)) {
                return true;
            }
            let flows = status == Some(&Status::Flows);
            if l.flows && !flows {
                l.restore(self.sent);
            }
            continuous |= l.flows && flows;
            l.flows = flows;
            any |= flows;
            l.confirm(self.sent);
        }
        if !continuous {
            self.paired = any.then_some(self.sent);
        }
        false
    }

    fn progress(&mut self, device: DeviceId, p: Progress) {
        let Some(l) = self.listeners.get_mut(&device) else {
            return;
        };
        if l.join != p.listener
            || p.counter <= l.high
            || p.counter > self.sent
            || !self
                .active
                .as_ref()
                .is_some_and(|(epoch, _)| *epoch == p.epoch)
        {
            return;
        }
        l.high = p.counter;
        l.arrived = Some(self.sent);
        l.confirm(self.sent);
        if l.flows {
            self.paired = Some(self.sent);
            self.tried_other = false;
            self.wait = Backoff::default();
        }
    }

    fn packet(&mut self, local: DeviceId, now: u64, raw: &[u8]) -> Option<Vec<u8>> {
        self.promote(local);
        let pause = self.last.is_some_and(|t| now.saturating_sub(t) >= 300);
        let (_, seal) = self.active.as_mut()?;
        let packet = seal.seal(0, 0, raw)?;
        for l in self.listeners.values_mut() {
            if l.arrived.is_some_and(|n| self.sent - n >= FALLBACK) {
                l.restore(self.sent);
            } else if l.since.is_some_and(|n| pause || self.sent - n >= 500) {
                l.server_only = true;
            }
        }
        self.sent += 1;
        self.last = Some(now);
        Some(packet)
    }
}

/// A speaker and all the voices heard on this device. The voice driver
/// owns these counters and keys; no network task can retain a sealer.
pub struct Voices {
    local: DeviceId,
    preferred: u8,
    spare: Option<VoiceKey>,
    join: Option<u64>,
    many: bool,
    outgoing: Option<Sending>,
    incoming: BTreeMap<DeviceId, Listening>,
}

impl Voices {
    pub fn new(local: DeviceId, preferred: u8, spare: VoiceKey) -> Self {
        Self {
            local,
            preferred,
            spare: Some(spare),
            join: None,
            many: false,
            outgoing: None,
            incoming: BTreeMap::new(),
        }
    }

    pub fn needs_key(&self) -> bool {
        self.spare.is_none()
    }

    pub fn refill(&mut self, key: VoiceKey) {
        assert!(self.spare.is_none());
        self.spare = Some(key);
    }

    /// Run after each Live step, including steps that won't be published.
    pub fn settle(&mut self, live: &Live, access: &impl Access) {
        let join = live.mine().map(|m| m.number);
        if self.join != join {
            self.join = join;
            self.outgoing = None;
            self.incoming.clear();
            self.many = false;
        }
        let Some(mine) = live.mine() else { return };
        let people = live.together(access);
        let outside = |d| {
            let (link, path) = live.best(d)?;
            (path != Path::Direct || !live.links[&link].house).then_some(path)
        };
        self.many |= people.keys().filter(|&&d| outside(d).is_some()).count() > DIRECT;
        let mut give = BTreeMap::new();
        let mut take = BTreeMap::new();
        let room = super::server::PEOPLE - usize::from(live.watching.is_some());
        for (d, here) in people {
            if here.voices != Some(true) {
                continue;
            }
            if give.len() < super::server::PEOPLE
                && let Some(path) = outside(d)
                && (self.many
                    || path != Path::Direct
                    || self
                        .outgoing
                        .as_ref()
                        .is_some_and(|s| s.listeners.contains_key(&d)))
            {
                give.insert(d, (here.number, here.ready.as_deref().copied()));
            }
            if take.len() < room
                && let Some(s) = here.speaking.as_deref()
                && s.listener == mine.number
                && s.epoch.route.join == here.number
                && s.epoch.route.server < 2
                && s.epoch.route.stream == 0
                && s.key.is_some()
            {
                let mut heard = self
                    .incoming
                    .remove(&d)
                    .unwrap_or_else(|| Listening::new(d, s));
                heard.install(d, s);
                take.insert(d, heard);
            }
        }
        self.incoming = take;
        if give.is_empty() {
            self.outgoing = None;
            return;
        }
        // Once begun, the way survives silence, including push-to-talk.
        if self.outgoing.is_none() && !matches!(mine.mic, Mic::On(_)) {
            return;
        }
        let send = self.outgoing.get_or_insert_with(|| {
            Sending::new(Route {
                server: self.preferred,
                join: mine.number,
                stream: 0,
                number: live.steps,
            })
        });
        let before = send.listeners.len();
        send.listeners.retain(|d, _| give.contains_key(d));
        let mut lost = send.listeners.len() != before;
        let added = send.listeners.len() != give.len();
        for (d, (join, ready)) in give {
            let l = send
                .listeners
                .entry(d)
                .or_insert_with(|| Listener::new(join, send.sent));
            if l.join != join {
                // The server pairs device ids. There need not be another
                // report when only the join has changed.
                lost = true;
                l.join = join;
                l.restore(send.sent);
            }
            if l.ready.is_some() && ready.is_none() {
                l.restore(send.sent);
            }
            l.ready = ready;
        }
        if !send.listeners.values().any(|l| l.flows) {
            send.paired = None;
        }
        if send.offer.is_some() && (lost || added) {
            send.rekey(self.local, &mut self.spare, !lost);
        } else {
            send.promote(self.local);
        }
    }

    pub fn tell(&self, d: DeviceId, here: &mut Here) {
        here.voices = Some(true);
        here.ready = self.incoming.get(&d).map(|r| Box::new(r.epoch));
        if let Some(send) = &self.outgoing
            && let Some(l) = send.listeners.get(&d)
            && let Some((epoch, key, previous)) = &send.offer
        {
            here.speaking = Some(Box::new(Speaking {
                listener: l.join,
                epoch: *epoch,
                previous: *previous,
                key: Some(key.clone()),
            }));
        }
    }

    pub fn dial(&self) -> Option<(Route, u64)> {
        let s = self.outgoing.as_ref()?;
        Some((s.route, s.due))
    }

    pub fn change(&mut self, change: &Change) {
        if let Change::Disconnected(serial) = *change {
            for r in self.incoming.values_mut() {
                if r.connection == Some(serial) {
                    r.pair(None);
                }
            }
        }
        let Some(s) = &mut self.outgoing else { return };
        if let Change::Connected { route, .. } = *change
            && s.route == route
            && s.active.is_none()
        {
            s.rekey(self.local, &mut self.spare, false);
        }
        if let Change::Failed {
            route,
            now_ms,
            jitter,
        } = *change
            && s.route == route
        {
            s.failed(now_ms, jitter);
        }
    }

    pub fn declare(&self, server: u8, tells: &mut Tells) {
        if let Some(s) = &self.outgoing
            && s.route.server == server
            && s.active.is_some()
        {
            tells
                .gives
                .insert(s.route, s.listeners.keys().copied().collect());
        }
        for (&giver, r) in &self.incoming {
            if r.epoch.route.server == server {
                tells.takes.insert(Source {
                    giver,
                    route: r.epoch.route,
                });
            }
        }
    }

    pub fn report(&mut self, server: u8, connection: u64, report: &Carries) -> Option<Route> {
        for (&giver, r) in &mut self.incoming {
            let route = r.epoch.route;
            if route.server == server {
                let paired = report.takes.get(&Source { giver, route }) == Some(&Status::Flows);
                r.pair(paired.then_some(connection));
            }
        }
        let s = self.outgoing.as_mut()?;
        (s.route.server == server && s.report(report)).then_some(s.route)
    }

    pub fn progress(&mut self, from: Handle, progress: Progress) {
        if let Some(s) = &mut self.outgoing {
            s.progress(from.peer, progress);
        }
    }

    pub fn on_link(&self, device: DeviceId) -> bool {
        !self
            .outgoing
            .as_ref()
            .and_then(|s| s.listeners.get(&device))
            .is_some_and(|l| l.server_only)
    }

    /// Paired incoming voices, paired listeners and listeners who have
    /// reported receiving voice, all on the named server.
    pub fn counts(&self, server: u8) -> (usize, usize, usize) {
        let incoming = self
            .incoming
            .values()
            .filter(|r| r.epoch.route.server == server && r.connection.is_some())
            .count();
        let Some(s) = self.outgoing.as_ref().filter(|s| s.route.server == server) else {
            return (incoming, 0, 0);
        };
        (
            incoming,
            s.listeners.values().filter(|l| l.flows).count(),
            s.listeners.values().filter(|l| l.since.is_some()).count(),
        )
    }

    pub fn sending(&self) -> Option<Route> {
        self.outgoing
            .as_ref()
            .filter(|s| s.active.is_some())
            .map(|s| s.route)
    }

    pub fn packet(&mut self, now: u64, raw: &[u8]) -> Option<Vec<u8>> {
        self.outgoing.as_mut()?.packet(self.local, now, raw)
    }

    pub fn stalled(&self) -> Option<Route> {
        let s = self.outgoing.as_ref()?;
        (s.sent - s.paired? >= SWITCH).then_some(s.route)
    }

    /// Authentication and progress precede playout deduplication. The
    /// encrypted counter runs continuously even when the Opus clock skips.
    pub fn open<'a>(
        &mut self,
        connection: u64,
        media: Media,
        body: &'a mut [u8],
    ) -> Option<(Voice<'a>, Option<Progress>)> {
        let r = self.incoming.get_mut(&media.source.giver)?;
        if r.connection != Some(connection)
            || r.epoch.route != media.source.route
            || media.group != 0
        {
            return None;
        }
        let counter = u64::from_be_bytes(*body.split_first_chunk()?.0);
        if r.high.saturating_sub(counter) >= 64 {
            return None;
        }
        let opener = if r.epoch.number == media.epoch {
            &mut r.current
        } else {
            let (n, old) = r.previous.as_mut()?;
            if *n != media.epoch {
                return None;
            }
            old
        };
        let voice = Voice::decode(opener.open(media, 0, body)?)?;
        if voice.number != r.epoch.route.join
            || voice.sequence == u32::MAX
            || !matches!(voice.opus.len(), 40 | 60 | 80)
        {
            return None;
        }
        let mut report = None;
        if counter > r.high {
            r.high = counter;
            if r.reported
                .is_none_or(|(epoch, last)| media.epoch != epoch || counter - last >= 5)
            {
                r.reported = Some((media.epoch, counter));
                report = Some(Progress {
                    listener: self.join?,
                    epoch: Epoch {
                        route: r.epoch.route,
                        number: media.epoch,
                    },
                    counter,
                });
            }
        }
        Some((voice, report))
    }
}

struct Listening {
    epoch: Epoch,
    current: Opener,
    previous: Option<(u64, Opener)>,
    connection: Option<u64>,
    high: u64,
    reported: Option<(u64, u64)>,
}

impl Listening {
    fn new(giver: DeviceId, s: &Speaking) -> Self {
        Self {
            epoch: s.epoch,
            current: Opener::voice(giver, s.epoch, s.key.as_ref().expect("installed key")),
            previous: None,
            connection: None,
            high: 0,
            reported: None,
        }
    }

    fn install(&mut self, giver: DeviceId, s: &Speaking) {
        if self.epoch.route != s.epoch.route {
            *self = Self::new(giver, s);
        } else if s.epoch.number > self.epoch.number {
            let next = Opener::voice(giver, s.epoch, s.key.as_ref().expect("installed key"));
            let old = std::mem::replace(&mut self.current, next);
            self.previous = if s.previous == Some(self.epoch.number) {
                Some((self.epoch.number, old))
            } else {
                self.previous.take().filter(|(n, _)| Some(*n) == s.previous)
            };
            self.epoch = s.epoch;
        }
    }

    fn pair(&mut self, connection: Option<u64>) {
        if self.connection != connection {
            self.connection = connection;
            self.reported = None;
        }
    }
}
