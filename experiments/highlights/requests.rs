//! Fresh publishers through the installed API, with no test hooks.
use ExtensionPhaseDto::{Failed, On, WaitingOpen};
use lalia_api::api::{extension_window::*, *};
use std::fs;

struct App {
    id: u64,
    panel: u64,
    rt: tokio::runtime::Runtime,
    files: Vec<FileDto>,
    rows: Vec<ItemRowDto>,
}

impl App {
    fn review(&self, name: &str) -> Result<ExtensionReviewDto, ExtensionFailureDto> {
        let i = self
            .files
            .iter()
            .position(|f| f.file.name == format!("{name}.lalia"))
            .unwrap();
        let file = &self.files[i];
        let post = self.rows.iter().find(|p| p.id == file.key.item).unwrap();
        self.rt.block_on(inspect_extension(
            self.id,
            self.panel,
            i.try_into().unwrap(),
            file.clone(),
            post.changed,
        ))
    }

    fn settings(&self, copy: &ExtensionCopyDto) -> ExtensionSettingsDto {
        select_extension_settings(self.id, self.panel, copy.clone()).unwrap()
    }

    fn switch(&self, copy: &ExtensionCopyDto, on: bool) {
        let button = self.settings(copy).decision.unwrap();
        switch_extension(self.id, self.panel, button, on).unwrap();
    }

    fn install(&self, name: &str, choices: ExtensionChoicesDto) -> ExtensionCopyDto {
        let review = self.review(name).unwrap();
        assert!(review.installed.is_none() && review.previous.is_none() && !choices.on);
        let copy = install_extension(
            self.id,
            self.panel,
            review.decision.unwrap(),
            choices.clone(),
        )
        .unwrap();
        assert_eq!(copy, review.incoming);
        assert_eq!(self.settings(&copy).choices, Some(choices));
        self.switch(&copy, true);
        copy
    }

    fn remove(&self, copy: ExtensionCopyDto) {
        let review =
            review_extension_removal(self.id, self.panel, copy.name.clone(), copy.digest).unwrap();
        assert_eq!(
            confirm_extension(self.id, self.panel, review.decision),
            Ok(None)
        );
        assert_eq!(
            extension_status(self.id, self.panel, copy.name.clone()),
            Ok(None)
        );
        assert!(
            !std::path::Path::new(&format!(
                "profile/extensions/filter-{}.permissions",
                copy.name
            ))
            .exists()
        );
    }

    fn wait(&self, name: &str, phase: ExtensionPhaseDto, drawn: bool) -> ExtensionRunDto {
        self.wait_after(name, phase, drawn, None)
    }

    fn wait_after(
        &self,
        name: &str,
        phase: ExtensionPhaseDto,
        drawn: bool,
        previous: Option<u64>,
    ) -> ExtensionRunDto {
        eprintln!("waiting for {name} {phase:?}, drawn={drawn}");
        let mut last = 0;
        loop {
            let frame = self
                .rt
                .block_on(next_frame(self.id, last))
                .unwrap()
                .unwrap();
            last = frame.number;
            for run in frame.extension_runs.into_iter().filter_map(|r| r.run) {
                if run.copy.name != name {
                    continue;
                }
                assert!(
                    phase == Failed || run.phase != Failed,
                    "{name}: {:?}",
                    run.reason
                );
                if run.phase == phase
                    && (!drawn || run.drawing.is_some())
                    && Some(run.grant) != previous
                {
                    return run;
                }
            }
        }
    }

    fn answers(&self, count: usize) -> Vec<String> {
        let frame = self.rt.block_on(next_frame(self.id, 0)).unwrap().unwrap();
        let rows = frame.windows[0].rows.as_ref().unwrap();
        assert_eq!(rows.len(), self.files.len() + count);
        let mut actual = vec![];
        for row in rows {
            if let Some(message) = &row.body.chat
                && let Some(package) = &message.command_package
            {
                assert!(row.mine && message.can_erase && message.mentioned_member_ids.is_none());
                assert_eq!(&package[32..], b"dice");
                actual.push(message.text.clone());
            }
        }
        assert_eq!(actual.len(), count);
        actual
    }
}

fn off() -> ExtensionChoicesDto {
    ExtensionChoicesDto {
        channel: String::new(),
        read: false,
        mark: false,
        random: false,
        local_date: false,
        sources: None,
        records: None,
        submit: None,
        post_answer: false,
        space_mb: 0,
        on: false,
    }
}

fn commands(app: &App, chat: &str, reopen: bool) {
    let id = app.id;
    let submit = |run: &ExtensionRunDto, window: u8, text: &str| {
        app.rt.block_on(submit_extension_command(
            id,
            ExtensionSubmissionDto {
                window: format!("{window:032x}"),
                submission: 1,
                grant: run.grant,
                channel: chat.into(),
                copy: run.copy.clone(),
                argument: Some(text.into()),
                post_answer: run.choices.post_answer,
                retry: false,
            },
        ))
    };
    if reopen {
        let copy = extension_status(id, app.panel, "dice".into())
            .unwrap()
            .unwrap();
        let saved = app.settings(&copy).choices.unwrap();
        assert!(saved.on && saved.random && !saved.post_answer);
        // See the dormant grant before exposing the channel, then wait
        // for its replacement. Only the active grant can accept a submit.
        let dormant = app.wait("dice", WaitingOpen, false);
        show(id, chat, 2, true);
        let run = app.wait_after("dice", WaitingOpen, false, Some(dormant.grant));
        let help = submit(&run, 11, "help").unwrap().unwrap();
        assert_eq!(help.lines, ["Write it like 4d6"]);
        assert!(help.posted.is_none());
        assert_eq!(app.answers(1), [fs::read_to_string("answer").unwrap()]);
        app.remove(copy);
        println!("Signed commands: restart and removal passed");
        return;
    }
    let grant = ExtensionChoicesDto {
        channel: chat.into(),
        submit: Some(true),
        ..off()
    };
    let units = app.install("units", grant.clone());
    let run = app.wait("units", WaitingOpen, false);
    let private = submit(&run, 1, "3 km").unwrap().unwrap();
    assert_eq!(private.lines, ["3 km = 3,000 m"]);
    assert_eq!(private.posted, None);
    app.switch(&units, false);
    assert!(submit(&run, 2, "4 km").is_err());
    assert!(!app.settings(&units).choices.unwrap().on);
    app.remove(units);

    let mirror = app.install("mirror", grant.clone());
    let run = app.wait("mirror", WaitingOpen, false);
    assert_eq!(
        submit(&run, 3, "private").unwrap().unwrap().lines,
        ["private"]
    );
    assert!(submit(&run, 4, "!").is_err());
    assert_eq!(
        app.wait("mirror", Failed, false).reason,
        Some(ExtensionStopDto::Crashed)
    );
    app.answers(0);
    app.remove(mirror);

    let dice = app.install("dice", grant);
    assert_eq!(dice.command.as_deref(), Some("roll"));
    assert!(dice.requests_random && dice.requests_post);
    let run = app.wait("dice", WaitingOpen, false);
    let declined = submit(&run, 5, "4d6").unwrap().unwrap();
    assert!(declined.posted.is_none() && declined.lines[0].contains("Use random numbers"));
    let change = |post_answer| {
        app.switch(&dice, false);
        let settings = app.settings(&dice);
        let updated = ExtensionChoicesDto {
            random: true,
            post_answer,
            ..settings.choices.unwrap()
        };
        change_extension(id, app.panel, settings.decision.unwrap(), updated).unwrap();
        app.switch(&dice, true);
        app.wait("dice", WaitingOpen, false)
    };
    let check = |lines: &[String]| {
        let [line] = lines else {
            panic!("expected one answer: {lines:?}")
        };
        let total = line.strip_prefix("4d6: ").unwrap().parse::<u32>().unwrap();
        assert!((4..=24).contains(&total));
    };
    let private = submit(&change(false), 6, "4d6").unwrap().unwrap();
    assert_eq!(private.posted, None);
    check(&private.lines);
    app.answers(0);
    let public = change(true);
    let posted = submit(&public, 7, "4d6").unwrap().unwrap();
    assert_eq!(posted.posted, Some(true));
    assert!(posted.title.is_empty() && posted.lines.is_empty());
    assert!(submit(&public, 7, "4d6").is_err());
    change(false);
    assert!(submit(&public, 8, "4d6").is_err());
    let answers = app.answers(1);
    check(&answers);
    fs::write("answer", &answers[0]).unwrap();
    println!(
        "Signed commands: private, off, trap, consent, random, one post and revocation passed"
    );
}

fn directory(app: &App, session: &SessionOpenDto, name: &str, reopen: bool) {
    let id = app.id;
    let both = name == "both";
    let sources = ExtensionSourcesDto {
        people: name != "channels",
        channels: name != "people",
        presence: both,
        unread: both,
    };
    let copy = if reopen {
        extension_status(id, app.panel, name.into())
            .unwrap()
            .unwrap()
    } else {
        app.install(
            name,
            ExtensionChoicesDto {
                sources: Some(sources),
                ..off()
            },
        )
    };
    assert_eq!(copy.sources, Some(sources));
    let key = copy.pane.clone().unwrap();
    let exposure = match name {
        "people" => 1,
        "channels" => 2,
        _ => 3,
    };
    resume_extension(id, exposure, vec![key.clone()]);
    let run = app.wait(name, On, false);
    assert_eq!(run.choices.sources, Some(sources));
    let view = ExtensionViewDto {
        width: 320,
        height: 480,
        scale: 1000,
        dark: both,
        focused: true,
    };
    show_extension_pane(id, run.instance, key.clone(), exposure, Some(view)).unwrap();
    let drawing = app.wait(name, On, true).drawing.unwrap();
    assert_eq!(drawing.error, None);
    let entries = drawing.directory.unwrap().entries;
    let person = fs::read_to_string("person").unwrap();
    let private = fs::read_to_string("private").unwrap();
    let mut expected = vec![];
    if sources.people {
        expected.extend([person.clone(), session.member_id_hex.clone()]);
    }
    if sources.channels {
        expected.push(session.default_chat_id_hex.clone());
    }
    assert_eq!(entries.len(), expected.len());
    let mut revision = drawing.revision;
    for (index, destination) in entries.iter().enumerate() {
        assert_ne!(destination.id, private);
        assert_eq!(
            destination.person,
            destination.id != session.default_chat_id_hex
        );
        expected.remove(
            expected
                .iter()
                .position(|id| id == &destination.id)
                .unwrap(),
        );
        let press = ExtensionDirectoryPressDto {
            exposure,
            revision,
            action: ExtensionDirectoryActionDto::Open,
            index: index.try_into().unwrap(),
        };
        let opened = select_extension_destination(id, run.instance, key.clone(), press).unwrap();
        assert_eq!(opened.as_ref(), Some(destination));
        revision = app.wait(name, On, true).drawing.unwrap().revision;
    }
    assert!(expected.is_empty());
    if !both || reopen {
        app.remove(copy);
    }
    println!("Signed directory {name}, reopened={reopen}: projection and navigation passed");
}

fn show(id: u64, chat: &str, number: u64, visible: bool) {
    let window = WindowRequestDto {
        chat_id_hex: chat.into(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(
        id,
        number,
        vec![window],
        if visible { vec![chat.into()] } else { vec![] },
    )
    .unwrap();
}

pub(super) fn check(session: SessionOpenDto, reopen: bool) {
    let id = session.session_id;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let panel = open_extension(id).unwrap();
    let chat = session.default_chat_id_hex.clone();
    show(id, &chat, 1, !reopen);
    let mut last = 0;
    let mut rows = None;
    let files = loop {
        let frame = rt.block_on(next_frame(id, last)).unwrap().unwrap();
        last = frame.number;
        if let Some(items) = frame.windows.into_iter().next().unwrap().rows {
            rows = Some(items);
        }
        if let Some(files) = frame.files
            && files.len() == 8
        {
            break files;
        }
    };
    let app = App {
        id,
        panel,
        rt,
        files,
        rows: rows.unwrap(),
    };
    if !reopen {
        for name in ["dates", "cards"] {
            let old = app.review("units").unwrap().decision.unwrap();
            assert_eq!(app.review(name).unwrap_err(), ExtensionFailureDto::Newer);
            assert_eq!(
                confirm_extension(id, panel, old),
                Err(ExtensionFailureDto::Changed)
            );
            assert!(extension_library(id, panel).unwrap().is_empty());
            fs::copy(
                format!("{name}.lalia"),
                format!("profile/extensions/filter-{name}.lalia"),
            )
            .unwrap();
            let settings = review_extension_settings(id, panel).unwrap().unwrap();
            assert!(settings.decision.is_none() && settings.choices.is_none());
            app.remove(settings.installed);
        }
        println!("Signed dates and cards: refused, older installations removable");
    }
    commands(&app, &chat, reopen);
    if !reopen {
        directory(&app, &session, "people", false);
        directory(&app, &session, "channels", false);
    }
    directory(&app, &session, "both", reopen);
    if reopen {
        assert!(extension_library(id, panel).unwrap().is_empty());
    }
    close_extension(id, panel);
    close_session(id).unwrap();
}
