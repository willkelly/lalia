//! Two separate programs. Only the first has the test helpers.
use lalia_api::api::*;
use std::fs;
use std::path::Path;

#[cfg(not(prepare))]
mod requests;

fn show(session: &SessionOpenDto) {
    let window = WindowRequestDto {
        chat_id_hex: session.default_chat_id_hex.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(session.session_id, 1, vec![window], vec![]).unwrap();
}

#[cfg(prepare)]
fn main() {
    use files::{SaveToDto, do_want_file};

    let root = std::env::current_dir().unwrap();
    let profile = root.join("profile");
    let mode = std::env::args().nth(1);
    let demo = mode.as_deref() == Some("--demo");
    let person = if demo { "Ada" } else { "Tester" };
    let session = if mode.as_deref() == Some("--commands") {
        use lalia_node::{AudienceId, MemberId, TypedRosterRequest};
        // Keep the real signed membership change for the installed caller.
        // It can apply that change offline while a submission is queued.
        let path = root.join("authority").to_str().unwrap().to_owned();
        let admin = create_profile(path, "Owner".into(), true).unwrap();
        let id = admin.session_id;
        let path = profile.to_str().unwrap().to_owned();
        let request = prepare_join(path.clone(), person.into(), None, export_join(id).unwrap());
        let join = admit_member_device(id, request.unwrap()).unwrap();
        let mut session = open_joined_session(path, join, true).unwrap();
        // Use a channel that can actually be archived. Keep signed rosters
        // for both sides of the refusal and for the later loss of access.
        let channel = do_create_channel(id, "table".into(), "Table".into())
            .unwrap()
            .answer
            .item
            .unwrap();
        take_roster(session.session_id, export_join(id).unwrap().roster_cbor).unwrap();
        fs::write("channel", &channel).unwrap();
        session.default_chat_id_hex = channel.clone();
        for (archived, path) in [(true, "archive.cbor"), (false, "restore.cbor")] {
            let answer = do_archive_channel(id, channel.clone(), archived).unwrap();
            assert!(answer.answer.refusal.is_none());
            fs::write(path, export_join(id).unwrap().roster_cbor).unwrap();
        }
        let mut chat = [0; 32];
        let mut owner = [0; 32];
        hex::decode_to_slice(channel, &mut chat).unwrap();
        hex::decode_to_slice(admin.member_id_hex, &mut owner).unwrap();
        administer_session(
            id,
            TypedRosterRequest::SetChannelMembers {
                audience_id: AudienceId::from_bytes(chat),
                members: vec![MemberId::from_bytes(owner)],
            },
        )
        .unwrap();
        fs::write("loss.cbor", export_join(id).unwrap().roster_cbor).unwrap();
        close_session(id).unwrap();
        session
    } else {
        create_profile(profile.to_str().unwrap().into(), person.into(), true).unwrap()
    };
    show(&session);
    let id = session.session_id;
    let folder = root.join("downloads");
    fs::create_dir(&folder).unwrap();
    let mut app = App::open(id);
    let mira = || {
        let dir = root.join("mira").to_str().unwrap().to_owned();
        let offer = export_join(id).unwrap();
        let request = prepare_join(dir.clone(), "Mira".into(), None, offer).unwrap();
        let join = admit_member_device(id, request).unwrap();
        open_joined_session(dir, join, true).unwrap()
    };
    if demo || mode.as_deref() == Some("--message") {
        let peer = mira();
        connect_sessions(id, peer.session_id).unwrap();
        let post = do_send_post(
            peer.session_id,
            session.default_chat_id_hex.clone(),
            "movie".into(),
            "Which film tonight?".into(),
            "Which film tonight?".into(),
            None,
            vec![],
        )
        .unwrap();
        let item = post.item.unwrap();
        loop {
            let frame = app.next().unwrap();
            if frame.windows.iter().any(|w| {
                w.rows
                    .as_ref()
                    .is_some_and(|rows| rows.iter().any(|row| row.id == item && !row.mine))
            }) {
                break;
            }
        }
        close_session(peer.session_id).unwrap();
    }
    let names: &[&str] = if demo {
        &["friends"]
    } else if mode.as_deref() == Some("--requests") {
        let peer = mira();
        let dm = do_create_dm(id, vec![peer.member_id_hex.clone()]).unwrap();
        fs::write("private", dm.dm_id_hex).unwrap();
        fs::write("person", peer.member_id_hex).unwrap();
        close_session(peer.session_id).unwrap();
        &[
            "people", "channels", "both", "dates", "cards", "units", "dice", "mirror",
        ]
    } else if mode.as_deref() == Some("--parallel") {
        &["list", "notes", "tasks", "errands"]
    } else if mode.as_deref() == Some("--commands") {
        &["units", "mirror", "dice"]
    } else if matches!(
        mode.as_deref(),
        Some("--collision" | "--collision-with-reader")
    ) {
        if mode.as_deref() == Some("--collision-with-reader") {
            // An admitted reader whose device has never sent a Hello.
            close_session(mira().session_id).unwrap();
        }
        &["invalid", "other", "example", "list", "collision", "future"]
    } else if matches!(mode.as_deref(), Some("--with-list" | "--message")) {
        &["invalid", "other", "example", "list"]
    } else {
        &["invalid", "other", "example"]
    };
    for &name in names {
        let source = root.join(format!("{name}.lalia"));
        let chat = session.default_chat_id_hex.clone();
        let draft = choose_file(id, chat.clone(), source.to_str().unwrap().into(), false);
        let files = looked(id, vec![draft.unwrap().unwrap()]).unwrap();
        let sent = do_send_post(
            id,
            chat.clone(),
            name.into(),
            String::new(),
            String::new(),
            None,
            files,
        );
        let key = FileKeyDto {
            chat_id_hex: chat,
            feature: FeatureDto::Chat,
            item: sent.unwrap().item.unwrap(),
            part: 0,
        };
        let to = SaveToDto {
            folder: folder.to_str().unwrap().into(),
            is_own: false,
        };
        assert!(wait(do_want_file(id, key.clone(), Some(to))).unwrap());
        loop {
            let frame = app.next().unwrap();
            if frame.files.is_some_and(|rows| {
                rows.iter()
                    .any(|f| f.key == key && f.state == FileStateDto::Saved)
            }) {
                break;
            }
        }
        wait(session_node(id).unwrap().files_rest()).unwrap();
    }
    close_session(id).unwrap();
    assert!(!Path::new("profile/extensions").exists());
}

#[cfg(not(prepare))]
fn main() {
    use extensions::Panel;

    let profile = std::env::current_dir().unwrap().join("profile");
    let session = open_local_session(profile.to_str().unwrap().into(), true).unwrap();
    if let Some(mode @ ("requests" | "reopen")) = std::env::args().nth(1).as_deref() {
        requests::check(session, mode == "reopen");
        return;
    }
    if let Some(mode) = std::env::args()
        .nth(1)
        .and_then(|s| s.strip_prefix("cut-").map(str::to_owned))
    {
        use extension_window::*;
        let id = session.session_id;
        let panel = open_extension(id).unwrap();
        let settings = review_extension_settings(id, panel);
        match mode.as_str() {
            "absent" => assert!(settings.unwrap().is_none()),
            "damaged" => assert_eq!(settings.unwrap_err(), ExtensionFailureDto::Unavailable),
            "old" | "new" => {
                let settings = settings.unwrap().unwrap();
                let saved = settings.choices.unwrap();
                assert!(saved.read && saved.mark);
                assert_eq!(saved.on, mode == "old");
                assert_eq!(saved.channel, session.default_chat_id_hex);
                switch_extension(id, panel, settings.decision.unwrap(), !saved.on).unwrap();
            }
            "review" => {
                let settings = settings.unwrap().unwrap();
                assert!(settings.choices.is_none());
                if let Some(decision) = settings.decision {
                    assert!(switch_extension(id, panel, decision, true).is_err());
                }
            }
            _ => unreachable!(),
        }
        close_extension(id, panel);
        close_session(id).unwrap();
        return;
    }
    show(&session);
    let id = session.session_id;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // The window can arrive before the file driver loads its saved uses.
    // Follow the frame stream, retaining rows omitted from later frames.
    let mut last = 0;
    let mut rows = None;
    let files = loop {
        let frame = runtime.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if let Some(page) = frame.windows.into_iter().next().unwrap().rows {
            rows = Some(page);
        }
        if let Some(files) = frame.files
            && !files.is_empty()
        {
            assert_eq!(files.len(), 6);
            assert!(files.iter().all(|f| f.state == FileStateDto::Saved));
            break files;
        }
    };
    let rows = rows.unwrap();
    let panel = Panel::open(id).unwrap();
    let inspect = |name: &str| {
        let path = profile.parent().unwrap().join("downloads").join(name);
        let index = files
            .iter()
            .position(|f| f.saved_path.as_deref() == path.to_str())
            .unwrap();
        let file = &files[index];
        let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
        panel.inspect_saved(index, file, post.changed)
    };
    let slot = Path::new("profile/extensions/filter-friends.lalia");
    let bytes = fs::read("example.lalia").unwrap();
    let example = || inspect("example.lalia").unwrap();
    match std::env::args().nth(1).unwrap().as_str() {
        "records" => {
            let rights = extensions::Rights {
                read: true,
                mark: true,
                random: false,
                local_date: false,
                records: None,
                submit: None,
                post_answer: false,
                sources: None,
            };
            let path = slot.with_extension("permissions");
            let old = panel
                .install(&example(), &session.default_chat_id_hex, rights)
                .unwrap();
            old.turn_on().unwrap();
            fs::copy(&path, "old-record").unwrap();
            let next = panel
                .install(&example(), &session.default_chat_id_hex, rights)
                .unwrap();
            assert!(old.status().is_err());
            fs::copy(&path, "new-record").unwrap();
            let edit = panel.settings().unwrap();
            fs::remove_file(&path).unwrap();
            assert!(next.turn_on().is_err());
            assert!(
                panel
                    .change_rights(edit, &session.default_chat_id_hex, rights)
                    .is_err()
            );
            assert!(!path.exists(), "a stale grant restored deleted permissions");
            fs::copy("new-record", &path).unwrap();
            next.turn_on().unwrap();
            fs::copy("new-record", &path).unwrap();
            panel.settings().unwrap();
            assert!(next.status().is_err(), "kept running against an Off record");
            assert!(next.turn_on().is_err(), "retired grant restarted");
            assert_eq!(fs::read(&path).unwrap(), fs::read("new-record").unwrap());
            let next = panel
                .install(&example(), &session.default_chat_id_hex, rights)
                .unwrap();
            let replace = example();
            fs::write(&path, b"broken").unwrap();
            assert!(
                panel
                    .install(&replace, &session.default_chat_id_hex, rights)
                    .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), b"broken");
            panel.settings().unwrap();
            assert!(
                next.status().is_err(),
                "kept a grant after finding a broken record"
            );
            fs::copy("new-record", &path).unwrap();
            let next = panel
                .install(&example(), &session.default_chat_id_hex, rights)
                .unwrap();
            panel.revoke().unwrap();
            assert!(next.status().is_err() && !path.exists() && slot.exists());
            panel
                .install(&example(), &session.default_chat_id_hex, rights)
                .unwrap();
            panel.confirm(&panel.removal("friends").unwrap()).unwrap();
            assert!(!path.exists() && !slot.exists());
            // Reuse with identical bytes must not revive an orphan.
            fs::copy("old-record", &path).unwrap();
            panel.confirm(&example()).unwrap();
            assert!(!path.exists() && panel.switch(panel.settings().unwrap(), true).is_err());
            panel.confirm(&panel.removal("friends").unwrap()).unwrap();
        }
        "install" => {
            let error = inspect("invalid.lalia").unwrap_err();
            assert!(error.to_string().starts_with("invalid package: Signature"));
            let other = inspect("other.lalia").unwrap();
            assert!(other.posted_by.is_some() && other.current.is_none());
            let error = panel.confirm(&other).unwrap_err();
            assert_eq!(error.to_string(), "The worker is missing or unreadable.");
            assert!(!slot.exists());
            fs::copy("other.lalia", slot).unwrap();
            let replacement = inspect("other.lalia").unwrap();
            assert_eq!(replacement.current, replacement.incoming);
            let error = panel.confirm(&replacement).unwrap_err();
            assert_eq!(error.to_string(), "The worker is missing or unreadable.");
            // A fresh review matches the pin of the installed copy.
            // The incoming publisher alone disagrees.
            let different = example();
            assert!(different.current.is_some());
            let error = panel.confirm(&different).unwrap_err();
            assert_eq!(error.to_string(), "different installation or publisher");
            assert_eq!(fs::read(slot).unwrap(), fs::read("other.lalia").unwrap());
            panel.confirm(&panel.removal("friends").unwrap()).unwrap();
            let first = example();
            assert!(first.posted_by.is_some());
            let error = panel.confirm(&first).unwrap_err();
            assert_eq!(error.to_string(), "The worker is missing or unreadable.");
            assert!(!slot.exists());
            // Restore the reviewed sibling, then try this same saved card
            // through a fresh inspection in the same open panel.
            fs::copy("spare", "lalia-highlight-worker").unwrap();
            let error = panel.confirm(&first).unwrap_err();
            assert_eq!(error.to_string(), "expired review");
            let again = example();
            assert!(again.current.is_none());
            panel.confirm(&again).unwrap();
            assert!(panel.confirm(&again).is_err());
            assert_eq!(fs::read(slot).unwrap(), bytes);
        }
        "replace" => {
            let before = example();
            fs::copy("other.lalia", slot).unwrap();
            let error = panel.confirm(&before).unwrap_err();
            assert_eq!(error.to_string(), "different installation or publisher");
            assert_eq!(fs::read(slot).unwrap(), fs::read("other.lalia").unwrap());
            fs::write(slot, &bytes).unwrap();
            let old = example();
            let mut changed = example();
            changed.incoming.as_mut().unwrap().pin[0] ^= 1;
            assert!(panel.confirm(&changed).is_err());
            let replacement = example();
            assert!(panel.confirm(&old).is_err());
            assert_eq!(replacement.current, replacement.incoming);
            panel.confirm(&replacement).unwrap();
            assert_eq!(fs::read(slot).unwrap(), bytes);
        }
        "remove" => {
            let replacement = example();
            assert!(replacement.current.is_some());
            let error = panel.confirm(&replacement).unwrap_err();
            assert_eq!(error.to_string(), "The worker is missing or unreadable.");
            assert_eq!(fs::read(slot).unwrap(), bytes);
            let removal = panel.removal("friends").unwrap();
            panel.confirm(&removal).unwrap();
            assert!(!slot.exists());
        }
        _ => unreachable!(),
    }
    drop(panel);
    if std::env::args().nth(1).unwrap() == "remove" {
        window(id, &files, &rows, &runtime);
        drawing(id, &files, &rows, last, &runtime);
    }
    close_session(id).unwrap();
    assert!(!extension_window::extensions_available(id));
}

#[cfg(not(prepare))]
fn drawing(
    id: u64,
    files: &[FileDto],
    rows: &[ItemRowDto],
    mut last: u64,
    rt: &tokio::runtime::Runtime,
) {
    use ExtensionRecordsActionDto::{CreateAnyway, First, More};
    use extension_window::*;
    let panel = open_extension(id).unwrap();
    let i = files
        .iter()
        .position(|f| f.file.name == "list.lalia")
        .unwrap();
    let file = &files[i];
    let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
    let decision = || {
        rt.block_on(inspect_extension(
            id,
            panel,
            i.try_into().unwrap(),
            file.clone(),
            post.changed,
        ))
        .unwrap()
        .decision
        .unwrap()
    };
    let choices = ExtensionChoicesDto {
        channel: file.key.chat_id_hex.clone(),
        records: Some(ExtensionRecordAccessDto::default()),
        submit: None,
        post_answer: false,
        sources: None,
        read: false,
        mark: false,
        random: false,
        local_date: false,
        space_mb: 47,
        on: false,
    };
    {
        let invalid = ExtensionChoicesDto {
            space_mb: 0,
            ..choices.clone()
        };
        assert_eq!(
            install_extension(id, panel, decision(), invalid),
            Err(ExtensionFailureDto::Changed)
        );
        assert!(review_extension_settings(id, panel).unwrap().is_none());
    }
    for (read, mark) in [(true, false), (false, true)] {
        let button = decision();
        let mixed = ExtensionChoicesDto {
            records: Some(ExtensionRecordAccessDto {
                read: true,
                save: true,
            }),
            read,
            mark,
            ..choices.clone()
        };
        assert_eq!(
            install_extension(id, panel, button, mixed),
            Err(ExtensionFailureDto::Changed)
        );
        assert!(install_extension(id, panel, button, choices.clone()).is_err());
        assert!(review_extension_settings(id, panel).unwrap().is_none());
    }
    let copy = install_extension(id, panel, decision(), choices.clone()).unwrap();
    assert_eq!(
        review_extension_settings(id, panel)
            .unwrap()
            .unwrap()
            .choices
            .as_ref(),
        Some(&choices)
    );
    let key = copy.pane.unwrap();
    let reducing = std::env::args().nth(2).as_deref() == Some("reducing");
    let fresh;
    let publisher = if std::env::args().nth(2).as_deref() == Some("fresh") {
        fresh = fs::read_to_string("publisher").unwrap();
        fresh.as_str()
    } else if reducing {
        "94f7d2a95c23fcb4da99a012baa2fcfa16f2dad58c804587fc57a8df8e0cd0e5"
    } else {
        "4406ac28c6c6dd428ba377f899db5da99a6fc72dd129c6dda0452c693f4fe660"
    };
    assert_eq!(key, format!("extension:{publisher}:list:home"));
    let settings = || extension_settings(id, panel).unwrap();
    assert!(switch_extension(id, panel, settings(), true).is_err());
    change_extension(
        id,
        panel,
        settings(),
        ExtensionChoicesDto {
            records: Some(ExtensionRecordAccessDto {
                read: true,
                save: true,
            }),
            ..choices
        },
    )
    .unwrap();
    let mut next = |phase, exposure| loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        assert!(frame.extension_runs.len() <= 1);
        if let Some(run) = frame.extension_runs.into_iter().next().and_then(|f| f.run) {
            assert_ne!(run.phase, ExtensionPhaseDto::Failed, "{:?}", run.reason);
            assert!(run.marked.is_empty());
            if run.phase == phase && run.drawing.as_ref().map(|d| d.exposure) == exposure {
                break run;
            }
        }
    };
    next(ExtensionPhaseDto::Off, None);
    switch_extension(id, panel, settings(), true).unwrap();
    let on = ExtensionPhaseDto::On;
    let run = next(on, None).instance;
    let view = ExtensionViewDto {
        width: 320,
        height: 480,
        scale: 1000,
        dark: false,
        focused: true,
    };
    let show = |n, v| show_extension_pane(id, run, key.clone(), n, v);
    assert!(show_extension_pane(id, run, "other".into(), 1, Some(view)).is_err());
    show(1, Some(view)).unwrap();
    let empty = next(on, Some(1)).drawing.unwrap();
    let records = empty.records.as_ref().unwrap();
    assert!(!records.more && !records.back && records.notice.is_none());
    assert_eq!(records.missing, 0);
    assert_eq!(empty.rows.len(), 1);
    let add = &empty.rows[0][0];
    assert_eq!(add.role, ExtensionRoleDto::Field);
    assert_eq!(add.label, "Add item");
    assert!(add.enabled && add.key != 0);
    assert_eq!(add.creates, Some(true));
    let sequence = std::cell::Cell::new(0);
    let click = |d: &ExtensionDrawingDto, records, control, text: Option<&str>, checked| {
        sequence.set(sequence.get() + 1);
        activate_extension_control(
            id,
            run,
            key.clone(),
            ExtensionActionDto {
                action_id: format!("click-{}", sequence.get()),
                records,
                exposure: d.exposure,
                revision: d.revision,
                control,
                text: text.map(str::to_owned),
                checked,
            },
        )
    };
    let act = |d: &ExtensionDrawingDto, control, text: Option<&str>, checked| {
        click(d, None, control, text, checked)
    };
    let field = add.key;
    assert!(click(&empty, Some(CreateAnyway), 0, None, None).is_err());
    assert!(act(&empty, field, None, Some(true)).is_err());
    assert!(act(&empty, field, Some(&"é".repeat(513)), None).is_err());
    if reducing {
        let warning = records.readers.as_ref().unwrap();
        assert_eq!(warning.unknown, ["Mira"]);
        assert!(warning.old.is_empty() && warning.inline.is_empty());
        assert!(act(&empty, field, Some("Tea"), None).is_err());
    } else {
        assert!(records.readers.is_none());
        // The text alone fits. Its CBOR header takes it over the body limit.
        assert!(act(&empty, field, Some(&"é".repeat(511)), None).is_err());
    }
    let retry = next(on, Some(1)).drawing.unwrap();
    assert_eq!(retry.rows, empty.rows);
    if reducing {
        assert_eq!(retry.records, empty.records);
        assert!(click(&empty, Some(CreateAnyway), field, Some("Tea"), None).is_err());
        click(&retry, Some(CreateAnyway), field, Some("Tea"), None).unwrap();
    } else {
        assert_eq!(
            retry.records.as_ref().unwrap().notice.as_deref(),
            Some("This change is over 1,024 bytes once encoded.")
        );
        act(&retry, field, Some("Tea"), None).unwrap();
    }
    assert!(act(&retry, field, Some("Twice"), None).is_err());
    let added = next(on, Some(1)).drawing.unwrap();
    assert_eq!(added.rows.len(), 2);
    assert!(added.records.as_ref().unwrap().readers.is_none());
    let check = added.rows[1][0].key;
    assert_eq!(added.rows[1][0].label, "Tea");
    assert!(!added.rows[1][0].checked);
    assert!(added.rows[1].iter().all(|leaf| leaf.creates.is_none()));
    let review = || review_extension_settings(id, panel).unwrap().unwrap();
    let after = review();
    assert!(after.own_bytes.unwrap() > 0);
    assert_eq!(after.own_bytes, after.total_bytes);
    let saved = after.choices.unwrap();
    assert_eq!(saved.space_mb, 47);
    assert!(saved.on);
    for mb in [46, 47] {
        let lower = ExtensionChoicesDto {
            space_mb: mb,
            ..saved.clone()
        };
        assert!(change_extension(id, panel, settings(), lower).is_err());
        assert_eq!(review().choices.as_ref(), Some(&saved));
    }
    let more = ExtensionChoicesDto {
        space_mb: 55,
        ..saved
    };
    change_extension(id, panel, settings(), more.clone()).unwrap();
    let raised = review();
    assert_eq!(raised.choices, Some(more));
    assert_eq!(raised.own_bytes, after.own_bytes);
    // This control is from before the increase, on the same live run.
    assert!(click(&added, Some(CreateAnyway), check, None, Some(true)).is_err());
    act(&added, check, None, Some(true)).unwrap();
    show(2, None).unwrap();
    assert!(show(1, Some(view)).is_err());
    assert!(act(&added, check, None, Some(false)).is_err());
    show(
        3,
        Some(ExtensionViewDto {
            focused: false,
            ..view
        }),
    )
    .unwrap();
    let blurred = next(on, Some(3)).drawing.unwrap();
    assert!(blurred.rows[1][0].checked);
    assert!(act(&blurred, check, None, Some(false)).is_err());
    show(4, Some(view)).unwrap();
    let checked = next(on, Some(4)).drawing.unwrap();
    assert!(checked.rows[1][0].checked);
    let remove = checked.rows[1][1].key;
    assert!(click(&checked, Some(CreateAnyway), remove, None, None).is_err());
    act(&checked, remove, None, None).unwrap();
    let removed = next(on, Some(4)).drawing.unwrap();
    assert_eq!(removed.rows, empty.rows);
    assert!(act(&checked, check, None, Some(false)).is_err());

    // The removed group stays hidden. The first 48 visible originals
    // fit on one page, and paging must expire old controls.
    let mut first = removed;
    for n in 1..=49_usize {
        act(&first, field, Some(&format!("Item {n}")), None).unwrap();
        first = next(on, Some(4)).drawing.unwrap();
        assert_eq!(first.rows.len(), 1 + n.min(48));
        let records = first.records.as_ref().unwrap();
        assert_eq!(records.more, n > 48);
        assert!(!records.back && records.readers.is_none());
    }
    let navigate = |d: &ExtensionDrawingDto, button| click(d, Some(button), 0, None, None);
    navigate(&first, More).unwrap();
    let last = next(on, Some(4)).drawing.unwrap();
    let records = last.records.as_ref().unwrap();
    assert!(!records.more && records.back);
    assert_eq!(last.rows.len(), 2);
    let mut labels: Vec<_> = first.rows[1..]
        .iter()
        .chain(&last.rows[1..])
        .map(|row| row[0].label.clone())
        .collect();
    let mut expected: Vec<_> = (1..=49).map(|n| format!("Item {n}")).collect();
    labels.sort();
    expected.sort();
    assert_eq!(labels, expected);
    assert!(act(&first, first.rows[1][1].key, None, None).is_err());
    assert!(navigate(&first, More).is_err());
    navigate(&last, First).unwrap();
    let back = next(on, Some(4)).drawing.unwrap();
    assert_eq!(back.rows, first.rows);
    assert_eq!(back.records, first.records);
    switch_extension(id, panel, settings(), false).unwrap();
    assert_eq!(review().choices.unwrap().space_mb, 55);
    assert!(act(&back, field, Some("Off"), None).is_err());
    switch_extension(id, panel, settings(), true).unwrap();
    assert!(show(5, Some(view)).is_err());
    let restarted = next(on, None).instance;
    assert_ne!(restarted, run);
    show_extension_pane(id, restarted, key.clone(), 1, Some(view)).unwrap();
    let restored = next(on, Some(1)).drawing.unwrap();
    assert_eq!(restored.records, first.records);
    assert!(
        restored
            .rows
            .iter()
            .map(|r| &r[0].label)
            .eq(first.rows.iter().map(|r| &r[0].label))
    );
    assert!(act(&back, field, Some("Expired"), None).is_err());
    let remove = review_extension_removal(id, panel, copy.name, copy.digest).unwrap();
    confirm_extension(id, panel, remove.decision).unwrap();
    close_extension(id, panel);
    println!("Checklist: off, grant, add, set, hide, remove, page, restart and revoke passed");
}

#[cfg(not(prepare))]
fn window(id: u64, files: &[FileDto], rows: &[ItemRowDto], rt: &tokio::runtime::Runtime) {
    use extension_window::{ExtensionFailureDto as Failure, *};

    assert!(extensions_available(id));
    let first = open_extension(id).unwrap();
    assert!(open_extension(id).is_err());
    let inspect = |panel, name| {
        let i = files.iter().position(|f| f.file.name == name).unwrap();
        let file = &files[i];
        let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
        rt.block_on(inspect_extension(
            id,
            panel,
            i.try_into().unwrap(),
            file.clone(),
            post.changed,
        ))
    };
    let old = inspect(first, "example.lalia").unwrap().decision.unwrap();
    assert_eq!(
        inspect(first, "invalid.lalia").unwrap_err(),
        Failure::Invalid
    );
    assert_eq!(confirm_extension(id, first, old), Err(Failure::Changed));
    let old = inspect(first, "example.lalia").unwrap().decision.unwrap();
    assert_eq!(inspect(first, "future.lalia").unwrap_err(), Failure::Newer);
    assert_eq!(confirm_extension(id, first, old), Err(Failure::Changed));
    let future = "profile/extensions/filter-future.lalia";
    fs::copy("future.lalia", future).unwrap();
    for length in [None, Some(8192)] {
        if let Some(n) = length {
            fs::OpenOptions::new()
                .write(true)
                .open(future)
                .unwrap()
                .set_len(n)
                .unwrap();
        }
        let slots = extension_library(id, first).unwrap();
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].state, ExtensionSlotStateDto::Newer);
        assert!(slots[0].damage.is_none() && slots[0].installed.is_none());
        assert!(review_damaged_extension(id, first).is_err());
    }
    fs::remove_file(future).unwrap();
    println!("Newer signed header: saved attachment and recovery passed");
    let old = inspect(first, "example.lalia").unwrap().decision.unwrap();
    close_extension(id, first);
    let panel = open_extension(id).unwrap();
    close_extension(id, first);
    assert_eq!(confirm_extension(id, panel, old), Err(Failure::Changed));
    let other = inspect(panel, "other.lalia").unwrap();
    assert!(other.decision.is_some());
    let example = || inspect(panel, "example.lalia").unwrap();
    let confirm = |n| confirm_extension(id, panel, n);
    let absent = extension_status(id, panel, "friends".into()).unwrap();
    assert_eq!(absent, None);
    let discover = || review_extension_settings(id, panel);
    assert!(discover().unwrap().is_none());
    let late = example().decision.unwrap();
    let button = example().decision.unwrap();
    assert!(inspect(first, "example.lalia").is_err());
    assert_eq!(confirm(late), Err(Failure::Changed));
    assert_eq!(confirm(button), Err(Failure::WorkerMissing));
    fs::write("lalia-highlight-worker", b"not the pinned worker").unwrap();
    let wrong_worker = example().decision.unwrap();
    assert_eq!(confirm(wrong_worker), Err(Failure::Unavailable));
    fs::copy("spare", "lalia-highlight-worker").unwrap();
    assert_eq!(confirm(button), Err(Failure::Changed));
    let review = example();
    let copy = confirm(review.decision.unwrap()).unwrap().unwrap();
    assert_eq!(copy, review.incoming);
    let same = example();
    assert_eq!(same.installed.as_ref(), Some(&copy));
    let choices = ExtensionChoicesDto {
        channel: files[0].key.chat_id_hex.clone(),
        records: None,
        submit: None,
        post_answer: false,
        sources: None,
        read: true,
        mark: false,
        random: false,
        local_date: false,
        space_mb: 50,
        on: false,
    };
    let install = |n| install_extension(id, panel, n, choices.clone());
    let refused = same.decision.unwrap();
    let invalid = ExtensionChoicesDto {
        channel: "invalid".into(),
        ..choices.clone()
    };
    assert_eq!(
        install_extension(id, panel, refused, invalid),
        Err(Failure::Changed)
    );
    assert_eq!(install(refused), Err(Failure::Changed));
    let decision = example().decision.unwrap();
    assert_eq!(install(decision), Ok(copy.clone()));
    assert_eq!(install(decision), Err(Failure::Changed));
    let settings = || extension_settings(id, panel).unwrap();
    assert!(switch_extension(id, panel, settings(), true).is_err());
    let stale = settings();
    let found = discover().unwrap().unwrap();
    assert_eq!(found.installed, copy);
    assert_eq!(found.choices.as_ref(), Some(&choices));
    assert_eq!(
        switch_extension(id, panel, stale, true),
        Err(Failure::Changed)
    );
    let edit = found.decision.unwrap();
    let both = ExtensionChoicesDto {
        mark: true,
        ..choices.clone()
    };
    change_extension(id, panel, edit, both.clone()).unwrap();
    assert!(change_extension(id, panel, edit, both).is_err());
    let start = settings();
    switch_extension(id, panel, start, true).unwrap();
    let on = example().previous.unwrap();
    assert!(on.on && on.read && on.mark);
    // Review and run the list without changing
    // the highlight grant, then remove just the list.
    let list = inspect(panel, "list.lalia").unwrap();
    let list_choices = ExtensionChoicesDto {
        read: false,
        records: Some(ExtensionRecordAccessDto {
            read: true,
            save: true,
        }),
        on: true,
        ..choices.clone()
    };
    let installed =
        install_extension(id, panel, list.decision.unwrap(), list_choices.clone()).unwrap();
    assert_eq!(installed, list.incoming);
    let collision = inspect(panel, "collision.lalia").unwrap();
    assert_eq!(collision.incoming.name, installed.name);
    assert_ne!(collision.incoming.publisher, installed.publisher);
    assert_eq!(collision.installed.as_ref(), Some(&installed));
    assert!(collision.decision.is_none());
    let slots = extension_library(id, panel).unwrap();
    assert_eq!(slots.len(), 2);
    assert!(
        slots
            .iter()
            .all(|s| s.state == ExtensionSlotStateDto::Ready)
    );
    assert_eq!(slots[0].installed.as_ref(), Some(&copy));
    assert_eq!(slots[1].installed.as_ref(), Some(&installed));
    assert_eq!(discover().unwrap_err(), Failure::Unavailable);
    let select = |c: &ExtensionCopyDto| select_extension_settings(id, panel, c.clone()).unwrap();
    let old = select(&copy);
    assert_eq!(old.choices.as_ref(), Some(&on));
    assert_eq!(select(&installed).choices, Some(list_choices));
    assert_eq!(
        switch_extension(id, panel, old.decision.unwrap(), false),
        Err(Failure::Changed)
    );
    let mut last = 0;
    let (a, b) = loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        assert_eq!(frame.extension_runs.len(), 2);
        let full = rt.block_on(next_frame(id, 0)).unwrap().unwrap();
        last = full.number;
        let runs: Vec<_> = full
            .extension_runs
            .into_iter()
            .map(|d| d.run.unwrap())
            .collect();
        assert!(
            runs.iter()
                .all(|r| matches!(r.phase, ExtensionPhaseDto::On | ExtensionPhaseDto::Starting))
        );
        if runs.iter().all(|r| r.phase == ExtensionPhaseDto::On) {
            break (
                runs.iter().find(|r| r.copy == copy).unwrap().instance,
                runs.iter().find(|r| r.copy == installed).unwrap().instance,
            );
        }
    };
    assert_ne!(a, b);
    let key = installed.pane.clone().unwrap();
    resume_extension(id, 2, vec![key.clone()]);
    resume_extension(id, 1, vec![]);
    let view = ExtensionViewDto {
        width: 320,
        height: 480,
        scale: 1000,
        dark: false,
        focused: true,
    };
    assert!(show_extension_pane(id, a, key.clone(), 1, Some(view)).is_err());
    show_extension_pane(id, b, key.clone(), 1, Some(view)).unwrap();
    loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        assert_eq!(frame.extension_runs.len(), 2);
        assert!(
            frame
                .extension_runs
                .iter()
                .find(|d| d.instance == a)
                .unwrap()
                .run
                .is_none()
        );
        if let Some(run) = frame
            .extension_runs
            .iter()
            .find(|d| d.instance == b)
            .unwrap()
            .run
            .as_ref()
        {
            assert_eq!(run.phase, ExtensionPhaseDto::On);
            if run.drawing.is_some() {
                break;
            }
        }
    }
    resume_extension(id, 3, vec![]);
    let remove = review_extension_removal(id, panel, installed.name, installed.digest).unwrap();
    assert_eq!(confirm(remove.decision), Ok(None));
    assert!(show_extension_pane(id, b, key, 2, Some(view)).is_err());
    assert_eq!(extension_status(id, panel, "list".into()), Ok(None));
    assert_eq!(select(&copy).choices.as_ref(), Some(&on));
    let full = rt.block_on(next_frame(id, 0)).unwrap().unwrap();
    assert_eq!(full.extension_runs.len(), 1);
    assert_eq!(full.extension_runs[0].instance, a);
    assert_eq!(
        full.extension_runs[0].run.as_ref().unwrap().phase,
        ExtensionPhaseDto::On
    );
    assert_eq!(discover().unwrap().unwrap().installed, copy);
    assert_eq!(
        switch_extension(id, panel, start, false),
        Err(Failure::Changed)
    );
    switch_extension(id, panel, settings(), false).unwrap();
    let off = discover().unwrap().unwrap().choices.unwrap();
    assert!(!off.on && off.read && off.mark);
    // A stale decision leaves a grant alone. A matching decision with
    // a changed destination stops it, even though the file stays put.
    let slot = "profile/extensions/filter-friends.lalia";
    let refused = example().decision.unwrap();
    fs::copy("other.lalia", slot).unwrap();
    assert_eq!(install(refused), Err(Failure::Unavailable));
    assert_eq!(install(refused), Err(Failure::Changed));
    let passive = discover().unwrap().unwrap();
    assert_eq!(passive.installed, other.incoming);
    assert!(passive.choices.is_none());
    assert!(switch_extension(id, panel, passive.decision.unwrap(), true).is_err());
    fs::copy("example.lalia", slot).unwrap();
    assert!(switch_extension(id, panel, settings(), true).is_err());
    let status = || extension_status(id, panel, copy.name.clone());
    let pending = example().decision.unwrap();
    assert_eq!(status(), Ok(Some(copy.clone())));
    assert_eq!(confirm(pending), Err(Failure::Changed));
    let removal = |pin| review_extension_removal(id, panel, copy.name.clone(), pin);
    assert!(removal(other.incoming.digest).is_err());
    // Neither a failed save nor a failed revocation may claim success.
    // A directory in the record's place prevents both rename and unlink.
    let record = Path::new(slot).with_extension("permissions");
    fs::create_dir(&record).unwrap();
    assert_eq!(
        change_extension(id, panel, settings(), on),
        Err(Failure::Uncertain)
    );
    assert!(discover().unwrap().unwrap().choices.is_none());
    let blocked = removal(copy.digest.clone()).unwrap();
    assert_eq!(confirm(blocked.decision), Err(Failure::Uncertain));
    assert_eq!(status(), Ok(Some(copy.clone())));
    fs::remove_dir(record).unwrap();
    let remove = removal(copy.digest.clone()).unwrap();
    assert_eq!(remove.installed, copy);
    assert_eq!(install(remove.decision), Err(Failure::Changed));
    assert_eq!(confirm(remove.decision), Ok(None));
    assert_eq!(confirm(remove.decision), Err(Failure::Changed));
    assert_eq!(status(), Ok(None));
    assert!(discover().unwrap().is_none());
    fs::write(slot, b"broken").unwrap();
    assert_eq!(status(), Err(Failure::Unavailable));
    assert_eq!(discover().unwrap_err(), Failure::Unavailable);
    let problem = inspect(panel, "example.lalia").unwrap_err();
    assert_eq!(problem, Failure::Changed);
    let damaged = || review_damaged_extension(id, panel);
    let stale = damaged().unwrap();
    assert_eq!(stale.reason, ExtensionDamageDto::Invalid);
    assert_eq!(stale.name, copy.name);
    fs::write(slot, b"different damage").unwrap();
    assert!(confirm(stale.decision).is_err());
    assert_eq!(fs::read(slot).unwrap(), b"different damage");
    let repaired = damaged().unwrap();
    fs::copy("example.lalia", slot).unwrap();
    assert!(confirm(repaired.decision).is_err());
    assert_eq!(status(), Ok(Some(copy.clone())));
    assert_eq!(damaged().unwrap_err(), Failure::Unavailable);
    fs::write(slot, b"broken").unwrap();
    fs::write("profile/extensions/unexpected", b"").unwrap();
    assert_eq!(damaged().unwrap_err(), Failure::Unavailable);
    fs::remove_file("profile/extensions/unexpected").unwrap();
    fs::write("profile/extensions/filter-second.lalia", b"broken").unwrap();
    assert_eq!(damaged().unwrap_err(), Failure::Unavailable);
    let slots = extension_library(id, panel).unwrap();
    assert_eq!(slots.len(), 2);
    assert!(
        slots
            .iter()
            .all(|s| s.state == ExtensionSlotStateDto::Damaged)
    );
    assert_eq!(
        select_damaged_extension(id, panel, copy.name.clone())
            .unwrap()
            .name,
        copy.name
    );
    fs::remove_file("profile/extensions/filter-second.lalia").unwrap();
    let remove = damaged().unwrap();
    assert_eq!(confirm(remove.decision), Ok(None));
    assert_eq!(confirm(remove.decision), Err(Failure::Changed));
    assert!(!Path::new(slot).exists());
    fs::write("profile/extensions/unexpected", b"").unwrap();
    assert_eq!(status(), Err(Failure::Unavailable));
    assert_eq!(discover().unwrap_err(), Failure::Unavailable);
    assert_eq!(damaged().unwrap_err(), Failure::Unavailable);
    fs::remove_file("profile/extensions/unexpected").unwrap();
    assert_eq!(status(), Ok(None));
    close_extension(id, panel);
}
