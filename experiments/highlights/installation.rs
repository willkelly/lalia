//! Two separate programs. Only the first has the test helpers.
use lalia_api::api::*;
use std::fs;
use std::path::Path;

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
    let session = create_profile(profile.to_str().unwrap().into(), person.into(), true).unwrap();
    show(&session);
    let id = session.session_id;
    let folder = root.join("downloads");
    fs::create_dir(&folder).unwrap();
    let mut app = App::open(id);
    if demo || mode.as_deref() == Some("--message") {
        let dir = root.join("mira").to_str().unwrap().to_owned();
        let offer = export_join(id).unwrap();
        let request = prepare_join(dir.clone(), "Mira".into(), None, offer).unwrap();
        let join = admit_member_device(id, request).unwrap();
        let peer = open_joined_session(dir, join, true).unwrap();
        connect_sessions(id, peer.session_id).unwrap();
        let post = do_send_post(
            peer.session_id,
            session.default_chat_id_hex.clone(),
            "movie".into(),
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
        let sent = do_send_post(id, chat.clone(), name.into(), String::new(), None, files);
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
        assert!(do_want_file(id, key.clone(), Some(to)).unwrap());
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
            assert_eq!(files.len(), 4);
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
        "install" => {
            let error = inspect("invalid.lalia").unwrap_err();
            assert!(error.to_string().starts_with("invalid package: Signature"));
            let other = inspect("other.lalia").unwrap();
            assert!(other.posted_by.is_some() && other.current.is_none());
            let error = panel.confirm(&other).unwrap_err();
            assert_eq!(error.to_string(), "only the supplied example can run");
            assert!(!slot.exists());
            fs::copy("other.lalia", slot).unwrap();
            let replacement = inspect("other.lalia").unwrap();
            assert_eq!(replacement.current, replacement.incoming);
            let error = panel.confirm(&replacement).unwrap_err();
            assert_eq!(error.to_string(), "only the supplied example can run");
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
        window(id, &files, &rows);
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
    use extension_window::*;
    let panel = open_extension(id).unwrap();
    let i = files
        .iter()
        .position(|f| f.file.name == "list.lalia")
        .unwrap();
    let file = &files[i];
    let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
    let decision = || {
        inspect_extension(id, panel, i.try_into().unwrap(), file.clone(), post.changed)
            .unwrap()
            .decision
            .unwrap()
    };
    let choices = ExtensionChoicesDto {
        channel: file.key.chat_id_hex.clone(),
        read: false,
        mark: false,
        pane: false,
    };
    for (read, mark) in [(true, false), (false, true)] {
        let button = decision();
        let mixed = ExtensionChoicesDto {
            pane: true,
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
    let key = copy.pane.unwrap();
    let reducing = std::env::args().nth(2).as_deref() == Some("reducing");
    let publisher = if reducing {
        "4928b711a8818580fdd7b6254c9eaa5523ab852592780c72a318ed0d10495c7a"
    } else {
        "93b6c2cd97e6d5e13528e96145af603864c66e0367f1342e5a72018cdf4a4d71"
    };
    assert_eq!(key, format!("extension:{publisher}:list:home"));
    let settings = || extension_settings(id, panel).unwrap();
    assert!(switch_extension(id, panel, settings(), true).is_err());
    change_extension(
        id,
        panel,
        settings(),
        ExtensionChoicesDto {
            pane: true,
            ..choices
        },
    )
    .unwrap();
    let mut next = |phase, exposure| loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if let Some(run) = frame.extension_run {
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
    let initial = next(on, Some(1)).drawing.unwrap();
    assert!(!initial.list.as_ref().unwrap().selected);
    assert!(initial.rows.is_empty());
    let sequence = std::cell::Cell::new(0);
    let click = |d: &ExtensionDrawingDto, list, control, text: Option<&str>, checked| {
        sequence.set(sequence.get() + 1);
        activate_extension_control(
            id,
            run,
            key.clone(),
            ExtensionActionDto {
                action_id: format!("click-{}", sequence.get()),
                list,
                exposure: d.exposure,
                revision: d.revision,
                control,
                text: text.map(str::to_owned),
                checked,
            },
        )
    };
    let start = |d| click(d, Some(ExtensionListActionDto::Start), 0, None, None);
    start(&initial).unwrap();
    assert!(start(&initial).is_err());
    let empty = next(on, Some(1)).drawing.unwrap();
    assert!(empty.list.as_ref().unwrap().selected);
    assert_eq!(empty.rows.len(), 1);
    let act = |d: &ExtensionDrawingDto, control, text: Option<&str>, checked| {
        click(d, None, control, text, checked)
    };
    let field = empty.rows[0][0].key;
    assert!(act(&empty, field, None, Some(true)).is_err());
    assert!(act(&empty, field, Some(&"é".repeat(513)), None).is_err());
    // The text alone fits. Its CBOR header takes it over the body limit.
    assert!(act(&empty, field, Some(&"é".repeat(511)), None).is_err());
    let retry = next(on, Some(1)).drawing.unwrap();
    assert_eq!(retry.rows, empty.rows);
    assert_eq!(
        retry.list.as_ref().unwrap().notice.as_deref(),
        Some("This change is over 1,024 bytes once encoded.")
    );
    act(&retry, field, Some("Tea"), None).unwrap();
    assert!(act(&retry, field, Some("Twice"), None).is_err());
    let added = next(on, Some(1)).drawing.unwrap();
    assert_eq!(added.rows.len(), 2);
    let check = added.rows[1][0].key;
    assert_eq!(added.rows[1][0].label, "Tea");
    assert!(!added.rows[1][0].checked);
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
    start(&checked).unwrap();
    let other = next(on, Some(4)).drawing.unwrap();
    assert_eq!(other.rows, empty.rows);
    let choices = &other.list.as_ref().unwrap().choices;
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].author, "Tester");
    assert!(act(&checked, check, None, Some(false)).is_err());
    click(&other, Some(ExtensionListActionDto::Open), 0, None, None).unwrap();
    let original = next(on, Some(4)).drawing.unwrap();
    assert_eq!(original.rows, checked.rows);
    let checked = original;
    act(&checked, checked.rows[1][1].key, None, None).unwrap();
    let removed = next(on, Some(4)).drawing.unwrap();
    assert_eq!(removed.rows, empty.rows);
    switch_extension(id, panel, settings(), false).unwrap();
    assert!(act(&removed, field, Some("Off"), None).is_err());
    switch_extension(id, panel, settings(), true).unwrap();
    assert!(show(5, Some(view)).is_err());
    let remove = review_extension_removal(id, panel, copy.name, copy.digest).unwrap();
    confirm_extension(id, panel, remove.decision).unwrap();
    close_extension(id, panel);
    println!("Installed list: off, grant, submit, set, hide, remove, restart and revoke passed");
}

#[cfg(not(prepare))]
fn window(id: u64, files: &[FileDto], rows: &[ItemRowDto]) {
    use extension_window::{ExtensionFailureDto as Failure, *};

    assert!(extensions_available(id));
    let first = open_extension(id).unwrap();
    assert!(open_extension(id).is_err());
    let inspect = |panel, name| {
        let i = files.iter().position(|f| f.file.name == name).unwrap();
        let file = &files[i];
        let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
        inspect_extension(id, panel, i.try_into().unwrap(), file.clone(), post.changed)
    };
    let old = inspect(first, "example.lalia").unwrap().decision.unwrap();
    assert_eq!(
        inspect(first, "invalid.lalia").unwrap_err(),
        Failure::Invalid
    );
    assert_eq!(confirm_extension(id, first, old), Err(Failure::Changed));
    let old = inspect(first, "example.lalia").unwrap().decision.unwrap();
    close_extension(id, first);
    let panel = open_extension(id).unwrap();
    close_extension(id, first);
    assert_eq!(confirm_extension(id, panel, old), Err(Failure::Changed));
    let other = inspect(panel, "other.lalia").unwrap();
    assert!(other.decision.is_none());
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
        read: true,
        mark: false,
        pane: false,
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
    // Both copies are pinned. Refusing the second must leave the first
    // reachable through Settings with its original permission.
    let list = inspect(panel, "list.lalia").unwrap();
    assert_eq!(confirm(list.decision.unwrap()), Err(Failure::Unavailable));
    assert_eq!(extension_status(id, panel, "list".into()), Ok(None));
    assert_eq!(discover().unwrap().unwrap().installed, copy);
    assert_eq!(
        switch_extension(id, panel, start, false),
        Err(Failure::Changed)
    );
    switch_extension(id, panel, settings(), false).unwrap();
    // A stale decision leaves a grant alone. A matching decision with
    // a changed destination stops it, even though the file stays put.
    let slot = "profile/extensions/filter-friends.lalia";
    let refused = example().decision.unwrap();
    fs::copy("other.lalia", slot).unwrap();
    assert_eq!(install(refused), Err(Failure::Unavailable));
    assert_eq!(install(refused), Err(Failure::Changed));
    let passive = discover().unwrap().unwrap();
    assert_eq!(passive.installed, other.incoming);
    assert!(passive.decision.is_none());
    assert_eq!(extension_settings(id, panel), Err(Failure::Changed));
    fs::copy("example.lalia", slot).unwrap();
    assert!(switch_extension(id, panel, settings(), true).is_err());
    let status = || extension_status(id, panel, copy.name.clone());
    let pending = example().decision.unwrap();
    assert_eq!(status(), Ok(Some(copy.clone())));
    assert_eq!(confirm(pending), Err(Failure::Changed));
    let removal = |pin| review_extension_removal(id, panel, copy.name.clone(), pin);
    assert!(removal(other.incoming.digest).is_err());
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
    fs::remove_file(slot).unwrap();
    fs::write("profile/extensions/unexpected", b"").unwrap();
    assert_eq!(status(), Err(Failure::Unavailable));
    assert_eq!(discover().unwrap_err(), Failure::Unavailable);
    fs::remove_file("profile/extensions/unexpected").unwrap();
    assert_eq!(status(), Ok(None));
    close_extension(id, panel);
}
