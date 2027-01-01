//! Installed panes, including displacement in the middle of a submission.
use ExtensionPhaseDto::*;
use lalia_api::api::{extension_window::*, *};
use lalia_highlight_desktop::{Filters, WORKER_LIMIT};
use std::sync::atomic::Ordering;

type Run = ExtensionRunDto;

fn key(copy: &ExtensionCopyDto) -> String {
    copy.pane.clone().unwrap()
}

fn show(id: u64, run: &Run, exposure: u64, width: u32) {
    let view = ExtensionViewDto {
        width,
        height: 480,
        scale: 1000,
        dark: false,
        focused: true,
    };
    show_extension_pane(id, run.instance, key(&run.copy), exposure, Some(view)).unwrap();
}

fn submit(id: u64, run: &Run, action_id: &str, text: &str) -> Result<(), ExtensionFailureDto> {
    let drawing = run.drawing.as_ref().unwrap();
    let field = &drawing.rows[0][0];
    assert_eq!(field.label, "Add item");
    assert_eq!(field.creates, Some(true));
    activate_extension_control(
        id,
        run.instance,
        key(&run.copy),
        ExtensionActionDto {
            action_id: action_id.into(),
            records: None,
            exposure: drawing.exposure,
            revision: drawing.revision,
            control: field.key,
            text: Some(text.to_owned()),
            checked: None,
        },
    )
}

struct Page {
    rt: tokio::runtime::Runtime,
    id: u64,
    panel: u64,
}

impl Page {
    // Start with a full frame, then acknowledge every delta. A missing
    // run or an unexpected failure must fail the test, not wait forever.
    fn until(&self, name: &str, phase: ExtensionPhaseDto, rows: Option<usize>) -> Run {
        eprintln!("waiting for {name} {phase:?} {rows:?}");
        let mut last = 0;
        loop {
            let frame = self
                .rt
                .block_on(next_frame(self.id, last))
                .unwrap()
                .unwrap();
            let run = frame
                .extension_runs
                .into_iter()
                .filter_map(|d| d.run)
                .find(|r| r.copy.name == name);
            assert!(last != 0 || run.is_some(), "missing {name}");
            last = frame.number;
            let Some(run) = run else { continue };
            assert!(
                phase == Failed || run.phase != Failed,
                "{name}: {:?}",
                run.reason
            );
            if run.phase == phase
                && rows.is_none_or(|n| run.drawing.as_ref().is_some_and(|d| d.rows.len() == n))
            {
                return run;
            }
        }
    }

    fn settings(&self, copy: &ExtensionCopyDto) -> ExtensionSettingsDto {
        select_extension_settings(self.id, self.panel, copy.clone()).unwrap()
    }

    fn switch(&self, copy: &ExtensionCopyDto, on: bool) {
        let decision = self.settings(copy).decision.unwrap();
        switch_extension(self.id, self.panel, decision, on).unwrap();
    }

    fn raise_waiting(&self, copy: &ExtensionCopyDto, phase: ExtensionPhaseDto) -> Run {
        let before = self.until(&copy.name, phase, None);
        let settings = self.settings(copy);
        let mut choices = settings.choices.unwrap();
        assert!(choices.on);
        assert_eq!(choices, before.choices);
        let decision = settings.decision.unwrap();
        assert!(change_extension(self.id, self.panel, decision, choices.clone()).is_err());
        let settings = self.settings(copy);
        assert_eq!(settings.choices.as_ref(), Some(&choices));
        choices.space_mb += 10;
        let decision = settings.decision.unwrap();
        let prior = self.rt.block_on(next_frame(self.id, 0)).unwrap().unwrap();
        change_extension(self.id, self.panel, decision, choices.clone()).unwrap();
        assert_eq!(self.settings(copy).choices, Some(choices.clone()));
        let delta = self
            .rt
            .block_on(next_frame(self.id, prior.number))
            .unwrap()
            .unwrap();
        let after = delta
            .extension_runs
            .into_iter()
            .find(|entry| entry.instance == before.instance)
            .unwrap()
            .run
            .expect("the new allowance must reach the waiting pane");
        assert_eq!(after.phase, phase);
        assert_eq!(after.grant, before.grant);
        assert_eq!(after.instance, before.instance);
        assert_eq!(after.choices, choices);
        after
    }

    fn start(&self, copy: &ExtensionCopyDto) -> Run {
        self.switch(copy, true);
        let run = self.until(&copy.name, On, None);
        show(self.id, &run, 1, 320);
        let empty = self.until(&copy.name, On, Some(1));
        submit(self.id, &empty, &format!("add-{}", copy.name), "Milk").unwrap();
        let saved = self.until(&copy.name, On, Some(2));
        assert_eq!(saved.drawing.as_ref().unwrap().rows[1][0].label, "Milk");
        saved
    }
}

fn drawing_retries_do_not_count_as_filter_timeouts(page: &Page, run: &Run) {
    // Expire the first attempt of eight separate requests in the same run.
    // Each gets its own retry, even after the eighth replacement worker.
    for exposure in 3..=10 {
        lalia_api::EXPIRED.store(1, Ordering::SeqCst);
        show(page.id, run, exposure, 320);
        let shown = page.until("notes", On, Some(2));
        assert_eq!(lalia_api::EXPIRED.load(Ordering::SeqCst), 0);
        assert_eq!(shown.instance, run.instance);
        let drawing = shown.drawing.unwrap();
        assert_eq!(drawing.exposure, exposure);
        assert_eq!(drawing.rows[1][0].label, "Milk");
    }
    println!("Eight separate drawing retries stayed on");
}

fn main() {
    let commands = std::env::args().nth(1).as_deref() == Some("--commands");
    let profile = std::env::current_dir().unwrap().join("profile");
    let session = open_local_session(profile.to_str().unwrap().into(), true).unwrap();
    let id = session.session_id;
    let chat = if commands {
        std::fs::read_to_string("channel").unwrap()
    } else {
        session.default_chat_id_hex
    };
    let panel = open_extension(id).unwrap();
    let page = Page {
        rt: tokio::runtime::Runtime::new().unwrap(),
        id,
        panel,
    };
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    let looking = if commands { vec![chat.clone()] } else { vec![] };
    show_windows(id, 1, vec![window], looking).unwrap();
    let mut last = 0;
    let mut rows = None;
    let files = loop {
        let frame = page.rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if let Some(items) = frame.windows.into_iter().next().unwrap().rows {
            rows = Some(items);
        }
        if let Some(files) = frame.files
            && files.len() == if commands { 3 } else { 4 }
        {
            break files;
        }
    };
    let rows = rows.unwrap();
    if let Some(after) = std::env::args()
        .nth(2)
        .and_then(|a| a.strip_prefix("reopen-").map(str::to_owned))
    {
        let labelled = rows
            .iter()
            .filter(|r| {
                r.body
                    .chat
                    .as_ref()
                    .is_some_and(|b| b.command_package.is_some())
            })
            .count();
        assert_eq!(labelled, usize::from(after == "after"));
        assert!(do_load_drafts(id).unwrap().is_empty());
        close_extension(id, panel);
        close_session(id).unwrap();
        return;
    }
    let install = |name: &str| {
        let index = files
            .iter()
            .position(|f| f.file.name == format!("{name}.lalia"))
            .unwrap();
        let file = &files[index];
        let post = rows.iter().find(|r| r.id == file.key.item).unwrap();
        let offer = page
            .rt
            .block_on(inspect_extension(
                id,
                panel,
                index.try_into().unwrap(),
                file.clone(),
                post.changed,
            ))
            .unwrap();
        let choices = ExtensionChoicesDto {
            channel: chat.clone(),
            records: (!commands).then_some(ExtensionRecordAccessDto {
                read: true,
                save: true,
            }),
            submit: commands.then_some(true),
            post_answer: name == "dice" && std::env::args().nth(2).is_some(),
            sources: None,
            read: false,
            mark: false,
            local_date: false,
            random: name == "dice" && std::env::args().nth(2).as_deref() != Some("declined"),
            space_mb: if commands { 0 } else { 50 },
            on: false,
        };
        install_extension(id, panel, offer.decision.unwrap(), choices).unwrap()
    };
    if commands {
        if std::env::args().nth(2).as_deref() == Some("turns") {
            turns(&page, &chat, ["mirror", "units", "dice"].map(install));
            close_extension(id, panel);
            close_session(id).unwrap();
            drop(Filters::reserve(WORKER_LIMIT).unwrap());
            return;
        }
        if let Some(mode) = std::env::args().nth(2) {
            let copy = install("dice");
            page.switch(&copy, true);
            let run = page.until("dice", WaitingOpen, None);
            let request = |submission, argument: &str, retry| ExtensionSubmissionDto {
                window: format!(
                    "{:032x}",
                    match mode.as_str() {
                        "before" => 12,
                        "after" => 13,
                        "oversize" => 14,
                        "overrun" => 15,
                        "exhaust" => 16,
                        "retry" => 17,
                        "declined" => 31,
                        _ => unreachable!(),
                    }
                ),
                submission,
                grant: run.grant,
                copy: copy.clone(),
                channel: chat.clone(),
                argument: Some(argument.into()),
                post_answer: true,
                retry,
            };
            let call = |r| page.rt.block_on(submit_extension_command(id, r));
            let result = call(request(1, "4d6", false));
            match mode.as_str() {
                "declined" => {
                    assert!(!run.choices.random && run.choices.post_answer);
                    let notice = result.expect("declined random must stay private").unwrap();
                    assert_eq!(notice.posted, None);
                    assert!(notice.lines[0].contains("Use random numbers"));
                    assert_eq!(page.until("dice", On, None).grant, run.grant);
                    assert!(call(request(1, "4d6", true)).is_err());
                    let help = call(request(2, "help", false)).unwrap().unwrap();
                    assert_eq!(help.posted, None);
                    assert_eq!(help.lines, ["Write it like 4d6"]);
                }
                "before" | "after" => panic!("missed {mode} cut"),
                "retry" => assert_eq!(result.unwrap().unwrap().posted, Some(true)),
                _ => assert!(result.is_err()),
            }
            close_extension(id, panel);
            close_session(id).unwrap();
            return;
        }
        cards(
            &page,
            &chat,
            install("units"),
            install("mirror"),
            install("dice"),
        );
        close_extension(id, panel);
        close_session(id).unwrap();
        drop(Filters::reserve(WORKER_LIMIT).unwrap());
        return;
    }
    if std::env::args().nth(2).as_deref() == Some("reading") {
        let (starts, next) = std::sync::mpsc::channel();
        lalia_api::TURNS.set(starts).unwrap();
        let (ended, failed) = std::sync::mpsc::channel();
        lalia_api::ENDED.set(ended).unwrap();
        let [list, notes] = ["list", "notes"].map(install);
        page.switch(&list, true);
        let (name, began, finish) = next.recv().unwrap();
        assert_eq!(name, "list");
        page.switch(&notes, true);
        failed.recv().unwrap();
        let failed = page.until("notes", Failed, None);
        assert_eq!(failed.reason, Some(ExtensionStopDto::Unavailable));
        assert!(began.elapsed() < lalia_highlight_desktop::STARTUP);
        assert!(next.try_recv().is_err());
        finish.send(()).unwrap();
        page.until("list", On, None);
        close_extension(id, panel);
        close_session(id).unwrap();
        drop(Filters::reserve(WORKER_LIMIT).unwrap());
        println!("Changed reading grant ended the wait before any turn was free");
        return;
    }
    let [list, notes, tasks, errands] = ["list", "notes", "tasks", "errands"].map(install);
    let occupied = Filters::reserve(WORKER_LIMIT - 3).unwrap();
    let spare = Filters::reserve(1).unwrap();
    resume_extension(id, 1, vec![key(&list), key(&notes)]);
    let a = page.start(&list);
    let b = page.start(&notes);
    assert!(Filters::reserve(1).is_err());
    assert_eq!(
        a.drawing.as_ref().unwrap().rows,
        b.drawing.as_ref().unwrap().rows
    );
    assert_ne!(a.grant, b.grant);
    let original = page.settings(&list).own_bytes.unwrap();
    let other = page.settings(&notes).own_bytes.unwrap();
    assert!(original > 0 && other > 0);
    let held = held_save(id, &a, "held-one", "Tea");
    // A is hidden longest, but B is the only safe victim.
    show_extension_pane(id, a.instance, key(&list), 2, None).unwrap();
    resume_extension(id, 2, vec![key(&notes)]);
    show_extension_pane(id, b.instance, key(&notes), 2, None).unwrap();
    resume_extension(id, 3, vec![key(&tasks)]);
    page.switch(&tasks, true);
    page.until("tasks", On, None);
    page.until("notes", WaitingOpen, None);
    assert_eq!(page.until("list", On, None).instance, a.instance);
    resume_extension(id, 4, vec![key(&tasks), key(&notes)]);
    page.until("notes", WaitingCapacity, None);
    resume_extension(id, 5, vec![key(&tasks), key(&notes), key(&errands)]);
    resume_extension(id, 4, vec![]);
    page.switch(&errands, true);
    let queued = page.raise_waiting(&errands, WaitingCapacity);
    held();
    let restarted = page.until("notes", On, None);
    assert_ne!(restarted.instance, b.instance);
    assert_eq!(restarted.grant, b.grant);
    assert!(submit(id, &b, "expired", "wrong").is_err());
    page.until("list", WaitingOpen, None);
    page.until("errands", WaitingCapacity, None);
    drop(spare);
    assert_eq!(page.until("errands", On, None).choices, queued.choices);
    resume_extension(id, 6, vec![key(&notes), key(&errands), key(&list)]);
    let fresh = page.until("list", On, None);
    let hidden = page.raise_waiting(&tasks, WaitingOpen);
    assert_ne!(fresh.instance, a.instance);
    assert_eq!(fresh.grant, a.grant);
    show(id, &fresh, 3, 320);
    let mut current = page.until("list", On, Some(3));
    let items = &current.drawing.as_ref().unwrap().rows[1..];
    assert!(items.iter().any(|row| row[0].label == "Milk"));
    assert!(items.iter().any(|row| row[0].label == "Tea"));
    let used = page.settings(&list).own_bytes.unwrap();
    assert!(used > original);
    // An exact replay recovers the receipt without charging a second time.
    submit(id, &current, "held-one", "Tea").unwrap();
    current = page.until("list", On, Some(3));
    assert_eq!(page.settings(&list).own_bytes, Some(used));
    assert_eq!(page.settings(&notes).own_bytes, Some(other));
    // With neither saving, the longest hidden one must yield even
    // though the other was registered first.
    resume_extension(id, 7, vec![key(&notes), key(&list)]);
    resume_extension(id, 8, vec![key(&list)]);
    resume_extension(id, 9, vec![key(&list), key(&tasks)]);
    let resumed = page.until("tasks", On, None);
    assert_eq!(resumed.grant, hidden.grant);
    assert_eq!(resumed.choices, hidden.choices);
    page.until("errands", WaitingOpen, None);
    assert_eq!(page.until("notes", On, None).instance, restarted.instance);
    resume_extension(id, 10, vec![key(&list), key(&tasks), key(&notes)]);
    println!("Pending submission, oldest visible first, longest hidden first and receipt passed");
    drop(occupied);
    drawing_retries_do_not_count_as_filter_timeouts(&page, &restarted);
    for (i, why) in [ExtensionStopDto::TooSlow, ExtensionStopDto::Crashed]
        .into_iter()
        .enumerate()
    {
        if i == 1 {
            page.switch(&notes, true);
        }
        let run = page.until("notes", On, None);
        let stale = page.settings(&notes).decision.unwrap();
        let active = page.settings(&list);
        let before = active.own_bytes.unwrap();
        assert!(switch_extension(id, panel, stale, false).is_err());
        let save = held_save(id, &current, &format!("held-fault-{i}"), "Rice");
        if i == 0 {
            lalia_api::EXPIRED.store(2, Ordering::SeqCst);
        }
        show(id, &run, 11, if i == 0 { 320 } else { 333 });
        let post = do_send_post(
            id,
            chat.clone(),
            format!("chat-{i}"),
            "Still here".into(),
            "Still here".into(),
            None,
            vec![],
        )
        .unwrap();
        let failed = page.until("notes", Failed, None);
        assert_eq!(failed.reason, Some(why));
        assert_eq!(lalia_api::EXPIRED.load(Ordering::SeqCst), 0);
        let frame = page.rt.block_on(next_frame(id, 0)).unwrap().unwrap();
        assert!(
            frame.windows[0]
                .rows
                .as_ref()
                .unwrap()
                .iter()
                .any(|r| Some(&r.id) == post.item.as_ref())
        );
        save();
        current = page.until("list", On, Some(4 + i));
        assert_eq!(current.instance, fresh.instance);
        assert!(page.settings(&list).own_bytes.unwrap() > before);
        assert_eq!(page.settings(&notes).own_bytes, Some(other));
        println!("{why:?}: sibling save and chat passed");
    }
    show(id, &resumed, 1, 320);
    let empty = page.until("tasks", On, Some(1));
    submit(id, &empty, "task", "Pack").unwrap();
    let saved = page.until("tasks", On, Some(2));
    assert_eq!(saved.drawing.as_ref().unwrap().rows[1][0].label, "Pack");
    assert!(submit(id, &empty, "stale-task", "Twice").is_err());
    close_extension(id, panel);
    close_session(id).unwrap();
    drop(Filters::reserve(WORKER_LIMIT).unwrap());

    // After restart the same waiting label can precede a writer grant.
    // Editing the allowance must leave that copy dormant until shown.
    let id = open_local_session(profile.to_str().unwrap().into(), true)
        .unwrap()
        .session_id;
    let panel = open_extension(id).unwrap();
    let page = Page { id, panel, ..page };
    let mut last = 0;
    loop {
        let frame = page.rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if frame
            .extension_runs
            .iter()
            .any(|delta| delta.run.as_ref().is_some_and(|run| run.copy == tasks))
        {
            break;
        }
    }
    let dormant = page.raise_waiting(&tasks, WaitingOpen);
    assert_eq!(dormant.choices.space_mb, 70);
    drop(Filters::reserve(WORKER_LIMIT).unwrap());
    resume_extension(id, 1, vec![key(&tasks)]);
    let active = page.until("tasks", On, None);
    assert_eq!(active.choices, dormant.choices);
    show(id, &active, 1, 320);
    let restored = page.until("tasks", On, Some(2));
    let drawing = restored.drawing.unwrap();
    assert_eq!(drawing.rows[1][0].label, "Pack");
    let remove = |records| {
        let action = ExtensionActionDto {
            action_id: "remove-task".into(),
            records,
            exposure: drawing.exposure,
            revision: drawing.revision,
            control: drawing.rows[1][1].key,
            text: None,
            checked: None,
        };
        activate_extension_control(id, active.instance, key(&tasks), action)
    };
    assert!(remove(Some(ExtensionRecordsActionDto::CreateAnyway)).is_err());
    remove(None).unwrap();
    page.until("tasks", On, Some(1));
    assert!(remove(None).is_err());
    println!("Checklist: add, restart, targeted remove and stale presses passed");
    close_extension(id, panel);
    close_session(id).unwrap();
    println!("Both worker waits and a dormant restart kept the raised allowance");
}

fn turns(page: &Page, chat: &str, copies: [ExtensionCopyDto; 3]) {
    use std::future::{Future, poll_fn};
    use std::task::Poll;
    use std::time::Instant;
    assert_eq!(std::thread::available_parallelism().unwrap().get(), 1);
    let (starts, next) = std::sync::mpsc::channel();
    lalia_api::TURNS.set(starts).unwrap();
    let [mirror, units, dice] = copies.map(|copy| {
        page.switch(&copy, true);
        page.until(&copy.name, WaitingOpen, None)
    });
    let request = |run: &Run, submission, text: Option<&str>| ExtensionSubmissionDto {
        window: format!("{:032x}", 81),
        submission,
        grant: run.grant,
        channel: chat.to_owned(),
        copy: run.copy.clone(),
        argument: text.map(str::to_owned),
        post_answer: run.choices.post_answer,
        retry: false,
    };
    let submit = |run: &Run, number| {
        let mut pending = Box::pin(submit_extension_command(
            page.id,
            request(run, number, Some("3 km")),
        ));
        let polled = page
            .rt
            .block_on(poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx))));
        assert!(polled.is_pending());
        page.until(&run.copy.name, Starting, None);
        pending
    };
    let blocked = submit(&mirror, 1);
    let (name, began, release) = next.recv().unwrap();
    assert_eq!(name, "mirror");

    let cancelled = submit(&units, 2);
    assert!(
        page.rt
            .block_on(submit_extension_command(page.id, request(&units, 2, None)))
            .unwrap()
            .is_none()
    );
    assert!(page.rt.block_on(cancelled).is_err());
    page.until("units", WaitingOpen, None);
    drop(submit(&units, 3)); // The submitting window closed.
    page.until("units", WaitingOpen, None);
    let disabled = submit(&units, 4);
    page.switch(&units.copy, false);
    assert!(page.rt.block_on(disabled).is_err());
    assert!(next.try_recv().is_err());
    page.switch(&units.copy, true);
    let replacement = page.until("units", WaitingOpen, None);
    assert_ne!(units.grant, replacement.grant);
    let first = submit(&replacement, 5);
    let second = submit(&dice, 6);
    let occupied = Filters::reserve(WORKER_LIMIT - 3).unwrap();
    assert!(Filters::reserve(1).is_err());

    // Only the scheduler's deadline can start the next preparation.
    // The blocked thread is still holding its own worker place.
    let (name, granted, finish) = next.recv().unwrap();
    assert_eq!(name, "units");
    assert!(granted >= began + lalia_highlight_desktop::STARTUP);
    assert!(Filters::reserve(1).is_err());
    release.send(()).unwrap();
    assert!(page.rt.block_on(blocked).is_err());
    assert_eq!(
        page.until("mirror", Failed, None).reason,
        Some(ExtensionStopDto::Crashed)
    );
    drop(Filters::reserve(1).unwrap());
    assert!(
        next.try_recv().is_err(),
        "late exit gave away a second turn"
    );
    let released = Instant::now();
    finish.send(()).unwrap();
    assert_eq!(
        page.rt.block_on(first).unwrap().unwrap().lines,
        ["3 km = 3,000 m"]
    );
    let (name, granted, finish) = next.recv().unwrap();
    assert_eq!(name, "dice");
    assert!(granted >= released);
    finish.send(()).unwrap();
    assert_eq!(
        page.rt.block_on(second).unwrap().unwrap().lines,
        ["Write it like 4d6"]
    );
    assert!(next.try_recv().is_err());
    drop(occupied);
    println!("Startup turns: cancel, close, Off, expired read, order and late release passed");
}

fn cards(
    page: &Page,
    chat: &str,
    units: ExtensionCopyDto,
    mirror: ExtensionCopyDto,
    dice: ExtensionCopyDto,
) {
    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::task::Poll;
    let id = page.id;
    let rt = &page.rt;
    assert_ne!(units.publisher, mirror.publisher);
    for copy in [&units, &mirror] {
        assert_eq!(copy.command.as_deref(), Some("units"));
        assert!(copy.pane.is_none());
        let settings = page.settings(copy);
        assert!(!settings.choices.unwrap().on);
        assert_eq!(settings.own_bytes, None);
        page.switch(copy, true);
    }
    let a = page.until("units", WaitingOpen, None);
    let b = page.until("mirror", WaitingOpen, None);
    let ask = |run: &Run, window: u8, submission, text: Option<&str>| ExtensionSubmissionDto {
        window: format!("{window:032x}"),
        submission,
        grant: run.grant,
        channel: chat.to_owned(),
        copy: run.copy.clone(),
        argument: text.map(str::to_owned),
        post_answer: run.choices.post_answer,
        retry: false,
    };
    let call = |request| rt.block_on(submit_extension_command(id, request));
    let occupied = Filters::reserve(WORKER_LIMIT - 1).unwrap();
    let spare = Filters::reserve(1).unwrap();
    for wrong in 0..4 {
        let mut request = ask(&a, 1, 1, Some("3 km"));
        match wrong {
            0 => request.copy.publisher.clone_from(&mirror.publisher),
            1 => request.copy.digest.clone_from(&mirror.digest),
            2 => request.channel = "bad".into(),
            _ => request.grant = b.grant,
        }
        assert!(matches!(call(request), Err(ExtensionFailureDto::Changed)));
    }
    assert!(matches!(
        call(ask(&a, 1, 1, Some(&"é".repeat(513)))),
        Err(ExtensionFailureDto::Invalid)
    ));
    let mut cancelled = pin!(submit_extension_command(id, ask(&a, 1, 1, Some("3 km"))));
    assert!(
        rt.block_on(poll_fn(|cx| Poll::Ready(cancelled.as_mut().poll(cx))))
            .is_pending()
    );
    page.until("units", WaitingCapacity, None);
    assert!(call(ask(&a, 1, 1, None)).unwrap().is_none());
    assert!(rt.block_on(cancelled).is_err());
    assert!(call(ask(&a, 1, 1, Some("3 km"))).is_err());
    page.until("units", WaitingOpen, None);
    assert!(call(ask(&a, 4, 2, None)).unwrap().is_none());
    assert!(call(ask(&a, 4, 1, Some("1 km"))).is_err());
    assert!(call(ask(&a, 4, 2, Some("2 km"))).is_err());
    {
        let mut dropped = pin!(submit_extension_command(id, ask(&a, 4, 3, Some("7 km"))));
        assert!(
            rt.block_on(poll_fn(|cx| Poll::Ready(dropped.as_mut().poll(cx))))
                .is_pending()
        );
        page.until("units", WaitingCapacity, None);
    }
    page.until("units", WaitingOpen, None);
    assert!(call(ask(&a, 4, 3, Some("7 km"))).is_err());
    let mut first = pin!(submit_extension_command(id, ask(&a, 1, 2, Some("3 km"))));
    let mut second = pin!(submit_extension_command(id, ask(&a, 2, 1, Some("12 km"))));
    for pending in [&mut first, &mut second] {
        assert!(
            rt.block_on(poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx))))
                .is_pending()
        );
    }
    page.until("units", WaitingCapacity, None);
    assert!(call(ask(&a, 1, 2, Some("4 km"))).is_err());
    drop(spare);
    let two = rt.block_on(second).unwrap().unwrap();
    let one = rt.block_on(first).unwrap().unwrap();
    assert_eq!(one.title, "Units");
    assert_eq!(one.lines, ["3 km = 3,000 m"]);
    assert_eq!(two.lines, ["12 km = 12,000 m"]);
    let literal = " /msg Sam only-in-this-window";
    let echo = call(ask(&b, 1, 3, Some(literal))).unwrap().unwrap();
    assert_eq!(echo.lines, [literal]);
    page.until("units", WaitingOpen, None);
    drop(occupied);
    let frame = rt.block_on(next_frame(id, 0)).unwrap().unwrap();
    assert_eq!(frame.windows[0].rows.as_ref().unwrap().len(), 3);
    assert!(frame.extension_runs.iter().all(|f| {
        let run = f.run.as_ref().unwrap();
        run.marked.is_empty() && run.space.is_none() && run.drawing.is_none()
    }));
    println!("Two publishers, full capacity, cancellation and window privacy passed");
    for (i, why) in [ExtensionStopDto::TooSlow, ExtensionStopDto::Crashed]
        .into_iter()
        .enumerate()
    {
        if i == 0 {
            lalia_api::EXPIRED.store(2, Ordering::SeqCst);
        } else {
            page.switch(&mirror, true);
        }
        let run = page.until("mirror", if i == 0 { On } else { WaitingOpen }, None);
        let bad = ask(&run, 1, 4, Some(if i == 0 { "slow" } else { "!" }));
        let failed = rt.spawn(submit_extension_command(id, bad));
        let post = do_send_post(
            id,
            chat.into(),
            format!("post-{i}"),
            "Still here".into(),
            "Still here".into(),
            None,
            vec![],
        )
        .unwrap();
        assert!(post.item.is_some());
        let good = call(ask(&a, 3, i as u64 + 1, Some("5 km")))
            .unwrap()
            .unwrap();
        assert_eq!(good.lines, ["5 km = 5,000 m"]);
        assert!(rt.block_on(failed).unwrap().is_err());
        assert_eq!(page.until("mirror", Failed, None).reason, Some(why));
        assert_eq!(lalia_api::EXPIRED.load(Ordering::SeqCst), 0);
        println!("{why:?}: neighbouring command and Chat passed");
    }
    rolls(page, chat, &dice);
    page.switch(&units, false);
    assert!(call(ask(&a, 1, 5, Some("1 km"))).is_err());
    let settings = page.settings(&units);
    let mut choices = settings.choices.unwrap();
    assert!(units.requests_post && !units.requests_random && !choices.random);
    choices.post_answer = true;
    change_extension(id, page.panel, settings.decision.unwrap(), choices).unwrap();
    page.switch(&units, true);
    assert!(call(ask(&a, 1, 6, Some("1 km"))).is_err());
    let new = page.until("units", WaitingOpen, None);
    assert_ne!(new.grant, a.grant);
    let post = || call(ask(&new, 45, 1, Some("1 km")));
    assert_eq!(post().unwrap().unwrap().posted, Some(true));
    assert!(post().is_err());
    page.switch(&units, false);
    page.switch(&units, true);
    let new = page.until("units", WaitingOpen, None);
    let occupied = Filters::reserve(WORKER_LIMIT).unwrap();
    let mut lost = pin!(submit_extension_command(id, ask(&new, 1, 7, Some("9 km"))));
    assert!(
        rt.block_on(poll_fn(|cx| Poll::Ready(lost.as_mut().poll(cx))))
            .is_pending()
    );
    page.until("units", WaitingCapacity, None);
    take_roster(id, std::fs::read("loss.cbor").unwrap()).unwrap();
    assert!(rt.block_on(lost).is_err());
    assert!(call(ask(&new, 1, 8, Some("8 km"))).is_err());
    let settings = page.settings(&units);
    assert_eq!(settings.reason, Some(ExtensionStopDto::AccessLost));
    let saved = settings.choices.unwrap();
    assert!(!saved.on);
    assert_eq!(saved.submit, Some(false));
    drop(occupied);
    println!("Signed access loss withdrew the waiting question and cleared consent");
}

fn rolls(page: &Page, chat: &str, dice: &ExtensionCopyDto) {
    let id = page.id;
    let call = |r| page.rt.block_on(submit_extension_command(id, r));
    let ask = |run: &Run, window: u8, text: &str| ExtensionSubmissionDto {
        window: format!("{window:032x}"),
        submission: 1,
        grant: run.grant,
        channel: chat.to_owned(),
        copy: run.copy.clone(),
        argument: Some(text.into()),
        post_answer: run.choices.post_answer,
        retry: false,
    };
    assert_eq!(dice.command.as_deref(), Some("roll"));
    assert!(dice.requests_post);
    page.switch(dice, true);
    let private = page.until("dice", WaitingOpen, None);
    assert!(!private.choices.post_answer);
    let mut forged = ask(&private, 5, "4d6");
    forged.post_answer = true;
    assert!(call(forged).is_err());
    let help = call(ask(&private, 6, "201d6")).unwrap().unwrap();
    assert_eq!(help.posted, None);
    assert_eq!(help.lines, ["Write it like 4d6"]);
    let large = call(ask(&private, 18, "200d1000")).unwrap().unwrap();
    assert_eq!(large.posted, None);
    assert_eq!(large.lines, ["200d1000: 200"]);
    let card = call(ask(&private, 7, "4d6")).unwrap().unwrap();
    assert_eq!(card.posted, None);
    assert_eq!(card.lines, ["4d6: 4"]);
    assert!(call(ask(&private, 7, "4d6")).is_err());
    page.switch(dice, false);
    let settings = page.settings(dice);
    let mut choices = settings.choices.unwrap();
    choices.post_answer = true;
    change_extension(id, page.panel, settings.decision.unwrap(), choices).unwrap();
    page.switch(dice, true);
    let public = page.until("dice", WaitingOpen, None);
    assert!(public.choices.post_answer);
    assert!(call(ask(&private, 8, "4d6")).is_err());
    assert!(call(ask(&public, 7, "4d6")).is_err());
    for (i, input) in [
        "",
        "0d6",
        "1d1",
        "1d1001",
        "1d06",
        "01d6",
        "1d",
        "abc",
        "2d3d4",
        "+1d6",
        &"a".repeat(1024),
    ]
    .into_iter()
    .enumerate()
    {
        let help = call(ask(&public, 19 + i as u8, input)).unwrap().unwrap();
        assert_eq!(help.posted, None);
        assert_eq!(help.lines, ["Write it like 4d6"]);
    }
    println!("Guest checked 200 dice and returned private help without a draw");

    let held = |window, change: &dyn Fn()| {
        let (submitted, waiting) = std::sync::mpsc::sync_channel(0);
        let (release, held) = std::sync::mpsc::sync_channel(0);
        let request = ask(&public, window, "4d6");
        let thread = std::thread::spawn(move || {
            lalia_api::SUBMISSION.set(Some((submitted, held)));
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(submit_extension_command(id, request))
        });
        waiting.recv().unwrap();
        change();
        release.send(()).unwrap();
        thread.join().unwrap()
    };
    let roster = |file: &str| take_roster(id, std::fs::read(file).unwrap()).unwrap();
    let refused = held(8, &|| roster("archive.cbor")).unwrap().unwrap();
    assert_eq!(refused.posted, Some(false));
    assert_eq!(refused.lines, ["4d6: 4"]);
    let mut wrong = ask(&public, 8, "4d8");
    wrong.retry = true;
    assert!(call(wrong).is_err());
    roster("restore.cbor");
    let mut retry = ask(&public, 8, "4d6");
    retry.retry = true;
    assert_eq!(call(retry).unwrap().unwrap().posted, Some(true));
    println!("Archived channel refused, restored channel posted the frozen answer");
    for window in [9, 10] {
        assert_eq!(
            call(ask(&public, window, "4d6")).unwrap().unwrap().posted,
            Some(true)
        );
        assert!(call(ask(&public, window, "4d6")).is_err());
    }
    let frame = page.rt.block_on(next_frame(id, 0)).unwrap().unwrap();
    let rows = frame.windows[0].rows.as_ref().unwrap();
    let answers: Vec<_> = rows
        .iter()
        .filter(|r| {
            r.body
                .chat
                .as_ref()
                .is_some_and(|m| m.command_package.is_some())
        })
        .collect();
    assert_eq!(answers.len(), 3);
    for row in &answers {
        let body = row.body.chat.as_ref().unwrap();
        assert_eq!(body.text, "4d6: 4");
        assert!(body.mentioned_member_ids.is_none() && !body.names_me && body.can_erase);
        assert_eq!(&body.command_package.as_ref().unwrap()[32..], b"dice");
    }
    let erase = answers
        .iter()
        .find(|r| r.client_id == Some(format!("{:032x}{:016x}", 9, 1)))
        .unwrap();
    assert!(
        do_withdraw_post(id, chat.into(), "erase-roll".into(), erase.id.clone(), true)
            .unwrap()
            .refusal
            .is_none()
    );
    assert!(call(ask(&public, 9, "4d6")).is_err());
    assert!(do_load_drafts(id).unwrap().is_empty());
    let withdrawn = held(30, &|| {
        let mut dismiss = ask(&public, 30, "4d6");
        dismiss.argument = None;
        assert!(call(dismiss).unwrap().is_none());
    });
    assert!(withdrawn.is_err());
    assert!(call(ask(&public, 30, "4d6")).is_err());
    println!("Dismiss withdrew a queued answer and barred a delayed duplicate");
    assert!(held(11, &|| page.switch(dice, false)).is_err());
    println!("Dice: private, refusal, unchanged retry, two windows and erasure passed");
}

// If the host refuses the press before submission, the channel closes
// immediately and the test fails at the missing acknowledgement.
fn held_save(id: u64, run: &Run, action: &str, text: &'static str) -> impl FnOnce() + use<> {
    let run = run.clone();
    let action = action.to_owned();
    let (submitted, waiting) = std::sync::mpsc::sync_channel(0);
    let (release, held) = std::sync::mpsc::sync_channel(0);
    let thread = std::thread::spawn(move || {
        lalia_api::SUBMISSION.set(Some((submitted, held)));
        submit(id, &run, &action, text).unwrap();
    });
    waiting.recv().unwrap();
    move || {
        release.send(()).unwrap();
        thread.join().unwrap();
    }
}
