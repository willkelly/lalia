//! The expected side uses fixture identities, original signed inputs and the
//! committed directory. No reducer, store, staged tuples or cursor as inputs.
use super::*;
use lalia_proto::chat::derive_personal_replica_id;
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::roster::{AudienceKind, DeviceKind, DeviceRecord, Role, sign_principal_approval};
use lalia_proto::sender_keys::{PersistedSenderKey, SymmetricKey, seal_key_wrap};
use lalia_proto::trust::{DmBody, Source, sign_attestation};
use std::sync::LazyLock;

pub const W: u8 = 1;
pub const FIDO: u8 = 9;
// The last ten slots are used only in the long-chain history.
pub const DEVICES: [u8; 19] = [
    1, 2, 3, 4, 5, 6, 7, 8, FIDO, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
];
pub const SERVICE: u8 = 250;
pub fn network() -> NetworkId {
    NetworkId::from_bytes([67; 32])
}
pub fn id(d: u8) -> DeviceId {
    static IDS: LazyLock<[DeviceId; DEVICES.len()]> = LazyLock::new(|| {
        DEVICES.map(|d| {
            if d == FIDO {
                derive_fido2_reader_device_id(network(), seed_member(1), seed_enc_pub(d))
            } else {
                seed_dev(d)
            }
        })
    });
    IDS[usize::from(d - 1)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Room {
    Direct,
    Group,
    Personal,
    Channel,
    Bridged,
    /// The Personal chat of another member. This device never reads it.
    Home(u8),
}
/// The rooms that the histories draw.
pub const ROOMS: [Room; 5] = [Direct, Group, Personal, Channel, Bridged];
/// The rooms of the store: every member of the roster has a Personal chat.
pub const SCOPES: [Room; 8] = [
    Direct,
    Group,
    Personal,
    Channel,
    Bridged,
    Home(2),
    Home(3),
    Home(4),
];
impl Room {
    pub fn dm(self) -> bool {
        matches!(self, Direct | Group)
    }
    pub fn private(self) -> bool {
        self.dm() || matches!(self, Personal | Home(_))
    }
    fn participant(self, p: u8) -> bool {
        match self {
            Personal => p == 1,
            Home(owner) => p == owner,
            Group => p <= 3,
            _ => p <= 2,
        }
    }
    pub fn body(self) -> DmBody {
        let people = [seed_member(1), seed_member(2)];
        match self {
            Direct => DmBody::direct(network(), people).unwrap(),
            Group => DmBody::group(
                network(),
                vec![people[0], people[1], seed_member(3)],
                [42; 32],
            )
            .unwrap(),
            _ => unreachable!(),
        }
    }
    pub fn a(self) -> AudienceId {
        static IDS: LazyLock<BTreeMap<Room, AudienceId>> = LazyLock::new(|| {
            SCOPES
                .into_iter()
                .map(|r| {
                    (
                        r,
                        match r {
                            Direct | Group => r.body().id(),
                            Personal => derive_personal_replica_id(network(), seed_member(1)),
                            Home(p) => derive_personal_replica_id(network(), seed_member(p)),
                            Channel => seed_aud(1),
                            Bridged => seed_aud(2),
                        },
                    )
                })
                .collect()
        });
        IDS[&self]
    }
    pub fn session(self, peer: u8) -> Session {
        Session {
            peer: id(peer),
            audience: self.a(),
            start: [peer; 16],
            counter: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Missing,
    Member(u8),
    Approved(u8, u8),
    Downgraded,
    Reader(u8),
    Blind,
    Bridge,
}
impl Device {
    pub fn member(self) -> Option<u8> {
        match self {
            Member(p) | Approved(p, _) => Some(p),
            Downgraded => Some(1),
            _ => None,
        }
    }
    pub fn owner(self) -> Option<u8> {
        if matches!(self, Reader(_)) {
            Some(1)
        } else {
            self.member()
        }
    }
}

#[derive(Clone, Debug)]
pub struct Head {
    pub version: u64,
    pub devices: BTreeMap<u8, Device>,
    pub inactive: BTreeSet<u8>,
    /// A person who is not listed in this channel for now.
    pub barred: Option<(Room, u8)>,
    pub order: [u8; DEVICES.len()],
    /// Person 4 is in the Channel, and in no other room.
    pub guest: bool,
}
impl Head {
    pub fn new() -> Self {
        Self {
            version: 1,
            devices: BTreeMap::from([(W, Member(1)), (2, Member(2)), (3, Member(3))]),
            inactive: BTreeSet::new(),
            barred: None,
            order: DEVICES,
            guest: false,
        }
    }
    fn participant(&self, r: Room, p: u8) -> bool {
        r.participant(p) || (self.guest && r == Channel && p == 4)
    }
    pub fn with(mut self, d: u8, kind: Device) -> Self {
        assert!(kind == Missing || (d == FIDO) == matches!(kind, Reader(_)));
        self.devices.insert(d, kind);
        self.inactive.remove(&d);
        self
    }
    pub fn revoke(mut self, d: u8) -> Self {
        self.inactive.insert(d);
        self
    }
    pub fn next(&self) -> Self {
        Self {
            version: self.version + 1,
            ..self.clone()
        }
    }
    pub fn claim(&self, d: u8) -> Device {
        self.devices.get(&d).copied().unwrap_or(Missing)
    }
    pub fn approver(&self, d: u8) -> Option<u8> {
        let by = match self.claim(d) {
            Approved(_, by) | Reader(by) => by,
            _ => return None,
        };
        (by != d && self.claim(by).member() == self.claim(d).owner()).then_some(by)
    }
    pub fn kind(&self, d: u8) -> Device {
        match self.claim(d) {
            Reader(_) if self.approver(d).is_none() => Missing,
            Approved(p, _) if self.approver(d).is_none() => Member(p),
            Downgraded => Member(1),
            other => other,
        }
    }
    pub fn listed(&self, d: u8) -> bool {
        self.kind(d) != Missing
    }
    pub fn active(&self, d: u8) -> bool {
        self.listed(d) && !self.inactive.contains(&d)
    }
    pub fn sole(&self, d: u8) -> bool {
        let Some(owner) = self.kind(d).member() else {
            return false;
        };
        let siblings = DEVICES
            .into_iter()
            .filter(|&s| self.kind(s).member() == Some(owner));
        siblings.clone().all(|s| self.active(s))
            && siblings.filter(|&s| self.approver(s).is_none()).eq([d])
    }
    pub fn signed(&self) -> SignedEnvelope {
        let people = |r| {
            let mut people = vec![1, 2, 4];
            people.retain(|&p| self.participant(r, p) && self.barred != Some((r, p)));
            people
        };
        let mut b = TestRosterBuilder::new(network(), SERVICE)
            .version(self.version)
            .member(1, Role::Founder, true)
            .member(2, Role::Member, true)
            .member(3, Role::Member, true)
            .member(4, Role::Member, true)
            .audience(Channel.a(), AudienceKind::Channel, &people(Channel))
            .audience(Bridged.a(), AudienceKind::Channel, &people(Bridged))
            .audience(Personal.a(), AudienceKind::Personal, &[1]);
        b.audiences[1].bridged = Some(true);
        for d in self.order {
            let active = !self.inactive.contains(&d);
            let approval = |by| {
                sign_principal_approval(
                    &seed_sk(by),
                    network(),
                    seed_member(1),
                    id(d),
                    seed_enc_pub(d),
                )
                .unwrap()
            };
            let kind = match self.claim(d) {
                Missing => continue,
                Member(p) => {
                    b = b.device(d, p, active);
                    continue;
                }
                Approved(p, by) => {
                    b = b.approved_device(d, p, by, active);
                    continue;
                }
                Downgraded => {
                    // The device enrolled without naming the claimed approver.
                    b = b.device(d, 1, active);
                    let DeviceKind::MemberDevice { provenance, .. } =
                        &mut b.devices.last_mut().unwrap().kind
                    else {
                        unreachable!()
                    };
                    *provenance = approval(W);
                    continue;
                }
                Reader(by) => DeviceKind::Fido2Reader {
                    member_id: seed_member(1),
                    enc_key: seed_enc_pub(d),
                    provenance: approval(by),
                },
                Bridge => DeviceKind::BridgeDevice {
                    enc_key: seed_enc_pub(d),
                },
                Blind => DeviceKind::BlindPeer,
            };
            b.devices.push(DeviceRecord {
                device_id: id(d),
                kind,
                active,
            });
        }
        b.sign()
    }
}

// Equal material deliberately gives the same id across senders and rooms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key(pub u8, pub u8);
impl Key {
    pub fn k(self) -> KeyId {
        SymmetricKey::from_bytes([self.1; 32]).key_id()
    }
    pub fn need(self, d: u8) -> Need {
        (id(d), id(self.0), self.k())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wrap {
    pub by: u8,
    pub to: u8,
    pub key: Key,
    pub salt: u16,
}
impl Wrap {
    pub fn new(by: u8, to: u8, key: Key, salt: u8) -> Self {
        Self {
            by,
            to,
            key,
            salt: u16::from(salt),
        }
    }
    pub fn signed(self, r: Room) -> SignedEnvelope {
        assert_ne!(self.by, FIDO);
        let key = SymmetricKey::from_bytes([self.key.1; 32]);
        // Preserve every original fixture while allowing more than K
        // distinct ids from the same signer for a single tuple.
        let [lo, hi] = self.salt.to_le_bytes();
        let mut seed = [lo; 32];
        if hi != 0 {
            seed[1] = hi;
            seed[2] = !lo;
        }
        seal_key_wrap(
            &seed_sk(self.by),
            network(),
            r.a(),
            id(self.key.0),
            key.key_id(),
            &key,
            id(self.to),
            seed_enc_pub(self.to),
            seed,
        )
        .unwrap()
    }
}
#[derive(Clone)]
pub struct Saved {
    pub env: SignedEnvelope,
    pub by: u8,
    pub wrap: Option<Wrap>,
    pub received: i64,
    pub origin: Option<Session>,
    pub seq: Option<i64>,
    pub damage: Option<[u8; 32]>,
    pub charged: bool,
}

#[derive(Clone, Debug)]
pub enum Input {
    Roster(Head),
    Join(Room, u8),
    Depart(u8),
    Click(Room, u8),
    Install(Vec<(Room, Key, bool)>),
    Receive(Room, Vec<Wrap>, u8),
    Damage(Room, Wrap),
    LoseBody(Room),
    Share(Room),
    Metadata(Position),
    Reopen,
}
impl Input {
    pub fn event(&self) -> Option<Event> {
        Some(match self {
            Roster(h) => Event::Roster(h.signed()),
            Join(r, by) => Event::Introduce {
                audience: r.a(),
                body: r.body(),
                attestation: sign_attestation(&seed_sk(*by), r.a()).unwrap(),
                source: if *by == W {
                    Source::Local
                } else {
                    Source::Peer(id(*by))
                },
            },
            Depart(by) => Event::DmControl {
                audience: Group.a(),
                envelope: signed_left(*by, Group.a(), 2, None),
            },
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub struct Model {
    pub local: u8,
    pub head: Head,
    pub hash: Option<[u8; 32]>,
    pub dormant: BTreeSet<Room>,
    pub witnesses: BTreeSet<(Room, u8)>,
    pub left: Option<u8>,
    // The person named by that signed departure.
    pub leaver: u8,
    pub spent: BTreeSet<u8>,
    pub seeds: BTreeSet<(Room, u8)>,
    pub clicks: BTreeSet<(Room, u8)>,
    pub clicked_before: BTreeSet<(Room, u8)>,
    pub keys: BTreeMap<(Room, Key), bool>,
    pub written: bool,
    pub saved: BTreeMap<(Room, EntryHash), Saved>,
    pub high: BTreeMap<Room, i64>,
}
impl Model {
    pub fn empty() -> Self {
        Self {
            local: W,
            head: Head {
                version: 0,
                devices: BTreeMap::new(),
                ..Head::new()
            },
            hash: None,
            witnesses: BTreeSet::new(),
            dormant: BTreeSet::new(),
            left: None,
            leaver: 2,
            spent: BTreeSet::new(),
            seeds: BTreeSet::new(),
            clicks: BTreeSet::new(),
            clicked_before: BTreeSet::new(),
            keys: BTreeMap::new(),
            written: false,
            saved: BTreeMap::new(),
            high: SCOPES.map(|r| (r, 0)).into(),
        }
    }
    pub fn established(&self, r: Room) -> bool {
        self.witnesses.iter().any(|&(a, _)| a == r)
    }
    pub fn available(&self, r: Room) -> bool {
        if !r.dm() {
            return self.hash.is_some();
        }
        !self.dormant.contains(&r)
            && self.witnesses.iter().any(|&(a, d)| {
                a == r
                    && self
                        .head
                        .kind(d)
                        .member()
                        .is_some_and(|p| self.head.participant(r, p))
            })
    }
    pub fn reads(&self, r: Room, d: u8) -> bool {
        if !self.available(r) || !self.head.active(d) {
            return false;
        }
        match self.head.kind(d) {
            Bridge => r == Bridged,
            Reader(_) => r.dm(),
            kind => kind.member().is_some_and(|p| {
                self.head.participant(r, p)
                    && self.head.barred != Some((r, p))
                    && !self.departed(r, d)
            }),
        }
    }
    pub fn departed(&self, r: Room, d: u8) -> bool {
        r == Group
            && self.head.kind(d).member() == Some(self.leaver)
            && self
                .left
                .is_some_and(|s| self.head.kind(s).member() == Some(self.leaver))
    }
    pub fn writes(&self, r: Room, d: u8) -> bool {
        self.reads(r, d) && d != FIDO
    }
    // Its wraps are charged. In a DM that takes a revoked device, not just
    // a departure.
    pub fn distrusted(&self, r: Room, by: u8) -> bool {
        if !r.dm() {
            return !self.writes(r, by);
        }
        let participant = |d| {
            self.head
                .kind(d)
                .member()
                .is_some_and(|p| self.head.participant(r, p))
        };
        !self.established(r)
            || self.dormant.contains(&r)
            || !self.head.active(by)
            || !participant(by)
    }
    pub fn role(&self, r: Room, by: u8, key: Key, to: u8) -> bool {
        if !self.available(r) {
            return false;
        }
        let member = |d| {
            self.head
                .kind(d)
                .member()
                .is_some_and(|p| self.head.participant(r, p))
        };
        let recipient = self
            .head
            .kind(to)
            .owner()
            .is_some_and(|p| self.head.participant(r, p));
        match r {
            Group | Direct => member(by) && member(key.0) && recipient,
            Personal | Home(_) => {
                member(by)
                    && self
                        .head
                        .kind(key.0)
                        .owner()
                        .is_none_or(|p| self.head.participant(r, p))
                    && recipient
            }
            Channel | Bridged => {
                self.head.kind(by) == Bridge
                    || (self.head.kind(by).member().is_some()
                        && (member(by) || !self.head.active(by)))
            }
        }
    }
    pub fn wraps(&self, r: Room) -> impl Iterator<Item = (EntryHash, Wrap)> + '_ {
        self.saved
            .iter()
            .filter_map(move |(&(a, i), s)| (a == r && s.damage.is_none()).then_some((i, s.wrap?)))
    }
    pub fn effective(&self, r: Room) -> impl Iterator<Item = (EntryHash, Wrap)> + '_ {
        self.wraps(r)
            .filter(move |(_, w)| self.role(r, w.by, w.key, w.to))
    }
    pub fn confirmed(&self) -> BTreeSet<(AudienceId, DeviceId)> {
        self.seeds
            .union(&self.clicks)
            .map(|&(r, d)| (r.a(), id(d)))
            .collect()
    }
    pub fn revoked(&self) -> BTreeSet<DeviceId> {
        self.spent.iter().copied().map(id).collect()
    }
    pub fn book(&self) -> PersistedKeyBook {
        PersistedKeyBook {
            confirmed_private_devices: self.written.then(|| self.confirmed().into_iter().collect()),
            revoked_approvals: self.written.then(|| self.revoked().into_iter().collect()),
            keys: self
                .keys
                .iter()
                .map(|(&(r, k), &out)| PersistedSenderKey {
                    audience_id: r.a(),
                    sender_device: id(k.0),
                    key_id: k.k(),
                    key_bytes: [k.1; 32].into(),
                    is_outbound: out,
                })
                .collect(),
        }
    }
    pub fn readers(&self, r: Room) -> Readers {
        let readers: BTreeSet<_> = DEVICES.into_iter().filter(|&d| self.reads(r, d)).collect();
        if !r.private() {
            return Readers {
                eligible: readers.into_iter().map(id).collect(),
                waiting: BTreeSet::new(),
            };
        }
        // Enumerate every subset of reading devices. Nonreaders have no
        // outgoing implications here: all approvals in each private room
        // connect siblings with the same membership and departure status.
        let roots: BTreeSet<_> = readers
            .iter()
            .copied()
            .filter(|&d| {
                d == self.local || self.seeds.contains(&(r, d)) || self.clicks.contains(&(r, d))
            })
            .collect();
        let mut implications = Vec::new();
        for &d in &readers {
            if let Some(e) = self.head.approver(d)
                && readers.contains(&e)
                && !self.spent.contains(&d)
                && !self.spent.contains(&e)
            {
                implications.extend([(d, e), (e, d)]);
            }
        }
        for (_, w) in self.effective(r) {
            if readers.contains(&w.by) && readers.contains(&w.to) && !self.spent.contains(&w.to) {
                implications.push((w.by, w.to));
            }
        }
        oracle::least(
            readers,
            roots,
            &implications,
            self.writes(r, self.local),
            id,
        )
    }
    pub fn owed(&self, r: Room) -> BTreeMap<Need, (u8, Key)> {
        let eligible = self.readers(r).eligible;
        oracle::owed(
            self.writes(r, self.local),
            DEVICES.into_iter().filter(|&d| eligible.contains(&id(d))),
            self.keys.keys().filter_map(|&(a, k)| (a == r).then_some(k)),
            |k| self.head.listed(k.0),
            |k, d| self.role(r, self.local, k, d),
            Key::need,
            self.effective(r).map(|(_, w)| w.key.need(w.to)),
        )
    }
    pub fn confirmation(&self, r: Room, d: u8) -> Confirmation {
        if !r.private() || !self.writes(r, self.local) || !self.reads(r, d) {
            Confirmation::Refused
        } else if self.readers(r).eligible.contains(&id(d)) {
            Confirmation::AlreadyReached
        } else {
            Confirmation::Saved
        }
    }
    pub(super) fn save(
        &mut self,
        r: Room,
        by: u8,
        wrap: Option<Wrap>,
        env: SignedEnvelope,
        origin: Option<Session>,
        now: i64,
    ) {
        let i = entry_envelope_hash(&env);
        let mut received = now;
        if let Some(old) = self.saved.get(&(r, i)) {
            if old.damage.is_none() {
                return;
            }
            received = old.received;
        }
        let charged = wrap.is_some() && self.distrusted(r, by);
        let high = self.high.get_mut(&r).unwrap();
        *high += 1;
        self.saved.insert(
            (r, i),
            Saved {
                env,
                by,
                wrap,
                received,
                origin,
                seq: Some(*high),
                damage: None,
                charged,
            },
        );
    }
    pub fn apply(&mut self, input: &Input, event: Option<&Event>, outputs: &[Wrap], now: i64) {
        let before = self.clone();
        match *input {
            Roster(ref h) => {
                let Some(Event::Roster(env)) = event else {
                    unreachable!()
                };
                let hash = *blake3::hash(&env.payload).as_bytes();
                if h.version < self.head.version
                    || (h.version == self.head.version && self.hash <= Some(hash))
                {
                    return;
                }
                self.hash = Some(hash);
                for d in DEVICES {
                    if !h.active(d) && (h.listed(d) || self.head.listed(d)) {
                        self.spent.insert(d);
                        self.seeds.retain(|&(_, s)| s != d);
                        self.clicks.retain(|&(_, s)| s != d);
                    }
                }
                self.head = h.clone();
            }
            Join(r, by) => {
                let Some(Event::Introduce { attestation, .. }) = event else {
                    unreachable!()
                };
                let first = !self.established(r);
                self.dormant.remove(&r);
                self.witnesses.insert((r, by));
                assert!(self.available(r));
                if first {
                    for d in DEVICES {
                        if self.reads(r, d) && self.head.sole(d) && !self.spent.contains(&d) {
                            self.seeds.insert((r, d));
                        }
                    }
                }
                self.save(r, by, None, attestation.clone(), None, now);
            }
            Depart(by) => {
                let Some(Event::DmControl { envelope, .. }) = event else {
                    unreachable!()
                };
                self.left = Some(by);
                self.save(
                    Group,
                    by,
                    None,
                    envelope.clone(),
                    Some(Group.session(by)),
                    now,
                );
            }
            Click(r, d) => {
                if self.confirmation(r, d) == Confirmation::Saved {
                    assert!(self.clicks.insert((r, d)));
                    self.clicked_before.insert((r, d));
                }
            }
            Install(ref keys) => {
                for &(r, k, out) in keys {
                    self.keys.entry((r, k)).or_insert(out);
                }
                self.written = true;
            }
            Receive(r, ref batch, peer) => {
                for &w in batch {
                    self.save(r, w.by, Some(w), w.signed(r), Some(r.session(peer)), now);
                }
            }
            Share(r) => {
                for &w in outputs {
                    self.save(r, self.local, Some(w), w.signed(r), None, now);
                }
            }
            LoseBody(r) => {
                assert!(self.established(r) && self.dormant.insert(r));
            }
            Damage(r, w) => {
                let row = self
                    .saved
                    .get_mut(&(r, entry_envelope_hash(&w.signed(r))))
                    .unwrap();
                row.damage = Some(*blake3::hash(row.env.as_bytes()).as_bytes());
                row.seq = None;
                row.origin = None;
            }
            Metadata(ref p) => {
                for (&(r, _), s) in &mut self.saved {
                    if Some(r.a()) != p.audience || Some(id(s.by)) != p.signer {
                        continue;
                    }
                    match p.kind {
                        JobKind::Recount => {
                            s.charged = s.wrap.is_some() && before.distrusted(r, s.by)
                        }
                        JobKind::Inclusion => {
                            if !self.head.listed(s.by) || s.damage.is_some() {
                                s.seq = None;
                                s.origin = None;
                            } else if s.seq.is_none() {
                                let high = self.high.get_mut(&r).unwrap();
                                *high += 1;
                                s.seq = Some(*high);
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
            Reopen => {}
        }
        if matches!(input, Roster(_) | Join(..) | Depart(_) | LoseBody(_)) {
            for r in SCOPES {
                if DEVICES
                    .into_iter()
                    .any(|d| before.reads(r, d) && !self.reads(r, d))
                {
                    self.written = true;
                    for (&(a, k), out) in &mut self.keys {
                        if a == r && k.0 == self.local {
                            *out = false;
                        }
                    }
                }
            }
        }
        self.written |= self.confirmed() != before.confirmed() || self.spent != before.spent;
    }
}
