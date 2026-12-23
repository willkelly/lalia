//! The signer checks all requests of one wish once. A drawn history of wishes
//! compares that with a check after each request.

use ed25519_dalek::SigningKey;
use hegel::{TestCase, generators as gs};
use lalia_proto::ids::*;
use lalia_proto::roster::*;
use lalia_proto::sender_keys::X25519Secret;
use lalia_proto::signer::{ChannelChange, Newcomer, Refusal, Wish, propose, requests};
use lalia_proto::wire::SignedEnvelope;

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
            kind: below(13),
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
    /// The last person stays a stranger.
    fn everybody() -> impl Iterator<Item = Self> {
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
        admit.chain([ask(11, 1, true), ask(9, 3, false)])
    }

    fn wish(self) -> Wish {
        use TypedRosterRequest::*;
        let [from, to] = self
            .names
            .map(|n| ["one", "two", "three", ""][n as usize].into());
        let id = channel(self.channel);
        let member_id = member(self.person);
        match self.kind {
            0..=4 => Wish::Admit(newcomer(self.person, self.device, self.proven)),
            5 | 6 => Wish::Channel(ChannelChange::Create { id, name: to }),
            7 => Wish::Channel(ChannelChange::Rename { id, from, to }),
            8 => Wish::Channel(ChannelChange::Archive {
                id,
                archived: self.on,
            }),
            9 => Wish::Request(RemoveMember { member_id }),
            10 => Wish::Request(RevokeDevice {
                device_id: newcomer(0, self.device, 0).device,
            }),
            12 => Wish::LetIn(member_id),
            _ => Wish::Request(SetRole {
                member_id,
                role: if self.on { Role::Admin } else { Role::Member },
            }),
        }
    }
}

/// Who may do what, and who is in a new channel. A change that holds already
/// needs no right, but its actor must still be a member.
fn allowed(body: &RosterBody, actor: MemberId, ask: Ask) -> bool {
    let role = |id| {
        let found = body.members.iter().find(|m| m.active && m.member_id == id);
        found.map(|m| m.role)
    };
    let wish = ask.wish();
    if let Wish::Request(TypedRosterRequest::RevokeDevice { device_id }) = &wish {
        let device = body.devices.iter().find(|d| d.device_id == *device_id);
        let Some(DeviceKind::MemberDevice { member_id, .. }) = device.map(|d| &d.kind) else {
            return false;
        };
        // A removed owner keeps the role that they had.
        let owner = body.members.iter().find(|m| m.member_id == *member_id);
        return match (role(actor), owner.unwrap().role) {
            (None, _) => false,
            _ if *member_id == actor => true,
            (Some(Role::Founder), owner) => owner != Role::Founder,
            (Some(Role::Admin), owner) => owner == Role::Member,
            (Some(_), _) => false,
        };
    }
    // A login never brings back somebody who was removed.
    if let Wish::Admit(newcomer) = &wish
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
            let person = body.members.iter().find(|m| m.member_id == member_id);
            person.is_none_or(|m| m.role == Role::Member)
        }
        (Some(Role::Admin), Wish::Channel(_) | Wish::Request(_) | Wish::LetIn(_)) => true,
        (Some(_), Wish::Channel(_) | Wish::LetIn(_)) => false,
        (Some(_), Wish::Request(_)) => false,
        // Only a further device of their own. An admin could otherwise become
        // the founder.
        (Some(_), Wish::Admit(newcomer)) => newcomer.member == actor,
    }
}

/// What the signer did before: the actor must be a member, then a whole check
/// after each request, and one version for each. Nothing if no request changed anything.
fn chain(body: &RosterBody, actor: MemberId, ask: Ask) -> Result<Option<RosterBody>, ()> {
    if !body
        .members
        .iter()
        .any(|m| m.member_id == actor && m.active)
    {
        return Err(());
    }
    let mut next = body.clone();
    for (actor, request) in requests(body, actor, ask.wish()).map_err(drop)? {
        match propose_request(&next, actor, request) {
            Ok(changed) => next = changed,
            Err(RosterError::NoOpChange) => {}
            Err(_) => return Err(()),
        }
    }
    Ok((next != *body).then_some(next))
}

#[hegel::test(test_cases = 1000, show_statistics = true)]
fn one_check_decides_like_a_check_after_each_request(tc: TestCase) {
    let service = SigningKey::from_bytes(&[99; 32]);
    let signer = DeviceId::from_bytes(service.verifying_key().to_bytes());
    let mut state = RosterState::new(network(), signer);
    let mut body = founded();
    let mut saved = sign_roster(&service, &body).unwrap();
    let applied = |state: &mut RosterState, envelope: &SignedEnvelope| {
        let effects = step_mut(state, RosterEvent::IncomingRoster(envelope.clone()));
        matches!(effects.as_slice(), [RosterEffect::Applied { .. }])
    };
    assert!(applied(&mut state, &saved));
    let mut first: Vec<_> = Ask::everybody().collect();
    // Often two admins, who may do nothing to each other.
    if tc.draw(gs::booleans()) {
        first.push(Ask {
            person: 2,
            ..first[3]
        });
    }
    if tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
        first.clear();
    }
    let steps = first.len() + tc.draw(gs::integers::<usize>().max_value(25));
    let mut first = first.into_iter();
    for _ in 0..steps {
        let (ask, actor) = match first.next() {
            Some(ask) => (ask, 0),
            None => {
                // The founder a little more often: more is signed.
                let actor = tc.draw(gs::integers::<u8>().max_value(PEOPLE));
                (Ask::draw(&tc), actor % PEOPLE)
            }
        };
        let actor = member(actor);
        let once = propose(&saved, &body, actor, ask.wish());
        let each = chain(&body, actor, ask);
        let result = match &once {
            Ok(Some(_)) => "signed",
            Ok(None) => "holds",
            Err(_) => "refused",
        };
        if once == Err(Refusal::Rejected(RosterError::UnauthorizedActor)) {
            let own = body
                .members
                .iter()
                .any(|m| m.member_id == member(ask.person) && m.role == Role::Founder);
            // Nobody removes or demotes the founder.
            let founder = own && matches!(ask.kind, 9 | 11);
            assert!(!allowed(&body, actor, ask) || founder, "{ask:?}");
        }
        let count = requests(&body, actor, ask.wish()).map_or(0, |r| r.len());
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
        let person = body.members.iter().find(|m| m.member_id == actor);
        let who = person.map_or("a stranger".into(), |m| match m.active {
            true => format!("{:?}", m.role),
            false => "a removed member".into(),
        });
        if let Wish::Channel(_) = ask.wish() {
            tc.event(format!("channel by {who}: {result}"));
        }
        let Ok(Some(next)) = once else { continue };
        assert!(allowed(&body, actor, ask), "{who} did {ask:?}");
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
        // Every device takes it, and the same ask finds that it holds.
        saved = sign_roster(&service, &next).unwrap();
        body = next;
        assert!(applied(&mut state, &saved), "{ask:?}");
        assert_eq!(state.version(), body.version);
        if !matches!(ask.wish(), Wish::Channel(ChannelChange::Rename { .. })) {
            let again = propose(&saved, &body, actor, ask.wish());
            assert_eq!(again, Ok(None), "{ask:?}");
        }
    }
}
