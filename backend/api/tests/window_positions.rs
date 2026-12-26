//! What a window shows is what was asked for with it, whatever was shown
//! before and also when nothing happens in the chat.
use hegel::{TestCase, generators as gs};
use lalia_api::api::*;

fn small(tc: &TestCase, max: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(max))
}

/// Closed after a red case too. Otherwise the search for a smaller case ends
/// with too many open files, and the reason is lost.
struct Session(u64);

impl Drop for Session {
    fn drop(&mut self) {
        let closed = close_session(self.0);
        assert!(closed.is_ok() || std::thread::panicking(), "{closed:?}");
    }
}

#[hegel::test(test_cases = 40)]
fn a_window_has_the_rows_around_its_position(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("a").to_str().unwrap().to_owned();
    let session = create_profile(path, "Ada".into(), true).unwrap();
    let (id, chat) = (session.session_id, session.default_chat_id_hex);
    let _open = Session(id);
    let request = |limit, at: Option<String>| WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit,
        at,
    };
    let all = || rows(&read_window(id, &request(200, None)).unwrap()).to_vec();
    let mut posted = 0;
    let mut post = || {
        posted += 1;
        let text = format!("message {posted}");
        do_send_post(
            id,
            chat.clone(),
            format!("post {posted}"),
            text,
            None,
            vec![],
        )
        .unwrap();
    };
    // Now and then a half is more than the 50 rows of one page.
    let (first, least, most) = match small(&tc, 7) {
        7 => (130, 102, 28),
        _ => (small(&tc, 12), 1, 8),
    };
    (0..first).for_each(|_| post());
    // Positions that the app may keep for as long as it likes.
    let mut kept = Vec::new();
    let mut app = App::open(id);
    let mut wish = request(least + small(&tc, most) as u32, None);
    for show in 1..=2 + small(&tc, 8) as u64 {
        kept.extend(all().into_iter().map(|row| row.at));
        match small(&tc, 5) {
            0 => post(),
            1 => {
                if let Some(row) = all().iter().find(|row| row.status == RowStatusDto::Shown) {
                    let gone = format!("delete {}", row.id);
                    do_withdraw_post(id, chat.clone(), gone, row.id.clone()).unwrap();
                }
            }
            2 => wish.limit = least + small(&tc, most) as u32,
            3 => wish.at = None,
            4 => wish.at = Some("ff".into()),
            _ if kept.is_empty() => {}
            _ => wish.at = Some(kept[small(&tc, kept.len() - 1)].clone()),
        }
        show_windows(id, show, vec![wish.clone()], vec![]).unwrap();
        let frame = app.settle().unwrap();
        let [window] = &frame.windows[..] else {
            panic!("one window was asked for")
        };
        assert_eq!(frame.show_number, show);
        assert_eq!((window.limit, &window.at), (wish.limit, &wish.at));
        let all = all();
        let (from, on, to) = match &wish.at {
            Some(at) if at == "ff" => {
                tc.event("another version's position");
                assert_eq!(window.status.state, StateDto::BadPosition);
                assert!(rows(window).is_empty());
                continue;
            }
            Some(at) => {
                let on = all.iter().position(|row| row.at == *at).unwrap();
                let limit = wish.limit.max(2) as usize;
                let half = limit / 2;
                (
                    on.saturating_sub(half),
                    on,
                    (on + limit - half).min(all.len()),
                )
            }
            None => {
                let from = all.len().saturating_sub(wish.limit as usize);
                (from, all.len(), all.len())
            }
        };
        assert_eq!(window.status.state, StateDto::Ready);
        assert_eq!(rows(window), &all[from..to]);
        assert_eq!(window.older as usize, on - from);
        assert_eq!(
            (window.has_older, window.has_newer),
            (from > 0, to < all.len())
        );
    }
}

/// Whatever is asked for, a window stays a part of a long chat, and says so.
#[test]
fn a_window_never_has_the_whole_of_a_long_chat() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("a").to_str().unwrap().to_owned();
    let session = create_profile(path, "Ada".into(), true).unwrap();
    let (id, chat) = (session.session_id, session.default_chat_id_hex);
    let _open = Session(id);
    for n in 0..1_002 {
        do_send_post(
            id,
            chat.clone(),
            format!("post {n}"),
            n.to_string(),
            None,
            vec![],
        )
        .unwrap();
    }
    let mut request = WindowRequestDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item: None,
        limit: u32::MAX,
        at: None,
    };
    let newest = read_window(id, &request).unwrap();
    assert_eq!((rows(&newest).len(), newest.has_older), (1_000, true));
    request.at = Some(rows(&newest)[500].at.clone());
    let around = read_window(id, &request).unwrap();
    assert_eq!((rows(&around).len(), around.older), (1_000, 500));
    assert_eq!((around.has_older, around.has_newer), (true, false));
}
