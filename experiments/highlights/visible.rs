//! Disposable Linux input exercise. Two real local sessions, no UI or test API.
//! This caller owns both ends and is the only writer of its temporary library.
use lalia_api::api::extensions::{Panel, Permission, Phase, Reason, Rights, Slot};
use lalia_api::api::*;
use lalia_highlight_desktop::{Filters, WORKER_LIMIT};
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

const BOTH: Rights = Rights {
    read: true,
    mark: true,
    random: false,
    local_date: false,
    records: None,
    submit: None,
    post_answer: false,
    sources: None,
};

fn profile(name: &str) -> String {
    std::env::current_dir()
        .unwrap()
        .join(name)
        .to_str()
        .unwrap()
        .into()
}

fn enroll() {
    let founder = open_local_session(profile("profile"), true)
        .unwrap()
        .session_id;
    let offer = export_join(founder).unwrap();
    let dir = profile("mira");
    let request = prepare_join(dir.clone(), "Mira".into(), None, offer).unwrap();
    let join = admit_member_device(founder, request).unwrap();
    let other = open_joined_session(dir, join, true).unwrap();
    close_session(other.session_id).unwrap();
    close_session(founder).unwrap();
}

fn mira() {
    let session = open_local_session(profile("mira"), true).unwrap();
    let id = session.session_id;
    let chat = || session.default_chat_id_hex.clone();
    let mut item = String::new();
    for (n, line) in std::io::stdin().lock().lines().enumerate() {
        let text = line.unwrap();
        let op = format!("turn-{n}");
        let answer = match text.as_str() {
            "edit" => do_edit_post(
                id,
                chat(),
                op,
                item.clone(),
                "Tea?".into(),
                "Tea?".into(),
                None,
            ),
            "back" => do_edit_post(
                id,
                chat(),
                op,
                item.clone(),
                "Which film?".into(),
                "Which film?".into(),
                None,
            ),
            "delete" => do_withdraw_post(id, chat(), op, item.clone(), false),
            "react" => do_set_reaction(id, chat(), op, item.clone(), "👍".into(), true),
            _ => {
                let sent = do_send_post(id, chat(), op, text.clone(), text, None, vec![]).unwrap();
                item = sent.item.clone().unwrap();
                Ok(sent)
            }
        }
        .unwrap();
        assert!(answer.refusal.is_none(), "{}", answer.reason);
    }
    close_session(id).unwrap();
}

struct Page {
    id: u64,
    chat: String,
    show: u64,
    number: u64,
    rows: Vec<ItemRowDto>,
    arrival: i64,
    channels: Option<ChannelsViewDto>,
    rings: u64,
    extension: Option<extension_window::ExtensionRunDto>,
    files: Vec<FileDto>,
    runtime: tokio::runtime::Runtime,
}

impl Page {
    fn show(&mut self, focused: bool) {
        self.load(focused, 64);
    }

    fn load(&mut self, focused: bool, limit: u32) {
        self.show += 1;
        let window = WindowRequestDto {
            chat_id_hex: self.chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit,
            at: None,
        };
        let looking = if focused {
            vec![self.chat.clone()]
        } else {
            vec![]
        };
        show_windows(self.id, self.show, vec![window], looking).unwrap();
        self.until(|_| true);
    }

    fn until(&mut self, ready: impl Fn(&Self) -> bool) {
        self.frames(None, ready);
    }

    fn frames(&mut self, announce: Option<&str>, ready: impl Fn(&Self) -> bool) {
        eprintln!(
            "waiting for a frame after {} (show {})",
            self.number, self.show
        );
        loop {
            let frame = self
                .runtime
                .block_on(next_frame(self.id, self.number))
                .unwrap()
                .unwrap();
            assert_eq!(frame.show_number, self.show);
            self.number = frame.number;
            assert!(frame.extension_runs.len() <= 1);
            self.extension = frame.extension_runs.into_iter().next().map(|delta| {
                let run = delta.run.or_else(|| self.extension.take()).unwrap();
                assert_eq!(run.instance, delta.instance);
                run
            });
            self.channels = Some(frame.channels);
            let window = frame.windows.into_iter().next().unwrap();
            assert_eq!(window.chat_id_hex, self.chat);
            self.arrival = window.arrival;
            if let Some(rows) = window.rows {
                self.rows = rows;
            }
            if let Some(files) = frame.files {
                self.files = files;
            }
            // Alerts and unread counts share a snapshot. The window can
            // already include a later commit, so wait for both reads.
            let arrived = announce.filter(|_| self.channel().unread_count == Some(1));
            if let Some(text) = arrived {
                let [alert] = frame.alerts.chats.as_slice() else {
                    panic!("expected exactly one native alert");
                };
                assert_eq!(alert.chat_id_hex, self.chat);
                assert_eq!(alert.count, 1);
                assert_eq!(alert.text, text);
                assert_eq!(alert.item, self.rows.last().unwrap().id);
                self.rings += 1;
            } else {
                assert!(frame.alerts.chats.is_empty());
            }
            assert_eq!(frame.alerts.rings, self.rings, "native ring count");
            if window.status.state == StateDto::Ready && arrived == announce && ready(self) {
                return;
            }
        }
    }

    fn channel(&self) -> &ChannelViewDto {
        self.channels
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .find(|c| c.id_hex == self.chat)
            .unwrap()
    }

    fn level(&mut self, level: AlertLevelDto) {
        let choice = do_set_alert(
            self.id,
            self.channels.as_ref().unwrap().personal_chat_id_hex.clone(),
            Some(self.chat.clone()),
            format!("choose-{level:?}"),
            Some(level),
        )
        .unwrap();
        assert_eq!(choice.refusal, None);
        self.until(|p| p.channel().own_alert == Some(level));
    }

    fn read(&mut self) {
        let answer = do_mark_read(
            self.id,
            self.channels.as_ref().unwrap().personal_chat_id_hex.clone(),
            self.chat.clone(),
            format!("read-{}", self.number),
            self.rows.last().unwrap().at.clone(),
            self.arrival,
        )
        .unwrap();
        assert_eq!(answer.refusal, None);
        self.until(|p| p.channel().unread_count == Some(0));
    }

    fn has(&self, text: &str) -> bool {
        self.rows
            .iter()
            .any(|r| r.body.chat.as_ref().is_some_and(|b| b.text == text))
    }
    fn start(&mut self, run: &Permission) {
        run.turn_on().unwrap();
        self.until(|_| run.status().unwrap().phase != Phase::Starting);
        assert_eq!(run.status().unwrap().phase, Phase::On);
        assert!(Filters::reserve(WORKER_LIMIT).is_err());
        drop(Filters::reserve(WORKER_LIMIT - 1).unwrap());
        // The status can change just after the Starting frame was built.
        self.show(true);
    }

    fn failed(&mut self, run: &Permission, reason: Reason) {
        run.turn_on().unwrap();
        self.until(|_| run.status().unwrap().phase != Phase::Starting);
        assert_eq!(run.status().unwrap().phase, Phase::Failed(reason));
        assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    }

    fn install(&self, panel: &Panel) -> Permission {
        let (index, file) = self
            .files
            .iter()
            .enumerate()
            .find(|(_, f)| f.file.name == "example.lalia")
            .unwrap();
        let post = self.rows.iter().find(|r| r.id == file.key.item).unwrap();
        let offer = panel.inspect_saved(index, file, post.changed).unwrap();
        let run = panel.install(&offer, &self.chat, BOTH).unwrap();
        assert_eq!(run.status().unwrap().phase, Phase::Off);
        assert!(Filters::reserve(WORKER_LIMIT).is_ok());
        let copy = offer.incoming.unwrap();
        let bytes = std::fs::read("profile/extensions/filter-friends.lalia").unwrap();
        let package = lalia_release::package::open(&bytes).unwrap();
        assert_eq!(copy.pin, package.pin);
        assert_eq!(run.status().unwrap().copy, copy);
        assert_eq!(panel.status().unwrap().slots, [Slot::Installed(copy)]);
        run
    }

    fn check(&mut self, run: &Permission, calls: u64, marks: usize) {
        if run.status().unwrap().pending != 0 {
            self.until(|_| run.status().unwrap().pending == 0);
        }
        let answer = run.status().unwrap();
        assert_eq!(answer.phase, Phase::On);
        assert_eq!((answer.dispatched, answer.marks.len()), (calls, marks));
        // The answer can arrive just after the last frame. Wait for its
        // wake even if nothing else in the chat has changed.
        let drawn = |p: &Page| {
            p.extension.as_ref().is_some_and(|e| {
                e.instance == answer.instance
                    && e.phase == extension_window::ExtensionPhaseDto::On
                    && e.marked.len() == marks
            })
        };
        if !drawn(self) {
            self.until(drawn);
        }
        let frame = self.extension.as_ref().unwrap();
        assert_eq!(frame.copy.name, answer.copy.name);
        assert_eq!(frame.copy.publisher, answer.copy.publisher);
        assert_eq!(
            frame.copy,
            extension_window::ExtensionCopyDto::from(answer.copy)
        );
        assert_eq!(frame.choices.channel, answer.channel);
        assert!(frame.choices.read && frame.choices.mark);
        for mark in answer.marks {
            assert!(frame.marked.contains(&mark.item));
            let row = self.rows.iter().find(|r| r.id == mark.item).unwrap();
            assert_eq!(row.body.chat.as_ref().unwrap().text, mark.text);
            assert!(mark.text.contains("film") || mark.text == "old book");
        }
    }
}

/// Start a new process without a peer, first with and then without the worker.
fn restart(mode: &str) {
    use extension_window::*;
    let session = open_local_session(profile("profile"), true).unwrap();
    let id = session.session_id;
    let window = open_extension(id).unwrap();
    let settings = review_extension_settings(id, window).unwrap().unwrap();
    assert_eq!(
        settings.reason,
        (mode == "restart").then_some(ExtensionStopDto::MissingWorker)
    );
    let saved = settings.choices.unwrap();
    assert!(saved.read && saved.mark && saved.records.is_none());
    assert_eq!(saved.on, mode != "restart");
    assert_ne!(saved.channel, session.default_chat_id_hex);
    assert_eq!(
        Path::new("lalia-highlight-worker").exists(),
        matches!(mode, "resume" | "changed")
    );
    close_extension(id, window);
    let panel = Panel::open(id).unwrap();
    assert!(panel.permission().unwrap().is_none());
    show_windows(id, 1, vec![], vec![session.default_chat_id_hex.clone()]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut last = 0;
    loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if !saved.on {
            assert!(frame.extension_runs.is_empty());
            break;
        }
        if let Some(run) = frame.extension_runs.into_iter().next().and_then(|f| f.run) {
            assert_eq!(run.phase, ExtensionPhaseDto::WaitingOpen);
            assert_eq!(run.choices, saved);
            assert!(run.drawing.is_none() && run.marked.is_empty());
            assert!(panel.permission().unwrap().is_none());
            break;
        }
    }
    let slot = Path::new("profile/extensions/filter-friends.lalia");
    if mode == "changed" {
        // A new show number wakes observers. Opening the wrong channel
        // must not consult the changed file or lose the waiting state.
        std::fs::copy("other.lalia", slot).unwrap();
        for number in 2..=5 {
            show_windows(
                id,
                number,
                vec![],
                vec![session.default_chat_id_hex.clone()],
            )
            .unwrap();
            loop {
                let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
                last = frame.number;
                let [waiting] = frame.extension_runs.as_slice() else {
                    panic!("lost waiting copy");
                };
                assert!(waiting.run.is_none(), "resent an unchanged waiting view");
                if frame.show_number == number {
                    break;
                }
            }
        }
    }
    show_windows(id, 6, vec![], vec![saved.channel.clone()]).unwrap();
    loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if mode == "changed" {
            if let Some(delta) = frame.extension_runs.first() {
                if let Some(run) = &delta.run {
                    assert_eq!(run.phase, ExtensionPhaseDto::WaitingOpen);
                }
                continue;
            }
            assert!(panel.permission().unwrap().is_none());
            drop(panel);
            close_session(id).unwrap();
            std::fs::copy("example.lalia", slot).unwrap();
            println!("Repeated unrelated wakes kept waiting; changed package refused on exposure");
            return;
        }
        if mode == "restart" {
            assert!(frame.extension_runs.is_empty());
            break;
        }
        if let Some(run) = frame.extension_runs.into_iter().next().and_then(|f| f.run) {
            assert_eq!(run.choices.channel, saved.channel);
            match run.phase {
                ExtensionPhaseDto::Starting
                | ExtensionPhaseDto::Off
                | ExtensionPhaseDto::WaitingOpen
                | ExtensionPhaseDto::WaitingHistory => continue,
                ExtensionPhaseDto::On => assert_eq!(mode, "resume"),
                ExtensionPhaseDto::Failed => {
                    assert_eq!(mode, "missing");
                    assert_eq!(run.reason, Some(ExtensionStopDto::MissingWorker));
                }
                ExtensionPhaseDto::Stopping | ExtensionPhaseDto::WaitingCapacity => {
                    panic!("unexpected stop or wait")
                }
            }
            drop(panel);
            close_session(id).unwrap();
            return;
        }
    }
    let status = panel.status().unwrap();
    let [Slot::Installed(copy)] = status.slots.as_slice() else {
        panic!("the installed copy did not survive restart");
    };
    let bytes = std::fs::read("example.lalia").unwrap();
    let package = lalia_release::package::open(&bytes).unwrap();
    assert_eq!(copy.name, package.name);
    assert_eq!(copy.pin, package.pin);
    assert!(panel.permission().unwrap().is_none());
    panel.confirm(&panel.removal(&copy.name).unwrap()).unwrap();
    assert!(panel.status().unwrap().slots.is_empty());
    drop(panel);
    close_session(id).unwrap();
    println!("Restart: lazy On, missing worker saved Off, removable without a worker");
}

fn exercise() {
    let open = open_local_session(profile("profile"), true).unwrap();
    let id = open.session_id;
    let mut page = Page {
        id,
        chat: open.default_chat_id_hex,
        show: 0,
        number: 0,
        rows: vec![],
        arrival: 0,
        channels: None,
        rings: 0,
        extension: None,
        files: vec![],
        runtime: tokio::runtime::Runtime::new().unwrap(),
    };
    page.show(true);
    let saved = |p: &Page| {
        p.files
            .iter()
            .any(|f| f.file.name == "example.lalia" && f.state == FileStateDto::Saved)
    };
    if !saved(&page) {
        page.until(saved);
    }
    let panel = Panel::open(id).unwrap();
    let installed = page.install(&panel);
    let first = installed.status().unwrap().instance;
    page.start(&installed);
    let started = installed.status().unwrap().instance;
    assert!(started > first);
    let old = panel.settings().unwrap();
    let fresh = panel.settings().unwrap();
    assert!(panel.switch(old, false).is_err());
    assert!(panel.change_rights(old, &page.chat, BOTH).is_err());
    assert_eq!(installed.status().unwrap().phase, Phase::On);
    let read_only = panel
        .change_rights(
            fresh,
            &page.chat,
            Rights {
                mark: false,
                ..BOTH
            },
        )
        .unwrap();
    assert!(installed.status().is_err());
    assert!(panel.change_rights(fresh, &page.chat, BOTH).is_err());
    assert!(!read_only.status().unwrap().rights.mark);
    assert!(read_only.turn_on().is_err());
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    let mark_only = panel
        .change_rights(
            panel.settings().unwrap(),
            &page.chat,
            Rights {
                read: false,
                ..BOTH
            },
        )
        .unwrap();
    assert!(read_only.status().is_err());
    assert!(!mark_only.status().unwrap().rights.read);
    assert!(mark_only.turn_on().is_err());
    let run = panel
        .change_rights(panel.settings().unwrap(), &page.chat, BOTH)
        .unwrap();
    assert_eq!(run.status().unwrap().phase, Phase::Off);
    assert!(run.status().unwrap().instance > started);
    let switch = panel.settings().unwrap();
    panel.switch(switch, true).unwrap();
    assert!(panel.switch(switch, false).is_err());
    let running = run.status().unwrap().instance;
    panel.switch(panel.settings().unwrap(), false).unwrap();
    assert_eq!(run.status().unwrap().phase, Phase::Off);
    assert!(panel.switch(switch, true).is_err());
    let slot = Path::new("profile/extensions/filter-friends.lalia");
    drop(panel);
    let worker = Path::new("lalia-highlight-worker");
    assert_eq!(
        std::env::current_exe().unwrap().parent(),
        Some(std::env::current_dir().unwrap().as_path())
    );
    std::fs::rename(worker, "spare").unwrap();
    page.failed(&run, Reason::MissingWorker);
    std::fs::rename("spare", worker).unwrap();
    std::fs::copy("other.lalia", slot).unwrap();
    page.failed(&run, Reason::DamagedCopy);
    std::fs::copy("example.lalia", slot).unwrap();
    run.turn_on().unwrap();
    let starting = Instant::now();
    run.turn_off().unwrap();
    println!("Off during startup: {:?}", starting.elapsed());
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());

    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("mira")
        .env(
            "LALIA_V2_PORT",
            std::env::var("LALIA_V2_PEER_PORTS").unwrap(),
        )
        .env(
            "LALIA_V2_PEER_PORTS",
            std::env::var("LALIA_V2_PORT").unwrap(),
        )
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut send = |text: &str| writeln!(child.stdin.as_mut().unwrap(), "{text}").unwrap();
    send("old book");
    page.until(|p| p.has("old book"));
    page.read();
    page.start(&run);
    assert!(run.status().unwrap().instance > running);
    page.check(&run, 1, 1);
    send("react");
    page.until(|p| {
        p.rows.iter().any(|r| {
            r.body
                .chat
                .as_ref()
                .is_some_and(|b| b.text == "old book" && !b.reactions.is_empty())
        })
    });
    page.check(&run, 1, 1);
    send("delete");
    page.until(|p| !p.has("old book"));
    page.check(&run, 1, 0);
    run.turn_off().unwrap();
    page.start(&run);
    do_send_post(
        id,
        page.chat.clone(),
        "own".into(),
        "my film".into(),
        "my film".into(),
        None,
        vec![],
    )
    .unwrap();
    page.until(|p| p.has("my film"));
    send("||film||");
    page.until(|p| p.has("||film||"));
    page.check(&run, 0, 0);
    page.show(false);
    send("Which film?");
    page.until(|p| p.has("Which film?"));
    page.check(&run, 0, 0);
    page.show(true);
    page.check(&run, 1, 1);
    page.show(false);
    page.check(&run, 1, 1);
    send("react");
    page.until(|p| {
        p.rows.iter().any(|r| {
            r.body
                .chat
                .as_ref()
                .is_some_and(|b| !b.reactions.is_empty())
        })
    });
    page.check(&run, 1, 1);
    send("edit");
    page.until(|p| p.has("Tea?"));
    page.check(&run, 1, 0);
    page.show(true);
    page.check(&run, 2, 0);
    send("back");
    page.until(|p| p.has("Which film?"));
    page.check(&run, 3, 1);
    send("delete");
    page.until(|p| !p.has("Which film?"));
    page.check(&run, 3, 0);
    send("another film");
    page.until(|p| p.has("another film"));
    page.check(&run, 4, 1);
    send("tea");
    page.until(|p| p.has("tea"));
    page.check(&run, 5, 1);
    page.load(true, 1);
    page.check(&run, 5, 0);
    page.show(true);
    page.check(&run, 6, 1);
    let panel = Panel::open(id).unwrap();
    let button = panel.permission().unwrap().unwrap();
    drop(panel);
    let stopping = Instant::now();
    button.turn_off().unwrap();
    println!("Off while running: {:?}", stopping.elapsed());
    assert!(run.status().unwrap().marks.is_empty());
    assert_eq!(run.status().unwrap().phase, Phase::Off);
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    send("film while off");
    page.until(|p| p.has("film while off"));
    page.start(&button);
    page.check(&run, 3, 2);
    send("new film");
    page.until(|p| p.has("new film"));
    page.check(&run, 4, 3);
    let panel = Panel::open(id).unwrap();
    let stale = panel.removal("friends").unwrap();
    drop(panel);
    let panel = Panel::open(id).unwrap();
    assert!(panel.confirm(&stale).is_err());
    page.check(&run, 4, 3);
    let misplaced = slot.with_file_name("filter-cinema.lalia");
    std::fs::copy("example.lalia", &misplaced).unwrap();
    let unrelated = panel.damaged_removal("cinema").unwrap();
    panel.confirm_damaged(&unrelated).unwrap();
    assert!(!misplaced.exists());
    page.check(&run, 4, 3);
    // The ordinary alert belongs to the unfocused chat. Only after
    // refocus may the extension see the post, including when muted.
    page.read();
    page.level(AlertLevelDto::Everything);
    run.turn_off().unwrap();
    for (on, text) in [(false, "film off"), (true, "film on")] {
        if on {
            page.start(&run);
            page.check(&run, 4, 3);
        }
        page.show(false);
        send(text);
        page.frames(Some(text), |p| p.has(text));
        if on {
            page.check(&run, 4, 3);
        }
        page.show(true);
        if on {
            page.check(&run, 5, 4);
        }
        send("delete");
        page.until(|p| !p.has(text) && p.channel().unread_count == Some(0));
    }
    page.level(AlertLevelDto::Nothing);
    page.show(false);
    send("muted film");
    page.until(|p| p.has("muted film") && p.channel().unread_count == Some(1));
    page.check(&run, 5, 3);
    page.show(true);
    page.check(&run, 6, 4);
    send("delete");
    page.until(|p| !p.has("muted film"));
    page.check(&run, 6, 3);
    assert_eq!(page.rings, 2);
    println!("Native alerts: one each off and on, none muted; read and muted posts marked");
    let removal = panel.removal("friends").unwrap();
    std::fs::copy("other.lalia", slot).unwrap();
    assert!(panel.confirm(&removal).is_err());
    assert!(run.status().is_err(), "failed removal kept permission");
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    std::fs::copy("example.lalia", slot).unwrap();
    let replacement = page.install(&panel);
    page.start(&replacement);
    let removing = Instant::now();
    panel.confirm(&panel.removal("friends").unwrap()).unwrap();
    println!("Remove while running: {:?}", removing.elapsed());
    assert!(replacement.status().is_err());
    assert!(button.turn_on().is_err());
    assert!(run.status().is_err());
    assert!(panel.permission().unwrap().is_none());
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    assert!(!slot.exists());
    assert!(child.wait().unwrap().success());
    let authority = page.install(&panel);
    page.start(&authority);
    let active = authority.status().unwrap().instance;
    let change = do_create_channel(id, "extra".into(), "Second".into()).unwrap();
    assert!(change.request.is_none() && change.answer.refusal.is_none());
    assert_eq!(authority.status().unwrap().instance, active);
    assert_eq!(authority.status().unwrap().phase, Phase::On);
    page.until(|_| true);
    let last = page.install(&panel);
    page.start(&last);
    page.check(&last, 4, 3);
    let second = change.answer.item.unwrap();
    let moved = panel
        .change_rights(panel.settings().unwrap(), &second, BOTH)
        .unwrap();
    assert!(last.status().is_err());
    assert_eq!(moved.status().unwrap().phase, Phase::Off);
    assert_eq!(moved.status().unwrap().channel, second);
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    page.start(&moved);
    page.check(&moved, 0, 0);
    drop(panel);
    let stopping = Instant::now();
    stop_session(id).unwrap();
    println!("Stop session while running: {:?}", stopping.elapsed());
    assert!(moved.status().is_err());
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    let closing = Instant::now();
    close_session(id).unwrap();
    println!("Remaining session close: {:?}", closing.elapsed());
    assert!(Filters::reserve(WORKER_LIMIT).is_ok());
    println!(
        "Live frames: history, own, spoiler, focus, reaction, edit, edit back, delete, stop and remove"
    );
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("enroll") => enroll(),
        Some("mira") => mira(),
        Some("exercise") => exercise(),
        Some(mode @ ("restart" | "resume" | "missing" | "changed")) => restart(mode),
        _ => panic!("expected disposable exercise"),
    }
}
