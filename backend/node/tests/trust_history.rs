//! P-E: a directory and the original, ordered observations. Recompute each
//! answer from those observations; never consult the reducer to make a draw.
#[path = "../../test_common.rs"]
mod test_common;

use hegel::{TestCase, generators as gs};
use lalia_contract::{CommandActor, CommandContext, DecideResult, EventKey, FeatureDef};
use lalia_features::{ChatCommand, ChatFeature};
use lalia_proto::chat::{author_of, derive_personal_replica_id};
use lalia_proto::dm::{derive_direct_dm_id, derive_fido2_reader_device_id, derive_group_dm_id};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, KeyId, NetworkId, Nonce};
use lalia_proto::origin::{Changing, Fixed, Origin};
use lalia_proto::roster::{
    AudienceKind, DeviceKind, DeviceRecord, Role, RosterEffect, sign_principal_approval,
};
use lalia_proto::seal::{
    DOMAIN_HISTORY_SEAL, HistorySealBody, entry_envelope_hash, sign_history_seal,
};
use lalia_proto::sender_keys::{DOMAIN_KEY_WRAP, KeyWrapBody};
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
use lalia_proto::trust::{
    self, Change, Charge, DOMAIN_ATTESTATION, DOMAIN_LEFT, Discovery, DmBody, Eligibility,
    EntryFacts, Event, Hold, Left, Retain, Rights, Source, SyncScope, Trust, TrustError,
};
use lalia_proto::wire::{SignedEnvelope, verify_domain};
use std::collections::{BTreeMap, BTreeSet};
use test_common::{
    TestRosterBuilder, seed_aud, seed_dev, seed_enc_pub, seed_event, seed_member, seed_sk,
    signed_left,
};

const SERVICE: u8 = 250;
const MOVING: u8 = 4;
const FIDO: u8 = 8;
const DEVICES: [u8; 9] = [1, 2, 3, MOVING, 5, 6, 7, FIDO, 9];

// Every answer a store can give about a hash it has not admitted.
const FACTS: [EntryFacts; 4] = {
    const fn facts(covered: bool, key_available: bool) -> EntryFacts {
        EntryFacts {
            admitted_here: false,
            covered,
            key_available,
        }
    }
    [
        facts(false, false),
        facts(false, true),
        facts(true, false),
        facts(true, true),
    ]
};

fn network() -> NetworkId {
    NetworkId::from_bytes([81; 32])
}

fn device(d: u8) -> DeviceId {
    // The reader id is not the public signing key of a test device.
    static IDS: std::sync::LazyLock<[DeviceId; 9]> = std::sync::LazyLock::new(|| {
        DEVICES.map(|i| {
            if i == FIDO {
                derive_fido2_reader_device_id(network(), seed_member(2), seed_enc_pub(i))
            } else {
                seed_dev(i)
            }
        })
    });
    IDS[usize::from(d - 1)]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Member(u8),
    Reader(u8),
    Holder,
    Bridge,
    Future,
    Missing,
}

#[derive(Clone, Copy, Debug)]
struct Directory {
    moving: Kind,
    revoked: bool,
    bridged: bool,
    /// No device of the second person is confirmed: all are logins.
    logins: bool,
}

impl Directory {
    fn kind(self, d: u8) -> Kind {
        match d {
            1..=3 => Kind::Member(d),
            MOVING => self.moving,
            5 => Kind::Holder,
            6 => Kind::Bridge,
            7 => Kind::Future,
            // It needs the approval of a confirmed device.
            FIDO if self.logins => Kind::Missing,
            FIDO => Kind::Reader(2),
            9 => Kind::Member(2),
            _ => unreachable!(),
        }
    }

    fn active(self, d: u8) -> bool {
        !matches!(self.kind(d), Kind::Future | Kind::Missing) && !(d == MOVING && self.revoked)
    }

    fn listed(self) -> BTreeSet<DeviceId> {
        DEVICES
            .into_iter()
            .filter(|&d| self.kind(d) != Kind::Missing)
            .map(device)
            .collect()
    }

    fn sign(self, version: u64, nonce: [u8; 32]) -> SignedEnvelope {
        let mut b = TestRosterBuilder::new(network(), SERVICE)
            .version(version)
            .member(1, Role::Founder, true)
            .member(2, Role::Member, true)
            .member(3, Role::Member, true);
        for d in DEVICES {
            let kind = match self.kind(d) {
                Kind::Missing => continue,
                Kind::Member(p) => {
                    b = b.device(d, p, self.active(d));
                    continue;
                }
                Kind::Reader(p) => DeviceKind::Fido2Reader {
                    member_id: seed_member(p),
                    enc_key: seed_enc_pub(d),
                    provenance: sign_principal_approval(
                        &seed_sk(p),
                        network(),
                        seed_member(p),
                        device(d),
                        seed_enc_pub(d),
                    )
                    .unwrap(),
                },
                Kind::Holder => DeviceKind::BlindPeer,
                Kind::Bridge => DeviceKind::BridgeDevice {
                    enc_key: seed_enc_pub(d),
                },
                Kind::Future => DeviceKind::Unknown(67),
            };
            b.devices.push(DeviceRecord {
                device_id: device(d),
                kind,
                active: d != MOVING || !self.revoked,
            });
        }
        // A conflicting roster DM must not supply a witness or override a left.
        b = b
            .audience(seed_aud(1), AudienceKind::Channel, &[1, 2])
            .audience(
                derive_personal_replica_id(network(), seed_member(2)),
                AudienceKind::Personal,
                &[2],
            )
            .group_dm(nonce, &[1, 2], &[1]);
        b.audiences[0].bridged = Some(self.bridged);
        if self.logins {
            b.members[1].first.clear();
        }
        b.sign()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Room {
    Channel,
    Personal,
    Direct,
    Group,
}

const ROOMS: [Room; 4] = [Room::Channel, Room::Personal, Room::Direct, Room::Group];

impl Room {
    fn id(self, nonce: [u8; 32]) -> AudienceId {
        let [a, b] = [seed_member(1), seed_member(2)];
        match self {
            Self::Channel => seed_aud(1),
            Self::Personal => derive_personal_replica_id(network(), b),
            Self::Direct => derive_direct_dm_id(network(), a, b),
            Self::Group => derive_group_dm_id(network(), nonce, &[a, b]),
        }
    }

    fn dm(self) -> bool {
        matches!(self, Self::Direct | Self::Group)
    }
}

// Keep all observed records. A slot remembers the end of the log when
// its winner was damaged. Only later arrivals can supply a replacement.
type Slot = (Room, u8, Option<u8>);

#[derive(Clone)]
struct Stored {
    room: Room,
    signer: u8,
    left: Option<u8>,
    envelope: SignedEnvelope,
}

impl Stored {
    fn slot(&self) -> Slot {
        (self.room, self.signer, self.left)
    }

    fn id(&self) -> EntryHash {
        entry_envelope_hash(&self.envelope)
    }

    fn with_outer_field(mut self) -> Self {
        let id = self.id();
        let mut raw = self.envelope.as_bytes().to_vec();
        assert!((0xa0..0xb7).contains(&raw[0]));
        raw[0] += 1;
        raw.extend([23, 1]);
        self.envelope = SignedEnvelope::from_bytes(&raw).unwrap();
        assert_eq!(self.envelope.as_bytes(), raw);
        assert_eq!(self.id(), id);
        self
    }
}

struct Model {
    nonce: [u8; 32],
    directory: Directory,
    log: Vec<Stored>,
    damaged_at: BTreeMap<Slot, usize>,
    // Recomputed from all observations after every membership change.
    intact: BTreeMap<Slot, usize>,
}

impl Model {
    fn rescan(&mut self) {
        let mut rows: Vec<_> = self
            .log
            .iter()
            .enumerate()
            .filter(|(i, r)| *i >= self.damaged_at.get(&r.slot()).copied().unwrap_or(0))
            .map(|(i, r)| (r.slot(), r.id(), i))
            .collect();
        rows.sort_unstable();
        rows.dedup_by_key(|(slot, _, _)| *slot);
        self.intact = rows.into_iter().map(|(slot, _, i)| (slot, i)).collect();
    }

    fn winner(&self, slot: Slot) -> Option<&Stored> {
        self.intact.get(&slot).map(|&i| &self.log[i])
    }

    fn winners(&self, room: Room) -> impl Iterator<Item = &Stored> {
        self.intact
            .values()
            .map(|&i| &self.log[i])
            .filter(move |r| r.room == room)
    }

    fn marks(&self, room: Room) -> impl Iterator<Item = (u8, u8)> {
        self.damaged_at
            .keys()
            .filter(move |slot| slot.0 == room && !self.intact.contains_key(slot))
            .filter_map(|&(_, signer, person)| Some((signer, person?)))
    }

    fn effective(&self, r: &Stored) -> bool {
        match self.directory.kind(r.signer) {
            Kind::Member(p @ (1 | 2)) => r.left.is_none_or(|person| person == p),
            _ => false,
        }
    }

    fn known(&self, room: Room) -> bool {
        !room.dm()
            || self
                .winners(room)
                .any(|r| r.left.is_none() && self.effective(r))
    }

    fn departed(&self, room: Room, d: u8) -> bool {
        let (Kind::Member(p) | Kind::Reader(p)) = self.directory.kind(d) else {
            return false;
        };
        let marked = self
            .marks(room)
            .any(|(s, owner)| owner == p && self.directory.kind(s) == Kind::Member(p));
        marked
            || self
                .winners(room)
                .any(|r| r.left == Some(p) && self.effective(r))
    }

    fn rights(&self, room: Room, d: u8) -> Rights {
        use Kind::*;
        use Room::*;
        use SyncScope::{Controls, Full, None};
        if !self.directory.active(d) || !self.known(room) {
            return Rights::default();
        }
        let departed = self.departed(room, d);
        let (reads, writes, syncs) = match (room, self.directory.kind(d)) {
            (_, Holder) => (false, false, Full),
            (Channel, Bridge) if self.directory.bridged => (true, true, Full),
            (Channel, Member(1 | 2)) | (Personal, Member(2)) => (true, true, Full),
            (Direct | Group, Member(1 | 2)) if departed => (false, false, Controls),
            (Direct | Group, Member(1 | 2)) => (true, true, Full),
            (Direct | Group, Reader(1 | 2)) if !departed => (true, false, None),
            _ => (false, false, None),
        };
        Rights {
            reads,
            writes,
            syncs,
        }
    }

    fn session(&self, room: Room, local: u8, peer: u8) -> SyncScope {
        use SyncScope::*;
        if local == peer {
            return None;
        }
        match (
            self.rights(room, local).syncs,
            self.rights(room, peer).syncs,
        ) {
            (None, _) | (_, None) => None,
            (Full, Full) => Full,
            _ => Controls,
        }
    }

    fn discovery(&self, room: Room, local: u8, peer: u8) -> Discovery {
        if local == peer || !room.dm() || !self.log.iter().any(|r| r.room == room) {
            return Discovery::Omit;
        }
        if self.session(room, local, peer) != SyncScope::None {
            return Discovery::Offer;
        }
        let participant = |d| matches!(self.directory.kind(d), Kind::Member(1 | 2));
        if !self.known(room)
            && self.directory.active(local)
            && self.directory.active(peer)
            && (participant(local) || self.directory.kind(local) == Kind::Holder)
            && participant(peer)
        {
            Discovery::Partial
        } else {
            Discovery::Omit
        }
    }

    fn seal(&self, room: Room, by: u8, target: u8) -> bool {
        let Kind::Member(p) = self.directory.kind(by) else {
            return false;
        };
        if by == target || !self.directory.active(by) {
            return false;
        }
        // Of each person the device with the same number is the confirmed one,
        // all others are logins. A login can only stand in for its own person.
        let sure = |d| d != 2 || !self.directory.logins;
        let vouches = |q| by == p && sure(by) || p == q && !sure(q);
        match (room, self.directory.kind(target)) {
            (Room::Channel, Kind::Bridge | Kind::Member(_)) if by == 1 => true,
            (Room::Channel | Room::Personal, Kind::Member(q)) => {
                p == q && self.rights(room, by).reads && vouches(q)
            }
            // The seal of a departed person still counts.
            (Room::Direct | Room::Group, Kind::Member(q @ (1 | 2))) => {
                self.known(room) && !self.distrusted(room, by) && vouches(q)
            }
            _ => false,
        }
    }

    // A signature that needs a seal to count: in a DM only a revoked device,
    // or somebody who was never a participant.
    fn distrusted(&self, room: Room, by: u8) -> bool {
        if room.dm() {
            let participant = matches!(self.directory.kind(by), Kind::Member(1 | 2));
            !(self.saved(room) && participant && self.directory.active(by))
        } else {
            !self.rights(room, by).writes
        }
    }

    fn decision(&self, room: Room, local: u8, signer: u8, facts: EntryFacts) -> Eligibility {
        let grant = self.rights(room, local);
        if grant.syncs != SyncScope::Full {
            return Eligibility::NoAccess;
        }
        if facts.admitted_here {
            return Eligibility::Admitted;
        }
        let kind = self.directory.kind(signer);
        if kind == Kind::Missing {
            return Eligibility::UnknownSigner;
        }
        let eligible = match kind {
            Kind::Member(_) => !self.distrusted(room, signer) || facts.covered,
            Kind::Bridge if room == Room::Channel => {
                self.directory.bridged && self.directory.active(signer) || facts.covered
            }
            _ => false,
        };
        match (eligible, grant.reads, facts.key_available) {
            (false, _, _) => Eligibility::Held(Hold::Seal),
            (_, false, _) => Eligibility::Retained(Retain::Blind),
            (true, true, false) => Eligibility::Retained(Retain::Key),
            (true, true, true) => Eligibility::Admitted,
        }
    }

    fn saved(&self, room: Room) -> bool {
        self.log.iter().any(|r| r.room == room)
    }

    fn departures(&self, room: Room) -> [bool; DEVICES.len()] {
        DEVICES.map(|d| self.departed(room, d))
    }

    fn needs_attestation(&self, local: u8, room: Room) -> bool {
        self.saved(room)
            && self.directory.active(local)
            && matches!(self.directory.kind(local), Kind::Member(1 | 2))
            && self.winner((room, local, None)).is_none()
    }

    fn observe(&mut self, record: Stored) -> Change {
        let room = record.room;
        let slot = record.slot();
        let id = record.id();
        let previous = self.winner(slot).map(Stored::id);
        let before = self.departures(room);
        let available = self.known(room);
        self.log.push(record);
        self.rescan();
        let winner = self.winner(slot).unwrap().id();
        if previous == Some(id) {
            return Change::Unchanged;
        }
        if winner != id {
            assert_eq!(previous, Some(winner));
            return Change::Superseded { winner };
        }
        let after = self.departures(room);
        let availability_changed = available != self.known(room);
        Change::Dm {
            audience: room.id(self.nonce),
            record: Some(id),
            replaced: previous,
            availability_changed,
            departure_changed: before != after,
        }
    }

    fn damage(&mut self, slot: Slot) -> EntryHash {
        let lost = self.winner(slot).unwrap().id();
        self.damaged_at.insert(slot, self.log.len());
        self.rescan();
        assert!(self.winner(slot).is_none());
        lost
    }
}

struct History {
    model: Model,
    local: u8,
    head: SignedEnvelope,
    state: Trust,
}

fn fresh(local: u8) -> Trust {
    Trust::new(network(), seed_dev(SERVICE), device(local))
}

fn apply(state: &mut Trust, event: Event) -> Result<Change, TrustError> {
    let before = state.clone();
    let (after, effect) = trust::step(before.clone(), event.clone());
    let result = trust::step_mut(state, event);
    assert_eq!(effect, result);
    assert_eq!(*state, after);
    if result.is_err() {
        assert_eq!(*state, before);
    }
    result
}

fn roster(
    state: &mut Trust,
    head: &SignedEnvelope,
    old: &BTreeSet<DeviceId>,
    new: &BTreeSet<DeviceId>,
) {
    let Change::Roster {
        effects,
        dropped,
        added,
    } = apply(state, Event::Roster(head.clone())).unwrap()
    else {
        panic!("expected a roster effect")
    };
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, RosterEffect::Applied { .. }))
    );
    assert_eq!(dropped, old.difference(new).copied().collect());
    assert_eq!(added, new.difference(old).copied().collect());
    assert_eq!(
        state
            .roster()
            .known_devices()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        *new
    );
}

impl History {
    fn start(local: u8, nonce: [u8; 32], directory: Directory) -> Self {
        let head = directory.sign(1, nonce);
        let mut state = fresh(local);
        for room in ROOMS {
            for d in DEVICES {
                let a = room.id(nonce);
                assert_eq!(state.rights(device(d), a), Rights::default());
                assert_eq!(state.session(device(d), a), SyncScope::None);
            }
        }
        roster(&mut state, &head, &BTreeSet::new(), &directory.listed());
        let model = Model {
            nonce,
            directory,
            log: vec![],
            damaged_at: BTreeMap::new(),
            intact: BTreeMap::new(),
        };
        let history = Self {
            model,
            local,
            head,
            state,
        };
        history.check(&history.state, local);
        history
    }

    fn replace(&mut self, next: Directory, version: u64) {
        let head = next.sign(version, self.model.nonce);
        roster(
            &mut self.state,
            &head,
            &self.model.directory.listed(),
            &next.listed(),
        );
        self.head = head;
        self.model.directory = next;
        self.check(&self.state, self.local);
    }

    fn conflict(&mut self, other: Directory, version: u64) {
        let mut heads =
            [self.model.directory, other].map(|d| (d.sign(version, self.model.nonce), d));
        heads.sort_by_key(|(env, _)| *blake3::hash(&env.payload).as_bytes());
        let [(win, dir), (lose, losing)] = heads;
        assert_ne!(win.payload, lose.payload);
        let mut reversed = self.state.clone();
        roster(
            &mut self.state,
            &win,
            &self.model.directory.listed(),
            &dir.listed(),
        );
        let expected = self.state.clone();
        for env in [&lose, &win, &self.head] {
            let Change::Roster {
                added,
                dropped,
                effects,
            } = apply(&mut self.state, Event::Roster(env.clone())).unwrap()
            else {
                unreachable!()
            };
            assert!(added.is_empty() && dropped.is_empty());
            assert!(
                !effects
                    .iter()
                    .any(|e| matches!(e, RosterEffect::Applied { .. }))
            );
            assert_eq!(self.state, expected);
        }
        roster(
            &mut reversed,
            &lose,
            &self.model.directory.listed(),
            &losing.listed(),
        );
        roster(&mut reversed, &win, &losing.listed(), &dir.listed());
        assert_eq!(self.state, reversed);
        self.head = win;
        self.model.directory = dir;
        self.check(&self.state, self.local);
    }

    fn body(&self, room: Room) -> DmBody {
        let people = [seed_member(2), seed_member(1)];
        let body = match room {
            Room::Direct => DmBody::direct(network(), people),
            Room::Group => DmBody::group(network(), people.into(), self.model.nonce),
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(body.id(), room.id(self.model.nonce));
        assert_eq!(body.persons(), [seed_member(1), seed_member(2)]);
        body
    }

    fn restore(&self, local: u8, offset: usize) -> Trust {
        let mut state = fresh(local);
        roster(
            &mut state,
            &self.head,
            &BTreeSet::new(),
            &self.model.directory.listed(),
        );
        for room in [Room::Group, Room::Direct] {
            if !self.model.saved(room) {
                continue;
            }
            let mut controls: Vec<_> = self
                .model
                .winners(room)
                .map(|r| SignedEnvelope::from_bytes(r.envelope.as_bytes()).unwrap())
                .collect();
            let n = controls.len();
            if n > 1 {
                controls.reverse();
                controls.rotate_left(offset % n);
            }
            let marks = self
                .model
                .marks(room)
                .map(|(s, p)| (device(s), seed_member(p)));
            let body = DmBody::from_bytes(&self.body(room).to_bytes().unwrap()).unwrap();
            state
                .restore_dm(room.id(self.model.nonce), body, controls, marks)
                .unwrap();
        }
        if local == self.local {
            assert_eq!(state, self.state);
        }
        self.check(&state, local);
        state
    }

    fn check(&self, state: &Trust, local: u8) {
        let m = &self.model;
        for room in ROOMS {
            let a = room.id(m.nonce);
            let saved = m.saved(room);
            assert_eq!(state.body(a), saved.then(|| self.body(room)).as_ref());
            assert_eq!(state.needs_attestation(a), m.needs_attestation(local, room));
            for d in DEVICES {
                assert_eq!(
                    state.rights(device(d), a),
                    m.rights(room, d),
                    "{room:?} {d}"
                );
                assert_eq!(
                    state.rights(device(d), a).writes && mirrors(state, device(d)),
                    m.rights(room, d).writes && m.directory.kind(d) == Kind::Bridge,
                    "{room:?} {d}"
                );
                assert_eq!(state.session(device(d), a), m.session(room, local, d));
                assert_eq!(state.discovery(device(d), a), m.discovery(room, local, d));
                for by in DEVICES {
                    assert_eq!(
                        state.can_seal(device(by), a, device(d)),
                        m.seal(room, by, d),
                        "{room:?} {by} for {d}"
                    );
                }
            }
        }
    }
}

/// Whether a command may write for somebody outside. The right to write is
/// checked before, and only both together leave the bridge alone.
fn mirrors(state: &Trust, device: DeviceId) -> bool {
    let actor = CommandActor {
        author: author_of(state.roster(), device),
        device,
        event_key: EventKey::of(&[1; 32]),
        action_id: String::new(),
    };
    let context = CommandContext {
        originals: vec![],
        actor: &actor,
        stamp_ms: 1,
        sent_ms: 1,
        count: None,
    };
    let command = ChatCommand::Mirror {
        text: String::new(),
        origin: Box::new(Origin {
            fixed: Fixed::default(),
            now: Changing::default(),
        }),
        reply_to: None,
        requested_ms: 1,
        quiet: false,
    };
    let done = ChatFeature::decide(None, None, &context, &command);
    matches!(done, DecideResult::Write(_))
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct Witness {
    #[n(0)]
    audience: AudienceId,
    #[n(91)]
    extension: u64,
}

impl History {
    fn witness(&mut self, room: Room, signer: u8, source: Option<Source>, extension: u64) {
        let audience = room.id(self.model.nonce);
        let envelope = SignedEnvelope::sign(
            &seed_sk(signer),
            "lalia/dm-attest/v1",
            &Witness {
                audience,
                extension,
            },
        )
        .unwrap();
        self.submit(
            Stored {
                room,
                signer,
                left: None,
                envelope,
            },
            source,
        );
    }

    fn departure(&self, room: Room, signer: u8, person: u8, extension: u64) -> Stored {
        let audience = room.id(self.model.nonce);
        Stored {
            room,
            signer,
            left: Some(person),
            envelope: signed_left(signer, audience, person, Some(extension)),
        }
    }

    fn left(&mut self, room: Room, signer: u8, person: u8, extension: u64) {
        self.submit(self.departure(room, signer, person, extension), None);
    }

    // Whatever the signer, its seals and the keys here, a left changes the
    // answer for no entry while the local person stays or the holder serves.
    fn unmoved_by_left(&self, before: &Trust, slot: Slot) {
        let (room, _, Some(_)) = slot else { return };
        let a = room.id(self.model.nonce);
        let scope = |t: &Trust| t.rights(device(self.local), a).syncs;
        if (scope(before), scope(&self.state)) != (SyncScope::Full, SyncScope::Full) {
            return;
        }
        for author in DEVICES.into_iter().filter(|&d| d != FIDO) {
            let signed = entry(a, author, Some(1));
            let verified = before.entry(a, &signed).unwrap();
            for facts in FACTS {
                assert_eq!(
                    before.classify(&verified, facts),
                    self.state.classify(&verified, facts),
                    "a left moved an entry of {author}: {facts:?}"
                );
            }
        }
    }

    fn submit(&mut self, record: Stored, source: Option<Source>) {
        let room = record.room;
        let m = &self.model;
        let audience = room.id(m.nonce);
        let envelope = record.envelope.clone();
        let id = entry_envelope_hash(&envelope);
        let d = record.signer;
        let existing = m.saved(room);
        let effective = m.effective(&record);
        let event = match source {
            Some(source) => Event::Introduce {
                audience,
                body: self.body(room),
                attestation: envelope.clone(),
                source,
            },
            None => Event::DmControl {
                audience,
                envelope: envelope.clone(),
            },
        };
        // In these histories the local endpoint is member 1 or holder 5.
        // Remote introductions use device 2, a holder, self or an outsider.
        let error = if source.is_none() && !existing {
            Some(TrustError::WrongAudience)
        } else if record.left.is_some() && room == Room::Direct {
            Some(TrustError::DirectLeave)
        } else if record.left.as_ref().is_some_and(|p| !matches!(p, 1 | 2)) {
            Some(TrustError::WrongAudience)
        } else if m.directory.kind(d) == Kind::Missing {
            Some(TrustError::UnknownSigner)
        } else if source.is_some_and(|s| {
            !effective
                || match s {
                    Source::Local => self.local != d,
                    Source::Peer(peer) => {
                        peer == device(self.local) || ![device(2), device(5)].contains(&peer)
                    }
                }
        }) {
            Some(TrustError::Permission)
        } else {
            None
        };
        if let Some(error) = error {
            assert_eq!(apply(&mut self.state, event), Err(error));
            return;
        }
        if existing {
            let checked = self.state.control(audience, &envelope).unwrap();
            assert_eq!(
                (checked.id(), checked.signer(), checked.audience()),
                (id, device(d), audience)
            );
            assert_eq!(self.state.effective(&checked), effective);
            assert_eq!(self.state.charge(&checked), Ok(None));
        }
        let slot = record.slot();
        let expected = self.model.observe(record);
        let before = self.state.clone();
        let actual = apply(&mut self.state, event).unwrap();
        if matches!(expected, Change::Unchanged | Change::Superseded { .. }) {
            assert_eq!(self.state, before);
        }
        assert_eq!(actual, expected);
        self.unmoved_by_left(&before, slot);
        self.check(&self.state, self.local);
    }

    fn damage(&mut self, slot: Slot) -> Stored {
        let (room, signer, person) = slot;
        let lost = self.model.winner(slot).unwrap().clone();
        let audience = room.id(self.model.nonce);
        let available = self.model.known(room);
        let departures = self.model.departures(room);
        let before = self.state.clone();
        let record = self.model.damage(slot);
        let event = Event::Damage {
            audience,
            signer: device(signer),
            person: person.map(seed_member),
            record,
        };
        assert_eq!(self.model.departures(room), departures);
        assert_eq!(
            apply(&mut self.state, event.clone()),
            Ok(Change::Dm {
                audience,
                record: None,
                replaced: Some(record),
                departure_changed: false,
                availability_changed: available != self.model.known(room),
            })
        );
        self.unmoved_by_left(&before, slot);
        self.check(&self.state, self.local);
        let restored = self.restore(self.local, usize::from(signer));
        assert_eq!(apply(&mut self.state, event), Ok(Change::Unchanged));
        assert_eq!(self.state, restored);
        lost
    }

    fn damage_and_restore(&mut self, tc: &TestCase) {
        let room = Room::Group;
        let slot = (room, 1, Some(1));
        // No other current device belongs to person 1. Rebuild the
        // register from later observations only, at each damage boundary.
        if self.model.winner(slot).is_some() {
            self.damage(slot);
        }
        let extension = tc.draw(gs::integers::<u64>());
        let mut pair = [
            self.departure(room, 1, 1, extension),
            self.departure(room, 1, 1, extension ^ 1),
        ];
        pair.sort_by_key(Stored::id);
        let [winner, other] = pair;
        let first = tc.draw(gs::booleans());
        if first {
            self.submit(other.clone(), None);
        }
        self.submit(winner.clone(), None);
        self.submit(other.clone(), None);
        self.submit(winner.clone().with_outer_field(), None);
        self.restore(self.local, 1);
        assert_eq!(self.model.winner(slot).unwrap().id(), winner.id());
        assert_eq!(self.damage(slot).id(), winner.id());
        assert!(self.model.departed(room, 1));
        self.submit(other.clone(), None);
        assert_eq!(self.model.winner(slot).unwrap().id(), other.id());
        let report = Event::Damage {
            audience: room.id(self.model.nonce),
            signer: device(1),
            person: Some(seed_member(1)),
            record: winner.id(),
        };
        let before = self.state.clone();
        assert_eq!(apply(&mut self.state, report), Ok(Change::Unchanged));
        assert_eq!(self.state, before);
        self.submit(winner, None);
        self.restore(self.local, 2);
        tc.event(if first {
            "replacement before damage"
        } else {
            "superseded before damage"
        });

        let dm = Room::Direct;
        let mut witnesses: Vec<_> = self.model.winners(dm).map(Stored::slot).collect();
        if tc.draw(gs::booleans()) {
            witnesses.reverse();
        }
        for witness in witnesses {
            self.damage(witness);
        }
        assert!(!self.model.known(dm));
        self.restore(self.local, 3);
        if self.local == 1 {
            self.witness(dm, 1, None, extension);
            tc.event("reattest after losing all witnesses");
        } else {
            self.witness(dm, 2, Some(Source::Peer(device(2))), extension);
            tc.event("introduce after losing all witnesses");
        }
        assert!(self.model.known(dm));
        self.restore(self.local, 4);
    }

    fn check_restore_refusals(&self) {
        let room = Room::Group;
        let a = room.id(self.model.nonce);
        let controls: Vec<_> = self
            .model
            .winners(room)
            .map(|r| r.envelope.clone())
            .collect();
        let mut other = controls.clone();
        other
            .push(trust::sign_attestation(&seed_sk(2), Room::Direct.id(self.model.nonce)).unwrap());
        let mut repeated = controls.clone();
        repeated.push(controls[0].clone());
        let mut outside = controls.clone();
        outside.push(self.departure(room, 3, 3, 0).envelope);
        let mut state = fresh(self.local);
        roster(
            &mut state,
            &self.head,
            &BTreeSet::new(),
            &self.model.directory.listed(),
        );
        let before = state.clone();
        for (records, marks, error) in [
            (repeated, vec![], TrustError::InvalidSavedMembership),
            (outside, vec![], TrustError::WrongAudience),
            (
                vec![],
                vec![(device(2), seed_member(2)); 2],
                TrustError::InvalidSavedMembership,
            ),
            (
                controls.clone(),
                vec![(device(2), seed_member(2))],
                TrustError::InvalidSavedMembership,
            ),
            (
                controls.clone(),
                vec![(device(3), seed_member(3))],
                TrustError::InvalidSavedMembership,
            ),
            (other, vec![], TrustError::WrongAudience),
        ] {
            assert_eq!(
                state.restore_dm(a, self.body(room), records, marks),
                Err(error)
            );
            assert_eq!(state, before);
        }
        assert_eq!(
            state.restore_dm(
                Room::Direct.id(self.model.nonce),
                self.body(Room::Direct),
                [],
                [(device(2), seed_member(2))]
            ),
            Err(TrustError::InvalidSavedMembership)
        );
        assert_eq!(state, before);
        let mut occupied = self.state.clone();
        assert_eq!(
            occupied.restore_dm(a, self.body(room), controls, []),
            Err(TrustError::InvalidSavedMembership)
        );
        assert_eq!(occupied, self.state);
    }

    fn permuted_arrival(&self, first: Directory) {
        // Bootstrap each DM before submitting any controls. At this head
        // every signer is listed, even one absent at the eventual head.
        let mut other = Self::start(self.local, self.model.nonce, first);
        for room in [Room::Direct, Room::Group] {
            let mut records = self.model.log.iter().filter(|r| r.room == room);
            let witness = records.next().unwrap();
            other.submit(witness.clone(), Some(Source::Peer(device(2))));
            for r in records.rev() {
                other.submit(r.clone(), None);
            }
        }
        roster(
            &mut other.state,
            &self.head,
            &first.listed(),
            &self.model.directory.listed(),
        );
        other.head = self.head.clone();
        other.model.directory = self.model.directory;
        other.restore(self.local, 0);
        // The same intact signed inputs must select the same ids. This
        // comparison is made before either side introduces local damage.
        assert_eq!(self.state, other.state);
    }
}

fn entry(audience_id: AudienceId, signer: u8, author_seq: Option<u64>) -> SignedEnvelope {
    SignedEnvelope::sign(
        &seed_sk(signer),
        DOMAIN_ENTRY,
        &EncryptedEntryBody {
            network_id: network(),
            audience_id,
            event_id: seed_event(21),
            key_id: KeyId::from_bytes([5; 16]),
            nonce: Nonce::from_bytes([2; 12]),
            ciphertext: vec![47; 32].into(),
            blob_hash: None,
            feature: Some(lalia_proto::sync_gate::FeatureLabel::Chat),
            author_seq,
            stream_id: Some([9; 16]),
            hour: Some(0),
            erase: Default::default(),
        },
    )
    .unwrap()
}

impl History {
    fn entries(&self, state: &Trust, local: u8, room: Room, signer: u8, seq: u64) {
        let audience = room.id(self.model.nonce);
        let signed = entry(audience, signer, Some(seq));
        if signer == FIDO {
            // A roster reader has a derived id, never a test signing key.
            let mut fields = (*signed).clone();
            fields.signer = device(FIDO);
            let claimed = SignedEnvelope::from_fields(fields).unwrap();
            assert!(matches!(
                state.entry(audience, &claimed),
                Err(TrustError::Wire(_))
            ));
            return;
        }
        let verified = state.entry(audience, &signed).unwrap();
        assert_eq!(verified.id(), entry_envelope_hash(&signed));
        assert_eq!(verified.event(), seed_event(21));
        assert_eq!(verified.signer(), device(signer));
        assert_eq!(verified.audience(), audience);
        assert_eq!(verified.sequence(), seq);
        for facts in FACTS {
            assert_eq!(
                state.classify(&verified, facts),
                self.model.decision(room, local, signer, facts),
                "{room:?} local={local} signer={signer} sequence={seq} {facts:?}"
            );
        }
    }

    fn seal_record(&self, room: Room, by: u8, target: u8) {
        let a = room.id(self.model.nonce);
        let id = entry_envelope_hash(&entry(a, target, Some(1)));
        let seal = sign_history_seal(
            &seed_sk(by),
            &HistorySealBody {
                network_id: network(),
                audience_id: a,
                revoked_device: device(target),
                chunk_index: Some(0),
                sealed_entries: vec![(seed_event(21), id)],
            },
        )
        .unwrap();
        self.role(room, by, &seal, self.model.seal(room, by, target));
    }

    fn wrap(&self, room: Room, by: u8, sender: u8, recipient: u8) {
        let a = room.id(self.model.nonce);
        let wrap = SignedEnvelope::sign(
            &seed_sk(by),
            DOMAIN_KEY_WRAP,
            &KeyWrapBody {
                network_id: network(),
                audience_id: a,
                sender_device: device(sender),
                recipient_device: device(recipient),
                key_id: KeyId::from_bytes([5; 16]),
                ephemeral_pub: seed_enc_pub(12),
                ciphertext: vec![8; 32].into(),
            },
        )
        .unwrap();
        let directory = self.model.directory;
        let member = |d| matches!(directory.kind(d), Kind::Member(1 | 2));
        let effective = match room {
            Room::Direct | Room::Group => {
                self.model.known(room)
                    && member(by)
                    && member(sender)
                    && (member(recipient) || directory.kind(recipient) == Kind::Reader(2))
            }
            Room::Channel => match directory.kind(by) {
                Kind::Bridge | Kind::Member(1 | 2) => true,
                Kind::Member(_) => !directory.active(by),
                _ => false,
            },
            Room::Personal => {
                matches!(directory.kind(by), Kind::Member(2))
                    && !matches!(directory.kind(sender), Kind::Member(1 | 3))
                    && matches!(directory.kind(recipient), Kind::Member(2) | Kind::Reader(2))
            }
        };
        self.role(room, by, &wrap, effective);
    }

    fn role(&self, room: Room, by: u8, signed: &SignedEnvelope, effective: bool) {
        let a = room.id(self.model.nonce);
        let result = self.state.control(a, signed);
        if self.model.directory.kind(by) == Kind::Missing {
            assert_eq!(result, Err(TrustError::UnknownSigner));
            return;
        }
        let checked = result.unwrap();
        assert_eq!(checked.id(), entry_envelope_hash(signed));
        assert_eq!(checked.signer(), device(by));
        assert_eq!(self.state.effective(&checked), effective);
        let charge = if self.model.distrusted(room, by) {
            Charge::Held
        } else {
            Charge::Exempt
        };
        assert_eq!(self.state.charge(&checked), Ok(Some(charge)));
    }

    fn wire(&mut self) {
        for room in [Room::Group, Room::Direct] {
            let body = self.body(room);
            let bytes = body.to_bytes().unwrap();
            assert_eq!(DmBody::from_bytes(&bytes).unwrap(), body);
            let mut additive = bytes.clone();
            additive[0] += 1;
            additive.extend([9, 1]);
            let mut duplicate = bytes.clone();
            duplicate[0] += 1;
            duplicate.extend([1, if room == Room::Group { 2 } else { 1 }]);
            let mut nonminimal = vec![0xb8, bytes[0] - 0xa0];
            nonminimal.extend_from_slice(&bytes[1..]);
            let mut reversed = bytes.clone();
            let people = reversed.windows(32).position(|w| w == [1; 32]).unwrap();
            reversed[people..people + 32].fill(2);
            reversed[people + 34..people + 66].fill(1);
            for malformed in [
                additive,
                duplicate,
                nonminimal,
                reversed,
                [bytes, vec![0]].concat(),
            ] {
                assert!(DmBody::from_bytes(&malformed).is_err());
            }
        }
        let a = Room::Group.id(self.model.nonce);
        let wrong = DmBody::group(
            NetworkId::from_bytes([32; 32]),
            vec![seed_member(1), seed_member(2)],
            self.model.nonce,
        )
        .unwrap();
        let attestation = trust::sign_attestation(&seed_sk(2), a).unwrap();
        assert_eq!(
            apply(
                &mut self.state,
                Event::Introduce {
                    audience: a,
                    body: wrong,
                    attestation,
                    source: Source::Peer(device(2))
                }
            ),
            Err(TrustError::WrongNetwork)
        );
        let other =
            trust::sign_attestation(&seed_sk(2), Room::Direct.id(self.model.nonce)).unwrap();
        assert_eq!(
            apply(
                &mut self.state,
                Event::DmControl {
                    audience: a,
                    envelope: other
                }
            ),
            Err(TrustError::WrongAudience)
        );
        for seq in [None, Some(0), Some(i64::MAX as u64 + 1), Some(u64::MAX)] {
            assert_eq!(
                self.state.entry(a, &entry(a, 2, seq)),
                Err(TrustError::InvalidSequence)
            );
        }
        let large = entry(a, 2, Some(i64::MAX as u64));
        assert_eq!(
            self.state.entry(a, &large).unwrap().sequence(),
            i64::MAX as u64
        );
        assert_eq!(
            self.state.entry(seed_aud(1), &large),
            Err(TrustError::WrongAudience)
        );
        let left = self.state.sign_left(&seed_sk(self.local), a);
        if self.model.rights(Room::Group, self.local).writes {
            let left = left.unwrap();
            assert_eq!(left.as_bytes(), signed_left(1, a, 1, None).as_bytes());
            let value: Left = left.verify_and_decode("lalia/dm-left/v1").unwrap();
            assert_eq!((value.audience, value.person), (a, seed_member(1)));
        } else {
            assert_eq!(left, Err(TrustError::Permission));
        }
        assert_eq!(
            self.state.sign_left(&seed_sk(3), a),
            Err(TrustError::Permission)
        );
    }
}

#[test]
fn leaving_stays_final_when_the_signing_device_becomes_inactive() {
    let first = Directory {
        moving: Kind::Member(1),
        revoked: false,
        bridged: false,
        logins: false,
    };
    let nonce = [7; 32];
    let group = Room::Group.id(nonce);
    let mut h = History::start(1, nonce, first);
    // The other person keeps the group available independently of the signer.
    h.witness(Room::Group, 2, Some(Source::Peer(device(2))), 0);
    assert!(h.state.rights(device(1), group).reads);
    h.left(Room::Group, MOVING, 1, 0);
    assert!(!h.state.rights(device(1), group).reads);
    h.replace(
        Directory {
            revoked: true,
            ..first
        },
        2,
    );
    let restored = h.restore(1, 0);
    for state in [&h.state, &restored] {
        assert!(state.roster().is_known_device(device(MOVING)));
        assert!(!state.roster().is_device_active(device(MOVING)));
        assert!(state.roster().is_device_active(device(1)));
        assert!(state.rights(device(2), group).reads);
        let sibling = state.rights(device(1), group);
        assert!(!sibling.reads && !sibling.writes);
    }
}

#[hegel::test(test_cases = 100, show_statistics = true)]
fn trust_matches_saved_controls(tc: TestCase) {
    use Room::{Channel, Direct, Group};
    let local = if tc.draw(gs::booleans()) { 1 } else { 5 };
    let nonce = [tc.draw(gs::integers::<u8>()); 32];
    let first = Directory {
        moving: Kind::Member(2),
        revoked: false,
        bridged: tc.draw(gs::booleans()),
        logins: false,
    };
    let mut h = History::start(local, nonce, first);
    let remote = Some(Source::Peer(device(2)));
    h.witness(Group, 2, None, 0);
    h.witness(Group, MOVING, Some(Source::Peer(device(3))), 0);
    h.witness(Group, MOVING, Some(Source::Peer(device(local))), 0);
    h.witness(Group, 3, remote, 0);
    h.witness(Group, MOVING, remote, 1);
    h.witness(Direct, 1, Some(Source::Local), 2);
    h.witness(Direct, 2, remote, 3);
    h.left(Direct, 2, 2, 7);
    h.left(Group, 3, 3, 7);
    h.wire();
    tc.event(if local == 1 {
        "member creation and concurrent direct offer"
    } else {
        "holder receives relayed DM"
    });

    // Save the actual admitted hash before changing the author's kind.
    let channel = Channel.id(nonce);
    let signed = entry(channel, MOVING, Some(1));
    let before = h.state.entry(channel, &signed).unwrap();
    let mut facts = EntryFacts {
        key_available: true,
        ..EntryFacts::default()
    };
    let outcome = h.model.decision(Channel, local, MOVING, facts);
    assert_eq!(h.state.classify(&before, facts), outcome);
    facts.admitted_here = outcome == Eligibility::Admitted;

    let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(6));
    h.left(Group, MOVING, 1, 7);
    h.left(Group, MOVING, 2, 7);
    h.left(Group, 9, 2, 7);
    h.left(Group, 2, 2, 7);
    h.left(Group, 9, 2, 7);
    h.restore(local, 0);
    h.replace(
        Directory {
            moving: Kind::Missing,
            ..first
        },
        2,
    );
    h.restore(local, 1);
    h.check_restore_refusals();
    h.witness(Group, MOVING, remote, 4);
    tc.event("unlisted sole witness, exact restoration and surviving departure");

    h.replace(
        Directory {
            moving: Kind::Member(1),
            revoked: true,
            ..first
        },
        3,
    );
    h.restore(local, 2);
    h.witness(Group, 9, None, 5);
    h.replace(
        Directory {
            moving: Kind::Holder,
            ..first
        },
        4,
    );
    assert_eq!(
        h.state.classify(&before, facts),
        h.model.decision(Channel, local, MOVING, facts)
    );
    h.witness(Group, MOVING, None, 6);
    h.witness(Group, MOVING, remote, 7);
    h.replace(
        Directory {
            revoked: true,
            ..first
        },
        5,
    );
    h.entries(&h.state, local, Group, MOVING, seq);
    h.conflict(
        Directory {
            moving: Kind::Future,
            ..first
        },
        6,
    );
    tc.event("owner and kind changes, revoked witness, crossed conflicting heads");

    let next = draw_steps(&tc, &mut h, 7, false);
    h.permuted_arrival(first);
    let next = draw_steps(&tc, &mut h, next, true);
    h.replace(first, next);
    h.damage_and_restore(&tc);
    check_endpoints(&tc, &h, seq);
    check_signatures(&tc, &h);
}

/// A signature once found right hides nothing: a copy of the record with one
/// bit changed in any part, or under another domain, is refused every time.
fn check_signatures(tc: &TestCase, h: &History) {
    let mut records: Vec<_> = (h.model.log.iter())
        .map(|r| (r.room.id(h.model.nonce), r.envelope.clone()))
        .collect();
    let a = Room::Channel.id(h.model.nonce);
    records.extend((1..=3).map(|signer| (a, entry(a, signer, Some(1)))));
    let index = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let (a, right) = &records[index(records.len())];
    let signatures = h.state.signatures();
    let verify = |signer: &[u8; 32], domain: &str, payload: &[u8], sig: &[u8; 64]| {
        signatures.verify(&DeviceId::from_bytes(*signer), domain, payload, sig)
    };
    let flip = |bytes: &mut [u8]| bytes[index(bytes.len())] ^= 1 << index(8);
    let parts = || {
        (
            *right.signer.as_bytes(),
            right.domain.clone(),
            right.payload.to_vec(),
            *right.signature,
        )
    };
    let mut changed = vec![];
    for part in 0..5 {
        let (mut signer, mut domain, mut payload, mut sig) = parts();
        match part {
            0 => flip(&mut signer),
            1 => flip(&mut sig[..32]),
            2 => flip(&mut sig[32..]),
            3 => flip(&mut payload),
            _ => {
                let mut bytes = domain.into_bytes();
                // The lowest bit, so that it stays text.
                bytes[index(right.domain.len())] ^= 1;
                domain = String::from_utf8(bytes).unwrap();
            }
        }
        changed.push((signer, domain, payload, sig));
    }
    for domain in [
        DOMAIN_ENTRY,
        DOMAIN_KEY_WRAP,
        DOMAIN_HISTORY_SEAL,
        DOMAIN_ATTESTATION,
        DOMAIN_LEFT,
    ] {
        if domain != right.domain {
            let (signer, _, payload, sig) = parts();
            changed.push((signer, domain.into(), payload, sig));
        }
    }
    let (signer, domain, payload, sig) = parts();
    verify(&signer, &domain, &payload, &sig).unwrap();
    for (signer, domain, payload, sig) in changed {
        let refused = verify_domain(&DeviceId::from_bytes(signer), &domain, &payload, &sig);
        assert!(refused.is_err());
        for _ in 0..2 {
            assert_eq!(verify(&signer, &domain, &payload, &sig), refused);
        }
        let mut fields = (**right).clone();
        fields.signer = DeviceId::from_bytes(signer);
        fields.domain = domain;
        fields.payload = payload.into();
        fields.signature = sig.into();
        let copy = SignedEnvelope::from_fields(fields).unwrap();
        let result = if copy.domain == DOMAIN_ENTRY {
            h.state.entry(*a, &copy).map(drop)
        } else {
            h.state.control(*a, &copy).map(drop)
        };
        assert!(result.is_err());
    }
    tc.event("changed copies of a record found right");
}

fn draw_steps(tc: &TestCase, h: &mut History, start: u64, damage: bool) -> u64 {
    use Room::{Direct, Group};
    let local = h.local;
    let remote = Some(Source::Peer(device(2)));
    let kinds = [
        Kind::Member(1),
        Kind::Member(2),
        Kind::Member(3),
        Kind::Holder,
        Kind::Future,
        Kind::Bridge,
        Kind::Missing,
    ];
    let signers = [1, 2, 3, MOVING, 5, 6, 7, 9];
    let length = tc.draw(gs::integers::<u64>().min_value(8).max_value(24));
    for step in start..start + length {
        let i = tc.draw(gs::integers::<usize>().max_value(signers.len() - 1));
        let signer = signers[i];
        let d = tc.draw(gs::integers::<u8>().min_value(1).max_value(9));
        let person = tc.draw(gs::integers::<u8>().min_value(1).max_value(3));
        let n = tc.draw(gs::integers::<u64>().min_value(1).max_value(17));
        let room = ROOMS[tc.draw(gs::integers::<usize>().max_value(3))];
        let last = if damage && !h.model.intact.is_empty() {
            9
        } else {
            8
        };
        match tc.draw(gs::integers::<u8>().max_value(last)) {
            0 | 1 => {
                let moving = kinds[tc.draw(gs::integers::<usize>().max_value(kinds.len() - 1))];
                h.replace(
                    Directory {
                        moving,
                        revoked: tc.draw(gs::booleans()),
                        bridged: tc.draw(gs::booleans()),
                        logins: tc.draw(gs::booleans()),
                    },
                    step,
                );
                tc.event("draw: directory");
            }
            2 => {
                h.witness(Group, signer, None, 3 + step);
                tc.event("draw: new attestation");
            }
            3 => {
                h.witness(Direct, signer, remote, 3 + step);
                tc.event("draw: Introduce");
            }
            4 => {
                h.left(Group, signer, person, n);
                tc.event("draw: left");
            }
            5 => {
                h.entries(&h.state, local, room, signer, n);
                tc.event("draw: classify");
            }
            6 => {
                h.wrap(room, signer, person, d);
                tc.event("draw: wrap");
            }
            7 => {
                h.seal_record(room, signer, d);
                tc.event("draw: seal");
            }
            8 => {
                h.restore(local, i);
                tc.event("draw: permuted restore");
            }
            _ => {
                let index = tc.draw(gs::integers::<usize>().max_value(h.model.intact.len() - 1));
                let slot = *h.model.intact.keys().nth(index).unwrap();
                h.damage(slot);
                tc.event(if slot.2.is_some() {
                    "draw: damaged left"
                } else {
                    "draw: damaged attestation"
                });
            }
        }
        h.check(&h.state, local);
        for (signer, person) in h.model.marks(Group) {
            let directory = h.model.directory;
            if directory.kind(signer) != Kind::Member(person) {
                tc.event("left mark with currently ineffective signer");
            } else if !directory.active(signer) {
                tc.event("left mark with revoked effective signer");
            }
            if h.model
                .winners(Group)
                .any(|r| r.slot().2 == Some(person) && h.model.effective(r))
            {
                tc.event("left mark beside another signer's effective intact left");
            }
        }
    }
    start + length
}

fn check_endpoints(tc: &TestCase, h: &History, seq: u64) {
    let local = h.local;
    // Equal stored sets at every endpoint. Use a different rotation at
    // each one and compare both directions to the same independent facts.
    h.restore(local, DEVICES.len() - 1);
    for d in DEVICES {
        let peer = h.restore(d, usize::from(d));
        for room in ROOMS {
            h.entries(&peer, d, room, d, 1);
            h.entries(&peer, d, room, 2, seq);
            h.seal_record(room, 1, d);
            if d != FIDO {
                h.wrap(room, d, 2, FIDO);
            }
        }
        if d == 1 {
            // An entitled reader makes new admission observable even for
            // a signer whose own session scope is None.
            for author in DEVICES {
                h.entries(&peer, 1, Room::Channel, author, 1);
            }
        }
    }
    tc.event("all device pairs, V1 role matrix and V2 restore");
}
