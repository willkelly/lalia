//! Offline pairing. A signature binds the policy to an endpoint; only the
//! recipient can decide whether that endpoint and registrar are trustworthy.

use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, Read, Write},
    net::UdpSocket,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use iroh::{EndpointId, SecretKey, Signature};
use lalia::Chat;
use lalia::invitation::{
    DAY, MAX_LINK, MAX_REMAINING, PREFIX, Policy, canonical, concrete, link_hash, read_chats,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Pair, existing_identity};

#[path = "setup.rs"]
mod setup;
pub(super) use setup::{paired_create, setup};

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const USAGE: &str = "usage: lalia-peer PROFILE invite create [PUBLIC_POLICY_JSON] | inspect [--json] LINK | accept LINK EXPECTED_SENDER [LOCAL_BIND] [--confirm TRUSTED_ORIGIN_OR_NONE LINK_HASH]";

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "check the system clock: time is before the Unix epoch")?
        .as_secs())
}

fn utc(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(DateTime::from_timestamp_secs)
        .map_or_else(
            || format!("{seconds} Unix seconds (out of range)"),
            |t| t.to_string(),
        )
}

fn require_live(expires: u64, now: u64) -> Result<(), InviteError> {
    let (kind, reason) = if now >= expires {
        ("expired", "invitation expired")
    } else if expires - now > MAX_REMAINING {
        (
            "expiry_too_far",
            "invitation expires more than 30 days from now",
        )
    } else {
        return Ok(());
    };
    Err(InviteError::new(
        kind,
        format!(
            "{reason} (deadline: {}; local clock: {}); check your clock or ask the sender for a new link",
            utc(expires),
            utc(now)
        ),
    ))
}

fn parse_json<'a, T: Deserialize<'a>>(bytes: &'a [u8], source: &str) -> Result<T> {
    Ok(serde_json::from_slice(bytes).map_err(|e| {
        // A serde diagnostic may quote a hostile field or value.
        let detail: String = e.to_string().escape_debug().take(200).collect();
        format!("invalid {source}: {detail}")
    })?)
}

fn from_profile(dir: &Path, local: EndpointId) -> Result<Policy, InviteError> {
    // Parse chats strictly before Pair can discard nested extensions.
    #[derive(Deserialize)]
    struct Source {
        #[serde(default, deserialize_with = "read_chats")]
        chats: Option<Vec<Chat>>,
        #[serde(flatten)]
        pair: Pair,
    }
    let bytes = fs::read(dir.join("peer.json")).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            InviteError::new(
                "policy_required",
                "supply PUBLIC_POLICY_JSON for a new profile",
            )
        } else {
            InviteError::storage(e)
        }
    })?;
    let Source { pair, chats } = parse_json(&bytes, "peer.json").map_err(InviteError::policy)?;
    pair.validate(local).map_err(InviteError::policy)?;
    let direct = pair.direct().next().is_some();
    Ok(Policy {
        expires: None,
        addresses: pair.bind.filter(|_| direct).into_iter().collect(),
        relay: pair.relay,
        registration_origin: pair.registration_origin,
        chats,
    })
}

fn proposal(mut policy: Policy, sender: EndpointId) -> Result<Pair> {
    policy.validate(sender.to_string())?;
    Ok(Pair {
        remote: sender,
        bind: None,
        address: None,
        addresses: policy.addresses,
        relay: policy.relay,
        registration_origin: policy.registration_origin,
        chats: policy.chats,
        recorder: false,
        trust_recorder: false,
        file_recorder: false,
        trust_file_recorder: false,
    })
}

fn sign(mut policy: Policy, key: &SecretKey, now: u64) -> Result<Created, InviteError> {
    let sender = key.public();
    policy
        .validate(sender.to_string())
        .map_err(InviteError::policy)?;
    if policy.expires.is_none() {
        policy.expires = now.checked_add(DAY);
    }
    let expires = policy
        .expires
        .ok_or_else(|| InviteError::new("clock", "invitation expiry out of range"))?;
    require_live(expires, now)?;
    let payload = hex::encode(serde_json::to_vec(&policy).map_err(InviteError::policy)?);
    let message = format!("{PREFIX}{sender}/{payload}");
    let signature = hex::encode(key.sign(message.as_bytes()).to_bytes());
    let link = format!("{message}.{signature}");
    if link.len() > MAX_LINK {
        return Err(InviteError::policy("invitation exceeds 32 KiB"));
    }
    Ok(Created { link, expires })
}

#[derive(Serialize)]
struct Created {
    link: String,
    expires: u64,
}

fn create(
    dir: &Path,
    local: Option<EndpointId>,
    policy: Option<Policy>,
) -> Result<Created, InviteError> {
    let key = identity(dir).map_err(|e| InviteError::new("no_identity", e))?;
    if local.is_some_and(|id| id != key.public()) {
        return Err(InviteError::new("no_identity", "profile identity changed"));
    }
    let policy = match policy {
        Some(policy) => policy,
        None => from_profile(dir, key.public())?,
    };
    sign(
        policy,
        &key,
        now().map_err(|e| InviteError::new("clock", e))?,
    )
}

fn endpoint(text: &str) -> Result<EndpointId, &'static str> {
    if text.len() != 64 || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("expected a full 64-digit hexadecimal sender endpoint");
    }
    text.parse().map_err(|_| "invalid sender endpoint key")
}

struct Invitation {
    pair: Pair,
    expires: u64,
}

#[derive(Debug, Serialize)]
struct InviteError {
    error_kind: &'static str,
    error: String,
}

impl InviteError {
    fn new(error_kind: &'static str, error: impl ToString) -> Self {
        Self {
            error_kind,
            error: error.to_string(),
        }
    }

    fn storage(error: io::Error) -> Self {
        Self::new("storage", error)
    }

    fn policy(error: impl ToString) -> Self {
        Self::new("invalid_policy", error)
    }
}

fn decode(link: &str, expected: Option<EndpointId>) -> Result<Invitation, InviteError> {
    let invalid = |message| InviteError::new("invalid_link", message);
    let bad_signature = |message| InviteError::new("invalid_signature", message);
    if link.len() > MAX_LINK {
        return Err(invalid("invitation exceeds 32 KiB"));
    }
    if !link.starts_with(PREFIX) {
        return Err(invalid("expected a lalia:invite/ link"));
    }
    let (message, signature) = link
        .rsplit_once('.')
        .ok_or_else(|| invalid("missing invitation signature"))?;
    let (sender, payload) = message[PREFIX.len()..]
        .split_once('/')
        .ok_or_else(|| invalid("missing invitation policy"))?;
    let sender = endpoint(sender).map_err(invalid)?;
    if expected.is_some_and(|id| id != sender) {
        return Err(InviteError::new(
            "wrong_sender",
            "invitation does not match the expected sender endpoint",
        ));
    }
    let bytes = hex::decode(signature)
        .map_err(|_| bad_signature("invitation signature is not hexadecimal"))?;
    let signature = Signature::try_from(bytes.as_slice())
        .map_err(|_| bad_signature("expected a 64-byte invitation signature"))?;
    sender
        .verify(message.as_bytes(), &signature)
        .map_err(|_| bad_signature("invalid invitation signature"))?;
    let bytes = hex::decode(payload)
        .map_err(|_| InviteError::policy("invitation policy is not hexadecimal"))?;
    let policy: Policy =
        parse_json(&bytes, "invitation policy JSON").map_err(InviteError::policy)?;
    let expires = policy.expires.ok_or_else(|| {
        InviteError::new(
            "missing_expiry",
            "invitation missing signed expiry (expires); request a new link",
        )
    })?;
    Ok(Invitation {
        pair: proposal(policy, sender).map_err(InviteError::policy)?,
        expires,
    })
}

fn inspect(invite: &Invitation, now: u64, mut out: impl Write) -> io::Result<()> {
    let Invitation { pair, expires } = invite;
    writeln!(out, "Sender endpoint: {}", pair.remote)?;
    let status = if *expires <= now {
        "expired".to_owned()
    } else if expires - now > MAX_REMAINING {
        "more than 30 days away; cannot accept".to_owned()
    } else {
        format!("{} seconds remaining", expires - now)
    };
    writeln!(out, "Expires: {expires} ({}; {status})", utc(*expires))?;
    writeln!(out, "Registration origin: {}", origin(pair))?;
    writeln!(out, "Direct addresses: {:?}", pair.addresses)?;
    writeln!(
        out,
        "Relay: {}",
        pair.relay.as_deref().map_or("none", |u| u.as_str())
    )?;
    match &pair.chats {
        None => writeln!(out, "Channel: #dev (default)")?,
        Some(chats) => {
            for chat in chats {
                writeln!(out, "{:?}: {:?} {:?}", chat.kind, chat.id, chat.name)?;
            }
        }
    }
    out.flush()
}

fn inspect_json(args: &[OsString]) -> Result<Value, InviteError> {
    let [link] = args else {
        return Err(InviteError::new("usage", USAGE));
    };
    let link = link
        .to_str()
        .ok_or_else(|| InviteError::new("invalid_link", "expected a UTF-8 link"))?;
    public_view(link)
}

fn public_view(link: &str) -> Result<Value, InviteError> {
    let invite = decode(link, None)?;
    let now = now().map_err(|e| InviteError::new("clock", e))?;
    if invite.expires > now {
        require_live(invite.expires, now)?;
    }
    let pair = &invite.pair;
    // Public contract: never serialize the local Pair or a profile here.
    Ok(json!({
        "link_hash": link_hash(link),
        "sender": pair.remote,
        "expires": invite.expires,
        "expired": now >= invite.expires,
        "addresses": pair.addresses,
        "relay": pair.relay,
        "registration_origin": pair.registration_origin,
        "chats": pair.chats,
    }))
}

fn origin(pair: &Pair) -> &str {
    pair.registration_origin.as_deref().unwrap_or("none")
}

fn identity(dir: &Path) -> Result<SecretKey> {
    Ok(existing_identity(dir).map_err(|e| format!("cannot read profile identity: {e}"))?)
}

fn prompt(invite: &Invitation, now: u64) -> Result<()> {
    inspect(invite, now, io::stderr().lock())?;
    eprintln!("To accept, enter the trusted registration origin exactly (or none):");
    let expected = origin(&invite.pair);
    let mut reply = String::new();
    io::stdin()
        .lock()
        .take(u64::try_from(expected.len())? + 3)
        .read_line(&mut reply)?;
    let reply = reply
        .strip_suffix("\r\n")
        .or_else(|| reply.strip_suffix('\n'));
    if reply != Some(expected) {
        return Err("invitation not accepted".into());
    }
    Ok(())
}

enum Confirmation<'a> {
    Prompt,
    Explicit {
        origin: Option<&'a str>,
        local: Option<EndpointId>,
    },
}

fn accept(
    dir: &Path,
    mut invite: Invitation,
    bind: Option<&str>,
    confirmation: Confirmation<'_>,
    mut clock: impl FnMut() -> Result<u64>,
) -> Result<Pair, InviteError> {
    let mut read_clock = || clock().map_err(|e| InviteError::new("clock", e));
    let started = read_clock()?;
    require_live(invite.expires, started)?;
    let pair = &mut invite.pair;
    let local = identity(dir)
        .map_err(|e| InviteError::new("no_identity", e))?
        .public();
    if let Confirmation::Explicit {
        origin,
        local: expected,
    } = confirmation
    {
        if expected.is_some_and(|id| local != id) {
            return Err(InviteError::new("no_identity", "profile identity changed"));
        }
        if origin != pair.registration_origin.as_deref() {
            return Err(InviteError::new(
                "origin_mismatch",
                "invitation does not match the trusted registration origin",
            ));
        }
    }
    let config = dir.join("peer.json");
    if config.try_exists().map_err(InviteError::storage)?
        || dir
            .join(format!("{local}-{}.json", pair.remote))
            .try_exists()
            .map_err(InviteError::storage)?
    {
        return Err(InviteError::new(
            "already_paired",
            "existing pairing or history; use a fresh profile",
        ));
    }
    pair.bind = match (pair.addresses.is_empty(), bind) {
        (true, Some(_)) => {
            return Err(InviteError::new(
                "bind_not_allowed",
                "omit LOCAL_BIND for a relay-only invitation",
            ));
        }
        (true, None) => None,
        (false, None) => {
            return Err(InviteError::new(
                "bind_required",
                "choose a concrete local address and nonzero port",
            ));
        }
        (false, Some(text)) => {
            let addr = text.parse().map_err(|_| {
                InviteError::new(
                    "bind_invalid",
                    "invalid LOCAL_BIND: expected IP:port or [IPv6]:port",
                )
            })?;
            if !concrete(addr) {
                return Err(InviteError::new(
                    "bind_invalid",
                    "choose a concrete local address and nonzero port",
                ));
            }
            Some(canonical(addr))
        }
    };
    // decode already validated the policy, and the bind is now complete.
    pair.validate(local)
        .map_err(|e| InviteError::new("wrong_sender", e))?;

    if matches!(confirmation, Confirmation::Prompt) {
        prompt(&invite, started).map_err(|e| InviteError::new("cancelled", e))?;
    }

    // Keep the UDP address reserved through publication. Iroh must bind it
    // afresh on startup, so this cannot guarantee availability then.
    let _probe = invite
        .pair
        .bind
        .map(UdpSocket::bind)
        .transpose()
        .map_err(|e| {
            InviteError::new("bind_unavailable", format!("cannot bind LOCAL_BIND: {e}"))
        })?;

    // The user may have left the prompt open across the expiry boundary.
    let bytes =
        serde_json::to_vec_pretty(&invite.pair).map_err(|e| InviteError::new("storage", e))?;
    let staged = super::stage(&config, &bytes).map_err(InviteError::storage)?;
    require_live(invite.expires, read_clock()?)?;
    super::publish(&config, staged).map_err(|e| {
        let kind = if e.kind() == io::ErrorKind::AlreadyExists {
            "already_paired"
        } else {
            "storage"
        };
        InviteError::new(kind, format!("cannot save peer.json: {e}"))
    })?;
    Ok(invite.pair)
}

pub(super) fn run(dir: &Path, args: &[OsString]) -> Result<()> {
    if let [cmd, flag, rest @ ..] = args
        && cmd == "inspect"
        && flag == "--json"
    {
        return match inspect_json(rest) {
            Ok(view) => Ok(writeln!(io::stdout().lock(), "{view}")?),
            Err(err) => {
                writeln!(io::stdout().lock(), "{}", serde_json::to_string(&err)?)?;
                Err(err.error.into())
            }
        };
    }
    if args.len() > 7 {
        return Err(USAGE.into());
    }
    if args.iter().any(|s| s.len() > MAX_LINK) {
        return Err("invitation argument exceeds 32 KiB".into());
    }
    let args: Vec<_> = args
        .iter()
        .map(|s| s.to_str().ok_or("expected UTF-8 invitation arguments"))
        .collect::<std::result::Result<_, _>>()?;
    match args.as_slice() {
        ["create", policy @ ..] if policy.len() <= 1 => {
            let policy = policy
                .first()
                .map(|text| parse_json(text.as_bytes(), "invitation policy JSON"))
                .transpose()?;
            let created = create(dir, None, policy).map_err(|e| e.error)?;
            writeln!(io::stdout().lock(), "{}", created.link)?;
            Ok(())
        }
        ["inspect", link] => Ok(inspect(
            &decode(link, None).map_err(|e| e.error)?,
            now()?,
            io::stdout().lock(),
        )?),
        ["accept", link, sender, rest @ ..] => {
            let invite = decode(link, Some(endpoint(sender)?)).map_err(|e| e.error)?;
            let (bind, confirmation) = match rest {
                [bind @ .., "--confirm", trusted, hash] if bind.len() <= 1 => {
                    if *hash != link_hash(link) {
                        return Err("invitation differs from the confirmed link".into());
                    }
                    (
                        bind,
                        Confirmation::Explicit {
                            origin: (*trusted != "none").then_some(*trusted),
                            local: None,
                        },
                    )
                }
                bind if bind.len() <= 1 => (bind, Confirmation::Prompt),
                _ => return Err(USAGE.into()),
            };
            accept(dir, invite, bind.first().copied(), confirmation, now).map_err(|e| e.error)?;
            eprintln!("Saved peer.json. Start the peer separately to connect.");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use lalia::{
        Kind,
        invitation::{MAX_ADDRESSES, valid_label},
    };
    use std::net::SocketAddr;

    const NOW: u64 = 1_800_000_000;

    pub(super) fn signed(policy: &serde_json::Value) -> String {
        let key = SecretKey::from_bytes(&[3; 32]);
        let payload = hex::encode(policy.to_string());
        let msg = format!("{PREFIX}{}/{payload}", key.public());
        let signature = hex::encode(key.sign(msg.as_bytes()).to_bytes());
        format!("{msg}.{signature}")
    }

    #[hegel::test]
    fn signed_routes_and_conversations_round_trip(tc: TestCase) {
        let key = SecretKey::from_bytes(&[tc.draw(gs::integers::<u8>()); 32]);
        let routes = tc.draw(gs::integers::<u8>().min_value(1).max_value(3));
        let mut addresses = vec![];
        if routes & 1 != 0 {
            for port in tc.draw(
                gs::vecs(gs::integers::<u16>().min_value(1))
                    .min_size(1)
                    .max_size(MAX_ADDRESSES),
            ) {
                let last = u8::try_from(addresses.len() + 1).unwrap();
                addresses.push(SocketAddr::from(([192, 168, 1, last], port)));
            }
        }
        let chats = tc.draw(gs::vecs(gs::booleans()).max_size(8));
        let policy = Policy {
            expires: None,
            addresses,
            relay: (routes & 2 != 0).then(|| "https://relay.example.org/".parse().unwrap()),
            registration_origin: tc
                .draw(gs::booleans())
                .then(|| "https://auth.example.org".into()),
            chats: (!chats.is_empty()).then(|| {
                chats
                    .into_iter()
                    .enumerate()
                    .map(|(i, dm)| Chat {
                        id: format!("room:{i}"),
                        name: format!("Room {i} 🌱"),
                        kind: if dm { Kind::Dm } else { Kind::Channel },
                    })
                    .collect()
            }),
        };
        let Created {
            link,
            expires: deadline,
        } = sign(policy.clone(), &key, NOW).unwrap();
        let Invitation { pair, expires } = decode(&link, Some(key.public())).unwrap();
        assert_eq!(expires, NOW + DAY);
        assert_eq!(expires, deadline);
        assert_eq!(pair.remote, key.public());
        assert_eq!(pair.addresses, policy.addresses);
        assert_eq!(pair.relay, policy.relay);
        assert_eq!(pair.registration_origin, policy.registration_origin);
        assert_eq!(pair.chats, policy.chats);
        assert!(pair.bind.is_none() && !pair.recorder && !pair.trust_recorder);
        assert!(!pair.file_recorder && !pair.trust_file_recorder);
    }

    #[hegel::test]
    fn altered_invitations_cannot_change_trust_or_routes(tc: TestCase) {
        let key = SecretKey::from_bytes(&[7; 32]);
        let policy: Policy = serde_json::from_value(json!({
            "addresses":["[::1]:5000"], "registration_origin":"https://auth.example.org"
        }))
        .unwrap();
        let mut link = sign(policy, &key, NOW).unwrap().link.into_bytes();
        let index = tc.draw(gs::integers::<usize>().max_value(link.len() - 1));
        link[index] = if link[index] == b'0' { b'1' } else { b'0' };
        assert!(decode(std::str::from_utf8(&link).unwrap(), None).is_err());
    }

    #[hegel::test]
    fn creation_and_acceptance_bound_remaining_time_independently(tc: TestCase) {
        let seconds = tc.draw(gs::integers::<u64>().max_value(60 * DAY));
        let policy = json!({"addresses":["10.0.0.1:1234"], "expires": NOW + seconds});
        let key = SecretKey::from_bytes(&[7; 32]);
        let proposed: Policy = serde_json::from_value(policy.clone()).unwrap();
        assert_eq!(
            sign(proposed, &key, NOW).is_ok(),
            (1..=30 * DAY).contains(&seconds)
        );

        // Even a sender that ignores the creation limit cannot bypass the
        // recipient's own clock, which may be ahead or behind.
        let invite = decode(&signed(&policy), None).unwrap();
        let local = NOW - DAY + tc.draw(gs::integers::<u64>().max_value(62 * DAY));
        assert_eq!(
            require_live(invite.expires, local).is_ok(),
            (local + 1..=local + 30 * DAY).contains(&(NOW + seconds))
        );
    }

    #[test]
    fn expiry_window_includes_exactly_thirty_days_but_excludes_the_deadline() {
        let deadline = NOW + 30 * DAY;
        assert!(require_live(deadline, NOW - 1).is_err());
        assert!(require_live(deadline, NOW).is_ok());
        assert!(require_live(deadline, deadline - 1).is_ok());
        assert!(require_live(deadline, deadline).is_err());
        assert!(require_live(u64::MAX, NOW).is_err());
        assert!(require_live(u64::MAX, u64::MAX - 1).is_ok());
    }

    #[test]
    fn expiry_during_acceptance_discards_the_staged_profile() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("identity"), [9; 32]).unwrap();
        let link = signed(&json!({"relay":"https://relay.example.org/", "expires":NOW}));
        let mut clock = [NOW - 1, NOW + 1].into_iter();
        let error = accept(
            dir.path(),
            decode(&link, None).unwrap(),
            None,
            Confirmation::Explicit {
                origin: None,
                local: None,
            },
            || Ok(clock.next().unwrap()),
        )
        .err()
        .unwrap()
        .error;
        assert!(error.contains("expired"), "{error}");
        assert!(
            error.contains("deadline: 2027-01-15 08:00:00 UTC"),
            "{error}"
        );
        assert!(
            error.contains("local clock: 2027-01-15 08:00:01 UTC"),
            "{error}"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(!dir.path().join("peer.json").exists());
    }

    #[hegel::test]
    fn mapped_routes_have_one_signed_and_imported_representation(tc: TestCase) {
        let last = tc.draw(gs::integers::<u8>());
        let port = tc.draw(gs::integers::<u16>().min_value(1));
        let key = SecretKey::from_bytes(&[3; 32]);
        let policy = |address: String| json!({"addresses":[address],"expires":NOW+DAY});
        let native = policy(format!("10.0.0.{last}:{port}"));
        let mapped = policy(format!("[::ffff:10.0.0.{last}]:{port}"));
        let create = |value| {
            sign(serde_json::from_value::<Policy>(value).unwrap(), &key, NOW)
                .unwrap()
                .link
        };
        assert_eq!(create(mapped.clone()), create(native.clone()));
        let imported = decode(&signed(&mapped), None).unwrap();
        assert_eq!(json!(imported.pair.addresses), native["addresses"]);
    }

    #[test]
    fn bounded_lists_and_labels_accept_their_limits() {
        let addresses: Vec<_> = (1..=9).map(|i| format!("10.0.0.{i}:443")).collect();
        let chats: Vec<_> = (0..65)
            .map(|i| {
                json!({
                    "id":format!("#{i}"),"name":"🌱".repeat(32),"kind":"channel"
                })
            })
            .collect();
        let policy = |a: usize, c: usize| {
            signed(&json!({
                "addresses":addresses[..a],"chats":chats[..c],"expires":NOW
            }))
        };
        assert!(decode(&policy(8, 64), None).is_ok());
        assert!(decode(&policy(9, 64), None).is_err());
        assert!(decode(&policy(8, 65), None).is_err());
    }

    #[test]
    fn signed_labels_cannot_forge_another_line_or_reorder_the_display() {
        for bad in [
            "\n",
            "\r",
            "\x1b",
            "\u{85}",
            "\u{ad}",
            "\u{34f}",
            "\u{600}",
            "\u{61c}",
            "\u{115f}",
            "\u{180e}",
            "\u{200b}",
            "\u{200c}",
            "\u{200d}",
            "\u{200e}",
            "\u{200f}",
            "\u{2028}",
            "\u{2029}",
            "\u{202e}",
            "\u{2060}",
            "\u{2063}",
            "\u{2066}",
            "\u{2069}",
            "\u{2800}",
            "\u{fe0f}",
            "\u{feff}",
            "\u{e0061}",
            "\u{e0100}",
            &"x".repeat(129),
        ] {
            for field in ["id", "name"] {
                let mut chat = json!({"id":"#team","name":"Team","kind":"channel"});
                chat[field] = json!(format!("team{bad}"));
                let policy = json!({"relay":"https://r.example.org","expires":NOW,"chats":[chat]});
                assert!(decode(&signed(&policy), None).is_err(), "{policy}");
            }
        }
    }

    #[test]
    fn signed_emoji_sequences_are_preserved_only_in_display_names() {
        let review = |id: &str, name: &str| {
            let policy = json!({
                "relay":"https://r.example.org","expires":NOW,
                "chats":[{"id":id,"name":name,"kind":"channel"}]
            });
            decode(&signed(&policy), None)
        };
        let limit = format!("{}❤️", "x".repeat(122));
        for name in ["❤️", "Team 👩🏽‍💻", "👩🏾‍❤️‍👨🏻", &limit] {
            let invite = review("#team", name).unwrap();
            assert_eq!(invite.pair.chats.unwrap()[0].name, name);
            assert!(review(name, "Team").is_err(), "{name:?}");
        }
        for bad in [
            "\u{fe0f}\u{200d}",
            "❤️\u{fe0f}",
            "👩🏽\u{fe0f}",
            "❤\u{fe0e}",
            "★\u{fe0f}",
            "7\u{fe0f}",
            "A\u{200d}💻",
            "🌱🏽\u{200d}💻",
            "👩🏽\u{200d}A",
            "👩\u{200d}\u{200d}💻",
            "❤️\u{200d}",
            "👩\u{200b}\u{200d}💻",
            "👩🏽‍💻\nTeam",
            &format!("{limit}x"),
        ] {
            assert!(review("#team", bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn labels_require_visible_text_and_allow_combining_marks_on_letters() {
        for bad in [
            "",
            "  ",
            " Room",
            "Room ",
            "A\u{a0}B",
            "\u{301}",
            "A \u{301}B",
        ] {
            assert!(!valid_label(bad), "{bad:?}");
        }
        for good in ["Cafe\u{301}", "غرفة", "グループ 🌱", "#dev"] {
            assert!(valid_label(good), "{good:?}");
        }
    }

    #[test]
    fn even_a_valid_signature_cannot_authorize_local_settings_or_bad_policy() {
        for mut policy in [
            json!({}),
            json!({"addresses":["0.0.0.0:1234"]}),
            json!({"addresses":["10.0.0.1:1234","10.0.0.1:1234"]}),
            json!({"addresses":["10.0.0.1:1234","[::ffff:10.0.0.1]:1234"]}),
            json!({"relay":"http://r.example.org"}),
            json!({"relay":"https://user@relay.example.org"}),
            json!({"relay":"https://r.example.org","registration_origin":"http://auth.example.org"}),
            json!({"relay":"https://r.example.org","chats":[]}),
            json!({"relay":"https://r.example.org","chats":[
                {"id":"a","name":"A","kind":"channel","recorder":true}
            ]}),
            json!({"relay":"https://r.example.org","chats":[
                {"id":"a","name":"A","kind":"dm","trust_recorder":true}
            ]}),
            json!({"relay":"https://r.example.org","chats":[
                {"id":"a","name":"A","kind":"channel"},{"id":"a","name":"B","kind":"dm"}
            ]}),
            json!({"relay":"https://r.example.org","bind":"127.0.0.1:1000"}),
            json!({"relay":"https://r.example.org","recorder":true}),
            json!({"relay":"https://r.example.org","trust_recorder":true}),
            json!({"relay":"https://r.example.org","identity":"secret"}),
        ] {
            policy["expires"] = json!(NOW + DAY);
            assert!(decode(&signed(&policy), None).is_err(), "{policy}");
        }
    }
}
