//! A drawn history of a service with its people and devices, against the
//! tables "Inputs" and "At the service" of `doc/design/membership.md`.

use ed25519_dalek::{Signer, SigningKey};
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::*;
use lalia_proto::roster::*;
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::service::*;
use lalia_proto::signer::{ChannelRefusal, good_channel_name};
use lalia_proto::wire::{self, SignedEnvelope};
use std::collections::HashMap;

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
    let encryption = X25519Secret::from_bytes([d as u8 + 1; 32]).public_key();
    Request {
        name: name.into(),
        device: device(d),
        key: encryption,
        proof: sign_device_enrollment(&key(d), network(), member(owner), encryption).unwrap(),
    }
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
        let DeviceKind::MemberDevice { member_id, .. } = record.kind else {
            panic!("only members sign in")
        };
        Some((member_id, record.active))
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
            only_this_person(before.as_ref(), &body(&self.newest().unwrap()), p, d);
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
fn only_this_person(before: Option<&SignedEnvelope>, now: &RosterBody, p: usize, d: usize) {
    let id = member(p);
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
    let founder = by.confirmed && by.member == member(0);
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
        let own = *wish == Change::Remove { member: member(0) };
        let refused = *done == Err(Refusal::NotAllowed);
        // Nobody says yes for another person's device, or with a signature
        // that is not made for this one.
        let approves = matches!(wish, Change::Approve { device, signature }
            if !honest_yes(old, &by.key, *device, signature)
                || !old.devices.iter().any(|r| r.device_id == *device
                    && matches!(r.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == by.member)));
        assert!(!(refused && founder) || own || approves, "{wish:?}");
        assert!(*done != Err(Refusal::Unconfirmed) || !by.confirmed);
        // The app must not take this for the removal of its own device.
        if let Change::Approve { device, .. } = wish {
            let mut devices = old.devices.iter();
            let gone = devices.any(|r| r.device_id == *device && !r.active);
            assert_eq!(*done == Err(Refusal::RemovedAlready), gone && !stale);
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
            Change::Create { .. }
            | Change::Archive { .. }
            | Change::Remove { .. }
            | Change::LetIn { .. }
            | Change::RemoveDevice { .. } => founder,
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
    match pick(14) {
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

#[hegel::test(test_cases = 1000, show_statistics = true)]
fn the_service_follows_its_tables(tc: TestCase) {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let mut access = [Access::Role; PEOPLE];
    access[0] = Access::Founder;
    let mut w = World {
        service: start(None),
        access,
        rosters: vec![None; DEVICES + PEOPLE],
        stored: Vec::new(),
        confirmed: HashMap::new(),
    };
    // Mostly a network that people are in already.
    if pick(4) > 0 {
        for p in 0..PEOPLE - 1 {
            assert_eq!(w.join(p, p, p, "name"), Ok(true));
            w.hear(p);
        }
    }
    for _ in 0..pick(50) {
        let (p, mut d) = (pick(PEOPLE), pick(DEVICES));
        match pick(21) {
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
