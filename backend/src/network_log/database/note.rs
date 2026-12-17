//! Installation-sealed local recovery, independent of public projection.
use super::*;
use crate::network_log::{MAX_NOTE_COPY, NOTE_COPY};
use rusqlite::OptionalExtension;

pub(super) fn reject_files(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if matches!(
            name.as_encoded_bytes().strip_prefix(NOTE_COPY.as_bytes()),
            Some([] | [b'.', ..])
        ) {
            return Err(io::Error::other("conflicting local note storage"));
        }
    }
    Ok(())
}

// Only walk the keys and digests on ordinary commits. A separate hash
// keeps this variable-length relation distinct from the control stream.
pub(super) fn commit(db: &Connection, hash: &mut blake3::Hasher) -> io::Result<()> {
    let mut copies = blake3::Hasher::new_derive_key("lalia profile note copies");
    let mut stmt = db
        .prepare("SELECT document,digest FROM note_copy ORDER BY document")
        .map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let document = row
            .get_ref(0)
            .map_err(sql)?
            .as_str()
            .map_err(|_| invalid())?;
        let digest: Id = row.get(1).map_err(sql)?;
        copies.update(&[u8::try_from(document.len()).map_err(|_| invalid())?]);
        copies.update(document.as_bytes());
        copies.update(&digest);
    }
    hash.update(copies.finalize().as_bytes());
    Ok(())
}

fn check(sealed: &[u8], digest: Id) -> io::Result<()> {
    if !(1..=MAX_NOTE_COPY).contains(&sealed.len()) || blake3::hash(sealed).as_bytes() != &digest {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn verify(db: &Connection) -> io::Result<()> {
    let mut stmt = db
        .prepare("SELECT sealed,digest FROM note_copy")
        .map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        check(
            row.get_ref(0)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?,
            row.get(1).map_err(sql)?,
        )?;
    }
    Ok(())
}

pub(super) fn read(db: &Connection, document: &str) -> io::Result<Option<Vec<u8>>> {
    let row: Option<(Vec<u8>, Id)> = db
        .query_row(
            "SELECT sealed,digest FROM note_copy WHERE document=?",
            [document],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sql)?;
    row.map(|(sealed, digest)| {
        check(&sealed, digest)?;
        Ok(sealed)
    })
    .transpose()
}

pub(super) fn replace(db: &Connection, document: &str, sealed: &[u8]) -> io::Result<()> {
    read(db, document)?;
    if !(1..=MAX_NOTE_COPY).contains(&sealed.len()) {
        return Err(invalid());
    }
    db.execute(
        "INSERT INTO note_copy(document,digest,sealed) VALUES(?,?,?)
         ON CONFLICT(document) DO UPDATE SET digest=excluded.digest,sealed=excluded.sealed",
        (document, blake3::hash(sealed).as_bytes(), sealed),
    )
    .map_err(sql)?;
    Ok(())
}
