//! Room messages on the existing bounded, ordered voice control lane.
//! Only the signed bytes are forwarded; the envelope is hop-local.
use super::*;
use lalia_core::voice::TIMEOUT;
use lalia_core::voice::room::{
    Error, Peer, Record, Room, Verifier,
    gossip::{Ask, Cursor, Entry, HEADS, Incoming, Outgoing, Page, Progress, RANGE},
};
use serde::{Deserializer, Serializer, de, ser};

#[derive(Serialize, Deserialize)]
pub struct Signal {
    #[serde(with = "id")]
    pub root: Id,
    pub message: Message,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Invite {
        record: Record,
    },
    Announce {
        record: Record,
        #[serde(with = "id")]
        digest: Id,
    },
    RootFetch {
        #[serde(with = "id")]
        tip: Id,
        offset: usize,
    },
    RootPage {
        #[serde(with = "id")]
        tip: Id,
        offset: usize,
        #[serde(with = "heads")]
        heads: Vec<Id>,
        end: bool,
    },
    Digest {
        #[serde(with = "id")]
        digest: Id,
    },
    Refresh,
    Join {
        record: Record,
    },
    Proposal {
        record: Record,
    },
    Abandon {
        record: Record,
    },
    Busy {
        #[serde(with = "id")]
        request: Id,
    },
    Full {
        #[serde(with = "id")]
        request: Id,
    },
    Leave {
        record: Record,
    },
    Left {
        #[serde(with = "id")]
        withdrawal: Id,
    },
    Move {
        record: Record,
    },
    Retire {
        record: Record,
    },
    Replacement {
        retirement: Record,
        acceptance: Record,
    },
    Fetch {
        #[serde(with = "Position")]
        cursor: Cursor,
    },
    Page {
        #[serde(with = "Position")]
        cursor: Cursor,
        #[serde(with = "Answer")]
        page: Page,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Cursor")]
struct Position {
    #[serde(with = "id")]
    connection: Id,
    #[serde(with = "id")]
    digest: Id,
    sequence: u64,
    #[serde(with = "Query")]
    ask: Ask,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Ask", rename_all = "snake_case")]
enum Query {
    Range(#[serde(with = "after")] Option<Id>),
    Statement {
        #[serde(with = "id")]
        key: Id,
        part: u8,
    },
    Frontier {
        #[serde(with = "id")]
        key: Id,
        offset: usize,
    },
    Departures {
        #[serde(with = "id")]
        key: Id,
        offset: usize,
    },
}

#[derive(Serialize, Deserialize)]
struct Hex(#[serde(with = "id")] Id);

mod after {
    use super::*;
    pub fn serialize<S: Serializer>(key: &Option<Id>, s: S) -> Result<S::Ok, S::Error> {
        key.map(Hex).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Id>, D::Error> {
        Ok(Option::<Hex>::deserialize(d)?.map(|key| key.0))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Page", rename_all = "snake_case")]
enum Answer {
    Range(#[serde(with = "range")] Vec<Entry>, bool),
    Statement(Record),
    Frontier(#[serde(with = "heads")] Vec<Id>, bool),
    Departures(#[serde(with = "departures")] Vec<Id>),
    Absent,
    Gone,
}

mod departures {
    use super::*;

    pub fn serialize<S: Serializer>(items: &[Id], s: S) -> Result<S::Ok, S::Error> {
        if items.is_empty() || items.len() > RANGE {
            return Err(ser::Error::custom("invalid departure page length"));
        }
        s.collect_seq(items.iter().copied().map(Hex))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Id>, D::Error> {
        let items = Vec::<Hex>::deserialize(d)?;
        if items.is_empty() || items.len() > RANGE {
            return Err(de::Error::custom("invalid departure page length"));
        }
        Ok(items.into_iter().map(|id| id.0).collect())
    }
}

mod heads {
    use super::*;
    pub fn serialize<S: Serializer>(items: &[Id], s: S) -> Result<S::Ok, S::Error> {
        if items.len() > HEADS {
            return Err(ser::Error::custom("oversized voice frontier"));
        }
        s.collect_seq(items.iter().copied().map(Hex))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Id>, D::Error> {
        let items = Vec::<Hex>::deserialize(d)?;
        if items.len() > HEADS {
            return Err(de::Error::custom("oversized voice frontier"));
        }
        Ok(items.into_iter().map(|id| id.0).collect())
    }
}

mod range {
    use super::*;
    #[derive(Serialize, Deserialize)]
    struct Item {
        key: Hex,
        #[serde(skip_serializing_if = "Option::is_none")]
        tenure: Option<(Hex, u64)>,
    }

    pub fn serialize<S: Serializer>(entries: &[Entry], s: S) -> Result<S::Ok, S::Error> {
        if entries.len() > RANGE {
            return Err(ser::Error::custom("oversized voice range"));
        }
        s.collect_seq(entries.iter().map(|entry| Item {
            key: Hex(entry.key),
            tenure: entry.tenure.map(|(device, n)| (Hex(device), n)),
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
        let entries = Vec::<Item>::deserialize(d)?;
        if entries.len() > RANGE {
            return Err(de::Error::custom("oversized voice range"));
        }
        Ok(entries
            .into_iter()
            .map(|item| Entry {
                key: item.key.0,
                tenure: item.tenure.map(|(device, n)| (device.0, n)),
            })
            .collect())
    }
}

pub(super) struct Pending {
    signal: Signal,
    tip: Id,
    heads: Vec<Id>,
    start: Duration,
}

pub struct Introduction {
    pub signal: Signal,
    pub room: Room,
    pub caller: Option<Id>,
    pub elapsed: Duration,
}

impl Channel {
    /// Consume this lane at shutdown. Keep the reader alive until the
    /// remote driver has handled our final record; dropping it at enqueue
    /// time would race Output's reset. No other input can reopen a gate.
    pub fn finish_leave(
        mut self,
        room: &Room,
        access: Access<'_>,
        now: Duration,
        record: Record,
    ) -> Option<impl Future<Output = bool> + Send + 'static> {
        room.peer(self.peer(access, now)?).ok()?;
        let root = room.id();
        let id = record.verified_id(access.roster).ok()?;
        let leave = Control::Room(Signal {
            root,
            message: Message::Leave { record },
        });
        Some(async move {
            if self.outgoing.send(leave).await.is_err() {
                return false;
            }
            while let Some(control) = self.controls.recv().await {
                if matches!(control, Control::Room(Signal {
                    root: r, message: Message::Left { withdrawal },
                }) if r == root && withdrawal == id)
                {
                    return true;
                }
            }
            false
        })
    }

    pub fn peer<'a>(&'a self, access: Access<'a>, now: Duration) -> Option<Peer<'a>> {
        self.limit()?;
        let remote = pair::Seat::current(access.roster, *self.source.endpoint.as_bytes(), [0; 32])?;
        if !access.unrestricted
            || access.roster.requires_update()
            || access.blocked.contains(&remote.account())
        {
            return None;
        }
        Some(Peer {
            access,
            link: &self.indices,
            now,
        })
    }

    /// Consume a room control only on the connection that received it.
    /// The caller authenticates the sender and signed contents separately.
    pub fn take_signal(&self, input: &mut Input, access: Access<'_>) -> Option<Signal> {
        let Data::Room(signal) = &mut input.data else {
            return None;
        };
        self.peer(access, Duration::ZERO)?;
        if input.connection.stable_id() != self.source.connection {
            return None;
        }
        signal.take().map(|signal| *signal)
    }

    pub fn introduction_deadline(&self) -> Option<Duration> {
        self.introduction
            .as_ref()
            .map(|p| p.start.saturating_add(TIMEOUT))
    }

    pub fn expire_introduction(&mut self, now: Duration) {
        if self
            .introduction_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            self.introduction = None;
        }
    }

    pub fn introduce(
        &mut self,
        verifier: &mut Verifier,
        access: Access<'_>,
        now: Duration,
        signal: Signal,
    ) -> Result<Option<Introduction>, Error> {
        self.expire_introduction(now);
        let peer = self.peer(access, now).ok_or(Error::Ineligible)?;
        let pending = match signal.message {
            Message::RootPage {
                tip,
                offset,
                heads,
                end,
            } => {
                let p = self.introduction.as_ref().ok_or(Error::Expired)?;
                if signal.root != p.signal.root || p.tip != tip || p.heads.len() != offset {
                    return Err(Error::Invalid);
                }
                let mut p = self.introduction.take().unwrap();
                if heads.is_empty()
                    || heads.len() > HEADS
                    || (!end && heads.len() != HEADS)
                    || offset + heads.len()
                        > lalia_core::roster::MAX_SET_IDS.min(access.roster.controls().len() + 1)
                    || !heads.is_sorted_by(|a, b| a < b)
                    || p.heads.last().is_some_and(|prior| *prior >= heads[0])
                {
                    return Err(Error::Invalid);
                }
                p.heads.extend(heads);
                if end {
                    let peer = self.peer(access, now).ok_or(Error::Ineligible)?;
                    let (room, caller) = p.signal.open(verifier, peer, &p.heads)?;
                    return Ok(Some(Introduction {
                        signal: p.signal,
                        room,
                        caller,
                        elapsed: now.saturating_sub(p.start),
                    }));
                }
                p
            }
            Message::Invite { .. } | Message::Announce { .. } => {
                // A fresh direct invitation cannot be repeated on reconnect.
                // Let it supersede discovery, but never reset an existing
                // invitation's deadline, even if the roster has caught up.
                let priority = matches!(signal.message, Message::Invite { .. })
                    && self
                        .introduction
                        .as_ref()
                        .is_some_and(|p| matches!(p.signal.message, Message::Announce { .. }));
                let same = self
                    .introduction
                    .as_ref()
                    .filter(|p| p.signal.root == signal.root);
                if same.is_some() && !priority {
                    return Err(Error::Busy);
                }
                match signal.open(verifier, peer, &[]) {
                    Ok((room, caller)) => {
                        let elapsed = same.map_or(Duration::ZERO, |p| now.saturating_sub(p.start));
                        if same.is_some() {
                            self.introduction = None;
                        }
                        return Ok(Some(Introduction {
                            signal,
                            room,
                            caller,
                            elapsed,
                        }));
                    }
                    Err(Error::NeedFrontier(tip)) if same.is_some_and(|p| p.tip == tip) => {
                        // Same signed commitment: keep the outstanding fetch,
                        // accumulated pages and original invitation clock.
                        self.introduction.as_mut().unwrap().signal = signal;
                        return Ok(None);
                    }
                    Err(Error::NeedFrontier(tip)) if self.introduction.is_none() || priority => {
                        Pending {
                            signal,
                            tip,
                            heads: Vec::new(),
                            start: now,
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            _ => return Err(Error::Invalid),
        };
        let fetch = Signal {
            root: pending.signal.root,
            message: Message::RootFetch {
                tip: pending.tip,
                offset: pending.heads.len(),
            },
        };
        if !self.send_room(fetch) {
            return Err(Error::Busy);
        }
        self.introduction = Some(pending);
        Ok(None)
    }

    pub fn signal(
        &mut self,
        room: &Room,
        access: Access<'_>,
        now: Duration,
        message: Message,
    ) -> bool {
        let Some(peer) = self.peer(access, now) else {
            return false;
        };
        if room.peer(peer).is_err() {
            return false;
        }
        let signal = Signal {
            root: room.id(),
            message,
        };
        self.send_room(signal)
    }

    fn send_room(&mut self, signal: Signal) -> bool {
        // The driver is the sole producer. A parked offer can be
        // coalesced, but must not preempt readiness or tear down audio.
        self.room_capacity() && self.outgoing.try_send(Control::Room(signal)).is_ok()
    }
}

impl Signal {
    /// Only call for a new root on the supplying link. An announcement
    /// may recover evicted evidence but never produces a ring. The owner
    /// keeps replay and invitation policy across all links in the session.
    pub fn open(
        &self,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        heads: &[Id],
    ) -> Result<(Room, Option<Id>), Error> {
        let (local, _) = peer.link.endpoints().ok_or(Error::Ineligible)?;
        let (proof, ring) = match &self.message {
            Message::Invite { record } => {
                let (proof, caller) = verifier.invitation(peer, self.root, record, heads)?;
                (proof, Some(caller))
            }
            Message::Announce { record, .. } => (
                verifier.recover(peer, record.author, &record.wire, heads)?,
                None,
            ),
            _ => return Err(Error::Invalid),
        };
        if proof.id() != self.root {
            return Err(Error::Invalid);
        }
        let room = Room::new(proof, local)?;
        room.peer(peer)?;
        Ok((room, ring))
    }
}

/// One pair of bounded inventory cursors per room and live connection.
/// The caller owns the room and the session-wide verification meter.
#[derive(Default)]
pub struct Exchange {
    outgoing: Outgoing,
    incoming: Incoming,
}

impl Exchange {
    pub fn incoming(&self) -> &Incoming {
        &self.incoming
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.incoming
            .deadline()
            .into_iter()
            .chain(self.outgoing.deadline())
            .min()
    }

    /// Only an interrupted read needs a fresh advertisement.
    pub fn expire(&mut self, now: Duration) -> bool {
        self.outgoing.expire(now);
        self.incoming.expire(now)
    }

    pub fn advertise(
        &mut self,
        room: &Room,
        peer: Peer<'_>,
        introduce: bool,
    ) -> Result<(Id, Message), Error> {
        let digest = self.outgoing.advertise(room, peer)?;
        let message = if introduce {
            Message::Announce {
                record: room.root_record(),
                digest,
            }
        } else {
            Message::Digest { digest }
        };
        Ok((digest, message))
    }

    /// Send any reply immediately. Surface parked work independently of
    /// forward progress. Refresh the projection even on error: a retirement
    /// may already have taken effect before its acceptance was refused.
    pub fn receive(
        &mut self,
        room: &mut Room,
        verifier: &mut Verifier,
        peer: Peer<'_>,
        signal: Signal,
    ) -> Result<(Option<Message>, Progress), Error> {
        if signal.root != room.id() {
            return Err(Error::Invalid);
        }
        let mut progress = match signal.message {
            Message::Refresh => {
                let digest = self.outgoing.advertise(room, peer)?;
                return Ok((Some(Message::Digest { digest }), Progress::default()));
            }
            Message::Announce { digest, .. } | Message::Digest { digest } => Progress {
                next: self.incoming.advertised(room, peer, digest)?,
                ..Progress::default()
            },
            Message::Fetch { cursor } => {
                let page = self.outgoing.answer(room, peer, cursor)?;
                return Ok((Some(Message::Page { cursor, page }), Progress::default()));
            }
            Message::RootFetch { tip, offset } => {
                room.peer(peer)?;
                let root = room.root();
                if root.tip() != tip
                    || root.frontier().len() <= HEADS
                    || !offset.is_multiple_of(HEADS)
                {
                    return Err(Error::Invalid);
                }
                let rest = root
                    .frontier()
                    .get(offset..)
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Invalid)?;
                return Ok((
                    Some(Message::RootPage {
                        tip,
                        offset,
                        heads: rest[..rest.len().min(HEADS)].to_vec(),
                        end: rest.len() <= HEADS,
                    }),
                    Progress::default(),
                ));
            }
            Message::Page { cursor, page } => {
                self.incoming.receive(room, verifier, peer, cursor, page)?
            }
            _ => return Err(Error::Invalid),
        };
        let reply = progress.next.take().map(|cursor| Message::Fetch { cursor });
        Ok((reply, progress))
    }
}
