//! A device with little room for records nobody vouches for yet. A writer
//! posts through the hub and is revoked before that device comes back, so
//! what the hub relays is held at its cost and part of it is refused. Room
//! returns with a seal of the hub, or when the writer is active again.
use super::*;
use lalia_core::sync::Waiting;
use lalia_proto::seal::{DOMAIN_HISTORY_SEAL, HistorySealBody, signed_content_len};
use lalia_proto::sync::pair::Stage;
use lalia_proto::wire::decode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cap {
    Records,
    Bytes,
    /// Versions of one event that wait for a seal. A node makes one version
    /// of an event, so only a limit of none is reached here. A sealed one is
    /// stored because it costs nothing. The count up to eight is checked in
    /// the store history.
    Versions,
}

pub(super) const OWNED: [[&str; 5]; 2] = [
    ["N", "limit", "versions", "seal", "stored"],
    ["N", "limit", "versions", "listedAgain", "stored"],
];

#[derive(Clone, Debug)]
pub(super) struct Plan {
    now: i64,
    writer: usize,
    posts: Vec<Room>,
    // Room left over what this device already holds, in one of its rooms.
    room: Room,
    spare: u64,
    cap: Cap,
    // The hub seals at once, with this device offline, or not at all.
    seal: Option<bool>,
    restarts: [bool; 3],
}

pub(super) struct Tight {
    peer: usize,
    signer: u8,
    limits: Limits,
    // An entry admitted before the revocation is never held again.
    admitted: BTreeSet<EntryHash>,
}

pub(super) fn draw(now: i64, tc: &hegel::TestCase) -> Option<Plan> {
    let coin = || tc.draw(gs::booleans());
    if !coin() {
        return None;
    }
    let rooms = |n| SHARED[tc.draw(gs::integers::<usize>().max_value(n))];
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
    let posts: Vec<_> = (0..count).map(|_| rooms(3)).collect();
    Some(Plan {
        now,
        writer: 1 + usize::from(coin()),
        room: posts[tc.draw(gs::integers::<usize>().max_value(count - 1))],
        posts,
        spare: tc.draw(gs::integers::<u64>().max_value(3)),
        cap: [Cap::Records, Cap::Bytes, Cap::Versions]
            [tc.draw(gs::integers::<usize>().max_value(2))],
        seal: coin().then(coin),
        restarts: [coin(), coin(), coin()],
    })
}

fn size(env: &SignedEnvelope) -> u64 {
    u64::try_from(signed_content_len(env)).unwrap()
}

/// Records of one signer that count against the limits of this device.
pub(super) fn charged(n: &Node, a: AudienceId, signer: DeviceId) -> usize {
    let (_, _, rows) = n.inclusion_page(a, 0, 1000).unwrap();
    rows.iter()
        .filter(|row| row.signer == signer)
        .filter(|row| n.record(a, row.key.id()).unwrap().unwrap().charge > 0)
        .count()
}

impl History {
    fn signed(&self, d: u8, r: Room) -> impl Iterator<Item = (EntryHash, &SignedEnvelope)> {
        self.originals.iter().filter_map(move |(&(room, hash), o)| {
            (room == r && o.env.signer == id(d)).then_some((hash, &o.env))
        })
    }

    // What the hub holds and this device does not.
    fn missing(
        &self,
        leaf: usize,
        r: Room,
    ) -> impl Iterator<Item = (&(Room, EntryHash), &share::Original)> {
        self.originals.iter().filter(move |&(&(room, hash), _)| {
            room == r && self.held(0, r, hash) && !self.held(leaf, r, hash)
        })
    }

    fn behind(&self, leaf: usize) -> usize {
        SHARED.map(|r| self.missing(leaf, r).count()).iter().sum()
    }

    // Does an effective seal held by this device name the exact entry?
    fn sealed(&self, i: usize, r: Room, hash: EntryHash) -> bool {
        self.originals.iter().any(|(&(room, seal), o)| {
            room == r
                && o.env.domain == DOMAIN_HISTORY_SEAL
                && self.held(i, r, seal)
                && decode::<HistorySealBody>(&o.env.payload)
                    .unwrap()
                    .sealed_entries
                    .iter()
                    .any(|&(_, id)| id == hash)
        })
    }

    // What this record of the revoked writer costs the device to keep.
    fn cost(&self, tight: &Tight, r: Room, hash: EntryHash, env: &SignedEnvelope) -> u64 {
        let entry = env.domain == lalia_proto::sync_gate::DOMAIN_ENTRY;
        let free = env.domain == trust::DOMAIN_ATTESTATION
            || (entry && (tight.admitted.contains(&hash) || self.sealed(tight.peer, r, hash)));
        if free || self.peers[tight.peer].model.writes(r, tight.signer) {
            0
        } else {
            size(env)
        }
    }

    // Records and bytes held at a cost, unless a saved job has yet to count
    // one of them again.
    fn used(&self, tight: &Tight, r: Room) -> Option<[u64; 2]> {
        let mut used = [0, 0];
        for (hash, env) in self.signed(tight.signer, r) {
            if let Some(row) = self.peers[tight.peer].node.record(r.a(), hash).unwrap() {
                let cost = self.cost(tight, r, hash, env);
                if u64::try_from(row.charge).unwrap() != cost {
                    return None;
                }
                used[0] += u64::from(cost > 0);
                used[1] += cost;
            }
        }
        Some(used)
    }

    // Records it held before the revocation can already pass the limit.
    fn within(&self, before: &[[u64; 2]]) {
        let tight = self.tight.as_ref().unwrap();
        for (r, before) in SHARED.into_iter().zip(before) {
            let used = self.used(tight, r).unwrap();
            assert!(used[0] <= before[0].max(tight.limits.records));
            assert!(used[1] <= before[1].max(tight.limits.bytes));
        }
    }

    // Exactly the relayed records that do not fit may be missing here, and
    // exactly then the hub is remembered as waiting for this signer.
    pub(super) fn refusing(&self, leaf: usize, r: Room) -> bool {
        let missing: Vec<_> = self.missing(leaf, r).collect();
        let Some(tight) = self.tight.as_ref().filter(|t| t.peer == leaf) else {
            return false;
        };
        let waiting = self.peers[leaf].node.waiting(r.a(), None).unwrap();
        if missing.is_empty() || waiting.is_empty() {
            return false;
        }
        let Some(used) = self.used(tight, r) else {
            return false;
        };
        // Room only shrinks during a session. What was refused once cannot
        // fit into what is left at its end.
        let full = missing.iter().all(|&(&(_, hash), o)| {
            let cost = self.cost(tight, r, hash, &o.env);
            o.env.signer == id(tight.signer)
                && cost > 0
                && (used[0] >= tight.limits.records
                    || used[1] + cost > tight.limits.bytes
                    || (o.env.domain == lalia_proto::sync_gate::DOMAIN_ENTRY
                        && tight.limits.per_event == 0))
        });
        let open = [0, leaf].into_iter().all(|j| {
            let remote = id(self.peers[leaf - j].seed);
            self.peers[j].node.inspect_sync(|_, _, _, pairs| {
                pairs.get(&(remote, r.a())).is_some_and(|pair| {
                    matches!(pair.state(), PairState::Open(_, Stage::Push { .. }))
                })
            })
        });
        let [
            Waiting {
                signer,
                peer,
                restart: None,
                ..
            },
        ] = waiting[..]
        else {
            return false;
        };
        full && open && (signer, peer) == (id(tight.signer), id(1))
    }

    // One committed seal covers every admitted entry of the revoked writer
    // that no other effective seal at this device covers.
    pub(super) fn check_seal(&self, i: usize, r: Room, row: &lalia_core::sync::Record) {
        let p = &self.peers[i];
        let env = SignedEnvelope::from_bytes(&row.raw).unwrap();
        let body: HistorySealBody = decode(&env.payload).unwrap();
        assert_eq!((body.network_id, body.audience_id), (network(), r.a()));
        let target = share::device(body.revoked_device);
        assert!(p.model.writes(r, p.seed) && !p.model.writes(r, target));
        let expected: BTreeSet<_> = self
            .signed(target, r)
            .filter_map(|(hash, _)| {
                let saved = p.node.record(r.a(), hash).unwrap()?;
                (saved.status == Status::Admitted && !self.sealed(i, r, hash))
                    .then(|| (saved.event.unwrap(), hash))
            })
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(body.sealed_entries.len(), expected.len());
        assert_eq!(
            body.sealed_entries.into_iter().collect::<BTreeSet<_>>(),
            expected
        );
        assert_eq!(
            (row.signer, row.origin, row.status),
            (id(p.seed), None, Status::Control)
        );
    }

    // The hub has sealed the posts and shared its keys. What this device may
    // read, and the hub can open, no longer waits for a key.
    fn check_keys(&self, leaf: usize) {
        let [hub, p] = [0, leaf].map(|i| &self.peers[i]);
        for r in SHARED {
            if !hub.model.readers(r).eligible.contains(&id(p.seed)) {
                continue;
            }
            for d in self.peers.iter().map(|q| q.seed) {
                for (hash, _) in self.entries_of(d, r) {
                    let [Some(at_hub), Some(here)] =
                        [hub, p].map(|q| q.node.record(r.a(), hash).unwrap())
                    else {
                        continue;
                    };
                    assert!(
                        at_hub.status != Status::Admitted || here.status != Status::Key,
                        "no key for a post in {r:?} by {d}: {hash:?}"
                    );
                }
            }
        }
    }

    fn waiters(&self) -> usize {
        let mut count = 0;
        for (i, p) in self.peers.iter().enumerate() {
            for r in SHARED {
                let waiting = p.node.waiting(r.a(), None).unwrap().len();
                assert!(waiting == 0 || self.tight.as_ref().is_some_and(|t| t.peer == i));
                count += waiting;
            }
        }
        count
    }

    pub(super) async fn only(&mut self, leaf: usize) {
        let cut = Some(self.connect_edge(leaf, false).await);
        if leaf == 1 {
            self.connected = cut;
        } else {
            self.secondary = cut;
        }
    }

    pub(super) async fn cut(&mut self, leaf: usize, t: &mut Trace) {
        let edge = if leaf == 1 {
            &mut self.connected
        } else {
            &mut self.secondary
        };
        let cut = edge.take().unwrap();
        self.disconnect_edge(leaf, cut, t).await;
    }

    async fn restart_offline(&mut self, i: usize) {
        self.peers[i].node.shutdown().await.unwrap();
        self.reopen(i, None).await;
    }
}

pub(super) async fn run(h: &mut History, plan: &Plan, t: &mut Trace, totals: &mut Seen) {
    eprintln!("peer-limits {plan:?}");
    if h.peers.len() == 2 {
        h.add_peer(0, plan.now).await;
        h.settle_edges(&[1, 2], &[]).await;
    }
    let w = plan.writer;
    let x = 3 - w;
    let d = h.peers[w].seed;
    h.disconnect(t).await;
    let held: Vec<_> = h
        .signed(d, plan.room)
        .filter(|(_, env)| env.domain == lalia_proto::sender_keys::DOMAIN_KEY_WRAP)
        .map(|(_, env)| size(env))
        .collect();
    let mut limits = Limits::default();
    match plan.cap {
        Cap::Records => limits.records = u64::try_from(held.len()).unwrap() + plan.spare,
        Cap::Bytes => limits.bytes = held.iter().sum::<u64>() + plan.spare * 400,
        Cap::Versions => limits.per_event = 0,
    }
    h.peers[x].node.shutdown().await.unwrap();
    h.peers[x].limits = limits;
    h.reopen(x, None).await;
    h.tight = Some(Tight {
        peer: x,
        signer: d,
        limits,
        admitted: h
            .posts_of(d)
            .filter(|&(r, hash)| h.held(x, r, hash))
            .map(|(_, hash)| hash)
            .collect(),
    });

    h.only(w).await;
    for &r in &plan.posts {
        h.post(w, r, totals).await;
    }
    h.settle_edges(&[w], &[]).await;
    h.cut(w, t).await;
    h.service(h.head.next().revoke(d)).await;
    while h.step(x).await {}
    assert_eq!(h.waiters(), 0);
    let before = SHARED.map(|r| h.used(h.tight.as_ref().unwrap(), r).unwrap());

    // The hub keeps its seals for later. Whatever arrives now is held.
    h.only(x).await;
    h.settle_edges(&[x], &[0]).await;
    h.within(&before);
    let refused = h.behind(x);
    assert_eq!(refused == 0, h.waiters() == 0);
    totals.many("limits refused", refused);
    let mut up = true;
    if let Some(online) = plan.seal {
        if !online {
            h.cut(x, t).await;
            while h.step(0).await {}
            if plan.restarts[0] {
                h.restart_offline(x).await;
            }
            h.only(x).await;
        }
        h.settle_edges(&[x], &[]).await;
        h.within(&before);
        let sealed = refused - h.behind(x);
        if plan.cap == Cap::Versions && sealed > 0 {
            t.observed("N", "limit", "versions", "seal", "stored");
        }
        totals.many("limits sealed", sealed);
        h.check_keys(x);
    }
    if plan.restarts[1] {
        h.cut(x, t).await;
        up = false;
        h.restart_offline(x).await;
    }
    if up {
        h.cut(x, t).await;
    }
    // Every room is free at once, long before the hub can hear of it.
    let left = h.waiters();
    let behind = h.behind(x);
    eprintln!("peer-limits refused={refused} left={behind}");
    let kind = if d == 2 { Member(2) } else { Approved(1, 1) };
    h.service(h.head.next().with(d, kind)).await;
    assert_eq!(h.waiters(), left);
    for r in SHARED {
        for row in h.peers[x].node.waiting(r.a(), None).unwrap() {
            assert!(row.restart.is_some(), "no room mark in {r:?}");
        }
    }
    if plan.restarts[2] {
        h.restart_offline(x).await;
    }
    totals.many("limits returned", behind);
    h.connect().await;
    h.settle_edges(&[1, 2], &[]).await;
    assert_eq!(h.waiters(), 0);
    if plan.cap == Cap::Versions && behind > 0 {
        t.observed("N", "limit", "versions", "listedAgain", "stored");
    }
    h.tight = None;
    h.check(true);
}

impl History {
    fn posts_of(&self, d: u8) -> impl Iterator<Item = (Room, EntryHash)> {
        SHARED
            .into_iter()
            .flat_map(move |r| self.entries_of(d, r).map(move |(hash, _)| (r, hash)))
    }

    pub(super) fn entries_of(
        &self,
        d: u8,
        r: Room,
    ) -> impl Iterator<Item = (EntryHash, &SignedEnvelope)> {
        self.signed(d, r)
            .filter(|(_, env)| env.domain == lalia_proto::sync_gate::DOMAIN_ENTRY)
    }
}
