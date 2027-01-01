//! The authenticated connection supplies the device id. A replacement
//! inherits neither consent. Limits on state are separate from bandwidth.
use minicbor::{Decode, Encode};
use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceId, MAX_TAKERS, Route, Source};

pub(super) const STREAMS: usize = 4;
pub(super) const PEOPLE: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Give {
    pub route: Route,
    pub viewers: BTreeSet<DeviceId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tells {
    pub gives: BTreeMap<Route, BTreeSet<DeviceId>>,
    pub takes: BTreeSet<Source>,
}

impl Tells {
    pub fn fits(&self) -> bool {
        self.gives.len() <= STREAMS
            && self.takes.len() <= PEOPLE
            && self.gives.values().all(|viewers| viewers.len() <= PEOPLE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declaration {
    Applied,
    Stale,
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Status {
    #[n(0)]
    Pending,
    #[n(1)]
    Flows,
    #[n(2)]
    Full,
    #[n(3)]
    TooFast,
}

/// A report answers only the pairs that this connection named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carries {
    pub number: u64,
    pub gives: BTreeMap<Route, BTreeMap<DeviceId, Status>>,
    pub takes: BTreeMap<Source, Status>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Connection {
    pub device: DeviceId,
    serial: u64,
}

// Bytes per millisecond, with one second of credit. A picture burst
// cannot spend the allowance for voice on the same connection.
const PICTURES: u64 = 1500;
const VOICE: u64 = 16;
// 400 Mbit/s of media for the entire server, after fanout. Like the
// per-device rates this is in bytes per millisecond.
const EGRESS: u64 = 50_000;
const BURST_MS: u64 = 1000;

struct Credit {
    left: u64,
    at: u64,
}

impl Credit {
    fn full(rate: u64) -> Self {
        Self {
            left: rate * BURST_MS,
            at: 0,
        }
    }

    fn refill(&mut self, rate: u64, now: u64) {
        let elapsed = now.saturating_sub(self.at).min(BURST_MS);
        self.at = self.at.max(now);
        self.left = (self.left + elapsed * rate).min(rate * BURST_MS);
    }

    fn charge(&mut self, rate: u64, now: u64, bytes: u64) -> Option<()> {
        self.refill(rate, now);
        self.left = self.left.checked_sub(bytes)?;
        Some(())
    }
}

struct Egress {
    credit: Credit,
    // Admission order across all senders. An unchanged declaration
    // never renews a place. Only picture pairs are in this list.
    order: Vec<(Source, Connection)>,
    recovering: bool,
    next_cut: u64,
    changed: bool,
}

impl Default for Egress {
    fn default() -> Self {
        Self {
            credit: Credit::full(EGRESS),
            order: Vec::new(),
            recovering: false,
            next_cut: 0,
            changed: false,
        }
    }
}

struct Peer {
    connection: Connection,
    number: u64,
    tells: Tells,
    flowing: BTreeMap<Route, BTreeSet<Connection>>,
    pictures: Option<Credit>,
    voice: Credit,
}

#[derive(Default)]
pub struct Server {
    serial: u64,
    peers: BTreeMap<DeviceId, Peer>,
    egress: Egress,
}

impl Server {
    /// Only after admission. Close the old connection and discard its queues.
    pub fn connect(&mut self, device: DeviceId) -> (Connection, Option<Connection>) {
        self.serial += 1;
        let connection = Connection {
            device,
            serial: self.serial,
        };
        let old = self.peers.insert(
            device,
            Peer {
                connection,
                number: 0,
                tells: Tells::default(),
                flowing: BTreeMap::new(),
                pictures: Some(Credit::full(PICTURES)),
                voice: Credit::full(VOICE),
            },
        );
        if let Some(old) = &old {
            self.forget(old.connection);
            for &source in &old.tells.takes {
                self.pair(source);
            }
        }
        (connection, old.map(|p| p.connection))
    }

    pub fn end(&mut self, connection: Connection) {
        if self.peer(connection).is_some() {
            let old = self.peers.remove(&connection.device).expect("present");
            self.forget(connection);
            for source in old.tells.takes {
                self.pair(source);
            }
        }
    }

    fn forget(&mut self, connection: Connection) {
        self.egress
            .order
            .retain(|(source, taker)| source.giver != connection.device && *taker != connection);
    }

    fn peer(&self, connection: Connection) -> Option<&Peer> {
        self.peers
            .get(&connection.device)
            .filter(|p| p.connection == connection)
    }

    /// Numbers start at one. A stale task cannot speak for a new connection.
    /// An oversized declaration ends the connection and all its consents.
    pub fn tell(&mut self, connection: Connection, number: u64, tells: Tells) -> Declaration {
        let Some(peer) = self.peers.get_mut(&connection.device) else {
            return Declaration::Stale;
        };
        if peer.connection != connection || number <= peer.number {
            return Declaration::Stale;
        }
        if !tells.fits() {
            self.end(connection);
            return Declaration::TooLarge;
        }
        peer.number = number;
        let before = std::mem::replace(&mut peer.tells, tells);
        peer.flowing
            .retain(|route, _| peer.tells.gives.contains_key(route));
        self.egress
            .order
            .retain(|(s, _)| s.giver != connection.device || peer.flowing.contains_key(&s.route));
        let mut affected = before.takes;
        affected.extend(&peer.tells.takes);
        affected.extend(peer.tells.gives.keys().map(|&route| Source {
            giver: connection.device,
            route,
        }));
        for source in affected {
            self.pair(source);
        }
        Declaration::Applied
    }

    fn pair(&mut self, source: Source) {
        let Source { giver, route } = source;
        let Some(peer) = self.peers.get(&giver) else {
            return;
        };
        let Some(viewers) = peer.tells.gives.get(&route) else {
            return;
        };
        let mut both: Vec<_> = viewers
            .iter()
            .filter(|&&d| d != giver)
            .filter_map(|d| self.peers.get(d))
            .filter(|p| p.tells.takes.contains(&source))
            .map(|p| p.connection)
            .collect();
        // Keep every current place before admitting a new one.
        let peer = self.peers.get_mut(&giver).expect("giver");
        let place = peer.flowing.entry(route).or_default();
        both.sort_by_key(|c| !place.contains(c));
        if route.stream == 0 {
            *place = both.into_iter().collect();
            return;
        }
        let mut next = BTreeSet::new();
        for taker in both.into_iter().take(MAX_TAKERS) {
            if !place.contains(&taker) {
                if self.egress.recovering || peer.pictures.is_none() {
                    break;
                }
                self.egress.order.push((source, taker));
            }
            next.insert(taker);
        }
        self.egress
            .order
            .retain(|(s, c)| *s != source || next.contains(c));
        *place = next;
    }

    /// Also advance on control input: an idle server can admit a viewer
    /// without waiting for the next picture.
    pub fn advance(&mut self, now_ms: u64) {
        self.egress.credit.refill(EGRESS, now_ms);
        if self.egress.recovering && self.egress.credit.left == EGRESS * BURST_MS {
            self.egress.recovering = false;
            let pending: Vec<_> = self
                .peers
                .values()
                .flat_map(|peer| {
                    peer.tells
                        .gives
                        .keys()
                        .filter(|r| r.stream != 0)
                        .map(|&route| Source {
                            giver: peer.connection.device,
                            route,
                        })
                })
                .collect();
            let before = self.egress.order.len();
            for source in pending {
                self.pair(source);
            }
            self.egress.changed |= self.egress.order.len() != before;
        }
    }

    /// A packet on one connection can change the control answers of
    /// unrelated connections. The driver publishes them before yielding.
    pub fn reports_changed(&mut self) -> bool {
        std::mem::take(&mut self.egress.changed)
    }

    fn charge_egress(&mut self, bytes: u64) {
        let out = &mut self.egress;
        let short = bytes > out.credit.left;
        out.credit.left = out.credit.left.saturating_sub(bytes);
        out.recovering |= out.credit.left == 0;
        // Let a whole burst's worth of tokens enter before another cut,
        // even if existing viewers spend them as fast as they arrive.
        if short
            && out.credit.at >= out.next_cut
            && let Some((s, c)) = out.order.pop()
        {
            let peer = self.peers.get_mut(&s.giver).expect("live upload");
            peer.flowing
                .get_mut(&s.route)
                .expect("live route")
                .remove(&c);
            out.next_cut = out.credit.at.saturating_add(BURST_MS);
            out.changed = true;
        }
    }

    fn status(&self, source: Source, taker: DeviceId) -> Status {
        if source.giver != taker
            && let Some(peer) = self.peers.get(&source.giver)
            && let Some(viewers) = peer.tells.gives.get(&source.route)
            && viewers.contains(&taker)
            && let Some(other) = self.peers.get(&taker)
            && other.tells.takes.contains(&source)
        {
            if source.route.stream != 0 && peer.pictures.is_none() {
                return Status::TooFast;
            }
            return if peer.flowing[&source.route].contains(&other.connection) {
                Status::Flows
            } else {
                Status::Full
            };
        }
        Status::Pending
    }

    pub fn carries(&self, connection: Connection) -> Option<Carries> {
        let peer = self.peer(connection)?;
        let mut gives = BTreeMap::new();
        for (&route, viewers) in &peer.tells.gives {
            let source = Source {
                giver: connection.device,
                route,
            };
            gives.insert(
                route,
                viewers
                    .iter()
                    .map(|&taker| (taker, self.status(source, taker)))
                    .collect(),
            );
        }
        Some(Carries {
            number: peer.number,
            gives,
            takes: peer
                .tells
                .takes
                .iter()
                .map(|&s| (s, self.status(s, connection.device)))
                .collect(),
        })
    }

    /// Check every frame and datagram, including the route on a stream
    /// opened earlier. Excess voice is dropped; excess pictures retire
    /// picture uploads for the rest of this connection.
    pub fn recipients(
        &mut self,
        connection: Connection,
        route: Route,
        now_ms: u64,
        bytes: u64,
    ) -> Option<&BTreeSet<Connection>> {
        self.advance(now_ms);
        let peer = self.peers.get_mut(&connection.device)?;
        if peer.connection != connection || !peer.tells.gives.contains_key(&route) {
            return None;
        }
        if route.stream == 0 {
            if bytes > 190 {
                return None;
            }
            peer.voice.charge(VOICE, now_ms, bytes)?;
        } else if peer
            .pictures
            .as_mut()?
            .charge(PICTURES, now_ms, bytes)
            .is_none()
        {
            peer.pictures = None;
            self.egress
                .order
                .retain(|(s, _)| s.giver != connection.device);
            self.egress.changed = true;
            return None;
        }
        let copies = u64::try_from(peer.flowing.get(&route)?.len()).ok()?;
        self.charge_egress(bytes * copies);
        self.peer(connection)?.flowing.get(&route)
    }
}
