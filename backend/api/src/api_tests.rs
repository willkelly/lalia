use std::collections::BTreeSet;

use lalia_node::{HmacSecretOutput, WindowRow};

use super::*;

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
        let saved = do_send_post(sid, chat.clone(), post, text.clone(), None, Vec::new());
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
                do_send_post(sid, chat.clone(), post, text, None, Vec::new()).unwrap();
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

/// A panic while the node's state is held leaves the state half changed. Every
/// call then says so at once, also one that already waits, and closing works.
#[test]
fn a_session_whose_node_has_ended_answers_every_call() {
    let dir = tempfile::tempdir().unwrap();
    let path = || dir.path().to_str().unwrap().to_owned();
    let session = create_profile(path(), "one".into(), true).unwrap();
    let sid = session.session_id;
    let chat = session.default_chat_id_hex;
    let send = |name: &str| do_send_post(sid, chat.clone(), name.into(), name.into(), None, vec![]);
    let item = send("saved").unwrap().item.unwrap();
    // Nobody may change the first channel of a network.
    let channel = do_create_channel(sid, "made".into(), "made".into());
    let channel = channel.unwrap().answer.item.unwrap();
    let mut app = App::open(sid);
    let shown = app.settle().unwrap();
    let (last, personal) = (shown.number, shown.channels.personal_chat_id_hex);
    let draft = DraftDto {
        chat_id_hex: chat.clone(),
        item_hex: String::new(),
        action_id: "draft".into(),
        text: "unsent".into(),
        files: vec![],
        base_fp_hex: String::new(),
    };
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
    // Every call that takes a session, or the test names the one it lacks.
    let calls: Vec<(&str, String)> = vec![
        (
            "admit_member_device",
            said(admit_member_device(sid, request)),
        ),
        ("export_join", said(export_join(sid))),
        ("do_send_post", said(send("late"))),
        (
            "do_edit_post",
            said(do_edit_post(sid, c(), op(), item(), text())),
        ),
        (
            "do_withdraw_post",
            said(do_withdraw_post(sid, c(), op(), item())),
        ),
        (
            "do_set_reaction",
            said(do_set_reaction(sid, c(), op(), item(), "👍".into(), true)),
        ),
        (
            "do_mark_read",
            said(do_mark_read(sid, me(), c(), op(), item(), 1)),
        ),
        ("do_set_dim", said(do_set_dim(sid, me(), c(), op(), true))),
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
        (
            "do_add_draft_file",
            said(do_add_draft_file(sid, c(), own, false)),
        ),
        (
            "do_add_draft_picture",
            said(do_add_draft_picture(sid, c(), "a".into(), vec![1])),
        ),
        ("do_picture", said(do_picture(sid, named(), 1))),
        ("do_use_original", said(do_use_original(sid, 1, true))),
        ("do_remove_draft_file", said(do_remove_draft_file(sid, 1))),
        ("do_want_file", said(do_want_file(sid, key(), None))),
        ("do_cancel_file", said(do_cancel_file(sid, key()))),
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
            said(ask_network(sid, NetworkAskDto::Read, String::new())),
        ),
        (
            "take_roster",
            said(take_roster(sid, roster.as_bytes().to_vec())),
        ),
    ];
    let other = |(_, answer): &&(&str, String)| {
        // A recovery only knows that the session is over.
        !answer.contains("has to be started again") && answer != "Err(Recovery(Closed))"
    };
    let other: Vec<_> = calls.iter().filter(other).collect();
    assert!(other.is_empty(), "{other:#?}");
    let elsewhere = [
        // Asked above, and closing at the end.
        "next_frame",
        "close_session",
        // Notes what the app wants to see. The call for a frame answers.
        "show_windows",
        // Has nothing to wait for, so that the app can end.
        "stop_session",
        // The same calls with the person's own key.
        "do_enroll_fido2_reader",
        "do_recover_dms",
    ];
    show_windows(sid, 2, Vec::new(), Vec::new()).unwrap();
    stop_session(sid).unwrap();
    let named: BTreeSet<_> = calls
        .iter()
        .map(|(name, _)| *name)
        .chain(elsewhere)
        .collect();
    let source = include_str!("api.rs").split("\npub ").skip(1);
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
    };
    show_windows(sid, 1, vec![window], vec![]).unwrap();
    do_send_post(
        sid,
        chat.clone(),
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
    let file = do_add_draft_file(session.session_id, chat.clone(), source, false)
        .unwrap()
        .unwrap()
        .file;
    let list = vec![
        draft("", "new", "a new message", ""),
        draft(&parent, "answer", "an answer", ""),
        DraftDto {
            files: vec![file],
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
            "change" => drop(do_edit_post(id, chat.clone(), op.clone(), on, text).unwrap()),
            _ => {
                let on = Some(on).filter(|on| !on.is_empty());
                let files = done.files.clone();
                do_send_post(id, chat.clone(), op.clone(), text, on, files).unwrap();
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
        text,
        Some(parent),
        Vec::new(),
    )
    .unwrap();
    assert!(matches!(other.refusal, Some(RefusalKindDto::Conflict)));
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
        None,
        Vec::new(),
    )
    .unwrap();
    let rt = get_session(id).unwrap();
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
    each_change_of_a_row::<PersonalFeature>(&rt, personal, |row| row.body.setting.is_some());
    close_session(id).unwrap();
}

fn each_change_of_a_row<F: View>(
    rt: &SessionRuntime,
    chat: AudienceId,
    has_body: fn(&ItemRowDto) -> bool,
) {
    let read = rt.node.window_with_names::<F>(chat, None, None, 1).unwrap();
    let row = read.page.rows[0].clone();
    let shown = item_row::<F>(row.clone(), &read, rt.member_id);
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
        let bad = item_row::<F>(row, &read, rt.member_id);
        assert_eq!(
            (bad.status, bad.place),
            (RowStatusDto::Damaged, shown.place)
        );
        assert!(
            bad.reason.is_some() && bad.id.starts_with("entry:"),
            "{bad:?}"
        );
        assert!(
            bad.body.chat.is_none() && bad.body.setting.is_none(),
            "{bad:?}"
        );
    }
}
