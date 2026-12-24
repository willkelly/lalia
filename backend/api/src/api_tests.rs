use lalia_node::WindowRow;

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
        show_windows(sid, number, vec![window]).unwrap();
    };
    let mut last = 0;
    for i in 0..48u64 {
        let old = i * 2 + 1;
        request(old, 60);
        let frame = runtime().block_on(next_frame(sid, last)).unwrap();
        assert_eq!(frame.show_number, old);
        let (post, text) = (format!("post-{i}"), format!("text-{i}"));
        let saved = do_send_post(sid, chat.clone(), post, text.clone(), None, Vec::new());
        request(old + 1, 60 + (i % 2) as u32);
        let frame = runtime().block_on(next_frame(sid, frame.number)).unwrap();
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
    let file = do_add_draft_file(session.session_id, chat.clone(), source).unwrap();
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
    let on = ChatFlagDto::Muted;
    do_set_flag(
        id,
        hex::encode(personal.as_bytes()),
        chat.clone(),
        "mute".into(),
        on,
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
