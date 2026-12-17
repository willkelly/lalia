//! Encrypted storage for a locked profile. Creation is confined to an empty
//! staging directory. Selecting a generation for a live profile, verifying
//! its signed history and authorizing writes are separate operations.

use super::{
    DATABASE, ENVELOPE, ProfileLock, ROLLBACK, SHM, WAL, WITNESS,
    seal::{Key, OVERHEAD, random},
};
use connection::{connect, sql};
use lalia_core::{
    roster::Roster,
    signed::{
        self, SigningKey,
        Value::{Array, Bytes, Text},
    },
};
use ring::aead::Aad;
use rusqlite::{Connection, TransactionBehavior};
use rustix::{
    fs::{Mode, OFlags, open},
    process::geteuid,
};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use zeroize::Zeroizing;

mod closure;
mod connection;
pub mod copies;
mod input;
mod live;
pub use live::Live;
mod note;
#[cfg(test)]
mod tests;
mod writer;
pub use input::forward::ForwardSource;
pub use input::private::{
    AccountBlocks, BlockHistory, CourierPreferences, DirectHistory, DirectRow, DispatchFact,
    Restrictions,
};

type Id = [u8; 32];

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "inconsistent profile database")
}

/// Bind the installation independently of the database. Historical grants
/// identify a local archive, never permission to connect or sign.
#[derive(Clone)]
pub struct Scope<'a> {
    genesis: Id,
    identity: [Id; 4],
    secret: &'a SigningKey,
}

impl<'a> Scope<'a> {
    pub fn member(roster: &Roster, endpoint: Id, secret: &'a SigningKey) -> io::Result<Self> {
        let signing = secret.verifying_key().to_bytes();
        let identity = Self::certified(roster, endpoint, signing)?;
        Ok(Self {
            genesis: roster.pin().genesis,
            identity,
            secret,
        })
    }

    fn certified(roster: &Roster, endpoint: Id, signing: Id) -> io::Result<[Id; 4]> {
        let mut identity = None;
        for grant in roster.historical_grants() {
            if grant.signing_key != signing || roster.endpoint(&grant.device) != Some(endpoint) {
                continue;
            }
            let account = roster.stable_account(&grant.account).ok_or_else(invalid)?;
            let pair = (account, grant.device);
            if identity.replace(pair).is_some_and(|old| old != pair) {
                return Err(invalid());
            }
        }
        let (account, device) = identity.ok_or_else(invalid)?;
        Ok([account, device, endpoint, signing])
    }

    fn binding(&self, database: Id) -> io::Result<Vec<u8>> {
        let mut fields = vec![Text("member".into()), Bytes(self.genesis.to_vec())];
        fields.extend(self.identity.iter().map(|id| Bytes(id.to_vec())));
        signed::encode(&Array(vec![Array(fields), Bytes(database.to_vec())])).map_err(|_| invalid())
    }

    fn key(&self, purpose: &'static str) -> Key {
        let mut hash = Zeroizing::new(blake3::Hasher::new_derive_key(purpose));
        hash.update(self.secret.as_bytes());
        let mut key = Key(Zeroizing::new([0; 32]));
        Zeroizing::new(hash.finalize_xof()).fill(&mut *key.0);
        key
    }
}

const WRAP_KEY: &str = "lalia profile database wrap";
const WITNESS_KEY: &str = "lalia profile database witness";

fn private(meta: &Metadata) -> bool {
    meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0
}

fn check_lock(lock: &ProfileLock) -> io::Result<()> {
    let held = lock.lock.metadata()?;
    let dir = lock.dir.symlink_metadata()?;
    if !dir.is_dir() || !private(&dir) || (dir.dev(), dir.ino()) != (held.dev(), held.ino()) {
        return Err(invalid());
    }
    Ok(())
}

fn regular(meta: &Metadata) -> io::Result<()> {
    if !meta.is_file() || meta.nlink() != 1 || !private(meta) {
        return Err(invalid());
    }
    Ok(())
}

fn read_seal(path: &Path) -> io::Result<Vec<u8>> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mut file = File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    regular(&meta)?;
    if meta.len() > (64 + OVERHEAD) as u64 {
        return Err(invalid());
    }
    let mut bytes = vec![0; usize::try_from(meta.len()).map_err(|_| invalid())?];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

// Only for initial creation. A partial seal fences this generation; no
// old selection exists to replace or recover.
fn publish(lock: &ProfileLock, name: &str, bytes: &[u8]) -> io::Result<()> {
    let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
    let mut file = File::from(rustix::fs::openat(
        &lock.lock,
        name,
        flags,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(bytes)?;
    file.sync_all()?;
    lock.lock.sync_all()
}

// Canonical CBOR ["noteCopy"]. Earlier trials read private copies from files.
const REQUIRED: &[u8] = b"\x81\x68noteCopy";

#[derive(Debug)]
pub struct EarlierTrial;

impl std::fmt::Display for EarlierTrial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Earlier trial profile. Register in a new folder.")
    }
}

impl std::error::Error for EarlierTrial {}

const SCHEMA: &str = "
    CREATE TABLE scope(
        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
        binding BLOB NOT NULL,
        required BLOB NOT NULL
    ) STRICT;
    CREATE TABLE head(
        singleton INTEGER PRIMARY KEY REFERENCES scope(singleton) CHECK(singleton=1),
        selection BLOB NOT NULL CHECK(length(selection)=32),
        previous BLOB CHECK(length(previous)=32),
        expected BLOB CHECK(length(expected)=32),
        CHECK((previous IS NULL) = (expected IS NULL))
    ) STRICT;
    CREATE TABLE controls(
        id BLOB PRIMARY KEY CHECK(length(id)=32),
        proof BLOB NOT NULL CHECK(length(proof)>0)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE note_copy(
        document TEXT PRIMARY KEY CHECK(length(document) IN (5,37)),
        digest BLOB NOT NULL CHECK(length(digest)=32),
        sealed BLOB NOT NULL CHECK(length(sealed)>0)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE command_head(
        singleton INTEGER PRIMARY KEY REFERENCES scope(singleton) CHECK(singleton=1),
        extensions BLOB NOT NULL CHECK(length(extensions) BETWEEN 1 AND 39*1024*1024)
    ) STRICT;
    CREATE TABLE command(
        ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
        visible INTEGER NOT NULL CHECK(visible IN (0,1)),
        fields BLOB NOT NULL CHECK(length(fields) BETWEEN 1 AND 39*1024*1024)
    ) STRICT;
    CREATE INDEX command_visible ON command(ordinal) WHERE visible=1;
    CREATE TABLE input_head(
        singleton INTEGER PRIMARY KEY REFERENCES head(singleton) CHECK(singleton=1),
        source BLOB NOT NULL CHECK(length(source)=32),
        next INTEGER NOT NULL CHECK(next>=0),
        digest BLOB NOT NULL CHECK(length(digest)=32)
    ) STRICT;
    CREATE TABLE input(
        ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
        control INTEGER NOT NULL CHECK(control IN (0,1)),
        wire BLOB NOT NULL CHECK(length(wire) BETWEEN 1 AND 65536 AND (control=0 OR length(wire)=32))
    ) STRICT;
    CREATE TABLE private_head(
        singleton INTEGER PRIMARY KEY REFERENCES input_head(singleton) CHECK(singleton=1),
        tip BLOB NOT NULL CHECK(length(tip)=32),
        projected INTEGER NOT NULL DEFAULT 0 CHECK(projected IN (0,1))
    ) STRICT;
    CREATE TABLE private_frame(
        ordinal INTEGER PRIMARY KEY REFERENCES input(ordinal),
        previous BLOB NOT NULL UNIQUE CHECK(length(previous)=32)
    ) STRICT;
    CREATE TABLE direct_event(
        event BLOB PRIMARY KEY CHECK(length(event)=32),
        first INTEGER NOT NULL UNIQUE REFERENCES private_frame(ordinal),
        peer BLOB NOT NULL CHECK(length(peer)=32),
        created INTEGER NOT NULL CHECK(created>0),
        received INTEGER NOT NULL,
        origin TEXT NOT NULL CHECK(origin IN ('local','mirror','remote','courier')),
        revision BLOB NOT NULL CHECK(length(revision)=32),
        device BLOB NOT NULL CHECK(length(device)=32),
        run BLOB CHECK(length(run)=16),
        sequence BLOB CHECK(length(sequence)=8 AND sequence>zeroblob(8)),
        previous BLOB CHECK(length(previous)=32),
        late INTEGER NOT NULL CHECK(late IN (0,1)),
        unread INTEGER NOT NULL CHECK(unread IN (0,1)),
        CHECK((run IS NULL)=(sequence IS NULL)),
        CHECK((previous IS NOT NULL)=(sequence IS NOT NULL AND sequence>x'0000000000000001'))
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX direct_order ON direct_event(peer,created,event);
    CREATE TABLE direct_accept(
        ordinal INTEGER PRIMARY KEY REFERENCES private_frame(ordinal),
        event BLOB NOT NULL REFERENCES direct_event(event),
        endpoint BLOB NOT NULL CHECK(length(endpoint)=32),
        recipient INTEGER NOT NULL CHECK(recipient IN (0,1)),
        via_courier INTEGER NOT NULL CHECK(via_courier IN (0,1))
    ) STRICT;
    CREATE INDEX direct_acceptance ON direct_accept(event,recipient,ordinal);
    CREATE TABLE direct_display(
        ordinal INTEGER PRIMARY KEY REFERENCES private_frame(ordinal),
        peer BLOB NOT NULL CHECK(length(peer)=32),
        event BLOB NOT NULL REFERENCES direct_event(event)
    ) STRICT;
    CREATE INDEX direct_marks ON direct_display(peer,ordinal);
    CREATE TABLE courier_settings(
        singleton INTEGER PRIMARY KEY REFERENCES private_head(singleton) CHECK(singleton=1),
        budget INTEGER NOT NULL CHECK(budget>=0),
        enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
        disclosed INTEGER NOT NULL CHECK(disclosed IN (0,1)),
        purge INTEGER NOT NULL CHECK(purge IN (0,1))
    ) STRICT;
    CREATE TABLE courier_charge(
        ordinal INTEGER PRIMARY KEY REFERENCES private_frame(ordinal),
        peer BLOB NOT NULL CHECK(length(peer)=32),
        event BLOB NOT NULL CHECK(length(event)=32),
        bytes INTEGER NOT NULL CHECK(bytes>0),
        UNIQUE(peer,event)
    ) STRICT;
    CREATE INDEX courier_order ON courier_charge(peer,ordinal);
    CREATE TABLE dispatch_deadline(
        expires BLOB NOT NULL CHECK(length(expires)=8),
        event BLOB NOT NULL UNIQUE REFERENCES direct_event(event),
        waiting INTEGER NOT NULL CHECK(waiting IN (0,1)),
        PRIMARY KEY(expires,event)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE dispatch_queue(
        courier BLOB PRIMARY KEY CHECK(length(courier)=32),
        next INTEGER NOT NULL CHECK(next>0)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE dispatch_plan(
        partial INTEGER NOT NULL CHECK(partial IN (0,1)),
        event BLOB NOT NULL REFERENCES direct_event(event),
        courier BLOB NOT NULL CHECK(length(courier)=32),
        term BLOB CHECK(length(term)=32),
        expires BLOB NOT NULL CHECK(length(expires)=8),
        body INTEGER NOT NULL UNIQUE REFERENCES private_frame(ordinal),
        digest BLOB NOT NULL CHECK(length(digest)=32),
        start INTEGER CHECK(start>=0),
        stop INTEGER CHECK(stop>start),
        declined INTEGER NOT NULL CHECK(declined IN (0,1)),
        stored INTEGER NOT NULL CHECK(stored IN (0,1)),
        withdrawn INTEGER NOT NULL CHECK(withdrawn IN (0,1)),
        CHECK((start IS NULL)=partial AND (stop IS NULL)=partial),
        CHECK(declined+stored<=1 AND (partial=0 OR declined+stored+withdrawn=0)),
        PRIMARY KEY(partial,event,courier)
    ) STRICT, WITHOUT ROWID;
    CREATE UNIQUE INDEX dispatch_tail ON dispatch_plan(partial) WHERE partial=1;
    CREATE TABLE dispatch_wrap(
        partial INTEGER NOT NULL,
        courier BLOB NOT NULL,
        position INTEGER NOT NULL CHECK(position>=0),
        event BLOB NOT NULL,
        ordinal INTEGER NOT NULL REFERENCES private_frame(ordinal),
        slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 7),
        reader BLOB NOT NULL CHECK(length(reader)=32),
        ticket BLOB NOT NULL CHECK(length(ticket)=32),
        digest BLOB NOT NULL CHECK(length(digest)=32),
        PRIMARY KEY(partial,courier,position),
        FOREIGN KEY(partial,event,courier) REFERENCES dispatch_plan(partial,event,courier),
        UNIQUE(ordinal,slot)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE block_policy(
        singleton INTEGER PRIMARY KEY REFERENCES private_head(singleton) CHECK(singleton=1),
        owner BLOB NOT NULL CHECK(length(owner)=32),
        barrier INTEGER REFERENCES private_frame(ordinal),
        root BLOB NOT NULL CHECK(length(root)=32),
        legacy_prefix INTEGER NOT NULL CHECK(legacy_prefix IN (0,1)),
        legacy INTEGER NOT NULL CHECK(legacy IN (0,1)),
        baseline INTEGER NOT NULL CHECK(baseline IN (0,1)),
        mode TEXT NOT NULL CHECK(mode IN ('none','except','only'))
    ) STRICT;
    CREATE TABLE block_decision(
        decision BLOB PRIMARY KEY CHECK(length(decision)=32),
        ordinal INTEGER NOT NULL UNIQUE REFERENCES private_frame(ordinal),
        target BLOB NOT NULL CHECK(length(target)=32),
        revision BLOB NOT NULL CHECK(length(revision)=32),
        device BLOB NOT NULL CHECK(length(device)=32),
        blocked INTEGER NOT NULL CHECK(blocked IN (0,1))
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE block_parent(
        decision BLOB NOT NULL REFERENCES block_decision(decision),
        position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 127),
        parent BLOB NOT NULL REFERENCES block_decision(decision),
        PRIMARY KEY(decision,position)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE block_head(
        target BLOB NOT NULL CHECK(length(target)=32),
        decision BLOB NOT NULL REFERENCES block_decision(decision),
        PRIMARY KEY(target,decision)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE block_member(
        kind TEXT NOT NULL CHECK(kind IN ('blocked','pending','fence')),
        account BLOB NOT NULL CHECK(length(account)=32),
        PRIMARY KEY(kind,account)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE block_source(
        device BLOB PRIMARY KEY CHECK(length(device)=32),
        baseline INTEGER NOT NULL CHECK(baseline IN (0,1))
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE general_event(
        event BLOB PRIMARY KEY CHECK(length(event)=32),
        first INTEGER NOT NULL UNIQUE REFERENCES input(ordinal),
        received INTEGER NOT NULL,
        deposit INTEGER UNIQUE REFERENCES input(ordinal) CHECK(deposit>=first),
        device BLOB NOT NULL CHECK(length(device)=32),
        sequence BLOB NOT NULL CHECK(length(sequence)=8),
        record BLOB NOT NULL CHECK(length(record) BETWEEN 1 AND 65536),
        depth BLOB NOT NULL CHECK(length(depth)=8),
        previous BLOB CHECK(length(previous)=32),
        admitted INTEGER CHECK(admitted IN (0,1)),
        service INTEGER CHECK(service IN (0,1)),
        cause TEXT CHECK(cause IN ('delta','predecessor','invalidPredecessor')),
        slot TEXT CHECK(slot IN ('event','unsupported')),
        CHECK((admitted IS NULL)=(service IS NULL)),
        CHECK((slot IS NOT NULL)=(admitted IS 1 AND cause IS NULL))
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX general_slot ON general_event(device,sequence,event);
    CREATE INDEX general_order ON general_event(depth,event);
    CREATE INDEX general_parent ON general_event(device,previous,event);
    CREATE INDEX verified_order ON general_event(depth,event) WHERE slot IS NOT NULL;
    CREATE INDEX verified_sequence ON general_event(device,sequence,event) WHERE slot IS NOT NULL;
    CREATE INDEX verified_parent ON general_event(device,previous,event) WHERE slot IS NOT NULL;
    CREATE INDEX admitted_high ON general_event(device,sequence) WHERE admitted=1;
    CREATE TABLE general_work(
        depth BLOB NOT NULL CHECK(length(depth)=8),
        event BLOB NOT NULL CHECK(length(event)=32),
        PRIMARY KEY(depth,event)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE general_run(
        device BLOB NOT NULL CHECK(length(device)=32),
        sequence BLOB NOT NULL CHECK(length(sequence)=8),
        event BLOB NOT NULL CHECK(length(event)=32),
        decision BLOB NOT NULL CHECK(length(decision)=32),
        PRIMARY KEY(device,sequence,event,decision)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE general_claim(
        source INTEGER NOT NULL REFERENCES general_event(first),
        ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 8),
        target BLOB NOT NULL CHECK(length(target)=32),
        PRIMARY KEY(source,ordinal)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX general_referrer ON general_claim(target,source,ordinal);
    CREATE TABLE general_receipt(
        ordinal INTEGER PRIMARY KEY REFERENCES input(ordinal),
        event BLOB NOT NULL CHECK(length(event)=32)
    ) STRICT;
    CREATE TABLE general_carrier(
        ordinal INTEGER PRIMARY KEY REFERENCES input(ordinal),
        event BLOB NOT NULL REFERENCES general_event(event),
        digest BLOB NOT NULL CHECK(length(digest)=32),
        units INTEGER NOT NULL CHECK(units BETWEEN 1 AND 64)
    ) STRICT;
    CREATE TABLE bridge_page(
        first INTEGER PRIMARY KEY REFERENCES general_carrier(ordinal),
        guild BLOB CHECK(length(guild)=8),
        channel BLOB CHECK(length(channel)=8),
        CHECK((guild IS NULL)=(channel IS NULL))
    ) STRICT;
    CREATE TABLE bridge_revision(
        first INTEGER NOT NULL REFERENCES bridge_page(first),
        row_number INTEGER NOT NULL CHECK(row_number BETWEEN 0 AND 63),
        guild BLOB NOT NULL CHECK(length(guild)=8),
        channel BLOB NOT NULL CHECK(length(channel)=8),
        message BLOB NOT NULL CHECK(length(message)=8),
        PRIMARY KEY(first,row_number)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX bridge_history ON bridge_revision(guild,channel,message,first,row_number);
    CREATE TABLE bridge_source(
        guild BLOB NOT NULL CHECK(length(guild)=8),
        channel BLOB NOT NULL CHECK(length(channel)=8),
        positions INTEGER NOT NULL CHECK(positions>=0),
        observed BLOB CHECK(length(observed)=8),
        title TEXT,
        CHECK((observed IS NULL)=(title IS NULL)),
        PRIMARY KEY(guild,channel)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE bridge_winner(
        message BLOB NOT NULL CHECK(length(message)=8),
        guild BLOB NOT NULL CHECK(length(guild)=8),
        channel BLOB NOT NULL CHECK(length(channel)=8),
        origin BLOB NOT NULL CHECK(length(origin) BETWEEN 1 AND 1024),
        first INTEGER,
        row_number INTEGER,
        identity_disputed INTEGER NOT NULL CHECK(identity_disputed IN (0,1)),
        text_disputed INTEGER NOT NULL CHECK(text_disputed IN (0,1)),
        CHECK((first IS NULL)=(row_number IS NULL)),
        CHECK(first IS NOT NULL OR text_disputed=0),
        PRIMARY KEY(message,guild,channel),
        FOREIGN KEY(guild,channel) REFERENCES bridge_source(guild,channel),
        FOREIGN KEY(first,row_number) REFERENCES bridge_revision(first,row_number)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX bridge_order ON bridge_winner(guild,channel,message);
    CREATE TABLE search_doc(
        id INTEGER PRIMARY KEY REFERENCES input(ordinal),
        event BLOB NOT NULL UNIQUE REFERENCES general_event(event),
        chat TEXT NOT NULL,
        depth BLOB NOT NULL CHECK(length(depth)=8),
        body TEXT NOT NULL
    ) STRICT;
    CREATE INDEX search_order ON search_doc(chat,depth,event);
    CREATE VIRTUAL TABLE search_fts USING fts5(
        body, content='search_doc', content_rowid='id', tokenize='trigram case_sensitive 1'
    );
    INSERT INTO search_fts(search_fts,rank) VALUES('secure-delete',1);";

fn verify(db: &Connection, binding: &[u8]) -> io::Result<Id> {
    let accepted: bool = db
        .query_row(
            "SELECT (SELECT count(*) FROM scope)=1 AND (SELECT count(*) FROM head)=1
         AND EXISTS(SELECT 1 FROM scope JOIN head USING(singleton)
                    WHERE singleton=1 AND binding=?)
         AND (SELECT v FROM search_fts_config WHERE k='secure-delete') IS 1",
            [binding],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if !accepted {
        return Err(invalid());
    }
    let required: Vec<u8> = db
        .query_row("SELECT required FROM scope WHERE singleton=1", [], |r| {
            r.get(0)
        })
        .map_err(sql)?;
    if required == [0x80] {
        return Err(io::Error::new(io::ErrorKind::Unsupported, EarlierTrial));
    }
    if required != REQUIRED {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "profile database requires an update",
        ));
    }
    db.prepare("SELECT rowid FROM search_fts WHERE search_fts MATCH ?")
        .map_err(sql)?;
    writer::commitment(db)
}

/// A migration candidate, never a selected profile writer. The connection
/// is private and drops before the directory lock.
pub struct Candidate {
    db: Connection,
    genesis: Id,
    member: [Id; 4],
    custody: Custody,
    selected: Option<Id>,
}

struct Custody {
    lock: ProfileLock,
    selector: Option<closure::Selector>,
    main: File,
    binding: Vec<u8>,
    witness: Key,
    sealed: Vec<u8>,
    envelope: blake3::Hash,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Creation {
    Wrapped,
    Reserved,
    Committed,
    Synced,
}

impl Candidate {
    /// Return the random generation ID for the independent selector. Never
    /// infer it from the candidate's own files or retry creation over debris.
    pub fn create(lock: ProfileLock, scope: &Scope<'_>) -> io::Result<Id> {
        Self::initialize(lock, scope, |_, _| Ok(()))
    }

    fn initialize(
        lock: ProfileLock,
        scope: &Scope<'_>,
        mut boundary: impl FnMut(Creation, Id) -> io::Result<()>,
    ) -> io::Result<Id> {
        check_lock(&lock)?;
        if fs::read_dir(&lock.dir)?.next().transpose()?.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let mut id = [0; 32];
        random(&mut id)?;
        let binding = scope.binding(id)?;
        let key = Key::fresh()?;
        let wrapped = scope
            .key(WRAP_KEY)
            .seal(Aad::from(binding.clone()), &*key.0)?;
        publish(&lock, ENVELOPE, &wrapped)?;
        boundary(Creation::Wrapped, id)?;
        let path = lock.dir.join(DATABASE);
        File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        boundary(Creation::Reserved, id)?;
        let mut db = connect(&lock.dir, &key, true)?;
        drop(key);
        let mut selection = [0; 32];
        random(&mut selection)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        tx.execute_batch(SCHEMA).map_err(sql)?;
        tx.execute("INSERT INTO scope VALUES(1,?,?)", (&binding, REQUIRED))
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO head(singleton,selection) VALUES(1,?)",
            [selection],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        boundary(Creation::Committed, id)?;
        let selected = verify(&db, &binding)?;
        connection::close(&lock.dir, db)?;
        File::open(path)?.sync_all()?;
        lock.lock.sync_all()?;
        boundary(Creation::Synced, id)?;
        let witness = scope.key(WITNESS_KEY).seal(Aad::from(binding), &selected)?;
        publish(&lock, WITNESS, &witness)?;
        Self::open(lock, scope, id)?.close()?;
        Ok(id)
    }

    pub fn open(lock: ProfileLock, scope: &Scope<'_>, id: Id) -> io::Result<Self> {
        let (mut custody, key) = Custody::acquire(lock, scope, id)?;
        // Never open a selected profile for staging.
        if custody.selector.is_some() {
            return Err(invalid());
        }
        let (db, selected) = custody.begin(key, |_| Ok(()))?;
        Ok(Self {
            db,
            genesis: scope.genesis,
            member: scope.identity,
            custody,
            selected: Some(selected),
        })
    }

    pub fn close(self) -> io::Result<()> {
        let selected = self.selection()?;
        self.custody.finish(self.db, selected)
    }
}
