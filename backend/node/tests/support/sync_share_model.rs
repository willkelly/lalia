//! The expected side uses fixture identities, original signed inputs and the
//! committed directory. No reducer, store, staged tuples or cursor as inputs.
use super::*;
use lalia_proto::chat::derive_personal_replica_id;
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::roster::{AudienceKind, DeviceKind, DeviceRecord, Role, sign_principal_approval};
use lalia_proto::sender_keys::{PersistedSenderKey, SymmetricKey, seal_key_wrap};
use lalia_proto::trust::{DmBody, Source, Witnessed, sign_attestation};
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
            Direct | Channel | Bridged => p <= 2,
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
            Personal | Channel | Bridged | Home(_) => unreachable!(),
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
    ApprovedLater,
    Reader(u8),
    Blind,
    Bridge,
}
impl Device {
    pub fn member(self) -> Option<u8> {
        match self {
            Member(p) | Approved(p, _) => Some(p),
            ApprovedLater => Some(1),
            Missing | Reader(_) | Blind | Bridge => None,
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
    /// The devices that the record of each person names as first.
    pub first: BTreeMap<u8, Vec<u8>>,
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
            first: BTreeMap::from([(1, vec![W]), (2, vec![2]), (3, vec![3])]),
            guest: false,
        }
    }
    /// As before the list was there: nobody is confirmed.
    pub fn unnamed(mut self) -> Self {
        self.first.clear();
        self
    }
    fn participant(&self, r: Room, p: u8) -> bool {
        let invited = self.guest && r == Channel && p == 4;
        (r.participant(p) || invited) && self.barred != Some((r, p))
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
    /// Whose signature for this device fits.
    fn vouched(&self, d: u8) -> Option<u8> {
        let by = match self.claim(d) {
            Approved(_, by) | Reader(by) => by,
            ApprovedLater => W,
            Missing | Member(_) | Blind | Bridge => return None,
        };
        (by != d && self.claim(by).member() == self.claim(d).owner()).then_some(by)
    }
    /// The first devices of a person that are listed as theirs.
    fn named(&self, person: u8) -> BTreeSet<u8> {
        let named = self.first.get(&person).into_iter().flatten().copied();
        let own = |d: &u8| self.claim(*d).member() == Some(person);
        named.filter(own).collect()
    }
    /// The approver, if every signature up to a named first device fits.
    pub fn approver(&self, d: u8) -> Option<u8> {
        let by = self.vouched(d)?;
        let named = self.named(self.claim(d).owner()?);
        let mut at = Some(by);
        // More steps than devices would be a circle.
        for _ in DEVICES {
            if at.is_some_and(|at| named.contains(&at)) {
                return Some(by);
            }
            at = self.vouched(at?);
        }
        None
    }
    /// A removed device that no first one stands behind any more, as in a
    /// roster of a service that emptied the list. Nothing is wrong with it.
    pub fn over(&self, d: u8) -> bool {
        self.inactive.contains(&d) && self.vouched(d).is_some() && self.approver(d).is_none()
    }
    pub fn kind(&self, d: u8) -> Device {
        match self.claim(d) {
            Reader(_) if self.approver(d).is_none() && !self.over(d) => Missing,
            Approved(p, _) if self.approver(d).is_none() => Member(p),
            ApprovedLater => Approved(1, W),
            other @ (Missing | Member(_) | Approved(..) | Reader(_) | Blind | Bridge) => other,
        }
    }
    pub fn listed(&self, d: u8) -> bool {
        self.kind(d) != Missing
    }
    pub fn active(&self, d: u8) -> bool {
        self.listed(d) && !self.inactive.contains(&d)
    }
    /// Whether nobody had to confirm this one.
    pub fn is_first(&self, d: u8) -> bool {
        let owner = self.kind(d).member();
        owner.is_some_and(|p| self.named(p).contains(&d))
    }
    pub fn signed(&self) -> SignedEnvelope {
        let people = |r| {
            let mut people = vec![1, 2, 4];
            people.retain(|&p| self.participant(r, p));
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
                ApprovedLater => {
                    // It signed in, so it names no approver itself.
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
        for (m, person) in b.members.iter_mut().zip(1..) {
            m.first = self
                .first
                .get(&person)
                .into_iter()
                .flatten()
                .copied()
                .map(id)
                .collect();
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
    /// The order in which the records came.
    n: usize,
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
            Click(..) | Install(_) | Receive(..) | Damage(..) | LoseBody(_) | Share(_)
            | Metadata(_) | Reopen => return None,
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
    /// Seen removed. If one comes back, only a click reaches it.
    pub spent: BTreeSet<u8>,
    /// Approved only after the approver was seen removed.
    pub refused_approvals: BTreeSet<u8>,
    pub seeds: BTreeSet<(Room, u8)>,
    pub clicks: BTreeSet<(Room, u8)>,
    pub clicked_before: BTreeSet<(Room, u8)>,
    pub keys: BTreeMap<(Room, Key), bool>,
    pub written: bool,
    pub saved: BTreeMap<(Room, EntryHash), Saved>,
    pub high: BTreeMap<Room, i64>,
    /// Signers whose charges in this room still have to be counted again.
    pub recounts: BTreeSet<(Room, u8)>,
    /// Signer, and the peer whose record of that signer was refused.
    pub refused: BTreeSet<(Room, u8, u8)>,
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
            refused_approvals: BTreeSet::new(),
            seeds: BTreeSet::new(),
            clicks: BTreeSet::new(),
            clicked_before: BTreeSet::new(),
            keys: BTreeMap::new(),
            written: false,
            saved: BTreeMap::new(),
            high: SCOPES.map(|r| (r, 0)).into(),
            recounts: BTreeSet::new(),
            refused: BTreeSet::new(),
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
            kind @ (Missing | Member(_) | Approved(..) | ApprovedLater | Blind) => kind
                .member()
                .is_some_and(|p| self.head.participant(r, p) && !self.departed(r, d)),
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
    // A full peer refuses a charged wrap, so it spares nobody from sharing.
    pub fn covers(&self, r: Room, w: Wrap) -> bool {
        self.role(r, w.by, w.key, w.to) && !self.distrusted(r, w.by)
    }
    pub fn covering(&self, r: Room) -> impl Iterator<Item = (EntryHash, Wrap)> + '_ {
        self.wraps(r).filter(move |&(_, w)| self.covers(r, w))
    }
    /// No new charged record of a signer is saved before its charges are
    /// counted again. The posts of that signer count too. These histories
    /// receive only wraps, so the scene of two nodes covers the posts.
    pub fn refuses(&self, r: Room, w: Wrap) -> bool {
        self.recounts.contains(&(r, w.by))
            && self.distrusted(r, w.by)
            && !self
                .saved
                .contains_key(&(r, entry_envelope_hash(&w.signed(r))))
    }
    /// Rooms in which this input lets a peer offer refused records again.
    pub fn asks_again(&self, input: &Input, next: &Self) -> BTreeSet<AudienceId> {
        let freed = |r: Room, by: u8| {
            if let Metadata(p) = input {
                (p.kind, p.audience, p.signer) == (JobKind::Recount, Some(r.a()), Some(id(by)))
            } else {
                self.distrusted(r, by) && !next.distrusted(r, by)
            }
        };
        next.refused
            .iter()
            .filter(|&&(r, by, _)| freed(r, by))
            .map(|&(r, ..)| r.a())
            .collect()
    }
    pub fn confirmed(&self) -> BTreeSet<(AudienceId, DeviceId)> {
        self.seeds
            .union(&self.clicks)
            .map(|&(r, d)| (r.a(), id(d)))
            .collect()
    }
    pub fn witnessed(&self) -> Witnessed {
        let ids = |set: &BTreeSet<u8>| set.iter().copied().map(id).collect();
        Witnessed {
            confirmed: self.confirmed(),
            removed: ids(&self.spent),
            refused: ids(&self.refused_approvals),
        }
    }
    /// The first device of a person in this DM, removed or not.
    pub fn first(&self, r: Room, d: u8) -> bool {
        self.head.is_first(d) && self.head.kind(d).member().is_some_and(|p| r.participant(p))
    }
    pub fn book(&self) -> PersistedKeyBook {
        PersistedKeyBook {
            confirmed_private_devices: self.written.then(|| self.confirmed().into_iter().collect()),
            revoked_approvals: self
                .written
                .then(|| self.witnessed().removed.into_iter().collect()),
            refused_approvals: self
                .written
                .then(|| self.witnessed().refused.into_iter().collect()),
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
        // Enumerate every subset of the devices that read or that connect
        // others: a removed one still stands between those it approved.
        let kept = |d| self.seeds.contains(&(r, d)) || self.clicks.contains(&(r, d));
        let mut nodes = readers.clone();
        let mut implications = Vec::new();
        let returned = |d| readers.contains(&d) && self.spent.contains(&d);
        for d in DEVICES {
            if let Some(e) = self.head.approver(d)
                && !self.refused_approvals.contains(&d)
            {
                nodes.extend([d, e]);
                implications.extend([(d, e), (e, d)]);
            }
        }
        implications.retain(|&(_, to)| !returned(to));
        let roots: BTreeSet<_> = nodes
            .iter()
            .copied()
            .filter(|&d| (d == self.local && readers.contains(&d)) || kept(d))
            .collect();
        for (_, w) in self.effective(r) {
            if readers.contains(&w.by) && readers.contains(&w.to) && !self.spent.contains(&w.to) {
                implications.push((w.by, w.to));
            }
        }
        let writes = self.writes(r, self.local);
        let mut answer = oracle::least(nodes, roots, &implications, writes, id);
        let reads: BTreeSet<_> = readers.into_iter().map(id).collect();
        answer.eligible.retain(|d| reads.contains(d));
        answer.waiting.retain(|d| reads.contains(d));
        answer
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
            self.covering(r).map(|(_, w)| w.key.need(w.to)),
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
        let (mut received, mut n) = (now, self.saved.len());
        if let Some(old) = self.saved.get(&(r, i)) {
            if old.damage.is_none() {
                return;
            }
            (received, n) = (old.received, old.n);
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
                n,
                origin,
                seq: Some(*high),
                damage: None,
                charged,
            },
        );
    }
    /// This wrap is for somebody who may not read what comes next. Whom a
    /// friend has confirmed in a private chat is not for this device to say.
    pub fn barred(&self, r: Room, by: u8, to: u8) -> bool {
        let kept = |d| self.seeds.contains(&(r, d)) || self.clicks.contains(&(r, d));
        let waits = r.private() && self.spent.contains(&to) && !kept(to);
        // Nobody waits for a click of their own.
        !self.reads(r, to) || (by == self.local && to != by && waits)
    }
    /// A key does not send once a saved wrap gives it to such a device.
    fn give_up(&mut self, r: Room) {
        let mut barred = BTreeSet::new();
        for w in self.saved.iter().filter(|((a, _), _)| *a == r) {
            let w = w.1.wrap;
            barred.extend(w.filter(|w| self.barred(r, w.by, w.to)).map(|w| w.key));
        }
        for (&(a, k), out) in &mut self.keys {
            if *out && a == r && barred.contains(&k) {
                *out = false;
                self.written = true;
            }
        }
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
                // Of a version that was missed nothing is known.
                if self.hash.is_some() && h.version - self.head.version > 1 {
                    self.written = true;
                    for ((_, k), out) in &mut self.keys {
                        *out &= k.0 != self.local;
                    }
                }
                self.hash = Some(hash);
                for d in DEVICES {
                    if !h.active(d) && (h.listed(d) || self.head.listed(d)) {
                        self.spent.insert(d);
                    }
                    if h.active(d) && !self.head.active(d) && self.spent.contains(&d) {
                        self.seeds.retain(|&(_, s)| s != d);
                        self.clicks.retain(|&(_, s)| s != d);
                    }
                    if self.head.approver(d).is_none()
                        && let Some(e) = h.approver(d)
                        && self.head.listed(e)
                        && !self.head.active(e)
                    {
                        self.refused_approvals.insert(d);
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
                        let back = self.head.active(d) && self.spent.contains(&d);
                        if self.first(r, d) && !back {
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
                    if before.refuses(r, w) {
                        self.refused.insert((r, w.by, peer));
                        continue;
                    }
                    self.save(r, w.by, Some(w), w.signed(r), Some(r.session(peer)), now);
                }
                self.give_up(r);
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
                if p.kind == JobKind::Recount {
                    self.recounts
                        .retain(|&(r, by)| (Some(r.a()), Some(id(by))) != (p.audience, p.signer));
                }
                let mut rows: Vec<_> = self.saved.iter_mut().collect();
                rows.sort_by_key(|(_, s)| s.n);
                for (&(r, _), s) in rows {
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
                        JobKind::Enumerate
                        | JobKind::Recheck
                        | JobKind::Wraps
                        | JobKind::Seals
                        | JobKind::Proof
                        | JobKind::Erase
                        | JobKind::InspectErases
                        | JobKind::Leftovers
                        | JobKind::Share => unreachable!(),
                    }
                }
            }
            Reopen => {}
        }
        if matches!(input, Roster(_) | Join(..) | Depart(_) | LoseBody(_)) {
            let wraps = self.saved.iter().filter(|(_, s)| s.wrap.is_some());
            let changed: Vec<_> = wraps
                .map(|(&(r, _), s)| (r, s.by))
                .filter(|&(r, by)| before.distrusted(r, by) != self.distrusted(r, by))
                .collect();
            self.recounts.extend(changed);
            // Only a peer that still syncs the room can offer it again.
            let mut refused = std::mem::take(&mut self.refused);
            refused.retain(|&(r, _, peer)| self.reads(r, self.local) && self.reads(r, peer));
            self.refused = refused;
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
        self.written |= self.confirmed() != before.confirmed()
            || self.spent != before.spent
            || self.refused_approvals != before.refused_approvals;
    }
}
