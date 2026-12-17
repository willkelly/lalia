//! Exchange public evidence with a current member. Only the new profile
//! sees either code, the replacement root or decrypted history keys.
use super::*;
use lalia::{
    hpke::{self, Secret},
    recovery::Code,
};
use lalia_core::roster::{AccountName, AccountReset, DeviceRequest, Head, Recovery};
use serde_json::json;
use std::{
    collections::BTreeSet,
    io::{IsTerminal, Write},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    pin: Pin,
    directory: roster::Directory,
    contact: Contact,
    account: Id,
    heads: Vec<Head>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    directory: roster::Directory,
    contact: Contact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    signature: String,
}

// Unlike the offer comparison this identifies only the account and its
// network. It must survive root changes, new devices and recovery itself.
pub(super) fn account_fingerprint(pin: Pin, account: Id) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"lalia/network/account-fingerprint\0");
    for id in [
        pin.network,
        pin.genesis,
        pin.safe_conversation,
        pin.initial_key,
        account,
    ] {
        hash.update(&id);
    }
    let digest = hash.finalize();
    let groups = digest.as_bytes()[..12]
        .as_chunks::<2>()
        .0
        .iter()
        .map(hex::encode)
        .collect::<Vec<_>>();
    format!("L-{}", groups.join("-"))
}

#[test]
fn fingerprint_binds_the_complete_signup_pin_in_documented_order() {
    // Python blake3(b"lalia/network/account-fingerprint\0" + bytes(range(160)))
    //     .hexdigest(length=12)
    let field = |start: u8| std::array::from_fn(|i| start + u8::try_from(i).unwrap());
    let mut pin = Pin {
        network: field(0),
        genesis: field(32),
        safe_conversation: field(64),
        initial_key: field(96),
    };
    let expected = "L-c8bb-4948-a6e0-e422-c4fb-e5fd";
    assert_eq!(account_fingerprint(pin, field(128)), expected);
    pin.genesis[0] ^= 1;
    assert_ne!(account_fingerprint(pin, field(128)), expected);
}

// Commit to verified fixed-width fields, independent of JSON spelling and
// control order. The roster tip alone does not bind the helper's observations.
fn transcript(domain: &[u8], roster: &Roster, account: Id, contact: &Contact) -> blake3::Hasher {
    let pin = roster.pin();
    let mut hash = blake3::Hasher::new();
    hash.update(domain);
    for id in [
        pin.network,
        pin.genesis,
        pin.safe_conversation,
        pin.initial_key,
        roster.tip(),
        account,
        *contact.endpoint.as_bytes(),
    ] {
        hash.update(&id);
    }
    hash.update(blake3::hash(&Contact::statement(pin.genesis, contact.address)).as_bytes());
    hash
}

fn verify_name(roster: &Roster, account: Id, name: Option<&str>) -> Result<Option<AccountName>> {
    name.map(|encoded| {
        Ok(roster
            .verify_account_name(account, &hex::decode(encoded)?)
            .map_err(invalid)?)
    })
    .transpose()
}

// Bind the root-signed record to the endpoint's observations as well:
// even a different valid name cannot be substituted or stripped.
fn finish(mut hash: blake3::Hasher, name: Option<&AccountName>) -> Id {
    if let Some(name) = name {
        hash.update(&name.id());
    }
    *hash.finalize().as_bytes()
}

fn offer_digest(
    roster: &Roster,
    account: Id,
    contact: &Contact,
    heads: &[Head],
    name: Option<&AccountName>,
) -> Result<Id> {
    let mut hash = transcript(b"lalia/network/recovery-offer\0", roster, account, contact);
    for head in heads {
        hash.update(&head.device);
        hash.update(&head.sequence.to_be_bytes());
        hash.update(&head.event);
        hash.update(blake3::hash(&head.header.bytes().map_err(invalid)?).as_bytes());
    }
    Ok(finish(hash, name))
}

fn reply_digest(
    roster: &Roster,
    account: Id,
    contact: &Contact,
    helper: EndpointId,
    name: Option<&AccountName>,
) -> Id {
    let mut hash = transcript(b"lalia/network/recovery-reply\0", roster, account, contact);
    hash.update(helper.as_bytes());
    finish(hash, name)
}

fn wire(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if u64::try_from(bytes.len())? > DIRECTORY_LIMIT {
        return Err("recovery proof exceeds the directory limit".into());
    }
    Ok(bytes)
}

fn check_account(roster: &Roster, account: Id) -> Result<&Recovery> {
    if !roster.recovery_anchored(&account) {
        return Err("this account predates recovery codes at sign-up".into());
    }
    if !roster.permits_recovery(&account) {
        return Err("no active, unambiguous recovery authority".into());
    }
    roster
        .recovery(&account)
        .ok_or_else(|| "no unique enrolled recovery authority".into())
}

// Local selection only. In particular, never put a helper's private label
// into an offer. Recheck the exact selected revision under the offer lock.
pub(super) fn accounts(dir: &Path) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, _log, device) = Directory::open(dir, local)?;
    directory.check_identity(local, &device)?;
    let roster = &directory.roster;
    let labels = Labels::for_decision(dir, roster);
    let mut rows = Vec::new();
    for account in roster.revisions().filter(|id| roster.permits_recovery(id)) {
        rows.push(json!({
            "account": hex::encode(account),
            "account_fingerprint": account_fingerprint(roster.pin(), account),
            "name": labels.revision_name(&directory, account)?,
        }));
    }
    serde_json::to_writer(io::stdout().lock(), &json!({ "accounts": rows }))?;
    Ok(())
}

pub(super) fn offer(dir: &Path, target: &OsString) -> Result<()> {
    let identity = existing_identity(dir)?;
    let local = identity.public();
    let (directory, log, device) = Directory::open(dir, local)?;
    directory.check_identity(local, &device)?;
    let roster = &directory.roster;
    let account = governance::account(roster, target)?;
    check_account(roster, account)?;
    let mut history = History::inspect(&directory, super::super::Journal::live(log), local)?;
    history.log.writer()?;
    let mut heads = governance::recovery_heads(dir, &directory, &history, account)?;
    // Earlier revocations have their own irrevocable cuts in the directory.
    let eligible = roster.recovery_devices(&account);
    heads.retain(|head| eligible.contains_key(&head.device));
    let pin = roster.pin();
    let contact = Contact::sign(&identity, directory.bind, pin);
    let name = directory.names.get(roster, &account);
    let signature = identity.sign(&offer_digest(roster, account, &contact, &heads, name)?);
    let offer = Offer {
        pin,
        directory: roster.directory().clone(),
        contact,
        account,
        heads,
        name: name.map(|n| hex::encode(n.wire())),
        signature: hex::encode(signature.to_bytes()),
    };
    history.log.writer()?.checkpoint()?;
    io::stdout().lock().write_all(&wire(&offer)?)?;
    Ok(())
}

struct Verified {
    roster: Roster,
    account: Id,
    helper: Contact,
    digest: Id,
    heads: Vec<Head>,
    name: Option<AccountName>,
    // Review and command arguments use endpoints, not device IDs.
    by_endpoint: BTreeMap<Id, Id>,
}

fn verify(file: &Path) -> Result<Verified> {
    let Offer {
        pin,
        directory,
        contact,
        account,
        heads,
        name,
        signature,
    } = read(file)?;
    let roster = directory.verify(&pin, pin.genesis).map_err(invalid)?;
    check_account(&roster, account)?;
    contact.verify(pin)?;
    if roster.active(contact.endpoint.as_bytes()).is_none() {
        return Err("inactive recovery helper".into());
    }
    let signature = Signature::try_from(hex::decode(signature)?.as_slice())?;
    let name = verify_name(&roster, account, name.as_deref())?;
    let digest = offer_digest(&roster, account, &contact, &heads, name.as_ref())?;
    contact.endpoint.verify(&digest, &signature)?;
    let eligible = roster.recovery_devices(&account);
    for head in &heads {
        // Reject bodies even on a device the user may decide to keep. The
        // core authenticates each retiring writer's header at the reset.
        let (room, _) = head.link().map_err(invalid)?;
        if !eligible.contains_key(&head.device)
            || (room != pin.safe_conversation && Some(room) != roster.general_conversation())
        {
            return Err("unexpected recovery witness".into());
        }
    }
    let mut by_endpoint = BTreeMap::new();
    for (device, endpoint) in eligible {
        if by_endpoint.insert(endpoint, device).is_some() {
            return Err("ambiguous recovery endpoint".into());
        }
    }
    Ok(Verified {
        roster,
        account,
        helper: contact,
        digest,
        heads,
        name,
        by_endpoint,
    })
}

pub(super) fn review(file: &Path) -> Result<()> {
    let Verified {
        roster,
        account,
        helper,
        digest,
        by_endpoint,
        ..
    } = verify(file)?;
    let pin = roster.pin();
    let devices: Vec<_> = roster
        .historical_endpoints(&account)
        .into_iter()
        .map(|endpoint| {
            json!({
                "endpoint": hex::encode(endpoint),
                "eligible": by_endpoint.contains_key(&endpoint),
            })
        })
        .collect();
    let review = json!({
        "account_fingerprint": account_fingerprint(pin, account),
        "comparison": digest[..12].as_chunks::<2>().0.iter().map(hex::encode).collect::<Vec<_>>().join(" "),
        "pin": {
            "network": hex::encode(pin.network),
            "genesis": hex::encode(pin.genesis),
            "safe_conversation": hex::encode(pin.safe_conversation),
            "initial_key": hex::encode(pin.initial_key),
        },
        "account": hex::encode(account),
        "tip": hex::encode(roster.tip()),
        "helper": { "endpoint": helper.endpoint, "address": helper.address },
        "devices": devices,
        "retire_by_default": true,
    });
    io::stdout().lock().write_all(&wire(&review)?)?;
    Ok(())
}

fn codes() -> Result<(Code, Code)> {
    if io::stdin().is_terminal() {
        return Err("pipe the old and new recovery codes to stdin to avoid echo".into());
    }
    // At most two 69-byte codes with CRLF, plus one byte to detect excess.
    let mut bytes = Zeroizing::new(Vec::with_capacity(143));
    io::stdin().lock().take(143).read_to_end(&mut bytes)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "invalid recovery code")?;
    let mut lines = text.lines();
    let (Some(old), Some(new), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err("expected exactly two lines: old and new recovery codes".into());
    };
    Ok((Code::parse(old)?, Code::parse(new)?))
}

impl Verified {
    fn survivors(&self, endpoints: &[OsString]) -> Result<BTreeSet<Id>> {
        let mut devices = BTreeSet::new();
        for value in endpoints {
            let endpoint: EndpointId = value
                .to_str()
                .ok_or("expected survivor endpoint")?
                .parse()
                .map_err(|_| "expected survivor endpoint")?;
            let device = self
                .by_endpoint
                .get(endpoint.as_bytes())
                .ok_or("not an eligible survivor endpoint")?;
            if !devices.insert(*device) {
                return Err("duplicate survivor endpoint".into());
            }
        }
        let helper = self
            .roster
            .active(self.helper.endpoint.as_bytes())
            .ok_or("inactive helper")?;
        if helper.account == self.account && !devices.contains(&helper.device) {
            return Err("choose a helper that will remain active after recovery".into());
        }
        Ok(devices)
    }

    fn reset(
        self,
        dir: &Path,
        root: &SigningKey,
        (previous_code, next_code): (Code, Code),
        survivors: BTreeSet<Id>,
    ) -> Result<Roster> {
        let Self {
            roster,
            account,
            mut heads,
            ..
        } = self;
        let (salt, scope) = recovery::context(&roster, account)?;
        let previous = check_account(&roster, account)?;
        let old = previous_code.derive(salt, scope)?;
        let new = next_code.derive(salt, scope)?;
        if old.signing.verifying_key().to_bytes() != previous.signing
            || old.recipient.public() != previous.recipient
        {
            return Err("code does not match the enrolled recovery keys".into());
        }
        let mut recovery = Recovery {
            signing: new.signing.verifying_key().to_bytes(),
            recipient: new.recipient.public(),
            wraps: BTreeMap::new(),
        };
        if recovery.signing == previous.signing || recovery.recipient == previous.recipient {
            return Err("use a different new recovery code".into());
        }

        // A fork has no single current generation. The certified recovery
        // slots include the generations on both sides, in public-key order.
        AccountReset::check_wrap_budget(survivors.len(), previous.wraps.len()).map_err(invalid)?;
        let initial = *roster
            .history_generations(&account)
            .first()
            .ok_or("missing initial generation")?;
        let mut keys = Vec::new();
        for (&public, ciphertext) in &previous.wraps {
            keys.push((public, old.unwrap(salt, scope, public, ciphertext)?));
        }
        if !previous.wraps.contains_key(&initial) {
            return Err("missing initial recovery wrap".into());
        }
        let fresh = Secret::generate()?;
        let public = fresh.public();
        let parent = roster.tip();
        let genesis = roster.pin().genesis;
        let mut wraps = BTreeMap::new();
        let mut past = BTreeMap::new();
        for &device in &survivors {
            let recipient = roster
                .recipient_key(&device)
                .ok_or("missing survivor recipient")?;
            let info = rekey::reset_info(genesis, parent, account, public, device);
            wraps.insert(device, hpke::wrap(&recipient, &info, fresh.as_bytes())?);
            for (prior, key) in &keys {
                let info = rekey::past_info(genesis, parent, account, public, *prior, device);
                past.insert(
                    (device, *prior),
                    hpke::wrap(&recipient, &info, key.as_bytes())?,
                );
            }
        }
        keys.push((public, fresh));
        for (generation, key) in &keys {
            let ciphertext = new.wrap_checked(salt, scope, key)?;
            recovery.wraps.insert(*generation, ciphertext);
        }
        heads.retain(|head| !survivors.contains(&head.device));
        let reset = AccountReset {
            parent,
            public,
            wraps,
            past,
            recovery,
            heads,
        };
        let roster = roster
            .recover_account(account, &old.signing, root, &new.signing, reset)
            .map_err(invalid)?;
        if roster.history_key(&account) != Some(public) {
            return Err("unexpected recovery generation".into());
        }
        for (generation, key) in keys {
            rekey::install(dir, &key, generation == initial)?;
        }
        Ok(roster)
    }
}

fn reviewed(file: &Path, expected: Id) -> Result<Verified> {
    let proof = verify(file)?;
    if proof.roster.tip() != expected {
        return Err("recovery offer does not match the reviewed roster tip".into());
    }
    Ok(proof)
}

// A code holder may have no remaining installation. Use the same
// independently reviewed public offer as a full offline recovery.
pub(super) fn code_request(
    file: &Path,
    expected: Id,
    request: replacement::Request<'_>,
) -> Result<()> {
    let Verified {
        roster, account, ..
    } = reviewed(file, expected)?;
    let (salt, scope) = recovery::context(&roster, account)?;
    let keys = recovery::read_code()?.derive(salt, scope)?;
    let by = roster::replacement::Canceller::OldCode(&keys.signing);
    request.write(&roster, account, by)
}

pub(super) fn recover(
    dir: &Path,
    bind: SocketAddr,
    file: &Path,
    expected: Id,
    endpoints: &[OsString],
) -> Result<()> {
    let proof = reviewed(file, expected)?;
    let survivors = proof.survivors(endpoints)?;
    let helper = (proof.helper.endpoint, proof.helper.address);
    let account = proof.account;
    if !lalia::invitation::concrete(bind) {
        return Err("specify a concrete local IP address and nonzero port".into());
    }
    let reservation = staging::Reservation::take(dir)?;
    let codes = codes()?;
    let initial = *proof
        .roster
        .history_generations(&account)
        .first()
        .ok_or("missing initial generation")?;
    let history = check_account(&proof.roster, account)?
        .wraps
        .keys()
        .copied()
        .collect();
    let public_name = proof
        .name
        .as_ref()
        .map(AccountName::name)
        .or_else(|| proof.roster.display_name(&account))
        .map(str::to_owned);
    let reply = reservation.install(initial, history, |path, device| {
        let roster = proof.reset(path, &device.root, codes, survivors)?;
        replacement(
            roster,
            account,
            bind,
            helper,
            device,
            public_name.as_deref(),
        )
    })?;
    io::stdout().lock().write_all(&reply)?;
    Ok(())
}

#[path = "recovery_stage.rs"]
mod staging;

fn replacement(
    roster: Roster,
    account: Id,
    bind: SocketAddr,
    (helper, address): (EndpointId, SocketAddr),
    device: &staging::Fresh,
    public_name: Option<&str>,
) -> Result<staging::Replacement> {
    let pin = roster.pin();
    let identity = &device.identity;
    let signing = &device.signing;
    let recipient = device.recipient.public();
    let endpoint = SigningKey::from_bytes(&Zeroizing::new(identity.to_bytes()));
    let request = DeviceRequest::new(
        pin,
        account,
        &Device {
            incarnation: rand::random(),
            signing_key: signing,
            endpoint: &endpoint,
        },
        recipient,
    )
    .map_err(invalid)?;
    let roster = roster
        .pair_device(&device.root, account, request)
        .map_err(invalid)?;
    let mut directory = Directory {
        database_id: None,
        copy_bytes: None,
        roster,
        names: CurrentNames::default(),
        relay: Relay::default(),
        bind,
        routes: BTreeMap::from([(helper, address)]),
    };
    let local = directory.check_identity(identity.public(), signing)?;
    if !directory.active(helper)
        || local.account != account
        || directory.roster.recipient_key(&local.device) != Some(recipient)
    {
        return Err("invalid recovery contact or grant".into());
    }
    if let Some(name) = public_name {
        directory.names = directory
            .names
            .carry(&directory.roster, account, &device.root, name)
            .map_err(invalid)?;
    }
    let contact = Contact::sign(identity, bind, pin);
    let name = directory.names.get(&directory.roster, &account);
    let signature = identity.sign(&reply_digest(
        &directory.roster,
        account,
        &contact,
        helper,
        name,
    ));
    let reply = wire(&Reply {
        directory: directory.roster.directory().clone(),
        contact,
        name: name.map(|n| hex::encode(n.wire())),
        signature: hex::encode(signature.to_bytes()),
    })?;
    Ok(staging::Replacement {
        profile: directory.encoded()?,
        reply,
        generation: directory
            .roster
            .history_key(&account)
            .ok_or("missing recovery generation")?,
    })
}

fn reply_review(
    roster: &Roster,
    account: Id,
    contact: &Contact,
    helper: EndpointId,
    digest: Id,
) -> serde_json::Value {
    json!({
        "account": hex::encode(account),
        "account_fingerprint": account_fingerprint(roster.pin(), account),
        "helper": helper,
        "endpoint": contact.endpoint,
        "address": contact.address,
        "comparison": digest[..12].as_chunks::<2>().0.iter().map(hex::encode).collect::<Vec<_>>().join(" "),
    })
}

// Never copy bytes from an arbitrary profile file to the clipboard. Rebuild
// the signed exchange from verified public data and identify its intended
// helper from the signature, not the first route in a changing address book.
pub(super) fn saved_reply(dir: &Path) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, _log, key) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &key)?;
    let account = grant.account;
    let current = &directory.roster;
    check_account(current, account)?;
    let pin = current.pin();
    let reply = staging::saved_reply(dir)?;
    reply.contact.verify(pin)?;
    let roster = reply.directory.verify(&pin, pin.genesis).map_err(invalid)?;
    let reset = roster
        .history_key(&account)
        .and_then(|public| roster.history_reset(&account, &public))
        .ok_or("no completed recovery")?;
    if reply.contact.endpoint != local
        || reply.contact.address != directory.bind
        || reset.wraps.contains_key(&grant.device)
        || current.latest_history_reset(&account) != Some(reset)
        || roster
            .active(local.as_bytes())
            .is_none_or(|g| g.account != account || g.device != grant.device)
        || !roster.controls().iter().all(|id| current.has_control(id))
    {
        return Err("saved recovery does not match this device".into());
    }
    let signature = Signature::try_from(hex::decode(&reply.signature)?.as_slice())?;
    let name = verify_name(&roster, account, reply.name.as_deref())?;
    for &helper in directory.routes.keys() {
        if helper == local
            || !directory.active(helper)
            || roster.active(helper.as_bytes()).is_none()
        {
            continue;
        }
        let digest = reply_digest(&roster, account, &reply.contact, helper, name.as_ref());
        if local.verify(&digest, &signature).is_ok() {
            let review = reply_review(&roster, account, &reply.contact, helper, digest);
            let result = json!({"review": review, "reply": serde_json::to_string(&reply)?});
            return Ok(writeln!(io::stdout().lock(), "{result}")?);
        }
    }
    Err("no active helper for this recovery reply".into())
}

pub(super) fn receive(dir: &Path, file: &Path, accept: bool) -> Result<()> {
    let reply: Reply = read(file)?;
    let local = existing_identity(dir)?.public();
    let (mut directory, mut log, key) = Directory::open(dir, local)?;
    directory.check_identity(local, &key)?;
    let pin = directory.roster.pin();
    reply.contact.verify(pin)?;
    let remote = reply.contact.endpoint;
    let roster = reply.directory.verify(&pin, pin.genesis).map_err(invalid)?;
    let grant = roster
        .active(remote.as_bytes())
        .ok_or("inactive recovery contact")?;
    let account = grant.account;
    check_account(&directory.roster, account)?;
    check_account(&roster, account)?;
    let reset = roster
        .history_key(&account)
        .and_then(|public| roster.history_reset(&account, &public))
        .ok_or("missing account recovery")?;
    if local == remote
        || roster.active(local.as_bytes()).is_none()
        || reset.wraps.contains_key(&grant.device)
    {
        return Err("not a replacement device for this helper".into());
    }
    let signature = Signature::try_from(hex::decode(reply.signature)?.as_slice())?;
    let name = verify_name(&roster, account, reply.name.as_deref())?;
    let digest = reply_digest(&roster, account, &reply.contact, local, name.as_ref());
    remote.verify(&digest, &signature)?;
    // Keep independent controls the helper learned since making the offer.
    directory.roster = directory
        .roster
        .merge(roster.directory())
        .map_err(invalid)?;
    check_account(&directory.roster, account)?;
    directory.check_identity(local, &key)?;
    if directory
        .local_grant(remote)
        .is_none_or(|g| g.account != account || g.device != grant.device)
    {
        return Err("recovered device is not active in the merged directory".into());
    }
    if directory.roster.latest_history_reset(&account) != Some(reset) {
        return Err("recovery has been superseded".into());
    }
    // A later rotation or live rename may already have superseded this
    // first value. Never roll it back when replaying the saved reply.
    if let Some(name) = name
        && directory.roster.account_authority(&account) == roster.account_authority(&account)
    {
        directory.names = directory
            .names
            .merge(&directory.roster, account, name.wire())
            .map_err(invalid)?;
    }
    directory.add_contact(&reply.contact)?;
    if !accept {
        let review = reply_review(&roster, account, &reply.contact, local, digest);
        return Ok(writeln!(io::stdout().lock(), "{review}")?);
    }
    directory.publish(dir, &mut log)
}
