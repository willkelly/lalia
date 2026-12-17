//! A signed, detached grant for one immutable collection of General blobs.
//! Regranting history creates a new index and wraps, not new deposits.
use super::super::profile::rekey;
use super::*;
use lalia::hpke::Secret;
use lalia_core::{
    roster::{MAX_SET_IDS, Roster},
    signed::{self, Value::*},
};
use ring::digest::{Context, SHA256, digest};
use std::sync::Arc;

// Keep the encrypted deposit and historical reader oracle for peer recovery.
#[cfg(test)]
#[path = "general/blind.rs"]
mod blind;
#[path = "general/sibling.rs"]
mod sibling;

const KIND: &str = "generalShare";
const EPOCH: &str = "generalEpoch";
// Handle followed by a sealed u64: nonce, ciphertext and authentication tag.
const EPOCH_PAYLOAD: usize = 32 + 12 + 8 + 16;
// Mutually exclusive forms outside the bounded frontier count. The old
// HOLDS list can explain omissions but not an unfamiliar recipient key.
const HOLDS: u32 = 1 << 31;
const DECISIONS: u32 = 1 << 30;
const HELD: u8 = 0;
const INELIGIBLE: u8 = 1;
const INCLUDED: u8 = 2;
pub(super) const FILE: &str = "general.share";
pub(super) const MAX_BYTES: usize = 128 * 1024 * 1024;

type Readers = BTreeMap<Id, Option<Id>>;

fn readers(roster: &Roster) -> Readers {
    roster
        .grants()
        .into_iter()
        .filter(|g| roster.recognizes_general(g))
        .map(|g| (g.account, roster.history_key(&g.account)))
        .collect()
}

struct Audience {
    // Only locally certified recipients, indexed in the full signed set.
    accounts: BTreeMap<Id, (usize, Id)>,
    wrap_count: usize,
    root: Id,
    keyless: usize,
}

impl Audience {
    fn from_readers(readers: Readers, opaque: impl Iterator<Item = Id>) -> Self {
        let mut accounts = BTreeMap::new();
        let mut keyless = 0;
        let mut hash = Context::new(&SHA256);
        hash.update(b"lalia/general/accounts\0");
        for (revision, key) in readers {
            let Some(key) = key else {
                keyless += 1;
                continue;
            };
            hash.update(&revision);
            hash.update(&key);
            accounts.insert(revision, (accounts.len(), key));
        }
        // Opaque entries contribute to the hash and slot numbering only.
        // Even possession of a matching secret must not grant access.
        let wrap_count = accounts.len();
        for id in opaque {
            accounts.remove(&id);
        }
        let mut root = [0; 32];
        root.copy_from_slice(hash.finish().as_ref());
        Self {
            accounts,
            wrap_count,
            root,
            keyless,
        }
    }

    fn info(&self, kind: &str, view: View, issuer: Id, account: Id, index_hash: &[u8]) -> Vec<u8> {
        let label = if kind == EPOCH {
            b"lalia/general/epoch-recipient\0".as_slice()
        } else {
            b"lalia/general/share\0".as_slice()
        };
        [
            label,
            &view.genesis,
            &view.tip,
            &issuer,
            &self.root,
            &account,
            index_hash,
        ]
        .concat()
    }
}

pub(super) fn seal(
    directory: &Directory,
    history: &History,
    signer: &SigningKey,
    index: &[u8],
) -> io::Result<Vec<u8>> {
    let roster = &directory.roster;
    let issuer = directory
        .local_grant(history.local)
        .filter(|g| roster.permits_general(g) && g.signing_key == signer.verifying_key().to_bytes())
        .ok_or_else(|| invalid("no permission to share General"))?;
    let key = Key::fresh()?;
    let sealed = key.seal_index(directory.genesis(), index)?;
    issue(KIND, roster, issuer.device, signer, &key, &sealed)
}

fn issue(
    kind: &str,
    roster: &Roster,
    issuer: Id,
    signer: &SigningKey,
    key: &Key,
    payload: &[u8],
) -> io::Result<Vec<u8>> {
    if roster.requires_update() {
        return Err(invalid(super::super::UPDATE));
    }
    let audience = Audience::from_readers(readers(roster), roster.accounts_requiring_update());
    if kind == KIND && audience.accounts.is_empty() {
        return Err(invalid("no General reader has a certified history key"));
    }
    if kind == KIND && audience.keyless != 0 {
        eprintln!(
            "Excluded {} General accounts without certified history keys.",
            audience.keyless
        );
    }
    let frontier = roster.history_frontier();
    let revisions = roster.potential_account_holds();
    let index_hash = digest(&SHA256, payload);
    let mut bytes = issuer.to_vec();
    let count = u32::try_from(frontier.len()).map_err(invalid)?;
    bytes.extend((count | if revisions.is_empty() { 0 } else { DECISIONS }).to_be_bytes());
    for id in frontier {
        bytes.extend(id);
    }
    // The signed frontier fixes the exact set and order across readers.
    for id in revisions {
        if roster.account_requires_update(&id) {
            bytes.push(HELD);
        } else if let Some((_, key)) = audience.accounts.get(&id) {
            bytes.push(INCLUDED);
            bytes.extend(key);
        } else {
            bytes.push(INELIGIBLE);
        }
    }
    for (&revision, (_, recipient)) in &audience.accounts {
        let info = audience.info(
            kind,
            View::of(roster),
            issuer,
            revision,
            index_hash.as_ref(),
        );
        bytes.extend(key.wrap_for(recipient, &info)?);
    }
    let signature = signed::sign(
        kind,
        &[
            Bytes(roster.pin().genesis.to_vec()),
            Bytes(roster.tip().to_vec()),
            Bytes(audience.root.to_vec()),
            Bytes(digest(&SHA256, &bytes).as_ref().to_vec()),
            Bytes(index_hash.as_ref().to_vec()),
            Array(vec![]),
            Map(vec![]),
        ],
        &[signer],
    )
    .map_err(invalid)?;
    bytes.extend(
        u16::try_from(signature.len())
            .map_err(invalid)?
            .to_be_bytes(),
    );
    bytes.extend(signature);
    bytes.extend_from_slice(payload);
    if bytes.len() > MAX_BYTES {
        return Err(invalid("General share too large"));
    }
    Ok(bytes)
}

fn short() -> io::Error {
    invalid("incomplete General share")
}

#[derive(Clone, Copy)]
struct View {
    genesis: Id,
    tip: Id,
}

impl View {
    fn of(roster: &Roster) -> Self {
        Self {
            genesis: roster.pin().genesis,
            tip: roster.tip(),
        }
    }
}

struct Verified<'a> {
    kind: &'static str,
    issuer: Id,
    #[cfg(test)]
    signer: Id,
    view: View,
    audience: Audience,
    wraps: &'a [[u8; 80]],
    payload: &'a [u8],
}

struct Manifest<'a> {
    issuer: Id,
    frontier: &'a [Id],
    // None means a decision for every critical revision follows instead.
    legacy_holds: Option<&'a [Id]>,
    bytes: &'a [u8],
    rest: &'a [u8],
}

fn header(bytes: &[u8]) -> io::Result<(&Id, u32, &[u8])> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid("oversized General grant"));
    }
    let (issuer, rest) = bytes.split_first_chunk::<32>().ok_or_else(short)?;
    let (count, rest) = rest.split_first_chunk::<4>().ok_or_else(short)?;
    Ok((issuer, u32::from_be_bytes(*count), rest))
}

/// Check only the header of an address-checked, previously verified
/// grant. Don't rescan a legacy hold list for each post in the epoch.
pub(super) fn uses_slots(bytes: &[u8]) -> io::Result<bool> {
    Ok(header(bytes)?.1 & DECISIONS != 0)
}

fn parse(bytes: &[u8]) -> io::Result<Manifest<'_>> {
    let (issuer, flags, rest) = header(bytes)?;
    let count = usize::try_from(flags & !(HOLDS | DECISIONS)).map_err(invalid)?;
    if count > MAX_SET_IDS {
        return Err(short());
    }
    let (frontier, rest) = rest.split_at_checked(count * 32).ok_or_else(short)?;
    let frontier = frontier.as_chunks::<32>().0;
    let (legacy_holds, rest) = if flags & DECISIONS != 0 {
        if flags & HOLDS != 0 {
            return Err(invalid("conflicting General grant formats"));
        }
        (None, rest)
    } else if flags & HOLDS != 0 {
        let (count, rest) = rest.split_first_chunk::<4>().ok_or_else(short)?;
        let count = usize::try_from(u32::from_be_bytes(*count)).map_err(invalid)?;
        if !(1..=MAX_SET_IDS).contains(&count) {
            return Err(invalid("invalid General account hold count"));
        }
        let (ids, rest) = rest.split_at_checked(count * 32).ok_or_else(short)?;
        let holds = ids.as_chunks::<32>().0;
        if !holds.is_sorted_by(|a, b| a < b) {
            return Err(invalid("unsorted General account holds"));
        }
        (Some(holds), rest)
    } else {
        (Some(&[][..]), rest)
    };
    Ok(Manifest {
        issuer: *issuer,
        frontier,
        legacy_holds,
        bytes,
        rest,
    })
}

impl Manifest<'_> {
    fn audience(&mut self, snapshot: &Roster, author: Id) -> io::Result<Audience> {
        let mut expected = readers(snapshot);
        if let Some(holds) = self.legacy_holds {
            let eligible = snapshot.potential_account_holds();
            if snapshot
                .accounts_requiring_update()
                .any(|id| holds.binary_search(&id).is_err())
            {
                return Err(invalid("unexplained General account omission"));
            }
            for id in holds {
                if *id == author || !eligible.contains(id) {
                    return Err(invalid("unsubstantiated General account hold"));
                }
                expected.remove(id);
            }
        } else {
            let revisions = snapshot.potential_account_holds();
            if revisions.is_empty() {
                return Err(invalid("empty General account decisions"));
            }
            for id in revisions {
                let (&decision, rest) = self.rest.split_first().ok_or_else(short)?;
                self.rest = rest;
                match decision {
                    HELD if id != author => {
                        expected.remove(&id);
                    }
                    INELIGIBLE if !matches!(expected.get(&id), Some(Some(_))) => {}
                    INCLUDED => {
                        let (key, rest) = self.rest.split_first_chunk::<32>().ok_or_else(short)?;
                        self.rest = rest;
                        if snapshot.account_requires_update(&id) {
                            expected.insert(id, Some(*key));
                        } else if expected.get(&id) != Some(&Some(*key)) {
                            return Err(invalid("incorrect General recipient"));
                        }
                    }
                    _ => return Err(invalid("invalid General account decision")),
                }
            }
        }
        Ok(Audience::from_readers(
            expected,
            snapshot.accounts_requiring_update(),
        ))
    }
}

fn verify<'a>(
    kind: &'static str,
    roster: &Roster,
    bytes: &'a [u8],
) -> io::Result<(Verified<'a>, Roster)> {
    let mut manifest = parse(bytes)?;
    let frontier = manifest.frontier;
    let snapshot = if roster.history_frontier() == frontier {
        roster.clone()
    } else {
        roster.history_view(frontier).map_err(invalid)?
    };
    let author = snapshot
        .grants()
        .into_iter()
        .find(|g| g.device == manifest.issuer && snapshot.recognizes_general(g))
        .ok_or_else(|| invalid("unauthorized General share"))?;
    let audience = manifest.audience(&snapshot, author.account)?;
    let grant = authenticate(
        kind,
        View::of(&snapshot),
        author.signing_key,
        audience,
        manifest,
    )?;
    Ok((grant, snapshot))
}

fn authenticate<'a>(
    kind: &'static str,
    view: View,
    signer: Id,
    audience: Audience,
    input: Manifest<'a>,
) -> io::Result<Verified<'a>> {
    let (wraps, rest) = input
        .rest
        .split_at_checked(audience.wrap_count * 80)
        .ok_or_else(short)?;
    let manifest = &input.bytes[..input.bytes.len() - rest.len()];
    let (len, rest) = rest.split_first_chunk::<2>().ok_or_else(short)?;
    let (signature, sealed) = rest
        .split_at_checked(usize::from(u16::from_be_bytes(*len)))
        .ok_or_else(short)?;
    if kind == EPOCH && sealed.len() != EPOCH_PAYLOAD {
        return Err(invalid("wrong General epoch payload length"));
    }
    let signed = signed::verify(signature, &[signer], &[]).map_err(invalid)?;
    let index_hash = digest(&SHA256, sealed);
    let Some(
        [
            Bytes(genesis),
            Bytes(tip),
            Bytes(root),
            Bytes(commitment),
            Bytes(hash),
            Array(_),
            Map(_),
        ],
    ) = signed.fields()
    else {
        return Err(invalid("unsupported General share"));
    };
    if signed.kind() != kind
        || genesis.as_slice() != view.genesis
        || tip.as_slice() != view.tip
        || root.as_slice() != audience.root
        || commitment != digest(&SHA256, manifest).as_ref()
        || hash != index_hash.as_ref()
    {
        return Err(invalid("incorrect General share commitment"));
    }
    Ok(Verified {
        kind,
        issuer: input.issuer,
        #[cfg(test)]
        signer,
        view,
        audience,
        wraps: wraps.as_chunks::<80>().0,
        payload: sealed,
    })
}

impl Verified<'_> {
    fn key(&self, account: Id, recipient: &lalia::hpke::Secret) -> io::Result<Key> {
        let &(slot, _) = self
            .audience
            .accounts
            .get(&account)
            .ok_or_else(|| invalid("account not included in General grant"))?;
        let info = self.audience.info(
            self.kind,
            self.view,
            self.issuer,
            account,
            digest(&SHA256, self.payload).as_ref(),
        );
        Key::unwrap_for(recipient, &info, self.wraps.get(slot).ok_or_else(short)?)
    }
}

pub(super) fn open(
    directory: &Directory,
    history: &History,
    profile: &Path,
    bytes: &[u8],
) -> io::Result<(Zeroizing<Vec<u8>>, Roster)> {
    let (grant, snapshot) = verify(KIND, &directory.roster, bytes)?;
    if grant.audience.keyless != 0 {
        eprintln!(
            "This share excludes {} accounts without certified history keys.",
            grant.audience.keyless
        );
    }
    let reader = directory
        .local_grant(history.local)
        .filter(|g| directory.roster.permits_general(g))
        .ok_or_else(|| invalid("no General access"))?;
    let (_, public) = grant
        .audience
        .accounts
        .get(&reader.account)
        .ok_or_else(|| invalid("account not included in General share"))?;
    let recipient = rekey::load(profile, &directory.roster, &reader, *public)?;
    let key = grant.key(reader.account, &recipient)?;
    Ok((
        key.open_index(directory.genesis(), grant.payload)?,
        snapshot,
    ))
}

// The grant's address is part of each signed deposit. Cache its verification
// once per epoch, including the exact frontier: a cached grant must not let
// an old share smuggle in keys created under a newer membership decision.
struct Proof {
    binding: Binding,
    frontier: Arc<[Id]>,
    first: u64,
}

// The signed deposits survive loss of their detached grant. They bind
// one device, view and key handle. Epochs cover a contiguous interval, so
// checking both extrema checks every stored position, in any replay order.
struct Missing {
    binding: Binding,
    low: u64,
    high: u64,
    // Reopen one wrapped post once the missing control arrives. Never
    // retain unwrapped epoch keys or whole manifests for deferred replay.
    waiting: Option<(Id, Id)>,
}

struct Served {
    id: Id,
    metadata: fs::Metadata,
    bytes: Arc<[u8]>,
}

impl Served {
    fn unchanged(&self, current: &fs::Metadata) -> bool {
        // A replacement from backup can preserve both length and mtime.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if self.metadata.dev() != current.dev()
                || self.metadata.ino() != current.ino()
                || self.metadata.ctime() != current.ctime()
                || self.metadata.ctime_nsec() != current.ctime_nsec()
            {
                return false;
            }
        }
        current.len() == self.metadata.len()
            && current
                .modified()
                .is_ok_and(|time| self.metadata.modified().ok() == Some(time))
    }
}

// Summarize all grants of a device under one control set. If the writer
// signed a grant under a view containing a decision absent here at position
// N, this view may still be used for history strictly before N.
struct Positions {
    first: u64,
    last: u64,
    through: u64,
}

impl Proof {
    fn included_in(&self, roster: &Roster) -> bool {
        self.binding.controls == roster.tip()
            || self.frontier.iter().all(|id| roster.has_control(id))
    }
}

// The hop envelope always targets the current generation. A detached
// sender grant can target any earlier one, even on a newly paired device.
struct Reader {
    account: Id,
    device: Id,
    current: Id,
    generations: Vec<Id>,
    keys: BTreeMap<Id, Secret>,
    current_absent: bool,
}

impl Reader {
    fn check_slot(
        &self,
        grant: &Verified<'_>,
        handle: &Id,
        number: &[u8],
        first: u64,
    ) -> io::Result<()> {
        let Some((_, public)) = grant.audience.accounts.get(&self.account) else {
            // A later member receives an authorized regrant.
            return Ok(());
        };
        if grant.issuer == self.device && *public == self.current && self.current_absent {
            // A writer without a local account key can still back up its
            // own signed sends. Never excuse a mismatched key or slot.
            return Ok(());
        }
        let recipient = self
            .keys
            .get(public)
            .ok_or_else(|| invalid("missing history generation"))?;
        let original = grant.key(self.account, recipient)?;
        if original.open_number(grant.view.genesis, handle, number)? != first {
            return Err(invalid("inconsistent General epoch key"));
        }
        Ok(())
    }
}

pub(super) struct Proofs {
    dir: PathBuf,
    reader: Option<Reader>,
    verified: BTreeMap<Id, Proof>,
    frontiers: BTreeMap<Id, Arc<[Id]>>,
    positions: BTreeMap<Id, BTreeMap<Id, Positions>>,
    pub(super) regressed: BTreeSet<Id>,
    // Consecutive posts commonly reference the same grant. Retain only
    // the most recently served manifest, not every recipient wrap ever
    // seen on this device. Recheck the address on each read from disk.
    served: std::sync::Mutex<Option<Served>>,
    pending: BTreeMap<Id, Missing>,
    // Count pending grants and quarantined bindings by writer and view.
    unresolved: BTreeMap<Id, BTreeMap<Id, usize>>,
    // One event to look up per lost file. Loss of the manifest does not
    // invalidate a previously verified binding or its position evidence.
    pub(super) missing: BTreeMap<Id, Id>,
}

fn address(bytes: &[u8]) -> Id {
    *blake3::hash(bytes).as_bytes()
}

#[cfg(target_os = "linux")]
impl Chat {
    pub(in crate::network) fn open_history_keys(&self) -> Vec<Id> {
        self.proofs
            .reader
            .iter()
            .flat_map(|r| r.keys.keys().copied())
            .collect()
    }

    pub(in crate::network) fn history_secret(&self, generation: &Id) -> Option<&Secret> {
        self.proofs.reader.as_ref()?.keys.get(generation)
    }
}

impl Proofs {
    pub(super) fn new(profile: &Path) -> Self {
        Self {
            dir: profile.join("network.epochs"),
            reader: None,
            verified: BTreeMap::new(),
            frontiers: BTreeMap::new(),
            positions: BTreeMap::new(),
            regressed: BTreeSet::new(),
            served: Default::default(),
            missing: BTreeMap::new(),
            pending: BTreeMap::new(),
            unresolved: BTreeMap::new(),
        }
    }

    pub(super) fn adopt(&mut self, dir: &Path, directory: &Directory, local: iroh::EndpointId) {
        let roster = &directory.roster;
        let Some(grant) = directory.local_grant(local) else {
            self.reader = None;
            return;
        };
        let Some(current) = roster.history_key(&grant.account) else {
            self.reader = None;
            return;
        };
        if self.reader.as_ref().is_some_and(|r| {
            r.account == grant.account && r.device == grant.device && r.current == current
        }) {
            return;
        }
        let mut reader = Reader {
            account: grant.account,
            device: grant.device,
            current,
            generations: roster.history_generations(&grant.account),
            keys: BTreeMap::new(),
            current_absent: false,
        };
        for &public in &reader.generations {
            match rekey::load(dir, roster, &grant, public) {
                Ok(key) => {
                    reader.keys.insert(public, key);
                }
                Err(error) => {
                    if public == current && error.kind() == io::ErrorKind::NotFound {
                        reader.current_absent = true;
                    }
                    eprintln!(
                        "Could not open General history key {}: {error}",
                        hex::encode(public)
                    );
                }
            }
        }
        self.reader = Some(reader);
    }

    pub(super) fn recipient(&self) -> Option<&Secret> {
        let reader = self.reader.as_ref()?;
        reader.keys.get(&reader.current)
    }

    pub(super) fn missing_keys(&self) -> usize {
        self.reader
            .as_ref()
            .map_or(0, |r| r.generations.len() - r.keys.len())
    }

    pub(super) fn issue(
        &mut self,
        roster: &Roster,
        signer: &SigningKey,
        device: Id,
        first: u64,
        key: &Key,
        handle: Id,
    ) -> io::Result<Id> {
        if first == 0 {
            return Err(invalid("General positions start at one"));
        }
        let mut payload = handle.to_vec();
        payload.extend(key.seal_number(roster.pin().genesis, &handle, first)?);
        let bytes = issue(EPOCH, roster, device, signer, key, &payload)?;
        let id = address(&bytes);
        let binding = Binding {
            device,
            controls: roster.tip(),
            handle,
            grant: Some(id),
        };
        self.save(id, &bytes)?;
        self.verified.insert(
            id,
            Proof {
                binding,
                frontier: self
                    .frontiers
                    .entry(binding.controls)
                    .or_insert_with(|| roster.history_frontier().into())
                    .clone(),
                first,
            },
        );
        Ok(id)
    }

    fn save(&self, id: Id, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        fs::File::open(crate::parent_dir(&self.dir))?.sync_all()?;
        save(&self.dir.join(hex::encode(id)), bytes)
    }

    pub(super) fn contains(&self, id: &Id) -> bool {
        self.verified.contains_key(id) && !self.missing.contains_key(id)
    }

    pub(super) fn binds(&self, id: &Id, binding: Binding, sequence: u64) -> bool {
        self.verified
            .get(id)
            .is_some_and(|proof| proof.binding == binding && Epochs::covers(proof.first, sequence))
    }

    pub(super) fn bytes(&self, id: &Id) -> io::Result<Arc<[u8]>> {
        if !self.contains(id) {
            return Err(invalid("missing General epoch"));
        }
        let path = self.dir.join(hex::encode(id));
        // A cache hit must not mask removal or an observed change to the
        // file. Only reuse the already hashed bytes, never trust new bytes
        // on the strength of the file's timestamp.
        let metadata = fs::metadata(&path)?;
        let mut cache = self
            .served
            .lock()
            .map_err(|_| io::Error::other("epoch cache unavailable"))?;
        if let Some(last) = &*cache
            && last.id == *id
            && last.unchanged(&metadata)
        {
            return Ok(last.bytes.clone());
        }
        let bytes = archive::read(&path, MAX_BYTES)?;
        if address(&bytes) != *id {
            return Err(invalid("incorrect General epoch address"));
        }
        let bytes: Arc<[u8]> = bytes.into();
        *cache = Some(Served {
            id: *id,
            metadata,
            bytes: bytes.clone(),
        });
        Ok(bytes)
    }

    pub(super) fn included_in(&self, id: &Id, sequence: u64, roster: &Roster) -> bool {
        self.verified.get(id).is_some_and(|proof| {
            !self.missing.contains_key(id)
                && proof.included_in(roster)
                && Epochs::covers(proof.first, sequence)
                && self
                    .positions
                    .get(&proof.binding.device)
                    .and_then(|views| views.get(&proof.binding.controls))
                    .is_some_and(|range| sequence <= range.through)
                && self.covers_unresolved(proof, roster)
        })
    }

    // A lost grant could have started at position one. Until repaired,
    // only a view provably covering it is safe for this device. Another
    // writer's grants are independent.
    fn covers_unresolved(&self, proof: &Proof, roster: &Roster) -> bool {
        let Some(views) = self.unresolved.get(&proof.binding.device) else {
            return true;
        };
        views.keys().all(|view| {
            *view == proof.binding.controls
                || self
                    .frontiers
                    .get(view)
                    .is_some_and(|frontier| roster.history_covers(&proof.frontier, frontier))
        })
    }

    // A grant proves the writer knew the view as early as its signed
    // start. A post proves it used that view at the post's own position,
    // even if it reused a pre-removal grant. Check both directions.
    pub(super) fn observe(&mut self, id: &Id, sequence: u64, roster: &Roster) -> bool {
        let proof = &self.verified[id];
        let view = proof.binding.controls;
        let first = proof.first;
        let device = proof.binding.device;
        let positions = self.positions.entry(device).or_default();
        if let Some(known) = positions.get_mut(&view)
            && known.first <= first
        {
            known.last = known.last.max(sequence);
            if sequence > known.through {
                self.regressed.insert(device);
            }
            return false;
        }
        let mut next = positions.remove(&view).unwrap_or(Positions {
            first,
            last: sequence,
            through: u64::MAX,
        });
        next.first = first;
        next.last = next.last.max(sequence);
        let mut changed = false;
        for (other, prior) in positions.iter_mut() {
            let frontier = &self.frontiers[other];
            if !roster.history_covers(&proof.frontier, frontier) {
                next.through = next.through.min(prior.first - 1);
            }
            if first <= prior.through && !roster.history_covers(frontier, &proof.frontier) {
                prior.through = first - 1;
                if prior.last > prior.through {
                    changed = true;
                    self.regressed.insert(device);
                }
            }
        }
        if next.last > next.through {
            self.regressed.insert(device);
        }
        positions.insert(view, next);
        changed
    }

    fn load(&self, id: Id) -> Option<Arc<[u8]>> {
        match archive::read(&self.dir.join(hex::encode(id)), MAX_BYTES) {
            Ok(data) => (address(&data) == id).then(|| data.into()),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    eprintln!(
                        "Could not read saved General grant {}: {error}",
                        hex::encode(id)
                    );
                }
                None
            }
        }
    }

    pub(super) fn unresolved(&self) -> bool {
        !self.missing.is_empty() || !self.unresolved.is_empty()
    }

    fn constrain(&mut self, binding: &Binding) {
        *self
            .unresolved
            .entry(binding.device)
            .or_default()
            .entry(binding.controls)
            .or_default() += 1;
    }

    // The inner post and the signed deposit have already been verified.
    // A bad grant must not erase the writer's position or turn the post
    // into a bare packet. Keep its view constraint even if a different
    // binding for the same grant ID is (or becomes) valid.
    pub(super) fn restore(
        &mut self,
        roster: &Roster,
        binding: Option<Binding>,
        object: &Sealed,
        sequence: u64,
    ) -> io::Result<Evidence> {
        let Some(binding) = binding else {
            return Ok(Evidence::Bare);
        };
        let event = object.event();
        if let Err(error) = self.replay(roster, &binding, object.epoch_key()?, sequence, event) {
            eprintln!(
                "Could not verify saved General grant for {}: {error}",
                hex::encode(event)
            );
            self.constrain(&binding);
            return Ok(Evidence::Quarantined);
        }
        Ok(Evidence::from(binding))
    }

    fn replay(
        &mut self,
        roster: &Roster,
        binding: &Binding,
        key: &Key,
        sequence: u64,
        event: Id,
    ) -> io::Result<()> {
        let Some(id) = binding.grant else {
            return Ok(());
        };
        if let Some(missing) = self.pending.get_mut(&id) {
            if missing.binding != *binding {
                return Err(invalid("conflicting General epoch bindings"));
            }
            missing.low = missing.low.min(sequence);
            missing.high = missing.high.max(sequence);
            return Ok(());
        }
        if self.verified.contains_key(&id) {
            self.check(roster, binding, key, Some(sequence), None)?;
            self.observe(&id, sequence, roster);
            return Ok(());
        }
        let mut waiting = None;
        if let Some(bytes) = self.load(id) {
            // The journal can be ahead of a restored directory backup.
            if let Some(control) = unknown(roster, &bytes)? {
                waiting = Some((control, event));
            } else {
                match self.check(roster, binding, key, Some(sequence), Some(bytes)) {
                    Ok(()) => {
                        self.observe(&id, sequence, roster);
                        return Ok(());
                    }
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
                    Err(error) => return Err(error),
                }
            }
        } else {
            self.missing.insert(id, event);
        }
        self.pending.insert(
            id,
            Missing {
                binding: *binding,
                low: sequence,
                high: sequence,
                waiting,
            },
        );
        self.constrain(binding);
        Ok(())
    }

    pub(super) fn retry(&mut self, roster: &Roster, reopen: impl Fn(Id) -> io::Result<Sealed>) {
        let ready: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&id, missing)| {
                let (control, event) = missing.waiting?;
                roster.has_control(&control).then_some((id, event))
            })
            .collect();
        for (id, event) in ready {
            if let Err(error) = self.retry_one(roster, id, event, &reopen) {
                eprintln!(
                    "Could not verify saved General grant {}: {error}",
                    hex::encode(id)
                );
            }
        }
    }

    fn retry_one(
        &mut self,
        roster: &Roster,
        id: Id,
        event: Id,
        reopen: impl Fn(Id) -> io::Result<Sealed>,
    ) -> io::Result<()> {
        let Some(bytes) = self.load(id) else {
            self.missing.insert(id, event);
            self.pending.get_mut(&id).unwrap().waiting = None;
            return Ok(());
        };
        if let Some(control) = unknown(roster, &bytes)? {
            self.pending.get_mut(&id).unwrap().waiting = Some((control, event));
            return Ok(());
        }
        let binding = self.pending[&id].binding;
        let object = reopen(event)?;
        self.check(roster, &binding, object.epoch_key()?, None, Some(bytes))?;
        self.resolve(&id, roster);
        Ok(())
    }

    fn resolve(&mut self, id: &Id, roster: &Roster) -> bool {
        let repaired = self.missing.remove(id).is_some();
        let Some(missing) = self.pending.remove(id) else {
            return repaired;
        };
        // The signed start and highest observed use summarize the whole
        // epoch, including stale posts other than the one used for repair.
        self.observe(id, missing.high, roster);
        let device = missing.binding.device;
        let views = self.unresolved.get_mut(&device).unwrap();
        let count = views.get_mut(&missing.binding.controls).unwrap();
        *count -= 1;
        if *count == 0 {
            views.remove(&missing.binding.controls);
        }
        if views.is_empty() {
            self.unresolved.remove(&device);
        }
        true
    }

    pub(super) fn check(
        &mut self,
        roster: &Roster,
        binding: &Binding,
        key: &Key,
        sequence: Option<u64>,
        bytes: Option<Arc<[u8]>>,
    ) -> io::Result<()> {
        let Some(id) = binding.grant else {
            // Without a detached frontier the exact roster is the only
            // available proof that the sender's controls are included.
            if binding.controls != roster.tip() || bytes.is_some() {
                return Err(invalid("missing General epoch frontier"));
            }
            return Ok(());
        };
        if bytes.as_ref().is_some_and(|data| address(data) != id) {
            return Err(invalid("incorrect General epoch address"));
        }
        let proof = match self.verified.entry(id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let bytes = bytes.ok_or_else(|| invalid("missing General epoch grant"))?;
                let (grant, snapshot) = verify(EPOCH, roster, &bytes)?;
                let (handle, number) = grant.payload.split_first_chunk::<32>().ok_or_else(short)?;
                if handle != &binding.handle
                    || grant.issuer != binding.device
                    || grant.view.tip != binding.controls
                {
                    return Err(invalid("wrong General sender epoch"));
                }
                let first = key.open_number(roster.pin().genesis, handle, number)?;
                if sequence.is_some_and(|seq| !Epochs::covers(first, seq))
                    || self.pending.get(&id).is_some_and(|missing| {
                        missing.binding != *binding
                            || !Epochs::covers(first, missing.low)
                            || !Epochs::covers(first, missing.high)
                    })
                {
                    return Err(invalid("General post outside its sender epoch"));
                }
                // The verified control set can prove containment even if
                // this device cannot open its own historical slot.
                let frontier = self
                    .frontiers
                    .entry(binding.controls)
                    .or_insert_with(|| snapshot.history_frontier().into())
                    .clone();
                if let Some(reader) = &self.reader {
                    reader
                        .check_slot(&grant, handle, number, first)
                        .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))?;
                }
                entry.insert(Proof {
                    first,
                    frontier,
                    binding: *binding,
                })
            }
        };
        if proof.binding != *binding
            || sequence.is_some_and(|seq| !Epochs::covers(proof.first, seq))
            || !proof.included_in(roster)
        {
            return Err(invalid("General epoch outside the granting view"));
        }
        Ok(())
    }

    pub(super) fn persist(&mut self, id: &Id, bytes: &[u8], roster: &Roster) -> io::Result<bool> {
        if !self.verified.contains_key(id) || address(bytes) != *id {
            return Err(invalid("incorrect General epoch address"));
        }
        if let Err(error) = self.save(*id, bytes) {
            if self.pending.contains_key(id) || !self.missing.contains_key(id) {
                self.verified.remove(id);
            }
            return Err(error);
        }
        Ok(self.resolve(id, roster))
    }
}

fn unknown(roster: &Roster, bytes: &[u8]) -> io::Result<Option<Id>> {
    Ok(parse(bytes)?
        .frontier
        .iter()
        .copied()
        .find(|tip| !roster.has_control(tip)))
}

#[cfg(test)]
#[path = "share_accounts.rs"]
mod account_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn bytes(v: &Value) -> Vec<u8> {
        hex::decode(v.as_str().unwrap()).unwrap()
    }

    fn id(v: &Value) -> Id {
        bytes(v).try_into().unwrap()
    }

    #[test]
    fn a_receive_only_writer_cannot_issue_a_sender_grant() -> Result<()> {
        use super::super::super::{
            UPDATE, configure_fixture as configure, existing_identity, paused,
        };

        let dir = tempfile::tempdir()?;
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()])?;
        let local = existing_identity(path)?.public();
        let (directory, signer) = Directory::load(path, local)?;
        let device = directory.local_grant(local).unwrap().device;
        let paused = paused::pause(path, &directory)?;
        let key = Key::fresh()?;
        let handle = rand::random();
        let mut proofs = Proofs::new(path);
        let error = proofs
            .issue(&paused.roster, &signer, device, 1, &key, handle)
            .unwrap_err();
        assert!(error.to_string().contains(UPDATE));
        let grant = proofs.issue(&directory.roster, &signer, device, 1, &key, handle)?;
        let bytes = proofs.bytes(&grant)?;
        assert_eq!(verify(EPOCH, &directory.roster, &bytes)?.0.issuer, device);
        Ok(())
    }

    #[test]
    fn a_running_writer_rotates_its_epoch_and_history_wrap_on_device_revocation() {
        use super::super::super::{Journal, configure_fixture as configure, existing_identity};
        use super::super::tests::{message, pair_device, reopen};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (mut directory, signer) = Directory::load(path, local).unwrap();
        let writer = directory.local_grant(local).unwrap();
        let account = writer.account;
        let target = pair_device(path, &mut directory, account);
        assert_eq!(directory.local_grant(target).unwrap().account, account);
        let (mut history, mut chat) = reopen(path, &directory, &signer);
        directory
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        let post = |chat: &mut Chat, history: &mut History, view: &Directory, id: &str| {
            chat.submit(history, view, &signer, message(id)).unwrap();
            let (sealed, _) = stored(history.extensions.last().unwrap())
                .unwrap()
                .open(chat.genesis, &chat.archive)
                .unwrap();
            let binding = sealed
                .verify(writer.device, writer.signing_key)
                .unwrap()
                .unwrap();
            assert_eq!(binding.controls, view.roster.tip());
            (sealed, binding)
        };
        let (before, previous) = post(&mut chat, &mut history, &directory, "before");
        let gen1 = rekey::load(
            path,
            &directory.roster,
            &writer,
            directory.roster.history_key(&account).unwrap(),
        )
        .unwrap();

        // Release the journal lock for the offline command, keeping the
        // writer and its active epoch alive across the verified cut.
        drop(history);
        configure(path, &["revoke-device".into(), target.to_string().into()]).unwrap();
        let (directory, _) = Directory::load(path, local).unwrap();
        assert!(!directory.active(target));
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let mut history = History::open(&directory, journal, local).unwrap();
        chat.adopt(path, &directory, &history);
        chat.channel.recheck(&directory.roster).unwrap();
        let (after, current) = post(&mut chat, &mut history, &directory, "after");
        assert_ne!(previous.handle, current.handle);
        let (old_secret, _) = before.history_record(&[]).unwrap();
        let (new_secret, _) = after.history_record(&[]).unwrap();
        let deposit = after.deposit_bytes().unwrap();
        assert!(old_secret != new_secret);
        assert!(
            Sealed::recover_bound(chat.genesis, writer.signing_key, old_secret, &deposit).is_err()
        );

        let gen2 = chat.proofs.recipient().unwrap();
        for (binding, recipient, first) in [(previous, &gen1, 1), (current, gen2, 2)] {
            let bytes = chat.proofs.bytes(&binding.grant.unwrap()).unwrap();
            let (grant, _) = verify(EPOCH, &directory.roster, &bytes).unwrap();
            assert_eq!(grant.view.tip, binding.controls);
            let (handle, number) = grant.payload.split_first_chunk::<32>().unwrap();
            assert_eq!(*handle, binding.handle);
            let key = grant.key(account, recipient).unwrap();
            assert_eq!(
                key.open_number(chat.genesis, handle, number).unwrap(),
                first
            );
            if binding == current {
                assert!(grant.key(account, &gen1).is_err());
            }
        }
    }

    #[test]
    fn a_sender_cannot_regrant_after_forgetting_a_removal_in_either_delivery_order() {
        use super::super::super::{configure_fixture as configure, existing_identity};
        use lalia_core::roster::{Account, Device};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, signer) = Directory::load(path, local).unwrap();
        let writer = directory.local_grant(local).unwrap();
        let network = directory.roster.network();
        let guest = Account::certify_recipients(
            network,
            &SigningKey::from_bytes(&[3; 32]),
            &[Device {
                incarnation: [4; 32],
                signing_key: &SigningKey::from_bytes(&[5; 32]),
                endpoint: &SigningKey::from_bytes(&[6; 32]),
            }],
            None,
            &[Secret::generate().unwrap().public()],
            Secret::generate().unwrap().public(),
        )
        .unwrap();
        let revision = guest.verify(network).unwrap();
        let before = directory.roster.invite(&signer, guest).unwrap();
        let root = fs::read(path.join("network.root")).unwrap();
        let after = before
            .remove(
                &SigningKey::from_bytes(&root.try_into().unwrap()),
                revision,
                &[],
            )
            .unwrap();
        let grants = [(&before, 1), (&after, 2), (&before, 3)].map(|(view, first)| {
            let secret = Key::fresh().unwrap();
            let handle = rand::random();
            let id = Proofs::new(path)
                .issue(view, &signer, writer.device, first, &secret, handle)
                .unwrap();
            let binding = Binding {
                device: writer.device,
                controls: view.tip(),
                handle,
                grant: Some(id),
            };
            (id, binding, secret, first)
        });
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let mut reader = Proofs::new(path);
            for n in order {
                let (_, binding, secret, first) = &grants[n];
                reader
                    .replay(&after, binding, secret, *first, rand::random())
                    .unwrap();
            }
            assert!(reader.regressed.contains(&writer.device));
            assert!(reader.included_in(&grants[0].0, 1, &after));
            assert!(reader.included_in(&grants[1].0, 2, &after));
            assert!(!reader.included_in(&grants[2].0, 3, &after));
            assert!(reader.contains(&grants[2].0));
        }
        for order in [[0, 1], [1, 0]] {
            let mut reader = Proofs::new(path);
            for n in order {
                let (_, binding, secret, first) = &grants[n];
                reader
                    .replay(&after, binding, secret, *first, rand::random())
                    .unwrap();
            }
            assert!(reader.regressed.is_empty());
            let (old, binding, secret, _) = &grants[0];
            for sequence in [2, 3, 65_536] {
                reader
                    .replay(&after, binding, secret, sequence, rand::random())
                    .unwrap();
                assert!(reader.regressed.contains(&writer.device));
                assert!(!reader.included_in(old, sequence, &after));
            }
            assert!(reader.included_in(old, 1, &after));
        }
        assert!(
            Proofs::new(path)
                .issue(
                    &after,
                    &signer,
                    writer.device,
                    0,
                    &grants[0].2,
                    rand::random()
                )
                .is_err()
        );
    }

    #[test]
    fn missing_grants_constrain_only_their_writer_and_require_the_entire_saved_range() {
        use super::super::super::{configure_fixture as configure, existing_identity};
        use super::super::tests::pair_device;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (mut directory, signer) = Directory::load(path, local).unwrap();
        let writer = directory.local_grant(local).unwrap();
        let before = directory.roster.clone();
        let paired = pair_device(path, &mut directory, writer.account);
        let other = directory.local_grant(paired).unwrap();
        let after = &directory.roster;
        let mut sender = Proofs::new(path);
        let mut issue = |view: &Roster, device, signer: &SigningKey, first| {
            let key = Key::fresh().unwrap();
            let handle = rand::random();
            let id = sender
                .issue(view, signer, device, first, &key, handle)
                .unwrap();
            (
                id,
                Binding {
                    device,
                    controls: view.tip(),
                    handle,
                    grant: Some(id),
                },
                key,
            )
        };
        let (old, original, old_key) = issue(&before, writer.device, &signer, 1);
        let (id, binding, key) = issue(after, writer.device, &signer, 2);
        let (independent, paired, paired_key) =
            issue(after, other.device, &SigningKey::from_bytes(&[5; 32]), 1);
        let bytes = sender.bytes(&id).unwrap();
        fs::remove_file(path.join("network.epochs").join(hex::encode(id))).unwrap();
        for extra in [1, 65_538] {
            let mut reader = Proofs::new(path);
            reader.adopt(path, &directory, local);
            reader
                .replay(after, &binding, &key, 2, rand::random())
                .unwrap();
            reader
                .replay(after, &binding, &key, extra, rand::random())
                .unwrap();
            reader
                .replay(after, &original, &old_key, 3, rand::random())
                .unwrap();
            reader
                .replay(after, &paired, &paired_key, 1, rand::random())
                .unwrap();
            assert!(!reader.included_in(&old, 3, after));
            assert!(reader.included_in(&independent, 1, after));
            assert!(
                reader
                    .check(after, &binding, &key, Some(2), Some(bytes.clone()))
                    .is_err()
            );
            assert!(!reader.contains(&id));
            assert!(!reader.included_in(&old, 3, after));
        }
        let mut reader = Proofs::new(path);
        reader.adopt(path, &directory, local);
        reader
            .replay(after, &binding, &key, 2, rand::random())
            .unwrap();
        reader.reader.as_mut().unwrap().keys.insert(
            after.history_key(&writer.account).unwrap(),
            Secret::generate().unwrap(),
        );
        assert!(
            reader
                .check(after, &binding, &key, Some(2), Some(bytes.clone()))
                .is_err()
        );
        assert!(!reader.contains(&id));

        let mut reader = Proofs::new(path);
        let mut wrong = binding;
        wrong.handle[0] ^= 1;
        reader
            .replay(after, &wrong, &key, 2, rand::random())
            .unwrap();
        assert!(
            reader
                .check(after, &binding, &key, Some(2), Some(bytes))
                .is_err()
        );
        assert!(!reader.contains(&id));
    }

    #[test]
    fn a_grant_opens_offline_only_for_the_certified_audience_at_that_epoch() {
        use super::super::super::{configure_fixture as configure, existing_identity};
        use lalia_core::roster::{Account, Device};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, signer) = Directory::load(path, local).unwrap();
        let roster = &directory.roster;
        let writer = directory.local_grant(local).unwrap();
        let recipient = Secret::generate().unwrap();
        let guest = Account::certify_recipients(
            roster.network(),
            &SigningKey::from_bytes(&[3; 32]),
            &[Device {
                incarnation: [4; 32],
                signing_key: &SigningKey::from_bytes(&[5; 32]),
                endpoint: &SigningKey::from_bytes(&[6; 32]),
            }],
            None,
            &[Secret::generate().unwrap().public()],
            recipient.public(),
        )
        .unwrap();
        let revision = guest.verify(roster.network()).unwrap();
        let before = roster.invite(&signer, guest).unwrap();
        let root = fs::read(path.join("network.root")).unwrap();
        let after = before
            .remove(
                &SigningKey::from_bytes(&root.try_into().unwrap()),
                revision,
                &[],
            )
            .unwrap();
        let mut writer_proofs = Proofs::new(path);
        let mut reader_proofs = Proofs::new(path);
        for (view, first) in [(&before, 1), (&after, 20)] {
            let secret = Key::fresh().unwrap();
            let handle = rand::random();
            let id = writer_proofs
                .issue(view, &signer, writer.device, first, &secret, handle)
                .unwrap();
            let bytes = writer_proofs.bytes(&id).unwrap();
            let binding = Binding {
                device: writer.device,
                controls: view.tip(),
                handle,
                grant: Some(id),
            };
            let (grant, _) = verify(EPOCH, &after, &bytes).unwrap();
            let mut wrong = [binding; 3];
            wrong[0].controls[0] ^= 1;
            wrong[1].device[0] ^= 1;
            wrong[2].handle[0] ^= 1;
            for altered in wrong {
                assert!(
                    reader_proofs
                        .check(&after, &altered, &secret, Some(first), Some(bytes.clone()))
                        .is_err()
                );
                assert!(!reader_proofs.contains(&id));
            }
            let opened = grant.key(revision, &recipient);
            if first == 1 {
                let recovered = opened.unwrap();
                assert_eq!(
                    recovered
                        .open_number(directory.genesis(), &handle, &grant.payload[32..])
                        .unwrap(),
                    first
                );
            } else {
                assert!(opened.is_err());
                let mut backup = Proofs::new(path);
                backup
                    .replay(&before, &binding, &secret, first, rand::random())
                    .unwrap();
                assert!(!backup.contains(&id));
                assert!(!backup.missing.contains_key(&id));
                assert!(
                    reader_proofs
                        .check(&before, &binding, &secret, Some(first), Some(bytes.clone()))
                        .is_err()
                );
            }
            let public = view.history_key(&writer.account).unwrap();
            let own = rekey::load(path, view, &writer, public).unwrap();
            let own_key = grant.key(writer.account, &own).unwrap();
            reader_proofs.adopt(path, &directory, local);
            reader_proofs
                .reader
                .as_mut()
                .unwrap()
                .keys
                .insert(public, Secret::generate().unwrap());
            assert!(
                reader_proofs
                    .check(&after, &binding, &own_key, Some(first), Some(bytes.clone()))
                    .is_err()
            );
            reader_proofs
                .reader
                .as_mut()
                .unwrap()
                .keys
                .insert(public, own);
            assert!(
                reader_proofs
                    .check(
                        &after,
                        &binding,
                        &own_key,
                        Some(first + 65_536),
                        Some(bytes.clone())
                    )
                    .is_err()
            );
            assert!(!reader_proofs.contains(&id));
            reader_proofs
                .check(&after, &binding, &own_key, Some(first), Some(bytes.clone()))
                .unwrap();
            reader_proofs
                .check(&after, &binding, &own_key, Some(first + 65_535), None)
                .unwrap();
            assert!(
                reader_proofs
                    .check(&after, &binding, &own_key, Some(first + 65_536), None)
                    .is_err()
            );
            // Cached proof under a later view is not authorization to use
            // an earlier share's audience or a position before the epoch.
            assert!(
                reader_proofs
                    .check(&after, &binding, &secret, Some(first - 1), None)
                    .is_err()
            );
            assert_eq!(
                reader_proofs
                    .check(&before, &binding, &secret, Some(first), None)
                    .is_ok(),
                first == 1
            );
            let mut corrupt = bytes.to_vec();
            *corrupt.last_mut().unwrap() ^= 1;
            assert!(
                reader_proofs
                    .check(&after, &binding, &secret, Some(first), Some(corrupt.into()))
                    .is_err()
            );
        }
    }

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../../doc/vectors/general-seal.json")).unwrap()
    }

    fn vector_audience(v: &Value) -> Audience {
        let accounts = v["accounts"].as_array().unwrap();
        let audience = Audience::from_readers(
            accounts
                .iter()
                .rev()
                .chain(accounts)
                .map(|a| (id(&a["revision"]), a.get("history_key").map(id)))
                .collect(),
            std::iter::empty(),
        );
        assert_eq!(audience.root, id(&v["audience"]));
        assert_eq!(audience.keyless, 1);
        audience
    }

    fn check_recipients(v: &Value, grant: &Verified<'_>, hash: Id, check: impl Fn(Key)) {
        for account in v["accounts"].as_array().unwrap() {
            let revision = id(&account["revision"]);
            let Some(seed) = account.get("recipient_seed") else {
                assert!(!grant.audience.accounts.contains_key(&revision));
                assert!(grant.key(revision, &Secret::generate().unwrap()).is_err());
                continue;
            };
            let info = grant
                .audience
                .info(grant.kind, grant.view, grant.issuer, revision, &hash);
            assert_eq!(info, bytes(&account["info"]));
            let recipient = Secret::from_bytes(id(seed));
            assert_eq!(recipient.public(), id(&account["history_key"]));
            check(grant.key(revision, &recipient).unwrap());
        }
    }

    #[test]
    fn independent_numbered_epoch_binds_the_signed_deposit_to_the_exact_grant() {
        let fixture = vectors();
        let epoch = &fixture["epoch"];
        let v = &fixture["epoch_grant"];
        let view = View {
            genesis: id(&fixture["genesis"]),
            tip: id(&epoch["controls"]),
        };
        let signer = id(&epoch["signer"]);
        let blob = bytes(&v["blob"]);
        let grant_id = address(&blob);
        assert_eq!(grant_id, id(&v["address"]));
        let manifest = parse(&blob).unwrap();
        let frontier: Vec<_> = v["frontier"].as_array().unwrap().iter().map(id).collect();
        assert_eq!(manifest.frontier, frontier);
        let grant = authenticate(EPOCH, view, signer, vector_audience(v), manifest).unwrap();
        assert_eq!(grant.issuer, id(&epoch["device"]));
        let (handle, number) = grant.payload.split_first_chunk::<32>().unwrap();
        assert_eq!(*handle, id(&epoch["handle"]));
        assert_eq!(number, bytes(&v["number"]));
        let mut wrong = *handle;
        wrong[0] ^= 1;
        check_recipients(v, &grant, id(&v["payload_hash"]), |key| {
            assert_eq!(
                key.open_number(view.genesis, handle, number).unwrap(),
                v["first"].as_u64().unwrap()
            );
            assert!(key.open_number(view.genesis, &wrong, number).is_err());
        });

        let (post, plaintext, binding) = Sealed::recover_bound(
            view.genesis,
            signer,
            &id(&epoch["secret"]),
            &bytes(&v["deposit"]),
        )
        .unwrap();
        assert_eq!(post.event(), id(&fixture["event"]));
        assert_eq!(*plaintext, bytes(&fixture["plaintext"]));
        assert_eq!(
            binding,
            Binding {
                device: grant.issuer,
                controls: grant.view.tip,
                handle: *handle,
                grant: Some(grant_id),
            }
        );
    }

    #[test]
    fn independent_share_authenticates_every_wrap_and_omits_only_keyless_accounts() {
        let fixture = vectors();
        let v = &fixture["share"];
        let audience = || vector_audience(v);
        let view = View {
            genesis: id(&v["genesis"]),
            tip: id(&v["tip"]),
        };
        let signer = id(&v["signer"]);
        let blob = bytes(&v["blob"]);
        let grant = authenticate(KIND, view, signer, audience(), parse(&blob).unwrap()).unwrap();
        assert_eq!(grant.issuer, id(&v["issuer"]));
        assert_eq!(grant.payload, bytes(&v["sealed_index"]));
        check_recipients(v, &grant, id(&v["index_hash"]), |key| {
            assert_eq!(
                *key.open_index(view.genesis, grant.payload).unwrap(),
                bytes(&v["index"])
            );
        });
        let manifest = bytes(&v["manifest"]).len();
        let last_signature = manifest + 1 + bytes(&v["signature"]).len();
        // Include the *other* recipient's wrap: opening our own slot would
        // succeed even if the signed manifest were never checked.
        for offset in [0, 36, manifest - 1, last_signature, blob.len() - 1] {
            let mut bad = blob.clone();
            bad[offset] ^= 1;
            assert!(authenticate(KIND, view, signer, audience(), parse(&bad).unwrap()).is_err());
        }
        let mut bad = audience();
        bad.root[0] ^= 1;
        assert!(authenticate(KIND, view, signer, bad, parse(&blob).unwrap()).is_err());
        assert!(authenticate(EPOCH, view, signer, audience(), parse(&blob).unwrap()).is_err());
        let mut other = view;
        other.genesis[0] ^= 1;
        assert!(authenticate(KIND, other, signer, audience(), parse(&blob).unwrap()).is_err());
    }
}
