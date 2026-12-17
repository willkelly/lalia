//! Copy the locked source, including every occurrence, in bounded batches.
//! The cursor is evidence of a prefix only. Never expose a partial import.
use super::{writer::Boundary, *};
use crate::{
    network_discord,
    network_log::{FRAME_OVERHEAD, Frame, Log},
    network_seal::{
        Key as Archive,
        frame::{ARCHIVED, POST, RECEIPT, VerifiedFrame, stored},
    },
};
use lalia_core::history::channel::General;
use rusqlite::OptionalExtension;

mod audit;
mod bridge;
mod commands;
mod floor;
pub(super) mod forward;
pub(super) mod position;
pub(super) mod private;
mod safe;
mod search;
use floor::Source;

const ROWS: usize = 4096;
const BYTES: usize = 4 << 20;

// Include secondary indexes: a valid older page can hide a higher
// sequence, a signed claim or a document from a covering lookup.
fn integrity(db: &Connection, table: &str) -> io::Result<()> {
    let ok: bool = db
        .query_row(
            "SELECT integrity_check='ok' FROM pragma_integrity_check(?)",
            [table],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if !ok {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Head {
    pub source: Id,
    pub next: i64,
    pub digest: Id,
}

impl Head {
    pub(super) fn start(source: Id) -> Self {
        Self {
            source,
            next: 0,
            digest: blake3::derive_key("lalia profile journal input", &source),
        }
    }

    pub(super) fn read(db: &Connection) -> io::Result<Option<Self>> {
        db.query_row(
            "SELECT source,next,digest FROM input_head WHERE singleton=1",
            [],
            |row| {
                Ok(Self {
                    source: row.get(0)?,
                    next: row.get(1)?,
                    digest: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(sql)
    }

    pub(super) fn push(&mut self, n: i64, control: bool, wire: &[u8]) -> io::Result<()> {
        if n != self.next
            || wire.is_empty()
            || wire.len() > crate::network_log::MAX_WIRE
            || (control && wire.len() != 32)
        {
            return Err(invalid());
        }
        let mut hash = Zeroizing::new(blake3::Hasher::new());
        hash.update(&self.digest);
        hash.update(&n.to_be_bytes());
        hash.update(&[u8::from(control)]);
        hash.update(wire);
        self.digest = *hash.finalize().as_bytes();
        self.next = n.checked_add(1).ok_or_else(invalid)?;
        Ok(())
    }

    pub(super) fn check_from(self, db: &Connection, base: Self) -> io::Result<()> {
        self.walk(db, base, |_, _| Ok(()))
    }

    pub(super) fn walk(
        self,
        db: &Connection,
        mut base: Self,
        mut accept: impl FnMut(bool, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut statement = db
            .prepare("SELECT ordinal,control,wire FROM input WHERE ordinal>=? ORDER BY ordinal")
            .map_err(sql)?;
        let mut rows = statement.query([base.next]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let control = match row.get::<_, i64>(1).map_err(sql)? {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            };
            let wire = row
                .get_ref(2)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?;
            base.push(row.get(0).map_err(sql)?, control, wire)?;
            accept(control, wire)?;
        }
        if base != self {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn save(self, db: &Connection) -> io::Result<()> {
        db.execute(
            "INSERT INTO input_head(singleton,source,next,digest) VALUES(1,?,?,?)
             ON CONFLICT(singleton) DO UPDATE SET next=excluded.next,digest=excluded.digest",
            (self.source, self.next, self.digest),
        )
        .map_err(sql)?;
        Ok(())
    }
}

pub(super) fn verify_prefix(db: &Connection) -> io::Result<()> {
    match Head::read(db)? {
        Some(head) => head.check_from(db, Head::start(head.source)),
        None if db
            .query_row("SELECT NOT EXISTS(SELECT 1 FROM input)", [], |r| r.get(0))
            .map_err(sql)? =>
        {
            Ok(())
        }
        None => Err(invalid()),
    }
}

// Even a minimal journal frame consumes more than one byte of a u64
// prefix. Only the local ordinal fits SQLite's signed INTEGER by design;
// signed sender sequences use all 64 bits and are stored as BE blobs.
fn ordinal(n: u64) -> io::Result<i64> {
    i64::try_from(n).map_err(|_| invalid())
}

fn parts(frame: Frame<'_>) -> (bool, &[u8]) {
    match frame {
        Frame::Control(id) => (true, id),
        Frame::Packet(bytes) => (false, bytes),
    }
}

// Drop decrypted bodies and keys immediately, not at the end of the batch.
enum Fact {
    Control,
    Other,
    Receipt(Id),
    Post {
        event: Id,
        device: Id,
        sequence: u64,
        received: i64,
        deposit: Option<i64>,
        record: Vec<u8>,
        depth: u64,
        previous: Option<Id>,
        claims: Vec<Id>,
        carrier: Option<(Id, u8)>,
    },
}

impl Fact {
    fn post(n: i64, genesis: Id, frame: &VerifiedFrame) -> io::Result<Self> {
        let post = frame.post();
        let carrier = match &post.discord {
            Some(payload) => Some((
                *blake3::hash(payload).as_bytes(),
                u8::try_from(network_discord::units(genesis, payload)?).map_err(|_| invalid())?,
            )),
            None => None,
        };
        Ok(Self::Post {
            event: post.event,
            device: post.grant.device,
            sequence: post.sequence,
            received: frame.received(),
            deposit: frame.binding().map(|_| n),
            record: post.record.clone(),
            depth: post.depth,
            previous: post.previous,
            claims: post.claims.clone(),
            carrier,
        })
    }

    fn units(&self) -> usize {
        match self {
            Self::Post {
                carrier: Some((_, units)),
                ..
            } => usize::from(*units),
            _ => 1,
        }
    }
}

struct Batch {
    base: Head,
    end: Head,
    inputs: Vec<(Zeroizing<Vec<u8>>, Fact)>,
    units: usize,
    bytes: usize,
}

impl Batch {
    fn new(base: Head) -> Self {
        Self {
            base,
            end: base,
            inputs: Vec::new(),
            units: 0,
            bytes: 0,
        }
    }

    fn insert(&self, db: &Connection) -> io::Result<()> {
        let current = Head::read(db)?;
        if current.unwrap_or_else(|| Head::start(self.base.source)) != self.base {
            return Err(invalid());
        }
        let mut input = db
            .prepare("INSERT INTO input(ordinal,control,wire) VALUES(?,?,?)")
            .map_err(sql)?;
        let mut post = db
            .prepare(
                "INSERT INTO general_event(event,first,received,deposit,device,sequence,record,depth,previous)
             VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(event) DO UPDATE SET deposit=excluded.deposit
             WHERE general_event.deposit IS NULL AND excluded.deposit IS NOT NULL
             RETURNING first",
            )
            .map_err(sql)?;
        let mut claim = db
            .prepare("INSERT INTO general_claim(source,ordinal,target) VALUES(?,?,?)")
            .map_err(sql)?;
        let mut receipt = db
            .prepare("INSERT INTO general_receipt(ordinal,event) VALUES(?,?)")
            .map_err(sql)?;
        let mut occurrence = db
            .prepare("INSERT INTO general_carrier(ordinal,event,digest,units) VALUES(?,?,?,?)")
            .map_err(sql)?;
        for (n, (wire, fact)) in (self.base.next..).zip(&self.inputs) {
            input
                .execute((n, matches!(fact, Fact::Control), wire.as_slice()))
                .map_err(sql)?;
            match fact {
                Fact::Post {
                    event,
                    device,
                    sequence,
                    received,
                    deposit,
                    record,
                    depth,
                    previous,
                    claims,
                    carrier,
                } => {
                    let first: Option<i64> = post
                        .query_row(
                            (
                                event,
                                n,
                                received,
                                deposit,
                                device,
                                sequence.to_be_bytes(),
                                record,
                                depth.to_be_bytes(),
                                previous,
                            ),
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(sql)?;
                    if first == Some(n) {
                        for (i, target) in (0i64..).zip(claims) {
                            claim.execute((n, i, target)).map_err(sql)?;
                        }
                    }
                    if let Some((digest, units)) = carrier {
                        occurrence.execute((n, event, digest, units)).map_err(sql)?;
                    }
                }
                Fact::Receipt(event) => {
                    receipt.execute((n, event)).map_err(sql)?;
                }
                Fact::Control | Fact::Other => {}
            }
        }
        self.end.check_from(db, self.base)?;
        self.end.save(db)
    }
}

impl Candidate {
    fn import_endpoint(&self, roster: &Roster) -> io::Result<Id> {
        self.verify_controls(roster)?;
        let member @ [_, _, endpoint, signing] = self.member;
        if Scope::certified(roster, endpoint, signing)? != member {
            return Err(invalid());
        }
        Ok(endpoint)
    }

    /// Stage the original journal and check General against independent
    /// replay. No other packet family is interpreted or acknowledged here.
    pub fn stage_general(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        self.copy_general(log, roster, archive, |_| Ok(()))?;
        self.audit_general(log, roster, archive)
    }

    pub(super) fn copy_general(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        mut boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let local = self.import_endpoint(roster)?;
        let room = General::open(roster).map_err(|_| invalid())?;
        let source = Source::read(log)?.proof;
        let mut prefix = Head::start(source);
        let saved = Head::read(&self.db)?;
        let resume = saved.unwrap_or(prefix);
        if source != resume.source {
            return Err(invalid());
        }
        let mut batch = Batch::new(resume);
        let next = log.import_prefix(local, roster.controls(), |n, frame| {
            let n = ordinal(n)?;
            let (control, wire) = parts(frame);
            if n < resume.next {
                return prefix.push(n, control, wire);
            }
            if prefix != resume {
                return Err(invalid());
            }
            let size = wire.len() + FRAME_OVERHEAD;
            let fact = match frame {
                Frame::Control(id) if roster.has_control(id) => Fact::Control,
                Frame::Control(_) => return Err(invalid()),
                Frame::Packet([POST | ARCHIVED, ..]) => Fact::post(
                    n,
                    self.genesis,
                    &stored(wire)?.verify(self.genesis, archive, &room)?,
                )?,
                Frame::Packet([RECEIPT, id @ ..]) => {
                    Fact::Receipt(id.try_into().map_err(|_| invalid())?)
                }
                Frame::Packet(_) => Fact::Other,
            };
            let units = fact.units();
            if batch.units + units > ROWS || batch.bytes + size > BYTES {
                self.commit(
                    self.ready()?,
                    roster,
                    Some(batch.end),
                    &mut boundary,
                    |tx| batch.insert(tx),
                )?;
                batch = Batch::new(batch.end);
            }
            batch.end.push(n, control, wire)?;
            batch.inputs.push((Zeroizing::new(wire.to_vec()), fact));
            batch.units += units;
            batch.bytes += size;
            Ok(())
        })?;
        if prefix != resume || ordinal(next)? != batch.end.next {
            return Err(invalid());
        }
        if !batch.inputs.is_empty() || saved.is_none() {
            self.commit(self.ready()?, roster, Some(batch.end), boundary, |tx| {
                batch.insert(tx)
            })?;
        }
        Ok(())
    }
}
