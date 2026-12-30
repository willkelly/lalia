//! The package selects revisions. The native editor needs the exact links
//! and damage evidence even when the package drops an unreadable change.
use super::super::dated::{Event, Page, Projection, Range, Winner};
use super::super::{Applied, Body, Operation, Root};
use super::{BUDGET, Error, Fold, Group, Identity, Key, key};
use crate::ChatAuthorId;
use lalia_proto::app::dated;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct Dates {
    // Some(author) means the Create itself is damaged and may need a
    // native Remove even when the reducer returned no records at all.
    damage: BTreeMap<Identity, Option<ChatAuthorId>>,
    projection: Arc<Projection>,
}

impl Dates {
    pub(super) fn inspect<'a>(
        &mut self,
        entries: impl Iterator<Item = &'a mut Operation>,
    ) -> Result<(), Error> {
        for op in entries {
            let create = match (op.item.kind, op.item.root) {
                (dated::CREATE, None) => op.id,
                (dated::EDIT, Some(root)) if root.audience == op.id.audience => root,
                _ => continue,
            };
            let body = op.item.body.as_ref().and_then(|bytes| Body::read(bytes));
            if body.as_ref().and_then(|b| dated::bounds(b.data)).is_none() {
                let author = self.damage.entry(key(create)).or_default();
                if op.item.root.is_none() {
                    *author = Some(op.item.author);
                    // Even an oversized or broken envelope can anchor a
                    // readable edit. Empty Create data is never a valid date.
                    if body.is_none() {
                        op.item.body = Some(Body::encode(&[], &[]).unwrap().into());
                    }
                }
            }
        }
        if self.damage.len() * 512 > BUDGET {
            return Err(Error::TooMuch);
        }
        Ok(())
    }
}

impl Fold {
    pub(super) fn project(&mut self) -> Result<(), Error> {
        let Some(dates) = &mut self.dates else {
            return Ok(());
        };
        let mut projection = Projection::default();
        for (id, group) in &self.groups {
            let Group::Kept(kept) = &**group else {
                continue;
            };
            let (original, shown) = &kept[0];
            if !shown {
                continue;
            }
            let mut visible = kept.iter().filter(|(_, show)| *show);
            let (record, _) = visible.next_back().ok_or(Error::Invalid)?;
            let Some(Key::Interval(from, to)) = record.sort else {
                return Err(Error::Invalid);
            };
            if original.kind != dated::CREATE
                || record.id != original.id && record.kind != dated::EDIT
                || visible.any(|(op, _)| op.id != original.id || op.sort.is_some())
            {
                return Err(Error::Invalid);
            }
            let winner = Winner {
                revision: record.id,
                bounds: (from, to),
                data: &record.data,
            };
            projection
                .reduced(
                    original.id,
                    original.author,
                    dates.damage.contains_key(id),
                    Some(winner),
                )
                .map_err(|_| Error::Invalid)?;
        }
        for (&(audience, device, event, hash), &author) in &dates.damage {
            let Some(author) = author else { continue };
            let create = Root {
                audience,
                device,
                event,
                hash,
            };
            if !self.groups.contains_key(&key(create)) {
                projection
                    .reduced(create, author, true, None)
                    .map_err(|_| Error::Invalid)?;
            }
        }
        dates.projection = Arc::new(projection);
        Ok(())
    }

    pub fn month(&self, applied: &Applied, range: Range) -> Result<Page, Error> {
        let resolve = |create, revision, author, damaged| {
            let Group::Kept(kept) = &**self.groups.get(&key(create))? else {
                return None;
            };
            let (record, _) = kept.iter().find(|(op, _)| op.id == revision)?;
            Some(Event {
                create,
                author,
                revision,
                revision_author: record.author,
                links: record.links.to_vec(),
                damaged,
                body: record.data.clone(),
            })
        };
        applied
            .dated_month(
                range,
                &self.dates.as_ref().ok_or(Error::Invalid)?.projection,
                resolve,
            )
            .map_err(|_| Error::Invalid)
    }
}
