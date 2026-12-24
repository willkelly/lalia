//! One change on one device while every Link is up and idle. Nothing else
//! can start a session then, so a lost trigger keeps the devices apart.
//! Damage needs a closed file: its device reconnects before the change,
//! and only reads the bad bytes after all sessions have finished.
use super::*;
use features::faulty::{Fault, Kind as Rule};
use lalia_core::REBUILD_CHUNK_SIZE;
use lalia_core::sync::Leave;
use lalia_node::WindowReadError;
use lalia_proto::chat::ChatPayload;
use lalia_proto::sync::pair::Demand;
use lalia_proto::trust::Left;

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
    /// What one window shows of a post goes bad, not its signed entry.
    Shown(usize, Room, usize),
    /// The rules of one device panic on what another one writes.
    Faulty(usize, Room, Fault, usize),
    /// Another Lalia has changed how it saves what this chat shows.
    Outdated(usize, Room),
    Leave(usize),
}

pub(super) const OWNED: [[&str; 5]; 2] = [
    ["N", "quiet", "entries", "sequence", "one"],
    ["N", "quiet", "entries", "sequence", "several"],
];

#[derive(Default)]
pub(super) struct Ledger {
    // Withdrawn inclusions leave a gap in the local sequence.
    pub holes: BTreeMap<(u8, Room), usize>,
    pub missing: Option<(u8, Room, EntryHash)>,
    // Wraps with bad bytes that nobody has read yet still cover.
    pub unread: BTreeSet<(u8, Room, EntryHash)>,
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
            5 => Change::Shown(i, SHARED[any(4)], any(1000)),
            6 => Change::Outdated(i, [Personal, SHARED[any(4)]][coin()]),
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
    for &change in changes {
        eprintln!("peer-quiet {change:?}");
        match change {
            Change::Damage(i, r, part, pick) => {
                let done = if part == Part::Sequence {
                    let lost = h.lose_sequence(i, r, pick, t, totals).await;
                    lost.then_some(false)
                } else {
                    h.damage(i, r, part, pick, t).await
                };
                let Some(decodes) = done else {
                    continue;
                };
                if decodes && matches!(part, Part::Wrap | Part::Attestation) {
                    totals.count("quiet damage of a control record that still decodes");
                }
                totals.count(format!("quiet damage {part:?}"));
            }
            Change::Inclusion(i, r, late) => {
                h.late_inclusion(i, r, late, first, t, totals).await;
                totals.count("quiet inclusions");
            }
            Change::Shown(i, r, pick) => {
                let Some(edited) = h.lose_shown(i, r, pick, t).await else {
                    continue;
                };
                totals.count(["quiet shown", "quiet shown, edited"][usize::from(edited)]);
            }
            Change::Faulty(i, r, fault, pick) => {
                h.faulty(i, r, fault, pick, t, totals).await;
            }
            Change::Outdated(i, r) => {
                if !h.outdate(i, r, t).await {
                    continue;
                }
                totals.many("quiet outdated", usize::from(r == Personal));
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

impl History {
    async fn rest(&mut self) {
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
    async fn confirm_all(&mut self, j: usize, r: Room) {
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
            self.confirm_all(j, r).await;
            let event = self.next_event();
            let id = (r.a(), self.peers[j].message(event));
            let fact = fault.kind.fact(id, muted);
            let sent = self.send(j, r, Some(event), Ask::Again(&fact, false), totals);
            assert!(sent.await.is_some());
            self.rest().await;
            assert!(self.features.fails(&self.peers[i], id));
            reached.push("failed");
            if i == 0 && self.peers.len() == 3 {
                reached.push("passed on");
            }
            // It is read once this device can show it.
            let p = &self.peers[i];
            if marks(&fault) && p.model.writes(Personal, p.seed) {
                self.confirm_all(i, Personal).await;
                let event = self.next_event();
                let at = (Personal.a(), self.peers[i].message(event));
                let read = self.features.read_up_to(at, id);
                let sent = self.send(i, Personal, Some(event), Ask::Again(&read, false), totals);
                assert!(sent.await.is_some());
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
                let sent = self.send(*j, r, Some(event), Ask::Again(&fact, false), totals);
                assert!(sent.await.is_some());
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
        if let Some((_, first)) = &written {
            assert!(!self.features.fails(&self.peers[i], first.id));
            reached.push("repaired");
        }
        for cell in reached {
            totals.count(faulty(fault, cell));
        }
    }

    /// Until its repair a damaged entry fails the whole window read. Its
    /// ordinary reader must also be the first to meet the bad bytes.
    pub(super) fn unreadable(&self, d: u8, r: Room) -> bool {
        (self.credit.repair.is_none() && self.credit.damaged == Some((d, r)))
            || self.quiet.missing.is_some_and(|(local, room, hash)| {
                (local, room) == (d, r) && self.originals[&(r, hash)].wrap.is_none()
            })
    }

    // A record that was already listed again has one gap from that too.
    pub(super) fn hole(&mut self, d: u8, r: Room, hash: EntryHash) {
        let relisted = self.removed.remove(&(d, r, hash)).is_some();
        *self.quiet.holes.entry((d, r)).or_default() += 1 + usize::from(relisted);
    }

    async fn damage(
        &mut self,
        i: usize,
        r: Room,
        part: Part,
        pick: usize,
        t: &mut Trace,
    ) -> Option<bool> {
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        let a = r.a();
        let d = self.peers[i].seed;
        let kind = match part {
            Part::Entry | Part::Sequence => Kind::Entry,
            Part::Wrap => Kind::Wrap,
            Part::Attestation | Part::Body => Kind::Attestation,
        };
        let (_, _, rows) = self.peers[i].node.inclusion_page(a, 0, 1000).unwrap();
        let rows: Vec<_> = rows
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
        let (hash, signer) = rows[pick % rows.len()];
        self.disconnect(t).await;
        if part == Part::Wrap {
            // Queue a real scan of the saved wraps, for this device only.
            self.service(self.head.next()).await;
            for j in (0..self.peers.len()).filter(|&j| j != i) {
                while self.step(j).await {}
            }
        }
        let decodes = part != Part::Body && (pick / rows.len()).is_multiple_of(2);
        let bytes = if decodes {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            other_signature(&row.raw)
        } else {
            vec![0xff]
        };
        self.peers[i].node.shutdown().await.unwrap();
        let fault = if part == Part::Body {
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
        match part {
            Part::Body => {
                let p = &mut self.peers[i];
                assert!(p.node.trust().unwrap().body(a).is_none());
                p.model.apply(&LoseBody(r), None, &[], p.now);
                self.connect().await;
                // The register still holds the same witness, so only the
                // body itself is news when it returns.
                let p = &mut self.peers[i];
                let mut progress = Moves::new([&p.node]);
                while p.node.trust().unwrap().body(a).is_none() {
                    progress.changed().await;
                }
                let join = Join(r, share::device(signer));
                p.model.apply(&join, join.event().as_ref(), &[], p.now);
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
        Some(decodes)
    }

    // The device lists the entries again from its own records, once a walk has
    // read the key. Only a post of another device makes the two sides
    // differ, and so the walk read the keys at all.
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
        let lost: Vec<_> = own
            .take(1 + pick % 3)
            .map(|&(hash, _)| (hash, n.record(a, hash).unwrap().unwrap()))
            .collect();
        self.disconnect(t).await;
        for &(hash, _) in &lost {
            self.peers[i].node.shutdown().await.unwrap();
            let fault = DiskCorruption::LoseSyncSequence {
                audience_id: a,
                id: hash,
            };
            self.reopen(i, Some(fault)).await;
        }
        self.post(other, r, totals).await;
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
        self.settle_edges(&leaves, &[]).await;
        for &hash in &hashes {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            assert!(row.sequence.is_some_and(|n| n > high) && row.origin.is_none());
        }
        let count = if hashes.len() > 1 { "several" } else { "one" };
        t.observed("N", "quiet", "entries", "sequence", count);
        true
    }

    /// One chat prepares alone, the others are ready. Before the settings are,
    /// nobody knows what is unread.
    async fn outdate(&mut self, i: usize, r: Room, t: &mut Trace) -> bool {
        let p = &self.peers[i];
        if !p.model.reads(r, p.seed) {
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
        self.features.check(p, Personal.a(), &[]);
        while p.node.step_due(None).await.unwrap() {
            if !matches!(state(Personal), ChatStatus::Ready { .. }) {
                self.features.check(p, Personal.a(), &[]);
            }
        }
        self.connect().await;
        true
    }

    /// The signed entry is intact, so no peer has anything to return and the
    /// device alone has to show the post again. A wrong view takes a rebuild.
    /// A wrong payload is right within the read, whatever the view says. True
    /// for a post that was edited, `None` without one.
    async fn lose_shown(&mut self, i: usize, r: Room, pick: usize, t: &mut Trace) -> Option<bool> {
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
                _ => None,
            })
            .collect();
        if texts.is_empty() {
            self.connect().await;
            return None;
        }
        // How the post began. An edit shows another text.
        let begin = |shown: &Option<String>, (device, event_id)| {
            let signed = (self.features).payload((r.a(), MessageRef { device, event_id }));
            let post = lalia_proto::wire::decode(&signed).unwrap();
            let ChatPayload::Post { text, .. } = &post else {
                panic!("a post begins with {post:?}")
            };
            let edited = shown.as_ref() != Some(text);
            (post, edited)
        };
        // Few posts are edited, so every second pick wants one of those.
        if pick % 2 == 1 && texts.iter().any(|(_, shown, at)| begin(shown, *at).1) {
            texts.retain(|(_, shown, at)| begin(shown, *at).1);
        }
        let (item_key, shown, (device, event_id)) = texts[pick / 2 % texts.len()].clone();
        let (mut other, edited) = begin(&shown, (device, event_id));
        if let ChatPayload::Post { text, .. } = &mut other {
            text.push_str(" damaged");
        }
        let view = DiskCorruption::CorruptItemText {
            audience_id: Some(r.a()),
            feature: Some(lalia_node::FeatureLabel::Chat),
            item_key: Some(item_key.clone()),
            text: "damaged".into(),
        };
        let payload = DiskCorruption::CorruptEntryPayload {
            audience_id: r.a(),
            device,
            event_id,
            payload: lalia_proto::wire::encode(&other).unwrap(),
        };
        // At last the view goes bad again while the device runs, and is made
        // again by the next start.
        for (faults, rebuilt) in [
            (vec![payload.clone()], false),
            (vec![view.clone(), payload], false),
            (vec![view], true),
            (vec![], true),
        ] {
            let last = faults.is_empty();
            self.peers[i].node.shutdown().await.unwrap();
            let path = self.peers[i].core.path.clone().unwrap();
            for fault in faults {
                assert_eq!(apply_disk_corruption(&path, fault).unwrap(), 1);
            }
            self.reopen(i, None).await;
            // The first read finds the damage. It must not stay for good.
            if rebuilt {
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
            }
            // Reading again starts no further rebuild.
            for _ in 0..2 {
                assert_eq!(page(self).expect("the damage stays").rows, before);
            }
            if rebuilt && !last {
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
        self.connect().await;
        Some(edited)
    }

    // Is this entry a post? The window reads it even after an edit or a
    // withdrawal, but not if another entry with the same event wins.
    fn shows(&self, r: Room, hash: EntryHash, row: &lalia_core::sync::Record) -> bool {
        let id = MessageRef {
            device: row.signer,
            event_id: row.event.unwrap(),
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
                    assert_eq!(rows.len(), 1);
                    return;
                }
                Err(error) => panic!("unexpected window error {error}"),
                Ok(page) => {
                    assert!(page.has_more, "no window shows the damaged entry");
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
            let row = self.peers[usize::from(d - 1)]
                .node
                .record(room.a(), hash)
                .unwrap()
                .unwrap();
            assert_ne!(row.sequence, old.sequence);
            *self.quiet.holes.entry((d, room)).or_default() += 1;
        }
        self.removed.clear();
        self.before_relist.clear();
        self.post(i, r, totals).await;
        self.remove_writer(i, r, totals).await;
        for j in 0..self.peers.len() {
            while self.step(j).await {}
        }
        self.restore_writer(i, totals).await;
        for j in (0..self.peers.len()).filter(|&j| j != late) {
            while self.step(j).await {}
        }
        let ready =
            |h: &Self, j: usize, r: Room| h.peers[j].node.inclusion_page(r.a(), 0, 1).unwrap().1;
        assert!(SHARED.iter().any(|&r| !ready(self, late, r)));
        self.connect().await;
        for leaf in 1..self.peers.len() {
            let ends = [0, leaf];
            let mut progress = Moves::new(ends.map(|j| &self.peers[j].node));
            loop {
                progress.seen();
                if SHARED.into_iter().all(|r| {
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
                while self.step(j).await {}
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
        let receipt = p.node.leave(a, request).await.unwrap();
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
        let by = p.seed;
        let original = share::Original::attestation(envelope.clone());
        assert!(self.originals.insert((Group, hash), original).is_none());
        let event = Event::DmControl {
            audience: a,
            envelope,
        };
        for p in &mut self.peers {
            let mut progress = Moves::new([&p.node]);
            while p.node.record(a, hash).unwrap().is_none() {
                progress.changed().await;
            }
            p.model.leaver = person;
            p.model.apply(&Depart(by), Some(&event), &[], p.now);
            assert!(p.model.departed(Group, by));
        }
    }
}
