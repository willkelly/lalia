//! Durable audience state. All changes go through the ordinary TxPlan commit.
mod app_erase;
mod authority;
mod catch_up;
mod charges;
mod directory;
mod erase;
mod jobs;
mod leftovers;
mod marks;
mod proof;
mod records;
mod recovery;
mod share;
pub mod windows;

pub(crate) use catch_up::channel_ready;
pub(crate) use erase::erasing;
pub(crate) use marks::waiting_for_marks;
pub(crate) use records::{find, winner, winning_payload};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::db::{Connection, Transaction};
use crate::names::number;
use crate::{CommitError, CoreStore, TxPlan, changes::Changes};
use anyhow::{Context, Result, ensure};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId, NetworkId};
use lalia_proto::sync::{Hour, Key, Outcome, Session, Set};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::trust::{self, Trust};
use lalia_proto::wire::SignedEnvelope;
use minicbor::{Decode, Encode};
use rusqlite::{OptionalExtension, params};

fn invalid(e: trust::TrustError) -> anyhow::Error {
    let wire = if let trust::TrustError::Wire(wire) = e {
        wire
    } else {
        lalia_proto::wire::WireError::Decode(format!("invalid record: {e:?}"))
    };
    CommitError::Record(wire).into()
}

pub use app_erase::EraseRefusal;
pub use directory::Chunk;
pub use jobs::Work;
pub use leftovers::Leftover;
pub use records::{Marked, Record};
pub use recovery::{RecoveryCursor, RecoveryPage};
pub use share::{Confirmation, Need, SharePage};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub records: u64,
    pub bytes: u64,
    pub per_event: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            records: 10_000,
            bytes: 64 * 1024 * 1024,
            per_event: 8,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub network: NetworkId,
    pub service: DeviceId,
    pub local: DeviceId,
    pub limits: Limits,
}

/// The node can inspect a staged authority change before attaching key and
/// access changes. Committing against a different authority is forbidden.
#[derive(Debug)]
pub struct Staged {
    before: Arc<Trust>,
    after: Arc<Trust>,
    event: trust::Event,
    change: trust::Change,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Entry,
    Wrap,
    Seal,
    Attestation,
    Left,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Status {
    Control,
    Admitted,
    HeldSeal,
    Key,
    Blind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum JobKind {
    Enumerate,
    Inclusion,
    Recount,
    Recheck,
    Wraps,
    Seals,
    Proof,
    Share,
    Erase,
    InspectErases,
    Leftovers,
}

macro_rules! stored_enum {
    ($name:ident: $($case:ident),+) => {
        impl rusqlite::types::FromSql for $name {
            fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                let n = value.as_i64()?;
                [$(Self::$case),+].into_iter().find(|v| i64::from(*v as u8)==n)
                    .ok_or(rusqlite::types::FromSqlError::OutOfRange(n))
            }
        }
    }
}
stored_enum!(Kind: Entry, Wrap, Seal, Attestation, Left);
stored_enum!(Status: Control, Admitted, HeldSeal, Key, Blind);
stored_enum!(JobKind: Enumerate, Inclusion, Recount, Recheck, Wraps, Seals, Proof, Share, Erase, InspectErases, Leftovers);

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Leave {
    pub operation: String,
    pub action_id: String,
    pub fingerprint: [u8; 32],
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Receipt {
    pub id: EntryHash,
    pub unconfirmed: u64,
}

/// Exclusive full-key cursor. The scope depends on the work kind.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Job {
    pub position: Position,
    pub partial: Charge,
    pub proof: Option<Proof>,
    pub next: Option<Proof>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Position {
    pub kind: JobKind,
    pub audience: Option<AudienceId>,
    pub signer: Option<DeviceId>,
    pub generation: i64,
    pub cursor: Vec<u8>,
}

/// Only a complete Entries-domain walk can issue a proof. The bounds
/// are implicit in the type; no subrange can be represented.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Proof {
    #[n(0)]
    pub session: Session,
    #[n(1)]
    pub cut: i64,
    #[n(2)]
    pub version: u64,
    #[n(3)]
    pub body_hash: [u8; 32],
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct Charge {
    pub records: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Waiting {
    pub signer: DeviceId,
    pub peer: DeviceId,
    pub observed: i64,
    pub restart: Option<i64>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Plaintext {
    KeyMissing,
    Opened(Vec<u8>),
    Unavailable,
}

#[derive(Debug)]
pub struct Opened {
    pub id: EntryHash,
    pub raw_hash: [u8; 32],
    pub plaintext: Plaintext,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Target {
    Record(EntryHash),
    /// A comparison key whose record is gone or has no sequence. Its raw
    /// hash is that of the key.
    Key(Set, Key),
    Body,
}

/// Report the exact bytes encountered. A later report cannot withdraw a
/// repaired copy or a successor in the same register.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Damaged {
    pub audience: AudienceId,
    pub target: Target,
    pub raw_hash: [u8; 32],
}

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "damaged {:?} in {:?}", self.target, self.audience)
    }
}
impl std::error::Error for Damaged {}

#[derive(Debug, Clone)]
pub struct KeyBase(Arc<BTreeMap<AudienceId, usize>>);

impl KeyBase {
    // The book is already decoded at startup and when replaced. Pin the
    // per-chat totals to that same generation for bounded recovery reads.
    fn of(book: &lalia_proto::sender_keys::PersistedKeyBook) -> Self {
        let mut totals = BTreeMap::new();
        for key in &book.keys {
            *totals.entry(key.audience_id).or_default() += 1;
        }
        Self(Arc::new(totals))
    }
}

#[derive(Debug)]
pub struct Incoming {
    pub envelope: SignedEnvelope,
    /// Present for entries only. The installed-key index is checked at commit.
    pub plaintext: Option<Plaintext>,
}

#[derive(Debug)]
pub enum Action {
    Trust {
        staged: Staged,
        origin: Option<Session>,
    },
    Leave {
        staged: Staged,
        request: Leave,
    },
    Record {
        audience: AudienceId,
        records: Vec<Incoming>,
        origin: Option<Session>,
    },
    Damage(Damaged),
    Confirm {
        audience: AudienceId,
        reader: DeviceId,
    },
    Share {
        page: SharePage,
        wraps: Vec<SignedEnvelope>,
    },
    Page {
        position: Position,
        opened: Vec<Opened>,
        seal: Option<SignedEnvelope>,
    },
    Credit {
        session: Session,
        ids: Vec<EntryHash>,
    },
    Complete {
        session: Session,
        /// Generation at local start, supplied only on clean Full completion.
        clean_through: Option<i64>,
        /// Only for the whole Entries domain without an own refusal.
        full_cut: Option<i64>,
    },
    Restarted {
        audience: AudienceId,
        peer: DeviceId,
        through: i64,
    },
}

#[derive(Debug, Default)]
pub struct Effects {
    /// The audience of a successful transaction. None for a roster, for the
    /// note that room has returned, and for replays and skipped actions.
    pub committed: Option<AudienceId>,
    /// One per committed input in order, including any cap refusals.
    pub outcomes: Vec<Outcome>,
    /// The membership decision may be unchanged even when Introduce
    /// restores a dormant body. Losing a body has no witness decision.
    pub authority: Option<trust::Change>,
    pub authority_changed: bool,
    pub included: BTreeSet<AudienceId>,
    pub ready: BTreeSet<AudienceId>,
    pub damaged: BTreeSet<AudienceId>,
    /// The node reads waiting peers back from these audiences under its lock.
    pub restart: BTreeSet<AudienceId>,
    pub work: bool,
    pub leave_receipt: Option<Receipt>,
    pub confirmation: Option<Confirmation>,
    /// Reload the committed book before staging further key work.
    pub key_book_changed: bool,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Inclusion {
    pub sequence: i64,
    pub origin: Option<Session>,
    pub set: Set,
    pub key: Key,
    pub signer: DeviceId,
}

pub struct Read<'a> {
    db: &'a Connection,
    state: &'a State,
}

#[derive(Clone)]
pub(crate) struct State {
    config: Config,
    trust: Arc<Trust>,
    keys: KeyBase,
    policy: Arc<share::Policy>,
}

pub(crate) fn mode(config: Config) -> Vec<u8> {
    [
        b"sync".as_slice(),
        config.network.as_bytes(),
        config.service.as_bytes(),
        config.local.as_bytes(),
    ]
    .concat()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncompatibleStore {
    ModeOrIdentity,
    /// The form of the store, which this version cannot open.
    Form(i64),
}

impl std::fmt::Display for IncompatibleStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModeOrIdentity => f.write_str("incompatible store mode or identity"),
            Self::Form(form) => write!(
                f,
                "the store has the form {form} and not {}: its conversion did not finish",
                crate::STORE_FORM
            ),
        }
    }
}

impl std::error::Error for IncompatibleStore {}

/// Require a matching identity and today's tables before changing journal mode
/// or running any DDL. Only an empty schema can lack the marker.
pub(crate) fn check_mode(db: &Connection, config: Config) -> Result<()> {
    if !db
        .prepare("SELECT 1 FROM sqlite_schema LIMIT 1")?
        .exists([])?
    {
        return Ok(());
    }
    let saved = crate::meta::read::<Vec<u8>>(db, "store_mode")?;
    ensure!(
        saved == Some(mode(config)),
        IncompatibleStore::ModeOrIdentity
    );
    let form = db
        .raw()
        .pragma_query_value(Some("main"), "user_version", |r| r.get(0))?;
    ensure!(
        (i64::from(crate::FIRST_FORM)..=i64::from(crate::STORE_FORM)).contains(&form),
        IncompatibleStore::Form(form)
    );
    Ok(())
}

impl crate::Writer {
    /// Inspect an existing profile under its writer lock. SQLite
    /// must see committed WAL frames, including after a founder crash.
    /// The writer checks mode again when it acquires the store.
    pub fn inspect_sync(&self, config: Config) -> Result<bool> {
        let mut db = self.read_only()?;
        has_roster(&mut db, config).map_err(crate::Unreadable::at_first_look)
    }

    pub(crate) fn read_only(&self) -> Result<Connection> {
        use rusqlite::OpenFlags;
        crate::sqlite::check_version()?;
        Ok(Connection::new(rusqlite::Connection::open_with_flags(
            self.path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?))
    }
}

fn has_roster(db: &mut Connection, config: Config) -> Result<bool> {
    let tx = db.transaction()?;
    crate::sqlite::SqliteSettings::expected(true).check_format(tx.raw())?;
    check_mode(&tx, config)?;
    // A crash during initial creation can leave an empty database.
    if !tx
        .prepare("SELECT 1 FROM sqlite_schema LIMIT 1")?
        .exists([])?
    {
        return Ok(false);
    }
    let present = tx
        .prepare("SELECT 1 FROM meta WHERE k='latest_roster_env'")?
        .exists([])?;
    Ok(present)
}

impl CoreStore {
    pub fn sync(&self) -> Result<Read<'_>> {
        Ok(Read {
            db: &self.conn,
            state: &self.sync,
        })
    }
}

impl Read<'_> {
    pub fn trust(&self) -> &Trust {
        &self.state.trust
    }
    /// Pin the names and device ownership for one page without copying a roster.
    pub fn shared_trust(&self) -> Arc<Trust> {
        self.state.trust.clone()
    }
    pub fn key_base(&self) -> KeyBase {
        self.state.key_base()
    }
    pub fn installed_count(&self, a: AudienceId) -> usize {
        self.state.keys.0.get(&a).copied().unwrap_or_default()
    }

    pub fn generation(&self) -> Result<i64> {
        crate::meta::GENERATION.read(self.db)
    }
}

impl Staged {
    pub fn trust(&self) -> &Trust {
        &self.after
    }
    pub fn change(&self) -> &trust::Change {
        &self.change
    }
}

pub(crate) struct Projection {
    pub input: lalia_contract::AcceptedInput,
    pub feature: FeatureLabel,
    pub sequence: u64,
    /// Its number in a page, as `entries.number` keeps it.
    pub number: Option<u64>,
    pub id: EntryHash,
    pub hour: Hour,
    pub unavailable: bool,
}

#[derive(Default)]
pub(crate) struct Pending {
    pub next: Option<State>,
    pub entries: Vec<Projection>,
    pub removed: BTreeSet<(AudienceId, DeviceId, EventId)>,
    names: BTreeMap<AudienceId, BTreeSet<(DeviceId, EventId)>>,
    protected_arrivals: BTreeSet<AudienceId>,
    // True when an edit itself has arrived and has yet to be placed.
    check_edits: BTreeMap<(AudienceId, DeviceId, EventId), bool>,
    erased_versions: usize,
    pub access: Vec<(AudienceId, bool)>,
    pub skip: bool,
    share: BTreeSet<AudienceId>,
    lost: BTreeSet<AudienceId>,
    seals: Vec<(AudienceId, DeviceId)>,
    retire: BTreeSet<AudienceId>,
    /// Chats with a new wrap of an own key that a wrong reader may have.
    given: BTreeSet<AudienceId>,
    waiting: Option<(AudienceId, BTreeSet<DeviceId>)>,
    channels_changed: bool,
}

struct Batch<'a, 'db> {
    tx: &'a Transaction<'db>,
    state: State,
    pending: &'a mut Pending,
    effects: &'a mut Effects,
}

impl Batch<'_, '_> {
    fn read(&self) -> Read<'_> {
        Read {
            db: self.tx,
            state: &self.state,
        }
    }

    fn advance(&self) -> Result<i64> {
        crate::meta::GENERATION.advance(self.tx)
    }
}

impl State {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            config,
            trust: Arc::new(Trust::new(config.network, config.service, config.local)),
            keys: KeyBase(Arc::default()),
            policy: Arc::default(),
        }
    }

    pub(crate) fn local(&self) -> DeviceId {
        self.config.local
    }

    pub(crate) fn can_write(&self, a: AudienceId, signer: DeviceId) -> bool {
        signer == self.config.local && self.trust.rights(signer, a).writes
    }

    pub(crate) fn key_base(&self) -> KeyBase {
        self.keys.clone()
    }

    pub(crate) fn apply(
        &self,
        tx: &Transaction<'_>,
        plan: &TxPlan,
        changes: &mut Changes,
        effects: &mut Effects,
    ) -> Result<Pending> {
        let mut pending = Pending::default();
        let mut batch = Batch {
            tx,
            state: self.clone(),
            pending: &mut pending,
            effects,
        };
        batch.execute(plan, changes)?;
        if !batch.pending.skip {
            batch.withdraw_erased(changes)?;
            batch.queue_leftovers()?;
            batch.restore_singles()?;
            for &chat in &batch.pending.protected_arrivals {
                changes.replaced(chat);
            }
            batch.finish_sharing(self, plan.key_book.as_ref())?;
            if let Some(action) = &plan.sync
                && (matches!(batch.effects.authority, Some(trust::Change::Roster { .. }))
                    || batch.effects.committed.is_some_and(|a| a.is_personal_id()))
                && batch
                    .state
                    .update_marks(tx, self.trust.roster().version() == 0, Some(action))?
            {
                changes.marks_changed = true;
            }
            if batch.pending.channels_changed
                || matches!(
                    batch.effects.authority,
                    Some(
                        trust::Change::Roster { .. }
                            | trust::Change::Dm {
                                departure_changed: true,
                                ..
                            }
                            | trust::Change::Dm {
                                availability_changed: true,
                                ..
                            }
                    )
                )
                || batch.effects.confirmation == Some(Confirmation::Saved)
                || batch.effects.leave_receipt.is_some()
            {
                changes.channels_changed();
            }
            batch.pending.next = Some(batch.state);
        }
        Ok(pending)
    }
}

impl Batch<'_, '_> {
    fn execute(&mut self, plan: &TxPlan, changes: &mut Changes) -> Result<()> {
        if let Some(Action::Leave {
            staged, request, ..
        }) = &plan.sync
            && let Some(receipt) = self.read().receipt(staged.leave_audience()?, request)?
        {
            self.effects.leave_receipt = Some(receipt);
            self.pending.skip = true;
            return Ok(());
        }
        if plan.key_book.is_some()
            && !plan
                .key_base
                .as_ref()
                .is_some_and(|base| Arc::ptr_eq(&base.0, &self.state.keys.0))
        {
            return Err(CommitError::Stale.into());
        }
        let leftovers = matches!(&plan.sync, Some(Action::Page { position, .. }) if position.kind == JobKind::Leftovers);
        if let Some(action) = &plan.sync {
            ensure!(
                leftovers || plan.accepted.is_empty() && plan.shared_records.is_empty(),
                "mixed record sources"
            );
            match action {
                Action::Trust { staged, origin } => self.authority(staged, *origin, None)?,
                Action::Leave { staged, request } => self.authority(staged, None, Some(request))?,
                Action::Record {
                    audience,
                    records,
                    origin,
                } => {
                    ensure!(
                        plan.key_book.is_none(),
                        "install received keys through wrap work"
                    );
                    for input in records {
                        // Release any held charge before testing the next offer.
                        self.withdraw_erased(changes)?;
                        let outcome = self.record(
                            *audience,
                            &input.envelope,
                            input.plaintext.as_ref(),
                            *origin,
                        )?;
                        self.effects.outcomes.push(outcome);
                    }
                }
                Action::Damage(report) => self.damage(*report, changes)?,
                Action::Confirm { audience, reader } => {
                    ensure!(plan.key_book.is_none(), "unexpected confirmation book");
                    self.confirm(*audience, *reader)?;
                }
                Action::Share { page, wraps } => {
                    ensure!(plan.key_book.is_none(), "unexpected share book");
                    self.commit_share(page, wraps)?;
                }
                Action::Page {
                    position,
                    opened,
                    seal,
                } => self.page(position, opened, seal.as_ref(), plan, changes)?,
                Action::Credit { session, ids } => {
                    if self.reader(*session) {
                        for &id in ids {
                            self.credit(session.audience, id, changes)?;
                        }
                    }
                }
                Action::Complete {
                    session,
                    clean_through,
                    full_cut,
                } => self.complete(*session, *clean_through, *full_cut)?,
                Action::Restarted {
                    audience,
                    peer,
                    through,
                } => {
                    self.clear_wait(*audience, *peer, *through, false)?;
                }
            }
        }
        if self.pending.skip {
            return Ok(());
        }
        self.effects.committed = match &plan.sync {
            Some(Action::Trust { staged, .. } | Action::Leave { staged, .. }) => match staged.event
            {
                trust::Event::Roster(_) => None,
                trust::Event::Introduce { audience, .. }
                | trust::Event::DmControl { audience, .. }
                | trust::Event::Damage { audience, .. } => Some(audience),
            },
            Some(Action::Record { audience, .. } | Action::Confirm { audience, .. }) => {
                Some(*audience)
            }
            // It commits inside a start, which must start no other pair.
            Some(Action::Restarted { .. }) => None,
            Some(Action::Credit { session, .. } | Action::Complete { session, .. }) => {
                Some(session.audience)
            }
            Some(Action::Damage(report)) => Some(report.audience),
            Some(Action::Page { position, .. }) => position.audience,
            Some(Action::Share { page, .. }) => page.position.audience,
            None => plan.accepted.first().map(|(_, input, _)| input.chat),
        };
        if !plan.accepted.is_empty() || !plan.shared_records.is_empty() {
            ensure!(
                plan.accepted.len() == 1
                    && (leftovers
                        || plan.sent_command.is_some()
                        || plan.accepted[0].0 == FeatureLabel::Page),
                "only local commands and pages stage accepted entries"
            );
            let (_, input, write) = &plan.accepted[0];
            ensure!(
                self.state.can_write(input.chat, input.device)
                    && write.envelope.signer == input.device,
                "command permission"
            );
            self.command_wraps(input.chat, &write.envelope, plan)?;
        }
        if let Some(book) = &plan.key_book {
            self.install(book)?;
        }
        if let Some((feature, input, write)) = plan.accepted.first() {
            let plain = Plaintext::Opened(input.payload.clone());
            self.record(input.chat, &write.envelope, Some(&plain), None)?;
            let p = self
                .pending
                .entries
                .last()
                .context("local entry not admitted")?;
            ensure!(
                p.input.event_id == input.event_id
                    && p.feature == *feature
                    && Some(p.hour) == input.signed_time_ms.and_then(Hour::from_stamp),
                "staged command binding"
            );
        }
        Ok(())
    }
}
