-- One original per signed id. Only intact current membership winners have
-- records. The left slot, unlike the attestation, can survive without one.
-- Kind: 0 entry, 1 wrap, 2 seal, 3 attestation, 4 left.
-- Status: 0 control, 1 admitted, 2 held seal, 3 key, 4 blind.
-- Chat, devices, key and origin are short numbers of `names`. The tables with a BLOB chat hold the id itself.
-- The version of an event that counts is the one that its entry names.
-- record_no is never given out twice: an entry can outlive its record, and
-- would then name another one.
-- A record is saved once: its bytes in raw, or proof and body (original.rs).
-- An own one keeps raw until another device has it.
-- Keep proof/body/raw after the common metadata in this rowid tree:
-- reading that metadata needs no overflow pages. Form 9 appends two
-- flags in the same order as ALTER TABLE on an existing store.
CREATE TABLE IF NOT EXISTS sync_records (
    record_no INTEGER PRIMARY KEY AUTOINCREMENT, a INTEGER NOT NULL, id BLOB NOT NULL, signer INTEGER NOT NULL, kind INTEGER NOT NULL,
    damage BLOB,
    event BLOB, author_seq INTEGER, hour INTEGER, sender INTEGER, key_id INTEGER, recipient INTEGER,
    status INTEGER NOT NULL, unavailable INTEGER NOT NULL DEFAULT 0,
    size INTEGER NOT NULL, charge INTEGER NOT NULL, own INTEGER NOT NULL, delivered INTEGER NOT NULL DEFAULT 0,
    seq INTEGER, origin INTEGER, proof BLOB, body BLOB, raw BLOB, has_erase INTEGER, displaced INTEGER,
    CHECK((raw IS NULL)=(body IS NOT NULL) AND (body IS NULL)=(proof IS NULL))
);
-- Six bytes of a hash name nearly always one record. Readers compare the rest.
-- That an id has one row is not kept by a list, but by the one writer: it looks
-- before it adds a record.
CREATE INDEX IF NOT EXISTS sync_ids ON sync_records(a,substr(id,1,6));
CREATE INDEX IF NOT EXISTS sync_signer ON sync_records(a,signer);
CREATE INDEX IF NOT EXISTS sync_control ON sync_records(a,signer) WHERE kind IN (1,2);
-- What a start looks through (whole_again).
CREATE INDEX IF NOT EXISTS sync_damaged ON sync_records(a) WHERE damage IS NOT NULL;
CREATE INDEX IF NOT EXISTS sync_recheck ON sync_records(a,signer,id) WHERE status>1;
-- Scan backwards, including the rowid (record_no) at the end of each hour.
CREATE INDEX IF NOT EXISTS sync_recent ON sync_records(a,signer,hour) WHERE status>1;
-- The other half of idx_entries_event: versions without an entry under
-- their own event. displaced=1 for a loser, 2 for an expanded page.
CREATE INDEX IF NOT EXISTS sync_other_versions ON sync_records(a,signer,event)
    WHERE kind=0 AND (status>1 OR damage IS NOT NULL OR displaced IS NOT NULL);
CREATE TABLE IF NOT EXISTS sync_erased (
    a INTEGER NOT NULL, device INTEGER NOT NULL, event BLOB NOT NULL, member INTEGER NOT NULL,
    pending INTEGER, edits INTEGER,
    PRIMARY KEY(a,device,event,member)
) WITHOUT ROWID;
-- Empty except while a large erase is in progress.
CREATE INDEX IF NOT EXISTS sync_erasing ON sync_erased(a,device,event) WHERE pending=1;
-- Last entry checked for a concurrent own edit, only while work is due.
CREATE INDEX IF NOT EXISTS sync_leftovers ON sync_erased(a,device,event) WHERE edits IS NOT NULL;
CREATE INDEX IF NOT EXISTS sync_key_wait ON sync_records(a,sender,key_id,id) WHERE status=3;
CREATE INDEX IF NOT EXISTS sync_wraps ON sync_records(a,sender,key_id,id) WHERE kind=1;
CREATE INDEX IF NOT EXISTS sync_wrap_page ON sync_records(a,sender,id) WHERE kind=1;
CREATE INDEX IF NOT EXISTS sync_coverage ON sync_records(a,recipient,sender,key_id,signer,id)
    WHERE kind=1 AND damage IS NULL;
CREATE INDEX IF NOT EXISTS sync_edges ON sync_records(a,signer,recipient,sender,id)
    WHERE kind=1 AND damage IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS sync_push ON sync_records(a,seq) WHERE seq IS NOT NULL;
CREATE INDEX IF NOT EXISTS sync_unconfirmed ON sync_records(a,seq)
    WHERE seq IS NOT NULL AND own=1 AND delivered=0;

CREATE TABLE IF NOT EXISTS sync_bodies (a BLOB PRIMARY KEY, body BLOB) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_attestations (
    a BLOB NOT NULL, signer BLOB NOT NULL, id BLOB NOT NULL,
    PRIMARY KEY(a,signer)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_lefts (
    a BLOB NOT NULL, signer BLOB NOT NULL, person BLOB NOT NULL, id BLOB,
    PRIMARY KEY(a,signer,person)
) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS sync_left_record ON sync_lefts(a,id) WHERE id IS NOT NULL;
CREATE TABLE IF NOT EXISTS sync_seals (
    a BLOB NOT NULL, target BLOB NOT NULL, event BLOB NOT NULL, id BLOB NOT NULL,
    sealer BLOB NOT NULL, seal_id BLOB NOT NULL,
    PRIMARY KEY(a,target,event,id,sealer,seal_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS sync_seal_source ON sync_seals(a,seal_id,event,id);

-- The key ends in the id. No record lookup is needed to fold a partial run.
CREATE TABLE IF NOT EXISTS sync_keys (
    a INTEGER NOT NULL, s INTEGER NOT NULL, k BLOB NOT NULL,
    PRIMARY KEY(a,s,k)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_dir (
    a BLOB NOT NULL, s INTEGER NOT NULL, lo BLOB NOT NULL,
    n INTEGER NOT NULL CHECK(n>0), state BLOB NOT NULL CHECK(length(state)=2048),
    PRIMARY KEY(a,s,lo)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_audiences (
    a BLOB PRIMARY KEY, high INTEGER NOT NULL DEFAULT 0, unconfirmed INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_charges (
    a BLOB NOT NULL, signer BLOB NOT NULL, n INTEGER NOT NULL, bytes INTEGER NOT NULL,
    PRIMARY KEY(a,signer)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_wait (
    a BLOB NOT NULL, signer BLOB NOT NULL, peer BLOB NOT NULL, observed INTEGER NOT NULL,
    restart INTEGER, PRIMARY KEY(a,signer,peer)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS sync_wait_peer ON sync_wait(a,peer,signer);
CREATE TABLE IF NOT EXISTS sync_leave (
    a BLOB NOT NULL, operation TEXT NOT NULL, action_id TEXT NOT NULL, fingerprint BLOB NOT NULL,
    id BLOB NOT NULL, unconfirmed INTEGER NOT NULL,
    PRIMARY KEY(a,operation,action_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_installed (
    a BLOB NOT NULL, sender BLOB NOT NULL, key_id BLOB NOT NULL,
    PRIMARY KEY(a,sender,key_id)
) WITHOUT ROWID;

-- Missing scope components use empty blobs, never NULL in a uniqueness key.
-- Proof jobs carry immutable qualifying facts, recounts carry partial totals.
-- JobKind: 0 enumerate, 1 inclusion, 2 recount, 3 recheck, 4 wraps, 5 seals,
-- 6 proof, 7 share, 8 erase, 9 inspect whole originals on upgrade, 10 leftover edits.
-- A share with n=1 replaces a lost wrap, and no session
-- of A opens before it ends. meta.sync_generation survives deleting any job.
-- Newest-first rechecks keep the id cursor empty for older readers. n is the
-- last record_no and bytes is its distance in hours from Hour::MAX.
CREATE TABLE IF NOT EXISTS sync_jobs (
    kind INTEGER NOT NULL, a BLOB NOT NULL, signer BLOB NOT NULL,
    generation INTEGER NOT NULL, cursor BLOB NOT NULL,
    n INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0, proof BLOB, next_proof BLOB,
    PRIMARY KEY(kind,a,signer)
) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS sync_generation ON sync_jobs(generation);
