//! A single fallback slice. Do not skip misses in SQL: they count toward
//! the work budget and determine the next exclusive resume key.
use super::*;
use lalia_core::history::search::{Decision, End, Offer};
use std::ops::Bound;

type Key = (u64, Id);

pub(super) fn read(
    db: &Connection,
    scan: &mut Scan<Key>,
    chat: &str,
    literal: &str,
    cancelled: &AtomicBool,
    mut verify: impl FnMut(Key, i64) -> io::Result<()>,
) -> io::Result<Offer<Key>> {
    running(cancelled)?;
    let (op, (depth, event)) = match scan.resume() {
        Some(Bound::Included(key)) => ("<=", key),
        Some(Bound::Excluded(key)) => ("<", key),
        _ => return Err(invalid()),
    };
    let mut stmt = db
        .prepare(&format!(
            "SELECT depth,event,id,octet_length(body),instr(body,?)>0
         FROM search_doc INDEXED BY search_order
         WHERE chat=? AND (depth,event){op}(?,?)
         ORDER BY depth DESC,event DESC"
        ))
        .map_err(sql)?;
    let mut rows = stmt
        .query((literal, chat, depth.to_be_bytes(), event))
        .map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        running(cancelled)?;
        let key = (
            u64::from_be_bytes(row.get(0).map_err(sql)?),
            row.get(1).map_err(sql)?,
        );
        verify(key, row.get(2).map_err(sql)?)?;
        running(cancelled)?;
        let body = usize::try_from(row.get::<_, i64>(3).map_err(sql)?).map_err(|_| invalid())?;
        // Count the chat, depth, event and locator in both the ordering
        // index and the content row. The original was audited separately.
        let bytes = body + 2 * (chat.len() + 8 + 32 + 8);
        let decision = if row.get::<_, bool>(4).map_err(sql)? {
            Decision::Hit
        } else {
            Decision::Miss
        };
        if let Some(offer) = scan.visit(key, bytes, decision).map_err(|_| invalid())? {
            return Ok(offer);
        }
    }
    running(cancelled)?;
    scan.finish(End::Exhausted).map_err(|_| invalid())
}

#[cfg(test)]
mod tests;
