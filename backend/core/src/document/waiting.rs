//! A newest-first history can arrive in the exact reverse of dependency
//! order. Wait on one missing hash at a time rather than rescanning the
//! entire backlog after every packet. Never let Automerge queue unchecked
//! changes that could take effect during a later import.
use super::{ChangeHash, Checked, Document, Edit, HashMap, Note};
use crate::notes::MAX_TEXT;
use automerge::ReadDoc;

#[derive(Default)]
pub struct Waiting {
    blocked: HashMap<ChangeHash, Vec<[u8; 32]>>,
}

impl Document {
    /// Check an outgoing change against the same causal state as an
    /// incoming one, without publishing it or queuing dependencies.
    pub fn validate_network_edit(&self, author: &str, edit: &Edit) -> Option<(u64, u64, usize)> {
        let checked = edit.network_change(author)?;
        let position = (checked.branch, checked.change.seq(), checked.change.len());
        self.network_candidate(edit, checked)?;
        Some(position)
    }

    /// Show exactly the conflicting author's version without merging it
    /// or including concurrent changes from this replica.
    pub fn network_preview(&self, author: &str, edit: &Edit) -> Option<String> {
        let checked = edit.network_change(author)?;
        let (_, text) = self.network_candidate(edit, checked)?;
        Some(text)
    }

    fn network_candidate(&self, edit: &Edit, checked: Checked) -> Option<(Note, String)> {
        let hash = checked.change.hash();
        let deps = checked.change.deps().to_vec();
        let mut next = (*self.0).clone();
        if !next.import_checked(edit.clone(), checked).ok()? {
            return None;
        }
        // Compare only the author's causal snapshots. Concurrent changes
        // can put the merged view over the limit in either delivery order.
        let after = next.doc.text_at(&next.object, &[hash]).ok()?;
        if after.len() > MAX_TEXT
            && after.len() >= next.doc.text_at(&next.object, &deps).ok()?.len()
        {
            return None;
        }
        Some((next, after))
    }
}

impl Waiting {
    /// On success return the IDs whose dependency has just arrived. The
    /// caller looks them up in the *current* authorized history. Replay,
    /// missing dependencies and invalid input leave the document untouched.
    pub fn integrate(
        &mut self,
        document: &mut Document,
        event: [u8; 32],
        author: &str,
        edit: &Edit,
    ) -> Option<Vec<[u8; 32]>> {
        let checked = edit.network_change(author)?;
        let change = &checked.change;
        if let Some(missing) = change
            .deps()
            .iter()
            .find(|hash| document.0.doc.get_change_meta_by_hash(hash).is_none())
        {
            self.blocked.entry(*missing).or_default().push(event);
            return None;
        }
        let hash = change.hash();
        let (next, _) = document.network_candidate(edit, checked)?;
        document.publish(next).ok()?;
        Some(self.blocked.remove(&hash).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_limit_follows_the_authors_frontier_in_both_orders() {
        let part = "🐋".repeat(MAX_TEXT / 8 + 1);
        let a = Document::default().edit("a", 0, &part).unwrap().unwrap();
        let b = Document::default().edit("b", 0, &part).unwrap().unwrap();
        let oversized = Document::default()
            .edit("c", 0, &format!("{part}{part}"))
            .unwrap()
            .unwrap();
        assert!(oversized.network_position("c").is_some());
        for [(first, left), (second, right)] in [[("a", &a), ("b", &b)], [("b", &b), ("a", &a)]] {
            let mut target = Document::default();
            let mut waiting = Waiting::default();
            assert_eq!(
                waiting.integrate(&mut target, [0; 32], "c", &oversized),
                None
            );
            assert_eq!(target.revision(), 0);
            waiting
                .integrate(&mut target, [1; 32], first, left)
                .unwrap();
            waiting
                .integrate(&mut target, [2; 32], second, right)
                .unwrap();
            assert_eq!(target.text(), format!("{part}{part}"));
            // Smaller than the merged view, but larger than the limit
            // and its own (empty) base. This must fail before signing.
            let stale = target
                .clone()
                .edit("c", 0, &"x".repeat(MAX_TEXT + 1))
                .unwrap()
                .unwrap();
            assert!(target.validate_network_edit("c", &stale).is_none());

            let mut source = target.clone();
            let equal = source.clone().splice("c", 0, 2, "🐳").unwrap().unwrap();
            assert_eq!(waiting.integrate(&mut target, [3; 32], "c", &equal), None);
            assert_eq!(target, source);
            let shorter = source.splice("c", 0, 2, "").unwrap().unwrap();
            assert!(target.validate_network_edit("c", &shorter).is_some());
            waiting
                .integrate(&mut target, [4; 32], "c", &shorter)
                .unwrap();
            assert_eq!(target, source);
            assert!(target.text().len() > MAX_TEXT);
        }
    }

    #[test]
    fn a_wrong_author_cannot_release_a_missing_dependency() {
        let mut source = Document::default();
        let a = source.edit("a", 0, "first").unwrap().unwrap();
        let b = source.edit("b", 1, "first second").unwrap().unwrap();
        let mut target = Document::default();
        let mut waiting = Waiting::default();
        assert_eq!(waiting.integrate(&mut target, [4; 32], "a", &b), None);
        assert_eq!(waiting.integrate(&mut target, [2; 32], "b", &b), None);
        assert_eq!(waiting.integrate(&mut target, [3; 32], "b", &a), None);
        assert_eq!(target.text(), "");
        assert_eq!(
            waiting.integrate(&mut target, [1; 32], "a", &a),
            Some(vec![[2; 32]])
        );
        assert_eq!(target.text(), "first");
        assert_eq!(
            waiting.integrate(&mut target, [2; 32], "b", &b),
            Some(vec![])
        );
        assert_eq!(target.text(), source.text());
        assert_eq!(waiting.integrate(&mut target, [2; 32], "b", &b), None);
        assert_eq!(target.revision(), 2);
    }
}
