//! Reference for local entry numbers. Keep the complete input tape, including
//! overwritten versions. The store can only afford to keep the winners.
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_STAMP: i64 = 253_402_300_799_999;

pub const DAY: i64 = 24 * 60 * 60 * 1000;

// The start of the year 3000. No device signs a later reading of its clock.
pub const CEILING: i64 = 32_503_680_000_000;

#[derive(Clone, Copy, Debug)]
pub enum Rule {
    Import(i64),
    Follow(Option<i64>),
    Beat(Option<i64>),
}

pub fn reading(now: i64) -> i64 {
    if now > CEILING { CEILING } else { now }
}

// The highest place that a new item follows. One that lies a day or more
// ahead counts as if it was not there.
pub fn top(now: i64, places: impl IntoIterator<Item = i64>) -> Option<i64> {
    let limit = reading(now).saturating_add(DAY);
    places.into_iter().filter(|&p| p < limit).max()
}

// An import has its own time, at most now. A new item goes above the
// highest place that it follows. A replacement must beat the latest signed
// time that it competes with.
pub fn stamp(now: i64, rule: Rule) -> Option<i64> {
    let now = reading(now);
    let time = match rule {
        Rule::Import(requested) if requested < now => requested,
        Rule::Follow(Some(top)) if top >= now => top.saturating_add(1).min(MAX_STAMP),
        Rule::Beat(Some(MAX_STAMP..)) => return None,
        Rule::Beat(Some(previous)) if previous >= now => previous + 1,
        Rule::Import(_) | Rule::Follow(_) | Rule::Beat(_) => now,
    };
    (time <= MAX_STAMP).then_some(time)
}

// T3. Use the input's original fields, including the widths that would
// be lost by converting a malformed identifier to a fixed-size type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadKind {
    Known,
    /// It says nothing about any item, and nobody is told.
    Unknown,
    /// Only a later version can show it.
    Newer,
    Malformed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Global,
    Damage { place: i64, nr: i64 },
    Departure,
    Unassigned,
    Assigned,
}

#[derive(Clone, Copy)]
pub struct RowShape {
    pub chat: usize,
    pub nr: i64,
    pub device: usize,
    pub event: usize,
    pub mark: i64,
    pub author: bool,
    pub signed: Option<i64>,
    pub payload: PayloadKind,
}

impl RowShape {
    pub fn classify(self) -> Class {
        if self.chat != 32 || self.nr <= 0 {
            return Class::Global;
        }
        let damage = Class::Damage {
            // Without a time in the body only a public hour could place it.
            // These stores have none.
            place: self.signed.unwrap_or(0),
            nr: self.nr,
        };
        if self.device != 32 || self.event != 16 {
            return damage;
        }
        match self.mark {
            1 => Class::Departure,
            0 if self.author => match self.payload {
                PayloadKind::Malformed | PayloadKind::Newer => damage,
                PayloadKind::Unknown => Class::Unassigned,
                PayloadKind::Known => Class::Assigned,
            },
            _ => damage,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Who {
    Anyone,
    Creator,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Aim<K> {
    Create(K),
    On(K, Who),
    Slot(K),
}

// T4. K includes chat and feature. An On key is always scoped to its
// own feature, even if a sibling feature has identical key bytes.
// A missing same-feature Create may arrive later: re-evaluate the whole
// set every time. Local revisions and arrival order play no part here.
// `alone` = the feature shows an item also without its Create. Nobody can
// then say who the creator is, so what only they may do still waits.
pub fn ordered<K: Ord, I: Ord, A: Ord, V>(
    facts: BTreeMap<(i64, I), (Aim<K>, A, V)>,
    alone: bool,
) -> impl Iterator<Item = V> {
    let mut creators = BTreeMap::new();
    let mut creates = vec![];
    let mut changes = vec![];
    let mut slots = BTreeMap::new();
    for (order, (aim, author, value)) in facts {
        match aim {
            Aim::Create(k) => {
                assert!(creators.insert(k, author).is_none(), "duplicate Create");
                creates.push(value);
            }
            Aim::On(k, who) => changes.push((order, k, who, author, value)),
            Aim::Slot(k) => {
                slots.insert((k, author), (order, value));
            }
        }
    }
    let mut selected: BTreeMap<_, _> = slots.into_values().collect();
    for (order, k, who, author, value) in changes {
        let allowed = match creators.get(&k) {
            Some(creator) => who == Who::Anyone || *creator == author,
            None => alone && who == Who::Anyone,
        };
        if allowed {
            selected.insert(order, value);
        }
    }
    creates.into_iter().chain(selected.into_values())
}

// T1 v2: two credits per original membership. An unwalked survivor
// owes both; a classified membership can owe only its key settlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub cap: u64,
    pub next: u64,
    pub total: u64,
    pub held: u64,
}

impl Run {
    pub fn start(numbers: impl Iterator<Item = u64>) -> Self {
        let (cap, total) = numbers.fold((0, 0), |(cap, total), n| (cap.max(n), total + 1));
        Self {
            cap,
            next: 1,
            total: 2 * total,
            held: 0,
        }
    }

    pub fn progress(&self, numbers: impl Iterator<Item = u64>) -> (u64, u64) {
        let pending = self.pending(numbers).count();
        (
            self.total - 2 * u64::try_from(pending).unwrap() - self.held,
            self.total,
        )
    }

    fn pending(&self, numbers: impl Iterator<Item = u64>) -> impl Iterator<Item = u64> {
        numbers.filter(|&n| (self.next..=self.cap).contains(&n))
    }

    pub fn page(&self, numbers: impl Iterator<Item = u64>, size: usize) -> (usize, Option<Self>) {
        assert!(size > 0);
        let mut pending: Vec<_> = self.pending(numbers).collect();
        pending.sort_unstable();
        // Even at done == total, a full page leaves a durable cursor.
        // Only a short page establishes that classification has ended.
        let more = (pending.len() >= size).then(|| Self {
            next: pending[size - 1] + 1,
            ..*self
        });
        (size.min(pending.len()), more)
    }
}

// T1/P2: the cursor is durable. Failure streaks, deadlines and fairness
// counters belong to this open session. The clock is in milliseconds.
pub struct Worker<C> {
    pub runs: BTreeMap<C, Run>,
    pub denied: BTreeSet<C>,
    pub due: BTreeMap<C, u64>,
    pub selected: Option<C>,
    pub personal: Option<C>,
    superseded: BTreeMap<C, u64>,
    pub now: u64,
    failures: BTreeMap<C, u32>,
    bypassed: BTreeMap<C, BTreeSet<C>>,
}

impl<C: Ord + Copy> Default for Worker<C> {
    fn default() -> Self {
        Self {
            runs: BTreeMap::new(),
            denied: BTreeSet::new(),
            due: BTreeMap::new(),
            selected: None,
            personal: None,
            superseded: BTreeMap::new(),
            now: 0,
            failures: BTreeMap::new(),
            bypassed: BTreeMap::new(),
        }
    }
}

impl<C: Ord + Copy> Worker<C> {
    pub fn runnable(&self) -> BTreeSet<C> {
        self.runs
            .keys()
            .copied()
            .filter(|c| !self.denied.contains(c) && !self.due.contains_key(c))
            .collect()
    }
    pub fn reopen(&mut self) {
        self.selected = None;
        self.due.clear();
        self.superseded.clear();
        self.failures.clear();
        self.bypassed.clear();
    }
    pub fn access(&mut self, chat: C, readable: bool) {
        if readable {
            assert!(self.denied.remove(&chat));
        } else {
            assert!(self.denied.insert(chat));
        }
        self.due.remove(&chat);
        self.bypassed.remove(&chat);
    }
    pub fn elapse(&mut self, delta: u64) {
        self.now += delta;
    }
    pub fn begin(&mut self, chat: C, run: Run) {
        self.runs.insert(chat, run);
        if let Some(deadline) = self.due.remove(&chat) {
            self.superseded.insert(chat, deadline);
        }
        self.failures.remove(&chat);
        self.bypassed.remove(&chat);
    }
    pub fn dispatch(&mut self) -> Vec<C> {
        self.due.retain(|_, t| *t > self.now);
        self.superseded
            .extract_if(.., |_, deadline| *deadline <= self.now)
            .map(|(chat, _)| chat)
            .collect()
    }
    pub fn turn(&mut self, chat: C, failed: bool) {
        let ready = self.runnable();
        assert!(
            ready.contains(&chat),
            "P5: internal turn outside readable PREPARING"
        );
        self.bypassed.remove(&chat);
        if let Some(priority) = self
            .selected
            .into_iter()
            .chain(self.personal)
            .find(|c| ready.contains(c))
        {
            assert!(
                priority == chat,
                "P2: selected chat, then Personal, before siblings"
            );
        } else {
            for other in ready.into_iter().filter(|&other| other != chat) {
                assert!(
                    self.bypassed.entry(other).or_default().insert(chat),
                    "P2: a chat ran twice while another waited"
                );
            }
        }
        if failed {
            let streak = self.failures.entry(chat).or_default();
            let delay = (1000_u64 << (*streak).min(6)).min(60_000);
            self.due.insert(chat, self.now + delay);
            *streak += 1;
        } else {
            self.failures.remove(&chat);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry<E, K, V> {
    pub id: E,
    pub item: Option<K>,
    pub value: V,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Membership {
    pub first: u64,
    pub nr: u64,
    pub present: bool,
}

pub struct History<E, K, V>(Vec<Option<Entry<E, K, V>>>);

impl<E: Ord, K: Ord, V: Eq> Default for History<E, K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: Ord, K: Ord, V: Eq> History<E, K, V> {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    // A scale fixture can establish uniqueness in one pass instead of
    // looking backwards for a replacement on every append.
    pub fn distinct(entries: impl Iterator<Item = Entry<E, K, V>>) -> Self {
        Self::numbered((1..).zip(entries))
    }

    // The entries that remain, in the order of their local numbers.
    pub fn numbered(entries: impl Iterator<Item = (u64, Entry<E, K, V>)>) -> Self {
        let mut history = Self::new();
        let mut n = 0;
        for (nr, entry) in entries {
            assert!(nr > history.nr());
            history
                .0
                .resize_with(usize::try_from(nr - 1).unwrap(), || None);
            history.0.push(Some(entry));
            n += 1;
        }
        assert_eq!(history.winners().len(), n);
        history
    }

    /// The store keeps only the version of an entry that won. This is one that
    /// stood there before, under its own number.
    pub fn earlier(&mut self, nr: u64, old: Entry<E, K, V>) {
        assert!(nr < self.live_numbers()[&old.id]);
        let slot = &mut self.0[usize::try_from(nr - 1).unwrap()];
        assert!(slot.replace(old).is_none());
    }

    pub fn nr(&self) -> u64 {
        self.0.len().try_into().unwrap()
    }

    // Replaying a prefix preserves every original number, including gaps
    // belonging to other items and intermediate departures.
    pub fn prefix(&self, n: u64) -> Self
    where
        E: Clone,
        K: Clone,
        V: Clone,
    {
        Self(self.0[..usize::try_from(n).unwrap()].to_vec())
    }

    // The same for a device that keeps only the version that won. What was
    // replaced after `n` is still in an earlier reading.
    pub fn prefix_with(&self, n: u64, earlier: &Self) -> Self
    where
        E: Clone,
        K: Clone,
        V: Clone,
    {
        let mut then = self.prefix(n);
        for (now, old) in then.0.iter_mut().zip(&earlier.0) {
            if now.is_none() {
                now.clone_from(old);
            }
        }
        then
    }

    // A feature sees only its own events, at their original store-wide
    // numbers. Omitted audiences leave gaps even in historical prefixes.
    pub fn excluding(&self, skip: impl Fn(&E) -> bool) -> Self
    where
        E: Clone,
        K: Clone,
        V: Clone,
    {
        Self(
            self.0
                .iter()
                .map(|e| e.as_ref().filter(|e| !skip(&e.id)).cloned())
                .collect(),
        )
    }

    fn trusted(&self) -> impl Iterator<Item = (u64, &Entry<E, K, V>)> {
        (1..)
            .zip(&self.0)
            .filter_map(|(n, e)| Some((n, e.as_ref()?)))
    }

    // T3: an unrouteable row leaves a hole. Never reuse its local number.
    pub fn lose_location(&mut self, id: &E) -> u64 {
        let nr = self.live_numbers()[id];
        let row = self.0[usize::try_from(nr - 1).unwrap()].take().unwrap();
        assert!(row.item.is_none() && !self.winners().contains_key(id));
        nr
    }

    // Ordinary traces reuse identical wire bytes for a repeated fact.
    pub fn accept(&mut self, entry: Entry<E, K, V>)
    where
        E: Clone,
        V: Clone,
    {
        if self.winner(&entry.id) != Some(&entry) {
            self.replace(entry);
        }
    }

    // A distinct winning envelope can have exactly the old plaintext.
    pub fn replace(&mut self, entry: Entry<E, K, V>)
    where
        E: Clone,
        V: Clone,
    {
        // The departure and new winner commit together, but the old
        // item's revision names the prefix ending at the departure.
        if let Some(old) = self.winner(&entry.id)
            && old.item.is_some()
            && old.item != entry.item
        {
            self.0.push(Some(Entry {
                id: old.id.clone(),
                item: None,
                value: old.value.clone(),
            }));
        }
        self.0.push(Some(entry));
    }

    pub fn winner(&self, id: &E) -> Option<&Entry<E, K, V>> {
        self.0.iter().rev().flatten().find(|e| &e.id == id)
    }

    pub fn winners(&self) -> BTreeMap<&E, &Entry<E, K, V>> {
        self.trusted().map(|(_, e)| (&e.id, e)).collect()
    }

    pub fn live_numbers(&self) -> BTreeMap<&E, u64> {
        self.trusted().map(|(nr, e)| (&e.id, nr)).collect()
    }

    // The live copy (including opaque entries) and each surviving departure
    // occupy one position apiece. Entries for other chats leave gaps.
    pub fn numbers(&self) -> impl Iterator<Item = (&E, u64)> {
        self.live_numbers().into_iter().chain(
            self.memberships()
                .into_iter()
                .filter_map(|((id, _), m)| (!m.present).then_some((id, m.nr))),
        )
    }

    // A subsequent move between unrelated items must not refresh an old mark.
    pub fn memberships(&self) -> BTreeMap<(&E, &K), Membership> {
        let mut rows = BTreeMap::new();
        let mut prior = BTreeMap::new();
        for (nr, e) in self.trusted() {
            let new = e.item.as_ref();
            let old = prior.insert(&e.id, new).flatten();
            if let Some(item) = new.or(old) {
                let row = rows.entry((&e.id, item)).or_insert(Membership {
                    first: nr,
                    nr,
                    present: true,
                });
                row.nr = nr;
                row.present = new == Some(item);
            }
        }
        rows
    }

    pub fn changed(&self, item: &K) -> Option<u64> {
        self.memberships()
            .into_iter()
            .filter_map(|((_, k), row)| (item == k).then_some(row.nr))
            .max()
    }

    /// Whether an entry of this item had another version at `at`.
    pub fn is_gone(&self, item: &K, at: u64) -> bool {
        at <= self.nr() && self.base(item, at).is_none()
    }

    /// What is left of the first `n` numbers without the entries that another
    /// version has replaced since.
    pub fn left(&self, n: u64) -> Self
    where
        E: Clone,
        K: Clone,
        V: Clone,
    {
        let live = self.live_numbers();
        self.prefix(n).excluding(|id| live.get(id) > Some(&n))
    }

    /// The entries that another version has replaced: their items and numbers.
    pub fn replaced(&self) -> impl Iterator<Item = (&K, u64)> {
        let live = self.live_numbers();
        self.trusted()
            .filter(move |(nr, e)| live[&e.id] != *nr)
            .filter_map(|(nr, e)| Some((e.item.as_ref()?, nr)))
    }

    // Replay the original prefix. Reject it if any entry that had already
    // belonged to this item changed its membership or value afterwards.
    // This also covers a mark being overwritten on re-entry. No marks, first
    // numbers, or current projection participate in reconstructing the base.
    pub fn base(&self, item: &K, at: u64) -> Option<BTreeMap<&E, &V>> {
        if at > self.nr() {
            return None;
        }
        let mut prior = BTreeMap::new();
        for (nr, e) in self.trusted() {
            let here = e.item.as_ref() == Some(item);
            if nr <= at {
                if here {
                    prior.insert(&e.id, Some(&e.value));
                } else if let Some(slot) = prior.get_mut(&e.id) {
                    *slot = None;
                }
            } else if let Some(old) = prior.get(&e.id)
                && (here || old.is_some())
            {
                return None;
            }
        }
        Some(
            prior
                .into_iter()
                .filter_map(|(id, v)| Some((id, v?)))
                .collect(),
        )
    }
}

// Freeze the original view's fingerprint alongside its local number.
pub type Base = (u64, [u8; 32]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Answer {
    Write,
    Retry,
    Refuse(Refusal),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Conflict,
    Denied,
    Preparing,
    Missing,
    Future,
    BaseGone,
    Fingerprint,
    Deleted,
    NotCreator,
    NotABridge,
    // A rule of one feature, by name.
    Feature(&'static str),
    Reaction,
    Save,
    StampOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    New,
    // Its current winner, if any, must be known.
    Slot,
    Missing,
    Item { creator: bool, deleted: bool },
}

// All fields come from the input tape at this point in the serial order.
// Feature generators specify their rules; they don't assign the answer.
pub struct Conditions {
    pub readable: bool,
    pub ready: bool,
    pub target: Target,
    pub creator_only: bool,
    pub allow_deleted: bool,
    pub highest: u64,
    pub write_error: Option<Refusal>,
}

// K includes feature and chat. Drafts omit the operation; saved actions
// omit the item. Compare literal requests, excluding the clock.
type SavedRequest<K, R> = (K, Option<Base>, R);
type SavedAction<K, C, O, A, R> = ((C, O, A), SavedRequest<K, R>);
pub struct Actions<K, C, O, A, R> {
    sent: BTreeMap<(C, O, A), SavedRequest<K, R>>,
    // Entries whose saved answer was lost. Their ids name the content.
    unanswered: Vec<SavedAction<K, C, O, A, R>>,
}

impl<K, C, O, A, R> Default for Actions<K, C, O, A, R> {
    fn default() -> Self {
        Self {
            sent: BTreeMap::new(),
            unanswered: Vec::new(),
        }
    }
}
// Apply a Write to the trace's event identities and full checkpoints.
// Replies consume the parent's draft, not the new item's.
pub fn commit<K: Ord, C: Ord, O: Ord, A: Ord + Clone, R, D>(
    sent: &mut BTreeMap<(C, O, A), R>,
    drafts: &mut BTreeMap<(K, A), D>,
    scope: K,
    action: (C, O, A),
    record: R,
) -> Option<D> {
    let draft = drafts.remove(&(scope, action.2.clone()));
    assert!(sent.insert(action, record).is_none(), "duplicate write");
    draft
}

impl<K: Eq, C: Ord, O: Ord, A: Ord, R: Eq> Actions<K, C, O, A, R> {
    // An older copy of the store got its own entries back from a peer.
    pub fn restore(&mut self) {
        self.unanswered.extend(std::mem::take(&mut self.sent));
    }
    pub fn command(
        &mut self,
        item: K,
        action: (C, O, A),
        base: Option<Base>,
        content: R,
        read_base: impl FnOnce(u64) -> Option<[u8; 32]>,
        conditions: Conditions,
    ) -> Answer {
        if let Some(previous) = self.sent.get(&action) {
            return if previous == &(item, base, content) {
                Answer::Retry
            } else {
                Answer::Refuse(Refusal::Conflict)
            };
        }
        let request = (item, base, content);
        if self
            .unanswered
            .iter()
            .any(|(a, r)| *a == action && *r == request)
        {
            return Answer::Retry;
        }
        let (item, base, content) = request;
        if !conditions.readable {
            return Answer::Refuse(Refusal::Denied);
        }
        if conditions.target != Target::New && !conditions.ready {
            return Answer::Refuse(Refusal::Preparing);
        }
        if conditions.target == Target::Missing {
            return Answer::Refuse(Refusal::Missing);
        }
        if let Some((n, original)) = &base {
            if *n > conditions.highest {
                return Answer::Refuse(Refusal::Future);
            }
            let Some(fingerprint) = read_base(*n) else {
                return Answer::Refuse(Refusal::BaseGone);
            };
            if fingerprint != *original {
                return Answer::Refuse(Refusal::Fingerprint);
            }
        }
        if let Target::Item { creator, deleted } = conditions.target {
            if deleted && !conditions.allow_deleted {
                return Answer::Refuse(Refusal::Deleted);
            }
            if !creator && conditions.creator_only {
                return Answer::Refuse(Refusal::NotCreator);
            }
        }
        if let Some(reason) = conditions.write_error {
            return Answer::Refuse(reason);
        }
        self.sent.insert(action, (item, base, content));
        Answer::Write
    }
}
