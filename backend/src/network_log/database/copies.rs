//! Installation-only private range custody. Nothing here is a personal
//! message, a delivery receipt, a writer floor or a managed backup input.
use super::*;
use crate::network_seal::direct::history::range::{self, Link, MAX_ENTRY, Point};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::DirBuilderExt,
};

pub const DEFAULT_BYTES: u64 = 100_000_000;
pub const PAGE: usize = 64;
pub const PAGE_BYTES: usize = 1_000_000;
const DIR: &str = "network.copies";
const PENDING: &str = ".pending";
const INDEX: u64 = 1024;

#[derive(Debug, Eq, PartialEq)]
pub enum Admission {
    Stored(Id),
    Full,
    Refused,
}

struct Saved {
    link: Link,
    charge: u64,
}

pub struct Copies {
    dir: ProfileLock,
    key: Key,
    genesis: Id,
    local: Id,
    views: range::Views,
    index: BTreeMap<Id, Saved>,
    parents: BTreeSet<Point>,
    quarantined: BTreeMap<Id, u64>,
    charged: BTreeMap<Id, u64>,
    used: u64,
    paused: bool,
}

impl Copies {
    pub(super) fn open(
        parent: &ProfileLock,
        scope: &Scope<'_>,
        roster: &Roster,
    ) -> io::Result<Self> {
        check_lock(parent)?;
        let path = parent.dir.join(DIR);
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o700).create(&path)?;
                parent.lock.sync_all()?;
            }
            Ok(meta) if meta.is_dir() && private(&meta) => {}
            _ => return Err(invalid()),
        }
        let dir = ProfileLock::acquire(&path)?;
        check_lock(&dir)?;
        let mut copies = Self {
            dir,
            key: scope.key("lalia local peer copies"),
            genesis: scope.genesis,
            local: scope.identity[2],
            views: range::Views::default(),
            index: BTreeMap::new(),
            parents: BTreeSet::new(),
            quarantined: BTreeMap::new(),
            charged: BTreeMap::new(),
            used: 0,
            paused: false,
        };
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == PENDING {
                let meta = entry.path().symlink_metadata()?;
                regular(&meta)?;
                if meta.len() > (MAX_ENTRY + OVERHEAD) as u64 {
                    return Err(invalid());
                }
                fs::remove_file(entry.path())?;
                continue;
            }
            let mut address = [0; 32];
            hex::decode_to_slice(name.as_encoded_bytes(), &mut address).map_err(|_| invalid())?;
            if name != hex::encode(address).as_str() {
                return Err(invalid());
            }
            let meta = entry.path().symlink_metadata()?;
            regular(&meta)?;
            let charge = Self::charge(&meta);
            // A damaged or newer entry isn't evidence about any owner.
            // Keep it charged but out of every inventory until reverified.
            if let Ok(link) = copies
                .read(address)
                .and_then(|wire| copies.views.verify(roster, &wire))
                && link.point.address == address
                && link.point.source.owner != scope.identity[0]
            {
                copies.record(link, charge);
            } else {
                copies.quarantined.insert(address, charge);
                copies.used += charge;
            }
        }
        copies.dir.lock.sync_all()?;
        copies.reconcile(roster)?;
        Ok(copies)
    }

    fn aad(&self, address: Id) -> Aad<Vec<u8>> {
        Aad::from([self.genesis, self.local, address].concat())
    }

    fn charge(meta: &Metadata) -> u64 {
        meta.len()
            .max(meta.blocks() * 512)
            .max(meta.blksize().max(4096))
            + INDEX
    }

    fn read(&self, address: Id) -> io::Result<Vec<u8>> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = File::from(rustix::fs::openat(
            &self.dir.lock,
            hex::encode(address),
            flags,
            Mode::empty(),
        )?);
        let meta = file.metadata()?;
        regular(&meta)?;
        if meta.len() > (MAX_ENTRY + OVERHEAD) as u64 {
            return Err(invalid());
        }
        let mut sealed = Vec::new();
        file.take(meta.len() + 1).read_to_end(&mut sealed)?;
        if sealed.len() as u64 != meta.len() {
            return Err(invalid());
        }
        let wire = self.key.open(self.aad(address), &mut sealed)?;
        Ok(wire.to_vec())
    }

    fn record(&mut self, link: Link, charge: u64) {
        self.parents.extend(link.previous);
        self.used += charge;
        *self.charged.entry(link.point.source.owner).or_default() += charge;
        self.index
            .insert(link.point.address, Saved { link, charge });
    }

    fn owner(&self, roster: &Roster, endpoint: Id) -> Option<Id> {
        if self.paused || roster.pin().genesis != self.genesis || roster.requires_update() {
            return None;
        }
        let reader = roster.active(&endpoint)?;
        let owner = roster.stable_account(&reader.account)?;
        roster.direct_peer(&self.local, owner)?;
        roster.history_key(&reader.account)?;
        Some(owner)
    }

    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn unreadable(&self) -> usize {
        self.quarantined.len()
    }

    /// A device cannot multiply its account's credit by opening more links.
    pub fn credit(&self, roster: &Roster, endpoint: Id, limit: u64) -> u64 {
        let Some(owner) = self.owner(roster, endpoint) else {
            return 0;
        };
        let used = self.charged.get(&owner).copied().unwrap_or_default();
        limit
            .saturating_sub(self.used)
            .min((limit / 2).saturating_sub(used))
    }

    pub fn deposit(
        &mut self,
        roster: &Roster,
        endpoint: Id,
        limit: u64,
        wire: &[u8],
    ) -> io::Result<Admission> {
        let Some(owner) = self.owner(roster, endpoint) else {
            return Ok(Admission::Refused);
        };
        let Ok(link) = self.views.verify(roster, wire) else {
            return Ok(Admission::Refused);
        };
        let source = link.point.source;
        if source.owner != owner
            || !roster.active(&endpoint).is_some_and(|grant| {
                grant.device == source.issuer
                    && roster.history_key(&grant.account) == Some(source.generation)
            })
        {
            return Ok(Admission::Refused);
        }
        check_lock(&self.dir)?;
        let address = link.point.address;
        if self.quarantined.contains_key(&address) {
            return Ok(Admission::Refused);
        }
        if self.index.contains_key(&address) {
            if self.read(address)? != wire {
                return Err(invalid());
            }
            return Ok(Admission::Stored(address));
        }
        let credit = self.credit(roster, endpoint, limit);
        let block = self.dir.lock.metadata()?.blksize().max(4096);
        let reserve = ((wire.len() + OVERHEAD) as u64).next_multiple_of(block) + INDEX;
        if reserve > credit {
            return Ok(Admission::Full);
        }
        let sealed = self.key.seal(self.aad(address), wire)?;
        let mut file = tempfile::Builder::new()
            .prefix(PENDING)
            .rand_bytes(0)
            .tempfile_in(&self.dir.dir)?;
        file.write_all(&sealed)?;
        file.as_file().sync_all()?;
        let meta = file.as_file().metadata()?;
        let charge = Self::charge(&meta);
        if charge > credit {
            return Ok(Admission::Full);
        }
        check_lock(&self.dir)?;
        self.paused = true;
        file.persist_noclobber(self.dir.dir.join(hex::encode(address)))?;
        self.dir.lock.sync_all()?;
        self.record(link, charge);
        self.paused = false;
        Ok(Admission::Stored(address))
    }

    /// Show every disconnected end to the owner. Only the actual writer
    /// also sees intermediate addresses, to avoid re-uploading those bytes.
    pub fn inventory(&self, roster: &Roster, endpoint: Id, after: Option<Id>) -> Vec<Id> {
        use std::ops::Bound::{Excluded, Unbounded};
        let Some(owner) = self.owner(roster, endpoint) else {
            return vec![];
        };
        let Some(reader) = roster.active(&endpoint) else {
            return vec![];
        };
        self.index
            .range((after.map_or(Unbounded, Excluded), Unbounded))
            .filter_map(|(&id, saved)| {
                let point = saved.link.point;
                (point.source.owner == owner
                    && (point.source.issuer == reader.device || !self.parents.contains(&point)))
                .then_some(id)
            })
            .take(PAGE)
            .collect()
    }

    /// Only release on a current authenticated full link. Missing and
    /// unauthorized addresses give exactly the same empty result.
    pub fn page(&self, roster: &Roster, endpoint: Id, address: Id) -> io::Result<Vec<Vec<u8>>> {
        self.page_bounded(roster, endpoint, address, PAGE_BYTES)
    }

    pub fn page_bounded(
        &self,
        roster: &Roster,
        endpoint: Id,
        address: Id,
        bytes: usize,
    ) -> io::Result<Vec<Vec<u8>>> {
        let Some(owner) = self.owner(roster, endpoint) else {
            return Ok(vec![]);
        };
        check_lock(&self.dir)?;
        let mut next = self.index.get(&address).map(|s| s.link.point);
        let mut out = vec![];
        let mut remaining = PAGE_BYTES.min(bytes);
        while let Some(point) = next {
            let Some(saved) = self.index.get(&point.address) else {
                break;
            };
            if point.source.owner != owner || saved.link.point != point || out.len() == PAGE {
                break;
            }
            let wire = self.read(point.address)?;
            let Some(left) = remaining.checked_sub(4 + wire.len()) else {
                break;
            };
            remaining = left;
            out.push(wire);
            next = saved.link.previous;
        }
        Ok(out)
    }

    pub fn review(&self) -> Id {
        let mut digest = blake3::Hasher::new_derive_key("lalia free peer copies");
        digest.update(&self.genesis).update(&self.local);
        for id in self.index.keys() {
            digest.update(id);
        }
        digest.update(b"quarantine");
        for id in self.quarantined.keys() {
            digest.update(id);
        }
        *digest.finalize().as_bytes()
    }

    pub fn free(&mut self, reviewed: Id) -> io::Result<()> {
        if reviewed != self.review() {
            return Err(io::Error::other(
                "Stored copies changed. Review them again.",
            ));
        }
        self.remove(None)
    }

    pub fn reconcile(&mut self, roster: &Roster) -> io::Result<()> {
        if self.genesis != roster.pin().genesis {
            return Err(invalid());
        }
        let removed: BTreeSet<_> = roster.removed_accounts().collect();
        if removed.is_empty() {
            return Ok(());
        }
        self.remove(Some(&removed))
    }

    fn remove(&mut self, removed: Option<&BTreeSet<Id>>) -> io::Result<()> {
        if self.paused {
            return Err(invalid());
        }
        check_lock(&self.dir)?;
        self.paused = true;
        let mut addresses: Vec<_> = self
            .index
            .iter()
            .filter_map(|(&id, s)| {
                removed
                    .is_none_or(|owners| owners.contains(&s.link.point.source.owner))
                    .then_some(id)
            })
            .collect();
        if removed.is_none() {
            addresses.extend(self.quarantined.keys().copied());
        }
        for address in addresses {
            regular(&self.dir.dir.join(hex::encode(address)).symlink_metadata()?)?;
            rustix::fs::unlinkat(
                &self.dir.lock,
                hex::encode(address),
                rustix::fs::AtFlags::empty(),
            )?;
            if let Some(saved) = self.index.remove(&address) {
                // We remove entire accounts, including any forks sharing
                // this predecessor, or the entire store.
                if let Some(parent) = saved.link.previous {
                    self.parents.remove(&parent);
                }
                self.used -= saved.charge;
                *self
                    .charged
                    .get_mut(&saved.link.point.source.owner)
                    .ok_or_else(invalid)? -= saved.charge;
            } else {
                self.used -= self.quarantined.remove(&address).ok_or_else(invalid)?;
            }
        }
        self.dir.lock.sync_all()?;
        self.paused = false;
        Ok(())
    }
}
