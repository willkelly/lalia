//! The same record checks and ordered outcomes apply to the walk and
//! live pushes. Only membership may be Superseded, and never refused.
use std::collections::BTreeSet;

use super::{
    Ack, Key, Message, Outcome, RecordBatch, Session, Set, T,
    pair::{Reason, Start},
};
use crate::ids::{AudienceId, DeviceId, EntryHash, MemberId};
use crate::link::Keeper;
use crate::seal::entry_envelope_hash;
use crate::sync_gate::DOMAIN_ENTRY;
use crate::trust::{Control, SyncScope, Trust};
use crate::wire::SignedEnvelope;

pub(super) type Result<T> = std::result::Result<T, Reason>;

pub(super) fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Reason::Protocol) }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    signer: DeviceId,
    person: Option<MemberId>,
}

impl Slot {
    pub(super) fn read(
        trust: &Trust,
        a: AudienceId,
        key: Key,
        env: &SignedEnvelope,
    ) -> Result<Self> {
        let record = trust.control(a, env).map_err(|_| Reason::Local)?;
        if key != Key::Id(record.id()) {
            return Err(Reason::Local);
        }
        let person = match record.body() {
            Control::Attestation => None,
            Control::Left(left) => Some(left.person),
            Control::Wrap(_) | Control::Seal(_) => return Err(Reason::Local),
        };
        Ok(Self {
            signer: record.signer(),
            person,
        })
    }

    pub(super) fn winner(self, trust: &Trust, a: AudienceId) -> Option<EntryHash> {
        trust.membership_winner(a, self.signer, self.person)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Item {
    pub set: Set,
    pub key: Key,
    pub signer: DeviceId,
}

impl Item {
    fn verify(trust: &Trust, a: AudienceId, env: &SignedEnvelope) -> Result<Self> {
        let (set, key) = if env.domain == DOMAIN_ENTRY {
            let e = trust.entry(a, env).map_err(|_| Reason::Protocol)?;
            (Set::Entries, Key::Entry(e.hour(), e.id()))
        } else {
            let c = trust.control(a, env).map_err(|_| Reason::Protocol)?;
            let set = match c.body() {
                Control::Attestation | Control::Left(_) => Set::Membership,
                Control::Wrap(_) | Control::Seal(_) => Set::Keys,
            };
            (set, Key::Id(c.id()))
        };
        Ok(Self {
            set,
            key,
            signer: env.signer,
        })
    }

    fn permits(self, ack: &Ack) -> bool {
        self.key.id() == ack.id
            && match ack.outcome {
                Outcome::Stored => true,
                Outcome::RefusedCap => self.set != Set::Membership,
                Outcome::Superseded => self.set == Set::Membership,
            }
    }
}

/// The driver commits the entire verified frame before supplying outcomes.
#[derive(Debug)]
pub struct Receive {
    pub batch: RecordBatch,
    pub membership: bool,
}

#[derive(Debug, Default)]
pub(super) struct Pending(Vec<Item>);

impl Pending {
    pub(super) fn empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn items(&self) -> &[Item] {
        &self.0
    }

    pub(super) fn receive(
        &mut self,
        trust: &Trust,
        session: Session,
        scope: SyncScope,
        batch: RecordBatch,
    ) -> Result<Receive> {
        require(self.empty() && (1..=T).contains(&batch.records().len()))?;
        let mut ids = BTreeSet::new();
        let mut items = Vec::new();
        for env in batch.records() {
            let item = Item::verify(trust, session.audience, env)?;
            require(ids.insert(item.key.id()))?;
            if item.set == Set::Membership {
                require(batch.records().len() == 1)?;
            } else {
                require(scope == SyncScope::Full)?;
            }
            items.push(item);
        }
        let membership = items[0].set == Set::Membership;
        self.0 = items;
        Ok(Receive { batch, membership })
    }

    pub(super) fn committed(&mut self, outcomes: &[Outcome]) -> Result<Vec<Ack>> {
        if self.empty() || outcomes.len() != self.0.len() {
            return Err(Reason::Local);
        }
        let mut acks = Vec::new();
        for (item, &outcome) in self.0.iter().zip(outcomes) {
            let ack = Ack {
                id: item.key.id(),
                outcome,
            };
            if !item.permits(&ack) {
                return Err(Reason::Local);
            }
            acks.push(ack);
        }
        self.0.clear();
        Ok(acks)
    }

    pub(super) fn settle(&mut self, acks: &[Ack]) -> Result<Vec<Item>> {
        require(
            !self.empty()
                && acks.len() == self.0.len()
                && self.0.iter().zip(acks).all(|(item, ack)| item.permits(ack)),
        )?;
        Ok(std::mem::take(&mut self.0))
    }
}

#[derive(Debug, Default)]
pub(super) struct Sending {
    batch: RecordBatch,
    pending: Pending,
}

impl Sending {
    pub(super) fn empty(&self) -> bool {
        self.pending.empty()
    }

    pub(super) fn add(&mut self, set: Set, key: Key, env: &SignedEnvelope) -> Result<bool> {
        if entry_envelope_hash(env) != key.id() || !set.contains(key) {
            return Err(Reason::Local);
        }
        if !self.empty() && (set == Set::Membership || self.pending.0[0].set == Set::Membership) {
            return Ok(false);
        }
        if !self.batch.push(env).map_err(|_| Reason::Local)? {
            return Ok(false);
        }
        if self.pending.0.iter().any(|i| i.key.id() == key.id()) {
            return Err(Reason::Local);
        }
        self.pending.0.push(Item {
            set,
            key,
            signer: env.signer,
        });
        Ok(true)
    }

    pub(super) fn take(&mut self, pending: &mut Pending) -> Result<Message> {
        if self.empty() || !pending.empty() {
            return Err(Reason::Local);
        }
        *pending = std::mem::take(&mut self.pending);
        Ok(Message::Records(std::mem::take(&mut self.batch)))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Credit {
    /// Commit only if nonempty. Recheck binding, Full and reader at commit.
    pub ids: Vec<EntryHash>,
    pub refused: bool,
}

/// One live session, with independent incoming and outgoing rounds.
/// Build a batch under the writer lock from ascending inclusion rows.
/// Feed the verbatim original only for a due row. Stop on a full frame,
/// the end of this page or a membership record; never wait for more.
#[derive(Debug)]
pub struct Push {
    session: Session,
    scope: SyncScope,
    cursor: i64,
    through: i64,
    sending: Sending,
    sent: Pending,
    received: Pending,
    answering: bool,
}

impl Push {
    pub(super) fn new(start: Start, scope: SyncScope) -> Self {
        Self {
            session: start.binding.id,
            scope,
            cursor: start.cut,
            through: start.cut,
            sending: Sending::default(),
            sent: Pending::default(),
            received: Pending::default(),
            answering: false,
        }
    }

    pub fn cursor(&self) -> i64 {
        self.cursor
    }

    pub fn ready(&self) -> bool {
        self.sent.empty() && self.received.empty() && !self.answering
    }

    pub fn due(&self, origin: Option<Session>, set: Set) -> bool {
        origin != Some(self.session) && (self.scope == SyncScope::Full || set == Set::Membership)
    }

    /// False leaves this row for the next round.
    pub fn include(
        &mut self,
        seq: i64,
        origin: Option<Session>,
        set: Set,
        key: Key,
        env: Option<&SignedEnvelope>,
    ) -> Result<bool> {
        if !self.ready() || seq <= self.through {
            return Err(Reason::Local);
        }
        if self.due(origin, set) && !self.sending.add(set, key, env.ok_or(Reason::Restart)?)? {
            return Ok(false);
        }
        self.through = seq;
        Ok(true)
    }

    /// Supply the serialized high water only at the end of the scan.
    /// Gaps include records withdrawn since the preceding page.
    pub fn flush(&mut self, end: Option<i64>) -> Result<Option<Message>> {
        if !self.ready() || end.is_some_and(|n| n < self.through) {
            return Err(Reason::Local);
        }
        if let Some(high) = end {
            self.through = high;
        }
        if self.sending.empty() {
            self.cursor = self.through;
            return Ok(None);
        }
        self.sending.take(&mut self.sent).map(Some)
    }

    pub fn receive(&mut self, trust: &Trust, batch: RecordBatch) -> Result<Receive> {
        require(!self.answering)?;
        self.received
            .receive(trust, self.session, self.scope, batch)
    }

    pub fn committed(&mut self, outcomes: &[Outcome]) -> Result<Message> {
        let acks = self.received.committed(outcomes)?;
        self.answering = true;
        Ok(Message::Ack(acks))
    }

    pub fn answered(&mut self) {
        self.answering = false;
    }

    /// If delivery credit is due the driver must commit it before using
    /// this transition. On failure discard the session and its cursor.
    pub fn acknowledge(&mut self, keeper: &Keeper, trust: &Trust, acks: &[Ack]) -> Result<Credit> {
        let items = self.sent.settle(acks)?;
        let mut ids = Vec::new();
        let reader = self.scope == SyncScope::Full
            && trust.session(self.session.peer, self.session.audience) == SyncScope::Full
            && trust.rights(self.session.peer, self.session.audience).reads;
        for (item, ack) in items.iter().zip(acks) {
            if reader
                && item.set == Set::Entries
                && item.signer == keeper.identity().0
                && ack.outcome == Outcome::Stored
            {
                ids.push(ack.id);
            }
        }
        self.cursor = self.through;
        Ok(Credit {
            ids,
            refused: acks.iter().any(|a| a.outcome == Outcome::RefusedCap),
        })
    }
}
