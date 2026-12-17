//! Durable public-channel relay packets for one network and local endpoint.
//! The caller verifies the signed membership controls and packets, including on
//! replay, and handles duplicates. No packet is decoded or re-encoded here.
//!
//! `network.journal` holds a little-endian u32 size and wire per record.
//! Zero introduces a 32-byte membership control ID. Each control after
//! genesis is recorded once. New records start with a marker and end with
//! a BLAKE3 checksum binding scope (genesis and local endpoint), byte
//! offset, size and contents. This lets salvage resynchronize after damage.
//!
//! `network.head` commits a little-endian u64 byte count and a rolling
//! checksum seeded with scope. New heads also commit the journal selector
//! and a separate proof covering scope, the head and all saved control IDs
//! in order. Even when packets are lost, no control can silently disappear.
//! If the selector, count, rolling checksum or a control frame is damaged,
//! salvage can also prove an exact reconstruction against the original proof.
//! Legacy heads (no proof, unframed records) require an intact prefix;
//! the next write upgrades them by atomic replacement.
//! Sync the journal before atomically replacing the head;
//! a crash can leave a partial or complete extra record, never acknowledged.
//! Compaction writes the inactive journal first. A `B` in the head
//! selects `network.journal-b` in place of `network.journal`. Only after that
//! switch is durable may the old journal be removed. If interrupted, the
//! next checkpoint or append finishes cleanup without mutating on inspection.
//! Repair first saves the original head and journals, including any tails,
//! in a separate `network.damaged-*` directory never used for replay.
//! Call `expire_archives` under the profile lock at startup and on each
//! `next_archive_expiry` to discard interrupted repairs and week-old copies.
//! This detects damage, not malicious replacement of local storage.

use crate::publication::{stage, stage_initial};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

type StageHead = fn(&Path, &[u8]) -> io::Result<NamedTempFile>;

mod archive;
#[cfg(target_os = "linux")]
pub mod database;
#[cfg(test)]
pub(crate) mod general_fixture;
mod repair;
pub mod safe;
mod seal;

/// First byte of a local packet in the journal or selected SQLite input.
/// Never reuse a retired tag: compaction preserves unknown extensions.
pub mod tag {
    pub const SAFE_POST: u8 = 0;
    pub const SAFE_RECEIPT: u8 = 1;
    pub const UNVERIFIED: u8 = 2; // Legacy receipts without a courier.
    pub const WITHDRAWN: u8 = 3;
    pub const FORWARDED: u8 = 4;
    pub const PRIVATE_WITNESS: u8 = 5;
    // 6 was a clock extension in earlier builds.
    pub const HELD: u8 = 7;
    pub const GENERAL_POST: u8 = 8;
    pub const GENERAL_RECEIPT: u8 = 9;
    pub const ARCHIVED: u8 = 10;
    pub const LOCAL_EDIT: u8 = 11;
    pub const PRIVATE: u8 = 12;
    pub const ISSUED: u8 = 13;
    pub const FETCHED: u8 = 14;
    pub const LOCAL_DOCUMENT_EDIT: u8 = 15;
}

const HEAD: &str = "network.head";
const HEAD_SIZE: usize = 73;
const JOURNAL: &str = "network.journal";
const ALTERNATE: &str = "network.journal-b";
const MAX_WIRE: usize = 65_536;
// Candidate, last committed and excluded text. JSON may
// need six bytes per control character. Allow room for IDs and the AEAD.
pub const MAX_NOTE_COPY: usize =
    3 * lalia_core::history::channel::NotePrefix::OPERATIONS * 6 + 1024;
pub const NOTE_COPY: &str = "network.note-copy";
const MARKER: &[u8; 4] = b"LLJR";
pub const FRAME_OVERHEAD: usize = 4 + 4 + 32;
const MAX_FRAME: usize = MAX_WIRE + FRAME_OVERHEAD;

const DATABASE: &str = "profile.db";
const ENVELOPE: &str = "profile.key";
const WITNESS: &str = "profile.witness";
const WAL: &str = "profile.db-wal";
const SHM: &str = "profile.db-shm";
const ROLLBACK: &str = "profile.db-journal";

const RETIRED: &str = "This history was made by a retired experimental build. Start a new profile in another directory. Your saved history was not changed.";
pub const LEGACY_CONTACTS: &str = "network.holders";

// The operator key and configuration can be lost independently of the
// only remaining copy of a deposit. Member inventories use network.inventory.
const OPERATOR: [&str; 5] = [
    "holder.key",
    "holder.json",
    "holder.courier",
    "inventory",
    "objects",
];

pub fn require_member_or_pair(dir: &Path) -> io::Result<()> {
    for name in OPERATOR {
        match dir.join(name).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "Found {name} from a retired experimental build. Keep this directory: it may hold other members’ only copies. Start a new profile elsewhere."
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// A missing legacy head is normally valid on first open. Never infer
/// first use (or attempt legacy repair) alongside a newer store, even
/// if its profile marker or the target of a link has been lost.
pub fn require_legacy(dir: &Path) -> io::Result<()> {
    require_member_or_pair(dir)?;
    for name in [
        "network.local",
        DATABASE,
        ENVELOPE,
        WITNESS,
        WAL,
        SHM,
        ROLLBACK,
    ] {
        match dir.join(name).symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    if name == "network.local" {
                        RETIRED
                    } else {
                        "This build cannot open SQLite local history. Use the build that created it or start a new profile in another directory."
                    },
                ));
            }
        }
    }
    Ok(())
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    for part in parts {
        hash.update(part);
    }
    *hash.finalize().as_bytes()
}

fn control_set(controls: &[[u8; 32]]) -> io::Result<([u8; 32], BTreeSet<[u8; 32]>)> {
    let Some((genesis, rest)) = controls.split_first() else {
        return Err(io::Error::other("missing network genesis"));
    };
    let mut ids: BTreeSet<_> = rest.iter().copied().collect();
    ids.remove(genesis);
    Ok((*genesis, ids))
}

#[derive(Clone, Copy, PartialEq)]
enum ReadMode {
    Legacy,
    Strict,
    Salvage,
    Reconstruct { alternate: bool, proof: [u8; 32] },
}

/// One stored journal record. A packet can have exactly the same bytes
/// as a control ID; only the framing distinguishes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Control(&'a [u8; 32]),
    Packet(&'a [u8]),
}

#[derive(Clone, Copy, PartialEq)]
struct Prefix {
    bytes: u64,
    hash: [u8; 32],
    scope: [u8; 32],
    controls: [u8; 32],
    skipped: bool,
}

impl Prefix {
    fn empty(genesis: [u8; 32], local: [u8; 32]) -> Self {
        let scope = digest(&[&genesis, &local]);
        Self {
            bytes: 0,
            // A truncated new head must not verify as a legacy head, even
            // when it commits an empty journal.
            hash: digest(&[b"lalia/network/journal\0", &scope]),
            scope,
            controls: scope,
            skipped: false,
        }
    }

    fn head(self, alternate: bool) -> Vec<u8> {
        let mut raw = Vec::with_capacity(HEAD_SIZE);
        raw.extend(self.bytes.to_le_bytes());
        raw.extend(self.hash);
        raw.push(if alternate { b'B' } else { b'A' });
        raw.extend(self.proof(alternate));
        raw
    }

    fn legacy_checksum(self, alternate: bool) -> [u8; 32] {
        if alternate {
            digest(&[&self.hash, b"B"])
        } else {
            self.hash
        }
    }

    fn proof(self, alternate: bool) -> [u8; 32] {
        digest(&[
            b"lalia/network/head\0",
            &self.controls,
            &self.bytes.to_le_bytes(),
            &self.hash,
            &[u8::from(alternate)],
        ])
    }

    fn checksum(self, size: [u8; 4], data: &[u8]) -> [u8; 32] {
        digest(&[&self.scope, &self.bytes.to_le_bytes(), &size, data])
    }

    fn extend(&mut self, size: [u8; 4], data: &[u8], legacy: bool) -> io::Result<usize> {
        let overhead = if legacy { 4 } else { FRAME_OVERHEAD };
        let len = overhead + data.len();
        self.bytes = self
            .bytes
            .checked_add(u64::try_from(len).map_err(io::Error::other)?)
            .ok_or_else(|| io::Error::other("network journal too large"))?;
        self.hash = digest(&[&self.hash, &size, data]);
        if size == [0; 4] {
            self.controls = digest(&[&self.controls, data]);
        }
        Ok(len)
    }

    fn write(&mut self, file: &mut impl Write, size: u32, data: &[u8]) -> io::Result<()> {
        let size = size.to_le_bytes();
        file.write_all(MARKER)?;
        file.write_all(&size)?;
        file.write_all(data)?;
        file.write_all(&self.checksum(size, data))?;
        self.extend(size, data, false)?;
        Ok(())
    }

    fn write_packets(
        &mut self,
        file: &mut File,
        wires: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> io::Result<()> {
        for wire in wires {
            let wire = wire?;
            let wire = wire.as_ref();
            if !(1..=MAX_WIRE).contains(&wire.len()) {
                return Err(io::Error::other("invalid network packet length"));
            }
            let size = u32::try_from(wire.len()).map_err(io::Error::other)?;
            self.write(file, size, wire)?;
        }
        Ok(())
    }

    fn record(self, mut input: &[u8], legacy: bool) -> Option<([u8; 4], &[u8])> {
        if !legacy {
            input = input.strip_prefix(MARKER)?;
        }
        let (size, rest) = input.split_first_chunk::<4>()?;
        let len = match u32::from_le_bytes(*size) {
            0 => 32,
            n => usize::try_from(n).ok()?,
        };
        if len > MAX_WIRE {
            return None;
        }
        let (data, tail) = rest.split_at_checked(len)?;
        if !legacy && tail.first_chunk::<32>()? != &self.checksum(*size, data) {
            return None;
        }
        Some((*size, data))
    }

    // At an exact frame boundary, the verified directory supplies candidates
    // for a damaged control. A surviving ID or frame checksum suggests one;
    // only a complete match to the original head proof can confirm it.
    fn control_candidate(self, input: &[u8], ids: &BTreeSet<[u8; 32]>) -> Option<[u8; 32]> {
        let (id, rest) = input.get(8..)?.split_first_chunk::<32>()?;
        let checksum = rest.first_chunk::<32>()?;
        if ids.contains(id) {
            return Some(*id);
        }
        ids.iter()
            .find(|id| self.checksum([0; 4], &id[..]) == *checksum)
            .copied()
    }

    fn scan(
        mut self,
        path: &Path,
        bytes: u64,
        mode: ReadMode,
        mut pending: Option<&mut BTreeSet<[u8; 32]>>,
        mut accept: impl FnMut(Frame<'_>) -> io::Result<()>,
    ) -> io::Result<Self> {
        let legacy = mode == ReadMode::Legacy;
        if legacy {
            self.hash = self.scope;
        }
        let proven = |prefix: Self| {
            matches!(mode, ReadMode::Reconstruct { alternate, proof }
                if prefix.proof(alternate) == proof)
        };
        if bytes == 0 || proven(self) {
            return Ok(self);
        }
        let mut file = File::open(path)?;
        let end = file.metadata()?.len().min(bytes);
        // Keep one whole candidate in view even across read boundaries.
        // Even when resynchronizing, limit replay to the proven extent.
        let mut window = vec![0; 2 * MAX_FRAME];
        let (mut start, mut stop) = (0, 0);
        while self.bytes < end {
            let remaining = usize::try_from(end - self.bytes).unwrap_or(usize::MAX);
            if stop - start < remaining.min(MAX_FRAME) {
                window.copy_within(start..stop, 0);
                let buffered = stop - start;
                start = 0;
                stop = remaining.min(window.len());
                file.read_exact(&mut window[buffered..stop])?;
            }
            let input = &window[start..stop];
            let candidate;
            let (size, wire) = if let Some(record) = self.record(input, legacy) {
                record
            } else if matches!(mode, ReadMode::Reconstruct { .. }) {
                candidate = pending
                    .as_deref()
                    .and_then(|ids| self.control_candidate(input, ids))
                    .ok_or_else(|| io::Error::other("cannot reconstruct network control"))?;
                ([0; 4], &candidate[..])
            } else if mode == ReadMode::Salvage {
                // A corrupt length can span later records. Don't trust it.
                self.skipped = true;
                start += 1;
                self.bytes += 1;
                continue;
            } else {
                return Err(io::Error::other("damaged network record"));
            };
            start += self.extend(size, wire, legacy)?;
            if size == [0; 4] {
                let control = wire.try_into().map_err(io::Error::other)?;
                if let Some(ids) = &mut pending
                    && !ids.remove(control)
                {
                    return Err(io::Error::other("missing saved network control"));
                }
                accept(Frame::Control(control))?;
            } else {
                accept(Frame::Packet(wire))?;
            }
            if proven(self) {
                return Ok(self);
            }
        }
        if self.bytes != bytes {
            if mode != ReadMode::Salvage {
                return Err(io::Error::other("truncated network journal"));
            }
            self.skipped = true;
            self.bytes = bytes;
        }
        Ok(self)
    }
}

/// Take the journal lock before reading network.json. A settings or route
/// change can leave every control ID unchanged, so the journal's rollback
/// check alone cannot detect a stale read of the profile.
pub struct ProfileLock {
    dir: PathBuf,
    lock: File,
}

impl ProfileLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
        Self::take(path, false)
    }

    fn take(path: &Path, _salvage: bool) -> io::Result<Self> {
        let dir = std::path::absolute(path)?;
        #[cfg(unix)]
        let lock = File::open(&dir)?;
        #[cfg(not(unix))]
        let lock = {
            // An existing lock needs only read access, including when
            // inspecting a protected profile before falling back to salvage.
            let path = dir.join("network.lock");
            match File::open(&path) {
                Err(e) if !_salvage && e.kind() == io::ErrorKind::NotFound => File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)?,
                other => other?,
            }
        };
        lock.try_lock()?;
        Ok(Self { dir, lock })
    }

    pub fn open(self, local: [u8; 32], controls: &[[u8; 32]]) -> io::Result<Log> {
        Log::inspect(self, local, controls, false)
    }

    /// If inspection fails, attempt read-only salvage under the same lock.
    pub fn recover(self, local: [u8; 32], controls: &[[u8; 32]]) -> io::Result<Access> {
        let strict = Self {
            dir: self.dir.clone(),
            lock: self.lock.try_clone()?,
        };
        match strict.open(local, controls) {
            Ok(log) => Ok(Access::Live(log)),
            Err(original) => Log::inspect(self, local, controls, true)
                .map(|log| Access::ReadOnly(log.into_read_only()))
                .map_err(|_| original),
        }
    }
}

pub enum Access {
    Live(Log),
    ReadOnly(Salvage),
}

pub struct Log {
    dir: PathBuf,
    lock: File,
    genesis: [u8; 32],
    empty: Prefix,
    controls: BTreeSet<[u8; 32]>,
    pending: BTreeSet<[u8; 32]>,
    alternate: bool,
    mode: ReadMode,
    cleanup: bool,
    archive_expiry: Option<i64>,
    head: Option<Vec<u8>>,
    prefix: Prefix,
    uncertain: bool,
}

/// Exclusive inspection. Until [`Salvage::repair`] succeeds, keep this
/// handle alive and use recovered packets for local display only.
pub struct Salvage(Option<Log>);

impl Salvage {
    fn log(&mut self) -> io::Result<&mut Log> {
        self.0
            .as_mut()
            .ok_or_else(|| io::Error::other("network log already repaired"))
    }

    /// Stream intact records in journal order, skipping damaged packets.
    /// As with [`Log::replay`], verify signatures and permissions in the
    /// callback and discard the projection if replay fails.
    pub fn replay(&mut self, accept: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.log()?.replay(accept)
    }
}

impl Log {
    /// Keep the lock but relinquish write access, e.g. when the framing
    /// is intact but the application cannot interpret every record.
    pub fn into_read_only(self) -> Salvage {
        Salvage(Some(self))
    }

    fn journal(&self, alternate: bool) -> PathBuf {
        self.dir.join(if alternate { ALTERNATE } else { JOURNAL })
    }

    /// Exclusively inspect an existing directory. Supply genesis first, then
    /// all verified control IDs in any order. Open alone never adopts new IDs.
    pub fn open(path: &Path, local: [u8; 32], controls: &[[u8; 32]]) -> io::Result<Self> {
        ProfileLock::acquire(path)?.open(local, controls)
    }

    /// A published storage identity must already have its initial
    /// checkpoint. Losing both files cannot authorize a fresh history.
    pub fn open_existing(path: &Path, local: [u8; 32], controls: &[[u8; 32]]) -> io::Result<Self> {
        let log = Self::open(path, local, controls)?;
        if log.head.is_none() {
            return Err(io::Error::other("missing storage inventory"));
        }
        Ok(log)
    }

    /// Recover individually checksummed records without opening a writer.
    /// Requires an existing head, the same scope and every pinned control.
    /// A legacy journal lacking independent proofs must verify in full.
    pub fn salvage(path: &Path, local: [u8; 32], controls: &[[u8; 32]]) -> io::Result<Salvage> {
        Self::inspect(ProfileLock::take(path, true)?, local, controls, true)
            .map(Self::into_read_only)
    }

    fn inspect(
        profile: ProfileLock,
        local: [u8; 32],
        controls: &[[u8; 32]],
        salvage: bool,
    ) -> io::Result<Self> {
        let (genesis, pending) = control_set(controls)?;
        let ProfileLock { dir, lock } = profile;
        require_legacy(&dir)?;
        let empty = Prefix::empty(genesis, local);
        let mut log = Self {
            dir,
            lock,
            genesis,
            empty,
            controls: pending.clone(),
            pending,
            alternate: false,
            mode: if salvage {
                ReadMode::Salvage
            } else {
                ReadMode::Strict
            },
            cleanup: false,
            archive_expiry: None,
            head: None,
            prefix: empty,
            uncertain: false,
        };
        let raw = match log.read_head() {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if salvage || log.journal(false).try_exists()? || log.journal(true).try_exists()? {
                    return Err(io::Error::other("missing network head"));
                }
                return Ok(log);
            }
            Err(e) => return Err(e),
        };
        if let Err(error) = log.verify_head(&raw)
            && (!salvage || raw.len() != HEAD_SIZE || !log.reconstruct(&raw))
        {
            return Err(error);
        }
        log.head = Some(raw);
        if salvage {
            return Ok(log);
        }
        // Finish a prior rename before relying on it for acknowledgments.
        #[cfg(unix)]
        log.lock.sync_all()?;
        log.cleanup = log.journal(!log.alternate).try_exists()?;
        Ok(log)
    }

    fn verify_head(&mut self, mut head: &[u8]) -> io::Result<()> {
        let len = head.len();
        let mut bytes = [0; 8];
        let mut checksum = [0; 32];
        head.read_exact(&mut bytes)?;
        head.read_exact(&mut checksum)?;
        let bytes = u64::from_le_bytes(bytes);
        let mut tag = [0; 1];
        let mut proof = [0; 32];
        match len {
            40 => self.mode = ReadMode::Legacy,
            41 => {
                head.read_exact(&mut tag)?;
                if &tag != b"B" {
                    return Err(io::Error::other("unknown network journal"));
                }
                self.alternate = true;
                self.mode = ReadMode::Legacy;
            }
            HEAD_SIZE => {
                head.read_exact(&mut tag)?;
                self.alternate = match &tag {
                    b"A" => false,
                    b"B" => true,
                    _ => return Err(io::Error::other("unknown network journal")),
                };
                head.read_exact(&mut proof)?;
            }
            _ => return Err(io::Error::other("invalid network head")),
        }
        self.prefix = self.empty.scan(
            &self.journal(self.alternate),
            bytes,
            self.mode,
            Some(&mut self.pending),
            |_| Ok(()),
        )?;
        let valid = if self.mode == ReadMode::Legacy {
            self.prefix.legacy_checksum(self.alternate) == checksum
        } else {
            let committed = Prefix {
                bytes,
                hash: checksum,
                ..self.prefix
            };
            // If every frame is intact, a different rolling hash means a
            // different history, not a missing packet we can skip.
            (self.prefix.skipped || self.prefix == committed)
                && committed.proof(self.alternate) == proof
        };
        if !valid {
            return Err(io::Error::other("damaged network log or wrong scope"));
        }
        Ok(())
    }

    // The proof commits the selector and exact end, even if their copies in
    // the head are unreadable. Never expose candidates while searching, skip
    // a frame, or substitute a merely well-formed journal for that proof.
    fn reconstruct(&mut self, raw: &[u8]) -> bool {
        let proof = *raw.last_chunk::<32>().expect("full head");
        for alternate in [false, true] {
            let mode = ReadMode::Reconstruct { alternate, proof };
            let mut pending = self.controls.clone();
            if let Ok(prefix) = self.empty.scan(
                &self.journal(alternate),
                u64::MAX,
                mode,
                Some(&mut pending),
                |_| Ok(()),
            ) && prefix.proof(alternate) == proof
            {
                self.alternate = alternate;
                self.mode = mode;
                self.pending = pending;
                self.prefix = prefix;
                return true;
            }
        }
        false
    }

    fn read_head(&self) -> io::Result<Vec<u8>> {
        let mut raw = Vec::with_capacity(HEAD_SIZE + 1);
        File::open(self.dir.join(HEAD))?
            .take(u64::try_from(HEAD_SIZE + 1).map_err(io::Error::other)?)
            .read_to_end(&mut raw)?;
        Ok(raw)
    }

    fn ready(&self) -> io::Result<()> {
        if self.uncertain {
            return Err(io::Error::other("reopen network log before acknowledging"));
        }
        Ok(())
    }

    /// Stream the committed packets in order. Discard the projection on error.
    pub fn replay(&mut self, accept: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.replay_inner(accept)
    }

    fn replay_inner(&self, mut accept: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.ready()?;
        self.replay_from(&self.journal(self.alternate), |frame| match frame {
            Frame::Control(_) => Ok(()),
            Frame::Packet(wire) => accept(wire),
        })
    }

    /// Stage a checkpoint import under the profile lock. Return the next
    /// ordinal only after verifying the entire selected prefix and head.
    /// The reducer's endpoint and verified roster must match this exact
    /// selection. Genesis is scope, not a record. Verify packets separately
    /// and discard all staged results if this walk fails.
    pub fn import_prefix(
        &self,
        local: [u8; 32],
        controls: &[[u8; 32]],
        mut stage: impl FnMut(u64, Frame<'_>) -> io::Result<()>,
    ) -> io::Result<u64> {
        self.ready()?;
        let (genesis, ids) = control_set(controls)?;
        if digest(&[&genesis, &local]) != self.empty.scope || ids != self.controls {
            return Err(io::Error::other("network import scope changed"));
        }
        drop(ids);
        if !matches!(self.mode, ReadMode::Strict | ReadMode::Legacy)
            || !self.pending.is_empty()
            || self.head.is_none()
        {
            return Err(io::Error::other(
                "network prefix is not committed for import",
            ));
        }
        let check = || {
            if self.head.as_ref() != Some(&self.read_head()?) {
                return Err(io::Error::other("network head changed during import"));
            }
            Ok(())
        };
        check()?;
        let mut next = 0;
        self.replay_from(&self.journal(self.alternate), |frame| {
            stage(next, frame)?;
            // Even the smallest record costs several bytes of a u64 prefix.
            next += 1;
            Ok(())
        })?;
        check()?;
        Ok(next)
    }

    fn replay_from(
        &self,
        path: &Path,
        accept: impl FnMut(Frame<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut pending =
            matches!(self.mode, ReadMode::Reconstruct { .. }).then(|| self.controls.clone());
        let replay =
            self.empty
                .scan(path, self.prefix.bytes, self.mode, pending.as_mut(), accept)?;
        if replay != self.prefix {
            return Err(io::Error::other("network journal changed"));
        }
        Ok(())
    }

    /// Bind the scope and persist all new controls even without traffic.
    pub fn checkpoint(&mut self) -> io::Result<()> {
        self.append_batch::<&[u8]>(&[])
    }

    /// Under the installer's lock, publish both initial heads through
    /// its reserved staging name. Never use this on an active journal.
    pub fn pin_initial(&mut self) -> io::Result<()> {
        if !self.initial_checkpoint()? {
            self.append_strict::<&[u8]>(&[], stage_initial)?;
        }
        Ok(())
    }

    /// Check an isolated fresh writer before resuming its very first
    /// checkpoint. Accept only the exact control-only journal or a prefix
    /// of that write behind the empty head. Never truncate an unrelated
    /// tail or treat a later packet checkpoint as a fresh installation.
    /// True means the full checkpoint is already durable.
    pub fn initial_checkpoint(&self) -> io::Result<bool> {
        self.ready()?;
        let changed = || io::Error::other("unexpected initial writer state");
        if self.alternate || self.cleanup || !matches!(self.mode, ReadMode::Strict) {
            return Err(changed());
        }
        let mut file = match File::open(self.journal(false)) {
            Ok(file) if self.head.is_some() => file,
            Ok(_) => return Err(changed()),
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.prefix == self.empty => {
                return Ok(self.head.is_some() && self.controls.is_empty());
            }
            Err(e) => return Err(e),
        };
        let mut prefix = self.empty;
        let mut frame = Vec::with_capacity(FRAME_OVERHEAD + 32);
        let mut read = [0; FRAME_OVERHEAD + 32];
        let mut remaining = usize::try_from(file.metadata()?.len()).map_err(|_| changed())?;
        for id in &self.controls {
            frame.clear();
            prefix.write(&mut frame, 0, id)?;
            let n = remaining.min(frame.len());
            file.read_exact(&mut read[..n])?;
            if read[..n] != frame[..n] {
                return Err(changed());
            }
            if n < frame.len() {
                return if self.prefix == self.empty {
                    Ok(false)
                } else {
                    Err(changed())
                };
            }
            remaining -= n;
        }
        if remaining != 0 || (self.prefix != self.empty && self.prefix != prefix) {
            return Err(changed());
        }
        Ok(self.prefix == prefix)
    }

    /// The caller has durably published the verified union of control
    /// records. Pin its IDs before using any resulting authority. Do not
    /// release the profile lock between a directory update and this write.
    pub fn adopt(&mut self, controls: &[[u8; 32]]) -> io::Result<()> {
        self.ready()?;
        let (genesis, next) = control_set(controls)?;
        if genesis != self.genesis || !self.controls.is_subset(&next) {
            return Err(io::Error::other("network control rollback"));
        }
        self.pending.extend(next.difference(&self.controls));
        self.controls = next;
        self.checkpoint()
    }

    fn publish(&mut self, prefix: Prefix, alternate: bool, staging: StageHead) -> io::Result<()> {
        let raw = prefix.head(alternate);
        let path = self.dir.join(HEAD);
        let head = staging(&path, &raw)?;
        self.uncertain = true;
        head.persist(path)?;
        #[cfg(unix)]
        self.lock.sync_all()?;
        self.prefix = prefix;
        self.mode = ReadMode::Strict;
        self.alternate = alternate;
        self.head = Some(raw);
        self.uncertain = false;
        Ok(())
    }

    /// Acknowledge a new packet only after success. For duplicates, check
    /// `checkpoint` before acknowledging even if no new write is needed.
    pub fn append(&mut self, wire: &[u8]) -> io::Result<()> {
        self.append_batch(&[wire])
    }

    /// Atomically replace the packet history with the caller's retained,
    /// verified wires in replay order. Preserve every membership control,
    /// including newly supplied IDs, even when no packets remain.
    pub fn replace(&mut self, wires: impl IntoIterator<Item = impl AsRef<[u8]>>) -> io::Result<()> {
        self.replace_checked(wires.into_iter().map(Ok))
    }

    /// Encode one packet at a time. A failed conversion cannot commit a
    /// truncated replacement or require keeping a second copy in memory.
    pub fn replace_checked(
        &mut self,
        wires: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> io::Result<()> {
        self.rewrite(|_, prefix, file| prefix.write_packets(file, wires))
    }

    fn write_controls(&self, file: &mut File) -> io::Result<Prefix> {
        let mut prefix = self.empty;
        for id in &self.controls {
            prefix.write(file, 0, id)?;
        }
        Ok(prefix)
    }

    fn rewrite(
        &mut self,
        write: impl FnOnce(&Self, &mut Prefix, &mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        self.ready()?;
        if self.head.is_none() {
            self.publish(self.empty, false, stage)?;
        }
        self.clean()?;
        let alternate = !self.alternate;
        let path = self.journal(alternate);
        let mut file = File::create_new(path)?;
        self.cleanup = true;
        let mut prefix = self.write_controls(&mut file)?;
        write(self, &mut prefix, &mut file)?;
        file.sync_all()?;
        self.finish_rewrite(prefix)
    }

    fn finish_rewrite(&mut self, prefix: Prefix) -> io::Result<()> {
        #[cfg(unix)]
        self.lock.sync_all()?;
        self.publish(prefix, !self.alternate, stage)?;
        self.pending.clear();
        self.clean()
    }

    fn clean(&mut self) -> io::Result<()> {
        if self.cleanup {
            self.uncertain = true;
            match fs::remove_file(self.journal(!self.alternate)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
            #[cfg(unix)]
            self.lock.sync_all()?;
            self.cleanup = false;
            self.uncertain = false;
        }
        Ok(())
    }

    /// Publish all verified archive records with a single durable head.
    /// A restart sees the old history or the entire batch, never a prefix.
    pub fn append_batch<W: AsRef<[u8]>>(&mut self, wires: &[W]) -> io::Result<()> {
        self.ready()?;
        if wires
            .iter()
            .any(|wire| !(1..=MAX_WIRE).contains(&wire.as_ref().len()))
        {
            return Err(io::Error::other("invalid network packet length"));
        }
        if self.mode == ReadMode::Legacy {
            return self.rewrite(|log, prefix, file| {
                log.replay_inner(|data| {
                    let size = u32::try_from(data.len()).map_err(io::Error::other)?;
                    prefix.write(file, size, data)
                })?;
                prefix.write_packets(file, wires.iter().map(Ok))
            });
        }
        self.append_strict(wires, stage)
    }

    fn append_strict<W: AsRef<[u8]>>(&mut self, wires: &[W], staging: StageHead) -> io::Result<()> {
        // Publish an empty head first: a journal without a head is always
        // damage, even if we crashed during the very first append.
        if self.head.is_none() {
            self.publish(self.empty, false, staging)?;
        }
        self.clean()?;
        if wires.is_empty() && self.pending.is_empty() {
            return Ok(());
        }
        let mut options = File::options();
        options.append(true).create(self.prefix.bytes == 0);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(self.journal(self.alternate))?;
        let len = file.metadata()?.len();
        if len < self.prefix.bytes {
            return Err(io::Error::other("truncated network journal"));
        }
        if len > self.prefix.bytes {
            file.set_len(self.prefix.bytes)?;
        }
        let mut prefix = self.prefix;
        for id in &self.pending {
            prefix.write(&mut file, 0, id)?;
        }
        prefix.write_packets(&mut file, wires.iter().map(Ok))?;
        file.sync_all()?;
        #[cfg(unix)]
        if self.prefix.bytes == 0 {
            self.lock.sync_all()?;
        }
        self.publish(prefix, self.alternate, staging)?;
        self.pending.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    mod crash;
    mod repair;
    mod salvage;

    const LOCAL: [u8; 32] = [1; 32];
    const IDS: [[u8; 32]; 3] = [[2; 32], [3; 32], [4; 32]];

    fn packets(log: &mut Log) -> io::Result<Vec<Vec<u8>>> {
        let mut packets = Vec::new();
        log.replay(|wire| {
            packets.push(wire.to_vec());
            Ok(())
        })?;
        Ok(packets)
    }

    #[test]
    fn both_initial_heads_reserve_the_installers_staging_file() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let head = dir.path().join(HEAD);
        for empty in [true, false] {
            if !empty {
                Log::open(dir.path(), LOCAL, &IDS[..1])?.pin_initial()?;
            }
            let previous = fs::read(&head).ok();
            let partial = stage_initial(&head, b"interrupted")?;
            assert_eq!(
                open()?.pin_initial().unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(&head).ok(), previous);
            assert_eq!(fs::read(partial.path())?, b"interrupted");
            assert!(!open()?.initial_checkpoint()?);
        }
        open()?.pin_initial()?;
        assert!(open()?.initial_checkpoint()?);
        Ok(())
    }

    #[test]
    fn initial_checkpoint_accepts_only_the_first_control_write() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let head = dir.path().join(HEAD);
        let journal = dir.path().join(JOURNAL);
        assert!(!open()?.initial_checkpoint()?);
        Log::open(dir.path(), LOCAL, &IDS[..1])?.checkpoint()?;
        let empty = fs::read(&head)?;
        open()?.checkpoint()?;
        let controls = fs::read(&journal)?;
        assert!(open()?.initial_checkpoint()?);
        open()?.append(b"already used")?;
        assert!(open()?.initial_checkpoint().is_err());
        assert!(open()?.pin_initial().is_err());
        let used = fs::read(&journal)?;
        fs::write(&head, empty)?;
        assert!(open()?.initial_checkpoint().is_err());
        assert_eq!(fs::read(&journal)?, used);
        for n in 0..=controls.len() {
            fs::write(&journal, &controls[..n])?;
            assert!(!open()?.initial_checkpoint()?);
            if n > 0 {
                let mut damaged = controls[..n].to_vec();
                damaged[n - 1] ^= 1;
                fs::write(&journal, &damaged)?;
                assert!(open()?.initial_checkpoint().is_err());
                assert_eq!(fs::read(&journal)?, damaged);
            }
        }
        fs::write(&journal, &controls[..controls.len() - 1])?;
        open()?.pin_initial()?;
        assert!(open()?.initial_checkpoint()?);
        assert_eq!(fs::read(journal)?, controls);
        Ok(())
    }

    #[test]
    fn live_controls_survive_compaction_without_reopening_the_profile() -> io::Result<()> {
        let dir = tempdir()?;
        let mut log = Log::open(dir.path(), LOCAL, &IDS[..2])?;
        log.append(b"one")?;
        assert!(log.adopt(&[IDS[1], IDS[0]]).is_err());
        log.adopt(&IDS)?;
        assert!(log.adopt(&IDS[..2]).is_err());
        log.replace([b"two".to_vec()])?;
        drop(log);
        assert!(Log::open(dir.path(), LOCAL, &IDS[..2]).is_err());
        assert_eq!(packets(&mut Log::open(dir.path(), LOCAL, &IDS)?)?, [b"two"]);
        Ok(())
    }

    #[test]
    fn inspection_is_exclusive_but_does_not_adopt_a_scope_or_controls() -> io::Result<()> {
        let dir = tempdir()?;
        let path = dir.path();
        assert!(Log::open(path, LOCAL, &[]).is_err());
        let lock = ProfileLock::acquire(path)?;
        assert!(Log::open(path, LOCAL, &IDS).is_err());
        let Access::Live(mut inspection) = lock.recover([9; 32], &[[8; 32]])? else {
            panic!("an empty journal must be writable");
        };
        assert!(Log::open(path, LOCAL, &IDS).is_err());
        assert!(inspection.append(&[]).is_err());
        assert!(inspection.append(&vec![0; MAX_WIRE + 1]).is_err());
        assert!(packets(&mut inspection)?.is_empty());
        drop(inspection);
        assert!(!path.join(HEAD).exists());
        assert!(!path.join(JOURNAL).exists());

        Log::open(path, LOCAL, &IDS[..1])?.checkpoint()?;
        assert!(Log::open(path, [9; 32], &IDS).is_err());
        assert!(Log::open(path, LOCAL, &[[8; 32], IDS[0]]).is_err());
        drop(Log::open(path, LOCAL, &IDS)?);
        drop(Log::open(path, LOCAL, &IDS[..1])?);
        Ok(())
    }

    #[test]
    fn concurrent_invites_can_reorder_but_neither_can_disappear() -> io::Result<()> {
        let dir = tempdir()?;
        let open = |ids: &[[u8; 32]]| Log::open(dir.path(), LOCAL, ids);
        let [genesis, a, b] = IDS;
        open(&IDS)?.checkpoint()?;
        assert!(open(&[genesis, a]).is_err());
        assert!(open(&[genesis, b]).is_err());
        assert!(open(&[genesis, [7; 32], b]).is_err());
        let path = dir.path().join(JOURNAL);
        let saved = fs::read(&path)?;
        open(&[genesis, b, a, a])?.checkpoint()?;
        assert_eq!(fs::read(&path)?, saved);
        let c = [5; 32];
        open(&[genesis, c, b, a])?.append(b"x")?;
        assert!(open(&IDS).is_err());
        assert!(open(&[genesis, c, a]).is_err());
        assert_eq!(packets(&mut open(&[genesis, b, c, a])?)?, [b"x"]);
        Ok(())
    }

    #[test]
    fn replacement_preserves_controls_and_removes_expired_packets() -> io::Result<()> {
        let dir = tempdir()?;
        let open = |ids: &[[u8; 32]]| Log::open(dir.path(), LOCAL, ids);
        let [genesis, a, b] = IDS;
        let mut log = open(&[genesis, b])?;
        log.append(b"expired")?;
        log.append(b"keep")?;
        drop(log);
        let mut log = open(&IDS)?;
        log.replace([b"keep".as_slice(), b"\0\xff"])?;
        assert_eq!(packets(&mut log)?, [b"keep".as_slice(), b"\0\xff"]);
        assert!(!dir.path().join(JOURNAL).exists());
        drop(log);
        assert!(open(&[genesis, a]).is_err());
        assert!(open(&[genesis, b]).is_err());
        assert!(Log::open(dir.path(), [7; 32], &IDS).is_err());
        open(&[genesis, b, a])?.append(b"new")?;
        assert_eq!(
            packets(&mut open(&IDS)?)?,
            [b"keep".as_slice(), b"\0\xff", b"new"]
        );
        open(&IDS)?.replace(std::iter::empty::<&[u8]>())?;
        assert!(!dir.path().join(ALTERNATE).exists());
        assert!(open(&[genesis, b]).is_err());
        assert!(open(&[genesis, a]).is_err());
        assert!(packets(&mut open(&IDS)?)?.is_empty());
        Ok(())
    }

    #[test]
    fn restart_on_either_side_of_compaction_uses_only_the_published_prefix() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let old = dir.path().join(JOURNAL);
        let next = dir.path().join(ALTERNATE);
        let mut log = open()?;
        log.append(b"old")?;
        let original = fs::read(&old)?;
        assert!(log.replace([b"new".as_slice(), b""]).is_err());
        assert_eq!(packets(&mut log)?, [b"old"]);
        drop(log);
        assert_eq!(packets(&mut open()?)?, [b"old"]);
        open()?.replace([b"new".as_slice()])?;
        // Simulate a crash after publishing the new head but before unlink.
        fs::write(&old, original)?;
        let mut log = open()?;
        assert_eq!(packets(&mut log)?, [b"new"]);
        assert!(old.exists());
        log.checkpoint()?;
        assert!(!old.exists());
        drop(log);
        fs::write(&next, b"torn")?;
        assert!(open().is_err());
        Ok(())
    }

    #[test]
    fn exact_replay_including_duplicates_and_both_size_limits() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let wires = [vec![0xff], vec![0; MAX_WIRE], vec![0xff], b"\n\0 ".to_vec()];
        let mut log = open()?;
        for wire in &wires {
            log.append(wire)?;
        }
        drop(log);
        let mut log = open()?;
        assert!(
            log.replay(|_| Err(io::Error::other("bad signature")))
                .is_err()
        );
        assert_eq!(packets(&mut log)?, wires);
        Ok(())
    }

    #[test]
    fn archive_append_is_all_or_nothing_across_restarts() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        open()?.append(b"old")?;
        let head = fs::read(dir.path().join(HEAD))?;
        assert!(open()?.append_batch(&[b"first".as_slice(), b""]).is_err());
        assert_eq!(packets(&mut open()?)?, [b"old"]);
        let batch = [b"one", b"two", b"end"];
        open()?.append_batch(&batch)?;
        assert_eq!(packets(&mut open()?)?, [b"old", b"one", b"two", b"end"]);
        // Simulate loss of the new head after flushing the complete tail.
        fs::write(dir.path().join(HEAD), head)?;
        assert_eq!(packets(&mut open()?)?, [b"old"]);
        open()?.append_batch(&batch)?;
        assert_eq!(packets(&mut open()?)?, [b"old", b"one", b"two", b"end"]);
        Ok(())
    }

    #[test]
    fn uncommitted_tail_is_ignored_until_next_append() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS[..1]);
        let path = dir.path().join(JOURNAL);
        open()?.checkpoint()?;
        fs::write(&path, b"\x03\0\0")?;
        assert!(packets(&mut open()?)?.is_empty());
        open()?.append(b"one")?;
        let committed = fs::read(&path)?;
        for tail in [b"\x03".as_slice(), b"\x03\0\0\0tw", b"\x03\0\0\0two"] {
            let torn = [committed.as_slice(), tail].concat();
            fs::write(&path, &torn)?;
            assert_eq!(packets(&mut open()?)?, [b"one"]);
            assert_eq!(fs::read(&path)?, torn);
        }
        open()?.append(b"new")?;
        assert_eq!(packets(&mut open()?)?, [b"one", b"new"]);
        Ok(())
    }

    #[test]
    fn refuse_damaged_prefix_missing_head_and_unknown_data() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let head = dir.path().join(HEAD);
        let journal = dir.path().join(JOURNAL);
        open()?.append(b"one")?;
        let first = fs::read(&journal)?;
        open()?.append(b"two")?;
        let valid = fs::read(&journal)?;
        fs::write(&journal, first)?;
        assert!(open().is_err());
        let mut changed = valid.clone();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&journal, changed)?;
        assert!(open().is_err());
        fs::write(&journal, &valid)?;
        File::options()
            .append(true)
            .open(&head)?
            .write_all(b"unknown")?;
        assert!(open().is_err());
        fs::remove_file(head)?;
        assert!(open().is_err());
        assert_eq!(fs::read(journal)?, valid);
        Ok(())
    }

    #[test]
    fn import_requires_one_committed_selection_through_the_last_record() -> io::Result<()> {
        let dir = tempdir()?;
        let path = dir.path();
        let head = path.join(HEAD);
        let mut log = Log::open(path, LOCAL, &IDS[..1])?;
        assert!(
            log.import_prefix(LOCAL, &IDS[..1], |_, _| unreachable!())
                .is_err()
        );
        log.append(&IDS[1])?;
        let old = fs::read(&head)?;
        log.adopt(&IDS[..2])?;
        log.append_batch(&[b"\x09receipt".as_slice(), b"\x0cprivate", b"\xffunknown"])?;
        let current = fs::read(&head)?;
        let expected = [
            Frame::Packet(&IDS[1]),
            Frame::Control(&IDS[1]),
            Frame::Packet(b"\x09receipt"),
            Frame::Packet(b"\x0cprivate"),
            Frame::Packet(b"\xffunknown"),
        ];
        let ids = &IDS[..2];
        for (local, controls) in [
            ([9; 32], ids),
            (LOCAL, &IDS[..1]),
            (LOCAL, &IDS[..]),
            (LOCAL, &[IDS[0], IDS[2]]),
            (LOCAL, &[IDS[2], IDS[1]]),
        ] {
            assert!(
                log.import_prefix(local, controls, |_, _| unreachable!())
                    .is_err()
            );
        }
        let failed = log.import_prefix(LOCAL, ids, |n, frame| {
            assert_eq!(frame, expected[n as usize]);
            if n == 4 {
                fs::write(&head, &old)?;
            }
            Ok(())
        });
        assert!(failed.is_err());
        assert!(
            log.import_prefix(LOCAL, ids, |_, _| unreachable!())
                .is_err()
        );
        fs::write(&head, current)?;
        let error = log.import_prefix(LOCAL, ids, |_, _| Err(io::ErrorKind::StorageFull.into()));
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(log.import_prefix(LOCAL, ids, |_, _| Ok(()))?, 5);

        // All individual frame checksums can pass for a different prefix.
        let other = tempdir()?;
        let mut replacement = Log::open(other.path(), LOCAL, &IDS[..1])?;
        replacement.append(&IDS[2])?;
        replacement.adopt(&IDS[..2])?;
        replacement.append_batch(&[b"\x09receipt".as_slice(), b"\x0cprivate", b"\xffunknown"])?;
        fs::copy(other.path().join(JOURNAL), path.join(JOURNAL))?;
        assert!(log.import_prefix(LOCAL, ids, |_, _| Ok(())).is_err());
        Ok(())
    }

    #[test]
    fn failed_publication_blocks_acknowledgments_until_reopen() -> io::Result<()> {
        let dir = tempdir()?;
        let open = || Log::open(dir.path(), LOCAL, &IDS);
        let mut log = open()?;
        log.append(b"old")?;
        let head = dir.path().join(HEAD);
        let old = fs::read(&head)?;
        fs::remove_file(&head)?;
        fs::create_dir(&head)?;
        assert!(log.append(b"new").is_err());
        fs::remove_dir(&head)?;
        fs::write(&head, old)?;
        assert!(log.checkpoint().is_err());
        assert!(log.append(b"again").is_err());
        assert!(packets(&mut log).is_err());
        assert!(
            log.import_prefix(LOCAL, &IDS, |_, _| unreachable!())
                .is_err()
        );
        drop(log);
        assert_eq!(packets(&mut open()?)?, [b"old"]);
        Ok(())
    }
}
