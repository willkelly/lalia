//! Newest page first, oldest row first. Bound the walk independently of
//! the supplied cursors; a repeated or overlapping page must fail.
use lalia_node::{ChatStatus, WindowCursor, WindowPage, WindowRow};

pub fn pages(
    bound: usize,
    limit: usize,
    fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
) -> WindowPage {
    walk(bound, limit, fetch, |before, after| {
        assert_eq!(before, after)
    })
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

/// A live reader must account for each advance before starting over.
/// A settled reader expects a single arrival throughout.
pub fn walk(
    bound: usize,
    size: usize,
    mut fetch: impl FnMut(Option<&WindowCursor>, usize) -> WindowPage,
    mut advanced: impl FnMut(i64, i64),
) -> WindowPage {
    let (mut remaining, mut limit) = (bound, size);
    let (mut rows, mut places) = (Vec::new(), Vec::new());
    let mut page = fetch(None, limit);
    let mut arrival = page.arrival;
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
        if page.arrival != arrival {
            assert!(page.arrival > arrival, "window went backwards");
            advanced(arrival, page.arrival);
            rows.clear();
            places.clear();
            (remaining, limit) = (bound, size);
            let newest = fetch(None, limit);
            assert!(newest.arrival >= page.arrival, "restart went backwards");
            if newest.arrival > page.arrival {
                advanced(page.arrival, newest.arrival);
            }
            arrival = newest.arrival;
            page = newest;
            continue;
        }
        remaining = remaining
            .checked_sub(page.rows.len())
            .expect("window exceeded row bound");
        rows.extend(page.rows.into_iter().rev());
        places.extend(page.places.into_iter().rev());
        if page.older_cursor.is_none() || remaining == 0 {
            rows.reverse();
            places.reverse();
            return WindowPage {
                status: page.status,
                arrival,
                rows,
                places,
                has_more: page.older_cursor.is_some(),
                older_cursor: page.older_cursor,
                newer_cursor: None,
            };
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
