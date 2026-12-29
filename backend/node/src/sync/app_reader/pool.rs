//! List cleanup runs only on a saving press. Keep decisions tied to the
//! verified history from which they were made, including foreign changes.
use super::*;
use app_writer::{AppAction, AppValue};
use lalia_proto::ids::EntryHash;
use lalia_proto::sync_gate::Erase;

type Key = (DeviceId, EventId, EntryHash);

fn key(id: Root) -> Key {
    (id.device, id.event, id.hash)
}

fn order(op: &Operation) -> Order {
    (op.item.stamp_ms, op.id.device, op.id.event)
}

#[derive(Default)]
struct Evidence {
    removed: BTreeSet<(Key, Key)>,
    titles: BTreeMap<Key, Order>,
}

#[derive(Default)]
struct Oldest {
    count: usize,
    first: BTreeMap<Order, (Root, usize)>,
}

impl Oldest {
    fn offer(&mut self, stamp: i64, id: Root, bytes: usize) {
        self.count += 1;
        self.first.insert((stamp, id.device, id.event), (id, bytes));
        if self.first.len() > Erase::LIMIT {
            self.first.pop_last();
        }
    }

    fn finish(self) -> Vec<(Root, usize)> {
        self.first
            .into_values()
            .take(self.count.div_ceil(4).max(8))
            .collect()
    }
}

pub(in crate::sync) struct Plan {
    at: ReadingAt,
    pub(in crate::sync) entries: Vec<(Root, usize)>,
}

impl Plan {
    pub(in crate::sync) fn current(&self, state: &State, chat: AudienceId) -> Result<bool> {
        let store = &state.store;
        Ok(self.at.history == store.history_token(chat)
            && self.at.head == store.sync()?.trust().roster().body_hash()
            && !store.arrived(chat, FeatureLabel::App, self.at.through, store.arrival()?)?)
    }
}

impl Node {
    pub(in crate::sync) fn list_cleanup(
        &self,
        chat: AudienceId,
        package: &[u8],
        evidence_limit: usize,
        current: impl Fn() -> bool,
    ) -> Result<Plan> {
        let at = View::<Lists>::at(self, chat, &Mutex::default(), true)?;
        let mut evidence = Evidence::default();
        let mut oldest = Oldest::default();
        // A change can be signed before its target. First find all
        // removals and winning titles; then consider local entries only.
        for choosing in [false, true] {
            let mut cursor = None;
            loop {
                let batch = self.app_snapshot(chat, None, &|_| current(), |scan, active| {
                    let Some(mut scan) = scan else {
                        return Ok(Batch::Incomplete);
                    };
                    scan.walk(chat, active, cursor, true, |scan, entry| {
                        let op = &entry.op;
                        let item = &op.item;
                        if item.format != 1
                            || item.package.as_slice() != package
                            || choosing && (op.id.device != self.local || entry.protected)
                        {
                            return Ok(true);
                        }
                        let Some(root) = item.root.filter(|r| r.audience == chat) else {
                            return Ok(true);
                        };
                        let Some((target, value)) =
                            item.body.as_deref().and_then(|b| AppValue::read(b))
                        else {
                            return Ok(true);
                        };
                        if target.is_some_and(|id| id.audience != chat) {
                            return Ok(true);
                        }
                        let discard = match (item.kind, target, value) {
                            (3, Some(add), AppValue::None) => {
                                if choosing {
                                    scan.snapshot.erased(add)?
                                } else {
                                    evidence.removed.insert((key(root), key(add)));
                                    false
                                }
                            }
                            (AppAction::RENAME, None, AppValue::Text(name))
                                if AppAction::valid_title(&name) =>
                            {
                                let winner = evidence.titles.entry(key(root)).or_insert(order(op));
                                *winner = (*winner).max(order(op));
                                choosing && order(op) < *winner
                            }
                            (1, None, AppValue::Text(_)) if choosing => {
                                evidence.removed.contains(&(key(root), key(op.id)))
                            }
                            (2, Some(add), AppValue::Checked(_))
                            | (4, Some(add), AppValue::Text(_))
                                if choosing =>
                            {
                                evidence.removed.contains(&(key(root), key(add)))
                                    || scan.snapshot.erased(add)?
                            }
                            _ => false,
                        };
                        if discard {
                            oldest.offer(item.stamp_ms, op.id, entry.bytes);
                        }
                        // Never act on partial evidence. Bound memory even
                        // if a foreign writer invents millions of targets.
                        Ok(evidence.removed.len() + evidence.titles.len() <= evidence_limit)
                    })
                })?;
                match batch {
                    Batch::Complete => break,
                    Batch::Next(Walk::Signed(next)) => cursor = next,
                    Batch::Next(Walk::Arrivals(_)) | Batch::Incomplete => {
                        bail!("Incomplete cleanup history")
                    }
                }
            }
        }
        Ok(Plan {
            at,
            entries: oldest.finish(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_quarter_rounds_up_and_stops_at_256_names() {
        let entry = |i: usize| {
            let mut event = [0; 16];
            event[8..].copy_from_slice(&u64::try_from(i).unwrap().to_be_bytes());
            Root {
                audience: AudienceId::from_bytes([0; 32]),
                device: DeviceId::from_bytes([1; 32]),
                event: EventId::from_bytes(event),
                hash: EntryHash::from_bytes([2; 32]),
            }
        };
        for (count, expected) in [
            (0, 0),
            (1, 1),
            (4, 4),
            (8, 8),
            (9, 8),
            (33, 9),
            (1021, 256),
            (2049, 256),
        ] {
            let mut candidates = Oldest::default();
            // Equal stamps, reverse arrival order. Keep each exact size
            // attached to its event across eviction at the batch limit.
            for i in (0..count).rev() {
                candidates.offer(7, entry(i), 500 + i);
            }
            assert_eq!(
                candidates.finish(),
                (0..expected)
                    .map(|i| (entry(i), 500 + i))
                    .collect::<Vec<_>>()
            );
        }
    }
}
