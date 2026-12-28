//! App operations have separate items, including children of missing roots.
use super::*;
use chat::plain::app;
pub use chat::plain::app::{Shape, payload};
use lalia_node::{AppFeature, AppItem};

pub fn key(id: MessageRef, payload: &[u8]) -> Vec<u8> {
    app::metadata(id, payload).0
}

impl Reader for AppFeature {
    type Row = AppItem;

    fn wire_stamp(id: MessageRef, payload: &[u8]) -> Option<i64> {
        Some(app::metadata(id, payload).1)
    }

    fn row(row: &sql::Item, members: &[(Id, Key, Membership)]) -> AppItem {
        let live = members.iter().find(|(_, key, m)| {
            m.present && key.0 == row.chat && key.1 == Self::LABEL && key.2 == row.key
        });
        let ((_, id), _, membership) = live.expect("App item without a live Create");
        assert_eq!(row.key, chat::plain::item(*id));
        assert_eq!(row.changed, membership.nr);
        app::row(row)
    }

    // Each operation creates its own item. No two changes compete for it.
    fn project_in(tape: &Inputs, _: Option<AuthorId>, _: Order) -> Projection<AppItem> {
        let mut rows = Items::new();
        for ((chat, id), key, bytes) in of_feature(tape, Self::LABEL) {
            let Ok(op) = app::operation(bytes) else {
                assert!(key.2.is_empty());
                continue;
            };
            let expected = Key(chat, Self::LABEL, chat::plain::item(id));
            assert_eq!(key, &expected);
            let item = op.shown(fixture_author(id.device));
            rows.entry(chat).or_default().push((expected, item));
        }
        for list in rows.values_mut() {
            list.sort_by_key(|(key, item)| (item.stamp_ms, key.clone()));
        }
        Projection {
            rows,
            unread: BTreeMap::new(),
        }
    }

    fn changes(_: &Fact<Payload>) -> bool {
        false
    }

    fn own_row(payload: &[u8]) -> Option<app::Notice> {
        app::operation(payload).err()
    }

    fn later(_: &[u8]) -> bool {
        true
    }
}
