//! Newest page first, oldest row first. Bound the walk independently of
//! the supplied cursors; a repeated or overlapping page must fail.
use lalia_node::{ChatStatus, WindowCursor, WindowPage, WindowRow};

pub fn pages(
    bound: usize,
    limit: usize,
    mut fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
) -> WindowPage {
    let (mut rows, mut places) = (Vec::new(), Vec::new());
    let mut arrival = None;
    let fetch = |before: Option<&WindowCursor>, limit| {
        let page = fetch(before, limit);
        assert_eq!(*arrival.get_or_insert(page.arrival), page.arrival);
        places.extend(page.places.iter().rev().cloned());
        page
    };
    let (status, older_cursor) = walk(bound, limit, fetch, |row| rows.push(row));
    rows.reverse();
    places.reverse();
    WindowPage {
        status,
        arrival: arrival.unwrap(),
        rows,
        places,
        has_more: older_cursor.is_some(),
        older_cursor,
        newer_cursor: None,
    }
}

/// The page tells where its rows stand, in their order, each with the time and
/// the kind of its row.
fn check_places(page: &WindowPage) {
    assert!(page.places.is_sorted_by(|a, b| a < b), "window order");
    let of_rows = page.rows.iter().map(|row| match row {
        WindowRow::Item { place, .. } => (*place, false),
        WindowRow::NotShown {
            place, item_key, ..
        } => (*place, item_key.is_empty()),
    });
    let told = page.places.iter().map(|at| (at.place, at.damage));
    assert!(told.eq(of_rows), "{page:?}");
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
        check_places(&page);
        match page.status {
            ChatStatus::Ready { .. } => {
                assert_eq!(page.has_more, page.older_cursor.is_some());
            }
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => {
                assert!(page.has_more && page.older_cursor.is_none());
            }
            ChatStatus::Denied => assert!(!page.has_more && page.older_cursor.is_none()),
        }
        if let Some(cursor) = &page.older_cursor {
            assert!(matches!(page.status, ChatStatus::Ready { .. }));
            assert_eq!(page.places.first(), Some(cursor));
        }
        remaining = remaining
            .checked_sub(page.rows.len())
            .expect("window exceeded row bound");
        page.rows.into_iter().rev().for_each(&mut visit);
        if page.older_cursor.is_none() || remaining == 0 {
            return (page.status, page.older_cursor);
        }
        limit = limit.min(remaining);
        let cursor = page.older_cursor.unwrap();
        let older = fetch(Some(&cursor), limit);
        assert!(
            older.places.last().expect("cursor promised another row") < &cursor,
            "overlapping pages"
        );
        assert_eq!(older.status, page.status);
        page = older;
    }
}

/// What a page may show while the chat is prepared, of all its rows in their
/// order: the newest ones that stand, without a gap. A line for an entry that
/// cannot be shown leaves none, as long as this run has not written it.
#[allow(dead_code, reason = "not every test target prepares a page")]
pub fn prepared<T>(
    rows: impl DoubleEndedIterator<Item = T>,
    limit: usize,
    is_damage: impl Fn(&T) -> bool,
    stands: impl Fn(&T) -> bool,
) -> Vec<T> {
    let newest = rows.rev().take(limit);
    let mut shown: Vec<_> = newest
        .filter(|r| stands(r) || !is_damage(r))
        .take_while(&stands)
        .collect();
    shown.reverse();
    shown
}
