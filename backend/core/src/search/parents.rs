//! A reply can be read before the item it answers. Remember no child or
//! text. A hash collision can cost a walk but cannot make anything match.
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;

const LIMIT: usize = 65_536;

#[derive(Clone, Debug, Default)]
pub(super) struct Missing {
    keys: HashSet<u64>,
    overflow: bool,
    pub repeat: bool,
}

fn hash(key: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    hash.finish()
}

impl Missing {
    fn remember(&mut self, key: &[u8]) {
        if self.keys.len() < LIMIT {
            self.keys.insert(hash(key));
        } else {
            self.overflow |= !self.keys.contains(&hash(key));
        }
    }

    pub fn watching(&self) -> bool {
        !self.repeat && !self.keys.is_empty()
    }

    pub fn arrived(&mut self, key: &[u8], possible: impl FnOnce() -> Result<bool>) -> Result<()> {
        if self.keys.contains(&hash(key)) || self.overflow && possible()? {
            self.repeat = true;
        }
        Ok(())
    }
}

impl Source {
    pub(super) fn parent<F: FeatureDef>(
        &self,
        db: &Connection,
        chat: AudienceId,
        row: &Candidate<'_>,
        query: &Query,
        missing: &mut Missing,
    ) -> Look<Vec<u8>> {
        let (Query::Data(filter), Some(key)) = (query, row.after) else {
            return Ok(Ok(None));
        };
        if !filter.needs_parent(row, key) {
            return Ok(Ok(None));
        }
        // The caller checked readiness in this snapshot. Verify one item,
        // never the rest of a thread.
        let ready = ChatStatus::Ready {
            version: self.view_version,
        };
        let page = self.verified::<F>(db, chat, ready, key);
        let mut page = match page {
            Ok(page) => page,
            Err(WindowReadError::StoreIntegrity(_)) => return Ok(Err(Unreadable)),
            Err(error @ WindowReadError::Store(_)) => return Err(error.into()),
        };
        Ok(match page.rows.pop() {
            Some(WindowRow::Item { view, .. }) => {
                Ok((view.status == ItemStatus::Shown).then_some(view.data))
            }
            Some(WindowRow::NotShown { .. }) => Err(Unreadable),
            None => {
                missing.remember(key);
                Ok(None)
            }
        })
    }
}
