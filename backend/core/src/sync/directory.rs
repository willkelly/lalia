//! One lower-bound directory for all three ordered sets (sync-3c §§8–9).
use crate::db::{Connection, Transaction};
use anyhow::{Context, Result, ensure};
use lalia_proto::ids::{AudienceId, EntryHash};
use lalia_proto::sync::{Fingerprint, Key, Range, Set};
use rusqlite::{OptionalExtension, params};

use super::{Damaged, Read, Target, erasing};

const K: usize = 1_000;
// Strictly above every possible key, including the all-ones id.
const END: [u8; 41] = [255; 41];

/// LtHash: 1024 wrapping little-endian lanes. Only the checksum leaves the store.
struct Sum([u16; 1024]);

impl Sum {
    fn read(bytes: &[u8]) -> Result<Self> {
        let bytes: &[u8; 2048] = bytes.try_into()?;
        Ok(Self(std::array::from_fn(|i| {
            u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])
        })))
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0; 2048];
        for (dest, lane) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(&self.0) {
            *dest = lane.to_le_bytes();
        }
        bytes
    }

    fn contribution(id: EntryHash) -> Result<Self> {
        let mut bytes = [0; 2048];
        blake3::Hasher::new()
            .update(id.as_bytes())
            .finalize_xof()
            .fill(&mut bytes);
        Self::read(&bytes)
    }

    fn add(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a = a.wrapping_add(*b);
        }
    }

    fn subtract(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a = a.wrapping_sub(*b);
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Chunk {
    pub lower: Key,
    pub count: u64,
    pub state: Vec<u8>,
}

struct Total {
    n: u64,
    sum: Sum,
}

impl Total {
    fn empty() -> Self {
        Self {
            n: 0,
            sum: Sum([0; 1024]),
        }
    }

    fn add(&mut self, n: u64, sum: &Sum) -> Result<()> {
        self.n = self.n.checked_add(n).context("directory overflow")?;
        self.sum.add(sum);
        Ok(())
    }

    fn remove(&mut self, n: u64, sum: &Sum) -> Result<()> {
        self.n = self.n.checked_sub(n).context("directory underflow")?;
        self.sum.subtract(sum);
        Ok(())
    }
}

pub(crate) struct Directory<'a> {
    db: &'a Connection,
    a: AudienceId,
    set: Set,
}

impl Directory<'_> {
    fn seek(&self, sql: &'static str, key: &[u8]) -> Result<Option<Chunk>> {
        let row = self
            .db
            .query_row(sql, params![self.a.as_bytes(), self.set as u8, key], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    crate::schema::read_u64(r, 1)?,
                    r.get(2)?,
                ))
            })
            .optional()?;
        row.map(|(lo, count, state)| {
            Ok(Chunk {
                lower: Key::parse(self.set, &lo).context("bad directory separator")?,
                count,
                state,
            })
        })
        .transpose()
    }

    pub(crate) fn floor(&self, k: &[u8]) -> Result<Option<Chunk>> {
        self.seek(
            "SELECT lo,n,state FROM sync_dir WHERE a=? AND s=? AND lo<=? ORDER BY lo DESC LIMIT 1",
            k,
        )
    }

    pub(crate) fn next(&self, k: &[u8]) -> Result<Option<Chunk>> {
        self.seek(
            "SELECT lo,n,state FROM sync_dir WHERE a=? AND s=? AND lo>? ORDER BY lo LIMIT 1",
            k,
        )
    }

    fn put(&self, lo: Key, total: &Total) -> Result<()> {
        self.db.execute(
            "INSERT INTO sync_dir(a,s,lo,n,state) VALUES(?,?,?,?,?)
             ON CONFLICT(a,s,lo) DO UPDATE SET n=excluded.n,state=excluded.state",
            params![
                self.a.as_bytes(),
                self.set as u8,
                lo.bytes(),
                i64::try_from(total.n)?,
                total.sum.bytes()
            ],
        )?;
        Ok(())
    }

    fn drop_chunk(&self, lo: Key) -> Result<()> {
        let removed = self.db.execute(
            "DELETE FROM sync_dir WHERE a=? AND s=? AND lo=?",
            params![self.a.as_bytes(), self.set as u8, lo.bytes()],
        )?;
        ensure!(removed == 1, "missing directory separator");
        Ok(())
    }

    // A single keyset loop for partial runs, whole chunks and the prefix
    // needed to split. The optional separator itself is never folded.
    fn fold(
        &self,
        mut lo: Vec<u8>,
        hi: &[u8],
        whole: bool,
        total: &mut Total,
        split_at: Option<u64>,
    ) -> Result<Option<Key>> {
        let mut after = false;
        while lo.as_slice() < hi {
            let sql = match (whole, after) {
                (true, false) => {
                    "SELECT lo,n,state FROM sync_dir WHERE a=? AND s=? AND lo>=? AND lo<? ORDER BY lo LIMIT ?"
                }
                (true, true) => {
                    "SELECT lo,n,state FROM sync_dir WHERE a=? AND s=? AND lo>? AND lo<? ORDER BY lo LIMIT ?"
                }
                (false, false) => {
                    "SELECT k FROM sync_keys WHERE a=(SELECT short FROM names WHERE id=?) AND s=? AND k>=? AND k<? ORDER BY k LIMIT ?"
                }
                (false, true) => {
                    "SELECT k FROM sync_keys WHERE a=(SELECT short FROM names WHERE id=?) AND s=? AND k>? AND k<? ORDER BY k LIMIT ?"
                }
            };
            let mut stmt = self.db.prepare(sql)?;
            let mut rows = stmt.query(params![
                self.a.as_bytes(),
                self.set as u8,
                lo,
                hi,
                i64::try_from(K)?
            ])?;
            let mut seen = 0;
            while let Some(row) = rows.next()? {
                let raw = row.get_ref(0)?.as_blob()?;
                if whole {
                    total.add(
                        crate::schema::read_u64(row, 1)?,
                        &Sum::read(row.get_ref(2)?.as_blob()?)?,
                    )?;
                } else {
                    let key = Key::parse(self.set, raw).context("bad comparison key")?;
                    if split_at == Some(total.n) {
                        return Ok(Some(key));
                    }
                    total.add(1, &Sum::contribution(key.id())?)?;
                }
                seen += 1;
                if seen == K {
                    lo = raw.to_vec();
                }
            }
            if seen < K {
                break;
            }
            after = true;
        }
        Ok(None)
    }

    fn change(&self, key: Key, insert: bool) -> Result<()> {
        ensure!(self.set.contains(key), "wrong comparison set");
        let k = key.bytes();
        let sql = if insert {
            "INSERT OR IGNORE INTO sync_keys(a,s,k) VALUES(?,?,?)"
        } else {
            "DELETE FROM sync_keys WHERE a=? AND s=? AND k=?"
        };
        // IGNORE would also swallow a chat without a number.
        let a = crate::names::find(self.db, self.a.as_bytes())?.context("chat without a number")?;
        let changed = self.db.execute(sql, params![a, self.set as u8, k])?;
        if insert && changed == 0 {
            // The record had lost its sequence, or itself. Its key stayed
            // and still counts here.
            return Ok(());
        }
        ensure!(changed == 1, "missing comparison key");
        let mut lo = self.set.minimum();
        let mut total = Total::empty();
        if let Some(chunk) = self.floor(&k)? {
            lo = chunk.lower;
            total = Total {
                n: chunk.count,
                sum: Sum::read(&chunk.state)?,
            };
        } else {
            ensure!(insert && self.next(&k)?.is_none(), "missing initial chunk");
        }
        let contribution = Sum::contribution(key.id())?;
        let capacity = u64::try_from(K)?;
        if insert {
            total.add(1, &contribution)?;
        } else {
            total.remove(1, &contribution)?;
            if total.n < capacity / 2 {
                let neighbour = if let Some(right) = self.next(&k)? {
                    Some(right)
                } else {
                    self.seek("SELECT lo,n,state FROM sync_dir WHERE a=? AND s=? AND lo<? ORDER BY lo DESC LIMIT 1", &lo.bytes())?
                };
                if let Some(other) = neighbour {
                    total.add(other.count, &Sum::read(&other.state)?)?;
                    self.drop_chunk(lo.max(other.lower))?;
                    lo = lo.min(other.lower);
                } else if total.n == 0 {
                    return self.drop_chunk(lo);
                }
            }
        }
        if total.n <= 2 * capacity {
            return self.put(lo, &total);
        }
        let mut left = Total::empty();
        let separator = self
            .fold(lo.bytes(), &END, false, &mut left, Some(total.n / 2))?
            .context("missing median key")?;
        total.remove(left.n, &left.sum)?;
        self.put(lo, &left)?;
        self.put(separator, &total)
    }

    fn fingerprint(&self, range: Range) -> Result<Fingerprint> {
        let mut total = Total::empty();
        let min = self.set.minimum();
        let mut lo = range.lower().unwrap_or(min).bytes();
        let hi = range.upper().map_or_else(|| END.to_vec(), Key::bytes);
        if lo < hi
            && lo != min.bytes()
            && let Some(first) = self.floor(&lo)?
            && first.lower.bytes() < lo
        {
            let end = self
                .next(&lo)?
                .map_or_else(|| hi.clone(), |row| row.lower.bytes().min(hi.clone()));
            self.fold(lo, &end, false, &mut total, None)?;
            lo = end;
        }
        if lo < hi {
            let end = match range.upper() {
                None => hi.clone(),
                Some(_) => self
                    .floor(&hi)?
                    .map_or_else(|| hi.clone(), |row| row.lower.bytes()),
            };
            self.fold(lo, &end, true, &mut total, None)?;
            self.fold(end, &hi, false, &mut total, None)?;
        }
        Ok(Fingerprint {
            count: total.n,
            digest: *blake3::hash(&total.sum.bytes()).as_bytes(),
        })
    }
}

pub(super) fn holds(db: &Connection, a: AudienceId, set: Set, key: Key) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM sync_keys WHERE a=(SELECT short FROM names WHERE id=?) AND s=? AND k=?",
        )?
        .exists(params![a.as_bytes(), set as u8, key.bytes()])?)
}

pub(super) fn change(
    tx: &Transaction<'_>,
    a: AudienceId,
    set: Set,
    key: Key,
    insert: bool,
) -> Result<()> {
    Directory { db: tx, a, set }.change(key, insert)
}

impl Read<'_> {
    pub fn fingerprint(&self, a: AudienceId, range: Range) -> Result<Fingerprint> {
        ensure!(!erasing(self.db, a)?, "preparing chat");
        self.directory(a, range.set()).fingerprint(range)
    }

    pub(crate) fn directory(&self, a: AudienceId, set: Set) -> Directory<'_> {
        Directory {
            db: self.db,
            a,
            set,
        }
    }

    /// Keys with the sequence of their records, descending. The cursor is
    /// the last returned full key, excluded from the next page.
    pub fn keys(
        &self,
        a: AudienceId,
        range: Range,
        before: Option<Key>,
        limit: usize,
    ) -> Result<Vec<(Key, i64)>> {
        ensure!(!erasing(self.db, a)?, "preparing chat");
        ensure!(
            (1..=K).contains(&limit) && before.is_none_or(|k| range.contains(k)),
            "invalid key page"
        );
        let set = range.set();
        let lo = range.lower().unwrap_or(set.minimum()).bytes();
        let hi = before
            .or(range.upper())
            .map_or_else(|| END.to_vec(), Key::bytes);
        let mut stmt = self.db.prepare(
            "SELECT k,(SELECT seq FROM sync_records r INDEXED BY sync_ids
                       WHERE r.a=c.a AND substr(r.id,1,6)=substr(c.k,-32,6) AND r.id=substr(c.k,-32))
             FROM sync_keys c WHERE a=(SELECT short FROM names WHERE id=?) AND s=? AND k>=? AND k<? ORDER BY k DESC LIMIT ?",
        )?;
        let mut rows = stmt.query(params![
            a.as_bytes(),
            set as u8,
            lo,
            hi,
            i64::try_from(limit)?
        ])?;
        let mut keys = Vec::new();
        while let Some(row) = rows.next()? {
            let key = Key::parse(set, row.get_ref(0)?.as_blob()?).context("bad comparison key")?;
            let Some(sequence) = row.get(1)? else {
                return Err(Damaged {
                    audience: a,
                    target: Target::Key(set, key),
                    raw_hash: *blake3::hash(&key.bytes()).as_bytes(),
                }
                .into());
            };
            keys.push((key, sequence));
        }
        Ok(keys)
    }
}
