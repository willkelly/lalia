//! Add a device without exporting the account root or cloning a writer.
//! Only public evidence and recipient-bound ciphertext cross the clipboard.
use super::*;
use lalia::hpke;
use lalia_core::roster::DeviceRequest;
use std::ffi::OsStr;

const PRIVATE: &str = "network.pair-offer";
const PENDING: &str = "network.pair-request";

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    pin: Pin,
    account: Id,
    contact: Contact,
    commitment: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivateOffer {
    offer: Offer,
    nonce: Id,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
enum Phase {
    Offered,
    Locked(Id),
    Approved(Id),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reveal {
    nonce: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairRequest {
    offer: Offer,
    device: DeviceRequest,
    contact: Contact,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    request: PairRequest,
    fingerprint: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    public: Id,
    wrapped: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    nonce: Id,
    directory: roster::Directory,
    history: Vec<Generation>,
    signature: String,
}

impl PairRequest {
    // Hash verified, fixed-width fields, never the spelling of external
    // JSON. The code is a comparison aid, not a password or a wrapping key.
    fn transcript(&self) -> Result<Id> {
        let pin = self.offer.pin;
        self.offer.contact.verify(pin)?;
        self.contact.verify(pin)?;
        if self.contact.endpoint.as_bytes() != &self.device.endpoint()
            || self.contact.endpoint == self.offer.contact.endpoint
        {
            return Err("invalid pairing contact".into());
        }
        let proof = self
            .device
            .verify(pin, self.offer.account)
            .map_err(invalid)?;
        let mut hash = blake3::Hasher::new();
        hash.update(b"lalia/network/pair\0");
        for part in [
            pin.network,
            pin.genesis,
            pin.safe_conversation,
            pin.initial_key,
            self.offer.account,
            self.offer.commitment,
            proof,
        ] {
            hash.update(&part);
        }
        for contact in [&self.offer.contact, &self.contact] {
            hash.update(contact.endpoint.as_bytes());
            hash.update(blake3::hash(&Contact::statement(pin.genesis, contact.address)).as_bytes());
        }
        Ok(*hash.finalize().as_bytes())
    }

    fn check(&self, roster: &Roster) -> Result<Vec<Id>> {
        let owner = self.offer.contact.endpoint;
        let endpoint = self.contact.endpoint;
        let account = self.offer.account;
        let grant = roster
            .active(endpoint.as_bytes())
            .ok_or("inactive paired device")?;
        if roster.pin() != self.offer.pin
            || roster
                .active(owner.as_bytes())
                .is_none_or(|g| g.account != account)
            || grant.account != account
            || grant.device
                != self
                    .device
                    .verify(self.offer.pin, account)
                    .map_err(invalid)?
            || grant.signing_key != self.device.signing_key()
            || roster.recipient_key(&grant.device) != Some(self.device.recipient())
        {
            return Err("pairing does not certify this device and account".into());
        }
        generations(roster, account)
    }
}

fn commitment(nonce: &Id) -> Id {
    let mut hash = blake3::Hasher::new();
    hash.update(b"lalia/network/pair-commitment\0");
    hash.update(nonce);
    *hash.finalize().as_bytes()
}

impl Offer {
    fn revealed(&self, transcript: &Id, nonce: &Id) -> Result<Id> {
        if commitment(nonce) != self.commitment {
            return Err("reveal does not match the pairing offer".into());
        }
        let mut hash = blake3::Hasher::new();
        hash.update(b"lalia/network/pair-code\0");
        hash.update(transcript);
        hash.update(nonce);
        Ok(*hash.finalize().as_bytes())
    }
}

fn code(revealed: &Id) -> String {
    hex::encode(&revealed[..6])
}

fn generations(roster: &Roster, account: Id) -> Result<Vec<Id>> {
    let current = roster
        .history_key(&account)
        .ok_or("account has no history key")?;
    let keys = roster.history_generations(&account);
    if keys.last() != Some(&current) {
        return Err("incomplete account history generations".into());
    }
    Ok(keys)
}

fn info(transcript: &Id, tip: &Id, public: &Id) -> Vec<u8> {
    [
        b"lalia/network/pair-history\0".as_slice(),
        transcript,
        tip,
        public,
    ]
    .concat()
}

// HPKE Base authenticates ciphertext to the recipient, not the sender.
// The approving endpoint countersigns the complete ordered key package
// and exact verified roster, independently of the root's device grant.
fn confirmation(transcript: &Id, tip: &Id, history: &[Generation]) -> Result<Id> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"lalia/network/pair-approval\0");
    hash.update(transcript);
    hash.update(tip);
    for generation in history {
        hash.update(&generation.public);
        hash.update(&generation.ciphertext()?);
    }
    Ok(*hash.finalize().as_bytes())
}

impl Generation {
    fn ciphertext(&self) -> Result<[u8; 80]> {
        let mut bytes = [0; 80];
        hex::decode_to_slice(&self.wrapped, &mut bytes)?;
        Ok(bytes)
    }
}

fn discard(dir: &Path, name: &str) -> io::Result<()> {
    fs::remove_file(dir.join(name))?;
    sync_dir(dir)
}

impl PrivateOffer {
    fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(PRIVATE);
        let bytes = Zeroizing::new(serde_json::to_vec(self)?);
        stage(&path, &bytes)?.persist(&path)?;
        sync_dir(dir)?;
        Ok(())
    }

    fn check(&self, directory: &Directory, owner: EndpointId, account: Id) -> Result<()> {
        self.offer.contact.verify(self.offer.pin)?;
        if self.offer.pin != directory.roster.pin()
            || self.offer.account != account
            || self.offer.contact.endpoint != owner
            || self.offer.contact.address != directory.bind
            || self.offer.commitment != commitment(&self.nonce)
        {
            return Err("pairing offer is not from this account and device".into());
        }
        Ok(())
    }
}

pub(super) fn offer(dir: &Path) -> Result<()> {
    let identity = existing_identity(dir)?;
    let (directory, _log, key) = Directory::open(dir, identity.public())?;
    let grant = directory.check_local(identity.public(), &key)?;
    let account = grant.account;
    root::load(dir, &directory.roster, account)?;
    for public in generations(&directory.roster, account)? {
        rekey::load(dir, &directory.roster, &grant, public)?;
    }
    let path = dir.join(PRIVATE);
    if path.try_exists()? {
        let state: PrivateOffer = read(&path)?;
        state.check(&directory, identity.public(), account)?;
        if !matches!(state.phase, Phase::Approved(_)) {
            println!("{}", serde_json::to_string(&state.offer)?);
            return Ok(());
        }
    }
    let pin = directory.roster.pin();
    let nonce = rand::random();
    let state = PrivateOffer {
        offer: Offer {
            pin,
            account,
            contact: Contact::sign(&identity, directory.bind, pin),
            commitment: commitment(&nonce),
        },
        nonce,
        phase: Phase::Offered,
    };
    state.save(dir)?;
    println!("{}", serde_json::to_string(&state.offer)?);
    Ok(())
}

pub(super) fn request(dir: &Path, bind: SocketAddr, file: &Path) -> Result<()> {
    let offer: Offer = read(file)?;
    offer.contact.verify(offer.pin)?;
    let (identity, signing, recipient) = new_device(dir, bind)?;
    let endpoint = SigningKey::from_bytes(&Zeroizing::new(identity.to_bytes()));
    let device = DeviceRequest::new(
        offer.pin,
        offer.account,
        &Device {
            incarnation: rand::random(),
            signing_key: &signing,
            endpoint: &endpoint,
        },
        recipient,
    )
    .map_err(invalid)?;
    let request = PairRequest {
        contact: Contact::sign(&identity, bind, offer.pin),
        offer,
        device,
    };
    let pending = Pending {
        fingerprint: fingerprint(dir, &request.transcript()?)?,
        request,
    };
    let path = dir.join(PENDING);
    publish(&path, stage(&path, &serde_json::to_vec(&pending)?)?)?;
    println!("{}", serde_json::to_string(&pending.request)?);
    Ok(())
}

// Include even the local archive key and unused stream markers, which
// have no place in the public request. Never delete replacements.
fn fingerprint(dir: &Path, transcript: &Id) -> Result<Id> {
    super::fingerprint(dir, b"lalia/network/pair-local\0", transcript, &[])
}

// Keep the lock through installation or deletion of the last file
// (the pending marker). Before installation there is no journal.
struct LocalRequest {
    _lock: fs::File,
    request: PairRequest,
    transcript: Id,
    recipient: hpke::Secret,
}

fn local_request(dir: &Path) -> Result<LocalRequest> {
    #[cfg(unix)]
    let lock = fs::File::open(dir)?;
    #[cfg(not(unix))]
    let lock = fs::File::open(dir.join(PENDING))?;
    lock.try_lock()?;
    if dir.join(PROFILE).try_exists()?
        || dir.join(ROOT).try_exists()?
        || dir.join("peer.json").try_exists()?
    {
        return Err("pairing requires a pending device, not an installed profile".into());
    }
    #[cfg(unix)]
    let pending = read(&dir.join(PENDING))?;
    #[cfg(not(unix))]
    let pending = read_json(&lock)?;
    let Pending {
        request,
        fingerprint: saved,
    } = pending;
    let transcript = request.transcript()?;
    if saved != fingerprint(dir, &transcript)?
        || existing_identity(dir)?.public() != request.contact.endpoint
        || load_key(dir, DEVICE)?.verifying_key().to_bytes() != request.device.signing_key()
    {
        return Err("pairing request is not for this device".into());
    }
    let recipient = load_recipient(dir, RECIPIENT, request.device.recipient())?;
    Ok(LocalRequest {
        _lock: lock,
        request,
        transcript,
        recipient,
    })
}

pub(super) fn pending(dir: &Path) -> Result<()> {
    let local = local_request(dir)?;
    println!("{}", serde_json::to_string(&local.request)?);
    Ok(())
}

pub(super) fn show_code(dir: &Path, file: &Path) -> Result<()> {
    let Reveal { nonce } = read(file)?;
    let local = local_request(dir)?;
    let revealed = local.request.offer.revealed(&local.transcript, &nonce)?;
    println!("{}", code(&revealed));
    Ok(())
}

pub(super) enum Reply<'a> {
    Reveal,
    Approve(&'a OsStr),
}

pub(super) fn reply(dir: &Path, file: &Path, reply: Reply<'_>) -> Result<()> {
    let request: PairRequest = read(file)?;
    let transcript = request.transcript()?;
    let identity = existing_identity(dir)?;
    let (mut directory, mut log, key) = Directory::open(dir, identity.public())?;
    let grant = directory.check_local(identity.public(), &key)?;
    let account = grant.account;
    let root = root::load(dir, &directory.roster, account)?;
    let mut state: PrivateOffer = read(&dir.join(PRIVATE))?;
    state.check(&directory, identity.public(), account)?;
    if request.offer != state.offer {
        return Err("request does not match the current pairing offer".into());
    }
    let nonce = state.nonce;
    match state.phase {
        Phase::Offered => {
            if !matches!(reply, Reply::Reveal) {
                return Err("reveal the pairing offer for this request first".into());
            }
            // Do not expose the nonce until a restart can no longer
            // substitute another request under this commitment.
            state.phase = Phase::Locked(transcript);
            state.save(dir)?;
        }
        Phase::Locked(id) | Phase::Approved(id) => {
            if id != transcript {
                return Err("pairing offer is locked to another request".into());
            }
            sync_dir(dir)?;
        }
    }
    let Reply::Approve(compared) = reply else {
        println!("{}", serde_json::to_string(&Reveal { nonce })?);
        return Ok(());
    };
    let revealed = request.offer.revealed(&transcript, &nonce)?;
    if compared != OsStr::new(&code(&revealed)) {
        discard(dir, PRIVATE)?;
        return Err("pairing codes do not match; start with a new offer and request".into());
    }
    // Re-emit an approval lost after publishing the device. Never grant
    // a different recipient the keys of an already admitted endpoint.
    let next = directory
        .roster
        .pair_device(&root, account, request.device.clone())
        .map_err(invalid)?;
    if next.tip() != directory.roster.tip() {
        log = super::super::direct::Messages::before_pairing(
            dir,
            &directory,
            identity.public(),
            &key,
            log,
        )?;
    }
    directory.roster = next;
    let generations = request.check(&directory.roster)?;
    directory.add_contact(&request.contact)?;
    let tip = directory.roster.tip();
    let mut history = Vec::with_capacity(generations.len());
    for public in generations {
        let secret = rekey::load(dir, &directory.roster, &grant, public)?;
        let wrapped = hpke::wrap(
            &request.device.recipient(),
            &info(&revealed, &tip, &public),
            secret.as_bytes(),
        )?;
        history.push(Generation {
            public,
            wrapped: hex::encode(wrapped),
        });
    }
    let signature = identity.sign(&confirmation(&revealed, &tip, &history)?);
    let approval = Approval {
        nonce,
        directory: directory.roster.directory().clone(),
        history,
        signature: hex::encode(signature.to_bytes()),
    };
    let wire = serde_json::to_string(&approval)?;
    if wire.len() >= 64 * 1024 * 1024 {
        return Err("pairing approval exceeds the directory limit".into());
    }
    directory.publish(dir, &mut log)?;
    state.phase = Phase::Approved(transcript);
    state.save(dir)?;
    println!("{wire}");
    Ok(())
}

pub(super) fn join(dir: &Path, file: &Path) -> Result<()> {
    let approval: Approval = read(file)?;
    let LocalRequest {
        _lock,
        request,
        transcript,
        recipient,
    } = local_request(dir)?;
    let revealed = request.offer.revealed(&transcript, &approval.nonce)?;
    let pin = request.offer.pin;
    let roster = approval
        .directory
        .verify(&pin, pin.genesis)
        .map_err(invalid)?;
    if roster.requires_update() {
        return Err(super::super::UPDATE.into());
    }
    let generations = request.check(&roster)?;
    let owner = request.offer.contact;
    if !approval.history.iter().map(|g| g.public).eq(generations) {
        return Err("unexpected account history generations".into());
    }
    let tip = roster.tip();
    let signature = Signature::try_from(hex::decode(&approval.signature)?.as_slice())?;
    owner.endpoint.verify(
        &confirmation(&revealed, &tip, &approval.history)?,
        &signature,
    )?;
    let mut keys = Vec::with_capacity(approval.history.len());
    for generation in approval.history {
        let public = generation.public;
        let bytes = recipient.unwrap(&info(&revealed, &tip, &public), &generation.ciphertext()?)?;
        let key = hpke::Secret::from_bytes(*bytes);
        if key.public() != public {
            return Err("uncertified account history key".into());
        }
        keys.push(key);
    }
    let directory = Directory {
        database_id: None,
        copy_bytes: None,
        roster,
        names: CurrentNames::default(),
        relay: Relay::default(),
        bind: request.contact.address,
        routes: BTreeMap::from([(owner.endpoint, owner.address)]),
    };
    // Publish network.json last. After an interruption, finish only if
    // every existing key matches its certified history generation.
    rekey::install_history(dir, &keys)?;
    directory.install(dir)?;
    discard(dir, PENDING)?;
    Ok(())
}

pub(super) fn cancel(dir: &Path) -> Result<()> {
    if dir.join(PROFILE).try_exists()? {
        let identity = existing_identity(dir)?;
        let (_directory, _log, _key) = Directory::open(dir, identity.public())?;
        if dir.join(PRIVATE).try_exists()? {
            discard(dir, PRIVATE)?;
        }
        return Ok(());
    }
    let _local = local_request(dir)?;
    // An unexpected file might be evidence of a previous installation
    // or an interrupted join. Leave the entire directory intact.
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if name != PENDING && !FRESH_FILES.iter().any(|file| name == *file) {
            return Err("cannot cancel: unexpected files in the pending profile".into());
        }
    }
    for name in FRESH_FILES {
        fs::remove_file(dir.join(name))?;
    }
    discard(dir, PENDING)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_requires_exclusive_access_to_the_original_unused_files() {
        let temp = tempfile::tempdir().unwrap();
        let owner = temp.path().join("owner");
        let new = temp.path().join("new");
        let path = temp.path().join("offer");
        provision(
            &owner,
            "127.0.0.1:4901".parse().unwrap(),
            None,
            &[],
            Signup::Fixture,
        )
        .unwrap();
        offer(&owner).unwrap();
        let state: PrivateOffer = read(&owner.join(PRIVATE)).unwrap();
        fs::write(&path, serde_json::to_vec(&state.offer).unwrap()).unwrap();
        request(&new, "127.0.0.1:4902".parse().unwrap(), &path).unwrap();

        let local = local_request(&new).unwrap();
        assert!(cancel(&new).is_err());
        drop(local);
        for name in [
            "network.archive",
            "network.general.stream",
            "network.stream",
        ] {
            let file = new.join(name);
            let original = fs::read(&file).unwrap();
            fs::write(&file, [0; 32]).unwrap();
            assert!(cancel(&new).is_err());
            assert_eq!(fs::read(&file).unwrap(), [0; 32]);
            fs::write(&file, original).unwrap();
        }
        let journal = new.join("network.journal");
        fs::write(&journal, b"history").unwrap();
        assert!(cancel(&new).is_err());
        assert_eq!(fs::read(&journal).unwrap(), b"history");
        fs::remove_file(journal).unwrap();
        cancel(&new).unwrap();
        assert!(fs::read_dir(&new).unwrap().next().is_none());
    }
}
