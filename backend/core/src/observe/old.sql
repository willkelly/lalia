-- The form before the first number, as commit aeedd8876 made it.
CREATE TABLE ranks (chat BLOB NOT NULL, nr INTEGER NOT NULL, generation INTEGER NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, role INTEGER, bucket BLOB, stamp INTEGER, device BLOB, event BLOB, PRIMARY KEY(chat,nr)) WITHOUT ROWID;
CREATE TABLE items (row INTEGER PRIMARY KEY, chat BLOB NOT NULL, feature INTEGER NOT NULL, is_damage INTEGER NOT NULL DEFAULT 0, item BLOB NOT NULL, status INTEGER NOT NULL, stamp INTEGER NOT NULL, place INTEGER NOT NULL, time INTEGER NOT NULL, after BLOB, unread INTEGER NOT NULL, count INTEGER, changed INTEGER NOT NULL, data BLOB NOT NULL, primary_device BLOB, primary_event BLOB, create_nr INTEGER, effect_chat BLOB, effect BLOB, generation INTEGER NOT NULL DEFAULT 0, UNIQUE (chat, feature, is_damage, item), CHECK ((unread>0) = (count IS NOT NULL)));
CREATE TABLE item_texts (row INTEGER PRIMARY KEY, text TEXT NOT NULL);
CREATE TABLE chats (chat BLOB PRIMARY KEY, version INTEGER NOT NULL, cap INTEGER NOT NULL DEFAULT 0, next INTEGER, done_rows INTEGER NOT NULL DEFAULT 0, total_rows INTEGER NOT NULL DEFAULT 0, entry_rows INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 0, folding INTEGER NOT NULL DEFAULT 0, sweeping INTEGER NOT NULL DEFAULT 0, held INTEGER NOT NULL DEFAULT 0, retired INTEGER NOT NULL DEFAULT 0);
CREATE TABLE refold_keys (chat BLOB NOT NULL, generation INTEGER NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, tail INTEGER NOT NULL, credits INTEGER NOT NULL, PRIMARY KEY(chat,generation,feature,item)) WITHOUT ROWID;
CREATE TABLE meta (k TEXT PRIMARY KEY, v BLOB NOT NULL);
CREATE TABLE chat_access (chat BLOB PRIMARY KEY);
CREATE TABLE listed_chats (chat BLOB PRIMARY KEY);
CREATE TABLE entries (chat BLOB NOT NULL, device BLOB NOT NULL, event BLOB NOT NULL, feature INTEGER NOT NULL, item BLOB NOT NULL, mark INTEGER NOT NULL DEFAULT 0, nr INTEGER NOT NULL, first INTEGER NOT NULL, author BLOB NOT NULL, stamp INTEGER, received INTEGER NOT NULL, payload BLOB NOT NULL, PRIMARY KEY (chat, device, event, feature, item));
CREATE INDEX idx_entries_item ON entries(chat, feature, item, nr);
CREATE UNIQUE INDEX idx_entries_chat_nr ON entries(chat, nr);
CREATE INDEX idx_entries_invalid_location ON entries(nr,chat) WHERE length(chat) != 32 OR nr < 1;
CREATE INDEX idx_items_window ON items(chat, feature, place, is_damage, item);
CREATE INDEX idx_items_count ON items(chat, primary_device, count, place, item, unread) WHERE unread>0;
CREATE INDEX idx_items_unread ON items(chat, unread) WHERE unread>0;
CREATE INDEX idx_items_effect ON items(chat,effect_chat) WHERE effect_chat IS NOT NULL;
CREATE INDEX idx_items_generation ON items(chat,generation);
CREATE INDEX idx_rank_changed ON ranks(chat,generation,feature,item,nr);
CREATE INDEX idx_rank_order ON ranks(chat,generation,feature,item,role,bucket,stamp,device,event) WHERE role IS NOT NULL;
CREATE TABLE sent (chat BLOB NOT NULL, operation TEXT NOT NULL, action_id TEXT NOT NULL, device BLOB NOT NULL, event BLOB NOT NULL, nr INTEGER NOT NULL DEFAULT 0, fingerprint BLOB NOT NULL, PRIMARY KEY (chat, operation, action_id));
CREATE INDEX idx_sent_entry ON sent(chat, device, event);
CREATE TABLE drafts (feature INTEGER NOT NULL, chat BLOB NOT NULL, item BLOB NOT NULL, action_id TEXT NOT NULL, text TEXT NOT NULL, base_nr INTEGER NOT NULL, base_fp BLOB NOT NULL, PRIMARY KEY (feature, chat, item, action_id));
CREATE TABLE author_block_counters (audience_id BLOB NOT NULL, author_device BLOB NOT NULL, entry_count INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (audience_id, author_device));
CREATE TABLE sender_keys_store (id INTEGER PRIMARY KEY CHECK (id = 1), payload BLOB NOT NULL);
CREATE TABLE last_counts (chat BLOB NOT NULL, device BLOB NOT NULL, count INTEGER NOT NULL, PRIMARY KEY (chat, device)) WITHOUT ROWID;
CREATE TABLE sync_records (
    a BLOB NOT NULL, id BLOB NOT NULL, signer BLOB NOT NULL, kind INTEGER NOT NULL,
    received INTEGER NOT NULL, damage BLOB,
    event BLOB, author_seq INTEGER, hour INTEGER, sender BLOB, key_id BLOB, recipient BLOB,
    status INTEGER NOT NULL, unavailable INTEGER NOT NULL DEFAULT 0,
    size INTEGER NOT NULL, charge INTEGER NOT NULL, own INTEGER NOT NULL, delivered INTEGER NOT NULL DEFAULT 0,
    seq INTEGER, origin BLOB, raw BLOB NOT NULL,
    UNIQUE(a,id)
);
CREATE INDEX sync_signer ON sync_records(signer,a,id);
CREATE INDEX sync_by_kind ON sync_records(a,signer,kind);
CREATE INDEX sync_recheck ON sync_records(a,signer,id) WHERE status>1;
CREATE INDEX sync_seal_candidates ON sync_records(a,signer,id) WHERE status=1;
CREATE INDEX sync_held ON sync_records(a,signer,event,author_seq DESC,id) WHERE status=2;
CREATE INDEX sync_reason ON sync_records(a,status,signer,author_seq,id);
CREATE INDEX sync_key_wait ON sync_records(a,sender,key_id,id) WHERE status=3;
CREATE INDEX sync_wraps ON sync_records(a,sender,key_id,id) WHERE kind=1;
CREATE INDEX sync_wrap_page ON sync_records(a,sender,id) WHERE kind=1;
CREATE INDEX sync_coverage ON sync_records(a,recipient,sender,key_id,signer,id)
    WHERE kind=1 AND damage IS NULL;
CREATE INDEX sync_edges ON sync_records(a,signer,recipient,sender,id)
    WHERE kind=1 AND damage IS NULL;
CREATE UNIQUE INDEX sync_push ON sync_records(a,seq) WHERE seq IS NOT NULL;
CREATE INDEX sync_unconfirmed ON sync_records(a,seq)
    WHERE seq IS NOT NULL AND own=1 AND delivered=0;
CREATE TABLE sync_winners (
    a BLOB NOT NULL, signer BLOB NOT NULL, event BLOB NOT NULL, id BLOB NOT NULL,
    PRIMARY KEY(a,signer,event)
);
CREATE VIEW accepted_entries AS
    SELECT w.rowid AS rowid, w.a AS audience_id, w.signer AS author_device,
           w.event AS event_id, r.raw AS envelope_cbor, w.id AS entry_hash,
           r.delivered, r.hour, r.unavailable
      FROM sync_winners w JOIN sync_records r ON r.a=w.a AND r.id=w.id;
CREATE INDEX sync_primary ON items(chat,primary_device,primary_event);
CREATE TABLE sync_bodies (a BLOB PRIMARY KEY, body BLOB) WITHOUT ROWID;
CREATE TABLE sync_attestations (
    a BLOB NOT NULL, signer BLOB NOT NULL, id BLOB NOT NULL,
    PRIMARY KEY(a,signer)
) WITHOUT ROWID;
CREATE TABLE sync_lefts (
    a BLOB NOT NULL, signer BLOB NOT NULL, person BLOB NOT NULL, id BLOB,
    PRIMARY KEY(a,signer,person)
) WITHOUT ROWID;
CREATE UNIQUE INDEX sync_left_record ON sync_lefts(a,id) WHERE id IS NOT NULL;
CREATE TABLE sync_seals (
    a BLOB NOT NULL, target BLOB NOT NULL, event BLOB NOT NULL, id BLOB NOT NULL,
    sealer BLOB NOT NULL, seal_id BLOB NOT NULL,
    PRIMARY KEY(a,target,event,id,sealer,seal_id)
) WITHOUT ROWID;
CREATE INDEX sync_seal_source ON sync_seals(a,seal_id,event,id);
CREATE TABLE sync_keys (
    a BLOB NOT NULL, s INTEGER NOT NULL, k BLOB NOT NULL,
    PRIMARY KEY(a,s,k)
) WITHOUT ROWID;
CREATE TABLE sync_dir (
    a BLOB NOT NULL, s INTEGER NOT NULL, lo BLOB NOT NULL,
    n INTEGER NOT NULL CHECK(n>0), state BLOB NOT NULL CHECK(length(state)=2048),
    PRIMARY KEY(a,s,lo)
) WITHOUT ROWID;
CREATE TABLE sync_audiences (
    a BLOB PRIMARY KEY, high INTEGER NOT NULL DEFAULT 0, unconfirmed INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE sync_charges (
    a BLOB NOT NULL, signer BLOB NOT NULL, n INTEGER NOT NULL, bytes INTEGER NOT NULL,
    PRIMARY KEY(a,signer)
) WITHOUT ROWID;
CREATE TABLE sync_wait (
    a BLOB NOT NULL, signer BLOB NOT NULL, peer BLOB NOT NULL, observed INTEGER NOT NULL,
    restart INTEGER, PRIMARY KEY(a,signer,peer)
) WITHOUT ROWID;
CREATE INDEX sync_wait_peer ON sync_wait(a,peer,signer);
CREATE TABLE sync_leave (
    a BLOB NOT NULL, operation TEXT NOT NULL, action_id TEXT NOT NULL, fingerprint BLOB NOT NULL,
    id BLOB NOT NULL, unconfirmed INTEGER NOT NULL,
    PRIMARY KEY(a,operation,action_id)
) WITHOUT ROWID;
CREATE TABLE sync_installed (
    a BLOB NOT NULL, sender BLOB NOT NULL, key_id BLOB NOT NULL,
    PRIMARY KEY(a,sender,key_id)
) WITHOUT ROWID;
CREATE TABLE sync_jobs (
    kind INTEGER NOT NULL, a BLOB NOT NULL, signer BLOB NOT NULL,
    generation INTEGER NOT NULL, cursor BLOB NOT NULL,
    n INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0, proof BLOB, next_proof BLOB,
    PRIMARY KEY(kind,a,signer)
) WITHOUT ROWID;
CREATE UNIQUE INDEX sync_generation ON sync_jobs(generation);
