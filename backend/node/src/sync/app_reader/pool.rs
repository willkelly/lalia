//! Combine the fold's exact offers with changes hidden by an applicable
//! erase during the same read. Only a saving press can spend this evidence.
use super::*;
use lalia_proto::sync_gate::Erase;

#[derive(Clone, Default)]
pub(super) struct Oldest {
    count: usize,
    first: BTreeMap<Order, (Root, usize)>,
}

pub(in crate::sync) struct Plan {
    at: ReadingAt,
    pub(in crate::sync) entries: Vec<(Root, usize)>,
}

impl Plan {
    pub(in crate::sync) fn current(&self, state: &State, chat: AudienceId) -> Result<bool> {
        self.at.current(state, chat)
    }
}

impl Oldest {
    pub(super) fn consider(&mut self, local: DeviceId, entry: &Signed) {
        if entry.op.id.device == local && !entry.protected {
            self.offer(entry.op.item.stamp_ms, entry.op.id, entry.bytes);
        }
    }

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

    pub(super) fn plan(
        mut self,
        node: &Node,
        chat: AudienceId,
        want: &records::Query,
        at: ReadingAt,
        offers: &[Root],
        current: impl Fn() -> bool,
    ) -> Result<Plan> {
        // Even a repeated offer outside the oldest 256 must count once.
        // Bound the snapshot lifetime just as for a normal reader turn.
        let mut seen = BTreeSet::new();
        for batch in offers.chunks(PAGES * PAGE) {
            node.app_snapshot(chat, None, &|_| current(), |scan, active| {
                let mut scan = scan.context("Incomplete cleanup history")?;
                ensure!(want.readable(&mut scan, chat)?, "Missing cleanup selection");
                let mut originals = BTreeSet::new();
                for (i, page) in batch.chunks(PAGE).enumerate() {
                    ensure!(active(Step::Page(i)), "Cleanup cancelled");
                    for &id in page {
                        if id.device != node.local {
                            continue;
                        }
                        ensure!(id.audience == chat, "Offer outside the channel");
                        if !seen.insert((id.event, id.hash)) {
                            continue;
                        }
                        let entry = scan
                            .exact_signed(chat, id.device, id.event)?
                            .context("Missing cleanup offer")?;
                        let op = &entry.op;
                        ensure!(op.id == id && want.accepts(op), "Unrelated cleanup offer");
                        if let Some(root) = op.item.root {
                            if scan.erased_parent(chat, op)? {
                                continue;
                            }
                            ensure!(root.audience == chat, "Original outside the channel");
                            if originals.insert((root.device, root.event, root.hash)) {
                                ensure!(
                                    want.original(&mut scan, chat, root)?
                                        .is_some_and(|op| want.includes(&op)),
                                    "Missing or unrelated grouping original"
                                );
                            }
                        } else {
                            ensure!(want.includes(op), "Wrong selection");
                        }
                        self.consider(node.local, &entry);
                    }
                }
                ensure!(scan.suspect.is_none(), "Damaged cleanup history");
                Ok(())
            })?;
        }
        Ok(Plan {
            at,
            entries: self.finish(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_proto::ids::EntryHash;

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
            (7, 7),
            (8, 8),
            (9, 8),
            (31, 8),
            (32, 8),
            (33, 9),
            (1020, 255),
            (1021, 256),
            (1024, 256),
            (1025, 256),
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
