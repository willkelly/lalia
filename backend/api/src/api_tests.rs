use std::cell::Cell;
use std::collections::BTreeSet;
use std::task::Poll;

use lalia_node::voice::Near;
use lalia_node::{HmacSecretOutput, WindowRow};

use super::files::*;
use super::search::*;
use super::subtitles::*;
use super::voice::*;
use super::*;

// The trial already compiles this policy. Also run its properties in
// ordinary builds without bringing in a desktop launcher or a worker.
#[cfg(not(feature = "highlight-trial"))]
#[path = "api/extension_points.rs"]
mod extension_points;

#[test]
fn mentions_close_and_a_new_frame_cancel_pending_answers() {
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let rt = get_session(sid).unwrap();
    let revision = || *rt.node.watch_state().borrow();
    let begin = |n| {
        let mut call = Box::pin(list_mentions(sid, revision(), n, None, true));
        let once = std::future::poll_fn(|cx| Poll::Ready(call.as_mut().poll(cx)));
        assert!(runtime().block_on(once).is_pending());
        call
    };
    // Hold the reader's place until the superseding action has completed.
    let busy = rt.mentions.lock().unwrap();
    let closed = begin(1);
    let close = list_mentions(sid, revision(), 2, None, false);
    assert!(runtime().block_on(close).unwrap().is_none());
    drop(busy);
    assert!(runtime().block_on(closed).unwrap().is_none());
    let busy = rt.mentions.lock().unwrap();
    let stale = begin(3);
    let chat = session.default_chat_id_hex;
    do_send_post(
        sid,
        chat,
        "x".into(),
        "new post".into(),
        "new post".into(),
        None,
        vec![],
    )
    .unwrap();
    drop(busy);
    assert!(runtime().block_on(stale).unwrap().is_none());
    let fresh = list_mentions(sid, revision(), 4, None, true);
    let page = runtime().block_on(fresh).unwrap().unwrap();
    assert!(page.replace && page.hits.is_empty() && !page.more && !page.incomplete);
    drop(rt);
    close_session(sid).unwrap();
}

/// The rules of the call itself. What a search finds is compared with the
/// windows in the histories of `sync_peers`.
#[test]
fn a_search_comes_in_answers() {
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let chat = session.default_chat_id_hex;
    for i in 0..120 {
        let (post, text) = (format!("post-{i}"), format!("Nr {i}: \u{1f600} CAF\u{c9}"));
        do_send_post(
            sid,
            chat.clone(),
            post,
            text.clone(),
            text,
            None,
            Vec::new(),
        )
        .unwrap();
    }
    let last_number = Cell::new(0);
    let ask = |words: &str, chats: &[&String], more| {
        last_number.set(last_number.get() + 1);
        let search = SearchDto {
            number: last_number.get(),
            words: words.into(),
            chats: chats.iter().map(|&c| c.clone()).collect(),
            place: SearchPlaceDto::Both,
            more,
        };
        search_messages(sid, search)
    };
    let now = |words: &str, more| runtime().block_on(ask(words, &[], more)).unwrap();
    let text = |hit: &SearchHitDto| hit.row.body.chat.as_ref().unwrap().text.clone();
    let mut hits = Vec::new();
    for (count, state) in [
        (50, SearchStateDto::More),
        (50, SearchStateDto::More),
        (20, SearchStateDto::Done),
        // Asked once more after the end.
        (0, SearchStateDto::Done),
    ] {
        let page = now("cafe\u{301} nr", !hits.is_empty());
        assert_eq!((page.hits.len(), page.state), (count, state));
        hits.extend(page.hits);
    }
    for (i, hit) in (0..120).rev().zip(&hits) {
        assert_eq!(text(hit), format!("Nr {i}: \u{1f600} CAF\u{c9}"));
        assert_eq!(hit.chat_id_hex, chat);
        let units: Vec<_> = text(hit).encode_utf16().collect();
        let mark = |m: &MarkDto| String::from_utf16_lossy(&units[m.start as usize..m.end as usize]);
        let marks: Vec<_> = hit.marks.iter().map(mark).collect();
        assert_eq!(marks, ["Nr", "CAF\u{c9}"]);
    }
    // The app opens the chat at the place of a hit.
    let request = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 60,
        at: None,
    };
    let window = observe::read_window(sid, &request).unwrap();
    let place = |row: &ItemRowDto| (row.id.clone(), row.at.clone());
    let shown: Vec<_> = observe::rows(&window).iter().rev().map(place).collect();
    let found: Vec<_> = hits[..60].iter().map(|hit| place(&hit.row)).collect();
    assert_eq!(found, shown);
    // All 120 are found with the first answer, and 70 wait. What happens to a
    // waiting one still counts: it is deleted, loses the word, or says more.
    let id = |hit: &SearchHitDto| hit.row.id.clone();
    let first = now("caf", false).hits;
    assert_eq!(first.len(), 50);
    let [deleted, emptied, longer, erased] = [60, 61, 63, 64].map(|i| id(&hits[i]));
    do_withdraw_post(sid, chat.clone(), "delete".into(), deleted.clone(), false).unwrap();
    let gone = do_withdraw_post(sid, chat.clone(), "erase".into(), erased.clone(), true).unwrap();
    assert!(gone.refusal.is_none(), "{gone:?}");
    for (item, text) in [(&emptied, "Nr"), (&longer, "Nr: caf\u{e9} open")] {
        do_edit_post(
            sid,
            chat.clone(),
            item.clone(),
            item.clone(),
            text.into(),
            text.into(),
            None,
        )
        .unwrap();
    }
    let mut rest = now("caf", true).hits;
    rest.extend(now("caf", true).hits);
    let still = hits[50..].iter().map(id);
    let still: Vec<_> = still
        .filter(|i| ![&deleted, &emptied, &erased].contains(&i))
        .collect();
    assert_eq!(rest.iter().map(id).collect::<Vec<_>>(), still);
    let changed = rest.iter().find(|hit| id(hit) == longer).unwrap();
    assert_eq!(text(changed), "Nr: caf\u{e9} open");
    // More of another question begins that one.
    assert_eq!(text(&now("nr", true).hits[0]), text(&hits[0]));
    assert_eq!(now("7:", false).hits.len(), 12);
    // Neither a question without words nor a chat that is not here finds anything.
    let nothing = now(" ", false);
    assert!(nothing.hits.is_empty() && nothing.state == SearchStateDto::Done);
    for (address, found) in [(&chat, 50), (&"11".repeat(32), 0), (&"no".into(), 0)] {
        let page = runtime().block_on(ask("nr", &[address], false)).unwrap();
        assert_eq!(page.hits.len(), found, "in {address}");
    }
    // The next letter ends the call before it, and so does the end of the session.
    let begin = |words, more| {
        let mut call = Box::pin(ask(words, &[], more));
        let once = std::future::poll_fn(|cx| std::task::Poll::Ready(call.as_mut().poll(cx)));
        assert!(runtime().block_on(once).is_pending());
        call
    };
    let old = begin("n", false);
    assert_eq!(now("nr", false).hits.len(), 50);
    assert!(runtime().block_on(old).is_none());
    // Calls can arrive in another order than they were made.
    let (first, second) = (ask("7:", &[], false), ask("nr", &[], false));
    assert_eq!(runtime().block_on(second).unwrap().hits.len(), 50);
    assert!(runtime().block_on(first).is_none());
    assert_eq!(now("nr", true).hits.len(), 50);
    let last = begin("nr", true);
    close_session(sid).unwrap();
    assert!(runtime().block_on(last).is_none());
    assert!(runtime().block_on(ask("nr", &[], false)).is_none());
}

/// `W1`: after a commit and a `show` between two calls, the next frame
/// covers both. It never names the commit's number while its window is still without the post.
#[test]
fn w1_queued_commit_and_show_before_next_frame_never_stale() {
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let chat = session.default_chat_id_hex;
    let request = |number, limit| {
        let window = WindowRequestDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit,
            at: None,
        };
        show_windows(sid, number, vec![window], vec![]).unwrap();
    };
    let mut last = 0;
    for i in 0..48u64 {
        let old = i * 2 + 1;
        request(old, 60);
        let frame = runtime().block_on(next_frame(sid, last)).unwrap().unwrap();
        assert_eq!(frame.show_number, old);
        let (post, text) = (format!("post-{i}"), format!("text-{i}"));
        let saved = do_send_post(
            sid,
            chat.clone(),
            post,
            text.clone(),
            text.clone(),
            None,
            Vec::new(),
        );
        request(old + 1, 60 + (i % 2) as u32);
        let frame = runtime()
            .block_on(next_frame(sid, frame.number))
            .unwrap()
            .unwrap();
        assert_eq!(frame.show_number, old + 1);
        assert!(frame.state_rev >= saved.unwrap().state_rev);
        let rows = frame.windows[0].rows.as_ref().unwrap();
        assert_eq!(rows.len() as u64, i + 1);
        assert_eq!(rows.last().unwrap().body.chat.as_ref().unwrap().text, text);
        last = frame.number;
    }
    let mut app = App::open(sid);
    // The most common wait: a quiet chat, and the person opens another one.
    let shown = app.during(|| request(97, 60)).flatten();
    assert_eq!(shown.unwrap().show_number, 97);
    // A draft shows nothing, and a new program ends the call of the old one.
    let draft = || do_save_drafts(sid, chat.clone(), Vec::new()).unwrap();
    assert!(app.during(draft).is_none());
    let restart = || assert!(App::open(sid).next().is_some());
    assert!(matches!(app.during(restart), Some(None)));
    // Commits also while a frame is being read. The app checks every wait.
    std::thread::scope(|s| {
        let chat = chat.clone();
        s.spawn(move || {
            for i in 48..400 {
                let (post, text) = (format!("post-{i}"), format!("text-{i}"));
                do_send_post(
                    sid,
                    chat.clone(),
                    post,
                    text.clone(),
                    text,
                    None,
                    Vec::new(),
                )
                .unwrap();
            }
        });
        while observe::rows(&app.next().unwrap().windows[0])
            .last()
            .unwrap()
            .body
            .chat
            .as_ref()
            .unwrap()
            .text
            != "text-399"
        {}
    });
    // More than one page of the store.
    request(98, 61);
    assert_eq!(observe::rows(&app.next().unwrap().windows[0]).len(), 61);
    close_session(sid).unwrap();
}

/// T1b: after an update the chat that the person opens is prepared before the
/// others, its page is there before the rest of it, and the work goes on
/// although the app asks for frames without a stop.
#[test]
fn an_opened_chat_is_prepared_before_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let mut chats = vec![session.default_chat_id_hex];
    for name in ["tea", "work", "games"] {
        let made = do_create_channel(sid, name.into(), name.into()).unwrap();
        chats.push(made.answer.item.unwrap());
    }
    for (chat, n) in chats.iter().flat_map(|chat| (0..3).map(move |n| (chat, n))) {
        do_send_post(
            sid,
            chat.clone(),
            format!("{chat} {n}"),
            "x".into(),
            "x".into(),
            None,
            vec![],
        )
        .unwrap();
    }
    let node = &get_session(sid).unwrap().node;
    let ids: Vec<_> = (chats.iter())
        .map(|chat| AudienceId::from_bytes(parse_hex32("chat", chat).unwrap()))
        .collect();
    let mut app = App::open(sid);
    // The app keeps the window of the start in front, and says only now and
    // then what the person looks at.
    for (n, (opened, looking)) in [(3, false), (2, false), (1, true)].into_iter().enumerate() {
        let quiet = runtime().block_on(node.pause_work());
        for &id in &ids {
            runtime().block_on(node.rebuild(id)).unwrap();
        }
        let mut order = chats.clone();
        if !looking {
            let last = order.remove(opened);
            order.push(last);
        }
        let windows = order.into_iter().map(|chat| WindowRequestDto {
            chat_id_hex: chat,
            feature: FeatureDto::Chat,
            item: None,
            limit: 60,
            at: None,
        });
        let looking_at = Vec::from_iter(looking.then(|| chats[opened].clone()));
        show_windows(sid, n as u64 + 1, windows.collect(), looking_at).unwrap();
        let mut quiet = Some(quiet);
        let mut early = false;
        loop {
            let state = |chat| node.chat_state(chat).unwrap().0;
            let ready = |&chat: &AudienceId| matches!(state(chat), ChatStatus::Ready { .. });
            let others = ids.iter().filter(|id| **id != ids[opened]);
            let ahead = others.copied().filter(ready).count();
            let frame = app.paused();
            let shown = (frame.windows.iter())
                .find(|w| w.chat_id_hex == chats[opened])
                .unwrap();
            let rows = observe::rows(shown).len();
            if shown.status.state == StateDto::Ready {
                assert_eq!(rows, 3);
                break;
            }
            assert_eq!(ahead, 0, "another chat was prepared before the opened one");
            early |= rows == 3;
            // Whoever waits already gets one piece of work done, then this looks
            // again. So this asks for its next turn before it ends the last one.
            quiet = Some(runtime().block_on(async {
                let mut next = std::pin::pin!(node.pause_work());
                let asked = std::future::poll_fn(|cx| Poll::Ready(next.as_mut().poll(cx)));
                assert!(asked.await.is_pending());
                drop(quiet.take());
                next.await
            }));
        }
        assert!(early, "the page came only with the whole chat");
        drop(quiet);
        let ready =
            |&id: &AudienceId| matches!(node.chat_state(id).unwrap().0, ChatStatus::Ready { .. });
        while !ids.iter().all(ready) {
            app.lose();
        }
    }
    close_session(sid).unwrap();
}

#[test]
fn each_subtitle_opening_keeps_only_its_own_selection() {
    use SubtitleStateDto as State;
    use lalia_node::film::subtitles::{Format, read_text};
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let chat = session.default_chat_id_hex;
    let post = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let file = choose_file(sid, chat.clone(), path.to_str().unwrap().into(), false)
            .unwrap()
            .unwrap();
        let files = looked(sid, vec![file]).unwrap();
        do_send_post(
            sid,
            chat.clone(),
            name.into(),
            name.into(),
            name.into(),
            None,
            files,
        )
        .unwrap()
        .item
        .unwrap()
    };
    let item = post("one.mkv", b"film");
    let words = b"1\n00:00:01,000 --> 00:00:02,000\nShared\n";
    post("one.en.srt", words);
    let prepare = || {
        do_prepare_subtitles(
            sid,
            FileKeyDto {
                chat_id_hex: chat.clone(),
                feature: FeatureDto::Chat,
                item: item.clone(),
                part: 0,
            },
        )
        .unwrap()
    };
    let (a, b) = (prepare(), prepare());
    assert_ne!(a, b);
    let wait = |id, revision| {
        let mut known = None;
        loop {
            let next = runtime()
                .block_on(do_subtitle_state(sid, id, revision, known))
                .unwrap();
            if next != Some(State::Loading) {
                return next;
            }
            known = next;
        }
    };
    for id in [a, b] {
        assert!(do_choose_subtitle(sid, id, 1, None).is_err());
        let files = runtime().block_on(do_subtitle_files(sid, id)).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].label, "en");
        assert!(do_choose_subtitle(sid, id, 2, None).is_err());
        assert_eq!(do_choose_subtitle(sid, id, 1, None).unwrap(), 1);
    }
    drop_subtitles(sid, a);
    assert_eq!(wait(a, 1), None);
    assert!(subtitles::content(sid, a, 1).is_none());
    assert_eq!(wait(b, 1), Some(State::Ready));
    let held = subtitles::content(sid, b, 1).unwrap();
    let local = dir.path().join("mine.SRT");
    let choose =
        || do_choose_subtitle(sid, b, 0, Some(vec![local.to_str().unwrap().into()])).unwrap();
    assert_eq!(wait(b, choose()), Some(State::Unreadable));
    assert!(subtitles::content(sid, b, 1).is_none());
    let subtitles::Content::Text(_, text) = &*held else {
        panic!()
    };
    assert_eq!(text, &read_text(Format::Srt, words).unwrap());
    let mine = b"1\n00:00:03,000 --> 00:00:04,000\nLocal\n";
    std::fs::write(&local, mine).unwrap();
    let revision = choose();
    assert_eq!(wait(b, revision), Some(State::Ready));
    std::fs::remove_file(&local).unwrap();
    let local = subtitles::content(sid, b, revision).unwrap();
    let subtitles::Content::Text(_, text) = &*local else {
        panic!()
    };
    assert_eq!(text, &read_text(Format::Srt, mine).unwrap());
    do_choose_subtitle(sid, b, 0, None).unwrap();
    assert_eq!(wait(b, revision), None);
    assert!(subtitles::content(sid, b, revision).is_none());
    assert!(do_choose_subtitle(sid, a, 1, None).is_err());
    close_session(sid).unwrap();
    drop_subtitles(sid, b);
}

fn said<T: std::fmt::Debug>(answer: Result<T, impl std::fmt::Debug>) -> String {
    format!("{answer:?}")
}

/// No call may come as far as the key.
struct NoKey;

impl Fido2Provider for NoKey {
    fn enroll_resident_hmac_secret(
        &self,
        _: &str,
        _: &[u8; 32],
        _: &[u8; 32],
        _: &str,
    ) -> Result<HmacSecretOutput, ProviderError> {
        panic!("asked for the key")
    }

    fn assert_resident_hmac_secrets(
        &self,
        _: &str,
        _: &[u8; 32],
        _: &str,
    ) -> Result<Vec<HmacSecretOutput>, ProviderError> {
        panic!("asked for the key")
    }
}

/// The ends of the sound worker for a join.
fn worker_ends(sid: u64, join: u64) -> [Near; 2] {
    voice::take_voice(sid, join).unwrap().map(Near::from)
}

/// Until the node has dropped its end.
async fn drain_line(end: &Near) {
    loop {
        match std::io::Read::read(&mut end.end(), &mut [0; 1024]) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
                end.ready(false).await;
            }
        }
    }
}

/// A panic while the node's state is held leaves the state half changed. Every
/// call then says so at once, also one that already waits, and closing works.
#[test]
fn a_session_whose_node_has_ended_answers_every_call() {
    let dir = tempfile::tempdir().unwrap();
    let path = || dir.path().to_str().unwrap().to_owned();
    let session = create_profile(path(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let chat = session.default_chat_id_hex;
    let send = |name: &str| {
        do_send_post(
            sid,
            chat.clone(),
            name.into(),
            name.into(),
            name.into(),
            None,
            vec![],
        )
    };
    let item = send("saved").unwrap().item.unwrap();
    // Two single-pixel frames, black and white, repeating. Leave the
    // decoder open across the end of the node.
    let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff\
        ,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\
        ,\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0;";
    let chosen = choose_picture(sid, chat.clone(), "moving.gif".into(), gif.to_vec()).unwrap();
    let first = wait(do_picture(sid, chosen.file, 1)).unwrap().unwrap();
    assert_eq!(first.rgba, [0, 0, 0, 255]);
    let motion = first.motion.unwrap();
    assert_eq!(motion.next().unwrap().rgba, [255; 4]);
    do_remove_draft_file(sid, chosen.number).unwrap();
    // Nobody may change the first channel of a network.
    let channel = do_create_channel(sid, "made".into(), "made".into());
    let channel = channel.unwrap().answer.item.unwrap();
    let mut app = App::open(sid);
    let shown = app.settle().unwrap();
    let (last, personal) = (shown.number, shown.channels.personal_chat_id_hex);
    let place = hex::encode(
        WindowCursor {
            place: 1,
            damage: false,
            tie: Vec::new(),
        }
        .to_bytes(),
    );
    let draft = DraftDto {
        chat_id_hex: chat.clone(),
        item_hex: String::new(),
        action_id: "draft".into(),
        text: "unsent".into(),
        files: vec![],
        base_fp_hex: String::new(),
    };
    // In a call, whose microphone must not outlive the node.
    do_join_voice(sid, chat.clone()).unwrap();
    let voice = |last| runtime().block_on(next_voice(sid, last));
    let mut call = voice(0).unwrap();
    while call.mine.is_none() {
        call = voice(call.number).unwrap();
    }
    let join = call.mine.unwrap().join;
    let worker = worker_ends(sid, join);
    let node = observe::session_node(sid).unwrap();
    // One waits for news and one for the writer, which the panic holds.
    let (held, holds) = std::sync::mpsc::channel();
    let waits = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let frame = s.spawn(|| runtime().block_on(next_frame(sid, last)));
        s.spawn(|| {
            let end = || {
                node.inspect_sync(|_, _, _, _| {
                    held.send(()).unwrap();
                    waits.wait();
                    // The panic hook is for real faults.
                    std::panic::resume_unwind(Box::new("planted"))
                })
            };
            assert!(std::panic::catch_unwind(AssertUnwindSafe(end)).is_err());
        });
        holds.recv().unwrap();
        let post = s.spawn(|| {
            waits.wait();
            send("lost")
        });
        let end = frame.join().unwrap().unwrap_err();
        assert_eq!(end, SessionEndDto::MustRestart);
        assert!(post.join().unwrap().is_err());
    });
    for number in [0, last] {
        let end = runtime().block_on(next_frame(sid, number)).unwrap_err();
        assert_eq!(end, SessionEndDto::MustRestart);
    }
    // Nobody asked voice for anything, and it has ended too.
    assert!(runtime().block_on(next_voice(sid, call.number)).is_none());
    let revision = *node.watch_state().borrow();
    let count = runtime().block_on(mention_count(sid, revision));
    assert!(count.is_err(), "{count:?}");
    let page = runtime().block_on(list_mentions(sid, revision, 1, None, true));
    assert!(page.is_err(), "{page:?}");
    for end in &worker {
        runtime().block_on(drain_line(end));
    }
    refuse_voice(sid, join);
    refuse_app_sound(sid, 1);
    assert!(motion.next().is_none());
    let hex = "11".repeat(32);
    let request = JoinRequest {
        member_id_hex: hex.clone(),
        member_name: "two".into(),
        device_id_hex: hex.clone(),
        enc_pub_hex: hex.clone(),
        enrollment_proof_hex: "11".repeat(64),
    };
    let (c, me, op) = (|| chat.clone(), || personal.clone(), || String::from("op"));
    let (item, text) = (|| item.clone(), || String::from("text"));
    let someone = || "11".repeat(32);
    // It only has to look like a roster: after the end nobody reads it.
    let signer = SigningKey::from_bytes(&[1; 32]);
    let roster = SignedEnvelope::sign(&signer, "lalia/roster/v1", &0u8).unwrap();
    let own = dir.path().join("own.txt");
    std::fs::write(&own, "own").unwrap();
    let own = own.to_str().unwrap().to_owned();
    let named = || {
        FileRefDto::new(
            lalia_proto::ids::BlobHash::from_bytes([1; 32]),
            1,
            "a",
            None,
        )
    };
    let key = || FileKeyDto {
        chat_id_hex: c(),
        feature: FeatureDto::Chat,
        item: item(),
        part: 0,
    };
    let film = || FilmIdDto {
        feature: FeatureDto::Chat,
        item: item(),
        part: 0,
    };
    let seen = vec![SeenEditDto {
        chat_id_hex: c(),
        item: item(),
        version: 1,
    }];
    let rt = runtime();
    // Every call that takes a session, or the test names the one it lacks.
    let calls: Vec<(&str, String)> = vec![
        (
            "admit_member_device",
            said(admit_member_device(sid, request)),
        ),
        ("export_join", said(export_join(sid))),
        ("do_send_post", said(send("late"))),
        (
            "do_look_before_send",
            said(wait(do_look_before_send(
                sid,
                vec![DraftFileDto {
                    number: 1,
                    file: named(),
                    may_have_place: false,
                }],
            ))),
        ),
        (
            "do_edit_post",
            said(do_edit_post(sid, c(), op(), item(), text(), text(), None)),
        ),
        (
            "do_withdraw_post",
            said(do_withdraw_post(sid, c(), op(), item(), false)),
        ),
        (
            "do_set_reaction",
            said(do_set_reaction(sid, c(), op(), item(), "👍".into(), true)),
        ),
        (
            "do_send_poll",
            said(do_send_poll(
                sid,
                c(),
                op(),
                text(),
                text(),
                vec!["yes".into(), "no".into()],
                false,
            )),
        ),
        ("do_vote", said(do_vote(sid, c(), op(), item(), vec![0]))),
        (
            "do_close_poll",
            said(do_close_poll(sid, c(), op(), item(), true)),
        ),
        (
            "do_mark_read",
            said(do_mark_read(sid, me(), c(), op(), place.clone(), 1)),
        ),
        ("do_mark_edits_seen", said(do_mark_edits_seen(sid, seen))),
        ("do_set_dim", said(do_set_dim(sid, me(), c(), op(), true))),
        (
            "do_set_discord_me",
            said(do_set_discord_me(sid, op(), Some("42".into()))),
        ),
        (
            "do_set_alert",
            said(do_set_alert(
                sid,
                me(),
                Some(c()),
                op(),
                Some(AlertLevelDto::Nothing),
            )),
        ),
        (
            "do_save_drafts",
            said(do_save_drafts(sid, c(), vec![draft])),
        ),
        ("do_load_drafts", said(do_load_drafts(sid))),
        ("do_new_note", said(do_new_note(sid, c(), op(), text()))),
        (
            "do_edit_note",
            said(do_edit_note(
                sid,
                c(),
                op(),
                item(),
                0,
                vec![],
                0,
                0,
                text(),
            )),
        ),
        (
            "do_set_note_deleted",
            said(do_set_note_deleted(sid, c(), op(), item(), true)),
        ),
        (
            "do_save_note_drafts",
            said(do_save_note_drafts(sid, c(), vec![])),
        ),
        ("do_load_note_drafts", said(do_load_note_drafts(sid))),
        ("do_next_draft_file", said(do_next_draft_file(sid))),
        ("do_add_draft_file", said(choose_file(sid, c(), own, false))),
        (
            "do_add_draft_picture",
            said(choose_picture(sid, c(), "a".into(), vec![1])),
        ),
        ("do_picture", said(wait(do_picture(sid, named(), 1)))),
        ("do_use_original", said(wait(do_use_original(sid, 1, true)))),
        ("do_remove_draft_file", said(do_remove_draft_file(sid, 1))),
        ("do_want_file", said(wait(do_want_file(sid, key(), None)))),
        ("do_cancel_file", said(do_cancel_file(sid, key()))),
        ("do_file_name", said(rt.block_on(do_file_name(sid, key())))),
        (
            "do_posted_bytes",
            said(rt.block_on(do_posted_bytes(sid, key(), named()))),
        ),
        ("do_prepare_film", said(do_prepare_film(sid, key()))),
        ("do_film", said(rt.block_on(do_film(sid, 1)))),
        (
            "do_prepare_subtitles",
            said(do_prepare_subtitles(sid, key())),
        ),
        (
            "do_subtitle_files",
            said(rt.block_on(do_subtitle_files(sid, 1))),
        ),
        (
            "do_choose_subtitle",
            said(do_choose_subtitle(sid, 1, 1, None)),
        ),
        (
            "do_subtitle_state",
            said(rt.block_on(do_subtitle_state(sid, 1, 1, None))),
        ),
        ("do_subtitle_streams", said(do_subtitle_streams(sid, 1, 1))),
        (
            "do_subtitle_pictures",
            said(do_subtitle_pictures(sid, 1, 1, true)),
        ),
        ("do_file_room", said(do_file_room(sid))),
        ("do_set_file_limit", said(do_set_file_limit(sid, None))),
        (
            "do_create_channel",
            said(do_create_channel(sid, op(), "new".into())),
        ),
        (
            "do_rename_channel",
            said(do_rename_channel(
                sid,
                channel.clone(),
                "made".into(),
                "new".into(),
            )),
        ),
        (
            "do_archive_channel",
            said(do_archive_channel(sid, channel, true)),
        ),
        (
            "do_save_app_settings",
            said(do_save_app_settings(sid, vec![1], false)),
        ),
        ("do_load_app_settings", said(do_load_app_settings(sid))),
        ("do_create_dm", said(do_create_dm(sid, vec![hex.clone()]))),
        ("do_leave_dm", said(do_leave_dm(sid, c()))),
        (
            "do_enroll_fido2_reader_with_provider",
            said(do_enroll_fido2_reader_with_provider(
                sid,
                None,
                "1".into(),
                &NoKey,
            )),
        ),
        (
            "do_recover_dms_with_provider",
            said(do_recover_dms_with_provider(sid, None, "1".into(), &NoKey)),
        ),
        ("do_confirm_reader", said(do_confirm_reader(sid, me(), hex))),
        (
            "ask_network",
            said(ask_network(
                sid,
                NetworkAskDto::Read,
                String::new(),
                Vec::new(),
            )),
        ),
        (
            "take_roster",
            said(take_roster(sid, roster.as_bytes().to_vec())),
        ),
        ("do_join_voice", said(do_join_voice(sid, c()))),
        ("do_join_film", said(do_join_film(sid, c(), film()))),
        (
            "do_press_film",
            said(do_press_film(sid, join, true, 0, 0, 1000)),
        ),
        ("do_sign_film", said(do_sign_film(sid, join, None, 0))),
        ("do_leave_voice", said(do_leave_voice(sid))),
        ("do_talk", said(do_talk(sid, join, 1, 1, 1, 0))),
        ("do_hush", said(do_hush(sid, join, 1, 1, 1))),
        ("do_mute_mic", said(do_mute_mic(sid, join, false))),
        (
            "do_choose_way",
            said(do_choose_way(sid, VoiceWayDto::Always)),
        ),
        (
            "do_set_voice_volume",
            said(do_set_voice_volume(sid, someone(), 50)),
        ),
        (
            "do_place_person",
            said(do_place_person(sid, someone(), None)),
        ),
        ("do_reset_places", said(do_reset_places(sid))),
        ("do_share_screen", said(do_share_screen(sid))),
        ("do_stop_share", said(do_stop_share(sid))),
        ("do_share_sound", said(do_share_sound(sid, None, None))),
        (
            "do_set_app_volume",
            said(do_set_app_volume(sid, someone(), 50)),
        ),
        ("do_watch", said(do_watch(sid, someone(), 1))),
        ("do_stop_watching", said(do_stop_watching(sid))),
        ("stream_feed", said(stream_feed(sid, someone(), 1))),
    ];
    let other = |(_, answer): &&(&str, String)| {
        // A recovery only knows that the session is over.
        !answer.contains("has to be started again") && answer != "Err(Recovery(Closed))"
    };
    let other: Vec<_> = calls.iter().filter(other).collect();
    assert!(other.is_empty(), "{other:#?}");
    // The native subtitle thread gets no data from an ended session.
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    assert!(files::film_subtitles(sid, 1, 0, 0, 0).is_none());
    assert!(subtitles::content(sid, 1, 1).is_none());
    drop_subtitles(sid, 1);
    let elsewhere = [
        // Asked above, and closing at the end.
        "next_frame",
        "next_voice",
        "search_messages",
        "mention_count",
        "list_mentions",
        "close_session",
        // Notes what the app wants to see. The call for a frame answers.
        "show_windows",
        "show_writer_names",
        // Has nothing to wait for, so that the app can end.
        "stop_session",
        // They end with a film, and without a session there is none.
        "do_film_gone",
        "do_film_load",
        "drop_film",
        "drop_subtitles",
        // Reads the clock of this computer.
        "film_clock_us",
        // The sound of a session that is over has ended too.
        "refuse_voice",
        "refuse_app_sound",
        // The same calls with the person's own key.
        "do_enroll_fido2_reader",
        "do_recover_dms",
    ];
    show_windows(sid, 2, Vec::new(), Vec::new()).unwrap();
    show_writer_names(sid, 1, vec!["1".into()]).unwrap();
    extension_window::resume_extension(sid, 1, vec!["lists".into()]);
    extension_window::resume_extension(sid, 2, Vec::new());
    assert!(matches!(
        extension_window::extension_library(sid, 1),
        Err(extension_window::ExtensionFailureDto::Unavailable)
    ));
    assert!(matches!(
        extension_window::extension_notice(sid, 1),
        Ok(None)
    ));
    let copy = extension_window::ExtensionCopyDto {
        name: "friends".into(),
        publisher: "Ada".into(),
        digest: "01".repeat(32),
        bytes: 42,
        pane: None,
        sources: None,
        records: None,
        requests_random: false,
        requests_date: false,
        cleanup: false,
        command: None,
        requests_post: false,
    };
    let request = extension_window::ExtensionSubmissionDto {
        window: "window".into(),
        submission: 1,
        grant: 1,
        copy: copy.clone(),
        channel: "00".repeat(32),
        argument: Some("3 km".into()),
        post_answer: false,
        retry: false,
    };
    assert!(matches!(
        runtime().block_on(extension_window::submit_extension_command(sid, request)),
        Err(extension_window::ExtensionFailureDto::Unavailable)
    ));
    assert!(matches!(
        extension_window::select_extension_settings(sid, 1, copy),
        Err(extension_window::ExtensionFailureDto::Unavailable)
    ));
    assert!(matches!(
        extension_window::select_damaged_extension(sid, 1, "list".into()),
        Err(extension_window::ExtensionFailureDto::Unavailable)
    ));
    assert!(matches!(
        extension_window::review_damaged_extension(sid, 1),
        Err(extension_window::ExtensionFailureDto::Unavailable)
    ));
    stop_session(sid).unwrap();
    let named: BTreeSet<_> = calls
        .iter()
        .map(|(name, _)| *name)
        .chain(elsewhere)
        .collect();
    let files = [
        include_str!("api.rs"),
        include_str!("api/search.rs"),
        include_str!("api/files.rs"),
        include_str!("api/subtitles.rs"),
        include_str!("api/voice.rs"),
    ];
    let source = files.iter().flat_map(|f| f.split("\npub ").skip(1));
    let all = source.filter_map(|item| {
        let item = item.strip_prefix("async ").unwrap_or(item);
        let (name, rest) = item.strip_prefix("fn ")?.split_once('(')?;
        rest.trim_start().starts_with("session_id:").then_some(name)
    });
    assert_eq!(all.collect::<BTreeSet<_>>(), named);
    drop(node);
    close_session(sid).unwrap();
    // An ordinary start: what was saved is there, and the rest can be sent.
    let sid = open_local_session(path(), true).unwrap().session_id;
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(sid, 1, vec![window], vec![]).unwrap();
    do_send_post(
        sid,
        chat.clone(),
        "late".into(),
        "late".into(),
        "late".into(),
        None,
        vec![],
    )
    .unwrap();
    let frame = App::open(sid).settle().unwrap();
    let texts: Vec<_> = observe::rows(&frame.windows[0])
        .iter()
        .map(|row| row.body.chat.as_ref().unwrap().text.clone())
        .collect();
    assert_eq!(texts, ["saved", "late"]);
    close_session(sid).unwrap();
}

/// The app writes its unsent texts while the person types, also while a send
/// has no answer yet. So a list can be older than the message in it.
#[test]
fn a_saved_draft_lives_until_its_own_message_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    let mut session = create_profile(path.clone(), "one".into(), true).unwrap();
    let chat = session.default_chat_id_hex.clone();
    let parent = do_send_post(
        session.session_id,
        chat.clone(),
        "p".into(),
        "p".into(),
        "p".into(),
        None,
        Vec::new(),
    )
    .unwrap()
    .item
    .unwrap();
    let draft = |item: &str, action: &str, text: &str, base: &str| DraftDto {
        chat_id_hex: chat.clone(),
        item_hex: item.into(),
        action_id: action.into(),
        text: text.into(),
        base_fp_hex: base.into(),
        files: Vec::new(),
    };
    let source = format!("{path}/a file.txt");
    std::fs::write(&source, "content").unwrap();
    let file = choose_file(session.session_id, chat.clone(), source, false)
        .unwrap()
        .unwrap();
    let list = vec![
        draft("", "new", "a new message", ""),
        draft(&parent, "answer", "an answer", ""),
        DraftDto {
            files: vec![file.file.clone()],
            ..draft("", "file", "a message with a file", "")
        },
        draft(&parent, "change", "an edit", "0123"),
        draft("", "", "still typing", ""),
    ];
    let mut left = vec!["new", "answer", "file", "change", ""];
    let save = |id, list: &[DraftDto]| do_save_drafts(id, chat.clone(), list.to_vec());
    let actions = |id| -> Vec<String> {
        let saved = do_load_drafts(id).unwrap();
        saved.into_iter().map(|d| d.action_id).collect()
    };
    save(session.session_id, &list).unwrap();
    for done in &list {
        let id = session.session_id;
        let (op, text) = (done.action_id.clone(), done.text.clone());
        let on = done.item_hex.clone();
        match &*op {
            "" => {}
            "change" => drop(
                do_edit_post(id, chat.clone(), op.clone(), on, text.clone(), text, None).unwrap(),
            ),
            _ => {
                let on = Some(on).filter(|on| !on.is_empty());
                let waits = done.files.iter().map(|_| file.clone()).collect();
                let files = looked(id, waits).unwrap();
                do_send_post(id, chat.clone(), op.clone(), text.clone(), text, on, files).unwrap();
            }
        }
        left.retain(|action| action.is_empty() || *action != op);
        assert_eq!(actions(id), left);
        save(id, &list).unwrap();
        assert_eq!(actions(id), left, "an old list, after {op:?}");
        // The person can change the text before the answer comes.
        let mut other = list.clone();
        other.iter_mut().for_each(|d| d.text.push('!'));
        save(id, &other).unwrap();
        assert_eq!(actions(id), ["new", "answer", "file", "change", ""]);
        save(id, &list).unwrap();
        close_session(id).unwrap();
        session = open_local_session(path.clone(), true).unwrap();
    }
    let id = session.session_id;
    let saved = do_load_drafts(id).unwrap();
    assert_eq!(
        (&*saved[0].text, &saved[0].chat_id_hex),
        ("still typing", &chat)
    );
    // The same text as an answer to a message is another message.
    let text = list[0].text.clone();
    let other = do_send_post(
        id,
        chat.clone(),
        "new".into(),
        text.clone(),
        text,
        Some(parent),
        Vec::new(),
    )
    .unwrap();
    assert!(matches!(other.refusal, Some(RefusalKindDto::Conflict)));
    // Even eight full lines with the longest label fit in one signed
    // record. Its receipt cannot consume the separate unsent command.
    let command = draft("", "unsent-command", "/roll 4d6", "");
    save(id, std::slice::from_ref(&command)).unwrap();
    let text = vec!["x".repeat(128); 8].join("\n");
    let answer = commands::answer_command(text, &[b'x'; 64]).unwrap();
    let result = run::<ChatFeature>(id, &chat, "roll".into(), answer).unwrap();
    assert!(result.item.is_some() && result.refusal.is_none());
    assert_eq!(actions(id), ["unsent-command"]);
    save(id, &saved).unwrap();
    // Too much text is refused as a whole, and what was saved stays.
    let long = "x".repeat(4 << 20);
    save(id, &[draft("", "long", &long, "")]).unwrap_err();
    assert_eq!(do_load_drafts(id).unwrap().len(), 1);
    save(id, &[]).unwrap();
    assert!(do_load_drafts(id).unwrap().is_empty());
    close_session(id).unwrap();
}

/// Every feature: a row that cannot be decoded is damaged, not missing.
#[test]
fn a_row_without_a_readable_body_is_damaged_at_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let session = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let id = session.session_id;
    let chat = session.default_chat_id_hex;
    do_send_post(
        id,
        chat.clone(),
        "post".into(),
        "text".into(),
        "text".into(),
        None,
        Vec::new(),
    )
    .unwrap();
    let rt = get_session(id).unwrap();
    do_new_note(id, chat.clone(), "note".into(), "text".into()).unwrap();
    let personal = derive_personal_replica_id(rt.network_id, rt.member_id);
    do_set_dim(
        id,
        hex::encode(personal.as_bytes()),
        chat.clone(),
        "dim".into(),
        true,
    )
    .unwrap();
    let general = AudienceId::from_bytes(parse_hex32("chat", &chat).unwrap());
    each_change_of_a_row::<ChatFeature>(&rt, general, |row| row.body.chat.is_some());
    each_change_of_a_row::<NotesFeature>(&rt, general, |row| row.body.note.is_some());
    each_change_of_a_row::<PersonalFeature>(&rt, personal, |row| row.body.setting.is_some());
    close_session(id).unwrap();
}

fn each_change_of_a_row<F: View>(
    rt: &SessionRuntime,
    chat: AudienceId,
    has_body: fn(&ItemRowDto) -> bool,
) {
    let read = rt
        .node
        .window_with_names::<F>(chat, None, WindowPart::Newest, 1)
        .unwrap();
    let (row, at) = (read.page.rows[0].clone(), &read.page.places[0]);
    let shown = item_row::<F>(row.clone(), at, &read, rt.network_id, rt.member_id, true);
    assert!(has_body(&shown), "{shown:?}");
    assert_eq!((shown.status, &shown.reason), (RowStatusDto::Shown, &None));
    let changes: [fn(&mut Vec<u8>, &mut lalia_node::ItemRowView); 4] = [
        |_, view| view.status = lalia_node::ItemStatus::Damaged,
        |_, view| view.data = vec![0xff],
        |key, _| key.truncate(5),
        |_, view| view.after = Some(b"short".to_vec()),
    ];
    let chat_only = 2 * usize::from(F::LABEL != FeatureLabel::Chat);
    for change in &changes[..changes.len() - chat_only] {
        let mut row = row.clone();
        let WindowRow::Item { item_key, view, .. } = &mut row else {
            panic!("{row:?}");
        };
        change(item_key, view);
        let bad = item_row::<F>(row, at, &read, rt.network_id, rt.member_id, true);
        assert_eq!(
            (bad.status, bad.place),
            (RowStatusDto::Damaged, shown.place)
        );
        assert!(
            bad.reason.is_some() && bad.id.starts_with("entry:"),
            "{bad:?}"
        );
        assert_eq!(bad.body, BodyDto::default());
    }
}

/// Two stretches typed on one version, the second without waiting for the
/// first to be shown. Then everything else that a person can do to a note.
#[test]
fn a_note_through_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    let session = create_profile(path.clone(), "one".into(), true).unwrap();
    let (id, chat) = (session.session_id, session.default_chat_id_hex);
    let read = |id, item| {
        let request = WindowRequestDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Notes,
            item,
            limit: 10,
            at: None,
        };
        let window = observe::read_window(id, &request).unwrap();
        let [row] = observe::rows(&window) else {
            panic!("{window:?}");
        };
        (row.clone(), row.body.note.clone().unwrap())
    };
    // The open note says who its characters are, and the list does not.
    let show = |id| {
        let (row, mut listed) = read(id, None);
        assert!(listed.origins.is_empty());
        let (open, body) = read(id, Some(row.id.clone()));
        listed.origins.clone_from(&body.origins);
        assert_eq!(
            (&open.id, open.changed, &body),
            (&row.id, row.changed, &listed)
        );
        let named: usize = body.origins.iter().map(|s| s.len as usize).sum();
        assert_eq!(named, body.text.chars().count());
        (row, body)
    };
    let saved = |answer: Result<AnswerDto, ApiError>| {
        let answer = answer.unwrap();
        assert_eq!(answer.refusal, None, "{}", answer.reason);
        (answer.item.unwrap(), answer.entry.unwrap())
    };
    let new = || do_new_note(id, chat.clone(), "new".into(), "Käse 🧀\nbread".into());
    let (note, entry) = saved(new());
    assert_eq!(note, entry);
    let (base, body) = show(id);
    assert_eq!((&base.id, &*body.title), (&note, "Käse 🧀"));
    assert!(body.begun.is_some() && body.changed.is_none());

    let edit = |op: &str, base, entries: &[&str], at, out, text: &str| {
        let entries = entries.iter().map(|&e| e.to_owned()).collect();
        let (chat, note) = (chat.clone(), note.clone());
        do_edit_note(
            id,
            chat,
            op.into(),
            note,
            base,
            entries,
            at,
            out,
            text.into(),
        )
    };
    let base = base.changed;
    // Both numbers are places after the wide character.
    let (item, one) = saved(edit("one", base, &[], 7, 5, "milk"));
    assert_eq!(item, note);
    let (_, two) = saved(edit("two", base, &[&one], 11, 0, ", eggs"));
    assert!(one != two && one != note);
    let (now, body) = show(id);
    assert_eq!(body.text, "Käse 🧀\nmilk, eggs");
    assert!(body.changed.is_some() && body.pieces.is_empty() && !body.newer);
    let names = body.origins.iter().map(|s| (&*s.entry, s.first, s.len));
    assert_eq!(
        names.collect::<Vec<_>>(),
        [(&*note, 0, 7), (&*one, 0, 4), (&*two, 0, 6)]
    );
    // The same action has the same entry.
    assert_eq!(saved(edit("one", base, &[], 7, 5, "milk")).1, one);
    let refused = |answer: Result<AnswerDto, ApiError>| answer.unwrap().refusal;
    let after = refused(edit("after", now.changed + 100, &[], 0, 0, "x"));
    assert_eq!(after, Some(RefusalKindDto::BaseChanged));
    let outside = refused(edit("outside", now.changed, &[], 100, 0, "x"));
    assert_eq!(outside, Some(RefusalKindDto::Feature));

    let delete = |op: &str, on| do_set_note_deleted(id, chat.clone(), op.into(), note.clone(), on);
    saved(delete("delete", true));
    let (row, gone) = show(id);
    assert_eq!(row.status, RowStatusDto::Deleted);
    assert!(gone.deleted.is_some() && gone.text == body.text);
    saved(delete("restore", false));
    let (row, back) = show(id);
    assert_eq!(
        (row.status, row.unread, back),
        (RowStatusDto::Shown, 0, body)
    );

    let draft = DraftDto {
        chat_id_hex: chat.clone(),
        item_hex: note.clone(),
        action_id: "draft".into(),
        text: "words of the app".into(),
        base_fp_hex: String::new(),
        files: Vec::new(),
    };
    do_save_note_drafts(id, chat.clone(), vec![draft]).unwrap();
    // The drafts of messages are a list of their own.
    do_save_drafts(id, chat.clone(), Vec::new()).unwrap();
    saved(edit("three", now.changed, &[], 0, 0, "x"));
    close_session(id).unwrap();
    let id = open_local_session(path, true).unwrap().session_id;
    let kept = do_load_note_drafts(id).unwrap();
    let kept: Vec<_> = kept.iter().map(|d| (&*d.item_hex, &*d.text)).collect();
    assert_eq!(kept, [(&*note, "words of the app")]);
    assert!(do_load_drafts(id).unwrap().is_empty());
    assert_eq!(show(id).1.text, "xKäse 🧀\nmilk, eggs");
    close_session(id).unwrap();
}

/// Every frame comes once, and the lines of a join are given once.
#[test]
fn voice_frames_follow_the_clicks() {
    use crate::sound::lalia_take_voice;
    let dir = tempfile::tempdir().unwrap();
    let opened = create_profile(dir.path().to_str().unwrap().into(), "one".into(), true).unwrap();
    let (id, chat) = (opened.session_id, opened.default_chat_id_hex);
    let next = |last| runtime().block_on(next_voice(id, last));
    let first = next(0).unwrap();
    assert!(first.mine.is_none() && first.places.is_empty());
    do_join_voice(id, chat.clone()).unwrap();
    let mut joined = next(first.number).unwrap();
    while joined.mine.is_none() {
        joined = next(joined.number).unwrap();
    }
    let mine = joined.mine.unwrap();
    assert_eq!((mine.chat_id_hex, mine.mic), (chat, VoiceMicDto::Opening));
    // Refusing another join changes nothing for this one.
    refuse_voice(id, mine.join + 1);
    let mut lines = std::mem::MaybeUninit::uninit();
    assert!(!lalia_take_voice(id, mine.join + 1, Some(&mut lines)));
    assert!(!lalia_take_voice(id, mine.join, None));
    assert!(lalia_take_voice(id, mine.join, Some(&mut lines)));
    refuse_voice(id, mine.join);
    assert!(!lalia_take_voice(id, mine.join, Some(&mut lines)));
    // SAFETY: one successful take initialized both lines and gave them to us.
    unsafe {
        for line in lines.assume_init() {
            line.drop();
        }
    }
    close_session(id).unwrap();
    assert!(next(joined.number).is_none());
}
