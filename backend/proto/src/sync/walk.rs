//! Ordered comparison. Effects that read the store are answered under the
//! same exclusion as the event. No read transaction survives a send.
use std::collections::{BTreeMap, VecDeque};

use super::pair::{Reason, Start};
use super::transfer::{Pending, Result, Sending, Slot, require};
use super::{Fingerprint, Head, Key, Message, Outcome, Push, Range, Receive, Set, T};
use crate::ids::DeviceId;
use crate::link::Keeper;
use crate::trust::{SyncScope, Trust};
use crate::wire::SignedEnvelope;

#[derive(Debug)]
pub enum Event {
    Frame(Message),
    Sent,
    Fingerprint(Fingerprint),
    Children([Fingerprint; 2]),
    /// Each key with the local sequence of its record.
    Keys(Vec<(Key, i64)>),
    Original(Option<SignedEnvelope>),
    Committed(Vec<Outcome>),
}

#[derive(Debug)]
pub enum Effect {
    Read,
    Send(Message),
    Fingerprint(Range),
    Children([Range; 2]),
    /// Up to T descending local keys, starting strictly before the cursor.
    Keys(Range, Option<Key>),
    Original(Key),
    Commit(Receive),
    Complete(Completion),
}

#[derive(Debug)]
pub struct Completion {
    pub scope: SyncScope,
    pub complete: bool,
    pub clean_through: Option<i64>,
    pub full_cut: Option<i64>,
    pub push: Push,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Select,
    Compare(Option<Fingerprint>),
    Children(Option<[Fingerprint; 2]>),
    Difference,
    Reply,
    Keys,
    Slots(usize),
    Page,
    Load(Key),
    Commit,
    Ack,
    Scope,
    Done,
    Sending(After),
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Select,
    Range,
    Split,
    Page,
    Records,
    Answer,
    Scope,
    Done,
    Finish,
}

/// H holds only the advertised ids and the membership slots they named.
/// L merges that same page with at most one local key page at a time.
/// Each direction has its own descending cursor. L collects the keys that
/// only H has in `wanted`, so interleaved sets still travel in full batches.
#[derive(Debug, Default)]
struct Page {
    ids: VecDeque<Key>,
    slots: BTreeMap<Key, Slot>,
    before: Option<Key>,
    local: VecDeque<(Key, i64)>,
    more: bool,
    wanted: VecDeque<Key>,
    asked: Option<Key>,
    requested: VecDeque<Key>,
    sending: Sending,
    pending: Pending,
}

#[derive(Debug)]
pub struct Walk {
    start: Start,
    local: DeviceId,
    low: bool,
    scope: SyncScope,
    phase: Phase,
    set: Set,
    stack: Vec<Range>,
    page: Page,
    complete: bool,
    own_refusal: bool,
}

impl Walk {
    pub fn begin(start: Start, keeper: &Keeper, trust: &Trust) -> Result<(Self, Effect)> {
        let id = start.binding.id;
        let local = keeper.identity().0;
        let dm = id.audience.is_direct_dm_id() || id.audience.is_group_dm_id();
        let set = if dm { Set::Membership } else { Set::Keys };
        let mut walk = Self {
            start,
            local,
            low: local < id.peer,
            scope: trust.session(id.peer, id.audience),
            phase: Phase::Select,
            set,
            stack: vec![Range::whole(set)],
            page: Page::default(),
            complete: true,
            own_refusal: false,
        };
        walk.check(trust)?;
        let first = walk.next_range()?;
        Ok((walk, first))
    }

    pub fn ranges(&self) -> &[Range] {
        &self.stack
    }

    fn check(&self, trust: &Trust) -> Result<()> {
        let id = self.start.binding.id;
        if Some(self.start.head) != Head::current(trust) {
            return Err(Reason::Restart);
        }
        let current = trust.session(id.peer, id.audience);
        if current == SyncScope::None {
            return Err(Reason::Permission);
        }
        if current < self.scope {
            return Err(Reason::Restart);
        }
        Ok(())
    }

    fn range(&self) -> Result<Range> {
        self.stack.last().copied().ok_or(Reason::Protocol)
    }

    fn send(&mut self, message: Message, after: After) -> Effect {
        self.phase = Phase::Sending(after);
        Effect::Send(message)
    }

    fn read(&mut self, phase: Phase) -> Effect {
        self.phase = phase;
        Effect::Read
    }

    fn next_range(&mut self) -> Result<Effect> {
        if self.stack.is_empty() {
            match self.set {
                Set::Membership => {
                    return Ok(if self.low {
                        self.send(Message::Scope(self.scope), After::Scope)
                    } else {
                        self.read(Phase::Scope)
                    });
                }
                Set::Keys => {
                    self.set = Set::Entries;
                    self.stack.push(Range::whole(self.set));
                }
                Set::Entries => return Ok(self.done()),
            }
        }
        if self.low {
            self.phase = Phase::Compare(None);
            Ok(Effect::Fingerprint(self.range()?))
        } else {
            Ok(self.read(Phase::Select))
        }
    }

    fn negotiated(&mut self) -> Result<Effect> {
        match self.scope {
            SyncScope::None => Err(Reason::Permission),
            SyncScope::Controls => Ok(self.done()),
            SyncScope::Full => {
                self.set = Set::Keys;
                self.stack.push(Range::whole(self.set));
                self.next_range()
            }
        }
    }

    fn done(&mut self) -> Effect {
        if self.low {
            self.send(
                Message::Done {
                    complete: self.complete,
                },
                After::Done,
            )
        } else {
            self.read(Phase::Done)
        }
    }

    fn finish(&mut self, trust: &Trust) -> Result<Effect> {
        require(
            self.stack.is_empty() && self.page.pending.empty() && self.page.requested.is_empty(),
        )?;
        self.phase = Phase::Finished;
        let id = self.start.binding.id;
        let full = self.scope == SyncScope::Full;
        let reader = trust.rights(id.peer, id.audience).reads;
        Ok(Effect::Complete(Completion {
            scope: self.scope,
            complete: self.complete,
            clean_through: (full && self.complete).then_some(self.start.observed),
            full_cut: (full && reader && !self.own_refusal).then_some(self.start.cut),
            push: Push::new(self.start, self.scope),
        }))
    }

    fn split(&mut self, mask: [bool; 2]) -> Result<()> {
        let children = self.range()?.split().ok_or(Reason::Protocol)?;
        self.stack.pop();
        for (r, take) in children.into_iter().zip(mask) {
            if take {
                self.stack.push(r);
            }
        }
        Ok(())
    }

    fn compare(&mut self, fp: Fingerprint) -> Result<Effect> {
        let Phase::Compare(peer) = self.phase else {
            return Err(Reason::Local);
        };
        let r = self.range()?;
        let Some(other) = peer else {
            return Ok(self.send(Message::Select(r, fp), After::Select));
        };
        if fp == other {
            self.stack.pop();
            return Ok(self.send(Message::Equal, After::Range));
        }
        if usize::try_from(fp.count).is_ok_and(|n| n <= T) {
            self.phase = Phase::Keys;
            Ok(Effect::Keys(r, None))
        } else {
            self.phase = Phase::Children(None);
            Ok(Effect::Children(r.split().ok_or(Reason::Local)?))
        }
    }

    fn children(&mut self, fp: [Fingerprint; 2]) -> Result<Effect> {
        let Phase::Children(peer) = self.phase else {
            return Err(Reason::Local);
        };
        if let Some(other) = peer {
            let mask = [fp[0] != other[0], fp[1] != other[1]];
            self.split(mask)?;
            Ok(self.send(Message::Difference(mask), After::Range))
        } else {
            Ok(self.send(Message::Split(fp), After::Split))
        }
    }

    fn validate_keys(&self, keys: &[Key], before: Option<Key>) -> Result<()> {
        let range = self.range()?;
        require(
            keys.len() <= T
                && keys.iter().all(|&k| range.contains(k))
                && keys.windows(2).all(|w| w[0] > w[1])
                && before
                    .zip(keys.first())
                    .is_none_or(|(before, &key)| key < before),
        )
    }

    /// The walk compares wraps before entries, but a command can save both
    /// in between. Its entry must not overtake its wraps, so all records
    /// after the cut are left to push, which sends in the order of sequence.
    /// Membership decides the scope of the session and stays current.
    fn through(&self) -> i64 {
        if self.set == Set::Membership {
            i64::MAX
        } else {
            self.start.cut
        }
    }

    fn keys(&mut self, rows: Vec<(Key, i64)>) -> Result<Effect> {
        let keys: Vec<_> = rows.iter().map(|&(key, _)| key).collect();
        if self.phase != Phase::Keys || self.validate_keys(&keys, self.page.before).is_err() {
            return Err(Reason::Local);
        }
        if self.low {
            // The length of the read, not of what may be sent, tells
            // whether older keys follow.
            self.page.more = rows.len() == T;
            self.page.local = rows.into();
            self.merge()
        } else {
            let through = self.through();
            let due = rows.into_iter().filter(|&(_, seq)| seq <= through);
            self.page.ids = due.map(|(key, _)| key).collect();
            self.advertise(0)
        }
    }

    fn advertise(&mut self, index: usize) -> Result<Effect> {
        if self.set == Set::Membership
            && let Some(&key) = self.page.ids.get(index)
        {
            self.phase = Phase::Slots(index);
            return Ok(Effect::Original(key));
        }
        let keys = self.page.ids.iter().copied().collect();
        Ok(self.send(Message::Ids(keys), After::Page))
    }

    fn original(&mut self, trust: &Trust, env: Option<SignedEnvelope>) -> Result<Effect> {
        let env = env.ok_or(Reason::Restart)?;
        match self.phase {
            Phase::Slots(i) => {
                let key = self.page.ids[i];
                let slot = Slot::read(trust, self.start.binding.id.audience, key, &env)?;
                self.page.slots.insert(key, slot);
                self.advertise(i + 1)
            }
            Phase::Load(key) => {
                if !self.page.sending.add(self.set, key, &env)? {
                    return self.send_batch();
                }
                if self.low {
                    self.page.local.pop_front();
                    self.page.before = Some(key);
                } else {
                    self.page.requested.pop_front();
                }
                if self.set == Set::Membership {
                    return self.send_batch();
                }
                if self.low {
                    self.merge()
                } else {
                    self.answer(trust)
                }
            }
            Phase::Select
            | Phase::Compare(_)
            | Phase::Children(_)
            | Phase::Difference
            | Phase::Reply
            | Phase::Keys
            | Phase::Page
            | Phase::Commit
            | Phase::Ack
            | Phase::Scope
            | Phase::Done
            | Phase::Sending(_)
            | Phase::Finished => Err(Reason::Local),
        }
    }

    fn send_batch(&mut self) -> Result<Effect> {
        let msg = self.page.sending.take(&mut self.page.pending)?;
        Ok(self.send(msg, After::Records))
    }

    fn load(&mut self, key: Key) -> Effect {
        self.phase = Phase::Load(key);
        Effect::Original(key)
    }

    fn merge(&mut self) -> Result<Effect> {
        let range = self.range()?;
        let through = self.through();
        loop {
            let page = &mut self.page;
            let (local, sequence) = page.local.front().copied().unzip();
            let remote = page.ids.front().copied();
            if local.is_some() && local == remote {
                page.local.pop_front();
                page.ids.pop_front();
                page.before = local;
                continue;
            }
            if local.is_none() && page.more {
                self.phase = Phase::Keys;
                return Ok(Effect::Keys(range, page.before));
            }
            if let Some(key) = local
                && local > remote
            {
                if sequence > Some(through) {
                    page.local.pop_front();
                    page.before = local;
                    continue;
                }
                return Ok(self.load(key));
            }
            if let Some(key) = remote {
                page.ids.pop_front();
                page.before = remote;
                page.wanted.push_back(key);
                // A membership record can change what is wanted next.
                if self.set != Set::Membership {
                    continue;
                }
            }
            if !page.sending.empty() {
                return self.send_batch();
            }
            if !page.wanted.is_empty() {
                page.requested = std::mem::take(&mut page.wanted);
                let keys = page.requested.iter().copied().collect();
                return Ok(self.send(Message::Request(keys), After::Page));
            }
            self.page = Page::default();
            self.stack.pop();
            return Ok(self.send(Message::End(range), After::Range));
        }
    }

    fn answer(&mut self, trust: &Trust) -> Result<Effect> {
        let Some(&key) = self.page.requested.front() else {
            if !self.page.sending.empty() {
                return self.send_batch();
            }
            return Ok(self.read(Phase::Page));
        };
        if self.set == Set::Membership {
            let slot = self.page.slots.get(&key).ok_or(Reason::Local)?;
            let winner = slot
                .winner(trust, self.start.binding.id.audience)
                .ok_or(Reason::Restart)?;
            if winner < key.id() {
                self.page.requested.pop_front();
                return Ok(self.send(Message::Superseded(key.id()), After::Answer));
            }
            if winner != key.id() {
                return Err(Reason::Restart);
            }
        }
        Ok(self.load(key))
    }

    fn advance_page(&mut self, trust: &Trust) -> Result<Effect> {
        if self.low {
            if self.page.requested.is_empty() {
                // Either side may have replaced a cached membership key
                // while this round was on the wire. Seek past the settled
                // prefix again, leaving new keys above it to push.
                if self.set == Set::Membership && !self.page.local.is_empty() {
                    self.page.local.clear();
                    self.page.more = true;
                }
                self.merge()
            } else {
                Ok(self.read(Phase::Page))
            }
        } else {
            self.answer(trust)
        }
    }

    fn sent(&mut self, trust: &Trust) -> Result<Effect> {
        let Phase::Sending(after) = self.phase else {
            return Err(Reason::Local);
        };
        match after {
            After::Select => Ok(self.read(Phase::Reply)),
            After::Range => self.next_range(),
            After::Split => Ok(self.read(Phase::Difference)),
            After::Page => Ok(self.read(Phase::Page)),
            After::Records => Ok(self.read(Phase::Ack)),
            After::Answer => self.advance_page(trust),
            After::Scope => {
                if self.low {
                    Ok(self.read(Phase::Scope))
                } else {
                    self.negotiated()
                }
            }
            After::Done => Ok(self.read(Phase::Done)),
            After::Finish => self.finish(trust),
        }
    }

    fn message(&mut self, trust: &Trust, msg: Message) -> Result<Effect> {
        match msg {
            Message::Open(_) => Err(Reason::Protocol),
            Message::Select(r, fp) => {
                require(self.phase == Phase::Select && !self.low && r == self.range()?)?;
                self.phase = Phase::Compare(Some(fp));
                Ok(Effect::Fingerprint(r))
            }
            Message::Equal => {
                require(self.phase == Phase::Reply)?;
                self.stack.pop();
                self.next_range()
            }
            Message::Split(fp) => {
                require(self.phase == Phase::Reply)?;
                self.phase = Phase::Children(Some(fp));
                Ok(Effect::Children(
                    self.range()?.split().ok_or(Reason::Protocol)?,
                ))
            }
            Message::Difference(mask) => {
                require(self.phase == Phase::Difference)?;
                self.split(mask)?;
                self.next_range()
            }
            Message::Ids(keys) => {
                require(self.phase == Phase::Reply)?;
                self.validate_keys(&keys, None)?;
                self.page.ids = keys.into();
                self.page.more = true;
                self.merge()
            }
            Message::Request(keys) => {
                require(self.phase == Phase::Page && !self.low && !keys.is_empty())?;
                self.validate_keys(&keys, self.page.asked)?;
                require(keys.iter().all(|k| self.page.ids.contains(k)))?;
                self.page.asked = keys.last().copied();
                self.page.requested = keys.into();
                self.answer(trust)
            }
            Message::Superseded(id) => {
                require(
                    self.phase == Phase::Page
                        && self.low
                        && self.set == Set::Membership
                        && self.page.requested.front() == Some(&Key::Id(id)),
                )?;
                self.page.requested.pop_front();
                self.advance_page(trust)
            }
            Message::Records(batch) => {
                require(self.phase == Phase::Page)?;
                let receive =
                    self.page
                        .pending
                        .receive(trust, self.start.binding.id, self.scope, batch)?;
                let items = self.page.pending.items();
                require(items.iter().all(|i| i.set == self.set))?;
                let keys: Vec<_> = items.iter().map(|i| i.key).collect();
                if self.low {
                    require(self.page.requested.iter().take(keys.len()).eq(keys.iter()))?;
                } else {
                    self.validate_keys(&keys, self.page.before)?;
                    require(keys.iter().all(|k| !self.page.ids.contains(k)))?;
                }
                self.phase = Phase::Commit;
                Ok(Effect::Commit(receive))
            }
            Message::Ack(acks) => {
                require(self.phase == Phase::Ack)?;
                let items = self.page.pending.settle(&acks)?;
                for (item, ack) in items.iter().zip(acks) {
                    if ack.outcome == Outcome::RefusedCap {
                        self.complete = false;
                        self.own_refusal |= item.signer == self.local;
                    }
                }
                self.advance_page(trust)
            }
            Message::End(r) => {
                require(
                    self.phase == Phase::Page
                        && !self.low
                        && r == self.range()?
                        && self.page.requested.is_empty()
                        && self.page.pending.empty(),
                )?;
                self.stack.pop();
                self.page = Page::default();
                self.next_range()
            }
            Message::Scope(scope) => {
                require(self.phase == Phase::Scope && scope != SyncScope::None)?;
                let local = self.scope;
                self.scope = scope.min(local);
                if self.low {
                    self.negotiated()
                } else {
                    Ok(self.send(Message::Scope(local), After::Scope))
                }
            }
            Message::Done { complete } => {
                require(self.phase == Phase::Done)?;
                let local = self.complete;
                self.complete &= complete;
                if self.low {
                    self.finish(trust)
                } else {
                    Ok(self.send(Message::Done { complete: local }, After::Finish))
                }
            }
        }
    }

    /// On error reset this stream. If a membership commit changes presence
    /// or availability route the own trigger instead of Committed.
    pub fn step(&mut self, trust: &Trust, event: Event) -> Result<Effect> {
        self.check(trust)?;
        match event {
            Event::Frame(msg) => self.message(trust, msg),
            Event::Sent => self.sent(trust),
            Event::Fingerprint(fp) => self.compare(fp),
            Event::Children(fp) => self.children(fp),
            Event::Keys(keys) => self.keys(keys),
            Event::Original(env) => self.original(trust, env),
            Event::Committed(outcomes) => {
                if self.phase != Phase::Commit {
                    return Err(Reason::Local);
                }
                if self.low {
                    self.page.requested.drain(..self.page.pending.items().len());
                } else {
                    self.page.before = self.page.pending.items().last().map(|i| i.key);
                }
                let acks = self.page.pending.committed(&outcomes)?;
                self.complete &= !outcomes.contains(&Outcome::RefusedCap);
                Ok(self.send(Message::Ack(acks), After::Answer))
            }
        }
    }
}
