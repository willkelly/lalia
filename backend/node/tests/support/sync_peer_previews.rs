//! The signed identities are known before delivery. On a settled device
//! only the facts with lost keys are missing, even after an upgrade.
use super::*;
use lalia_node::sync::app_reader::{Operation, Preview};
use lalia_proto::app::Root;

pub(super) const REQUIRED: [&str; 6] = [
    "App foreign child checked",
    "App different author checked",
    "App reopened opaque",
    "App partial upgrade",
    "App upgraded preview",
    "App forwarded preview",
];

impl Kit {
    pub fn signed_app(&mut self, id: Id, hash: EntryHash) {
        assert!(self.app_ids.insert(id, hash).is_none());
    }

    fn app_item(&self, key: Id) -> Option<lalia_node::AppItem> {
        let op = chat::plain::app::operation(&self.facts[&key].value).ok()?;
        Some(op.shown(fixture_author(key.1.device)))
    }

    // Pick a real association for the partial upgrade. Neither a stale
    // reference nor a reference to another child can stand for a lost root.
    pub(super) fn app_parent(&self, child: Id) -> Option<Root> {
        if !self.app_ids.contains_key(&child) || self.sent_twice(child) {
            return None;
        }
        let child_item = self.app_item(child)?;
        let root = child_item.root?;
        let message = MessageRef {
            device: root.device,
            event_id: root.event,
        };
        let key = (root.audience, message);
        if root.audience != child.0 || self.app_ids.get(&key) != Some(&root.hash) {
            return None;
        }
        let parent = self.app_item(key)?;
        (parent.root.is_none()
            && parent.format == child_item.format
            && parent.package == child_item.package)
            .then_some(root)
    }

    pub(super) fn check_previews(&self, node: &Node, chat: AudienceId, locked: &BTreeSet<Id>) {
        let mut shown = Vec::new();
        let mut notice = false;
        for (&key, &hash) in &self.app_ids {
            let (audience, message) = key;
            if audience != chat || locked.contains(&key) {
                continue;
            }
            let id = Root {
                audience,
                device: message.device,
                event: message.event_id,
                hash,
            };
            if let Some(item) = self.app_item(key) {
                shown.push(Operation { id, item });
            } else {
                assert_eq!(node.app_preview(chat, id).unwrap(), Preview::Incomplete);
                notice = true;
            }
        }
        // The random history sends at most seven pairs. The separate
        // limit history tests selection when a preview cannot fit them.
        shown.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
        for first in &shown {
            let answer = node.app_preview(chat, first.id).unwrap();
            if first.item.root.is_some() {
                assert_eq!(answer, Preview::Pending);
                continue;
            }
            if notice {
                assert_eq!(answer, Preview::Incomplete);
                continue;
            }
            let Preview::Read {
                root,
                children,
                oversized,
                overflow,
            } = answer
            else {
                panic!("missing App preview: {answer:?}");
            };
            assert_eq!(&*root, first);
            let expected = shown.iter().filter(|op| {
                op.item.root == Some(first.id)
                    && op.item.format == first.item.format
                    && op.item.package == first.item.package
            });
            assert!(children.iter().eq(expected), "App preview associations");
            assert!(!overflow);
            let mut all = std::iter::once(first).chain(&children);
            assert_eq!(oversized, all.any(|op| op.item.size > 1024));
            self.seen.many("App child checked", children.len());
            let foreign = children
                .iter()
                .filter(|op| op.id.device != node.device_id());
            self.seen.many("App foreign child checked", foreign.count());
            let others = children
                .iter()
                .filter(|op| op.item.author != first.item.author);
            self.seen
                .many("App different author checked", others.count());
        }
    }
}
