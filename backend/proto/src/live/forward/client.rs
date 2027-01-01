//! The giver owns the choice of server. Its upload and the copy it takes
//! from somebody else can be on different servers.
use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceId, Give, Keys, MAX_TAKERS, Route, Source, Status, Via};
use crate::link::{Backoff, Handle, Path};
use crate::live::MAX_VIEWERS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, minicbor::Encode, minicbor::Decode)]
#[cbor(map)]
pub struct Epoch {
    #[n(0)]
    pub route: Route,
    #[n(1)]
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Sample from the same selected path.
    Path(Handle, Path, bool),
    /// Latest group already started on the encoder, including those sent
    /// on Links before this upload or during dial backoff.
    Connected {
        route: Route,
        group: u64,
    },
    /// Lost or refused. An old attempt cannot retire the new one.
    Failed {
        route: Route,
        now_ms: u64,
        jitter: u8,
    },
    /// Whole set of flowing pairs for the giver, from the latest report.
    Flows(Epoch, BTreeSet<DeviceId>),
    Group {
        epoch: Epoch,
        group: u64,
        /// The preceding group ran its full length.
        regular: bool,
        now_ms: u64,
        jitter: u8,
    },
    /// A report for the connection on which I take this stream. The
    /// driver numbers local connections in increasing order.
    Pair {
        source: Source,
        connection: u64,
        status: Status,
    },
    Disconnected(u64),
    /// Only after authenticating the first picture, before deduplication.
    Opened {
        source: Source,
        connection: u64,
        epoch: u64,
        group: u64,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// One wanted connection for the upload, with earliest dial time.
    pub dial: Option<(Route, u64)>,
    /// Replenish the spare before the next event.
    pub need_keys: bool,
    /// One upload, regardless of the number of viewers.
    pub upload: Option<(Give, Via)>,
    pub take: Option<(Source, Via)>,
}

#[derive(Debug)]
pub(in crate::live) struct Config {
    pub preferred: u8,
    pub spare: Option<Keys>,
}

pub(in crate::live) struct Viewer {
    pub capable: bool,
    pub direct: bool,
    pub house: bool,
    pub link: bool,
    pub over: Option<Epoch>,
}

#[derive(Debug, Default)]
pub(in crate::live) struct Sharing {
    pub links: BTreeSet<DeviceId>,
    stream: Option<u64>,
    outside: bool,
    // Epoch in which this viewer last joined. A confirmation before a
    // rekey counts; one before the viewer left and came back cannot.
    viewers: BTreeMap<DeviceId, u64>,
    flowing: BTreeSet<DeviceId>,
    unconfirmed: u8,
    sound: Option<u64>,
    dial: Option<(Route, u64)>,
    up: bool,
    tried_other: bool,
    wait: Backoff,
    epoch: u64,
    keys: Option<Keys>,
    group: u64,
}

impl Sharing {
    fn retire(&mut self) {
        self.keys = None;
        self.epoch += 1;
    }

    fn current(&self) -> Option<Epoch> {
        let (route, _) = self.dial?;
        self.up.then_some(Epoch {
            route,
            number: self.epoch,
        })
    }

    fn failed(&mut self, route: Route, now_ms: u64, jitter: u8) {
        self.up = false;
        self.flowing.clear();
        self.retire();
        let due = if self.tried_other {
            self.wait.failed([1000, 60_000], now_ms, jitter)
        } else {
            self.tried_other = true;
            now_ms
        };
        let next = Route {
            server: 1 - route.server,
            number: route.number + 1,
            ..route
        };
        self.dial = Some((next, due));
    }

    pub fn change(&mut self, change: &Change) {
        match *change {
            Change::Connected { route, group }
                if !self.up && self.dial.is_some_and(|d| d.0 == route) =>
            {
                self.up = true;
                self.group = group.saturating_sub(1);
                self.unconfirmed = 0;
            }
            Change::Failed {
                route,
                now_ms,
                jitter,
            } if self.dial.is_some_and(|d| d.0 == route) => {
                self.failed(route, now_ms, jitter);
            }
            Change::Flows(epoch, ref devices) if self.current() == Some(epoch) => {
                if self.flowing.is_disjoint(devices) {
                    self.unconfirmed = 0;
                }
                self.flowing = self
                    .viewers
                    .keys()
                    .filter(|d| devices.contains(d))
                    .copied()
                    .collect();
            }
            Change::Group {
                epoch,
                group,
                regular: true,
                now_ms,
                jitter,
            } if self.current() == Some(epoch) && group.saturating_sub(1) > self.group => {
                // A burst of forced starts can skip many numbers in the
                // time it takes one picture to reach a healthy viewer.
                self.group = group - 1;
                self.unconfirmed += 1;
                if self.unconfirmed >= 3 {
                    self.failed(epoch.route, now_ms, jitter);
                }
            }
            Change::Connected { .. }
            | Change::Failed { .. }
            | Change::Flows(..)
            | Change::Group { .. }
            | Change::Path(..)
            | Change::Pair { .. }
            | Change::Disconnected(_)
            | Change::Opened { .. } => {}
        }
    }

    fn via(&self) -> Option<Via> {
        let epoch = self.current()?;
        Some(Via {
            route: epoch.route,
            epoch: epoch.number,
            group: self.group,
            keys: Some(self.keys.clone()?),
        })
    }

    pub fn tell(&self, device: DeviceId) -> Option<Box<Via>> {
        self.viewers.get(&device)?;
        self.via().map(Box::new)
    }

    pub fn plan(&self) -> Plan {
        let upload = self.via().map(|via| {
            let give = Give {
                route: via.route,
                viewers: self.viewers.keys().copied().collect(),
            };
            (give, via)
        });
        Plan {
            dial: self.dial,
            need_keys: false,
            upload,
            take: None,
        }
    }

    /// All watchers here already passed the access and place checks.
    pub fn settle(
        &mut self,
        join: u64,
        stream: u64,
        sound: Option<u64>,
        watches: BTreeMap<DeviceId, Viewer>,
        step: u64,
        config: Option<&mut Config>,
    ) -> BTreeSet<DeviceId> {
        if self.stream != Some(stream) {
            *self = Self {
                stream: Some(stream),
                ..Self::default()
            };
        }
        self.outside |= watches.values().filter(|v| !v.house).count() >= 2
            || watches.values().any(|v| v.capable && !v.direct);
        // First reserve the eventual Link places. A capable incumbent can
        // give way to an old app, but only once it actually gets pictures.
        let mut order: Vec<_> = watches.keys().copied().collect();
        order.sort_by_key(|d| {
            let v = &watches[d];
            (v.capable, !v.house, !self.links.contains(d))
        });
        let stay: BTreeSet<_> = order
            .iter()
            .copied()
            .filter(|d| {
                let v = &watches[d];
                v.link
                    && (!v.capable || (!self.viewers.contains_key(d) && (!self.outside || v.house)))
            })
            .take(MAX_VIEWERS)
            .collect();
        let mut through: Vec<_> = order
            .iter()
            .copied()
            .filter(|d| watches[d].capable && !stay.contains(d))
            .collect();
        through.sort_by_key(|d| (!self.viewers.contains_key(d), watches[d].link));
        let viewers: BTreeSet<_> = through.into_iter().take(MAX_TAKERS).collect();
        if viewers.iter().ne(self.viewers.keys()) || self.sound != sound {
            self.retire();
            self.viewers.retain(|d, _| viewers.contains(d));
            self.flowing.retain(|d| viewers.contains(d));
            for device in viewers {
                self.viewers.entry(device).or_insert(self.epoch);
            }
            self.sound = sound;
        }
        if let Some(config) = config {
            self.connection(config, join, stream, step);
        }
        let epoch = self.current();
        let received = |d: &DeviceId| {
            let Some((&added, over)) = self.viewers.get(d).zip(watches[d].over) else {
                return false;
            };
            epoch
                .is_some_and(|e| e.route == over.route && (added..=e.number).contains(&over.number))
        };
        let healthy = self.flowing.iter().any(received);
        if self.flowing.is_empty() || healthy {
            self.unconfirmed = 0;
        }
        if healthy {
            // An authenticated picture made it through. A later loss
            // starts a new round, with the other server due immediately.
            self.tried_other = false;
            self.wait = Backoff::default();
        }
        // The server can report a lost pair before the viewer withdraws
        // its confirmation on the Link. Either report restores the copy.
        let confirmed = |d: &DeviceId| self.flowing.contains(d) && received(d);
        let held = |d: &DeviceId| self.links.contains(d);
        order.sort_by_key(|d| (!held(d), self.viewers.contains_key(d), watches[d].capable));
        let links = order
            .into_iter()
            .filter(|d| watches[d].link && !confirmed(d))
            .take(MAX_VIEWERS)
            .collect();
        self.links = links;
        let mut admitted = self.links.clone();
        if self.up || !self.tried_other {
            // On the first dial the viewer has a place and sees Waiting.
            // During failover only those with a Link have a place.
            admitted.extend(self.viewers.keys());
        }
        admitted
    }

    fn connection(&mut self, config: &mut Config, join: u64, stream: u64, step: u64) {
        if self.viewers.is_empty() {
            self.dial = None;
            self.up = false;
            self.wait = Backoff::default();
            self.tried_other = false;
        } else if self.dial.is_none() {
            self.dial = Some((
                Route {
                    join,
                    stream,
                    server: config.preferred,
                    number: step,
                },
                0,
            ));
        }
        if self.up && self.keys.is_none() {
            self.keys = Some(
                config
                    .spare
                    .take()
                    .expect("replenish the spare before stepping"),
            );
        }
    }
}

#[derive(Debug)]
pub(in crate::live) struct Watching {
    pub source: Source,
    pub via: Via,
    connection: Option<u64>,
    ended: Option<u64>,
    flowing: bool,
    /// Pairing may have left only part of the current group to arrive.
    partial: bool,
    /// Epoch and group of the last picture opened on this connection.
    opened: Option<(u64, u64)>,
    lost: bool,
}

impl Watching {
    pub fn settle(watch: &mut Option<Self>, source: Source, via: Via) {
        if let Some(old) = watch
            && old.source == source
        {
            if via.epoch < old.via.epoch {
                return;
            }
            if old.lost && via.epoch > old.via.epoch {
                old.partial = true;
                old.lost = false;
                old.opened = None;
            } else if old.flowing && old.opened.is_none() && via.group > old.via.group {
                // Forced starts can skip group numbers. Only the second
                // observed advance proves a full group had time to arrive.
                old.lost |= !std::mem::take(&mut old.partial);
            }
            if via.epoch == old.via.epoch {
                old.via.group = old.via.group.max(via.group);
            } else {
                old.via = via;
            }
            old.check();
            return;
        }
        *watch = Some(Self {
            source,
            partial: true,
            via,
            connection: None,
            ended: None,
            flowing: false,
            opened: None,
            lost: false,
        });
    }

    fn check(&mut self) {
        if let Some((_, group)) = self.opened {
            self.lost |= self.flowing && self.via.group > group;
        }
    }

    pub fn change(&mut self, change: &Change) {
        match *change {
            Change::Pair {
                source,
                connection,
                status,
            } if source == self.source
                && Some(connection) > self.ended
                && Some(connection) >= self.connection =>
            {
                if self.connection != Some(connection) {
                    self.connection = Some(connection);
                    self.opened = None;
                    self.lost = false;
                    self.flowing = false;
                }
                if !self.flowing {
                    self.partial = true;
                }
                self.flowing = status == Status::Flows;
                if !self.flowing {
                    self.opened = None;
                }
                self.lost |= matches!(status, Status::Full | Status::TooFast);
            }
            Change::Disconnected(connection) if Some(connection) == self.connection => {
                self.connection = None;
                self.ended = Some(connection);
                self.flowing = false;
                self.opened = None;
            }
            Change::Opened {
                source,
                connection,
                epoch,
                group,
            } if source == self.source
                && self.connection == Some(connection)
                && epoch == self.via.epoch
                && !self.lost
                && group > 0 =>
            {
                self.opened = self.opened.max(Some((epoch, group)));
            }
            Change::Connected { .. }
            | Change::Failed { .. }
            | Change::Flows(..)
            | Change::Group { .. }
            | Change::Path(..)
            | Change::Pair { .. }
            | Change::Disconnected(_)
            | Change::Opened { .. } => {}
        }
        self.check();
    }

    pub fn over(&self, giver: DeviceId) -> Option<Epoch> {
        let (number, _) = self.opened?;
        (giver == self.source.giver && self.flowing && !self.lost).then_some(Epoch {
            route: self.source.route,
            number,
        })
    }
}
