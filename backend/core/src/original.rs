//! The one copy of what somebody wrote. A readable entry keeps its payload
//! and what only its writer could make. All else that was signed stands in the
//! columns of its row, so the original is made again from them, byte for byte.
//! Any other record keeps the bytes that came.
use crate::db::{Connection, Transaction};
use crate::names::{self, Short};
use anyhow::{Context, Result, ensure};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, KeyId, NetworkId, Nonce};
use lalia_proto::sender_keys::{
    CryptoError, PersistedKeyBook, SymmetricKey, decrypt_with_key, encrypt_with_key,
};
use lalia_proto::sync::Hour;
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody, FeatureLabel};
use lalia_proto::wire::{EnvelopeFields, SignedEnvelope, decode, encode};
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

/// The keys to the saved records. A key id is a digest of its key, so a key
/// from a transaction that is rolled back can stay.
#[derive(Default)]
pub(crate) struct Keys {
    network: OnceCell<NetworkId>,
    held: RefCell<BTreeMap<KeyId, SymmetricKey>>,
}

impl Keys {
    /// Every record of a store belongs to its one network.
    pub(crate) fn unlock(&self, network: NetworkId, book: &PersistedKeyBook) {
        self.network.get_or_init(|| network);
        self.add(book);
    }

    pub(crate) fn add(&self, book: &PersistedKeyBook) {
        let mut keys = self.held.borrow_mut();
        for saved in &book.keys {
            let key = SymmetricKey::from_bytes(*saved.key_bytes);
            if key.key_id() == saved.key_id {
                keys.insert(saved.key_id, key);
            }
        }
    }
}

/// The book has the key of every record that is saved as readable. Without it
/// the store cannot be trusted, and no other device can help. That says
/// nothing about the record.
fn with_key<T>(
    db: &Connection,
    id: KeyId,
    run: impl FnOnce(&SymmetricKey) -> Result<T, CryptoError>,
) -> Result<T> {
    let keys = db.keys.held.borrow();
    let key = keys.get(&id).ok_or_else(|| db.health.unreadable())?;
    run(key).map_err(|e| anyhow::anyhow!("saved record: {e:?}"))
}

/// What is signed and has no column of its own.
#[derive(Encode, Decode)]
#[cbor(array)]
struct Proof {
    #[n(0)]
    signature: ByteArray<64>,
    #[n(1)]
    nonce: Nonce,
    #[n(2)]
    stream: Short,
    #[n(3)]
    feature: FeatureLabel,
    #[n(4)]
    blob_hash: Option<BlobHash>,
}

/// What is signed and stands in columns.
pub(crate) struct Columns {
    pub audience: AudienceId,
    pub signer: DeviceId,
    pub event: EventId,
    pub key_id: KeyId,
    pub hour: Hour,
    pub sequence: u64,
}

pub(crate) fn make(db: &Connection, c: &Columns, proof: &[u8], body: &[u8]) -> Result<Vec<u8>> {
    let p: Proof = decode(proof)?;
    let network = *db.keys.network.get().context("store without a network")?;
    let ciphertext = with_key(db, c.key_id, |key| {
        encrypt_with_key(
            key, network, c.audience, c.signer, c.key_id, c.event, p.nonce, body,
        )
    })?;
    let payload = encode(&EncryptedEntryBody {
        network_id: network,
        audience_id: c.audience,
        event_id: c.event,
        key_id: c.key_id,
        nonce: p.nonce,
        ciphertext: ciphertext.into(),
        blob_hash: p.blob_hash,
        feature: Some(p.feature),
        author_seq: Some(c.sequence),
        stream_id: Some(names::fixed(db, p.stream)?),
        hour: Some(c.hour.value()),
        erase: Default::default(),
    })?;
    let made = SignedEnvelope::from_fields(EnvelopeFields {
        domain: DOMAIN_ENTRY.to_owned(),
        signer: c.signer,
        payload: payload.into(),
        signature: p.signature,
    })?;
    Ok(made.as_bytes().to_vec())
}

/// How a record is saved: its bytes, or its proof and its payload.
#[derive(Default)]
pub(crate) struct Kept<'a> {
    pub raw: Option<&'a [u8]>,
    pub proof: Option<Vec<u8>>,
    pub body: Option<&'a [u8]>,
}

impl<'a> Kept<'a> {
    pub(crate) fn whole(envelope: &'a SignedEnvelope) -> Self {
        Self {
            raw: Some(envelope.as_bytes()),
            ..Self::default()
        }
    }

    /// Take the original apart, but only if exactly the same comes out again.
    pub(crate) fn parts(
        tx: &Transaction<'_>,
        envelope: &'a SignedEnvelope,
        payload: &'a [u8],
    ) -> Result<Self> {
        let whole = Self::whole(envelope);
        let b: EncryptedEntryBody = decode(&envelope.payload)?;
        if b.erase.present() {
            return Ok(whole);
        }
        let (Some(hour), Some(sequence), Some(feature), Some(stream)) = (
            b.hour.and_then(Hour::new),
            b.author_seq,
            b.feature,
            b.stream_id,
        ) else {
            return Ok(whole);
        };
        let proof = encode(&Proof {
            signature: envelope.signature,
            nonce: b.nonce,
            stream: names::number(tx, &stream)?,
            feature,
            blob_hash: b.blob_hash,
        })?;
        let columns = Columns {
            audience: b.audience_id,
            signer: envelope.signer,
            event: b.event_id,
            key_id: b.key_id,
            hour,
            sequence,
        };
        match make(tx, &columns, &proof, payload) {
            Ok(made) if made == envelope.as_bytes() => {}
            Ok(_) | Err(_) => return Ok(whole),
        }
        Ok(Self {
            raw: None,
            proof: Some(proof),
            body: Some(payload),
        })
    }
}

/// Open an original that was kept whole.
pub(crate) fn open(db: &Connection, raw: &[u8]) -> Result<Vec<u8>> {
    let envelope = SignedEnvelope::from_bytes(raw)?;
    ensure!(envelope.domain == DOMAIN_ENTRY, "not an entry");
    let b: EncryptedEntryBody = decode(&envelope.payload)?;
    with_key(db, b.key_id, |key| {
        decrypt_with_key(
            key,
            b.network_id,
            b.audience_id,
            envelope.signer,
            b.key_id,
            b.event_id,
            b.nonce,
            &b.ciphertext,
        )
    })
}

/// None for an original that is damaged. A missing key or a disk that does not
/// answer is no such thing: then nothing here can be judged.
pub(crate) fn opened(db: &Connection, raw: &[u8]) -> Result<Option<Vec<u8>>> {
    match open(db, raw) {
        Ok(payload) => Ok(Some(payload)),
        Err(error) if error.is::<crate::Unreadable>() || error.is::<rusqlite::Error>() => {
            Err(error)
        }
        Err(_) => Ok(None),
    }
}

/// For a caller that reads rows and so has the errors of SQLite.
pub(crate) fn failed(error: anyhow::Error) -> rusqlite::Error {
    error.downcast().unwrap_or_else(|error| {
        let cause = match error.downcast::<crate::Unreadable>() {
            Ok(unreadable) => unreadable.into(),
            Err(error) => error.into(),
        };
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, cause)
    })
}

/// What an entry says, from the columns of its record. None if the record is
/// gone, marked as damaged, or cannot be opened: the entry then stays as it is
/// until a good copy is back.
pub(crate) fn content(
    db: &Connection,
    r: &rusqlite::Row<'_>,
    at: usize,
) -> rusqlite::Result<Option<Vec<u8>>> {
    if r.get::<_, Option<bool>>(at)? != Some(true) {
        return Ok(None);
    }
    if r.get(at + 1)? {
        return Ok(Some(Vec::new()));
    }
    if r.get_ref(at + 2)? != rusqlite::types::ValueRef::Null {
        let number = crate::schema::read_u64(r, at + 2)?;
        let (record, event) = (r.get(at + 3)?, EventId::from_bytes(r.get(at + 4)?));
        return crate::page::content(db, record, number, event).map_err(failed);
    }
    let body: Option<Vec<u8>> = r.get(at + 5)?;
    let raw: Option<Vec<u8>> = r.get(at + 6)?;
    match (body, raw) {
        (None, Some(raw)) => opened(db, &raw).map_err(failed),
        (body, _) => Ok(body),
    }
}

/// What `content` reads, of `entries e LEFT JOIN sync_records r`. A page has
/// messages of its own chat and signer only.
macro_rules! content_columns {
    () => {
        "CASE WHEN r.record_no>0 THEN r.damage IS NULL AND (e.number IS NULL OR (r.a=e.chat AND r.signer=e.device)) END,
         r.unavailable,e.number,e.record,e.event,r.body,r.raw"
    };
}
pub(crate) use content_columns;

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use lalia_proto::sync_gate::sign_encrypted_entry;
    use rusqlite::params;
    use std::fmt::Write;

    fn network() -> NetworkId {
        NetworkId::from_bytes([7; 32])
    }

    fn store() -> Connection {
        let db = Connection::new(rusqlite::Connection::open_in_memory().unwrap());
        db.raw().execute_batch(crate::names::TABLES).unwrap();
        db
    }

    /// Every field that can be left out, there or not.
    fn entries() -> impl Iterator<Item = (SignedEnvelope, [u8; 32], Vec<u8>)> {
        let signer = SigningKey::from_bytes(&[3; 32]);
        let texts = [0, 1, 40, 300, 70_000];
        (0..32u8).flat_map(move |fields| {
            let signer = signer.clone();
            texts.into_iter().map(move |length| {
                let has = |bit: u8| fields & (1 << bit) != 0;
                let secret = [fields; 32];
                let key = SymmetricKey::from_bytes(secret);
                let (audience, event) = (
                    AudienceId::from_bytes([fields; 32]),
                    EventId::from_bytes([5; 16]),
                );
                let nonce = Nonce::from_bytes([9; 12]);
                let device = DeviceId::from_bytes(signer.verifying_key().to_bytes());
                let said = vec![fields; length];
                let ciphertext = encrypt_with_key(
                    &key,
                    network(),
                    audience,
                    device,
                    key.key_id(),
                    event,
                    nonce,
                    &said,
                )
                .unwrap();
                let hour = if length % 2 == 0 { 495_000 } else { -3 };
                let body = EncryptedEntryBody {
                    network_id: network(),
                    audience_id: audience,
                    event_id: event,
                    key_id: key.key_id(),
                    nonce,
                    ciphertext: ciphertext.into(),
                    blob_hash: has(0).then(|| BlobHash::from_bytes([8; 32])),
                    feature: has(1).then(|| {
                        FeatureLabel::from_tag(
                            u32::from(fields % 8) + u32::from(fields % 2) * 70_000,
                        )
                    }),
                    author_seq: has(2).then_some(1 << fields),
                    stream_id: has(3).then_some([6; 16]),
                    hour: has(4).then_some(hour),
                    erase: Default::default(),
                };
                (sign_encrypted_entry(&signer, &body).unwrap(), secret, said)
            })
        })
    }

    fn hold(db: &Connection, secret: [u8; 32]) {
        db.keys.network.get_or_init(network);
        let key = SymmetricKey::from_bytes(secret);
        db.keys.held.borrow_mut().insert(key.key_id(), key);
    }

    #[test]
    fn whatever_is_kept_comes_out_as_it_came() {
        for (envelope, secret, said) in entries() {
            let mut db = store();
            hold(&db, secret);
            let tx = db.transaction().unwrap();
            let b: EncryptedEntryBody = decode(&envelope.payload).unwrap();
            let all = [b.author_seq.is_some(), b.stream_id.is_some()]
                .into_iter()
                .chain([b.feature.is_some(), b.hour.is_some()])
                .all(|there| there);
            let kept = Kept::parts(&tx, &envelope, &said).unwrap();
            assert_eq!(kept.raw.is_none(), all);
            assert_eq!(open(&tx, envelope.as_bytes()).unwrap(), said);
            // Something else than what was signed is never taken for it.
            let other = [&said[..], b"x"].concat();
            let other = Kept::parts(&tx, &envelope, &other).unwrap();
            assert_eq!(other.raw, Some(envelope.as_bytes()));
            if let Some(raw) = kept.raw {
                assert_eq!(raw, envelope.as_bytes());
                assert!(kept.proof.is_none() && kept.body.is_none());
            }
        }
    }

    #[test]
    fn a_failed_name_read_does_not_damage_an_original() {
        use crate::sync::Record;
        use lalia_proto::seal::entry_envelope_hash;
        use rusqlite::ffi::SQLITE_IOERR_READ;

        let mut db = store();
        db.raw()
            .execute_batch(include_str!("sync/schema.sql"))
            .unwrap();
        let (env, secret, said) = entries()
            .find(|(env, _, _)| {
                let b: EncryptedEntryBody = decode(&env.payload).unwrap();
                b.author_seq.is_some()
                    && b.stream_id.is_some()
                    && b.hour.is_some()
                    && b.feature.is_some()
            })
            .unwrap();
        hold(&db, secret);
        let tx = db.transaction().unwrap();
        let b: EncryptedEntryBody = decode(&env.payload).unwrap();
        let kept = Kept::parts(&tx, &env, &said).unwrap();
        let stream = names::number(&tx, &b.stream_id.unwrap()).unwrap();
        let chat = names::number(&tx, b.audience_id.as_bytes()).unwrap();
        let device = names::number(&tx, env.signer.as_bytes()).unwrap();
        let key = names::number(&tx, b.key_id.as_bytes()).unwrap();
        let id = entry_envelope_hash(&env);
        let sequence = i64::try_from(b.author_seq.unwrap()).unwrap();
        let size = i64::try_from(env.as_bytes().len()).unwrap();
        tx.execute(
            "INSERT INTO sync_records(a,id,signer,kind,event,author_seq,hour,sender,key_id,status,size,charge,own,proof,body)
             VALUES(?1,?2,?3,0,?4,?5,?6,?3,?7,1,?8,0,0,?9,?10)",
            params![chat, id.as_bytes(), device, b.event_id.as_bytes(), sequence,
                b.hour, key, size, kept.proof.unwrap(), kept.body],
        ).unwrap();
        tx.commit().unwrap();
        for name in [chat, stream] {
            db.known.clear();
            db.known.read.fail.set(Some(name));
            let error = Record::read(&db, 1).expect_err("I/O failure returned a record");
            let sql = error.downcast_ref::<rusqlite::Error>().unwrap();
            assert_eq!(
                sql.sqlite_error().unwrap().extended_code.get(),
                SQLITE_IOERR_READ
            );
            assert!(!db.health.is_bad());
            let record = Record::read(&db, 1).unwrap().unwrap();
            assert_eq!(record.damage, None);
            assert_eq!(record.raw, env.as_bytes());
        }
        // A value of the wrong length, on the other hand, is damage.
        db.known.clear();
        db.execute("UPDATE names SET id=X'FF' WHERE short=?", [stream])
            .unwrap();
        let broken = Record::read(&db, 1).unwrap().unwrap();
        assert_ne!(broken.raw, env.as_bytes());
        assert!(SignedEnvelope::from_bytes(&broken.raw).is_err());
    }

    /// Records as earlier versions saved them. Their originals exist nowhere
    /// else, so they have to come out for ever. Only add lines to the file.
    #[test]
    fn saved_examples_come_out_as_they_came() {
        let saved = include_str!("original_examples.txt");
        let mut now = String::new();
        for (envelope, secret, said) in entries() {
            let mut db = store();
            hold(&db, secret);
            let tx = db.transaction().unwrap();
            if let Some(proof) = Kept::parts(&tx, &envelope, &said).unwrap().proof
                && said.len() <= 300
            {
                let [key, proof, body, raw] =
                    [&secret, &proof[..], &said, envelope.as_bytes()].map(hex::encode);
                writeln!(now, "{key} {proof} {body} {raw}").unwrap();
            }
        }
        let new: Vec<_> = now.lines().filter(|&line| !saved.contains(line)).collect();
        assert!(
            new.is_empty(),
            "to be added to the file:\n{}",
            new.join("\n")
        );
        for line in saved.lines() {
            let fields: Vec<_> = (line.split(' ')).map(|f| hex::decode(f).unwrap()).collect();
            let [key, proof, body, raw] = &fields[..] else {
                panic!("{line}")
            };
            let db = store();
            hold(&db, key[..].try_into().unwrap());
            db.execute(
                "INSERT INTO names(short,id) VALUES(1,?)",
                params![[6u8; 16]],
            )
            .unwrap();
            let envelope = SignedEnvelope::from_bytes(raw).unwrap();
            let b: EncryptedEntryBody = decode(&envelope.payload).unwrap();
            let columns = Columns {
                audience: b.audience_id,
                signer: envelope.signer,
                event: b.event_id,
                key_id: b.key_id,
                hour: Hour::new(b.hour.unwrap()).unwrap(),
                sequence: b.author_seq.unwrap(),
            };
            assert_eq!(&make(&db, &columns, proof, body).unwrap(), raw);
        }
    }
}
