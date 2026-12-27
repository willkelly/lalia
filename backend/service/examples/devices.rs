//! What the devices send, and what a roster says, for the tests of
//! `cloudflare/`. The keys come from one byte and are for tests only.
use ed25519_dalek::{Signer, SigningKey};
use lalia_proto::ids::*;
use lalia_proto::roster::*;
use lalia_proto::service::*;
use lalia_proto::signer::Mirror;
use lalia_proto::wire::{self, SignedEnvelope};
use std::cell::RefCell;

thread_local!(static MEMORY: RefCell<Vec<u8>> = RefCell::default());

fn key(device: u8) -> SigningKey {
    SigningKey::from_bytes(&[device + 1; 32])
}

fn id(input: &[u8], at: usize) -> [u8; 32] {
    input[at..at + 32].try_into().unwrap()
}

/// `device`, network, then what the message needs.
fn message(op: u32, input: &[u8]) -> Vec<u8> {
    let key = key(input[0]);
    let network = NetworkId::from_bytes(id(input, 1));
    let rest = &input[33..];
    let device = DeviceId::from_bytes(key.verifying_key().to_bytes());
    let ask = |domain, request: &ChangeRequest| {
        SignedEnvelope::sign(&key, domain, request)
            .unwrap()
            .as_bytes()
            .to_vec()
    };
    match op {
        // Member of the login, name.
        0 => {
            let member = MemberId::from_bytes(id(rest, 0));
            let point = curve25519_dalek::MontgomeryPoint::mul_base_clamped([input[0] + 1; 32]);
            let encryption = X25519Public::from_bytes(point.to_bytes());
            wire::encode(&Request {
                name: String::from_utf8(rest[32..].to_vec()).unwrap(),
                device,
                key: encryption,
                proof: sign_device_enrollment(&key, network, member, encryption).unwrap(),
            })
            .unwrap()
        }
        // The roster that the device has, or nothing.
        1 => {
            let roster = (!rest.is_empty()).then(|| rest.to_vec().into());
            let request = ReadRequest { network, roster };
            SignedEnvelope::sign(&key, DOMAIN_READ, &request)
                .unwrap()
                .as_bytes()
                .to_vec()
        }
        // Number of the roster, what to do, member.
        2 => {
            let base = u64::from_le_bytes(rest[..8].try_into().unwrap());
            let member = MemberId::from_bytes(id(rest, 9));
            let change = match rest[8] {
                0 => Change::Remove { member },
                1 => Change::LetIn { member },
                n => Change::SetAdmin {
                    member,
                    admin: n == 2,
                },
            };
            ask(
                DOMAIN_CHANGE,
                &ChangeRequest {
                    network,
                    base,
                    change,
                },
            )
        }
        // Number of the roster, the device to remove.
        9 => {
            let base = u64::from_le_bytes(rest[..8].try_into().unwrap());
            let device = DeviceId::from_bytes(id(rest, 8));
            let change = Change::RemoveDevice { device };
            ask(
                DOMAIN_CHANGE,
                &ChangeRequest {
                    network,
                    base,
                    change,
                },
            )
        }
        // Number of the roster, number of the new channel.
        5 => {
            let base = u64::from_le_bytes(rest[..8].try_into().unwrap());
            let mut id = [rest[8]; 32];
            id[0] = 0;
            let change = Change::Create {
                id: AudienceId::from_bytes(id),
                name: format!("channel {}", rest[8]),
            };
            ask(
                DOMAIN_CHANGE,
                &ChangeRequest {
                    network,
                    base,
                    change,
                },
            )
        }
        // Number of the roster, the device, its member, its number: "Yes".
        7 => {
            let base = u64::from_le_bytes(rest[..8].try_into().unwrap());
            let member = MemberId::from_bytes(id(rest, 8));
            let point = curve25519_dalek::MontgomeryPoint::mul_base_clamped([rest[40] + 1; 32]);
            let encryption = X25519Public::from_bytes(point.to_bytes());
            let target = DeviceId::from_bytes(self::key(rest[40]).verifying_key().to_bytes());
            let approval = sign_principal_approval(&key, network, member, target, encryption);
            let DeviceProvenance::PrincipalApproved { signature, .. } = approval.unwrap() else {
                panic!("not an approval")
            };
            let change = Change::Approve {
                device: target,
                signature,
            };
            ask(
                DOMAIN_CHANGE,
                &ChangeRequest {
                    network,
                    base,
                    change,
                },
            )
        }
        // A signature of the service in tests, over the rest.
        6 => SigningKey::from_bytes(&[0; 32])
            .sign(rest)
            .to_bytes()
            .to_vec(),
        // The line that a bridge prints.
        10 => {
            let point = curve25519_dalek::MontgomeryPoint::mul_base_clamped([input[0] + 1; 32]);
            let key = X25519Public::from_bytes(point.to_bytes());
            BridgeLine::Bridge(device, key).to_string().into_bytes()
        }
        // A House line, optionally with a proof for another account.
        12 => {
            let member = if rest.is_empty() {
                HouseLine::member(network, device)
            } else {
                MemberId::from_bytes(id(rest, 0))
            };
            let point = curve25519_dalek::MontgomeryPoint::mul_base_clamped([input[0] + 1; 32]);
            let encryption = X25519Public::from_bytes(point.to_bytes());
            let request = Request {
                name: "House".into(),
                device,
                key: encryption,
                proof: sign_device_enrollment(&key, network, member, encryption).unwrap(),
            };
            HouseLine::new(network, request).to_string().into_bytes()
        }
        // Number of the roster, Discord's number, whether it has a name
        // already, then the two names with a line end between them.
        11 => {
            let number = |at: usize| u64::from_le_bytes(rest[at..at + 8].try_into().unwrap());
            let names = std::str::from_utf8(&rest[17..]).unwrap();
            let (from, to) = names.split_once('\n').unwrap();
            let channels = vec![Mirror {
                discord: number(8),
                from: (rest[16] == 1).then(|| from.into()),
                to: to.into(),
            }];
            ask(
                DOMAIN_CHANGE,
                &ChangeRequest {
                    network,
                    base: number(0),
                    change: Change::Mirror { channels },
                },
            )
        }
        8 => device_code(device).into_bytes(),
        // The key alone.
        _ => device.as_bytes().to_vec(),
    }
}

/// The signer, then a roster: one line for the number and for each member,
/// device, channel and reader of a channel. Nothing if a device would refuse it.
fn describe(input: &[u8]) -> Vec<u8> {
    let network = NetworkId::from_bytes(id(input, 1));
    let signer = DeviceId::from_bytes(id(input, 33));
    let Ok(roster) = SignedEnvelope::from_bytes(&input[65..]) else {
        return Vec::new();
    };
    let effects = step_mut(
        &mut RosterState::new(network, signer),
        RosterEvent::IncomingRoster(roster.clone()),
    );
    if !effects
        .iter()
        .any(|e| matches!(e, RosterEffect::Applied { .. }))
    {
        return Vec::new();
    }
    let body: RosterBody = wire::decode(&roster.payload).unwrap();
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut lines = vec![format!("version {}", body.version)];
    for m in &body.members {
        let name = m.display_name.as_deref().unwrap_or("");
        lines.push(format!(
            "member {} {} {:?} {name}",
            hex(m.member_id.as_bytes()),
            m.active,
            m.role
        ));
    }
    for d in &body.devices {
        if let DeviceKind::MemberDevice { member_id, .. } = d.kind {
            let (device, owner) = (hex(d.device_id.as_bytes()), hex(member_id.as_bytes()));
            lines.push(format!("device {device} {} {owner}", d.active));
        } else {
            lines.push(format!(
                "bridge {} {}",
                hex(d.device_id.as_bytes()),
                d.active
            ));
        }
    }
    for a in &body.audiences {
        let name = a.initial_name.as_deref().unwrap_or("");
        let id = hex(a.audience_id.as_bytes());
        lines.push(format!("channel {id} {} {name}", a.is_archived()));
        if a.is_bridged() {
            lines.push(format!("mirrored {name}"));
        }
        for m in &a.members {
            lines.push(format!("reader {}", hex(m.as_bytes())));
        }
    }
    lines.join("\n").into_bytes()
}

#[unsafe(no_mangle)]
pub extern "C" fn input(length: usize) -> *mut u8 {
    MEMORY.with_borrow_mut(|memory| {
        *memory = vec![0; length];
        memory.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn call(op: u32) -> usize {
    let input = MEMORY.take();
    let output = if op == 4 {
        describe(&input)
    } else {
        message(op, &input)
    };
    let length = output.len();
    MEMORY.set(output);
    length
}

#[unsafe(no_mangle)]
pub extern "C" fn output() -> *const u8 {
    MEMORY.with_borrow(|memory| memory.as_ptr())
}
