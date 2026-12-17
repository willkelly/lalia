//! One atomic replacement per shared body. The caller holds the profile
//! lock and supplies authenticated local storage. A failed publication
//! must suspend the writer until reopen, including after a failed fsync.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MIB: usize = 1 << 20;
pub const MEMBER_DIR: &str = "network.courier";
pub const MAX_BUDGET: usize = 256 * MIB;
// JSON byte arrays and metadata for at most one sender's worth of slots.
pub const MAX_FILE: usize = 5 * MIB;
pub const MAX_SEALED: usize = MAX_FILE + crate::network_seal::AEAD_OVERHEAD;

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
struct Charge {
    handles: usize,
    bytes: usize,
}

#[derive(Default)]
struct Usage {
    total: usize,
    by_sender: BTreeMap<Id, Charge>,
    by_recipient: BTreeMap<Id, Charge>,
}

impl Usage {
    fn fits(&self, limit: usize, sender: Id, recipient: Id, extra: Charge) -> bool {
        let from = self.by_sender.get(&sender).copied().unwrap_or_default();
        let to = self
            .by_recipient
            .get(&recipient)
            .copied()
            .unwrap_or_default();
        self.total + extra.bytes <= limit
            && from.handles + extra.handles <= 64
            && from.bytes + extra.bytes <= MIB
            && to.handles + extra.handles <= 256
            && to.bytes + extra.bytes <= 4 * MIB
    }

    fn change(&mut self, group: &Group, add: bool) {
        let bytes = group.cost();
        for (map, account) in [
            (&mut self.by_sender, group.sender),
            (&mut self.by_recipient, group.recipient),
        ] {
            let charge = map.entry(account).or_default();
            if add {
                charge.handles += 1;
                charge.bytes += bytes;
            } else {
                charge.handles -= 1;
                charge.bytes -= bytes;
                if charge.handles == 0 {
                    map.remove(&account);
                }
            }
        }
        if add {
            self.total += bytes;
        } else {
            self.total -= bytes;
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Group {
    writer: Id,
    device: Id,
    sender: Id,
    recipient: Id,
    handle: Id,
    hash: Id,
    pub(super) expires: u64,
    deadline: u64,
    body: Vec<u8>,
    pub(super) slots: Vec<Slot>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Slot {
    reader: Id,
    device: Id,
    pub(super) id: Id,
    pub(super) ticket: Vec<u8>,
}

impl Group {
    fn cost(&self) -> usize {
        self.body.len() + MAX_RECORD * self.slots.len().max(1)
    }

    fn wake(&self) -> u64 {
        if self.slots.is_empty() {
            self.expires
        } else {
            self.deadline
        }
    }

    fn current(&self, slot: &Slot, roster: &Roster, local: Id, now: u64) -> bool {
        Route::new(roster, self.writer, slot.reader, local).is_some_and(|route| {
            route.author.device == self.device
                && route.sender == self.sender
                && route.account == self.recipient
                && route.destination.device == slot.device
                && route.verify(&slot.ticket, now).is_some_and(|d| {
                    d.id == slot.id
                        && d.handle == self.handle
                        && d.expires == self.expires
                        && d.hash == self.hash
                        && d.matches(&self.body)
                })
        })
    }
}

fn name(writer: Id, handle: Id) -> Id {
    *blake3::Hasher::new()
        .update(b"lalia/courier/group\0")
        .update(&writer)
        .update(&handle)
        .finalize()
        .as_bytes()
}

pub trait Storage {
    /// Persist a sealed replacement or remove a group, then sync the directory.
    fn publish(&mut self, name: Id, data: Option<&[u8]>) -> io::Result<()>;
}

#[derive(Debug, Eq, PartialEq)]
pub enum Admission {
    Stored,
    Duplicate,
    Full,
    Invalid,
}

/// Volatile transfer identity. Never reuse a position after removal:
/// a reply may cross expiry, a replacement or another deposit.
#[derive(Clone, Copy)]
pub struct Work<'a> {
    pub position: usize,
    pub id: Id,
    pub sender: Id,
    pub writer: Id,
    pub ticket: &'a [u8],
    pub body: &'a [u8],
}

pub struct Spool<S> {
    local: Id,
    storage: S,
    usage: Usage,
    groups: BTreeMap<Id, Group>,
    expiry: BTreeSet<(u64, Id)>,
    next: usize,
    // Destination, append position -> group, recipient endpoint.
    jobs: BTreeMap<(Id, usize), (Id, Id)>,
    positions: BTreeMap<Id, (Id, usize)>,
}

impl<S> Spool<S> {
    pub fn new(local: Id, storage: S) -> Self {
        Self {
            local,
            storage,
            usage: Usage::default(),
            groups: BTreeMap::new(),
            expiry: BTreeSet::new(),
            next: 0,
            jobs: BTreeMap::new(),
            positions: BTreeMap::new(),
        }
    }

    pub fn used(&self) -> usize {
        self.usage.total
    }

    pub fn storage(&self) -> &S {
        &self.storage
    }

    pub fn deadline(&self) -> Option<u64> {
        self.expiry.first().map(|&(deadline, _)| deadline)
    }

    /// Input must have been authenticated against the genesis and file name.
    /// Discard this instance on failure. Reconcile authority before serving.
    pub fn restore(&mut self, file: Id, data: &[u8], limit: usize) -> io::Result<()> {
        if data.len() > MAX_FILE {
            return Err(invalid());
        }
        let group: Group = serde_json::from_slice(data)?;
        let mut devices = BTreeSet::new();
        let mut ids = BTreeSet::new();
        if name(group.writer, group.handle) != file
            || self.groups.contains_key(&file)
            || group.deadline > group.expires
            || group.expires - group.deadline > SKEW_MS
            || group.slots.iter().any(|s| {
                !devices.insert(s.reader)
                    || !ids.insert(s.id)
                    || self.positions.contains_key(&s.id)
                    || s.ticket.is_empty()
                    || s.ticket.len() > MAX_RECORD
            })
            || if group.slots.is_empty() {
                !group.body.is_empty() || group.deadline == group.expires
            } else {
                body_hash(&group.body) != Some(group.hash)
            }
            || !self.usage.fits(
                limit.min(MAX_BUDGET),
                group.sender,
                group.recipient,
                Charge {
                    handles: 1,
                    bytes: group.cost(),
                },
            )
        {
            return Err(invalid());
        }
        self.install(file, group);
        Ok(())
    }

    fn install(&mut self, file: Id, group: Group) {
        if let Some(old) = self.groups.remove(&file) {
            self.usage.change(&old, false);
            self.expiry.remove(&(old.wake(), file));
            let retained: BTreeSet<_> = group.slots.iter().map(|s| s.id).collect();
            for slot in old.slots {
                if !retained.contains(&slot.id)
                    && let Some(position) = self.positions.remove(&slot.id)
                {
                    self.jobs.remove(&position);
                }
            }
        }
        if group.slots.is_empty() && group.deadline == group.expires {
            return;
        }
        for slot in &group.slots {
            self.positions.entry(slot.id).or_insert_with(|| {
                let key = (slot.reader, self.next);
                self.next += 1;
                self.jobs.insert(key, (file, slot.reader));
                key
            });
        }
        self.usage.change(&group, true);
        self.expiry.insert((group.wake(), file));
        self.groups.insert(file, group);
    }
}

impl<S: Storage> Spool<S> {
    fn commit(&mut self, file: Id, mut group: Group) -> io::Result<()> {
        // For a fast author clock, retain a charged handle with no
        // ciphertext or wraps until even the author's deadline has passed.
        if group.slots.is_empty() {
            group.body = Vec::new();
        }
        let data = (!group.slots.is_empty() || group.deadline < group.expires)
            .then(|| serde_json::to_vec(&group))
            .transpose()?;
        self.storage.publish(file, data.as_deref())?;
        self.install(file, group);
        Ok(())
    }

    /// The route's writer is the authenticated peer, never a forwarded identity.
    pub fn deposit(
        &mut self,
        route: &Route<'_>,
        ticket: &[u8],
        body: &[u8],
        now: u64,
        limit: usize,
    ) -> io::Result<Admission> {
        if limit == 0 {
            return Ok(Admission::Full);
        }
        let Some(deposit) = route
            .verify(ticket, now)
            .filter(|d| route.courier == self.local && d.matches(body))
        else {
            return Ok(Admission::Invalid);
        };
        let file = name(route.writer, deposit.handle);
        let existing = self.groups.get(&file);
        if let Some(group) = existing {
            if group.sender != route.sender
                || group.device != route.author.device
                || group.recipient != route.account
                || group.hash != deposit.hash
                || group.expires != deposit.expires
                || group.deadline <= now
            {
                return Ok(Admission::Invalid);
            }
            if let Some(slot) = group.slots.iter().find(|s| s.reader == route.reader) {
                return Ok(if slot.id == deposit.id {
                    Admission::Duplicate
                } else {
                    Admission::Invalid
                });
            }
        }
        let extra = Charge {
            handles: usize::from(existing.is_none()),
            bytes: if existing.is_some_and(|g| g.slots.is_empty()) {
                0
            } else {
                MAX_RECORD
            } + if existing.is_none_or(|g| g.body.is_empty()) {
                body.len()
            } else {
                0
            },
        };
        if !self
            .usage
            .fits(limit.min(MAX_BUDGET), route.sender, route.account, extra)
        {
            return Ok(Admission::Full);
        }
        let mut group = existing.cloned().unwrap_or_else(|| Group {
            writer: route.writer,
            device: route.author.device,
            sender: route.sender,
            recipient: route.account,
            handle: deposit.handle,
            hash: deposit.hash,
            expires: deposit.expires,
            deadline: deposit.deadline(now),
            slots: vec![],
            body: vec![],
        });
        if group.body.is_empty() {
            group.body.extend_from_slice(body);
        }
        group.slots.push(Slot {
            reader: route.reader,
            device: route.destination.device,
            id: deposit.id,
            ticket: ticket.to_vec(),
        });
        self.commit(file, group)?;
        Ok(Admission::Stored)
    }

    pub fn next(
        &self,
        roster: &Roster,
        peer: Id,
        cursor: usize,
        parked: &BTreeSet<Id>,
        now: u64,
    ) -> Option<Work<'_>> {
        self.jobs
            .range((peer, cursor)..=(peer, usize::MAX))
            .find_map(|(&(_, position), &(file, reader))| {
                let group = self.groups.get(&file)?;
                if group.deadline <= now
                    || group.deadline - now > TTL_MS
                    || parked.contains(&group.sender)
                {
                    return None;
                }
                let slot = group.slots.iter().find(|s| s.reader == reader)?;
                if !group.current(slot, roster, self.local, now) {
                    return None;
                }
                Some(Work {
                    position,
                    id: slot.id,
                    sender: group.sender,
                    writer: group.writer,
                    ticket: &slot.ticket,
                    body: &group.body,
                })
            })
    }

    /// Only for a custody acknowledgement or permanent refusal on this
    /// exact authenticated offer. A park or reset never discharges a slot.
    pub fn finish(
        &mut self,
        roster: &Roster,
        peer: Id,
        position: usize,
        ticket: Id,
        now: u64,
    ) -> io::Result<bool> {
        let Some(&(file, reader)) = self.jobs.get(&(peer, position)) else {
            return Ok(false);
        };
        let group = &self.groups[&file];
        let Some((index, slot)) = group
            .slots
            .iter()
            .enumerate()
            .find(|(_, s)| s.reader == reader)
        else {
            return Ok(false);
        };
        if slot.id != ticket
            || group.deadline <= now
            || group.deadline - now > TTL_MS
            || !group.current(slot, roster, self.local, now)
        {
            return Ok(false);
        }
        let mut changed = group.clone();
        changed.slots.swap_remove(index);
        self.commit(file, changed)?;
        Ok(true)
    }

    pub fn expire(&mut self, now: u64) -> io::Result<()> {
        while let Some(&(deadline, file)) = self.expiry.first() {
            if deadline > now {
                break;
            }
            let mut group = self.groups[&file].clone();
            group.slots.clear();
            if group.expires <= now {
                group.deadline = group.expires;
            }
            self.commit(file, group)?;
        }
        Ok(())
    }

    /// Freeze on incomplete authority. Never discard merely because the
    /// local installation cannot currently serve a link.
    pub fn reconcile(&mut self, roster: &Roster) -> io::Result<()> {
        if roster.requires_update() {
            return Ok(());
        }
        let retired: BTreeSet<_> = roster.retired_direct_devices().collect();
        let stop = retired.contains(&self.local);
        let mut changes = vec![];
        for (&file, group) in &self.groups {
            let drop_all = retired.contains(&group.writer) || stop;
            if drop_all || group.slots.iter().any(|s| retired.contains(&s.reader)) {
                changes.push((file, drop_all));
            }
        }
        for (file, drop_all) in changes {
            let mut group = self.groups[&file].clone();
            group
                .slots
                .retain(|s| !drop_all && !retired.contains(&s.reader));
            if group.slots.is_empty() {
                group.deadline = group.expires;
            }
            self.commit(file, group)?;
        }
        Ok(())
    }
}
