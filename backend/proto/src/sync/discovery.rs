//! One process counter. Each contact has two independent lists and at
//! most one live introduction in each direction. A pair has no list id.
use std::collections::{BTreeMap, BTreeSet};

use super::{
    Head, ListPage, Network, T, advance,
    pair::{Pair, Reason},
};
use crate::ids::{AudienceId, DeviceId, EntryHash};
use crate::link::{Handle, Keeper};
use crate::trust::{self, Discovery, DmBody, Source, Trust};
use crate::wire::SignedEnvelope;

#[derive(Debug, Default)]
pub struct Lists {
    counter: u64,
    peers: BTreeMap<DeviceId, Contact>,
    /// Last complete list plus all subsequent offers, including partial
    /// generations. Only a complete list can establish an omission.
    earlier: BTreeMap<DeviceId, BTreeSet<AudienceId>>,
}

#[derive(Debug)]
struct Contact {
    start: [u8; 16],
    head: Head,
    holder: bool,
    outgoing: Inventory,
    generation: u64,
    writer: Handle,
    offset: Option<usize>,
    answer: Option<Answer>,
    incoming: Option<Offers>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Inventory {
    audiences: Vec<AudienceId>,
    partial: bool,
}

#[derive(Debug)]
struct Offers {
    generation: u64,
    source: Handle,
    audiences: BTreeSet<AudienceId>,
    last: bool,
    partial: bool,
    suppressed: BTreeMap<AudienceId, Reason>,
    request: Option<Request>,
}

#[derive(Debug)]
struct Request {
    handle: Handle,
    audience: AudienceId,
    body: Option<DmBody>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct Answer {
    handle: Handle,
    audience: AudienceId,
    body_sent: bool,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Recovery {
    NoHolder,
    Incomplete,
    Complete,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Reply {
    Ignored,
    Staged,
    Suppressed(AudienceId),
    /// Stage and commit under the same exclusion as the input. Call
    /// `rejected` on invalid content (Protocol) or commit failure (Local).
    Introduce(Box<trust::Event>),
}

impl Inventory {
    fn for_peer(trust: &Trust, peer: DeviceId) -> Self {
        let mut result = Self::default();
        for a in trust.dm_ids() {
            match trust.discovery(peer, a) {
                Discovery::Offer => result.audiences.push(a),
                Discovery::Partial => result.partial = true,
                Discovery::Omit => {}
            }
        }
        result
    }
}

impl Lists {
    pub fn earlier(&self) -> &BTreeMap<DeviceId, BTreeSet<AudienceId>> {
        &self.earlier
    }

    /// Current ids, final-page bit and partial bit.
    pub fn offers(&self, peer: DeviceId) -> Option<(&BTreeSet<AudienceId>, bool, bool)> {
        let o = self.peers.get(&peer)?.incoming.as_ref()?;
        Some((&o.audiences, o.last, o.partial))
    }

    /// This peer has named every DM that it may offer here, and this device
    /// knows them all.
    pub fn has_all_of(&self, trust: &Trust, peer: DeviceId) -> bool {
        let same_roster = |c: &&Contact| Some(c.head) == Head::current(trust);
        let offers = self.peers.get(&peer).filter(same_roster);
        offers.and_then(|c| c.incoming.as_ref()).is_some_and(|o| {
            let mut offered = o.audiences.iter();
            o.last && !o.partial && offered.all(|&a| trust.body(a).is_some())
        })
    }

    pub fn outgoing(&self, peer: DeviceId) -> Option<(u64, Handle)> {
        self.peers.get(&peer).map(|c| (c.generation, c.writer))
    }

    pub fn incoming(&self, peer: DeviceId) -> Option<(u64, Handle)> {
        let offers = self.peers.get(&peer)?.incoming.as_ref()?;
        Some((offers.generation, offers.source))
    }

    pub fn pending_request(&self, peer: DeviceId) -> Option<(AudienceId, Handle)> {
        let r = self.peers.get(&peer)?.incoming.as_ref()?.request.as_ref()?;
        Some((r.audience, r.handle))
    }

    /// Apply every contact, head and membership change before picking the
    /// next frame. Losing the list's Link requires a new generation even
    /// after the final write: the peer may never have received that page.
    pub fn refresh(
        &mut self,
        keeper: &Keeper,
        trust: &Trust,
        peer: DeviceId,
    ) -> Result<(), Reason> {
        if !trust.roster().is_known_device(peer) {
            self.earlier.remove(&peer);
        }
        let agreed = keeper
            .contact(peer)
            .and_then(|(start, mut links)| Some((start, links.next()?, Head::current(trust)?)));
        let Some((start, writer, head)) = agreed else {
            self.peers.remove(&peer);
            return Ok(());
        };
        let outgoing = Inventory::for_peer(trust, peer);
        let current = self
            .peers
            .get_mut(&peer)
            .filter(|c| c.start == start && c.head == head);
        if let Some(c) = current {
            if c.answer.is_some_and(|answer| !keeper.agreed(answer.handle)) {
                c.answer = None;
            }
            if let Some(offers) = &mut c.incoming
                && offers
                    .request
                    .as_ref()
                    .is_some_and(|r| !keeper.agreed(r.handle))
            {
                offers.request = None;
            }
            if c.outgoing == outgoing && keeper.agreed(c.writer) {
                return Ok(());
            }
        }
        self.counter = advance(self.counter).ok_or(Reason::Local)?;
        let incoming = self
            .peers
            .remove(&peer)
            .filter(|c| c.start == start && c.head == head)
            .and_then(|c| c.incoming);
        self.peers.insert(
            peer,
            Contact {
                start,
                head,
                holder: trust.roster().is_blind_peer(peer),
                outgoing,
                generation: self.counter,
                writer,
                offset: Some(0),
                answer: None,
                incoming,
            },
        );
        Ok(())
    }

    pub fn page(&self, h: Handle) -> Option<ListPage> {
        let c = self.peers.get(&h.peer).filter(|c| c.writer == h)?;
        let start = c.offset?;
        let ids = &c.outgoing.audiences;
        let end = (start + T).min(ids.len());
        Some(ListPage {
            head: c.head,
            generation: c.generation,
            previous: ids[..start].last().copied(),
            audiences: ids[start..end].to_vec(),
            last: end == ids.len(),
            partial: c.outgoing.partial,
        })
    }

    /// Only after successful handoff. A replaced page cannot move the cursor.
    pub fn sent_page(&mut self, h: Handle, page: &ListPage) {
        if self.page(h).as_ref() == Some(page)
            && let Some(c) = self.peers.get_mut(&h.peer)
        {
            c.offset = c
                .offset
                .filter(|_| !page.last)
                .map(|n| n + page.audiences.len());
        }
    }

    pub fn receive_page(&mut self, keeper: &Keeper, h: Handle, p: ListPage) -> Result<(), Reason> {
        let Some(c) = self
            .peers
            .get_mut(&h.peer)
            .filter(|c| keeper.agreed(h) && c.head == p.head)
        else {
            return Ok(());
        };
        if c.incoming
            .as_ref()
            .is_some_and(|old| old.generation > p.generation)
        {
            return Ok(());
        }
        p.validate().map_err(|_| Reason::Protocol)?;
        if c.incoming
            .as_ref()
            .is_none_or(|old| old.generation < p.generation)
        {
            if p.previous.is_some() {
                return Err(Reason::Protocol);
            }
            c.incoming = Some(Offers {
                generation: p.generation,
                source: h,
                audiences: BTreeSet::new(),
                last: false,
                partial: false,
                suppressed: BTreeMap::new(),
                request: None,
            });
        }
        let offers = c.incoming.as_mut().ok_or(Reason::Local)?;
        if offers.source != h
            || offers.last
            || p.previous != offers.audiences.last().copied()
            || offers
                .audiences
                .last()
                .zip(p.audiences.first())
                .is_some_and(|(x, y)| x >= y)
        {
            return Err(Reason::Protocol);
        }
        offers.audiences.extend(&p.audiences);
        offers.last = p.last;
        offers.partial |= p.partial;
        if c.holder {
            if offers.last && !offers.partial {
                self.earlier.insert(h.peer, offers.audiences.clone());
            } else {
                self.earlier.entry(h.peer).or_default().extend(p.audiences);
            }
        }
        Ok(())
    }

    /// Recompute while the writer is busy. Only the first byte takes
    /// ownership of the request, under the same writer exclusion.
    pub fn request(&self, keeper: &Keeper, trust: &Trust, h: Handle) -> Option<Network> {
        let c = self
            .peers
            .get(&h.peer)
            .filter(|c| keeper.agreed(h) && Some(c.head) == Head::current(trust))?;
        let offers = c.incoming.as_ref()?;
        if offers.request.is_some() {
            return None;
        }
        let &a = offers.audiences.iter().find(|&a| {
            !offers.suppressed.contains_key(a)
                && trust.recovery_required(*a)
                && trust.witness(*a).is_none()
        })?;
        Some(Network::Request(a, offers.generation))
    }

    pub fn started_request(
        &mut self,
        h: Handle,
        a: AudienceId,
        generation: u64,
    ) -> Result<(), Reason> {
        let offers = self
            .peers
            .get_mut(&h.peer)
            .and_then(|c| c.incoming.as_mut())
            .ok_or(Reason::Local)?;
        if offers.generation != generation
            || offers.request.is_some()
            || !offers.audiences.contains(&a)
            || offers.suppressed.contains_key(&a)
        {
            return Err(Reason::Local);
        }
        offers.request = Some(Request {
            handle: h,
            audience: a,
            body: None,
        });
        Ok(())
    }

    pub fn reply(
        &mut self,
        keeper: &Keeper,
        trust: &Trust,
        h: Handle,
        frame: Network,
    ) -> Result<Reply, Reason> {
        let Some(c) = self
            .peers
            .get_mut(&h.peer)
            .filter(|c| keeper.agreed(h) && Some(c.head) == Head::current(trust))
        else {
            return Ok(Reply::Ignored);
        };
        let Some(offers) = &mut c.incoming else {
            return Ok(Reply::Ignored);
        };
        let (a, g, body, raw) = match frame {
            Network::Body(a, g, raw) => (a, g, true, raw),
            Network::Witness(a, g, raw) => (a, g, false, raw),
            Network::Link(_)
            | Network::Roster(_)
            | Network::List(_)
            | Network::Request(..)
            | Network::Want(..) => return Err(Reason::Protocol),
        };
        if g != offers.generation
            || offers.suppressed.contains_key(&a)
            || offers.request.as_ref().is_none_or(|r| r.handle != h)
        {
            return Ok(Reply::Ignored);
        }
        let mut r = offers.request.take().ok_or(Reason::Local)?;
        if a == r.audience {
            if body
                && r.body.is_none()
                && let Ok(dm) = DmBody::from_bytes(&raw)
                && trust.check_offer(a, &dm, h.peer).is_ok()
            {
                r.body = Some(dm);
                offers.request = Some(r);
                return Ok(Reply::Staged);
            }
            if !body
                && let Some(body) = r.body
                && let Ok(attestation) = SignedEnvelope::from_bytes(&raw)
            {
                return Ok(Reply::Introduce(Box::new(trust::Event::Introduce {
                    audience: a,
                    body,
                    attestation,
                    source: Source::Peer(h.peer),
                })));
            }
        }
        offers.suppressed.insert(r.audience, Reason::Protocol);
        Ok(Reply::Suppressed(r.audience))
    }

    pub fn suppressed(&self, peer: DeviceId, a: AudienceId) -> Option<Reason> {
        self.peers
            .get(&peer)?
            .incoming
            .as_ref()?
            .suppressed
            .get(&a)
            .copied()
    }

    pub fn rejected(&mut self, h: Handle, generation: u64, a: AudienceId, reason: Reason) {
        if let Some(offers) = self
            .peers
            .get_mut(&h.peer)
            .and_then(|c| c.incoming.as_mut())
            && generation == offers.generation
            && offers.audiences.contains(&a)
        {
            offers.suppressed.insert(a, reason);
        }
    }

    /// A later commit shows that the store works again. Offers that failed
    /// validation stay suppressed for their generation.
    pub fn retry_local(&mut self) -> bool {
        let mut any = false;
        for offers in self.peers.values_mut().filter_map(|c| c.incoming.as_mut()) {
            let before = offers.suppressed.len();
            offers.suppressed.retain(|_, why| *why != Reason::Local);
            any |= offers.suppressed.len() != before;
        }
        any
    }

    pub fn requested(
        &mut self,
        keeper: &Keeper,
        h: Handle,
        a: AudienceId,
        generation: u64,
    ) -> Result<(), Reason> {
        if let Some(c) = self
            .peers
            .get_mut(&h.peer)
            .filter(|c| keeper.agreed(h) && c.generation == generation)
        {
            if c.outgoing.audiences.binary_search(&a).is_err() {
                return Err(Reason::Protocol);
            }
            // A new request can follow rejection of the body before our
            // witness starts. There is no separate Introduce Ack.
            c.answer = Some(Answer {
                handle: h,
                audience: a,
                body_sent: false,
            });
        }
        Ok(())
    }

    /// Return the body now or the current witness id for a verified read.
    pub fn answer(&self, keeper: &Keeper, trust: &Trust, h: Handle) -> Option<AnswerFrame> {
        let c = self.peers.get(&h.peer)?;
        let answer = c.answer.filter(|r| r.handle == h)?;
        let a = answer.audience;
        if !keeper.agreed(h)
            || Some(c.head) != Head::current(trust)
            || trust.discovery(h.peer, a) != Discovery::Offer
        {
            return None;
        }
        if answer.body_sent {
            Some(AnswerFrame::Witness(a, c.generation, trust.witness(a)?))
        } else {
            Some(AnswerFrame::Body(a, c.generation, trust.body(a)?.clone()))
        }
    }

    pub fn sent_answer(&mut self, h: Handle, frame: &Network) {
        let Some(c) = self.peers.get_mut(&h.peer) else {
            return;
        };
        let Some(r) = &mut c.answer else { return };
        let (a, g, body) = match frame {
            Network::Body(a, g, _) => (*a, *g, true),
            Network::Witness(a, g, _) => (*a, *g, false),
            Network::Link(_)
            | Network::Roster(_)
            | Network::List(_)
            | Network::Request(..)
            | Network::Want(..) => return,
        };
        if r.handle == h && a == r.audience && c.generation == g && body != r.body_sent {
            if body {
                r.body_sent = true;
            } else {
                c.answer = None;
            }
        }
    }

    pub fn recovery(
        &self,
        keeper: &Keeper,
        trust: &Trust,
        pairs: &BTreeMap<(DeviceId, AudienceId), Pair>,
    ) -> Recovery {
        let holders: Vec<_> = keeper
            .routes()
            .into_keys()
            .filter(|&peer| trust.roster().is_blind_peer(peer))
            .collect();
        if holders.is_empty() {
            return Recovery::NoHolder;
        }
        let finished = |peer, a| {
            !trust.recovery_required(a)
                || pairs
                    .get(&(peer, a))
                    .is_some_and(|pair| pair.in_sync(keeper, trust))
        };
        for &peer in &holders {
            let Some(offers) = self
                .peers
                .get(&peer)
                .filter(|c| Some(c.head) == Head::current(trust))
                .and_then(|c| c.incoming.as_ref())
            else {
                return Recovery::Incomplete;
            };
            if !offers.last
                || offers.partial
                || !offers.audiences.iter().all(|&a| finished(peer, a))
            {
                return Recovery::Incomplete;
            }
        }
        if self
            .earlier
            .iter()
            .filter(|(holder, _)| {
                !holders.contains(holder) && trust.roster().is_known_device(**holder)
            })
            .flat_map(|(_, ids)| ids)
            .all(|&a| holders.iter().any(|&peer| finished(peer, a)))
        {
            Recovery::Complete
        } else {
            Recovery::Incomplete
        }
    }
}

#[derive(Debug)]
pub enum AnswerFrame {
    Body(AudienceId, u64, DmBody),
    Witness(AudienceId, u64, EntryHash),
}
