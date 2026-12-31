//! Wait for the next step of any of several nodes. Their own signal covers
//! all that a wait here looks at, so one that never comes is a lost step.
use super::*;
use lalia_node::sync::Observation;
use lalia_proto::sync::Network;
use lalia_proto::sync::pair::{Demand, Pair};
use std::task::Poll;
use tokio::sync::watch::Receiver;

type Wants = BTreeMap<(DeviceId, AudienceId), (Handle, u64)>;

#[derive(Default)]
struct Seen {
    written: Wants,
    read: Wants,
}

/// The last Want that a node wrote and read for each pair.
#[derive(Clone, Default)]
pub(super) struct Asks(Arc<Mutex<Seen>>);

impl Asks {
    pub(super) fn record(&self, fact: &Observation<'_>) {
        let mut seen = self.0.lock().unwrap();
        if let Observation::NetworkWrite(h, Network::Want(a, g), _, Poll::Ready(Ok(_))) = fact {
            seen.written.insert((h.peer, *a), (*h, *g));
        }
        if let Observation::Input(h, Network::Want(a, g)) = fact {
            seen.read.insert((h.peer, *a), (*h, *g));
        }
    }
}

/// One node of a pair and what its observer has seen.
#[derive(Clone, Copy)]
pub(super) struct End<'a>(pub(super) &'a Node, pub(super) &'a Asks);

impl End<'_> {
    fn agreed(self, last: Option<(Handle, u64)>) -> Option<u64> {
        last.filter(|&(h, _)| self.0.inspect_sync(|keeper, _, _, _| keeper.agreed(h)))
            .map(|(_, g)| g)
    }

    /// No Want of the other end is on its way to this one. A low device drops
    /// a Want for a DM that it does not know yet, and opens by itself later.
    /// Then only the observer has seen it.
    pub(super) fn read_all(self, other: End<'_>, a: AudienceId) -> bool {
        let [me, peer] = [self.0, other.0].map(Node::device_id);
        let written = other.1.0.lock().unwrap().written.get(&(me, a)).copied();
        let read = self.1.0.lock().unwrap().read.get(&(peer, a)).copied();
        let Some(g) = other.agreed(written) else {
            return true;
        };
        let wanted = self.pair(other, a, |pair| match pair.demand() {
            Demand::Low { wanted, .. } => *wanted,
            Demand::High { .. } => 0,
        });
        Some(g) <= self.agreed(read).max(wanted)
    }

    fn pair<T>(self, other: End<'_>, a: AudienceId, f: impl FnOnce(&Pair) -> T) -> Option<T> {
        let key = (other.0.device_id(), a);
        self.0.inspect_sync(|_, _, _, pairs| pairs.get(&key).map(f))
    }

    /// No Want is due or on its way that could still replace the session.
    /// Ask what is due first: an Open can clear that while the Want is on its
    /// way, but by then the Want is recorded as written.
    pub(super) fn heard(self, other: End<'_>, a: AudienceId) -> bool {
        let due = |pair: &Pair| matches!(pair.demand(), Demand::High { pending: true, .. });
        self.pair(other, a, due) == Some(false)
            && other.pair(self, a, due) != Some(true)
            && self.read_all(other, a)
    }

    /// A due Want of this end is at least written.
    fn asked(self, other: End<'_>, a: AudienceId) -> bool {
        let peer = other.0.device_id();
        self.0
            .inspect_sync(|_, trust, _, _| trust.session(peer, a) == SyncScope::None)
            || self
                .pair(other, a, |pair| match pair.demand() {
                    Demand::High { pending, sent, .. } => !pending || !sent.is_empty(),
                    Demand::Low { .. } => true,
                })
                .unwrap_or(false)
    }

    /// Wait until both ends know what the other one asks for in all rooms. A
    /// session that opens later is not replaced by a Want of this contact.
    pub(super) async fn know_wants(self, other: End<'_>, nodes: [&Arc<Node>; 2]) {
        let mut moves = Moves::new(nodes);
        loop {
            moves.seen();
            if ROOMS.into_iter().map(Room::a).all(|a| {
                [(self, other), (other, self)]
                    .into_iter()
                    .all(|(p, q)| p.asked(q, a) && q.read_all(p, a))
            }) {
                return;
            }
            moves.changed().await;
        }
    }

    /// This end is in sync and stays so by itself.
    pub(super) fn settled(self, other: End<'_>, a: AudienceId) -> bool {
        self.heard(other, a)
            && self.0.inspect_sync(|keeper, trust, _, pairs| {
                pairs[&(other.0.device_id(), a)].in_sync(keeper, trust)
            })
    }
}

/// Changes of several devices, seen from their own signals. It keeps no device
/// open. Waiting for one that has closed panics.
pub(super) struct Moves<T = ()>(Vec<Receiver<T>>);

impl Moves {
    pub(super) fn new<'a>(nodes: impl IntoIterator<Item = &'a Arc<Node>>) -> Self {
        let watch = |n: &Arc<Node>| n.watch_progress().unwrap();
        Self(nodes.into_iter().map(watch).collect())
    }
}

impl Moves<u64> {
    /// Of what they have saved, and of their files.
    pub(super) fn saved<'a>(peers: impl IntoIterator<Item = &'a Peer>) -> Self {
        let of = |p: &Peer| [p.node.watch_files(), p.node.watch_state()];
        Self(peers.into_iter().flat_map(of).collect())
    }

    pub(super) fn revisions(&self) -> Vec<u64> {
        self.0.iter().map(|w| *w.borrow()).collect()
    }
}

impl<T> Moves<T> {
    /// Call it before looking at the nodes.
    pub(super) fn seen(&mut self) {
        for watch in &mut self.0 {
            watch.borrow_and_update();
        }
    }

    pub(super) fn moved(&self) -> bool {
        self.0.iter().any(|w| w.has_changed().unwrap())
    }

    pub(super) async fn changed(&mut self) {
        let mut waits: Vec<_> = self.0.iter_mut().map(|w| Box::pin(w.changed())).collect();
        let any = std::future::poll_fn(|cx| {
            let ready = waits.iter_mut().find_map(|w| match w.as_mut().poll(cx) {
                Poll::Ready(result) => Some(result),
                Poll::Pending => None,
            });
            ready.map_or(Poll::Pending, Poll::Ready)
        });
        any.await.unwrap();
    }
}
