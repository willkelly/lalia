//! A drawn history of a service with its people and devices, against the
//! tables "Inputs" and "At the service" of `doc/design/membership.md`.

use ed25519_dalek::{Signer, SigningKey};
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::*;
use lalia_proto::mirror::mirrored_channel;
use lalia_proto::roster::*;
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::service::*;
use lalia_proto::signer::{ChannelRefusal, Mirror, good_channel_name};
use lalia_proto::wire::{self, SignedEnvelope};
use std::collections::{BTreeSet, HashMap};

#[path = "support/confirmed.rs"]
mod confirmed;
use confirmed::{Confirmed, honest_yes};
#[path = "support/newer.rs"]
mod newer;
use newer::{PLACES, newer};

/// 0 is the founder.
const PEOPLE: usize = 5;
/// Two for each person.
const DEVICES: usize = 2 * PEOPLE;
/// After the devices that are kept for the end.
const BRIDGES: [usize; 2] = [DEVICES + PEOPLE, DEVICES + PEOPLE + 1];
const HOUSE: usize = DEVICES + PEOPLE + BRIDGES.len();

type Done = Result<bool, Refusal>;

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

fn key(n: usize) -> SigningKey {
    SigningKey::from_bytes(&[n as u8 + 1; 32])
}

fn device(n: usize) -> DeviceId {
    DeviceId::from_bytes(key(n).verifying_key().to_bytes())
}

fn member(n: usize) -> MemberId {
    MemberId::from_bytes([n as u8 + 1; 32])
}

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[99; 32])
}

fn signer_id() -> DeviceId {
    DeviceId::from_bytes(signer().verifying_key().to_bytes())
}

fn body(roster: &SignedEnvelope) -> RosterBody {
    wire::decode(&roster.payload).unwrap()
}

fn version(roster: Option<&SignedEnvelope>) -> u64 {
    roster.map_or(0, |r| body(r).version)
}

/// The device made its proof for `owner`.
fn request(d: usize, owner: usize, name: &str) -> Request {
    for_member(d, member(owner), name)
}

fn for_member(d: usize, owner: MemberId, name: &str) -> Request {
    let encryption = X25519Secret::from_bytes([d as u8 + 1; 32]).public_key();
    Request {
        name: name.into(),
        device: device(d),
        key: encryption,
        proof: sign_device_enrollment(&key(d), network(), owner, encryption).unwrap(),
    }
}

fn house(d: usize) -> Change {
    let member = HouseLine::member(network(), device(d));
    let request = for_member(d, member, "House");
    HouseLine::new(network(), request)
        .change(network())
        .unwrap()
}

fn start(saved: Option<SignedEnvelope>) -> Service {
    Service::new(network(), signer_id(), saved).unwrap()
}

fn read(d: usize, roster: Option<&SignedEnvelope>) -> SignedEnvelope {
    let request = ReadRequest {
        network: network(),
        roster: roster.map(|r| r.as_bytes().to_vec().into()),
    };
    SignedEnvelope::sign(&key(d), DOMAIN_READ, &request).unwrap()
}

fn change(d: usize, base: u64, change: &Change) -> SignedEnvelope {
    sign_change(&key(d), base, change)
}

fn sign_change(key: &SigningKey, base: u64, change: &Change) -> SignedEnvelope {
    let request = ChangeRequest {
        network: network(),
        base,
        change: change.clone(),
    };
    SignedEnvelope::sign(key, DOMAIN_CHANGE, &request).unwrap()
}

struct World {
    service: Service,
    access: [Access; PEOPLE],
    /// The roster on each device.
    rosters: Vec<Option<SignedEnvelope>>,
    /// Every roster that was stored, for a storage that falls back.
    stored: Vec<SignedEnvelope>,
    /// The confirmed devices in each of them.
    confirmed: HashMap<Vec<u8>, Confirmed>,
}

impl World {
    fn new() -> Self {
        let mut access = [Access::Role; PEOPLE];
        access[0] = Access::Founder;
        Self {
            service: start(None),
            access,
            rosters: vec![None; HOUSE + 1],
            stored: Vec::new(),
            confirmed: HashMap::new(),
        }
    }

    fn newest(&self) -> Option<SignedEnvelope> {
        self.service.newest().cloned()
    }

    /// One input, with what holds for every one. True if something was signed.
    fn give(&mut self, input: Input) -> Done {
        let before = self.newest();
        let unknown = self.with_unknown_key(&input);
        let answer = self.service.step(input);
        if let Some(answer_there) = unknown {
            let expected = match &answer {
                Ok(Answer::Holds) => Ok(()),
                Ok(Answer::Sign(_)) => Err(Refusal::Outdated),
                Err(refusal) => Err(refusal.clone()),
            };
            assert_eq!(answer_there, expected, "with an unknown key");
        }
        let signed = match answer? {
            Answer::Holds => false,
            Answer::Sign(next) => {
                assert_eq!(self.newest(), before, "stored before it was signed");
                let signature = signer().sign(&next.message()).to_bytes();
                self.service.signed(next, signature).unwrap();
                let version = |r: Option<SignedEnvelope>| version(r.as_ref());
                assert_eq!(version(self.newest()), version(before.clone()) + 1);
                let newest = self.newest().unwrap();
                let mut confirmed = self.confirmed(before.as_ref());
                confirmed.follow(&body(&newest));
                self.confirmed.insert(newest.as_bytes().to_vec(), confirmed);
                true
            }
        };
        let newest = self.newest().unwrap();
        if before.as_ref() != Some(&newest) {
            self.stored.push(newest);
        }
        Ok(signed)
    }

    /// The answer to a wish if a later version had stored the same roster with
    /// one more key. That roster stays as it is.
    fn with_unknown_key(&self, input: &Input) -> Option<Result<(), Refusal>> {
        let newest = self.newest()?;
        if let Input::Read(_) = input {
            return None;
        }
        let place = version(Some(&newest)) % u64::from(PLACES);
        let saved = newer(&signer(), &body(&newest), place as u32);
        let mut service = start(Some(saved.clone()));
        let answer = service.step(input.clone()).map(|answer| {
            assert!(matches!(answer, Answer::Holds), "signed without the key");
        });
        assert_eq!(service.newest(), Some(&saved));
        Some(answer)
    }

    fn confirmed(&self, roster: Option<&SignedEnvelope>) -> Confirmed {
        roster.map_or_else(Confirmed::default, |r| self.confirmed[r.as_bytes()].clone())
    }

    /// The holder of the service's key removes a device of the founder.
    fn founder_lost(&mut self, d: usize) -> Done {
        let expected = match (self.newest(), self.owner(d)) {
            (None, _) => Err(Refusal::NotSetUp),
            (_, None) => Err(Refusal::DeviceUnknown),
            (_, Some((owner, active))) if owner == member(0) => Ok(active),
            (_, Some(_)) => Err(Refusal::NotAllowed),
        };
        let base = version(self.newest().as_ref());
        let removal = Change::RemoveDevice { device: device(d) };
        let sent = sign_change(&signer(), base, &removal);
        let done = self.give(Input::Change(sent.clone()));
        assert_eq!(done, expected);
        assert_ne!(self.give(Input::Change(sent)), Ok(true), "a copy");
        // The key removes a device of the founder and does nothing else.
        let other = Change::Remove { member: member(1) };
        let refused = self.give(Input::Change(sign_change(&signer(), base, &other)));
        assert!(matches!(
            refused,
            Err(Refusal::NotAllowed | Refusal::NotSetUp)
        ));
        if done.is_ok() {
            assert_eq!(self.owner(d), Some((member(0), false)));
        }
        done
    }

    /// The device hears the answer and takes the roster by the ordinary step.
    fn hear(&mut self, d: usize) {
        let mut state = RosterState::new(network(), signer_id());
        for roster in [self.rosters[d].clone(), self.newest()]
            .into_iter()
            .flatten()
        {
            let effects = step_mut(&mut state, RosterEvent::IncomingRoster(roster.clone()));
            if effects
                .iter()
                .any(|e| matches!(e, RosterEffect::Applied { .. }))
            {
                self.rosters[d] = Some(roster);
            }
        }
    }

    /// The table "At the service", as far as it is about the person.
    fn person(&self, p: usize) -> Result<(), Refusal> {
        let members = self.newest().map(|newest| body(&newest).members);
        let known = members.iter().flatten().find(|m| m.member_id == member(p));
        match (self.access[p], known) {
            (_, Some(m)) if m.active => Ok(()),
            (_, Some(_)) => Err(Refusal::PersonRemoved),
            (Access::NoRole, None) => Err(Refusal::NeedsRole),
            (Access::Role, None) if members.is_none() => Err(Refusal::NotSetUp),
            (Access::Founder | Access::Role, None) => Ok(()),
        }
    }

    fn owner(&self, d: usize) -> Option<(MemberId, bool)> {
        let devices = body(&self.newest()?).devices;
        let record = devices.into_iter().find(|r| r.device_id == device(d))?;
        if BRIDGES.contains(&d) {
            return None;
        }
        let DeviceKind::MemberDevice { member_id, .. } = record.kind else {
            panic!("only members sign in")
        };
        Some((member_id, record.active))
    }

    /// The bridge that the roster lists, and whether it is active.
    fn bridge(&self) -> Option<(usize, bool)> {
        let devices = body(&self.newest()?).devices.into_iter();
        let mut bridges = devices.filter(|r| matches!(r.kind, DeviceKind::BridgeDevice { .. }));
        let found = bridges.next();
        assert_eq!(bridges.next(), None, "two bridges");
        found.map(|r| {
            let b = BRIDGES.into_iter().find(|&b| device(b) == r.device_id);
            (b.unwrap(), r.active)
        })
    }

    /// Whether the service hears this bridge.
    fn heard(&self, b: usize) -> Result<(), Refusal> {
        self.newest().ok_or(Refusal::NotSetUp)?;
        match self.bridge() {
            Some((there, true)) if there == b => Ok(()),
            Some((there, false)) if there == b => Err(Refusal::DeviceRemoved),
            _ => Err(Refusal::DeviceUnknown),
        }
    }

    /// The holder of the service's key lets a bridge in, or removes it.
    fn bridge_by_key(&mut self, b: usize, let_in: bool) -> Done {
        let there = self.bridge();
        let expected = match (self.newest(), there) {
            (None, _) => Err(Refusal::NotSetUp),
            (_, None) if let_in => Ok(true),
            (_, Some((other, true))) if let_in && other == b => Ok(false),
            _ if let_in => Err(Refusal::BridgeBefore),
            (_, Some((other, active))) if other == b => Ok(active),
            _ => Err(Refusal::DeviceUnknown),
        };
        let Request { device, key, .. } = request(b, 0, "");
        let change = if let_in {
            Change::LetBridgeIn { device, key }
        } else {
            Change::RemoveDevice { device }
        };
        let base = version(self.newest().as_ref());
        let sent = sign_change(&signer(), base, &change);
        let before = self.newest().as_ref().map(body);
        assert_eq!(self.give(Input::Change(sent.clone())), expected);
        assert_ne!(self.give(Input::Change(sent)), Ok(true), "a copy");
        if expected == Ok(true) {
            assert_eq!(self.bridge(), Some((b, let_in)));
            let (mut old, mut now) = (before.unwrap(), body(&self.newest().unwrap()));
            now.version = old.version;
            for body in [&mut old, &mut now] {
                body.devices.retain(|r| r.device_id != device);
            }
            assert_eq!(now, old, "changed more than the bridge");
        }
        expected
    }

    /// The table "Mirror this channel": nothing else changes, whatever the
    /// bridge asks and however old its roster is.
    fn mirror(&mut self, b: usize, wishes: Vec<Mirror>) -> Done {
        let heard = self.heard(b);
        let before = self.newest().as_ref().map(body);
        let base = version(self.rosters[b].as_ref());
        let change = Change::Mirror {
            channels: wishes.clone(),
        };
        let done = self.give(Input::Change(sign_change(&key(b), base, &change)));
        if let Err(refusal) = heard {
            assert_eq!(done, Err(refusal));
            assert_eq!(self.newest().as_ref().map(body), before);
            return done;
        }
        let before = before.unwrap();
        let mut right = before.clone();
        for Mirror { discord, from, to } in wishes {
            let id = mirrored_channel(network(), discord);
            let there = right.audiences.iter_mut().find(|a| a.audience_id == id);
            match there {
                _ if !good_channel_name(&to) => {}
                // A channel of people.
                Some(a) if !a.is_bridged() => {}
                Some(a) if from.is_some() && a.initial_name == from => a.initial_name = Some(to),
                Some(_) => {}
                None => right.audiences.push(AudienceRecord {
                    audience_id: id,
                    members: right
                        .members
                        .iter()
                        .filter(|m| m.active)
                        .map(|m| m.member_id)
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    bridged: Some(true),
                    initial_name: Some(to),
                    archived: None,
                    dm_nonce: None,
                    original_members: None,
                }),
            }
        }
        let changed = right != before;
        right.version += u64::from(changed);
        assert_eq!(done, Ok(changed));
        assert_eq!(body(&self.newest().unwrap()), right);
        done
    }

    /// The person of a listed device, or why it is refused.
    fn sender(&self, d: usize) -> Result<MemberId, Refusal> {
        let newest = self.newest().ok_or(Refusal::NotSetUp)?;
        let (owner, active) = self.owner(d).ok_or(Refusal::DeviceUnknown)?;
        let members = body(&newest).members;
        let person = members.iter().find(|m| m.member_id == owner).unwrap();
        match (person.active, active) {
            (false, _) => Err(Refusal::PersonRemoved),
            (true, false) => Err(Refusal::DeviceRemoved),
            (true, true) => Ok(owner),
        }
    }

    /// Person `p` signs in on device `d`, whose proof is for `proven`.
    fn join(&mut self, p: usize, d: usize, proven: usize, name: &str) -> Done {
        let expected = self.person(p).and_then(|()| match self.owner(d) {
            _ if name.is_empty() => Err(Refusal::Name),
            Some((owner, _)) if owner != member(p) => Err(Refusal::DeviceTaken),
            Some((_, false)) => Err(Refusal::DeviceRemoved),
            // The proof is signed over the member of the login.
            _ if proven != p => Err(Refusal::Wrong),
            Some((_, true)) => Ok(false),
            None => Ok(true),
        });
        let login = Login {
            member: member(p),
            access: self.access[p],
        };
        assert_eq!(self.service.ask(&login).map(drop), self.person(p), "ask");
        let before = self.newest();
        let done = self.give(Input::Join(login, request(d, proven, name)));
        assert_eq!(
            done, expected,
            "person {p} on device {d}, proof of {proven}"
        );
        if done == Ok(true) {
            only_this_person(
                before.as_ref(),
                &body(&self.newest().unwrap()),
                member(p),
                d,
            );
        } else {
            assert_eq!(self.newest(), before);
        }
        done
    }

    fn change(&mut self, d: usize, wish: &Change) -> Done {
        let sender = self.sender(d);
        let before = self.newest();
        let base = version(self.rosters[d].as_ref());
        let sent = change(d, base, wish);
        let done = self.give(Input::Change(sent.clone()));
        match sender {
            Err(refusal) => assert_eq!(done, Err(refusal), "{wish:?}"),
            Ok(actor) => {
                let old = body(before.as_ref().unwrap());
                let now = body(&self.newest().unwrap());
                let by = Actor {
                    device: device(d),
                    key: key(d),
                    member: actor,
                    confirmed: self.confirmed(before.as_ref()).has(device(d)),
                };
                // An honest yes for a device in the network is always taken.
                if let Change::Approve { device, signature } = wish
                    && by.confirmed
                    && base == old.version
                    && honest_yes(&old, &key(d), *device, signature)
                    && old.devices.iter().any(|r| {
                        r.device_id == *device
                            && r.active
                            && matches!(r.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == actor)
                    })
                {
                    assert!(done.is_ok(), "yes to {device:?}: {done:?}");
                }
                let sure = self.confirmed(self.newest().as_ref());
                check_change(&old, &now, &by, &sure, wish, &done, base != old.version);
            }
        }
        // A copy never takes effect again.
        let once = self.newest();
        assert_ne!(self.give(Input::Change(sent)), Ok(true), "copy of {wish:?}");
        assert_eq!(self.newest(), once);
        done
    }
}

/// A login changes only its own person, and brings them into every channel.
fn only_this_person(before: Option<&SignedEnvelope>, now: &RosterBody, id: MemberId, d: usize) {
    let person = now.members.iter().find(|m| m.member_id == id).unwrap();
    for channel in &now.audiences {
        assert!(channel.members.contains(&id), "not in every channel");
    }
    let Some(old) = before.map(body) else {
        assert_eq!((now.members.len(), now.devices.len()), (1, 1));
        assert_eq!(person.role, Role::Founder);
        return;
    };
    let mut rest = now.clone();
    rest.version = old.version;
    rest.devices.retain(|r| r.device_id != device(d));
    if !old.members.iter().any(|m| m.member_id == id) {
        assert_eq!(person.role, Role::Member);
        rest.members.retain(|m| m.member_id != id);
    }
    // Which device was their first may have to be written down now.
    for (person, was) in rest.members.iter_mut().zip(&old.members) {
        if person.member_id == id {
            person.first.clone_from(&was.first);
        }
    }
    for (channel, was) in rest.audiences.iter_mut().zip(&old.audiences) {
        if !was.members.contains(&id) {
            channel.members.retain(|m| *m != id);
        }
    }
    assert_eq!(rest, old, "changed somebody else");
}

struct Actor {
    device: DeviceId,
    key: SigningKey,
    member: MemberId,
    confirmed: bool,
}

/// Who may do what, and what holds after an accepted change. `sure` are the
/// confirmed devices then.
fn check_change(
    old: &RosterBody,
    now: &RosterBody,
    by: &Actor,
    sure: &Confirmed,
    wish: &Change,
    done: &Done,
    stale: bool,
) {
    // Each wish of a bridge says itself on what it stands.
    let stale = stale && !matches!(wish, Change::Mirror { .. });
    let founder = by.confirmed && by.member == member(0);
    let role = |id| {
        let mut people = old.members.iter();
        people.find(|m| m.member_id == id).map(|m| m.role)
    };
    let admin = by.confirmed && role(by.member) == Some(Role::Admin);
    let listed = old
        .devices
        .iter()
        .any(|d| d.device_id == by.device && d.active)
        && old
            .members
            .iter()
            .any(|m| m.member_id == by.member && m.active);
    if matches!(wish, Change::Archive { id, .. } if *id == general(network())) && !stale {
        assert_eq!(*done, Err(Refusal::Channel(ChannelRefusal::General)));
    }
    if done.is_err() {
        assert_eq!(now, old, "refused, but changed");
        assert_eq!(*done == Err(Refusal::Stale), stale, "{wish:?}: {done:?}");
        // Any member who sees the present name may give a new one.
        if let Change::Rename { id, from, to } = wish
            && listed
            && good_channel_name(to)
        {
            let mut channels = old.audiences.iter();
            let fits =
                channels.any(|a| a.audience_id == *id && a.initial_name.as_ref() == Some(from));
            assert!(stale || !fits, "{wish:?}: {done:?}");
        }
        // Nobody removes the founder.
        let own = *wish == Change::Remove { member: member(0) }
            || matches!(wish, Change::SetAdmin { member: m, .. } if *m == member(0));
        let refused = *done == Err(Refusal::NotAllowed);
        // Nobody says yes for another person's device, or with a signature
        // that is not made for this one.
        let approves = matches!(wish, Change::Approve { device, signature }
            if !honest_yes(old, &by.key, *device, signature)
                || !old.devices.iter().any(|r| r.device_id == *device
                    && matches!(r.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == by.member)));
        let special = matches!(
            wish,
            Change::LetBridgeIn { .. } | Change::LetHouseIn { .. } | Change::Mirror { .. }
        );
        assert!(refused || stale || !special, "{wish:?}: {done:?}");
        assert!(
            !(refused && founder) || own || approves || special,
            "{wish:?}"
        );
        assert!(*done != Err(Refusal::Unconfirmed) || !by.confirmed);
        // The app must not take this for the removal of its own device.
        if let Change::Approve { device, .. } = wish {
            let mut devices = old.devices.iter();
            let gone = devices.any(|r| r.device_id == *device && !r.active);
            assert_eq!(*done == Err(Refusal::RemovedAlready), gone && !stale);
        }
        if let Change::SetAdmin { member, admin } = wish
            && !stale
        {
            let mut people = old.members.iter();
            let person = people.find(|m| m.member_id == *member);
            let gone = person.is_some_and(|m| !m.active);
            assert_eq!(*done == Err(Refusal::RemovedAlready), gone);
            assert_eq!(*done == Err(Refusal::UnknownMember), person.is_none());
            // The founder can always take the role away, but gives it only
            // to somebody with a confirmed device.
            let mut devices = old.devices.iter();
            let confirmed = devices.any(|d| {
                d.active && sure.has(d.device_id)
                    && matches!(d.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == *member)
            });
            let unsure = founder
                && person.is_some_and(|m| m.active)
                && *member != by.member
                && *admin
                && !confirmed;
            assert_eq!(*done == Err(Refusal::NoConfirmedDevice), unsure);
        }
        return;
    }
    if *done == Ok(true) {
        let own = |d: &DeviceId| {
            let device = old.devices.iter().find(|r| r.device_id == *d).unwrap();
            matches!(device.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == by.member)
        };
        let may = match wish {
            // Whoever came by login removes only itself.
            Change::RemoveDevice { device } if own(device) => by.confirmed || *device == by.device,
            // Nobody else can say yes, not even the founder.
            Change::Approve { device, .. } => by.confirmed && own(device),
            // Any member, also on a device that came by login.
            Change::Rename { .. } => listed,
            Change::Create { .. } | Change::Archive { .. } | Change::LetIn { .. } => {
                founder || admin
            }
            Change::SetAdmin { .. } => founder,
            // An admin removes only plain members and their devices.
            Change::Remove { member } => founder || admin && role(*member) == Some(Role::Member),
            Change::RemoveDevice { device } => {
                let mut devices = old.devices.iter();
                let found = devices.find(|r| r.device_id == *device);
                let owner = found.and_then(|r| {
                    if let DeviceKind::MemberDevice { member_id, .. } = r.kind {
                        Some(member_id)
                    } else {
                        None
                    }
                });
                founder || admin && owner.and_then(role) == Some(Role::Member)
            }
            Change::LetBridgeIn { .. } | Change::LetHouseIn { .. } | Change::Mirror { .. } => false,
        };
        assert!(may, "{wish:?} by somebody without the right");
        assert!(!stale, "{wish:?} on an old base");
    }
    let channel = |id| now.audiences.iter().find(|a| a.audience_id == id).unwrap();
    let active = |id| now.members.iter().any(|m| m.member_id == id && m.active);
    assert!(!channel(general(network())).is_archived(), "{wish:?}");
    match wish {
        Change::Create { id, name } => assert_eq!(channel(*id).initial_name.as_ref(), Some(name)),
        Change::Rename { id, to, .. } => assert_eq!(channel(*id).initial_name.as_ref(), Some(to)),
        Change::Archive { id, archived } => assert_eq!(channel(*id).is_archived(), *archived),
        Change::Remove { member } => assert!(!active(*member)),
        Change::SetAdmin { member, admin } => {
            let role = if *admin { Role::Admin } else { Role::Member };
            let mut people = now.members.iter();
            assert!(people.any(|m| m.member_id == *member && m.active && m.role == role));
        }
        Change::LetIn { member } => {
            assert!(active(*member));
            for channel in &now.audiences {
                assert!(channel.members.contains(member), "let in, but not here");
            }
        }
        Change::RemoveDevice { device } => {
            let mut devices = now.devices.iter();
            assert!(devices.any(|r| r.device_id == *device && !r.active));
        }
        Change::Approve { device, .. } => {
            let mut devices = now.devices.iter();
            let found = devices.find(|r| r.device_id == *device && r.active);
            // A first device needs no approval, and gets none.
            let signed = *done == Ok(true);
            assert!(found.is_some_and(|r| r.is_approved() || !signed));
            assert!(sure.has(*device));
        }
        Change::LetBridgeIn { .. } | Change::LetHouseIn { .. } | Change::Mirror { .. } => {
            panic!("taken from a person")
        }
    }
}

fn said(done: &Done) -> String {
    match done {
        Ok(true) => "signed".into(),
        Ok(false) => "holds".into(),
        Err(refusal) => format!("{refusal:?}"),
    }
}

/// The yes of device `d`, mostly for the other one of the person.
fn draw_approval(tc: &TestCase, w: &World, d: usize) -> Change {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let target = if pick(5) > 0 {
        (d + PEOPLE) % DEVICES
    } else {
        pick(DEVICES)
    };
    let signs = if pick(10) > 0 { d } else { pick(DEVICES) };
    let owner = w
        .owner(target)
        .map_or(member(d % PEOPLE), |(owner, _)| owner);
    let made = request(target, target % PEOPLE, "name");
    let approval =
        sign_principal_approval(&key(signs), network(), owner, made.device, made.key).unwrap();
    let DeviceProvenance::PrincipalApproved { signature, .. } = approval else {
        panic!("not an approval")
    };
    Change::Approve {
        device: made.device,
        signature,
    }
}

fn draw_change(tc: &TestCase, w: &World, d: usize) -> (&'static str, Change) {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let channels = w.newest().map(|r| body(&r).audiences).unwrap_or_default();
    let fresh = derive_channel_id(network(), [pick(3) as u8; 32]);
    let (id, from) = match channels.get(pick(channels.len() + 1)) {
        Some(a) => (a.audience_id, a.initial_name.clone().unwrap()),
        None => (fresh, "tea".into()),
    };
    let to = ["tea", "🫖 Tea Time", "茶", ""][pick(4)].to_owned();
    let member = member(pick(PEOPLE));
    match pick(17) {
        14.. => {
            let admin = pick(3) > 0;
            ("role", Change::SetAdmin { member, admin })
        }
        0 | 1 => (
            "create",
            Change::Create {
                id: fresh,
                name: to,
            },
        ),
        2 | 12 | 13 => ("rename", Change::Rename { id, from, to }),
        3 => {
            let archived = tc.draw(gs::booleans());
            ("archive", Change::Archive { id, archived })
        }
        4 | 5 => ("remove", Change::Remove { member }),
        6 => {
            let members = w.newest().map(|r| body(&r).members).unwrap_or_default();
            let removed = members.iter().find(|m| !m.active).map(|m| m.member_id);
            let member = removed.unwrap_or(member);
            ("let in", Change::LetIn { member })
        }
        7..=9 => ("yes", draw_approval(tc, w, d)),
        10 => {
            let device = device((d + PEOPLE) % DEVICES);
            ("remove own device", Change::RemoveDevice { device })
        }
        _ => {
            let device = device(pick(DEVICES));
            ("remove device", Change::RemoveDevice { device })
        }
    }
}

/// What a bridge, the holder of the key or a person asks about a bridge.
fn bridge_step(tc: &TestCase, w: &mut World, d: usize) {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    // Mostly the one that is there.
    let b = w
        .bridge()
        .filter(|_| pick(5) > 0)
        .map_or(BRIDGES[pick(2)], |(b, _)| b);
    let names = ["general", "tea", "🫖 Tea Time", ""];
    let draw_mirror = |w: &World| {
        let channels = w.newest().map(|r| body(&r).audiences).unwrap_or_default();
        let wish = |_| {
            let discord = pick(3) as u64;
            let id = mirrored_channel(network(), discord);
            let there = channels.iter().find(|a| a.audience_id == id);
            let from = match pick(5) {
                0 => None,
                1 => Some("another".into()),
                _ => there.and_then(|a| a.initial_name.clone()),
            };
            let to = names[pick(4)].into();
            Mirror { discord, from, to }
        };
        (0..pick(4)).map(wish).collect::<Vec<_>>()
    };
    let mirrored = |w: &World| -> Vec<_> {
        let all = w.newest().map(|r| body(&r).audiences).unwrap_or_default();
        all.into_iter().filter(|a| a.is_bridged()).collect()
    };
    match pick(15) {
        // The app of an admin may give a new channel any ID, also the one that
        // the bridge would give. The bridge leaves that channel alone.
        12.. if pick(3) == 0 => {
            let d = PEOPLE * pick(2);
            if w.sender(d).is_ok() {
                w.hear(d);
            }
            let discord = pick(3) as u64;
            let id = mirrored_channel(network(), discord);
            let name: String = names[pick(2)].into();
            let to = names[1 + pick(2)].into();
            let done = w.change(
                d,
                &Change::Create {
                    id,
                    name: name.clone(),
                },
            );
            tc.event(format!("people take a mirrored ID: {}", said(&done)));
            let from = Some(name);
            let wish = Mirror { discord, from, to };
            if w.mirror(b, vec![wish]) == Ok(false) && done == Ok(true) {
                tc.event("bridge leaves a channel of people alone");
            }
        }
        12.. => {
            let there = mirrored(w);
            if there.is_empty() {
                return;
            }
            let d = PEOPLE * pick(2);
            if w.sender(d).is_ok() {
                w.hear(d);
            }
            let there = &there[pick(there.len())];
            let (id, archived) = (there.audience_id, pick(4) > 0);
            let done = w.change(d, &Change::Archive { id, archived });
            tc.event(format!("archive a mirrored one: {}", said(&done)));
            // The bridge renames it. That brings no channel back.
            let discord = (0..3).find(|&n| mirrored_channel(network(), n) == id);
            let wish = Mirror {
                discord: discord.unwrap(),
                from: there.initial_name.clone(),
                to: names[pick(3)].into(),
            };
            if w.mirror(b, vec![wish]) == Ok(true) && archived && done.is_ok() {
                tc.event("bridge renames an archived one");
            }
        }
        0 | 1 => tc.event(format!(
            "bridge let in: {}",
            said(&w.bridge_by_key(b, true))
        )),
        2 if pick(2) == 0 => tc.event(format!(
            "bridge removed by the key: {}",
            said(&w.bridge_by_key(b, false))
        )),
        2..=4 => {
            let Request { device, key, .. } = request(b, 0, "");
            let (verb, wish) = match pick(3) {
                0 => (
                    "person lets a bridge in",
                    Change::LetBridgeIn { device, key },
                ),
                1 => {
                    let channels = draw_mirror(w);
                    ("person mirrors", Change::Mirror { channels })
                }
                _ => ("person removes the bridge", Change::RemoveDevice { device }),
            };
            if pick(4) > 0 && w.sender(d).is_ok() {
                w.hear(d);
            }
            let done = w.change(d, &wish);
            tc.event(format!("{verb}: {}", said(&done)));
        }
        5 => {
            let own = w.rosters[b].clone();
            let done = w.give(Input::Read(read(b, own.as_ref())));
            assert_eq!(done, w.heard(b).map(|()| false));
            assert_eq!(w.service.listed(device(b)), w.heard(b));
            tc.event(format!("bridge reads: {}", said(&done)));
        }
        6 => {
            let base = version(w.newest().as_ref());
            let (_, wish) = draw_change(tc, w, d);
            let before = w.newest();
            let done = w.give(Input::Change(sign_change(&key(b), base, &wish)));
            assert!(done.is_err(), "a bridge did {wish:?}: {done:?}");
            assert_eq!(w.newest(), before);
            tc.event(format!("bridge asks for another change: {}", said(&done)));
        }
        _ => {
            let wishes = draw_mirror(w);
            let done = w.mirror(b, wishes);
            tc.event(format!("bridge mirrors: {}", said(&done)));
        }
    }
    if pick(6) > 0 {
        w.hear(b);
    }
}

/// The key holder asks on a current or old roster. A person may remove
/// House as usual, but even the founder's own device cannot admit it.
fn house_step(tc: &TestCase, w: &mut World, d: usize) {
    let member = HouseLine::member(network(), device(HOUSE));
    let pick = tc.draw(gs::integers::<u8>().max_value(7));
    let before = w.newest();
    let version = version(before.as_ref());
    let wish = house(HOUSE);
    let done = match pick {
        0 => w.change(d, &wish),
        1 => w.change(0, &Change::Remove { member }),
        2 => w.change(
            0,
            &Change::RemoveDevice {
                device: device(HOUSE),
            },
        ),
        _ => {
            let base = version.saturating_sub(u64::from(pick == 3));
            let sent = sign_change(&signer(), base, &wish);
            let expected = match w.sender(HOUSE) {
                Err(Refusal::NotSetUp) => Err(Refusal::NotSetUp),
                _ if base != version => Err(Refusal::Stale),
                Err(Refusal::DeviceUnknown) => Ok(true),
                other => other.map(|_| false),
            };
            let done = w.give(Input::Change(sent.clone()));
            assert_eq!(done, expected);
            if done == Ok(true) {
                let now = body(&w.newest().unwrap());
                only_this_person(before.as_ref(), &now, member, HOUSE);
                assert_eq!(w.sender(HOUSE), Ok(member));
                assert_eq!(w.service.listed(device(HOUSE)), Ok(()));
                assert_eq!(w.give(Input::Change(sent)), Err(Refusal::Stale));
            } else {
                assert_eq!(w.newest(), before);
            }
            done
        }
    };
    tc.event(format!("House {pick}: {}", said(&done)));
}

#[hegel::test(test_cases = 1000, show_statistics = true)]
fn the_service_follows_its_tables(tc: TestCase) {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let mut w = World::new();
    // Mostly a network that people are in already.
    if pick(4) > 0 {
        for p in 0..PEOPLE - 1 {
            assert_eq!(w.join(p, p, p, "name"), Ok(true));
            w.hear(p);
        }
        // And often one that mirrors channels already.
        if pick(2) > 0 {
            assert_eq!(w.bridge_by_key(BRIDGES[0], true), Ok(true));
            w.hear(BRIDGES[0]);
            let (from, to) = (None, "tea".into());
            let first = Mirror {
                discord: 0,
                from,
                to,
            };
            assert_eq!(w.mirror(BRIDGES[0], vec![first]), Ok(true));
        }
    }
    for _ in 0..pick(50) {
        let (p, mut d) = (pick(PEOPLE), pick(DEVICES));
        match pick(29) {
            27.. => house_step(&tc, &mut w, d),
            21.. => bridge_step(&tc, &mut w, d),
            0 => {
                if p > 0 {
                    w.access[p] = [Access::NoRole, Access::Role][pick(2)];
                }
                continue;
            }
            1 => {
                // An older storage comes back, or seldom none.
                let old = pick(w.stored.len() + 1);
                let saved = w.stored.get(if pick(4) > 0 { old } else { w.stored.len() });
                let saved = saved.cloned();
                tc.event(if saved.is_some() { "fell back" } else { "lost" });
                w.service = start(saved);
                continue;
            }
            20 => {
                d = if pick(4) > 0 { PEOPLE * (d % 2) } else { d };
                let done = w.founder_lost(d);
                tc.event(format!("founder lost: {}", said(&done)));
            }
            2..=6 => {
                // Mostly on an own device, with the proof for this login.
                if pick(5) > 0 {
                    d = p + PEOPLE * (d % 2);
                }
                let proven = if pick(10) == 0 { pick(PEOPLE) } else { p };
                let name = if pick(12) == 0 { "" } else { "name" };
                let done = w.join(p, d, proven, name);
                tc.event(format!("join: {}", said(&done)));
            }
            7..=9 => {
                let (own, before) = (w.rosters[d].clone(), w.newest());
                let done = w.give(Input::Read(read(d, own.as_ref())));
                let newer = version(before.as_ref()).max(version(own.as_ref()));
                assert_eq!(version(w.newest().as_ref()), newer);
                assert_eq!(done, w.sender(d).map(|_| false));
                tc.event(format!("read: {}", said(&done)));
            }
            _ => {
                // Mostly a device of the founder, which has the newest roster.
                if pick(4) > 0 {
                    d = PEOPLE * (d % 2);
                }
                if pick(4) > 0 && w.sender(d).is_ok() {
                    w.hear(d);
                }
                let (verb, wish) = draw_change(&tc, &w, d);
                let done = w.change(d, &wish);
                tc.event(format!("{verb}: {}", said(&done)));
            }
        }
        // Otherwise the answer is lost on the way.
        if pick(6) > 0 {
            w.hear(d);
        }
    }
    settle(w);
}

/// From every state each person gets in: every device starts once, the owner
/// lets in whoever was removed, and all sign in with new keys.
fn settle(mut w: World) {
    for d in 0..DEVICES {
        drop(w.give(Input::Read(read(d, w.rosters[d].as_ref()))));
    }
    w.access = [Access::Role; PEOPLE];
    w.access[0] = Access::Founder;
    let fresh = |p: usize| DEVICES + p;
    let mut rosters = Vec::new();
    for p in 0..PEOPLE {
        if w.person(p) == Err(Refusal::PersonRemoved) {
            let let_in = Change::LetIn { member: member(p) };
            w.hear(fresh(0));
            assert_eq!(w.change(fresh(0), &let_in), Ok(true));
        }
        assert_eq!(w.join(p, fresh(p), p, "name"), Ok(true));
        if p == 0 {
            // The founder has lost all the others.
            for d in 0..DEVICES {
                if w.owner(d) == Some((member(0), true)) {
                    assert_eq!(w.founder_lost(d), Ok(true));
                }
            }
        }
        rosters.push(w.newest());
    }
    // After one more start all have the same roster, whatever they had.
    let newest = w.newest();
    for (p, roster) in rosters.iter().enumerate() {
        let started = w.give(Input::Read(read(fresh(p), roster.as_ref())));
        assert_eq!(started, Ok(false));
        assert_eq!(w.newest(), newest);
    }
}

#[test]
fn only_the_key_holder_can_admit_house_and_only_on_the_roster_seen() {
    let mut w = World::new();
    let wish = house(HOUSE);
    let ask = |base, wish: &Change| Input::Change(sign_change(&signer(), base, wish));
    assert_eq!(w.give(ask(0, &wish)), Err(Refusal::NotSetUp));
    assert_eq!(w.join(0, 0, 0, "Founder"), Ok(true));
    let pending = ask(1, &wish);
    assert_eq!(w.join(1, 1, 1, "Friend"), Ok(true));
    assert_eq!(w.give(pending), Err(Refusal::Stale));
    w.hear(0);
    let admin = Change::SetAdmin {
        member: member(1),
        admin: true,
    };
    assert_eq!(w.change(0, &admin), Ok(true));
    assert_eq!(w.bridge_by_key(BRIDGES[0], true), Ok(true));
    assert_eq!(w.join(2, 2, 2, "House"), Ok(true));
    let member = HouseLine::member(network(), device(HOUSE));
    let before = w.newest();
    let base = version(before.as_ref());
    for d in [0, 1, 2, BRIDGES[0]] {
        let asked = Input::Change(change(d, base, &wish));
        assert_eq!(w.give(asked), Err(Refusal::NotAllowed));
    }
    // Both a device that belongs to someone and a wrong enrollment proof.
    assert_eq!(w.give(ask(base, &house(2))), Err(Refusal::DeviceTaken));
    let Request {
        device, key, proof, ..
    } = request(HOUSE, 2, "House");
    let wrong = Change::LetHouseIn { device, key, proof };
    assert_eq!(w.give(ask(base, &wrong)), Err(Refusal::Wrong));
    assert_eq!(w.newest(), before);

    let sent = ask(base, &wish);
    assert_eq!(w.give(sent.clone()), Ok(true));
    let joined = w.newest();
    let now = body(joined.as_ref().unwrap());
    only_this_person(before.as_ref(), &now, member, HOUSE);
    assert_eq!(w.owner(HOUSE), Some((member, true)));
    assert_eq!(w.give(sent), Err(Refusal::Stale));
    assert_eq!(w.give(ask(now.version, &wish)), Ok(false));
    assert!(w.give(ask(now.version, &wrong)).is_err());
    assert_eq!(w.newest(), joined);
    assert_eq!(w.give(Input::Read(read(HOUSE, None))), Ok(false));
    // An admin removes it as an ordinary member. No old device comes back.
    w.hear(1);
    assert_eq!(w.change(1, &Change::Remove { member }), Ok(true));
    assert_eq!(
        w.give(ask(now.version + 1, &wish)),
        Err(Refusal::PersonRemoved)
    );
    w.hear(1);
    assert_eq!(w.change(1, &Change::LetIn { member }), Ok(true));
    assert_eq!(
        w.give(ask(now.version + 2, &wish)),
        Err(Refusal::DeviceRemoved)
    );
}

#[test]
fn repeating_approval_preserves_a_later_display_name() {
    let mut w = World::new();
    assert_eq!(w.join(0, 0, 0, "Founder"), Ok(true));
    let member = HouseLine::member(network(), device(HOUSE));
    let line = HouseLine::new(network(), for_member(HOUSE, member, "House"));
    let wish = line.change(network()).unwrap();
    let ask = |base| Input::Change(sign_change(&signer(), base, &wish));
    assert_eq!(w.give(ask(1)), Ok(true));
    let mut next = body(w.service.newest().unwrap());
    let person = next
        .members
        .iter_mut()
        .find(|m| m.member_id == member)
        .unwrap();
    assert_eq!(person.display_name.as_deref(), Some("House"));
    person.display_name = Some("Library".into());
    next.version += 1;
    let renamed = sign_roster(&signer(), &next).unwrap();
    let mut service = start(Some(renamed.clone()));
    assert!(matches!(line.ask(&service), Ok(Answer::Holds)));
    assert!(matches!(service.step(ask(next.version)), Ok(Answer::Holds)));
    assert_eq!(service.newest(), Some(&renamed));
}

#[test]
fn a_house_device_cannot_join_an_existing_person_by_id() {
    let mut w = World::new();
    assert_eq!(w.join(0, 0, 0, "Founder"), Ok(true));
    let member = HouseLine::member(network(), device(HOUSE));
    let login = Login {
        member,
        access: Access::Role,
    };
    let join = Input::Join(login, for_member(1, member, "House"));
    assert_eq!(w.give(join), Ok(true));
    let before = w.newest();
    let ask = Input::Change(sign_change(&signer(), 2, &house(HOUSE)));
    assert_eq!(w.give(ask), Err(Refusal::DeviceTaken));
    assert_eq!(w.newest(), before);
}

/// A change as an app writes it: the number of the wish, then its fields.
fn written(number: u8, fields: &[u8]) -> Vec<u8> {
    let start: &[u8] = &[0x82, number];
    [start, fields].concat()
}

/// Apps that are out there send these bytes, so a new change comes after them.
/// One that this service does not know yet is refused with a word.
#[test]
fn the_changes_of_older_apps_keep_their_bytes() {
    let id = AudienceId::from_bytes([1; 32]);
    let bytes = |n: u8| [&[0x58, 32][..], &[n; 32]].concat();
    let text = |s: &str| [&[0x60 + s.len() as u8], s.as_bytes()].concat();
    let array = |parts: &[Vec<u8>]| [vec![0x80 + parts.len() as u8], parts.concat()].concat();
    let (yes, name) = (vec![0xf5], "tea".to_owned());
    let device = DeviceId::from_bytes([2; 32]);
    let signature = [&[0x58, 64][..], &[3; 64]].concat();
    let old = [
        (
            Change::Create {
                id,
                name: name.clone(),
            },
            array(&[bytes(1), text("tea")]),
        ),
        (
            Change::Rename {
                id,
                from: name,
                to: "x".into(),
            },
            array(&[bytes(1), text("tea"), text("x")]),
        ),
        (
            Change::Archive { id, archived: true },
            array(&[bytes(1), yes.clone()]),
        ),
        (Change::Remove { member: member(1) }, array(&[bytes(2)])),
        (Change::LetIn { member: member(1) }, array(&[bytes(2)])),
        (Change::RemoveDevice { device }, array(&[bytes(2)])),
        (
            Change::Approve {
                device,
                signature: [3; 64].into(),
            },
            array(&[bytes(2), signature.clone()]),
        ),
        (
            Change::SetAdmin {
                member: member(1),
                admin: true,
            },
            array(&[bytes(2), yes]),
        ),
        (
            Change::LetBridgeIn {
                device,
                key: X25519Public::from_bytes([4; 32]),
            },
            array(&[bytes(2), bytes(4)]),
        ),
        (Change::Mirror { channels: vec![] }, array(&[array(&[])])),
    ];
    for (number, (change, fields)) in old.iter().enumerate() {
        assert_eq!(
            wire::encode(change).unwrap(),
            written(number as u8, fields),
            "{change:?}"
        );
        sign_change(&signer(), 1, change)
            .verify_and_decode::<BeforeRequest>(DOMAIN_CHANGE)
            .unwrap();
    }
    let house = Change::LetHouseIn {
        device,
        key: X25519Public::from_bytes([4; 32]),
        proof: DeviceEnrollmentProof {
            signature: [3; 64].into(),
        },
    };
    let proof = [vec![0xa1, 0], signature].concat();
    let bytes = written(10, &array(&[bytes(2), bytes(4), proof]));
    assert_eq!(wire::encode(&house).unwrap(), bytes);
    let old = sign_change(&signer(), 1, &house)
        .verify_and_decode::<BeforeRequest>(DOMAIN_CHANGE)
        .map(drop)
        .map_err(Refusal::from);
    assert_eq!(old, Err(Refusal::Wrong));
    let mut service = start(None);
    let person = Login {
        member: member(0),
        access: Access::Founder,
    };
    let Ok(Answer::Sign(next)) = service.step(Input::Join(person, request(0, 0, "name"))) else {
        panic!("not let in")
    };
    let signature = signer().sign(&next.message()).to_bytes();
    service.signed(next, signature).unwrap();
    let newest = service.newest().cloned();
    let later = LaterRequest {
        network: network(),
        base: 1,
        change: LaterChange::New,
    };
    for signs in [key(0), signer()] {
        let asked = SignedEnvelope::sign(&signs, DOMAIN_CHANGE, &later).unwrap();
        let answer = service.step(Input::Change(asked)).map(drop);
        assert_eq!(answer, Err(Refusal::Wrong));
    }
    assert_eq!(service.newest().cloned(), newest);
}

#[derive(minicbor::Decode)]
#[cbor(map)]
struct BeforeRequest {
    #[n(0)]
    _network: NetworkId,
    #[n(1)]
    _base: u64,
    #[n(2)]
    _change: BeforeHouse,
}

/// The previous decoder knows these ten tags. It skips the fields of
/// known changes, but has no variant for House.
#[derive(minicbor::Decode)]
enum BeforeHouse {
    #[n(0)]
    Create,
    #[n(1)]
    Rename,
    #[n(2)]
    Archive,
    #[n(3)]
    Remove,
    #[n(4)]
    LetIn,
    #[n(5)]
    RemoveDevice,
    #[n(6)]
    Approve,
    #[n(7)]
    SetAdmin,
    #[n(8)]
    LetBridgeIn,
    #[n(9)]
    Mirror,
}

/// `ChangeRequest` of a version that has one more change.
#[derive(minicbor::Encode)]
#[cbor(map)]
struct LaterRequest {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    base: u64,
    #[n(2)]
    change: LaterChange,
}

#[derive(minicbor::Encode)]
enum LaterChange {
    #[n(11)]
    New,
}
