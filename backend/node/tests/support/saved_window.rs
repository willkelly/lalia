//! Newest page first, oldest row first. Bound the walk independently of
//! the supplied cursors; a repeated or overlapping page must fail.
use lalia_node::{ChatStatus, WindowCursor, WindowPage, WindowRow};

pub fn pages(
    bound: usize,
    limit: usize,
    mut fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
) -> WindowPage {
    let mut rows = Vec::new();
    let mut arrival = None;
    let fetch = |before: Option<&WindowCursor>, limit| {
        let page = fetch(before, limit);
        assert_eq!(*arrival.get_or_insert(page.arrival), page.arrival);
        page
    };
    let (status, older_cursor) = walk(bound, limit, fetch, |row| rows.push(row));
    rows.reverse();
    WindowPage {
        status,
        arrival: arrival.unwrap(),
        rows,
        has_more: older_cursor.is_some(),
        older_cursor,
    }
}

fn position(row: &WindowRow) -> (i64, Option<i64>, &[u8]) {
    match row {
        WindowRow::Item {
            place, item_key, ..
        } => (*place, None, item_key),
        WindowRow::NotShown {
            place,
            nr,
            item_key,
            ..
        } => (*place, item_key.is_empty().then_some(*nr), item_key),
    }
}

// Visit newest first. Large histories have exactly the same pagination
// checks as a screen, without retaining the rows after each page.
pub fn walk(
    mut remaining: usize,
    mut limit: usize,
    mut fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
    mut visit: impl FnMut(WindowRow),
) -> (ChatStatus, Option<WindowCursor>) {
    let mut page = fetch(None, limit);
    loop {
        assert!(page.rows.len() <= limit.min(50), "P4 window bound");
        assert!(
            page.rows
                .windows(2)
                .all(|r| position(&r[0]) < position(&r[1])),
            "window order"
        );
        assert_eq!(page.has_more, page.older_cursor.is_some());
        if let Some(cursor) = &page.older_cursor {
            assert!(matches!(page.status, ChatStatus::Ready { .. }));
            let boundary = position(page.rows.first().expect("empty page with more history"));
            assert_eq!(
                (cursor.place, cursor.damage_nr, cursor.item_key.as_slice()),
                boundary
            );
        }
        remaining = remaining
            .checked_sub(page.rows.len())
            .expect("window exceeded row bound");
        page.rows.into_iter().rev().for_each(&mut visit);
        if !page.has_more || remaining == 0 {
            return (page.status, page.older_cursor);
        }
        limit = limit.min(remaining);
        let cursor = page.older_cursor.unwrap();
        let older = fetch(Some(&cursor), limit);
        assert!(
            position(older.rows.last().expect("cursor promised another row"))
                < (cursor.place, cursor.damage_nr, cursor.item_key.as_slice()),
            "overlapping pages"
        );
        assert_eq!(older.status, page.status);
        page = older;
    }
}
