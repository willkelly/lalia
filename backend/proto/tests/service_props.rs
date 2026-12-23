//! A drawn history of a service with its people and devices, against the
//! tables "Inputs" and "At the service" of `doc/design/membership.md`.

use ed25519_dalek::{Signer, SigningKey};
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::*;
use lalia_proto::roster::*;
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::service::*;
use lalia_proto::wire::{self, SignedEnvelope};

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
    let request = ChangeRequest {
        network: network(),
        base,
        change: change.clone(),
    };
    SignedEnvelope::sign(&key(d), DOMAIN_CHANGE, &request).unwrap()
}

struct World {
    service: Service,
    access: [Access; PEOPLE],
    /// The roster on each device.
    rosters: Vec<Option<SignedEnvelope>>,
    /// Every roster that was stored, for a storage that falls back.
    stored: Vec<SignedEnvelope>,
}

impl World {
    fn newest(&self) -> Option<SignedEnvelope> {
        self.service.newest().cloned()
    }

    /// One input, with what holds for every one. True if something was signed.
    fn give(&mut self, input: Input) -> Done {
        let before = self.newest();
        let signed = match self.service.step(input)? {
            Answer::Holds => false,
            Answer::Sign(next) => {
                assert_eq!(self.newest(), before, "stored before it was signed");
                let signature = signer().sign(&next.message()).to_bytes();
                self.service.signed(next, signature).unwrap();
                let version = |r: Option<SignedEnvelope>| version(r.as_ref());
                assert_eq!(version(self.newest()), version(before.clone()) + 1);
                true
            }
        };
        let newest = self.newest().unwrap();
        if before.as_ref() != Some(&newest) {
            self.stored.push(newest);
        }
        Ok(signed)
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
                check_change(&old, &now, actor, wish, &done, base != old.version);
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
    for (channel, was) in rest.audiences.iter_mut().zip(&old.audiences) {
        if !was.members.contains(&id) {
            channel.members.retain(|m| *m != id);
        }
    }
    assert_eq!(rest, old, "changed somebody else");
}

/// Who may do what, and what holds after an accepted change.
fn check_change(
    old: &RosterBody,
    now: &RosterBody,
    actor: MemberId,
    wish: &Change,
    done: &Done,
    stale: bool,
) {
    let founder = actor == member(0);
    if done.is_err() {
        assert_eq!(now, old, "refused, but changed");
        assert_eq!(*done == Err(Refusal::Stale), stale, "{wish:?}: {done:?}");
        // Nobody removes the founder.
        let own = *wish == Change::Remove { member: member(0) };
        let refused = *done == Err(Refusal::NotAllowed);
        assert!(!(refused && founder) || own, "{wish:?}");
        return;
    }
    if *done == Ok(true) {
        let own = |d: &DeviceId| {
            let device = old.devices.iter().find(|r| r.device_id == *d).unwrap();
            matches!(device.kind, DeviceKind::MemberDevice { member_id, .. } if member_id == actor)
        };
        let may = founder || matches!(wish, Change::RemoveDevice { device } if own(device));
        assert!(may, "{wish:?} by somebody without the right");
        assert!(!stale, "{wish:?} on an old base");
    }
    let channel = |id| now.audiences.iter().find(|a| a.audience_id == id).unwrap();
    let active = |id| now.members.iter().any(|m| m.member_id == id && m.active);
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
    }
}

fn said(done: &Done) -> String {
    match done {
        Ok(true) => "signed".into(),
        Ok(false) => "holds".into(),
        Err(refusal) => format!("{refusal:?}"),
    }
}

fn draw_change(tc: &TestCase, w: &World) -> (&'static str, Change) {
    let pick = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let channels = w.newest().map(|r| body(&r).audiences).unwrap_or_default();
    let fresh = derive_channel_id(network(), [pick(3) as u8; 32]);
    let (id, from) = match channels.get(pick(channels.len() + 1)) {
        Some(a) => (a.audience_id, a.initial_name.clone().unwrap()),
        None => (fresh, "tea".into()),
    };
    let to = ["tea", "soup", "cake", ""][pick(4)].to_owned();
    let member = member(pick(PEOPLE));
    match pick(8) {
        0 | 1 => (
            "create",
            Change::Create {
                id: fresh,
                name: to,
            },
        ),
        2 => ("rename", Change::Rename { id, from, to }),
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
        match pick(20) {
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
                let (verb, wish) = draw_change(&tc, &w);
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
