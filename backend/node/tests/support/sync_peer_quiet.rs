//! One change on one device while every Link is up and idle. Nothing else
//! can start a session then, so a lost trigger keeps the devices apart.
//! Damage needs a closed file: its device reconnects before the change,
//! and only reads the bad bytes after all sessions have finished.
use super::*;
use features::faulty::{Fault, Kind as Rule};
use lalia_core::sync::Leave;
use lalia_core::{REBUILD_BACKOFF_INITIAL_MS, REBUILD_CHUNK_SIZE, StoreFault};
use lalia_node::LinkClock;
use lalia_node::WindowReadError;
use lalia_node::sync::Class;
use lalia_proto::chat::ChatPayload;
use lalia_proto::sync::pair::Demand;
use lalia_proto::trust::{DOMAIN_LEFT, Left};
use lalia_test_fixtures::SyncPart;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Entry,
    Wrap,
    Attestation,
    Body,
    /// The places of entries by one device, with their comparison keys left.
    Sequence,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Change {
    Damage(usize, Room, Part, usize),
    // The devices of a returned writer's peers finish their inclusion jobs
    // late: only the drawn one, or the returned writer itself.
    Inclusion(usize, Room, usize),
    /// What one window shows of a post goes bad, not its signed entry. So
    /// many times the disk also fails when a person looks.
    Shown(usize, Room, usize, usize),
    /// The rules of one device panic on what another one writes.
    Faulty(usize, Room, Fault, usize),
    /// Another Lalia has changed how it saves what this chat shows. Then
    /// somebody sets the clock by so much while the chat waits for a try.
    Outdated(usize, Room, i64),
    Leave(usize),
}

pub(super) const CLOCK_SET: [&str; 2] = [
    "the clock was set back while a chat waited",
    "the clock was set forward while a chat waited",
];

pub(super) const FOUND_BY_WALK: &str = "a walk found a damaged record";
pub(super) const FOUND_AFTER_STOP: &str = "a stop came between the walk and the look";

pub(super) const OWNED: [[&str; 5]; 3] = [
    ["N", "quiet", "entries", "sequence", "one"],
    ["N", "quiet", "entries", "sequence", "several"],
    ["N", "quiet", "entries", "record", "one"],
];

#[derive(Default)]
pub(super) struct Ledger {
    // Withdrawn inclusions leave a gap in the local sequence.
    pub holes: BTreeMap<(u8, Room), usize>,
    pub missing: Option<(u8, Room, EntryHash)>,
    // Wraps with bad bytes that nobody has read yet still cover.
    pub unread: BTreeSet<(u8, Room, EntryHash)>,
    /// A device that cannot sign lost every wrap of these keys. It still
    /// gives away what they open.
    pub unsigned: BTreeSet<(Room, Key)>,
}

pub(super) fn draw(peers: usize, tc: &hegel::TestCase) -> Vec<Change> {
    let coin = || usize::from(tc.draw(gs::booleans()));
    let any = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let mut changes = Vec::new();
    for _ in 0..=coin() {
        let i = any(peers);
        changes.push(match tc.draw(gs::integers::<u8>().max_value(7)) {
            0 => Change::Damage(i, SHARED[any(4)], Part::Entry, any(1000)),
            1 => Change::Damage(i, SHARED[any(4)], Part::Wrap, any(1000)),
            2 => Change::Damage(i, PRIVATE[coin()], Part::Attestation, any(1000)),
            3 => Change::Damage(i, PRIVATE[coin()], Part::Body, 0),
            4 => Change::Damage(i, CHANNELS[coin()], Part::Sequence, any(1000)),
            5 => Change::Shown(i, SHARED[any(4)], any(1000), any(4)),
            6 => {
                let room = [Personal, SHARED[any(4)]][coin()];
                const HOUR: i64 = 3_600_000;
                Change::Outdated(i, room, [60_000, HOUR, 24 * HOUR, 365 * 24 * HOUR][any(4)])
            }
            _ => Change::Inclusion(1 + any(peers - 1), CHANNELS[coin()], i),
        });
    }
    // Each kind of fault in turn, so that a few histories have them all.
    let kinds = [Rule::Post, Rule::Counter, Rule::Label, Rule::Silence];
    let kind = kinds[any(kinds.len())];
    // A setting that a rule could read before cannot stop being read.
    let fault = Fault {
        kind,
        reading: coin() == 1 && kind != Rule::Silence,
    };
    let room = SHARED[any(4)];
    // Only the device between two others passes on what it cannot show.
    let i = if coin() == 1 { 0 } else { any(peers) };
    changes.push(Change::Faulty(i, room, fault, any(1000)));
    // Leaving is final, and the chat then differs between the devices.
    if tc.draw(gs::integers::<u8>().max_value(2)) == 2 {
        changes.push(Change::Leave(any(peers)));
    }
    changes
}

pub(super) async fn run(
    h: &mut History,
    changes: &[Change],
    first: usize,
    t: &mut Trace,
    totals: &mut Seen,
) {
    for (index, &change) in changes.iter().enumerate() {
        let (Change::Damage(i, ..)
        | Change::Inclusion(i, ..)
        | Change::Shown(i, ..)
        | Change::Faulty(i, ..)
        | Change::Outdated(i, ..)
        | Change::Leave(i)) = change;
        first::step("quiet", index, Some(i), format_args!("{change:?}"));
        eprintln!("peer-quiet {change:?}");
        h.heal().await;
        if matches!(change, Change::Damage(..)) {
            h.next_fault();
        }
        match change {
            Change::Damage(i, r, part, pick) => {
                let done = if part == Part::Sequence {
                    let lost = h.lose_sequence(i, r, pick, t, totals).await;
                    lost.then_some(false)
                } else {
                    h.damage(i, r, part, pick, t, totals).await
                };
                let Some(decodes) = done else {
                    continue;
                };
                if decodes && matches!(part, Part::Wrap | Part::Attestation) {
                    totals.count("quiet damage of a control record that still decodes");
                }
                totals.count(format!("quiet damage {part:?}"));
                if part != Part::Sequence {
                    h.count_bridge(i, bridge::DAMAGED, totals);
                }
            }
            Change::Inclusion(i, r, late) => {
                h.late_inclusion(i, r, late, first, t, totals).await;
                totals.count("quiet inclusions");
            }
            Change::Shown(i, r, pick, fails) => {
                let Some(edited) = h.lose_shown(i, r, pick, fails, t).await else {
                    continue;
                };
                totals.count(["quiet shown", "quiet shown, edited"][usize::from(edited)]);
                totals.count("quiet damaged on screen");
            }
            Change::Faulty(i, r, fault, pick) => {
                h.faulty(i, r, fault, pick, t, totals).await;
            }
            Change::Outdated(i, r, by) => {
                if !h.outdate(i, r, t).await {
                    continue;
                }
                h.set_clock_in_wait(i, r, by, totals).await;
                h.connect().await;
                totals.many("quiet outdated", usize::from(r == Personal));
                totals.count("quiet stalled");
            }
            Change::Leave(i) => {
                h.leave(i).await;
                totals.count("quiet leaves");
            }
        }
        h.rest().await;
    }
}

const CELLS: [&str; 8] = [
    "refused",
    "failed",
    "read up to it",
    "passed on",
    "still failed",
    "ended",
    "read again",
    "repaired",
];

/// Can the owner read past what the rules cannot take? A mark names a writer
/// and a count, and only posts have one.
fn marks(fault: &Fault) -> bool {
    fault.kind == Rule::Post
}

/// A record that still decodes, so that only its id shows the damage.
fn other_signature(raw: &[u8]) -> Vec<u8> {
    let signature = SignedEnvelope::from_bytes(raw).unwrap().signature;
    let at = raw.windows(64).position(|w| w == &signature[..]).unwrap();
    let mut bytes = raw.to_vec();
    bytes[at] ^= 1;
    assert!(SignedEnvelope::from_bytes(&bytes).is_ok());
    bytes
}

fn faulty(fault: Fault, cell: &str) -> String {
    let place = if fault.reading { "read" } else { "fold" };
    format!("faulty {:?} {place}: {cell}", fault.kind)
}

/// All that each fault can do.
pub(super) fn faulty_cells() -> impl Iterator<Item = String> {
    let kinds = [Rule::Post, Rule::Counter, Rule::Label, Rule::Silence];
    let faults = kinds
        .into_iter()
        .flat_map(|kind| [false, true].map(|reading| Fault { kind, reading }));
    let faults = faults.filter(|f| !(f.reading && f.kind == Rule::Silence));
    let cells = faults.flat_map(|fault| CELLS.map(|cell| (fault, cell)));
    let cells = cells.filter(|(f, cell)| *cell != "read up to it" || marks(f));
    // The device between the two others does not hold their settings.
    let cells = cells.filter(|(f, cell)| !(f.kind == Rule::Silence && *cell == "passed on"));
    let cells = cells.filter(|(f, cell)| *cell != if f.ends() { "still failed" } else { "ended" });
    cells.map(|(fault, cell)| faulty(fault, cell))
}

/// What a device writes in the quiet part.
enum Late<'a> {
    Any,
    This(EventId, &'a features::Fact<features::Payload>),
    Page(usize),
}

impl History {
    pub(super) async fn rest(&mut self) {
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        self.settle_edges(&leaves, &[]).await;
        for p in &self.peers {
            p.node.barrier().await.unwrap();
        }
        self.check(true);
    }

    // With a chunk of one, a rebuild folds each item entry by entry.
    async fn switch(&mut self, i: usize, fault: Option<Fault>, chunk: usize, t: &mut Trace) {
        let core = self.features.switch(&self.peers[i], fault, chunk);
        self.peers[i].fault = fault;
        self.disconnect(t).await;
        self.restart_as(i, core, t).await;
        self.connect().await;
        self.rest().await;
    }

    /// A new key of a private chat passes by every device that waits for a
    /// click here: it was never confirmed, or it was removed since then.
    pub(super) async fn confirm_all(&mut self, j: usize, r: Room) {
        for d in self.peers.iter().map(|p| p.seed).collect::<Vec<_>>() {
            let p = &self.peers[j];
            if !r.a().is_channel_id() && d != p.seed && p.model.reads(r, d) {
                // The roster approves a device through another one, but no
                // longer if either of them was removed once.
                let removed = [d, p.seed].map(|d| p.model.spent.contains(&d));
                let clicked = p.model.clicks.contains(&(r, d));
                let result = self.confirm(j, r, d).await;
                eprintln!(
                    "peer-again {j} {r:?} {d} removed={removed:?} clicked={clicked} {result:?}"
                );
                if result == Confirmation::Saved {
                    assert!(!clicked && removed.contains(&true));
                }
            }
        }
    }

    /// The only way to write in the quiet part. Nobody clicks after it, so
    /// this device clicks first: any write can bring a new key.
    async fn write(&mut self, i: usize, r: Room, what: Late<'_>, totals: &mut Seen) {
        self.confirm_all(i, r).await;
        match what {
            Late::Any => self.post(i, r, totals).await,
            Late::Page(pick) => self.page(i, r, pick, totals).await,
            Late::This(event, fact) => {
                let sent = self.send(i, r, Some(event), Ask::Again(fact, false), totals);
                assert!(sent.await.is_some());
            }
        }
    }

    /// One device gets a version whose rules panic on one kind of entry. It
    /// refuses to write one, and keeps those of the others.
    async fn faulty(
        &mut self,
        i: usize,
        room: Room,
        fault: Fault,
        pick: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        let r = if fault.kind == Rule::Silence {
            Personal
        } else {
            room
        };
        let mut reached = Vec::new();
        let rooms = SHARED.map(Room::a);
        let muted = room.a();
        self.switch(i, Some(fault), REBUILD_CHUNK_SIZE, t).await;
        let p = &self.peers[i];
        if p.model.writes(r, p.seed) {
            let id = (r.a(), p.message(self.next_event()));
            let fact = fault.kind.fact(id, muted);
            self.features.refuses(p, &rooms, &fact).await;
            reached.push("refused");
        }
        let writers: Vec<_> = (0..self.peers.len())
            .filter(|&j| j != i && self.peers[j].model.writes(r, self.peers[j].seed))
            .collect();
        let mut written = None;
        if !writers.is_empty() && p.model.reads(r, p.seed) {
            let j = writers[pick % writers.len()];
            let event = self.next_event();
            let id = (r.a(), self.peers[j].message(event));
            let mut fact = fault.kind.fact(id, muted);
            if fault.kind == Rule::Post {
                fact = features::with_file(fact, &features::own_file(r.a()));
            }
            self.write(j, r, Late::This(event, &fact), totals).await;
            self.rest().await;
            assert!(self.features.fails(&self.peers[i], id));
            reached.push("failed");
            if i == 0 && self.peers.len() == 3 {
                reached.push("passed on");
            }
            // It is read once this device can show it.
            let p = &self.peers[i];
            if marks(&fault) && p.model.writes(Personal, p.seed) {
                let event = self.next_event();
                let at = (Personal.a(), self.peers[i].message(event));
                let read = self.features.read_up_to(at, id);
                self.write(i, Personal, Late::This(event, &read), totals)
                    .await;
                reached.push("read up to it");
            }
            written = Some((j, fact));
        }
        // The same rows after a start, and after everything is read again.
        self.disconnect(t).await;
        self.restart(i, t).await;
        self.connect().await;
        self.rest().await;
        let early = (pick / 8).is_multiple_of(2);
        let mut failing = true;
        for change in [early, !early] {
            if let (true, Some((j, first))) = (change, &written) {
                let event = self.next_event();
                let fact = fault.after(first, (r.a(), self.peers[*j].message(event)));
                self.write(*j, r, Late::This(event, &fact), totals).await;
                self.rest().await;
                failing = !fault.ends();
                let fails = self.features.fails(&self.peers[i], first.id);
                assert_eq!(fails, failing);
                reached.push(if failing { "still failed" } else { "ended" });
                continue;
            }
            self.switch(i, Some(fault), 1, t).await;
            if let Some((_, first)) = &written {
                let fails = self.features.fails(&self.peers[i], first.id);
                assert_eq!(fails, failing);
                reached.push("read again");
            }
        }
        self.switch(i, None, REBUILD_CHUNK_SIZE, t).await;
        if let Some((j, first)) = &written {
            assert!(!self.features.fails(&self.peers[i], first.id));
            reached.push("repaired");
            if fault.kind == Rule::Post && !fault.reading {
                let files = self.features.shown_files(&self.peers[*j]);
                let has_file = files.contains_key(first.item.as_ref().unwrap());
                assert!(has_file, "a post was saved without its file");
                self.fail_with_file(i, fault, first, t).await;
                totals.count("quiet file of an item that fails");
            }
        }
        for cell in reached {
            totals.count(faulty(fault, cell));
        }
    }

    /// An item that cannot be shown here any more is not deleted, so its file
    /// stays.
    async fn fail_with_file(
        &mut self,
        i: usize,
        fault: Fault,
        first: &features::Fact<features::Payload>,
        t: &mut Trace,
    ) {
        let key = files::key(first.item.as_ref().unwrap(), 0);
        self.want_file(i, key.clone(), None).await;
        self.files_rest().await;
        let row = |h: &Self| {
            let rows = h.peers[i].node.file_table().unwrap().into_iter();
            rows.map(|row| row.key).find(|k| *k == key)
        };
        assert!(row(self).is_some());
        self.switch(i, Some(fault), 1, t).await;
        assert!(self.features.fails(&self.peers[i], first.id));
        assert!(row(self).is_some(), "an item that fails lost its file");
        self.switch(i, None, REBUILD_CHUNK_SIZE, t).await;
    }

    /// Until its repair a damaged entry fails the whole window read. Its
    /// ordinary reader must also be the first to meet the bad bytes.
    pub(super) fn unreadable(&self, d: u8, r: Room) -> bool {
        (self.credit.repair.is_none() && self.credit.damaged == Some((d, r)))
            || self.quiet.missing.is_some_and(|(local, room, hash)| {
                (local, room) == (d, r) && self.originals[&(r, hash)].wrap.is_none()
            })
    }

    pub(super) fn unread_at(&self, d: u8) -> usize {
        self.quiet.unread.iter().filter(|(e, ..)| *e == d).count()
    }

    // A record that was already listed again has one gap from that too.
    pub(super) fn hole(&mut self, d: u8, r: Room, hash: EntryHash) {
        let relisted = self.removed.remove(&(d, r, hash)).is_some();
        *self.quiet.holes.entry((d, r)).or_default() += 1 + usize::from(relisted);
    }

    pub(super) async fn damage(
        &mut self,
        i: usize,
        r: Room,
        part: Part,
        pick: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) -> Option<bool> {
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        let a = r.a();
        let d = self.peers[i].seed;
        let kind = match part {
            Part::Entry | Part::Sequence => Kind::Entry,
            Part::Wrap => Kind::Wrap,
            Part::Attestation | Part::Body => Kind::Attestation,
        };
        let mut mode = Pick(
            u32::try_from(pick)
                .unwrap()
                .wrapping_mul(0x9e37_79b9)
                .rotate_left(16),
        );
        let write_page = mode.next(2) == 0;
        let mut writers = 0..self.peers.len();
        if part == Part::Entry
            && write_page
            && let Some(writer) = writers.find(|&w| self.may_write(w, r))
        {
            self.write(writer, r, Late::Page(pick / 2), totals).await;
            self.settle_edges(&leaves, &[]).await;
        }
        let (_, _, rows) = self.peers[i].node.inclusion_page(a, 0, 1000).unwrap();
        let mut rows: Vec<_> = rows
            .iter()
            .map(|row| (row.key.id(), row.signer))
            .filter(|&(hash, _)| {
                let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
                // A window only reads the signed bytes of its posts.
                row.kind == kind && (kind != Kind::Entry || self.shows(r, hash, &row))
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        // A page is seldom there, and has more to lose.
        let page = |&(hash, _): &(EntryHash, _)| {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            row.event.is_some_and(|e| self.features.is_page(e))
        };
        if rows.iter().any(page) {
            rows = rows.into_iter().filter(page).collect();
        }
        let (hash, signer) = rows[pick % rows.len()];
        self.disconnect(t).await;
        if part == Part::Wrap {
            // Queue a real scan of the saved wraps, for this device only.
            self.service(self.head.next()).await;
            let others: Vec<_> = (0..self.peers.len()).filter(|&j| j != i).collect();
            self.finish(&others).await;
        }
        let entry_mode = if part == Part::Entry { mode.next(8) } else { 0 };
        let decodes = match part {
            Part::Body => false,
            Part::Entry => entry_mode == 2,
            Part::Wrap | Part::Attestation | Part::Sequence => mode.next(2) == 0,
        };
        let bytes = if decodes {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            other_signature(&row.raw)
        } else {
            vec![0xff]
        };
        let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
        // Nearly every message is kept in parts, and each can go bad alone.
        let part_of = if part == Part::Entry && entry_mode < 2 {
            1 + mode.next(3)
        } else {
            0
        };
        let in_parts = part == Part::Entry
            && part_of > 0
            && (row.delivered || signer != id(d))
            && row.status == lalia_core::sync::Status::Admitted
            && !row.unavailable;
        // Half of the damaged entries are met by a walk of the chat. Then
        // nobody has to look before it is asked for again.
        let walk = part == Part::Entry && entry_mode >= 4;
        let stop_after_page = mode.next(2) == 0;
        self.peers[i].node.shutdown().await.unwrap();
        if walk {
            let older = DiskCorruption::SetChatState {
                audience_id: Some(a),
                version: Some(0),
                next: None,
            };
            let path = self.peers[i].core.path.as_deref().unwrap();
            assert_eq!(apply_disk_corruption(path, older).unwrap(), 1);
        }
        let fault = if in_parts {
            let event = row.event.unwrap();
            let part = match part_of {
                1 => SyncPart::Body(self.features.other_body(
                    a,
                    signer,
                    event,
                    row.author_seq.unwrap(),
                )),
                2 => SyncPart::Signature(chat_command::other_signature(&row.raw)),
                _ => SyncPart::Number(row.author_seq.unwrap() + 1),
            };
            totals.count("quiet damage of a part of a record");
            DiskCorruption::CorruptSyncPart {
                audience_id: a,
                id: hash,
                part,
            }
        } else if part == Part::Body {
            DiskCorruption::CorruptDmBody {
                audience_id: a,
                bytes: bytes.clone(),
            }
        } else {
            DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: hash,
                bytes: bytes.clone(),
            }
        };
        self.reopen(i, Some(fault)).await;
        let bytes = if in_parts {
            let made = self.peers[i].node.record(a, hash).unwrap().unwrap().raw;
            assert_ne!(made, row.raw);
            made
        } else {
            bytes
        };
        match part {
            Part::Body => {
                let p = &mut self.peers[i];
                assert!(p.node.trust().unwrap().body(a).is_none());
                p.learn(&LoseBody(r), None);
                self.connect().await;
                // The register still holds the same witness, so only the
                // body itself is news when it returns.
                self.settle_edges(&leaves, &[]).await;
                let p = &self.peers[i];
                assert!(self.learned(p, r));
            }
            Part::Attestation => {
                // Opening the file has withdrawn it. Every device attested
                // each chat, so the chat itself stays available.
                let p = &mut self.peers[i];
                p.model
                    .witnesses
                    .extend(rows.iter().map(|&(_, s)| (r, share::device(s))));
                p.model.witnesses.remove(&(r, share::device(signer)));
                assert!(p.model.available(r));
                assert!(p.node.record(a, hash).unwrap().is_none());
                self.hole(d, r, hash);
                self.connect().await;
            }
            Part::Sequence => unreachable!("has its own change"),
            Part::Entry if walk => {
                self.quiet.missing = Some((d, r, hash));
                let record = |h: &Self| h.peers[i].node.record(a, hash).unwrap().unwrap();
                let walked = |h: &Self| match h.peers[i].node.chat_state(a).unwrap().0 {
                    ChatStatus::Ready { .. } => true,
                    ChatStatus::Preparing { done, .. } => done > 0,
                    ChatStatus::Stalled { .. } | ChatStatus::Denied => false,
                };
                // The page is saved, and nobody has looked at the record yet.
                while !walked(self) {
                    assert!(self.peers[i].node.step_due(None).await.unwrap());
                }
                let stop = stop_after_page && record(self).damage.is_none();
                eprintln!("peer-walk stop after its page: {stop}");
                if stop {
                    self.peers[i].node.shutdown().await.unwrap();
                    self.reopen(i, None).await;
                    totals.count(FOUND_AFTER_STOP);
                }
                let node = &self.peers[i].node;
                while node.step_due(None).await.unwrap() {}
                assert_eq!(node.jobs(0).unwrap(), []);
                assert!(matches!(
                    node.chat_state(a).unwrap().0,
                    ChatStatus::Ready { .. }
                ));
                let found = record(self);
                assert!(found.damage.is_some(), "the walk told nobody of {found:?}");
                self.peers[i].model.saved.remove(&(r, hash));
                self.hole(d, r, hash);
                self.connect().await;
                totals.count(FOUND_BY_WALK);
            }
            Part::Entry | Part::Wrap => {
                self.quiet.missing = Some((d, r, hash));
                self.connect().await;
                self.settle_edges(&leaves, &[i]).await;
                let unread = self.peers[i].node.record(a, hash).unwrap().unwrap();
                assert_eq!((unread.raw, unread.damage), (bytes.clone(), None));
                self.peers[i].model.saved.remove(&(r, hash));
                self.hole(d, r, hash);
                self.find(i, r, hash, part, &bytes).await;
            }
        }
        self.settle_edges(&leaves, &[]).await;
        self.quiet.missing = None;
        let p = &mut self.peers[i];
        p.model
            .witnesses
            .extend((kind == Kind::Attestation).then_some((r, share::device(signer))));
        let repaired = p.node.record(a, hash).unwrap().unwrap();
        assert_eq!(repaired.damage, None);
        assert!(repaired.sequence.is_some());
        if matches!(part, Part::Entry | Part::Wrap) {
            // A device cannot restore even its own record by itself.
            assert!(repaired.origin.is_some());
        }
        let page = repaired.event.is_some_and(|e| self.features.is_page(e));
        totals.many(PAGE_DAMAGED, usize::from(page));
        Some(decodes)
    }

    /// Lose only the record used for sync. The message stays in the chat.
    pub(super) async fn lose_record(&mut self, i: usize, r: Room, hash: EntryHash) {
        let d = self.peers[i].seed;
        self.peers[i].node.shutdown().await.unwrap();
        let fault = DiskCorruption::LoseSyncRecord {
            audience_id: r.a(),
            id: hash,
        };
        self.reopen(i, Some(fault)).await;
        self.peers[i].model.saved.remove(&(r, hash));
        self.hole(d, r, hash);
        self.quiet.missing = Some((d, r, hash));
    }

    // The device lists the entries again from its own records, once a walk has
    // read the key. Only a post of another device makes the two sides
    // differ, and so the walk read the keys at all. In half of the draws the
    // first entry has lost its whole record and comes from a peer again. What
    // it shows was never gone, so it is neither new nor unread.
    async fn lose_sequence(
        &mut self,
        i: usize,
        r: Room,
        pick: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) -> bool {
        let (a, d) = (r.a(), self.peers[i].seed);
        let other = usize::from(i == 0);
        let n = &self.peers[i].node;
        let (high, _, rows) = n.inclusion_page(a, 0, 1000).unwrap();
        let rows: Vec<_> = rows
            .iter()
            .filter(|row| row.set == lalia_proto::sync::Set::Entries)
            .map(|row| (row.key.id(), row.signer))
            .filter(|&(hash, _)| self.credit.repaired(d, r, hash).is_none())
            .collect();
        let writer = &self.peers[other];
        // With more keys the walk splits, and equal ranges are not read.
        let one_range = rows.len() + 1 < lalia_proto::sync::T;
        if rows.is_empty() || !one_range || !writer.model.writes(r, writer.seed) {
            return false;
        }
        let signer = rows[pick % rows.len()].1;
        let own = rows.iter().filter(|(_, by)| *by == signer);
        let mut lost: Vec<_> = own
            .take(1 + pick % 3)
            .map(|&(hash, _)| (hash, n.record(a, hash).unwrap().unwrap()))
            .collect();
        let gone = ((pick / 3) % 2 == 1 && signer != id(d)).then(|| lost.remove(0));
        let mut kept = None;
        self.disconnect(t).await;
        for &(hash, _) in &lost {
            self.peers[i].node.shutdown().await.unwrap();
            let fault = DiskCorruption::LoseSyncSequence {
                audience_id: a,
                id: hash,
            };
            self.reopen(i, Some(fault)).await;
        }
        if let Some((hash, old)) = &gone {
            let place = self.features.place(&self.peers[i], a, old);
            self.lose_record(i, r, *hash).await;
            kept = Some(place);
        }
        self.write(other, r, Late::Any, totals).await;
        let hashes: Vec<_> = lost.iter().map(|(hash, _)| *hash).collect();
        for (hash, old) in lost {
            if self.removed.contains_key(&(d, r, hash)) {
                *self.quiet.holes.entry((d, r)).or_default() += 1;
            } else {
                self.before_relist.entry((d, r)).or_insert(high);
                self.removed.insert((d, r, hash), old);
            }
        }
        self.connect().await;
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        // A look at another chat reads the whole device during repair.
        // The replaced version is known even while its sync record is gone.
        self.features.missing_loser = gone
            .as_ref()
            .filter(|(hash, _)| self.features.loses(*hash))
            .map(|(hash, _)| (self.peers[i].node.device_id(), a, *hash));
        self.settle_edges(&leaves, &[]).await;
        self.features.missing_loser = None;
        for &hash in &hashes {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            assert!(row.sequence.is_some_and(|n| n > high) && row.origin.is_none());
        }
        self.quiet.missing = None;
        if let Some((hash, old)) = &gone {
            let p = &self.peers[i];
            let row = p.node.record(a, *hash).unwrap().unwrap();
            assert_eq!((&row.raw, row.damage), (&old.raw, None));
            assert!(row.sequence.is_some_and(|n| n > high) && row.origin.is_some());
            assert_eq!(kept, Some(self.features.place(p, a, old)));
            t.observed("N", "quiet", "entries", "record", "one");
        }
        match hashes.len() {
            0 => {}
            1 => t.observed("N", "quiet", "entries", "sequence", "one"),
            _ => t.observed("N", "quiet", "entries", "sequence", "several"),
        }
        true
    }

    /// The page on screen says that its chat stands still. No commit goes with
    /// that, so only a wake can bring it there. The clock then lets it go on.
    async fn stall(&mut self, i: usize, r: Room) {
        self.look(i);
        let p = &self.peers[i];
        let state = |p: &Peer| p.node.chat_state(r.a()).unwrap().0;
        assert!(matches!(state(p), ChatStatus::Preparing { .. }));
        let fault = StoreFault::FailNextRebuildChunk("the disk is full".into());
        p.node.set_store_fault(fault);
        assert!(p.node.step_due(Some(Class::Rebuild)).await.unwrap());
        assert!(matches!(state(p), ChatStatus::Stalled { .. }));
        assert_eq!(p.route.due(), None, "another wait would end too");
        p.route.advance(p.route.now() + REBUILD_BACKOFF_INITIAL_MS);
        self.look(i);
    }

    /// One chat prepares alone, the others are ready. Before the settings are,
    /// nobody knows what is unread.
    async fn outdate(&mut self, i: usize, r: Room, t: &mut Trace) -> bool {
        let p = &self.peers[i];
        if !p.model.reads(r, p.seed) {
            return false;
        }
        if !p.app.prepared(r) {
            // The line comes with the first entry that this device can read.
            let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
            for row in rows {
                let row = p.node.record(r.a(), row.key.id()).unwrap().unwrap();
                let reads =
                    row.kind == Kind::Entry && row.status == lalia_core::sync::Status::Admitted;
                assert!(!reads, "{r:?} has an entry and no line");
            }
            return false;
        }
        self.disconnect(t).await;
        while self.peers[i].node.step_due(None).await.unwrap() {}
        self.peers[i].node.shutdown().await.unwrap();
        let other = DiskCorruption::SetChatState {
            audience_id: Some(r.a()),
            version: Some(0),
            next: None,
        };
        self.reopen(i, Some(other)).await;
        let p = &self.peers[i];
        let state = |r: Room| p.node.chat_state(r.a()).unwrap().0;
        for other in p.rooms() {
            let ready = matches!(state(other), ChatStatus::Ready { .. });
            assert_eq!(ready, other != r, "{other:?} while {r:?} prepares");
        }
        self.features.check(p, Personal.a(), &[], &BTreeSet::new());
        self.stall(i, r).await;
        let p = &self.peers[i];
        let state = |r: Room| p.node.chat_state(r.a()).unwrap().0;
        while p.node.step_due(None).await.unwrap() {
            if !matches!(state(Personal), ChatStatus::Ready { .. }) {
                self.features.check(p, Personal.a(), &[], &BTreeSet::new());
            }
        }
        true
    }

    /// A chat is prepared again and its first two pages fail. Each time it
    /// waits, and somebody sets the clock of the computer meanwhile. That
    /// must neither end the wait nor make it longer.
    async fn set_clock_in_wait(&mut self, i: usize, r: Room, by: i64, totals: &mut Seen) {
        // Only a device that works by itself waits.
        self.peers[i].node.shutdown().await.unwrap();
        self.run.set_auto(i, true);
        self.reopen(i, None).await;
        self.run.set_auto(i, false);
        self.quiet().await;
        // Or a file would use up the fault.
        self.files_done().await;
        let p = &self.peers[i];
        assert!(p.auto);
        let folders = self.folder_due(p);
        assert_eq!(p.route.due(), folders, "it waits already{}", self.state());
        let status = || p.node.chat_state(r.a()).unwrap().0;
        p.fail(1, 2);
        p.node.rebuild(r.a()).await.unwrap();
        self.quiet().await;
        for (cell, wait, by) in [
            (CLOCK_SET[0], REBUILD_BACKOFF_INITIAL_MS, -by),
            (CLOCK_SET[1], 2 * REBUILD_BACKOFF_INITIAL_MS, by),
        ] {
            assert!(matches!(status(), ChatStatus::Stalled { .. }), "{cell}");
            let commits = p.commits();
            let due = p.route.now() + wait;
            p.clock.set_ms(p.now.saturating_add(by));
            p.route.advance(due - 1);
            // Anything else can give the worker a turn meanwhile.
            let ran = p.node.step_due(None).await.unwrap();
            self.quiet().await;
            assert!(!ran && p.commits() == commits, "{cell}: tried too early");
            p.route.advance(due);
            self.quiet().await;
            assert!(p.commits() > commits, "{cell}: not tried in time");
            totals.count(cell);
        }
        assert!(matches!(status(), ChatStatus::Ready { .. }));
        p.clock.set_ms(p.now);
        p.node.shutdown().await.unwrap();
        self.reopen(i, None).await;
    }

    /// The signed entry is intact, so no peer has anything to return and the
    /// device alone has to show the post again, by a rebuild. True for a post
    /// that was edited, `None` without one.
    async fn lose_shown(
        &mut self,
        i: usize,
        r: Room,
        pick: usize,
        fails: usize,
        t: &mut Trace,
    ) -> Option<bool> {
        let page = |h: &Self| h.peers[i].node.window::<ChatFeature>(r.a(), None, 50);
        self.disconnect(t).await;
        while self.peers[i].node.step_due(None).await.unwrap() {}
        let before = page(self).unwrap().rows;
        let mut texts: Vec<_> = before
            .iter()
            .filter_map(|row| match row {
                WindowRow::Item {
                    item_key,
                    view,
                    entry: Some(entry),
                    ..
                } if view.status == ItemStatus::Shown => {
                    Some((item_key.clone(), view.text.clone(), *entry))
                }
                WindowRow::Item { .. } | WindowRow::NotShown { .. } => None,
            })
            .collect();
        if texts.is_empty() {
            self.connect().await;
            return None;
        }
        // An edit shows another text than the post began with.
        let edited = |shown: &Option<String>, (device, event_id)| {
            let signed = (self.features).payload((r.a(), MessageRef { device, event_id }));
            let post = lalia_proto::wire::decode(&signed).unwrap();
            let ChatPayload::Post { text, .. } = &post else {
                panic!("a post begins with {post:?}")
            };
            shown.as_ref() != Some(text)
        };
        // Few posts are edited, so every second pick wants one of those.
        if pick % 2 == 1 && texts.iter().any(|(_, shown, at)| edited(shown, *at)) {
            texts.retain(|(_, shown, at)| edited(shown, *at));
        }
        let (item_key, shown, entry) = texts[pick / 2 % texts.len()].clone();
        let edited = edited(&shown, entry);
        let view = DiskCorruption::CorruptItemText {
            audience_id: Some(r.a()),
            feature: Some(lalia_node::FeatureLabel::Chat),
            item_key: Some(item_key.clone()),
            text: "damaged".into(),
        };
        // At last the view goes bad again while the device runs, and is made
        // again by the next start.
        for faults in [vec![view], vec![]] {
            let last = faults.is_empty();
            self.peers[i].node.shutdown().await.unwrap();
            let path = self.peers[i].core.path.clone().unwrap();
            for fault in faults {
                assert_eq!(apply_disk_corruption(&path, fault).unwrap(), 1);
            }
            self.reopen(i, None).await;
            self.look_again(i, r, fails).await;
            // The first read finds the damage. It must not stay for good.
            let first = page(self);
            assert!(
                matches!(first, Err(lalia_node::WindowReadError::StoreIntegrity(_))),
                "a wrong text was shown: {first:?}, before {before:?}"
            );
            assert!(matches!(
                page(self).unwrap().status,
                ChatStatus::Preparing { .. }
            ));
            while self.peers[i].node.step_due(None).await.unwrap() {}
            // Reading again starts no further rebuild.
            for _ in 0..2 {
                assert_eq!(page(self).expect("the damage stays").rows, before);
            }
            if !last {
                let chat = lalia_node::FeatureLabel::Chat;
                lalia_test_fixtures::damage_open_text(&path, r.a(), chat, &item_key).unwrap();
                // One rebuild for each start. Then only this post is missing.
                for _ in 0..2 {
                    let rows = page(self).expect("the chat stays open").rows;
                    assert_eq!(rows.len(), before.len());
                    for (row, right) in rows.iter().zip(&before) {
                        match (row, right) {
                            (
                                WindowRow::NotShown {
                                    item_key: k, why, ..
                                },
                                WindowRow::Item { item_key: own, .. },
                            ) if *own == item_key => {
                                assert_eq!((k, *why), (own, lalia_node::NotShown::Damaged));
                            }
                            (_, WindowRow::Item { item_key: own, .. }) if *own == item_key => {
                                panic!("a wrong text was shown: {row:?}")
                            }
                            _ => assert_eq!(row, right),
                        }
                    }
                    assert!(!self.peers[i].node.step_due(None).await.unwrap());
                }
            }
        }
        self.damaged_on_screen(i, r, &item_key, &before).await;
        self.connect().await;
        Some(edited)
    }

    /// The same loss while the page is on screen. The read that finds it starts
    /// the rebuild, and a wake has to bring both to the page. A second loss
    /// stays until the next start, and the page shows that a row is missing:
    /// one rebuild for each chat and start (core-tables.md, the damaged view).
    async fn damaged_on_screen(&mut self, i: usize, r: Room, item: &[u8], before: &[WindowRow]) {
        let chat = lalia_node::FeatureLabel::Chat;
        let read = |h: &Self| h.peers[i].node.window::<ChatFeature>(r.a(), None, 50);
        let status = |h: &Self| h.peers[i].app.page(r, chat).status.clone();
        let path = self.peers[i].core.path.clone().unwrap();
        let damage = || lalia_test_fixtures::damage_open_text(&path, r.a(), chat, item).unwrap();
        self.peers[i].node.shutdown().await.unwrap();
        self.reopen(i, None).await;
        self.look(i);
        assert!(matches!(status(self), ChatStatus::Ready { .. }));
        damage();
        let found = read(self);
        assert!(
            matches!(found, Err(WindowReadError::StoreIntegrity(_))),
            "a wrong text was shown: {found:?}"
        );
        self.look(i);
        assert!(matches!(status(self), ChatStatus::Preparing { .. }));
        while self.peers[i].node.step_due(None).await.unwrap() {
            self.look(i);
        }
        assert!(matches!(status(self), ChatStatus::Ready { .. }));
        assert_eq!(read(self).unwrap().rows, before);
        damage();
        self.peers[i].app.tampered(r);
        for _ in 0..2 {
            self.look(i);
            let rows = &self.peers[i].app.page(r, chat).rows;
            let missing = |row: &_| {
                matches!(row, WindowRow::NotShown { item_key, why, .. }
                    if item_key == item && *why == lalia_node::NotShown::Damaged)
            };
            assert!(rows.iter().any(missing), "the page hides a loss: {rows:?}");
            self.peers[i].app.forget();
        }
        self.peers[i].node.shutdown().await.unwrap();
        self.reopen(i, None).await;
        read(self).expect_err("the view is still wrong");
        while self.peers[i].node.step_due(None).await.unwrap() {}
        self.look(i);
        assert_eq!(read(self).unwrap().rows, before);
    }

    // Is this entry a post? The window reads it even after an edit or a
    // withdrawal, but not if another entry with the same event wins.
    fn shows(&self, r: Room, hash: EntryHash, row: &lalia_core::sync::Record) -> bool {
        let id = MessageRef {
            device: row.signer,
            event_id: self.features.first(row.event.unwrap()),
        };
        self.features.is_post((r.a(), id)) && !self.features.loses(hash)
    }

    // Let the ordinary reader of this record meet the bad bytes.
    async fn find(&mut self, i: usize, r: Room, hash: EntryHash, part: Part, bytes: &[u8]) {
        let a = r.a();
        if part == Part::Wrap {
            loop {
                let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
                if row.damage.is_some() || row.raw != bytes {
                    return;
                }
                assert!(self.step(i).await, "no job reads the damaged wrap");
            }
        }
        let n = &self.peers[i].node;
        let mut cursor = None;
        loop {
            match n.window::<ChatFeature>(a, cursor.as_ref(), 50) {
                Err(WindowReadError::StoreIntegrity(rows)) => {
                    let record = n.record(a, hash).unwrap().unwrap();
                    let most = self.features.messages(record.event.unwrap()).len();
                    assert!((1..=most).contains(&rows.len()), "{rows:?}");
                    return;
                }
                Err(error) => panic!("unexpected window error {error}"),
                Ok(page) => {
                    assert!(
                        page.has_more,
                        "no window at {} shows the damaged {:?} in {:?}",
                        self.peers[i].seed,
                        n.record(a, hash),
                        n.chat_state(a)
                    );
                    cursor = page.older_cursor;
                }
            }
        }
    }

    // All sessions of a returned writer's rooms wait for the late device.
    // Its last inclusion page is then the only thing that can start them.
    async fn late_inclusion(
        &mut self,
        i: usize,
        r: Room,
        late: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        self.disconnect(t).await;
        for (d, room, hash) in self.removed.keys().copied().collect::<Vec<_>>() {
            let old = &self.removed[&(d, room, hash)];
            let row = self.peers[self.index(d)]
                .node
                .record(room.a(), hash)
                .unwrap()
                .unwrap();
            assert_ne!(row.sequence, old.sequence);
            *self.quiet.holes.entry((d, room)).or_default() += 1;
        }
        self.removed.clear();
        self.before_relist.clear();
        self.write(i, r, Late::Any, totals).await;
        self.remove_writer(i, r, totals).await;
        self.finish(&self.everyone()).await;
        self.restore_writer(i, totals).await;
        let ready =
            |h: &Self, j: usize, r: Room| h.peers[j].node.inclusion_page(r.a(), 0, 1).unwrap().1;
        // If nobody else has a record by the writer, only its own inclusion
        // work can hold up a shared room.
        let only_writer =
            (0..self.peers.len()).all(|j| j == i || SHARED.iter().all(|&r| ready(self, j, r)));
        let late = if only_writer { i } else { late };
        let others: Vec<_> = (0..self.peers.len()).filter(|&j| j != late).collect();
        self.finish(&others).await;
        assert!(SHARED.iter().any(|&r| !ready(self, late, r)));
        self.connect().await;
        for leaf in 1..self.peers.len() {
            let ends = [0, leaf];
            let mut progress = Moves::new(ends.map(|j| &self.peers[j].node));
            loop {
                progress.seen();
                let mut rooms = SHARED.into_iter().filter(|&r| self.peers[leaf].keeps(r));
                if rooms.all(|r| {
                    let open = ends.map(|j| ready(self, j, r));
                    self.refused(leaf, r, open)
                }) {
                    break;
                }
                progress.changed().await;
            }
        }
        // Both ends are idle. Let the late jobs finish, then nothing else.
        for j in [first, 1 - first, 2] {
            if j == late {
                self.finish(&[j]).await;
            }
        }
    }

    // Both ends have spent every demand of this pair, or it is in sync.
    fn refused(&self, leaf: usize, r: Room, open: [bool; 2]) -> bool {
        let mut demand = [(0, open[0]), (leaf, open[1])].map(|(j, ready)| {
            let p = &self.peers[j];
            let remote = id(self.peers[leaf - j].seed);
            p.node.inspect_sync(|keeper, trust, _, pairs| {
                let pair = pairs.get(&(remote, r.a()))?;
                let idle = matches!(pair.state(), PairState::Idle(_));
                Some((
                    pair.demand().clone(),
                    idle,
                    pair.in_sync(keeper, trust),
                    ready,
                ))
            })
        });
        demand.sort_by_key(|pair| matches!(pair, Some((Demand::High { .. }, ..))));
        let [Some((low, a, done, ready)), Some((high, b, also, _))] = demand else {
            return false;
        };
        // The first record of the returned writer can arrive in a room that
        // had none. Its saved job then covers this room too, but the open
        // session is complete and stays so.
        if done && also {
            return true;
        }
        if open == [true; 2] {
            return false;
        }
        let (
            Demand::Low {
                wanted,
                attempted,
                local_pending,
            },
            Demand::High { generation, .. },
        ) = (low, high)
        else {
            panic!("two pairs with the same role");
        };
        // An opener that is not ready keeps its demand for later.
        a && b && wanted == generation && (!ready || (attempted == wanted && !local_pending))
    }

    async fn leave(&mut self, i: usize) {
        let a = Group.a();
        let p = &self.peers[i];
        assert!(p.model.writes(Group, p.seed));
        let request = Leave {
            operation: "leave".into(),
            action_id: "leave".into(),
            fingerprint: [7; 32],
        };
        let receipt = p.act("commit", || p.node.leave(a, request.clone())).await;
        assert_eq!(receipt.unconfirmed, 0);
        self.departed(i, receipt.id).await;
    }

    /// Everybody hears of a departure, and so does the model.
    pub(super) async fn departed(&mut self, i: usize, hash: EntryHash) {
        let a = Group.a();
        let p = &self.peers[i];
        let person = p.model.head.kind(p.seed).member().unwrap();
        let raw = p.node.record(a, hash).unwrap().unwrap().raw;
        let envelope = SignedEnvelope::from_bytes(&raw).unwrap();
        assert_eq!(envelope.signer, id(p.seed));
        assert_eq!(
            lalia_proto::wire::decode::<Left>(&envelope.payload).unwrap(),
            Left {
                audience: a,
                person: seed_member(person),
            }
        );
        let original = share::Original::attestation(envelope);
        assert!(self.originals.insert((Group, hash), original).is_none());
        // A bridge is not in the chat, and never hears of it.
        for j in 0..self.peers.len() {
            if self.peers[j].seed != profile::BRIDGE {
                self.hears_departures(j).await;
            }
        }
    }

    /// Whoever left before a device joined has left for it too.
    pub(super) async fn hears_departures(&mut self, j: usize) {
        let p = &mut self.peers[j];
        let a = Group.a();
        for (&(r, hash), original) in &self.originals {
            if original.env.domain != DOMAIN_LEFT {
                continue;
            }
            assert_eq!(r, Group);
            let mut progress = Moves::new([&p.node]);
            while p.node.record(a, hash).unwrap().is_none() {
                progress.changed().await;
            }
            let by = share::device(original.env.signer);
            if p.model.departed(Group, by) {
                continue;
            }
            let event = Event::DmControl {
                audience: a,
                envelope: original.env.clone(),
            };
            p.model.leaver = p.model.head.kind(by).member().unwrap();
            let players = self.features.films.players_in(p, a);
            let before = p.learn(&Depart(by), Some(&event));
            if before.reads(Group, p.seed) && !p.model.reads(Group, p.seed) {
                self.features
                    .seen
                    .many("film barred by a departure", players);
            }
            assert!(p.model.departed(Group, by));
        }
    }
}
