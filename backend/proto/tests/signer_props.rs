//! The signer checks all requests of one wish once. A drawn history of wishes
//! compares that with a check after each request.

use ed25519_dalek::SigningKey;
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::ids::*;
use lalia_proto::roster::*;
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::signer::{
    ChannelChange, Newcomer, Refusal, Wish, good_channel_name, login, propose, requests,
};
use lalia_proto::wire::SignedEnvelope;
use std::collections::BTreeSet;

#[path = "support/confirmed.rs"]
mod confirmed;
use confirmed::{Confirmed, honest_yes};
#[path = "support/newer.rs"]
mod newer;
use newer::{PLACES, newer};

/// Few enough that wishes meet: 0 founds the network.
const PEOPLE: u8 = 5;
const DEVICES: u8 = 8;

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n + 1; 32])
}

fn member(n: u8) -> MemberId {
    MemberId::from_bytes([n + 1; 32])
}

fn channel(n: u8) -> AudienceId {
    derive_channel_id(network(), [n; 32])
}

fn encryption(n: u8) -> X25519Public {
    X25519Secret::from_bytes([n + 1; 32]).public_key()
}

/// The device asks for `owner`, its proof was made for `proven`.
fn newcomer(owner: u8, device: u8, proven: u8) -> Newcomer {
    let signing = key(device);
    let key = encryption(device);
    Newcomer {
        member: member(owner),
        name: Some(format!("person {owner}")),
        device: DeviceId::from_bytes(signing.verifying_key().to_bytes()),
        key,
        proof: sign_device_enrollment(&signing, network(), member(proven), key).unwrap(),
    }
}

fn founded() -> RosterBody {
    let first = newcomer(0, 0, 0);
    let device = DeviceRecord {
        device_id: first.device,
        active: true,
        kind: DeviceKind::MemberDevice {
            member_id: first.member,
            enc_key: first.key,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: None,
        },
    };
    let general = AudienceRecord {
        audience_id: channel(0),
        members: vec![first.member],
        bridged: Some(false),
        initial_name: Some("General".into()),
        archived: None,
        dm_nonce: None,
        original_members: None,
    };
    create_initial_roster(
        network(),
        first.member,
        first.name,
        device,
        first.proof,
        vec![general],
    )
    .unwrap()
}

/// A ask can be asked again, so it is made from what was drawn.
#[derive(Debug, Clone, Copy)]
struct Ask {
    kind: u8,
    person: u8,
    device: u8,
    proven: u8,
    channel: u8,
    names: [u8; 2],
    on: bool,
}

impl Ask {
    fn draw(tc: &TestCase) -> Self {
        let below = |n: u8| tc.draw(gs::integers::<u8>().max_value(n - 1));
        let person = below(PEOPLE);
        Self {
            kind: below(21),
            person,
            device: below(DEVICES),
            // Seldom the proof of another person.
            proven: if below(8) == 0 { below(PEOPLE) } else { person },
            channel: below(4),
            names: [below(4), below(4)],
            on: tc.draw(gs::booleans()),
        }
    }

    /// The founder lets in an admin, a member, and one who is removed again.
    /// Founder and admin have a second device by login. The last person stays
    /// a stranger.
    fn everybody() -> impl Iterator<Item = (Self, u8)> {
        let ask = |kind, person, on| Self {
            kind,
            person,
            device: person,
            proven: person,
            channel: 0,
            names: [0, 0],
            on,
        };
        let admit = (1..=3).map(move |person| ask(0, person, false));
        let second = |person, device| Self {
            device,
            ..ask(0, person, false)
        };
        let rest = [
            ask(11, 1, true),
            ask(9, 3, false),
            second(0, 4),
            second(1, 5),
        ];
        admit.chain(rest).map(|ask| (ask, 0))
    }

    /// The founder takes a person out of General, who then renames it.
    fn outside(person: u8) -> [(Self, u8); 3] {
        let ask = |kind| Self {
            kind,
            person,
            device: person,
            proven: person,
            channel: 0,
            names: [0, 1],
            on: false,
        };
        [(ask(0), 0), (ask(20), 0), (ask(18), person)]
    }

    /// The admin confirms a security key and another device, loses both and
    /// goes on with the one by login. Then the founder removes them and lets
    /// them in again. Any part may be left out.
    fn another_first(tc: &TestCase) -> Vec<(Self, u8)> {
        let ask = |kind, device| Self {
            kind,
            person: 1,
            device,
            proven: 1,
            channel: 0,
            names: [0, 0],
            on: true,
        };
        let other = Ask {
            person: 2,
            proven: 2,
            ..ask(0, 6)
        };
        let all = [
            (ask(16, 1), 1),
            (ask(0, 6), 0),
            (ask(13, 6), 1),
            // Another person signs in on the confirmed device.
            (other, 0),
            (ask(16, 6), 6),
            // The one by login tries the same.
            (ask(16, 5), 5),
            (ask(10, 6), 1),
            // It signs in again with the keys that are used up.
            (ask(0, 6), 0),
            (ask(10, 1), 1),
            (ask(16, 5), 5),
            (ask(9, 1), 0),
            (ask(12, 1), 0),
            (ask(0, 7), 0),
            (ask(16, 7), 7),
        ];
        let kept = |_: &(Self, u8)| tc.draw(gs::integers::<u8>().max_value(7)) > 0;
        all.into_iter().filter(kept).collect()
    }

    /// A security key of this person, confirmed by the device `by`.
    fn reader(self, by: u8) -> DeviceRecord {
        let enc_key = encryption(40 + self.device);
        let member_id = member(self.person);
        let device_id = derive_fido2_reader_device_id(network(), member_id, enc_key);
        DeviceRecord {
            device_id,
            active: true,
            kind: DeviceKind::Fido2Reader {
                member_id,
                enc_key,
                provenance: sign_principal_approval(
                    &key(by),
                    network(),
                    member_id,
                    device_id,
                    enc_key,
                )
                .unwrap(),
            },
        }
    }

    fn target(self) -> DeviceId {
        newcomer(0, self.device, 0).device
    }

    /// `by` signs the approvals.
    fn wish(self, body: &RosterBody, by: u8) -> Wish {
        use TypedRosterRequest::*;
        let [from, to] = self
            .names
            .map(|n| ["one", "#2 🦀 二", &"🫖".repeat(100), ""][n as usize].into());
        let id = channel(self.channel);
        let member_id = member(self.person);
        match self.kind {
            0..=4 => Wish::Admit(newcomer(self.person, self.device, self.proven)),
            5 | 6 => Wish::Channel(ChannelChange::Create { id, name: to }),
            7 | 18 | 19 => {
                // Mostly the name that the person sees.
                let mut named = body.audiences.iter().filter(|a| a.audience_id == id);
                let now = named.next().and_then(|a| a.initial_name.clone());
                let from = now.filter(|_| self.kind > 7).unwrap_or(from);
                Wish::Channel(ChannelChange::Rename { id, from, to })
            }
            8 => Wish::Channel(ChannelChange::Archive {
                id,
                archived: self.on,
            }),
            9 => Wish::Request(RemoveMember { member_id }),
            10 => Wish::Request(RevokeDevice {
                device_id: self.target(),
            }),
            13..=15 => {
                let owner = owner(body, self.target()).map(|(member, _)| member);
                let owner = owner.filter(|_| self.proven == self.person);
                let DeviceProvenance::PrincipalApproved { signature, .. } =
                    sign_principal_approval(
                        &key(by),
                        network(),
                        owner.unwrap_or(member(self.proven)),
                        self.target(),
                        encryption(self.device),
                    )
                    .unwrap()
                else {
                    panic!("not an approval")
                };
                Wish::Request(ApproveDevice {
                    device_id: self.target(),
                    signature,
                })
            }
            12 => Wish::LetIn(member_id),
            16 => Wish::Request(AddDevice {
                device: self.reader(by),
                enrollment_proof: None,
            }),
            17 => Wish::Request(RevokeDevice {
                device_id: self.reader(by).device_id,
            }),
            // Everybody who is there, but this person.
            20 => {
                let there = body.audiences.iter().find(|a| a.audience_id == id);
                let members = there.into_iter().flat_map(|a| a.members.clone());
                Wish::Request(SetChannelMembers {
                    audience_id: id,
                    members: members.filter(|m| *m != member_id).collect(),
                })
            }
            _ => Wish::Request(SetRole {
                member_id,
                role: if self.on { Role::Admin } else { Role::Member },
            }),
        }
    }
}

/// The person of a device, and whether both are active.
fn owner(body: &RosterBody, device: DeviceId) -> Option<(MemberId, bool)> {
    let found = body.devices.iter().find(|d| d.device_id == device)?;
    let (DeviceKind::MemberDevice { member_id, .. } | DeviceKind::Fido2Reader { member_id, .. }) =
        found.kind
    else {
        return None;
    };
    let person = body.members.iter().find(|m| m.member_id == member_id)?;
    Some((member_id, found.active && person.active))
}

/// Who may do what, and who is in a new channel. A change that holds already
/// needs no right, but its device must still be listed.
fn allowed(body: &RosterBody, by: DeviceId, confirmed: bool, wish: &Wish) -> bool {
    let Some((actor, true)) = owner(body, by) else {
        return false;
    };
    // A device by login has no more rights than a plain member.
    let role = |id| {
        let found = body.members.iter().find(|m| m.active && m.member_id == id);
        let held_back = id == actor && !confirmed;
        found.map(|m| if held_back { Role::Member } else { m.role })
    };
    if let Wish::Request(TypedRosterRequest::ApproveDevice { device_id, .. }) = wish {
        return confirmed && owner(body, *device_id) == Some((actor, true));
    }
    if let Wish::Request(TypedRosterRequest::AddDevice { device, .. }) = wish {
        let DeviceKind::Fido2Reader { member_id, .. } = device.kind else {
            panic!("only a security key is added like this")
        };
        return confirmed && member_id == actor;
    }
    if let Wish::Request(TypedRosterRequest::RevokeDevice { device_id }) = wish {
        let Some((member_id, _)) = owner(body, *device_id) else {
            return false;
        };
        // A removed owner keeps the role that they had.
        let owner = body.members.iter().find(|m| m.member_id == member_id);
        return match (role(actor), owner.unwrap().role) {
            (None, _) => false,
            // One that came by login removes only itself.
            _ if member_id == actor => confirmed || *device_id == by,
            (Some(Role::Founder), owner) => owner != Role::Founder,
            (Some(Role::Admin), owner) => owner == Role::Member,
            (Some(_), _) => false,
        };
    }
    // A login never brings back somebody who was removed.
    if let Wish::Admit(newcomer) = wish
        && role(newcomer.member).is_none()
        && body.members.iter().any(|m| m.member_id == newcomer.member)
    {
        return false;
    }
    match (role(actor), wish) {
        (None, _) => false,
        (Some(Role::Founder), _) => true,
        (Some(Role::Admin), Wish::Request(TypedRosterRequest::SetRole { .. })) => false,
        (Some(Role::Admin), Wish::Request(TypedRosterRequest::RemoveMember { member_id })) => {
            // Also a removed admin keeps the role that they had.
            let person = body.members.iter().find(|m| m.member_id == *member_id);
            person.is_none_or(|m| m.role == Role::Member)
        }
        (Some(Role::Admin), Wish::Channel(_) | Wish::Request(_) | Wish::LetIn(_)) => true,
        // Only where they are in.
        (Some(_), Wish::Channel(ChannelChange::Rename { id, .. })) => {
            let mut channels = body.audiences.iter();
            channels.any(|a| a.audience_id == *id && a.members.contains(&actor))
        }
        (Some(_), Wish::Channel(_) | Wish::LetIn(_)) => false,
        (Some(_), Wish::Request(_)) => false,
        // Only a further device of their own. An admin could otherwise become
        // the founder.
        (Some(_), Wish::Admit(newcomer)) => newcomer.member == actor,
    }
}

/// Whether this reason is true. The rights have a check of their own.
fn refused_for(body: &RosterBody, ask: Ask, by: u8, sure: bool, why: &Refusal) -> bool {
    use lalia_proto::signer::ChannelRefusal::*;
    let found = body
        .audiences
        .iter()
        .find(|a| a.audience_id == channel(ask.channel));
    let name = found.and_then(|a| a.initial_name.as_deref());
    let wish = ask.wish(body, by);
    let (from, to) = match &wish {
        Wish::Channel(ChannelChange::Create { name, .. }) => ("", name.as_str()),
        Wish::Channel(ChannelChange::Rename { from, to, .. }) => (from.as_str(), to.as_str()),
        Wish::Channel(ChannelChange::Archive { .. })
        | Wish::Admit(_)
        | Wish::LetIn(_)
        | Wish::Request(_) => ("", ""),
    };
    let asks = |kinds: &[u8]| kinds.contains(&ask.kind);
    let device = |id| body.devices.iter().find(|d| d.device_id == id);
    match why {
        Refusal::Channel(Name) => asks(&[5, 6, 7, 18, 19]) && to.is_empty(),
        Refusal::Channel(NotFound) => asks(&[7, 8, 18, 19]) && found.is_none(),
        Refusal::Channel(Made(now)) => asks(&[5, 6]) && name == Some(now) && now != to,
        Refusal::Channel(Renamed(now)) => {
            asks(&[7, 18, 19]) && name == Some(now) && now != from && now != to
        }
        Refusal::Rejected(RosterError::DuplicateDevice(id)) => {
            (ask.kind <= 4 || ask.kind == 16) && device(*id).is_some()
        }
        Refusal::Rejected(RosterError::InvalidEnrollmentProof(id)) => {
            // The device never agreed to belong to this person.
            // Any other that is listed is refused for what it is.
            let new = device(*id).is_none();
            let own = owner(body, *id) == Some((member(ask.person), true));
            ask.kind <= 4 && ask.proven != ask.person && (new || own)
        }
        // Its keys are used up. Approved once or not, that is the reason.
        Refusal::Rejected(RosterError::RevokedDeviceReactivated(id)) => {
            ask.kind <= 4 && device(*id).is_some_and(|d| !d.active)
        }
        // Only a role needs an active member.
        Refusal::Rejected(RosterError::UnknownMember(id)) => {
            let known = body.members.iter().find(|m| m.member_id == *id);
            ask.kind <= 12
                && *id == member(ask.person)
                && !known.is_some_and(|m| m.active || ask.kind != 11)
        }
        Refusal::Rejected(RosterError::DeviceDropped(id)) => {
            asks(&[10, 13, 14, 15, 17]) && device(*id).is_none()
        }
        Refusal::Rejected(RosterError::InvalidPrincipalApproval(id)) => {
            if let Wish::Request(TypedRosterRequest::ApproveDevice { signature, .. }) = wish {
                !honest_yes(body, &key(by), *id, &signature)
            } else {
                // This one is always signed well.
                ask.kind == 16 && !sure
            }
        }
        // By login nobody approves, removes another device of their own, or
        // uses the rights of a founder or admin.
        Refusal::Rejected(RosterError::UnconfirmedDevice) => {
            let actor = newcomer(0, by, 0).device;
            let (person, _) = owner(body, actor).unwrap();
            let mut managers = body.members.iter().filter(|m| m.role != Role::Member);
            let manages = managers.any(|m| m.member_id == person);
            let other = |id| id != actor && owner(body, id).is_some_and(|(m, _)| m == person);
            !sure
                && match ask.kind {
                    0..=4 => false,
                    13..=15 => true,
                    10 => manages || other(ask.target()),
                    17 => manages || other(ask.reader(by).device_id),
                    _ => manages,
                }
        }
        Refusal::Rejected(RosterError::UnknownAudience(id)) => {
            ask.kind == 20 && *id == channel(ask.channel) && found.is_none()
        }
        Refusal::Rejected(RosterError::UnauthorizedActor) => true,
        Refusal::Channel(_) | Refusal::Rejected(_) | Refusal::Wire(_) => false,
    }
}

/// Whether everything that this wish asks for is already so.
fn holds(body: &RosterBody, confirmed: &Confirmed, ask: Ask, by: u8) -> bool {
    use TypedRosterRequest::*;
    let person = |id| body.members.iter().find(|m| m.member_id == id);
    let active = |id| person(id).is_some_and(|m| m.active);
    let everywhere = |id| {
        let mut channels = body
            .audiences
            .iter()
            .filter(|a| a.audience_id.is_channel_id());
        active(id) && channels.all(|a| a.members.contains(&id))
    };
    let device = |id| body.devices.iter().find(|d| d.device_id == id);
    let made = |id| body.audiences.iter().find(|a| a.audience_id == id);
    let named = |id, name| made(id).is_some_and(|a| a.initial_name == Some(name));
    match ask.wish(body, by) {
        Wish::Admit(n) => {
            let known = device(n.device).is_some_and(|d| {
                let DeviceKind::MemberDevice {
                    member_id, enc_key, ..
                } = d.kind
                else {
                    return false;
                };
                d.active && (member_id, enc_key) == (n.member, n.key)
            });
            known && ask.proven == ask.person && everywhere(n.member)
        }
        Wish::LetIn(id) => active(id),
        Wish::Channel(ChannelChange::Create { id, name }) => named(id, name),
        Wish::Channel(ChannelChange::Rename { id, to, .. }) => named(id, to),
        Wish::Channel(ChannelChange::Archive { id, archived }) => {
            made(id).is_some_and(|a| a.archived.unwrap_or(false) == archived)
        }
        Wish::Request(RemoveMember { member_id }) => person(member_id).is_some_and(|m| !m.active),
        Wish::Request(RevokeDevice { device_id }) => device(device_id).is_some_and(|d| !d.active),
        Wish::Request(SetRole { member_id, role }) => {
            person(member_id).is_some_and(|m| m.active && m.role == role)
        }
        Wish::Request(ApproveDevice { device_id, .. }) => {
            confirmed.has(device_id) && owner(body, device_id).is_some_and(|(_, active)| active)
        }
        Wish::Request(AddDevice { device: d, .. }) => device(d.device_id) == Some(&d),
        Wish::Request(SetChannelMembers {
            audience_id,
            members,
        }) => made(audience_id).is_some_and(|a| {
            let [now, asked] = [&a.members, &members].map(|m| m.iter().collect::<BTreeSet<_>>());
            now == asked
        }),
        Wish::Request(_) => unreachable!("never drawn"),
    }
}

fn left(body: &RosterBody, actor: DeviceId) -> bool {
    !matches!(owner(body, actor), Some((_, true)))
}

/// What the signer did before: the actor must be listed, then a whole check
/// after each request, and one version for each. Nothing if no request changed anything.
fn chain(body: &RosterBody, actor: DeviceId, wish: Wish) -> Result<Option<RosterBody>, ()> {
    if left(body, actor) {
        return Err(());
    }
    let mut next = body.clone();
    for (actor, request) in requests(body, actor, wish).map_err(drop)? {
        match propose_request(&next, actor, request) {
            Ok(changed) => next = changed,
            Err(RosterError::NoOpChange) => {}
            Err(_) => return Err(()),
        }
    }
    Ok((next != *body).then_some(next))
}

/// Without a list nobody manages the network. Whoever has one device there
/// signs in on a second one and takes that out again: the service then names
/// the one that is left. While there are two, it names neither.
fn reopens(tc: &TestCase, service: &SigningKey, old: &RosterBody, actor: DeviceId) {
    let Some((person, true)) = owner(old, actor) else {
        return;
    };
    let own = |d: &&DeviceRecord| d.active && owner(old, d.device_id).unwrap().0 == person;
    let own: Vec<_> = old.devices.iter().filter(own).collect();
    if own.len() != 1 || own[0].is_approved() {
        return;
    }
    let record = |body: &RosterBody| {
        let mut members = body.members.iter();
        members.find(|m| m.member_id == person).unwrap().clone()
    };
    let try_it =
        |body: &RosterBody, by, wish| propose(&sign_roster(service, body).unwrap(), body, by, wish);
    let manages = |body: &RosterBody| {
        let name = "later".into();
        let create = ChannelChange::Create {
            id: channel(9),
            name,
        };
        matches!(try_it(body, actor, Wish::Channel(create)), Ok(Some(_)))
    };
    assert!(!manages(old), "managed by nobody");
    let person = (0..PEOPLE).find(|&n| member(n) == person).unwrap();
    let second = newcomer(person, 31, person);
    let device_id = second.device;
    let signed = sign_roster(service, old).unwrap();
    let two = login(&signed, old, second).unwrap().unwrap();
    assert_eq!(record(&two).first, [], "one of two was named");
    let leave = Wish::Request(TypedRosterRequest::RevokeDevice { device_id });
    let one = try_it(&two, device_id, leave).unwrap().unwrap();
    assert_eq!(record(&one).first, [actor], "the last one is named");
    let role = record(&one).role;
    assert_eq!(manages(&one), role != Role::Member, "{role:?}");
    tc.event(format!("an old network opens again for {role:?}"));
}

#[test]
fn one_check_decides_like_a_check_after_each_request() {
    let mut last_version = 0;
    Hegel::new(|tc| one_check(tc, &mut last_version))
        .settings(Settings::new().test_cases(1000).show_statistics(true))
        .run();
    assert!(last_version > 0, "never reached the last version");
}

fn one_check(tc: TestCase, last_version: &mut u32) {
    let service = SigningKey::from_bytes(&[99; 32]);
    let signer = DeviceId::from_bytes(service.verifying_key().to_bytes());
    let mut state = RosterState::new(network(), signer);
    let mut body = founded();
    // Seldom so high that the last versions come into reach.
    if tc.draw(gs::integers::<u8>().max_value(7)) == 0 {
        body.version = u64::MAX - tc.draw(gs::integers::<u64>().min_value(2).max_value(12));
    }
    let mut confirmed = Confirmed::default();
    confirmed.follow(&body);
    let mut saved = sign_roster(&service, &body).unwrap();
    let apply = |state: &mut RosterState, envelope: &SignedEnvelope, why: &str| {
        let effects = step_mut(state, RosterEvent::IncomingRoster(envelope.clone()));
        let clean = matches!(effects.as_slice(), [RosterEffect::Applied { .. }]);
        let known = state.known_devices().into_iter();
        let known = known.map(|d| (d, state.device_provenance(d)));
        assert!(clean, "{why}: {effects:?}\n{:?}", known.collect::<Vec<_>>());
    };
    apply(&mut state, &saved, "the first roster");
    let mut first: Vec<_> = Ask::everybody().collect();
    // Often two admins, who may do nothing to each other.
    if tc.draw(gs::booleans()) {
        first.push((
            Ask {
                person: 2,
                ..first[3].0
            },
            0,
        ));
    }
    let mut new = first.len();
    if tc.draw(gs::booleans()) {
        first.extend(Ask::another_first(&tc));
    } else {
        // A plain member by login too: it misses the right, not a confirmation.
        let admit = first[0].0;
        let again = Ask {
            person: 2,
            device: 6,
            proven: 2,
            ..admit
        };
        first.push((again, 0));
        new += 1;
    }
    // The admin, the member, or nobody.
    if let person @ 1..=2 = tc.draw(gs::integers::<u8>().max_value(3)) {
        first.extend(Ask::outside(person));
    }
    if tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
        first.clear();
        new = 0;
    }
    let steps = first.len() + tc.draw(gs::integers::<usize>().max_value(25));
    let mut first = first.into_iter();
    for step in 0..steps {
        let (ask, by) = match first.next() {
            Some(next) => next,
            None => {
                // The first of founder and admin a little more often: more
                // is signed.
                let by = tc.draw(gs::integers::<u8>().max_value(DEVICES + 1));
                (Ask::draw(&tc), by % DEVICES)
            }
        };
        let actor = newcomer(0, by, 0).device;
        let wish = || ask.wish(&body, by);
        let sure = confirmed.has(actor);
        let once = propose(&saved, &body, actor, wish());
        // With a key that this version does not know, nothing is signed that
        // would lose it. Every other answer stays.
        let place = tc.draw(gs::integers::<u32>().max_value(PLACES - 1));
        let unknown = newer(&service, &body, place);
        assert_eq!(unknown.verify_and_decode(DOMAIN_ROSTER), Ok(body.clone()));
        let kept = |answer| match answer {
            Ok(Some(_)) => Err(Refusal::Rejected(RosterError::UnknownVariant)),
            other => other,
        };
        let answer = propose(&unknown, &body, actor, wish());
        assert_eq!(answer, kept(once.clone()), "{ask:?}, key in {place}");
        let person = || newcomer(ask.person, ask.device, ask.proven);
        let answer = login(&unknown, &body, person());
        let known = login(&saved, &body, person());
        assert_eq!(
            answer,
            kept(known.clone()),
            "login of {ask:?}, key in {place}"
        );
        // Whoever comes with a device that cannot be used hears why, also if
        // it was approved once.
        let Newcomer {
            member: who,
            device: with,
            ..
        } = person();
        let mut people = body.members.iter();
        let out = people.any(|m| m.member_id == who && !m.active);
        let mut devices = body.devices.iter();
        if let Some(listed) = devices.find(|d| d.device_id == with && !out) {
            let why = if !listed.active {
                Some(RosterError::RevokedDeviceReactivated(with))
            } else if owner(&body, with) != Some((who, true)) {
                Some(RosterError::DuplicateDevice(with))
            } else {
                None
            };
            if let Some(why) = why {
                let approved = listed.is_approved();
                let removed = !listed.active;
                tc.event(format!("login, removed {removed}, approved {approved}"));
                assert_eq!(known, Err(Refusal::Rejected(why)), "login of {ask:?}");
            }
        }
        // The same in a roster from before the first devices were named.
        let mut old = body.clone();
        old.members.iter_mut().for_each(|m| m.first.clear());
        let signed = sign_roster(&service, &old).unwrap();
        if let Ok(Some(_)) = propose(&signed, &old, actor, wish()) {
            assert!(allowed(&old, actor, false, &wish()), "{ask:?}: by nobody");
        }
        if place == 0 {
            // It takes more than one version.
            old.version = 1;
            reopens(&tc, &service, &old, actor);
        }
        // It counts one version for each request, so it starts low.
        let low = RosterBody {
            version: 1,
            ..body.clone()
        };
        let each = chain(&low, actor, wish());
        if body.version == u64::MAX - 1 {
            // The last version. After it nothing may ever be signed.
            assert!(!matches!(once, Ok(Some(_))), "{ask:?}");
            let last = once == Err(Refusal::Rejected(RosterError::VersionOverflow));
            tc.event(format!("the last version, overflow {last}"));
            *last_version += 1;
            assert_eq!(last, matches!(each, Ok(Some(_))), "{ask:?}: {once:?}");
            if last {
                continue;
            }
        }
        let result = match &once {
            Ok(Some(_)) => "signed",
            Ok(None) => "holds",
            Err(_) => "refused",
        };
        // Each of these is new and the founder's right. After the last
        // version none was signed, so a later one may miss an earlier one.
        if step < new && body.version < u64::MAX - 1 {
            assert!(matches!(once, Ok(Some(_))), "{ask:?}: {once:?}");
        }
        if once == Err(Refusal::Rejected(RosterError::UnauthorizedActor)) {
            let own = body
                .members
                .iter()
                .any(|m| m.member_id == member(ask.person) && m.role == Role::Founder);
            // Nobody removes or demotes the founder.
            let founder = own && matches!(ask.kind, 9 | 11);
            assert!(!allowed(&body, actor, sure, &wish()) || founder, "{ask:?}");
        }
        if let Err(why) = &once {
            assert!(refused_for(&body, ask, by, sure, why), "{ask:?}: {why:?}");
        }
        // Without the right, it can also be refused.
        let holds = holds(&body, &confirmed, ask, by);
        match &once {
            Ok(change) => assert_eq!(change.is_none(), holds, "{ask:?}"),
            Err(_) => assert!(!holds || !allowed(&body, actor, sure, &wish()), "{ask:?}"),
        }
        if let Wish::Request(TypedRosterRequest::AddDevice { .. }) = &wish() {
            let first = confirmed.first.get(&member(ask.person));
            let named = first.map_or(0, Vec::len);
            tc.event(format!("key by {named} first devices so far: {result}"));
        }
        if once == Err(Refusal::Rejected(RosterError::UnconfirmedDevice)) {
            assert!(!sure, "{ask:?} refused to a confirmed device");
        }
        // Whoever is in and sees the present name may give a new one.
        if let Wish::Channel(ChannelChange::Rename { id, from, to }) = wish()
            && allowed(&body, actor, sure, &wish())
            && good_channel_name(&to)
            && body
                .audiences
                .iter()
                .any(|a| a.audience_id == id && a.initial_name.as_ref() == Some(&from))
        {
            assert!(once.is_ok(), "{ask:?}: {once:?}");
        }
        // An honest yes is always taken, and no other.
        if let Wish::Request(TypedRosterRequest::ApproveDevice {
            device_id,
            signature,
        }) = wish()
        {
            let honest = honest_yes(&body, &key(by), device_id, &signature);
            let right = allowed(&body, actor, sure, &wish());
            assert!(!(right && honest) || once.is_ok(), "{ask:?}: {once:?}");
            assert!(!matches!(once, Ok(Some(_))) || honest, "{ask:?}");
        }
        let count = requests(&body, actor, wish()).map_or(0, |r| r.len());
        tc.event(format!("{result}, {} requests", count.min(3)));
        let same = |mut next: RosterBody| {
            next.version = body.version + 1;
            next
        };
        assert_eq!(
            once.as_ref().map_err(drop).cloned(),
            each.map(|next| next.map(same)),
            "{ask:?}"
        );
        let who = match owner(&body, actor) {
            None => "a stranger".into(),
            Some((_, false)) => "a removed one".into(),
            Some((id, true)) => {
                let person = body.members.iter().find(|m| m.member_id == id);
                let how = if sure { "" } else { " by login" };
                format!("{:?}{how}", person.unwrap().role)
            }
        };
        if let Wish::Channel(change) = &wish() {
            let rename = matches!(change, ChannelChange::Rename { .. });
            tc.event(format!("channel by {who}, rename {rename}: {result}"));
            if let ChannelChange::Rename { id, .. } = change
                && let Some((person, true)) = owner(&body, actor)
                && let Some(a) = body.audiences.iter().find(|a| a.audience_id == *id)
                && !a.members.contains(&person)
            {
                tc.event(format!("rename from outside by {who}: {result}"));
            }
        }
        if let Wish::Request(TypedRosterRequest::ApproveDevice { .. }) = &wish() {
            tc.event(format!("yes by {who}: {result}"));
        }
        let Ok(Some(next)) = once else { continue };
        assert!(allowed(&body, actor, sure, &wish()), "{who} did {ask:?}");
        for a in &next.audiences {
            if !body
                .audiences
                .iter()
                .any(|b| b.audience_id == a.audience_id)
            {
                let active = next.members.iter().filter(|m| m.active);
                let mut active: Vec<_> = active.map(|m| m.member_id).collect();
                let mut members = a.members.clone();
                active.sort();
                members.sort();
                assert_eq!(members, active, "a new channel is for every member");
            }
        }
        let wish = wish();
        // Every device takes it, and the same ask finds that it holds.
        saved = sign_roster(&service, &next).unwrap();
        body = next;
        apply(&mut state, &saved, &format!("{ask:?}"));
        assert_eq!(state.version(), body.version);
        confirmed.follow(&body);
        for m in &body.members {
            let first = confirmed.first.get(&m.member_id);
            let first = first.cloned().unwrap_or_default();
            assert_eq!(state.first_devices(m.member_id), first, "{ask:?}");
            assert_eq!(m.first, first, "written at once, {ask:?}");
        }
        // What the app asks to show its buttons.
        for d in &body.devices {
            assert!(state.is_known_device(d.device_id), "{ask:?}");
            assert_eq!(state.is_device_active(d.device_id), d.active);
            let (person, active) = owner(&body, d.device_id).unwrap();
            let sure = active && confirmed.has(d.device_id);
            assert_eq!(state.is_confirmed(d.device_id), sure);
            let admin = body.members.iter().find(|m| m.member_id == person);
            let manages = sure && admin.unwrap().role != Role::Member;
            assert_eq!(state.manages(d.device_id), manages);
            // A security key signs no change.
            let signs = matches!(d.kind, DeviceKind::MemberDevice { .. });
            assert_eq!(state.renames(d.device_id), active && signs, "{ask:?}");
            // The button beside a person says what the rule then answers.
            for target in body.members.iter().filter(|m| m.active) {
                let member_id = target.member_id;
                let remove = TypedRosterRequest::RemoveMember { member_id };
                let answer = target.role != Role::Founder
                    && allowed(&body, d.device_id, sure, &Wish::Request(remove));
                assert_eq!(state.removes(d.device_id, member_id), answer, "{ask:?}");
            }
        }
        // Whoever signs in with a stolen login gains nothing by being removed,
        // nor if a roster names no first device. Whoever has the key of the
        // service can still name that one as the first: that key and the
        // founder's Discord account are what everything here rests on.
        for device in 0..DEVICES {
            let id = newcomer(0, device, 0).device;
            // After the last version there is no other roster.
            let later = !confirmed.has(id) && body.version < u64::MAX - 1;
            let Some((person, _)) = owner(&body, id).filter(|_| later) else {
                continue;
            };
            let person = (0..PEOPLE).find(|&n| member(n) == person).unwrap();
            // A key that nobody has.
            let forged = Ask {
                person,
                device: 30,
                ..ask
            }
            .reader(device);
            let mut other = body.clone();
            other.version += 1;
            other.devices.push(forged.clone());
            for emptied in [false, true] {
                if emptied {
                    other.members.iter_mut().for_each(|m| m.first.clear());
                }
                let envelope = sign_roster(&service, &other).unwrap();
                let mut state = state.clone();
                let effects = step_mut(&mut state, RosterEvent::IncomingRoster(envelope));
                let warning = RosterError::InvalidPrincipalApproval(forged.device_id);
                assert!(
                    effects.contains(&RosterEffect::Warning(warning)),
                    "{ask:?}, {emptied}: {effects:?}"
                );
                let mut devices = other.devices.iter().map(|d| d.device_id);
                let sure = devices.any(|d| state.is_confirmed(d));
                assert!(!(emptied && sure), "{ask:?}: approved by nobody");
            }
            let removed = body.devices.iter().any(|d| d.device_id == id && !d.active);
            tc.event(format!("a key by a stranger's device, removed: {removed}"));
        }
        // Who removed itself is no longer heard.
        if !left(&body, actor) && !matches!(&wish, Wish::Channel(ChannelChange::Rename { .. })) {
            let again = propose(&saved, &body, actor, wish);
            assert_eq!(again, Ok(None), "{ask:?}");
        }
    }
}

#[test]
fn a_channel_may_have_almost_any_name() {
    let [most, long] = ["🫖".repeat(100), "🫖".repeat(101)];
    for name in [
        "🫖",
        "👩‍👩‍👧 family",
        "Tea Time",
        "ÜBER",
        "茶",
        "שלום",
        "a, b & c!",
        "General",
        "#1 fans",
        "@home",
        "native-1",
        &most,
    ] {
        assert!(good_channel_name(name), "{name:?}");
    }
    for name in [
        "",
        "  ",
        &long,
        "a\nb",
        "a\u{2028}b",
        "a\u{202e}b",
        "a\u{2067}b",
        "\u{200f}a",
    ] {
        assert!(!good_channel_name(name), "{name:?}");
    }
    // A device takes the roster whatever a channel is called: the rule for
    // names is the signer's alone, and may change without the devices.
    let service = SigningKey::from_bytes(&[99; 32]);
    let signer = DeviceId::from_bytes(service.verifying_key().to_bytes());
    let mut body = founded();
    for name in ["#1 fans", "general", &long.repeat(9), "a\nb\u{202e}", ""] {
        body.audiences
            .iter_mut()
            .for_each(|a| a.initial_name = Some(name.into()));
        let mut state = RosterState::new(network(), signer);
        let envelope = sign_roster(&service, &body).unwrap();
        let effects = step_mut(&mut state, RosterEvent::IncomingRoster(envelope));
        assert!(
            matches!(effects[..], [RosterEffect::Applied { .. }]),
            "{effects:?}"
        );
        for a in &body.audiences {
            assert_eq!(state.audience_initial_name(a.audience_id), Some(name));
        }
    }
}
