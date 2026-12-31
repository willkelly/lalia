//! What a person has of a channel that the bridge's device writes.
use lalia_api::api::files::*;
use lalia_api::api::search::*;
use lalia_api::api::*;
use lalia_node::origin::{Answers, Changing, File, FileCopy, Fixed, Origin};
use lalia_node::{AudienceId, DeviceId, MemberId, SignedEnvelope};

#[cfg(unix)]
#[path = "support/player.rs"]
mod player;

#[path = "support/mentions.rs"]
mod mentions;

const CHANNEL: u64 = 2;
const PRIVATE: &str = "only for readers of General";
const NOW: i64 = 1_700_000_000_000;
const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

fn id(ms: i64) -> u64 {
    u64::try_from(ms - 1_420_070_400_000).unwrap() << 22
}

fn there(message: u64, text: &str, edited_ms: Option<i64>) -> Mirrored {
    old(message, text, edited_ms, None, false)
}

fn old(
    message: u64,
    text: &str,
    edited_ms: Option<i64>,
    reply_to: Option<u64>,
    quiet: bool,
) -> Mirrored {
    Mirrored {
        channel: CHANNEL,
        message,
        state: MirroredState::There {
            text: text.into(),
            origin: Box::new(Origin {
                fixed: Fixed {
                    id: message,
                    writer: Some(4),
                    name: Some("Ada".into()),
                    ..Fixed::default()
                },
                now: Changing {
                    edited_ms,
                    ..Changing::default()
                },
            }),
            reply_to: reply_to.map(BridgeTarget::Discord),
            quiet,
        },
    }
}

/// The id of the one channel with this name, once the person sees it.
fn named(app: &mut App, name: &str) -> String {
    loop {
        let frame = app.next().unwrap();
        let mut matches = frame
            .channels
            .channels
            .iter()
            .filter(|c| c.kind == "channel" && c.name == name);
        if let Some(chat) = matches.next() {
            assert!(matches.next().is_none(), "two channels called {name}");
            return chat.id_hex.clone();
        }
    }
}

/// The person's window and unread number, once it has as many rows.
fn wait(app: &mut App, rows: usize, last: &str) -> (Vec<ItemRowDto>, Option<u32>) {
    loop {
        let frame = app.next().unwrap();
        let Some(shown) = frame.windows.first().and_then(|w| w.rows.as_ref()) else {
            continue;
        };
        let text = |row: &ItemRowDto| row.body.chat.as_ref().map(|c| c.text.clone());
        if shown.len() == rows && shown.last().and_then(text).as_deref() == Some(last) {
            let mut channels = frame.channels.channels.iter();
            let chat = channels.find(|c| c.name == "another name").unwrap();
            return (shown.clone(), chat.unread_count);
        }
    }
}

#[test]
fn a_person_reads_the_bridge_and_the_bridge_holds_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    // An interrupted setup is repeated.
    found_trial(trial, "Person").unwrap();
    let person = open_local_session(path("person"), true).unwrap();
    let general = person.default_chat_id_hex.clone();
    do_send_post(
        person.session_id,
        general.clone(),
        "p".into(),
        PRIVATE.into(),
        PRIVATE.into(),
        None,
        Vec::new(),
    )
    .unwrap();

    let mirror = Mirror::open(trial).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    let mut app = App::open(person.session_id);
    // The person is there already when the channel is made.
    let call = |name, now| mirror.channel(CHANNEL, name, now).unwrap();
    assert_eq!(mirror.called(CHANNEL).unwrap(), None);
    assert_eq!(call("discord", None), None);
    let chat = named(&mut app, "discord");
    assert_ne!(chat, general);
    assert_eq!(call("discord", None), None);
    // A rename from a name that it no longer has changes nothing.
    assert_eq!(call("late", Some("older")).unwrap(), "discord");
    assert_eq!(call("another name", Some("discord")), None);
    assert_eq!(mirror.called(CHANNEL).unwrap().unwrap(), "another name");
    // Two channels may have one name.
    mirror.channel(CHANNEL + 1, "General", None).unwrap();
    assert_eq!(named(&mut app, "another name"), chat);

    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
        at: None,
    };
    show_windows(person.session_id, 1, vec![window], vec![]).unwrap();
    let (first, second) = (id(NOW - 60_000), id(NOW - 30_000));
    // The later one comes first, as when a gap is filled.
    mirror.write(&there(second, "two", None), NOW).unwrap();
    mirror.write(&there(first, "one", None), NOW).unwrap();
    wait(&mut app, 2, "two");
    mirror.write(&there(second, "2", Some(NOW)), NOW).unwrap();
    wait(&mut app, 2, "2");

    // The old history comes from the newest message to the oldest, so an
    // answer comes before its original. One original never comes.
    let (original, answer, orphan) = (id(NOW - 90_000), id(NOW - 80_000), id(NOW - 70_000));
    let never = Some(id(NOW - 100_000));
    let quiet = |message, text, reply_to| old(message, text, None, reply_to, true);
    mirror.write(&quiet(orphan, "orphan", never), NOW).unwrap();
    mirror
        .write(&quiet(answer, "answer", Some(original)), NOW)
        .unwrap();
    let (before, _) = wait(&mut app, 4, "2");
    let replies = |mirror: &Mirror| -> Vec<_> {
        let rows = mirror.rows(CHANNEL).unwrap();
        rows.into_iter().map(|row| row.reply).collect()
    };
    use MirroredReply::{None as No, To, Unavailable};
    assert_eq!(replies(&mirror), [Unavailable, Unavailable, No, No]);
    mirror
        .write(&quiet(original, "original", None), NOW)
        .unwrap();
    let (after, _) = wait(&mut app, 5, "2");
    let named = To(NOW - 90_000);
    assert_eq!(replies(&mirror), [No, named, Unavailable, No, No]);
    // Only the original is new for the person: nothing else was written again.
    assert_eq!(after[1..], before);
    let reply_to = |n: usize| after[n].body.chat.as_ref().unwrap().reply_to.clone();
    assert_eq!(reply_to(1).as_ref(), Some(&after[0].id));
    assert!(reply_to(2).is_some_and(|id| after.iter().all(|row| row.id != id)));
    let unread: Vec<_> = after.iter().map(|row| row.unread > 0).collect();
    assert_eq!(unread, [false, false, false, true, true]);
    // The counts that the quiet ones did not use leave no gap for the next.
    let live = there(id(NOW - 20_000), "live", None);
    mirror.write(&live, NOW).unwrap();
    let (rows, unread) = wait(&mut app, 6, "live");
    assert!(rows[5].unread > 0);
    assert_eq!(unread, Some(3));
    // Another channel in a text is found by its id, here or not.
    let text = "<#2>, <#02> <#x> <#9> <#2>";
    let naming = there(id(NOW - 10_000), text, None);
    mirror.write(&naming, NOW).unwrap();
    let (rows, _) = wait(&mut app, 7, text);
    let signs = &rows[6].body.chat.as_ref().unwrap().channels;
    let written: Vec<_> = signs.iter().map(|c| c.sign.as_str()).collect();
    assert_eq!(written, ["<#2>", "<#9>"]);
    assert_eq!(signs[0].chat_id_hex, chat);
    assert_ne!(signs[1].chat_id_hex, chat);
    // While the chat is prepared again: a reason, not a part of the messages.
    let node = session_node(mirror.session_id()).unwrap();
    let audience = AudienceId::from_bytes(hex::decode(&chat).unwrap().try_into().unwrap());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let quiet = runtime.block_on(async {
        let quiet = node.pause_work().await;
        node.rebuild(audience).await.unwrap();
        let answer = mirror.rows(CHANNEL).map(|rows| rows.len());
        assert_eq!(answer, Err("the chat is still being prepared".into()));
        quiet
    });
    // The bridge itself waits. It cannot read a message any more that is there.
    // An edited one, because one without an edit can be read all the time.
    let mut lost = there(second, "", None);
    let MirroredState::There { origin, .. } = &mut lost.state else {
        unreachable!()
    };
    origin.fixed.writer = None;
    std::thread::scope(|scope| {
        let (asks, asked) = std::sync::mpsc::channel();
        let (mirror, lost) = (&mirror, &lost);
        let writes = scope.spawn(move || {
            asks.send(()).unwrap();
            mirror.write(lost, NOW)
        });
        asked.recv().unwrap();
        drop(quiet);
        writes.join().unwrap().unwrap();
    });
    mirror.write(&naming, NOW).unwrap();
    // These messages can be there before the whole chat is.
    let mut state = node.watch_state();
    let rows = loop {
        state.borrow_and_update();
        match mirror.rows(CHANNEL) {
            Err(why) if why == "the chat is still being prepared" => {
                runtime.block_on(state.changed()).unwrap();
            }
            rows => break rows.unwrap(),
        }
    };
    let texts: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
    assert!(texts.contains(&"one") && texts.contains(&"2"), "{texts:?}");
    // A new reader asks after the line. Even the oldest mirrored messages
    // are absent. A person's answer to one of them wakes the reader.
    assert!(mirror.people(CHANNEL + 2, 0).unwrap().is_empty());
    assert!(mirror.people(CHANNEL, 0).unwrap().is_empty());
    let session = person.session_id;
    let parent = after[0].id.clone();
    let (input, mut ask) = std::io::pipe().unwrap();
    let (output, mut out) = std::io::pipe().unwrap();
    std::thread::scope(|scope| {
        use std::io::{BufRead, BufReader, Write};
        let serving = scope.spawn(move || {
            let result = program::serve(&mirror, BufReader::new(input), &mut out);
            mirror.close().unwrap();
            result.unwrap();
        });
        let (send, answers) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let mut lines = BufReader::new(output).lines();
            lines.try_for_each(|line| send.send(line.unwrap()))
        });
        let next = || answers.recv_timeout(LIMIT).unwrap();
        let read = |ask: &mut std::io::PipeWriter| {
            writeln!(ask, "people {CHANNEL} {NOW}").unwrap();
            let row = next();
            assert_eq!(next(), "ok");
            row
        };
        writeln!(ask, "people {CHANNEL} {NOW}").unwrap();
        assert_eq!(next(), "ok");
        std::fs::write(path("hidden.txt"), "private bytes").unwrap();
        let file = choose_file(session, chat.clone(), path("hidden.txt"), false)
            .unwrap()
            .unwrap();
        let files = looked(session, vec![file]).unwrap();
        let key = do_send_post(
            session,
            chat.clone(),
            "person".into(),
            "hello".into(),
            "hello".into(),
            Some(parent),
            files,
        )
        .unwrap()
        .item
        .unwrap();
        assert_eq!(next(), format!("rows {CHANNEL}"));
        let row = read(&mut ask);
        let place = row.split(' ').nth(3).unwrap();
        assert_eq!(
            row,
            format!(
                "person {CHANNEL} {key} {place} {} {} 0 1 0 0 {original} - {}",
                hex::encode("Person"),
                hex::encode("hello"),
                hex::encode("Ada")
            )
        );
        let answer = id(NOW - 1000);
        let MirroredState::There { origin, .. } = there(answer, "a", None).state else {
            unreachable!()
        };
        let origin = hex::encode(lalia_node::encode_cbor(&*origin).unwrap());
        writeln!(ask, "put {CHANNEL} {answer} 61 {origin} @{key} new").unwrap();
        assert_eq!(next(), "ok");
        writeln!(ask, "show {CHANNEL}").unwrap();
        let shown: Vec<_> = std::iter::from_fn(|| Some(next()))
            .take_while(|line| line != "ok")
            .collect();
        assert!(
            shown
                .iter()
                .any(|line| line.contains(&format!(" {place} 61 ")))
        );
        do_edit_post(
            session,
            chat.clone(),
            "edit".into(),
            key.clone(),
            "new".into(),
            "new".into(),
            None,
        )
        .unwrap();
        assert_eq!(next(), format!("rows {CHANNEL}"));
        assert_eq!(read(&mut ask), row.replace("68656c6c6f", "6e6577"));
        do_withdraw_post(session, chat.clone(), "delete".into(), key.clone(), false).unwrap();
        assert_eq!(next(), format!("rows {CHANNEL}"));
        assert_eq!(read(&mut ask).split(' ').nth(6), Some("1"));
        writeln!(ask, "people {CHANNEL} {place}").unwrap();
        assert_eq!(next(), "ok");
        // Deleting for good leaves no row, not even to a reader who had none.
        // An unknown key and the post that is only hidden are never called so.
        let erased = do_send_post(
            session,
            chat.clone(),
            "for good".into(),
            "secret".into(),
            "secret".into(),
            None,
            Vec::new(),
        )
        .unwrap()
        .item
        .unwrap();
        assert_eq!(next(), format!("rows {CHANNEL}"));
        writeln!(ask, "people {CHANNEL} {}", i64::MAX).unwrap();
        assert_eq!(next(), "ok");
        let unknown = "7".repeat(96);
        let question = format!("erased {CHANNEL} {unknown} {key} {erased}");
        writeln!(ask, "{question}").unwrap();
        assert_eq!(next(), "ok");
        do_withdraw_post(session, chat, "erase".into(), erased.clone(), true).unwrap();
        assert_eq!(next(), format!("rows {CHANNEL}"));
        writeln!(ask, "{question}").unwrap();
        assert_eq!(next(), format!("erased {erased}"));
        assert_eq!(next(), "ok");
        // After a store loss Discord can allow sending before the channel
        // is in the local roster. Wait for its return, even if empty.
        let missing = CHANNEL + 2;
        writeln!(ask, "people {missing} 0").unwrap();
        assert_eq!(next(), "ok");
        writeln!(ask, "channels 1\n{missing} 6261636b -").unwrap();
        assert_eq!(next(), "ok");
        let mut notice = next();
        if notice == "roster" {
            notice = next();
        }
        assert_eq!(notice, format!("rows {missing}"));
        drop(ask);
        serving.join().unwrap();
    });
    close_session(person.session_id).unwrap();
    // The same search finds a text that a device has received. An own one that
    // nobody has confirmed stands only in its encrypted original.
    assert!(holds(&dir.path().join("person"), "orphan"));
    assert!(!holds(&dir.path().join("bridge"), PRIVATE));
}

/// The bridge knows a forum's title also if it cannot read the first message,
/// and always in which thread a message stands.
#[test]
fn a_thread_keeps_its_title_without_its_first_message() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "discord", None).unwrap();
    let message = id(NOW - 60_000);
    let write = |text: &str, writer, title: &str| {
        let mut m = there(message, text, None);
        let MirroredState::There { origin, .. } = &mut m.state else {
            unreachable!()
        };
        origin.fixed.thread = Some(message);
        origin.fixed.writer = writer;
        origin.now.title = Some(title.into());
        mirror.write(&m, NOW).unwrap();
        let row = mirror.rows(CHANNEL).unwrap().pop().unwrap();
        let origin = row.origin.unwrap();
        assert_eq!(origin.fixed.thread, Some(message));
        (row.text, origin.now.title)
    };
    let shown = |text: &str, title: &str| (text.to_owned(), Some(title.to_owned()));
    assert_eq!(write("", None, "Plans"), shown("", "Plans"));
    assert_eq!(
        write("one", Some(4), "Old plans"),
        shown("one", "Old plans")
    );
    // It could be read before, so all of it stays.
    assert_eq!(write("", None, "Plans"), shown("one", "Old plans"));
    mirror.close().unwrap();
}

/// The store is asked for some hundred entries at a time.
#[test]
fn the_first_counted_message_is_found_behind_many_old_ones() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "discord", None).unwrap();
    let live = |n: i64| {
        let live = there(id(NOW - 1000 + n), "live", None);
        mirror.write(&live, NOW).unwrap();
    };
    live(40);
    let quiet = |n: i64| old(id(NOW - 60_000 + n), "old", None, None, true);
    for page in [0..256, 256..512] {
        let page: Vec<_> = page.map(quiet).collect();
        assert_eq!(mirror.write_page(&page, NOW), Ok(vec![]));
    }
    // Only the first step finds one.
    assert_eq!(mirror.first_counted(CHANNEL), Ok(Some(NOW - 960)));
    // What came first here is not always the older one.
    for n in [20, 10, 30] {
        live(n);
    }
    assert_eq!(mirror.first_counted(CHANNEL), Ok(Some(NOW - 990)));
    mirror.close().unwrap();
}

/// Only a message that is too large gets a line in its place. Whatever else
/// Lalia refuses stops the bridge and says why.
#[test]
fn a_refusal_that_is_not_about_the_message_stops_the_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "discord", None).unwrap();
    let message = id(NOW - 60_000);
    let large = "x".repeat(2_000_000);
    // It says that only a line stands there, each time that it is asked.
    assert!(mirror.write(&there(message, &large, None), NOW).unwrap());
    assert!(mirror.write(&there(message, &large, None), NOW).unwrap());
    let rows = mirror.rows(CHANNEL).unwrap();
    assert_eq!((rows.len(), rows[0].text.as_str()), (1, ""));
    // It became short, and then too large again: what was readable stays.
    assert!(!mirror.write(&there(message, "short", None), NOW).unwrap());
    assert!(!mirror.write(&there(message, &large, None), NOW).unwrap());
    let gone = Mirrored {
        channel: CHANNEL,
        message,
        state: MirroredState::Gone,
    };
    assert!(!mirror.write(&gone, NOW).unwrap());
    assert!(!mirror.write(&there(message, &large, None), NOW).unwrap());
    mirror.close().unwrap();
    // A person's device in the bridge's place may not write for others.
    let path = |part: &str| dir.path().join(part);
    std::fs::rename(path("bridge"), path("before")).unwrap();
    std::fs::rename(path("person"), path("bridge")).unwrap();
    let mirror = Mirror::open(trial).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    let mark = node.save_app_settings(b"own messages are here".into(), false);
    block_on(mark).unwrap();
    let said = mirror.write(&there(message, "hello", None), NOW);
    assert_eq!(said.unwrap_err(), "Only a bridge can write for others.");
    assert_eq!(mirror.rows(CHANNEL).unwrap(), []);
    mirror.close().unwrap();
}

/// Whether any file of a closed profile has the text.
fn holds(profile: &std::path::Path, text: &str) -> bool {
    std::fs::read_dir(profile).unwrap().any(|file| {
        let file = file.unwrap();
        if file.file_type().unwrap().is_dir() {
            return holds(&file.path(), text);
        }
        let bytes = std::fs::read(file.path()).unwrap();
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    })
}

#[test]
fn a_bridge_that_crashed_after_the_signature_can_write_to_the_channel() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let (bridge, kept) = (dir.path().join("bridge"), dir.path().join("kept"));
    Mirror::open(trial).unwrap().close().unwrap();
    copy(&bridge, &kept);
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "discord", None).unwrap();
    mirror.close().unwrap();
    // The bridge has its store from before, and the service signed already.
    std::fs::remove_dir_all(&bridge).unwrap();
    std::fs::rename(&kept, &bridge).unwrap();
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.called(CHANNEL).unwrap().unwrap(), "discord");
    mirror
        .write(&there(id(NOW - 60_000), "one", None), NOW)
        .unwrap();
    assert_eq!(mirror.rows(CHANNEL).unwrap().len(), 1);
    mirror.close().unwrap();
}

#[test]
fn the_longest_name_is_taken_and_one_byte_more_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    // The bridge cuts names to this length, so it must be the real one.
    let long = "x".repeat(Mirror::NAME_BYTES);
    let too_long = format!("{long}x");
    assert!(mirror.channel(CHANNEL, &too_long, None).is_err());
    mirror.channel(CHANNEL, "discord", None).unwrap();
    let from = Some("discord");
    assert!(mirror.channel(CHANNEL, &too_long, from).is_err());
    assert_eq!(mirror.called(CHANNEL).unwrap().unwrap(), "discord");
    mirror.channel(CHANNEL, &long, from).unwrap();
    assert_eq!(mirror.called(CHANNEL).unwrap().unwrap(), long);
    mirror.close().unwrap();
}

fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(work)
}

/// Go on as soon as this holds. Each change of the bridge's sync asks again.
fn until(mirror: &Mirror, holds: impl Fn() -> bool) {
    let node = session_node(mirror.session_id()).unwrap();
    let mut progress = node.watch_progress().unwrap();
    while !holds() {
        block_on(progress.changed()).unwrap();
        progress.borrow_and_update();
    }
}

const NOT_BACK: &str = "The bridge does not have its own messages yet.";
const ELSEWHERE: &str = "Another copy of this bridge is writing. Stop it, then start again.";

/// A trial with a mirrored channel, whose first messages the person has.
/// `early` is the person's folder from before the channel.
fn mirrored_trial(dir: &std::path::Path, texts: &[&str]) -> AudienceId {
    let trial = dir.to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    copy(&dir.join("person"), &dir.join("early"));
    let mirror = Mirror::open(trial).unwrap();
    let other = mirror.channel(CHANNEL, "another name", None).unwrap();
    assert_eq!(other, None);
    for (n, text) in (1..).zip(texts) {
        mirror.write(&there(nth(n), text, None), NOW).unwrap();
    }
    let chat = match texts.last() {
        Some(last) => give_to_person(dir, &mirror, texts.len(), last),
        None => by_name(mirror.session_id(), "another name"),
    };
    mirror.close().unwrap();
    chat
}

fn nth(n: i64) -> u64 {
    id(NOW - 60_000 + n)
}

#[test]
fn writer_names_can_change_without_a_new_window() {
    let dir = tempfile::tempdir().unwrap();
    let chat = mirrored_trial(dir.path(), &["hello <@4>"]);
    // Nothing is open. A search result alone can ask for these names after
    // a restart. Replacing the windows must not replace the question.
    let path = dir.path().join("person").to_str().unwrap().to_owned();
    let session = open_local_session(path, true).unwrap().session_id;
    let mut app = App::open(session);
    let first = app.next().unwrap();
    assert_eq!(first.writer_names, Some(vec![]));
    let writers = ["9", "4", "4"].map(String::from).to_vec();
    show_writer_names(session, 2, writers).unwrap();
    show_writer_names(session, 1, vec![]).unwrap();
    show_windows(session, 1, vec![], vec![]).unwrap();
    assert!(show_writer_names(session, 3, vec!["04".into()]).is_err());
    let mut found = vec![];
    while found.len() < 2 {
        let frame = app.next().unwrap();
        assert!(frame.windows.is_empty());
        if let Some(names) = frame.writer_names {
            found = names;
        }
    }
    assert_eq!(
        found,
        [
            WriterNameDto {
                writer: "4".into(),
                name: Some("Ada".into())
            },
            WriterNameDto {
                writer: "9".into(),
                name: None
            },
        ]
    );
    // Replacing the question while no window changes, then losing that
    // answer, still brings the complete and current list on the next call.
    show_writer_names(session, 3, vec!["4".into()]).unwrap();
    assert!(app.lose());
    assert_eq!(app.next().unwrap().writer_names.unwrap(), found[..1]);
    show_writer_names(session, 4, vec![]).unwrap();
    assert_eq!(app.next().unwrap().writer_names, Some(vec![]));
    private_mentions(dir.path(), session, &mut app, chat);
    close_session(session).unwrap();
}

fn private_mentions(path: &std::path::Path, session: u64, app: &mut App, chat: AudienceId) {
    let mirror = Mirror::open(path.to_str().unwrap()).unwrap();
    connect_sessions(mirror.session_id(), session).unwrap();
    until(&mirror, || compared(&mirror, chat));
    let window = WindowRequestDto {
        chat_id_hex: hex::encode(chat.as_bytes()),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
        at: None,
    };
    show_windows(session, 2, vec![window.clone()], vec![]).unwrap();
    let node = session_node(session).unwrap();
    let revision = || *node.watch_state().borrow();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut last = None;
    let mut finish = |count| {
        assert_eq!(mentions::count(&runtime, session), count);
        let mut replacements = 0;
        let mut hits = Vec::new();
        loop {
            let n = last.unwrap_or(0) + 1;
            let page = runtime
                .block_on(list_mentions(session, revision(), n, last, true))
                .unwrap()
                .unwrap();
            last = Some(n);
            assert!(!page.incomplete);
            if page.replace {
                replacements += 1;
                hits.clear();
            }
            hits.extend(page.hits);
            if !page.more {
                break (replacements, hits);
            }
        }
    };
    let choose = |op: &str, writer: Option<&str>| {
        let answer = do_set_discord_me(session, op.into(), writer.map(str::to_owned)).unwrap();
        assert_eq!(answer.refusal, None);
    };
    // The bridge may have completed a comparison before a live message
    // reaches the person. Wait for the person's row without taking a frame.
    let received = |item: Option<String>, message: u64, text: Option<&str>| {
        let request = WindowRequestDto {
            item,
            ..window.clone()
        };
        let mut state = node.watch_state();
        loop {
            state.borrow_and_update();
            let page = read_window(session, &request).unwrap();
            for row in rows(&page) {
                if let (Some(text), Some(body)) = (text, &row.body.chat)
                    && id(body.posted_ms) == message
                    && body.text == text
                {
                    return body.reply_to.clone();
                }
                if text.is_none()
                    && request.item.as_ref() == Some(&row.id)
                    && row.status == RowStatusDto::Deleted
                {
                    return None;
                }
            }
            runtime.block_on(state.changed()).unwrap();
        }
    };
    let send = |item, message: Mirrored| {
        assert!(!mirror.write(&message, NOW).unwrap());
        until(&mirror, || compared(&mirror, chat));
        let text = match &message.state {
            MirroredState::There { text, .. } => Some(text.as_str()),
            MirroredState::Gone => None,
        };
        received(item, message.message, text)
    };
    let write = |message| send(None, message);
    // Delay the first frame until after the link. Even a counted mention
    // must not ring if the choice did not yet exist when it arrived.
    write(there(nth(2), "earlier <@9>", None));
    choose("link", Some("9"));
    let frame = app.settle().unwrap();
    assert_eq!(frame.alerts.rings, 0);
    assert_eq!(frame.channels.discord_me.as_deref(), Some("9"));
    assert!(
        rows(&frame.windows[0])[1]
            .body
            .chat
            .as_ref()
            .unwrap()
            .names_me
    );
    let (replaced, first) = finish(1);
    assert_eq!((replaced, first.len()), (1, 1));
    let root = nth(-1);
    let reply = |n, answer: Option<u64>, forwarded| {
        let mut post = old(nth(n), "reply", None, Some(root), false);
        let MirroredState::There { origin, .. } = &mut post.state else {
            unreachable!()
        };
        origin.fixed.answers = answer.map(|message| Answers {
            message,
            channel: None,
            forwarded,
        });
        post
    };
    let parent_key = write(reply(3, Some(root), None)).unwrap();
    write(reply(4, None, None)); // Thread membership.
    write(reply(5, Some(root), Some(true)));
    write(reply(6, Some(nth(1)), None));
    write(there(
        nth(7),
        "`<@9>` ```<@!9> ` ```` <@09> <@90> <@&9> Ada",
        None,
    ));
    let (replaced, before) = finish(1);
    assert_eq!((replaced, before.len()), (0, 0));
    // Even with unresolved replies the next thousand unrelated arrivals
    // must not make the app replace a completed walk.
    for start in [10, 260, 510, 760] {
        let batch: Vec<_> = (start..start + 250)
            .map(|n| old(nth(n), "unrelated", None, None, true))
            .collect();
        assert_eq!(mirror.write_page(&batch, NOW), Ok(vec![]));
    }
    until(&mirror, || compared(&mirror, chat));
    received(None, nth(1009), Some("unrelated"));
    let (replaced, more) = finish(1);
    assert_eq!((replaced, more.len()), (0, 0));
    // The same name as every other writer, with a different signed ID.
    let mut parent = old(root, "hello <@9>", None, None, true);
    let MirroredState::There { origin, .. } = &mut parent.state else {
        unreachable!()
    };
    origin.fixed.writer = Some(9);
    let write_parent = |message| send(Some(parent_key.clone()), message);
    write_parent(parent);
    assert_eq!(app.settle().unwrap().alerts.rings, 0);
    let (replaced, repeated) = finish(2);
    assert_eq!((replaced, repeated.len()), (1, 2));
    let answered = repeated[0].row.body.chat.as_ref().unwrap();
    assert!(answered.answers_me && !answered.names_me);
    write(old(nth(1010), "quiet <@9>", None, None, true));
    assert_eq!(app.settle().unwrap().alerts.rings, 0);
    write(there(nth(1011), "now ||<@!9>||", None));
    let announced = app.settle().unwrap().alerts;
    assert_eq!(announced.rings, 1);
    assert_eq!(announced.chats.len(), 1);
    assert_eq!(announced.chats[0].count, 1);
    let (replaced, live) = finish(3);
    assert_eq!((replaced, live.len()), (0, 2));
    assert!(
        live.iter()
            .all(|hit| hit.row.body.chat.as_ref().unwrap().names_me)
    );
    choose("forget", None);
    let frame = app.settle().unwrap();
    assert_eq!(frame.alerts.rings, 1);
    assert!(
        !rows(&frame.windows[0])
            .last()
            .unwrap()
            .body
            .chat
            .as_ref()
            .unwrap()
            .names_me
    );
    let (replaced, cleared) = finish(0);
    assert_eq!((replaced, cleared.len()), (1, 0));
    // Defer the next frame across a mirrored edit. Only its text on
    // arrival could have called me; the list follows the visible text.
    choose("again", Some("9"));
    assert_eq!(app.settle().unwrap().alerts.rings, 1);
    write(there(nth(1012), "no name", None));
    write(there(nth(1012), "added <@9>", Some(NOW)));
    let edited = app.settle().unwrap().alerts;
    let (_, hits) = finish(4);
    assert_eq!(hits.len(), 5);
    assert_eq!(
        (frame.alerts.chats.len(), edited.rings, edited.chats.len()),
        (0, 1, 0),
        "forget closes the call; a mirrored edit cannot open one"
    );
    // This time the parent was already here. Changing its text after
    // the reply but before the frame must not silence the reply.
    write(reply(1013, Some(root), None));
    write_parent(old(root, "corrected", Some(NOW), None, true));
    let called = app.settle().unwrap().alerts;
    assert_eq!(called.rings, 2);
    assert_eq!(called.chats[0].count, 1);
    write(there(nth(1014), "also <@9>", None));
    assert_eq!(app.settle().unwrap().alerts.chats[0].count, 2);
    write(there(nth(1014), "removed", Some(NOW)));
    let left = app.settle().unwrap().alerts;
    assert_eq!(left.rings, 3);
    assert_eq!(left.chats[0].count, 1);
    assert_eq!(left.chats[0].item, called.chats[0].item);
    choose("replace", Some("7"));
    assert!(app.settle().unwrap().alerts.chats.is_empty());
    // Losing the parent removes only the reply reason. The second
    // message also names the chosen writer in its own text.
    choose("back", Some("9"));
    write(reply(1015, Some(root), None));
    let mut both = reply(1016, Some(root), None);
    let MirroredState::There { text, .. } = &mut both.state else {
        unreachable!()
    };
    *text = "reply <@9>".into();
    write(both);
    let pair = app.settle().unwrap().alerts;
    assert_eq!(pair.rings, 4);
    assert_eq!(pair.chats[0].count, 2);
    let gone = Mirrored {
        channel: CHANNEL,
        message: root,
        state: MirroredState::Gone,
    };
    write_parent(gone);
    let left = app.settle().unwrap().alerts;
    let (_, hits) = finish(4);
    assert_eq!(hits.len(), 5);
    assert_eq!(left.rings, 4);
    assert_eq!(left.chats[0].count, 1);
    assert_eq!(left.chats[0].item, pair.chats[0].item);
    choose("other", Some("7"));
    assert!(app.settle().unwrap().alerts.chats.is_empty());
    // At Everything the same message has another reason to stay open.
    let level = do_set_alert(
        session,
        frame.channels.personal_chat_id_hex.clone(),
        Some(hex::encode(chat.as_bytes())),
        "all".into(),
        Some(AlertLevelDto::Everything),
    )
    .unwrap();
    assert_eq!(level.refusal, None);
    write(there(nth(1017), "hello <@7>", None));
    let all = app.settle().unwrap().alerts;
    assert_eq!(all.rings, 5);
    assert_eq!(all.chats[0].count, 1);
    choose("clear", None);
    assert_eq!(app.settle().unwrap().alerts, all);
    let settings = frame.channels.personal_chat_id_hex;
    let reset = do_set_alert(
        session,
        settings.clone(),
        Some(window.chat_id_hex.clone()),
        "reset".into(),
        None,
    )
    .unwrap();
    assert_eq!(reset.refusal, None);
    choose("before damage", Some("9"));
    assert!(app.settle().unwrap().alerts.chats.is_empty());
    write(there(nth(1018), "again <@9>", None));
    let discord = app.settle().unwrap().alerts;
    assert_eq!(discord.chats.len(), 1);
    mirror.close().unwrap();

    // A native call in General and a Discord call in the mirrored channel.
    let dir = |part: &str| path.join(part).to_str().unwrap().to_owned();
    let service = open_local_session(dir("service"), true).unwrap().session_id;
    let join = export_join(service).unwrap();
    let ask = prepare_join(dir("friend"), "Friend".into(), None, join).unwrap();
    let join = admit_member_device(service, ask).unwrap();
    close_session(service).unwrap();
    let friend = open_joined_session(dir("friend"), join, true).unwrap();
    let general = friend.default_chat_id_hex;
    let native = do_send_post(
        friend.session_id,
        general.clone(),
        "native".into(),
        "@Person".into(),
        "@Person".into(),
        None,
        vec![],
    )
    .unwrap()
    .item
    .unwrap();
    connect_sessions(friend.session_id, session).unwrap();
    let other = WindowRequestDto {
        chat_id_hex: general.clone(),
        ..window.clone()
    };
    show_windows(session, 3, vec![window.clone(), other.clone()], vec![]).unwrap();
    let mut state = node.watch_state();
    loop {
        state.borrow_and_update();
        if read_window(session, &other).is_ok_and(|w| rows(&w).iter().any(|r| r.id == native)) {
            break;
        }
        runtime.block_on(state.changed()).unwrap();
    }
    close_session(friend.session_id).unwrap();
    let before = app.settle().unwrap();
    assert_eq!(before.alerts.chats.len(), 2);
    for item in [&native, &discord.chats[0].item] {
        assert!(
            before
                .alerts
                .chats
                .iter()
                .any(|a| &a.item == item && a.count == 1)
        );
    }

    // Damage just the saved view. An unrelated setting makes the next
    // frame check the choice again. Hold the rebuild until we see that frame.
    let quiet = runtime.block_on(node.pause_work());
    let db = rusqlite::Connection::open(path.join("person/lalia.sqlite3")).unwrap();
    let sql = "UPDATE items SET data=X'FF'
               WHERE item=(SELECT key_no FROM item_bytes WHERE key=CAST('discord-me' AS BLOB))";
    assert_eq!(db.execute(sql, []).unwrap(), 1);
    drop(db);
    let dim = do_set_dim(session, settings, general, "dim".into(), true).unwrap();
    assert_eq!(dim.refusal, None);
    let during = app.paused();
    let listed = |f: &SessionFrameDto| {
        f.channels
            .channels
            .iter()
            .map(|c| c.id_hex.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(&during), listed(&before));
    assert_eq!(during.channels.discord_me, None);
    assert!(
        during
            .channels
            .channels
            .iter()
            .all(|c| c.unread_count.is_none())
    );
    assert_eq!(during.windows.len(), 2);
    for w in &during.windows {
        assert_eq!(w.status.state, StateDto::Ready);
        assert!(!rows(w).is_empty());
    }
    assert_eq!(during.alerts, before.alerts);
    drop(quiet);
    loop {
        let after = app.next().unwrap();
        assert_eq!(after.alerts, before.alerts);
        if after
            .channels
            .channels
            .iter()
            .all(|c| c.unread_count.is_some())
        {
            assert_eq!(after.channels.discord_me.as_deref(), Some("9"));
            break;
        }
    }
}

fn give_to_person(dir: &std::path::Path, mirror: &Mirror, rows: usize, last: &str) -> AudienceId {
    let person = dir.join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    let mut app = App::open(person.session_id);
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    // The person may be the only copy left. Rows in one window cannot
    // tell us that the other channels and all the edits arrived too.
    let node = session_node(mirror.session_id()).unwrap();
    let directory = node.directory().unwrap();
    let roster = directory.roster();
    let chats = roster.audience_ids().into_iter();
    let chats: Vec<_> = chats
        .filter(|&a| roster.can_author(node.device_id(), a))
        .collect();
    until(mirror, || chats.iter().all(|&a| compared(mirror, a)));
    let chat = named(&mut app, "another name");
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
        at: None,
    };
    show_windows(person.session_id, 1, vec![window], vec![]).unwrap();
    wait(&mut app, rows, last);
    close_session(person.session_id).unwrap();
    AudienceId::from_bytes(hex::decode(chat).unwrap().try_into().unwrap())
}

fn texts(mirror: &Mirror) -> Vec<String> {
    let rows = mirror.rows(CHANNEL).unwrap();
    rows.into_iter().map(|row| row.text).collect()
}

fn lose_store(dir: &std::path::Path) {
    for file in std::fs::read_dir(dir.join("bridge")).unwrap() {
        let file = file.unwrap();
        let name = file.file_name().into_string().unwrap();
        if name.starts_with("lalia.sqlite3") {
            std::fs::remove_file(file.path()).unwrap();
        }
    }
}

fn by_name(session: u64, name: &str) -> AudienceId {
    let directory = session_node(session).unwrap().directory().unwrap();
    let roster = directory.roster();
    let mut ids = roster.audience_ids().into_iter();
    let found = ids.find(|&a| roster.audience_initial_name(a) == Some(name));
    found.unwrap()
}

/// Whether some device has the whole chat in common with the bridge.
fn compared(mirror: &Mirror, chat: AudienceId) -> bool {
    let node = session_node(mirror.session_id()).unwrap();
    node.inspect_sync(|keeper, trust, _, pairs| {
        let mut pairs = pairs.iter().filter(|((_, a), _)| *a == chat);
        pairs.any(|(_, pair)| pair.in_sync(keeper, trust))
    })
}

/// A friend who is not in the first channel does not have that one.
#[test]
fn a_device_without_one_of_the_channels_does_not_give_a_lost_bridge_everything() {
    let dir = tempfile::tempdir().unwrap();
    let path = |part: &str| dir.path().join(part).to_str().unwrap().to_owned();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.channel(CHANNEL + 1, "first", None).unwrap(), None);
    let mut first = there(nth(1), "in the first", None);
    first.channel += 1;
    mirror.write(&first, NOW).unwrap();
    mirror.close().unwrap();
    let service = open_local_session(path("service"), true).unwrap();
    let join = export_join(service.session_id).unwrap();
    let request = prepare_join(path("friend"), "Friend".into(), None, join).unwrap();
    admit_member_device(service.session_id, request).unwrap();
    let members = lalia_node::TypedRosterRequest::SetChannelMembers {
        audience_id: by_name(service.session_id, "first"),
        members: vec![MemberId::from_bytes(
            hex::decode(&service.member_id_hex)
                .unwrap()
                .try_into()
                .unwrap(),
        )],
    };
    administer_session(service.session_id, members).unwrap();
    let join = export_join(service.session_id).unwrap();
    close_session(service.session_id).unwrap();

    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.channel(CHANNEL, "another name", None).unwrap(), None);
    mirror.write(&there(nth(2), "one", None), NOW).unwrap();
    let friend = open_joined_session(path("friend"), join, true).unwrap();
    connect_sessions(mirror.session_id(), friend.session_id).unwrap();
    let chat = by_name(mirror.session_id(), "another name");
    until(&mirror, || compared(&mirror, chat));
    mirror.close().unwrap();

    lose_store(dir.path());
    let mirror = Mirror::open(trial).unwrap();
    connect_sessions(mirror.session_id(), friend.session_id).unwrap();
    until(&mirror, || {
        compared(&mirror, chat) && mirror.rows(CHANNEL).is_ok_and(|rows| rows.len() == 1)
    });
    assert_eq!(mirror.may_write().unwrap_err(), NOT_BACK);
    close_session(friend.session_id).unwrap();
    mirror.close().unwrap();
}

#[test]
fn a_bridge_that_lost_its_store_writes_nothing_before_it_has_its_messages_back() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    mirrored_trial(dir.path(), &["one", "two"]);
    lose_store(dir.path());
    let refuses = |mirror: &Mirror| {
        let said = mirror.write(&there(nth(3), "three", None), NOW);
        assert_eq!(said.unwrap_err(), NOT_BACK);
        let said = mirror.channel(CHANNEL + 1, "more", None).unwrap_err();
        assert_eq!(said.to_string(), NOT_BACK);
        assert_eq!(mirror.called(CHANNEL + 1).unwrap(), None);
    };
    let mirror = Mirror::open(trial).unwrap();
    refuses(&mirror);
    // Whoever started it may give up.
    assert!(!mirror.back(std::future::ready(())).unwrap());
    // A start again is no way round.
    mirror.close().unwrap();
    let mirror = Mirror::open(trial).unwrap();
    refuses(&mirror);

    let person = dir.path().join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    assert!(mirror.back(std::future::pending::<()>()).unwrap());
    close_session(person.session_id).unwrap();
    // The same messages again are the same, and an old one can be changed.
    mirror.write(&there(nth(1), "one", None), NOW).unwrap();
    mirror.write(&there(nth(2), "2", Some(NOW)), NOW).unwrap();
    assert_eq!(texts(&mirror), ["one", "2"]);
    mirror.close().unwrap();
    // It stays so, also when nobody else is there.
    let mirror = Mirror::open(trial).unwrap();
    assert!(mirror.back(std::future::pending::<()>()).unwrap());
    mirror.write(&there(nth(3), "three", None), NOW).unwrap();
    assert_eq!(texts(&mirror), ["one", "2", "three"]);
    give_to_person(dir.path(), &mirror, 3, "three");
    mirror.close().unwrap();
}

/// The line of a channel comes from here when the notes beside the store are lost.
#[test]
fn a_store_that_came_back_has_another_name_and_the_same_first_counted_message() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    mirrored_trial(dir.path(), &["three", "four"]);
    let mirror = Mirror::open(trial).unwrap();
    let (name, mark) = mirror.store().unwrap();
    assert_eq!(mark, 0);
    mirror.mark(7).unwrap();
    // One in a page, one alone, and a counted one that was sent before them.
    let quiet = |n, text| old(nth(n), text, None, None, true);
    mirror.write_page(&[quiet(-9, "a")], NOW).unwrap();
    mirror.write(&quiet(-1, "one"), NOW).unwrap();
    mirror.write(&there(nth(0), "zero", None), NOW).unwrap();
    let first = Ok(Some(NOW - 60_000));
    assert_eq!(mirror.first_counted(CHANNEL), first);
    // Without a channel, and without a message that counts.
    assert_eq!(mirror.first_counted(CHANNEL + 1), Ok(None));
    mirror.channel(CHANNEL + 1, "more", None).unwrap();
    let mut other = quiet(1, "one");
    other.channel = CHANNEL + 1;
    mirror.write(&other, NOW).unwrap();
    assert_eq!(mirror.first_counted(CHANNEL + 1), Ok(None));
    // What Lalia still shows, by its channel: one is in a thread, one was deleted.
    let mut inside = quiet(-3, "inside");
    if let MirroredState::There { origin, .. } = &mut inside.state {
        origin.fixed.thread = Some(77);
    }
    // At first it could not be read.
    let mut before = inside.clone();
    if let MirroredState::There { origin, .. } = &mut before.state {
        origin.fixed.writer = None;
    }
    mirror.write(&before, NOW).unwrap();
    mirror.write(&inside, NOW).unwrap();
    let mut odd = quiet(-4, "");
    if let MirroredState::There { origin, .. } = &mut odd.state {
        // Without a writer Lalia shows only a line in its place.
        origin.fixed.writer = None;
        origin.fixed.thread = Some(78);
    }
    mirror.write(&odd, NOW).unwrap();
    // The bridge gives the words itself where it knows the writer but not the kind.
    let mut unknown = quiet(-5, "");
    if let MirroredState::There { origin, .. } = &mut unknown.state {
        origin.fixed.notice = Some("[a message that Lalia cannot show]".into());
    }
    mirror.write(&unknown, NOW).unwrap();
    mirror.write(&quiet(-2, "gone"), NOW).unwrap();
    let gone = Mirrored {
        channel: CHANNEL,
        message: nth(-2),
        state: MirroredState::Gone,
    };
    mirror.write(&gone, NOW).unwrap();
    let kept = |mirror: &Mirror| {
        let mut kept = mirror.kept(CHANNEL).unwrap();
        kept.sort();
        kept
    };
    let mut all: Vec<_> = [-9, -1, 0, 1, 2].map(|n| (nth(n), None, false)).into();
    all.push((nth(-3), Some(77), false));
    all.push((nth(-4), Some(78), true));
    all.push((nth(-5), None, true));
    all.sort();
    assert_eq!(kept(&mirror), all);
    assert_eq!(mirror.kept(CHANNEL + 1), Ok(vec![(nth(1), None, false)]));
    assert_eq!(mirror.kept(CHANNEL + 2), Ok(vec![]));
    // The deleted one has a row too.
    give_to_person(dir.path(), &mirror, 9, "four");
    mirror.close().unwrap();
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.store(), Ok((name, 7)));
    mirror.close().unwrap();

    lose_store(dir.path());
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.store().unwrap_err(), NOT_BACK);
    let person = dir.path().join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    assert!(mirror.back(std::future::pending::<()>()).unwrap());
    close_session(person.session_id).unwrap();
    let (other, mark) = mirror.store().unwrap();
    assert_ne!(other, name);
    assert_eq!(mark, 0);
    assert_eq!(kept(&mirror), all);
    assert_eq!(mirror.kept(CHANNEL + 1), Ok(vec![(nth(1), None, false)]));
    assert_eq!(mirror.first_counted(CHANNEL), first);
    assert_eq!(mirror.first_counted(CHANNEL + 1), Ok(None));
    mirror.close().unwrap();
}

/// A page is only another way to sign. The owner sees the same rows, and every
/// old message is read from the start, also if somebody asks for it otherwise.
#[test]
fn a_page_gives_the_same_rows_as_its_messages_alone() {
    let dir = tempfile::tempdir().unwrap();
    mirrored_trial(dir.path(), &["live"]);
    let quiet = |n, text: &str, reply_to| old(nth(n), text, None, reply_to, true);
    let mut unreadable = quiet(-6, "", None);
    let mut rich = quiet(-5, "rich", Some(nth(-8)));
    for (m, writer) in [(&mut unreadable, None), (&mut rich, Some(7))] {
        let MirroredState::There { origin, .. } = &mut m.state else {
            unreachable!()
        };
        origin.fixed.writer = writer;
        origin.now.title = Some("a title".into());
        origin.now.edited_ms = Some(NOW - 1000);
    }
    let all = [
        quiet(-8, "the first", None),
        // It fits a record, but not a page of ours.
        quiet(-7, &"x".repeat(250_000), None),
        unreadable,
        rich,
        // Discord's limit is far below this.
        quiet(-4, &"y".repeat(300_000), None),
        quiet(-3, "an answer to nothing", Some(id(NOW - 100_000))),
        quiet(-2, "an answer to live", Some(nth(1))),
    ];
    let lines = [nth(-6), nth(-4)];
    let mut shown = Vec::new();
    for (part, page) in [("alone", false), ("page", true)] {
        let dir = dir.path().join(part);
        std::fs::create_dir(&dir).unwrap();
        for profile in ["bridge", "person", "service"] {
            copy(&dir.join("..").join(profile), &dir.join(profile));
        }
        let mirror = Mirror::open(dir.to_str().unwrap()).unwrap();
        let mut odd = Vec::new();
        if page {
            odd = mirror.write_page(&all, NOW).unwrap();
            odd.sort_unstable();
        } else {
            for m in &all {
                if mirror.write(m, NOW).unwrap() {
                    odd.push(m.message);
                }
            }
        }
        assert_eq!(odd, lines, "{part}");
        let rows = mirror.rows(CHANNEL).unwrap();
        assert_eq!(rows.len(), all.len() + 1);
        // Again, and as after a crash with an edit since: only that one changes.
        assert_eq!(mirror.write_page(&all[2..4], NOW).unwrap(), [lines[0]]);
        assert_eq!(mirror.rows(CHANNEL).unwrap(), rows);
        let changed = [
            old(nth(-8), "changed", Some(NOW), None, true),
            quiet(-2, "an answer to live", Some(nth(1))),
        ];
        assert!(mirror.write_page(&changed, NOW).unwrap().is_empty());
        let mut now = mirror.rows(CHANNEL).unwrap();
        assert_eq!((now[0].text.as_str(), now[0].edited), ("changed", true));
        now[0] = rows[0].clone();
        assert_eq!(now, rows);

        let person = dir.join("person").to_str().unwrap().to_owned();
        let person = open_local_session(person, true).unwrap();
        let mut app = App::open(person.session_id);
        connect_sessions(mirror.session_id(), person.session_id).unwrap();
        let window = WindowRequestDto {
            chat_id_hex: named(&mut app, "another name"),
            feature: FeatureDto::Chat,
            item: None,
            limit: 50,
            at: None,
        };
        show_windows(person.session_id, 1, vec![window], vec![]).unwrap();
        let (mut seen, unread) = wait(&mut app, all.len() + 1, "live");
        assert_eq!(unread, Some(1), "{part}: only the live one");
        // Only says in which step the row came to the app.
        seen.iter_mut().for_each(|row| row.changed = 0);
        assert!(seen[..all.len()].iter().all(|row| row.unread == 0));
        close_session(person.session_id).unwrap();
        mirror.close().unwrap();
        shown.push((rows, seen));
    }
    assert_eq!(shown[0], shown[1]);
}

/// The bridge misses two rosters between two pages, so it goes on with a new key.
/// Whoever connects later still has the older roster, and gets everything.
#[test]
fn an_import_goes_on_over_rosters_that_the_bridge_missed() {
    let dir = tempfile::tempdir().unwrap();
    mirrored_trial(dir.path(), &["live"]);
    let mirror = Mirror::open(dir.path().to_str().unwrap()).unwrap();
    let page = |from: i64| [0, 1].map(|n| old(nth(from + n), "old", None, None, true));
    assert!(mirror.write_page(&page(-3), NOW).unwrap().is_empty());
    let node = session_node(mirror.session_id()).unwrap();
    let version = || node.trust().unwrap().roster().version();
    let before = version();
    let comes = |n| lalia_node::TypedRosterRequest::AddMember {
        member_id: MemberId::from_bytes([n; 32]),
        display_name: Some("Friend".into()),
    };
    let newest = changed_elsewhere(dir.path(), [1, 2, 3].map(comes).into());
    block_on(node.apply_roster(newest)).unwrap();
    assert_eq!(version(), before + 3);
    assert!(mirror.write_page(&page(-5), NOW).unwrap().is_empty());
    mirror.write(&there(nth(2), "after it", None), NOW).unwrap();
    drop(node);
    give_to_person(dir.path(), &mirror, 6, "after it");
    mirror.close().unwrap();
}

/// Before each page it asks whether it may write, and that must not read what
/// it wrote before: here that cannot be read at all.
#[test]
fn a_bridge_that_has_its_messages_does_not_read_them_before_each_page() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    let mirror = {
        found_trial(trial, "Person").unwrap();
        Mirror::open(trial).unwrap()
    };
    assert_eq!(mirror.channel(CHANNEL, "another name", None).unwrap(), None);
    let page = |n: i64| [n, n + 1].map(|n| old(nth(n), "old", None, None, true));
    mirror.write_page(&page(1), NOW).unwrap();
    mirror.close().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("bridge/lalia.sqlite3")).unwrap();
    let broken = db.execute(
        "UPDATE sync_records SET raw=iif(raw IS NULL, NULL, zeroblob(length(raw))),
             body=iif(body IS NULL, NULL, zeroblob(length(body)))
         WHERE record_no IN (SELECT record FROM entries WHERE number>0)",
        [],
    );
    assert_eq!(broken.unwrap(), 1);
    drop(db);
    let mirror = Mirror::open(trial).unwrap();
    mirror.may_write().unwrap();
    mirror.write_page(&page(3), NOW).unwrap();
    mirror.close().unwrap();
}

/// It has nothing to get back, so it must not wait for a message of its own.
#[test]
fn a_bridge_that_lost_its_store_before_its_first_message_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let person = dir.path().join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.channel(CHANNEL, "another name", None).unwrap(), None);
    let chat = by_name(mirror.session_id(), "another name");
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    until(&mirror, || compared(&mirror, chat));
    mirror.close().unwrap();

    lose_store(dir.path());
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.may_write().unwrap_err(), NOT_BACK);
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    until(&mirror, || compared(&mirror, chat));
    assert!(mirror.back(std::future::ready(())).unwrap());
    mirror.write(&there(nth(1), "one", None), NOW).unwrap();
    assert_eq!(texts(&mirror), ["one"]);
    close_session(person.session_id).unwrap();
    mirror.close().unwrap();
}

/// A device that never got the messages cannot say that there are some. So the
/// bridge writes, with numbers and messages that it had used before. It stops
/// when the first ones come, and the next start goes on with both.
#[test]
fn a_lost_bridge_that_went_on_too_early_stops_once_and_has_every_message_once() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    let chat = mirrored_trial(dir.path(), &["one", "two"]);
    lose_store(dir.path());
    let mirror = Mirror::open(trial).unwrap();
    let early = dir.path().join("early").to_str().unwrap().to_owned();
    let early = open_local_session(early, true).unwrap();
    connect_sessions(mirror.session_id(), early.session_id).unwrap();
    until(&mirror, || compared(&mirror, chat));
    assert!(mirror.back(std::future::ready(())).unwrap());
    close_session(early.session_id).unwrap();
    mirror.write(&there(nth(1), "one", None), NOW).unwrap();

    let person = dir.path().join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    until(&mirror, || {
        mirror.rows(CHANNEL).is_ok_and(|rows| rows.len() == 2) && compared(&mirror, chat)
    });
    assert_eq!(mirror.may_write().unwrap_err(), ELSEWHERE);
    close_session(person.session_id).unwrap();
    mirror.close().unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.write(&there(nth(3), "three", None), NOW).unwrap();
    assert_eq!(texts(&mirror), ["one", "two", "three"]);
    give_to_person(dir.path(), &mirror, 3, "three");
    mirror.close().unwrap();
}

#[test]
fn a_second_copy_of_the_bridge_stops_when_it_hears_of_the_first() {
    // Also when both wrote as many, so that no number is higher.
    for own in [None, Some("other")] {
        let dir = tempfile::tempdir().unwrap();
        let trial = dir.path().to_str().unwrap();
        mirrored_trial(dir.path(), &["one"]);
        let (bridge, second) = (dir.path().join("bridge"), dir.path().join("second"));
        copy(&bridge, &second);
        let mirror = Mirror::open(trial).unwrap();
        mirror.write(&there(nth(2), "two", None), NOW).unwrap();
        give_to_person(dir.path(), &mirror, 2, "two");
        // Its own messages coming back from another device stop nobody.
        mirror.may_write().unwrap();
        mirror.close().unwrap();
        std::fs::rename(&bridge, dir.path().join("first")).unwrap();
        std::fs::rename(&second, &bridge).unwrap();

        let mirror = Mirror::open(trial).unwrap();
        if let Some(text) = own {
            mirror.write(&there(nth(3), text, None), NOW).unwrap();
        }
        mirror.may_write().unwrap();
        let person = dir.path().join("person").to_str().unwrap().to_owned();
        let person = open_local_session(person, true).unwrap();
        connect_sessions(mirror.session_id(), person.session_id).unwrap();
        let two = |rows: Vec<MirroredRow>| rows.iter().any(|row| row.text == "two");
        until(&mirror, || mirror.rows(CHANNEL).is_ok_and(two));
        let said = mirror.write(&there(nth(4), "four", None), NOW);
        assert_eq!(said.unwrap_err(), ELSEWHERE);
        let said = mirror.channel(CHANNEL + 1, "more", None).unwrap_err();
        assert_eq!(said.to_string(), ELSEWHERE);
        close_session(person.session_id).unwrap();
        mirror.close().unwrap();
        // The person starts the one that shall go on.
        let mirror = Mirror::open(trial).unwrap();
        mirror.write(&there(nth(4), "four", None), NOW).unwrap();
        let expected: Vec<_> = ["one", "two"]
            .into_iter()
            .chain(own)
            .chain(["four"])
            .collect();
        assert_eq!(texts(&mirror), expected);
        mirror.close().unwrap();
    }
}

const REMOVED: &str = "This bridge was removed. Its messages stay in Lalia.";

/// The founder removes the bridge.
fn removal(dir: &std::path::Path, bridge: DeviceId) -> SignedEnvelope {
    let removal = lalia_node::TypedRosterRequest::RevokeDevice { device_id: bridge };
    changed_elsewhere(dir, vec![removal])
}

/// The network changes on a computer that this one hears of only when the test
/// says so. The answer is the last of its rosters.
fn changed_elsewhere(
    dir: &std::path::Path,
    requests: Vec<lalia_node::TypedRosterRequest>,
) -> SignedEnvelope {
    copy(&dir.join("service"), &dir.join("elsewhere"));
    let service = dir.join("elsewhere").to_str().unwrap().to_owned();
    let service = open_local_session(service, true).unwrap().session_id;
    for request in requests {
        administer_session(service, request).unwrap();
    }
    let roster = session_node(service).unwrap().export_roster().unwrap();
    close_session(service).unwrap();
    SignedEnvelope::from_bytes(&roster).unwrap()
}

#[test]
fn a_removed_bridge_ends_and_says_so_when_nobody_asks_anything() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    mirrored_trial(dir.path(), &["one"]);
    let mirror = Mirror::open(dir.path().to_str().unwrap()).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    let removal = removal(dir.path(), node.device_id());
    let (input, mut lines) = std::io::pipe().unwrap();
    let (answers, mut out) = std::io::pipe().unwrap();
    let (ended, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let served = program::serve(&mirror, BufReader::new(input), &mut out);
        mirror.close().unwrap();
        ended.send(served)
    });
    writeln!(lines, "back").unwrap();
    let mut answer = String::new();
    let mut answers = BufReader::new(answers);
    answers.read_line(&mut answer).unwrap();
    assert_eq!(answer, "ok\n");
    block_on(node.apply_roster(removal)).unwrap();
    // `lines` and `answers` are still open, so nothing else can end it. The
    // program also tells of the new roster, before it ends or not at all.
    let served = end.recv_timeout(LIMIT).expect("it goes on");
    assert_eq!(served.unwrap_err(), REMOVED);
    drop((lines, answers));
}

#[test]
fn a_removed_bridge_does_not_wait_for_its_messages_and_never_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    mirrored_trial(dir.path(), &["one"]);
    lose_store(dir.path());
    let mirror = Mirror::open(trial).unwrap();
    assert_eq!(mirror.may_write().unwrap_err(), NOT_BACK);
    let node = session_node(mirror.session_id()).unwrap();
    let removal = removal(dir.path(), node.device_id());
    std::thread::scope(|scope| {
        // A wait that goes on is a red test, and hangs nothing.
        let back = scope.spawn(|| mirror.back(async { tokio::time::sleep(LIMIT).await }));
        block_on(node.apply_roster(removal)).unwrap();
        assert_eq!(back.join().unwrap().unwrap_err(), REMOVED);
    });
    drop(node);
    mirror.close().unwrap();

    let mirror = Mirror::open(trial).unwrap();
    let back = mirror.back(std::future::pending::<()>());
    assert_eq!(back.unwrap_err(), REMOVED);
    assert_eq!(mirror.may_write().unwrap_err(), REMOVED);
    let late = mirror.write(&there(nth(2), "two", None), NOW);
    assert_eq!(late.unwrap_err(), REMOVED);
    mirror.close().unwrap();
}

#[test]
fn a_second_bridge_is_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    mirrored_trial(dir.path(), &["one"]);
    let service = dir.path().join("service").to_str().unwrap().to_owned();
    let service = open_local_session(service, true).unwrap().session_id;
    let second = dir.path().join("second").to_str().unwrap().to_owned();
    let join = export_join(service).unwrap();
    let request = prepare_join(second, "Discord".into(), None, join).unwrap();
    assert_eq!(
        admit_bridge(service, &request).unwrap_err().to_string(),
        "A bridge was here before. Letting in a new one isn't built yet: it would write every \
         message a second time."
    );
    close_session(service).unwrap();

    // Read the same channel on a different device. Even if a successor
    // could start, posts made by the earlier bridge must never go out.
    let path = |part: &str| dir.path().join(part);
    std::fs::rename(path("bridge"), path("before")).unwrap();
    std::fs::rename(path("person"), path("bridge")).unwrap();
    let other = Mirror::open(dir.path().to_str().unwrap()).unwrap();
    assert_eq!(texts(&other), ["one"]);
    assert!(other.people(CHANNEL, 0).unwrap().is_empty());
    other.close().unwrap();
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to);
        } else {
            std::fs::copy(from, to).unwrap();
        }
    }
}

/// A WebP of one pixel, under the name and kind of a JPEG. Some of the saved
/// pictures are like that.
const FILE: &[u8] =
    b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0\x2f\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0";

fn with_files(m: &mut Mirrored, there: &[(u64, &[u8])], copies: Option<Vec<FileCopy>>) {
    let MirroredState::There { origin, .. } = &mut m.state else {
        unreachable!()
    };
    let file = |&(id, bytes): &(u64, &[u8])| File {
        id,
        name: format!("{id}.jpg"),
        // Discord lists another size for some of its pictures.
        size: bytes.len() as u64 + id % 2,
        mime: Some("image/jpeg".into()),
        width: Some(30),
        height: Some(20),
        length_ms: None,
        description: None,
        flags: None,
    };
    origin.fixed.files = Some(there.iter().map(file).collect());
    origin.now.copies = copies;
}

fn copy_of(id: u64, hash: lalia_node::BlobHash, size: usize) -> FileCopy {
    FileCopy {
        id,
        hash,
        size: size as u64,
        width: (id == 11).then_some(1),
        height: (id == 11).then_some(1),
    }
}

/// The person gets this file, and it has these bytes.
fn fetch(
    dir: &std::path::Path,
    session: u64,
    key: FileKeyDto,
    name: &str,
    bytes: &[u8],
) -> FileRefDto {
    // A person chooses a folder that is there. Lalia makes none.
    let got = dir.join("got");
    std::fs::create_dir_all(&got).unwrap();
    let folder = got.to_str().unwrap().to_owned();
    let to = SaveToDto {
        folder,
        is_own: false,
    };
    assert!(lalia_api::api::wait(do_want_file(session, key, Some(to))).unwrap());
    let mut last = None;
    let came = block_on(async {
        let mut seen = 0;
        let comes = async {
            loop {
                let frame = next_frame(session, seen).await.unwrap().unwrap();
                seen = frame.number;
                last = frame.files.or(last.take());
                let mut files = last.iter().flatten();
                if files.any(|f| f.file.name == name && f.state == FileStateDto::Saved) {
                    return;
                }
            }
        };
        tokio::time::timeout(LIMIT, comes).await
    });
    assert!(came.is_ok(), "{name} never came: {last:#?}");
    assert_eq!(std::fs::read(got.join(name)).unwrap(), bytes);
    let mut files = last.into_iter().flatten().map(|f| f.file);
    files.find(|f| f.name == name).unwrap()
}

/// bridge-import.md, "The spool": the messages come back and name their files,
/// but the new store does not know where these lie until it looks again.
#[test]
fn after_a_lost_store_the_files_are_given_again() {
    given_again(Loss::Whole);
}

/// The person who comes first has the message, but not yet the edit that names
/// its files.
#[test]
fn files_are_given_again_if_the_edit_comes_back_after_its_message() {
    given_again(Loss::InTurn);
}

#[test]
fn an_older_store_with_only_the_message_gives_its_files_again() {
    given_again(Loss::Older);
}

#[derive(PartialEq)]
enum Loss {
    Whole,
    InTurn,
    /// A copy from before the edit is put back.
    Older,
}

fn given_again(loss: Loss) {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    mirrored_trial(dir.path(), &[]);
    let open = || {
        let mirror = Mirror::open(trial).unwrap();
        let node = session_node(mirror.session_id()).unwrap();
        node.set_files_stay(true);
        mirror
    };
    let save = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let (whole, words) = (save("whole", FILE), save("words", b"words"));
    let changed = save("changed", b"other");
    let message = nth(1);
    let look = |mirror: &Mirror, saved: &[(u64, &std::path::PathBuf)]| {
        let saved = saved.iter().map(|&(id, path)| (id, path.clone())).collect();
        let looks = mirror.look_at_files(CHANNEL, message, saved).unwrap();
        let looked = block_on(looks).unwrap();
        mirror.name_files(CHANNEL, message, looked).unwrap()
    };
    let named = |mirror: &Mirror| {
        let row = mirror.rows(CHANNEL).unwrap().remove(0);
        row.origin.unwrap().now.copies.unwrap()
    };
    let mirror = open();
    let mut m = old(message, "text", None, None, true);
    with_files(&mut m, &[(11, FILE), (12, b"words")], None);
    mirror.write_page(&[m], NOW).unwrap();
    let [bridge, person, older, early] =
        ["bridge", "person", "older", "with the message"].map(|name| dir.path().join(name));
    give_to_person(dir.path(), &mirror, 1, "text");
    mirror.close().unwrap();
    copy(&bridge, &older);
    copy(&person, &early);
    let mirror = open();
    let both = [(11, None), (12, None)].into();
    assert_eq!(look(&mirror, &[(11, &whole), (12, &words)]), both);
    let before = named(&mirror);
    let chat = by_name(mirror.session_id(), "another name");
    let meet = |mirror: &Mirror, folder: &std::path::Path| {
        let session = open_local_session(folder.to_str().unwrap().into(), true).unwrap();
        connect_sessions(mirror.session_id(), session.session_id).unwrap();
        session
    };
    let copies = |mirror: &Mirror| {
        let mut rows = mirror.rows(CHANNEL).ok()?.into_iter();
        Some(rows.next()?.origin?.now.copies)
    };
    let met = meet(&mirror, &person);
    let window = || WindowRequestDto {
        chat_id_hex: hex::encode(chat.as_bytes()),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
        at: None,
    };
    let mut app = App::open(met.session_id);
    show_windows(met.session_id, 1, vec![window()], vec![]).unwrap();
    // The person learns of the files, but asks for none yet.
    loop {
        let frame = app.next().unwrap();
        let rows = frame.windows.first().and_then(|w| w.rows.as_ref());
        let chat = rows.and_then(|rows| rows.first()?.body.chat.as_ref());
        if chat.is_some_and(|c| c.files.len() == 2) {
            break;
        }
    }
    close_session(met.session_id).unwrap();
    mirror.close().unwrap();
    if loss == Loss::Older {
        std::fs::remove_dir_all(&bridge).unwrap();
        copy(&older, &bridge);
    } else {
        lose_store(dir.path());
    }

    let mut mirror = open();
    if loss == Loss::InTurn {
        let first = meet(&mirror, &early);
        until(&mirror, || copies(&mirror).is_some());
        close_session(first.session_id).unwrap();
    }
    if loss != Loss::Whole {
        assert_eq!(copies(&mirror), Some(None), "it has only the message");
    }
    let mut met = meet(&mirror, &person);
    assert!(mirror.back(std::future::pending::<()>()).unwrap());
    until(&mirror, || copies(&mirror) == Some(Some(before.clone())));
    if loss == Loss::Older {
        // It takes its own newer edit for that of a second copy.
        assert_eq!(mirror.may_write().unwrap_err(), ELSEWHERE);
        close_session(met.session_id).unwrap();
        mirror.close().unwrap();
        mirror = open();
        met = meet(&mirror, &person);
    }
    let person = met;
    // Another file lies there now. Nobody who asks for the named one gets it.
    let not_it = [(12, Some("it is not the file that the message names"))];
    assert_eq!(look(&mirror, &[(12, &changed)]), not_it.into());
    // One of several is the right one, wherever it stands.
    let told = look(&mirror, &[(11, &whole), (12, &changed), (12, &words)]);
    assert_eq!(told, both);
    assert_eq!(named(&mirror), before);

    let mut app = App::open(person.session_id);
    show_windows(person.session_id, 1, vec![window()], vec![]).unwrap();
    let item = wait(&mut app, 1, "text").0.remove(0).id;
    let all: [(u32, &str, &[u8]); 2] = [(0, "11.jpg", FILE), (1, "12.jpg", b"words")];
    for (part, name, bytes) in all {
        let key = FileKeyDto {
            chat_id_hex: hex::encode(chat.as_bytes()),
            feature: FeatureDto::Chat,
            item: item.clone(),
            part,
        };
        fetch(dir.path(), person.session_id, key, name, bytes);
    }
    close_session(person.session_id).unwrap();
    mirror.close().unwrap();
}

/// The old messages come first and their files later, by an edit
/// (bridge-import.md, "The files of old messages").
#[test]
fn a_file_that_an_edit_names_arrives_at_another_device() {
    files_by_edits(false);
}

/// So the messages of the import are.
#[test]
fn a_file_that_an_edit_names_arrives_for_a_message_in_a_page() {
    files_by_edits(true);
}

fn files_by_edits(in_page: bool) {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "another name", None).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    node.set_files_stay(true);
    let person = dir.path().join("person").to_str().unwrap().to_owned();
    let person = open_local_session(person, true).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    let mut app = App::open(person.session_id);
    let chat = named(&mut app, "another name");
    let window = WindowRequestDto {
        at: None,
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
    };
    show_windows(person.session_id, 1, vec![window], vec![]).unwrap();

    let second: &[u8] = b"another one";
    let both = [(11, FILE), (12, second)];
    const SECOND: &str = "😺 Straße Cafe\u{301} 12.jpg";
    let message = id(NOW - 60_000);
    let write = |text: &str, there_now: &[(u64, &[u8])], copies| {
        let mut m = old(message, text, None, None, in_page);
        with_files(&mut m, there_now, copies);
        let MirroredState::There { origin, .. } = &mut m.state else {
            unreachable!()
        };
        for file in origin.fixed.files.iter_mut().flatten() {
            if file.id == 12 {
                file.name = SECOND.to_owned();
            }
        }
        // Only what is not here yet comes in a page.
        if in_page && text == "none" {
            return mirror.write_page(&[m], NOW).map(|lines| !lines.is_empty());
        }
        mirror.write(&m, NOW)
    };
    // The names of the files here, and how many are only on Discord.
    let shows = |app: &mut App, text: &str| {
        let (rows, _) = wait(app, 1, text);
        let row = rows.into_iter().next().unwrap();
        let body = row.body.chat.unwrap();
        let names: Vec<_> = body.files.into_iter().map(|f| f.name).collect();
        (row.id, names, body.outside.unwrap().files)
    };
    let get = |app: &mut App, item: &str, part, name: &str, bytes: &[u8]| {
        let key = FileKeyDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: item.to_owned(),
            part,
        };
        let file = fetch(dir.path(), person.session_id, key, name, bytes);
        // These frames went past it, so it starts again.
        *app = App::open(person.session_id);
        file
    };
    // Somebody who does not have the files can still react.
    let react = |app: &mut App, item: &str, emoji: &str| {
        let (session, target) = (person.session_id, item.to_owned());
        do_set_reaction(
            session,
            chat.clone(),
            emoji.into(),
            target,
            emoji.into(),
            true,
        )
        .unwrap();
        loop {
            let frame = app.next().unwrap();
            let rows = frame.windows.first().and_then(|w| w.rows.as_ref());
            let chat = rows.and_then(|rows| rows[0].body.chat.as_ref());
            if chat.is_some_and(|c| c.reactions.iter().any(|r| r.emoji == emoji)) {
                return;
            }
        }
    };
    let leave = |id: u64, bytes: &[u8]| {
        let path = dir.path().join(format!("{id}.jpg"));
        std::fs::write(&path, bytes).unwrap();
        let left = block_on(node.leave_files(vec![path])).unwrap();
        let hash = left.files[0].as_ref().unwrap().hash;
        (left, copy_of(id, hash, bytes.len()))
    };

    // The names that a search for a word finds, and what is marked in each.
    let number = std::cell::Cell::new(0);
    let finds = |words: &str| -> Vec<(String, String)> {
        number.set(number.get() + 1);
        let search = SearchDto {
            number: number.get(),
            words: words.into(),
            chats: Vec::new(),
            place: SearchPlaceDto::Files,
            more: false,
        };
        let page = block_on(search_messages(person.session_id, search)).unwrap();
        assert_eq!(page.state, SearchStateDto::Done);
        let files = page.hits.into_iter().flat_map(|hit| {
            assert!(hit.marks.is_empty(), "its text was not asked for");
            hit.files
        });
        let marked = |file: FoundFileDto| {
            let units = file.name.encode_utf16().collect::<Vec<_>>();
            let marked = file
                .marks
                .iter()
                .map(|m| String::from_utf16(&units[m.start as usize..m.end as usize]).unwrap());
            (marked.collect::<Vec<_>>().join(" "), file.name)
        };
        files.map(marked).collect()
    };
    let hit = |marked: &str, name: &str| (marked.to_owned(), name.to_owned());

    write("none", &both, None).unwrap();
    let (item, names, missing) = shows(&mut app, "none");
    assert_eq!((names.len(), missing), (0, 2));
    assert_eq!(finds("jpg"), []);
    // One that is not here cannot be named, and nothing is written.
    let hash = lalia_node::BlobHash::from_bytes(lalia_node::blake3_hash(FILE));
    let unknown = Some(vec![copy_of(11, hash, FILE.len())]);
    write("bad", &both, unknown).unwrap_err();
    let rows = mirror.rows(CHANNEL).unwrap();
    assert_eq!(rows[0].text, "none");

    // The edit names one of them, and the other person gets it.
    let (held, first) = leave(11, FILE);
    // With Discord's size nobody could fetch it, so that is refused as well.
    let listed = Some(vec![copy_of(11, first.hash, FILE.len() + 1)]);
    write("bad", &both, listed).unwrap_err();
    assert_eq!(mirror.rows(CHANNEL).unwrap()[0].text, "none");
    write("one", &both, Some(vec![first.clone()])).unwrap();
    drop(held);
    let one = vec!["11.jpg".to_owned()];
    assert_eq!(shows(&mut app, "one"), (item.clone(), one.clone(), 1));
    react(&mut app, &item, "👍");
    let file = get(&mut app, &item, 0, "11.jpg", FILE);
    // Its own shape, and shown by its bytes, whatever Discord said of it.
    assert_eq!((file.width, file.height), (Some(1), Some(1)));
    let shown = block_on(do_picture(person.session_id, file, 100)).unwrap();
    let shown = shown.expect("a WebP that is named like a JPEG");
    assert_eq!((shown.width, shown.height), (1, 1));

    // The first is gone here. A later edit says nothing about it, and another
    // one brings the second: neither needs the bytes of the first again.
    std::fs::remove_file(dir.path().join("11.jpg")).unwrap();
    write("text", &both, None).unwrap();
    assert_eq!(shows(&mut app, "text"), (item.clone(), one, 1));
    let (held, late) = leave(12, second);
    write("two", &both, Some(vec![first, late])).unwrap();
    drop(held);
    let two = vec!["11.jpg".to_owned(), SECOND.to_owned()];
    assert_eq!(shows(&mut app, "two"), (item.clone(), two, 0));
    assert_eq!(finds("JPG 2"), [hit("2 jpg", SECOND)]);
    assert_eq!(finds("CAFÉ STRASSE"), [hit("Straße Cafe\u{301}", SECOND)]);
    assert_eq!(finds("cafe"), []);
    let both_found = [hit("1 1 jpg", "11.jpg"), hit("1 jpg", SECOND)];
    assert_eq!(finds("jpg 1"), both_found);
    react(&mut app, &item, "🎉");

    #[cfg(unix)]
    let (id, mut playing) = {
        let key = FileKeyDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: item.clone(),
            part: 0,
        };
        let id = do_prepare_film(person.session_id, key).unwrap();
        let opened = block_on(do_film(person.session_id, id)).unwrap();
        assert_eq!(opened.outcome, FilmOutcomeDto::Ready);
        let mut playing = player::take(person.session_id, id).unwrap();
        assert_eq!(player::read(&mut playing, 0, 1).unwrap(), &FILE[..1]);
        (id, playing)
    };

    // The first is taken out on Discord, so the second moves to its place.
    write("moved", &both[1..], None).unwrap();
    let two = vec![SECOND.to_owned()];
    assert_eq!(shows(&mut app, "moved"), (item.clone(), two, 0));
    #[cfg(unix)]
    {
        player::read(&mut playing, 0, 1).unwrap_err();
        drop(playing);
        assert!(block_on(do_film_gone(person.session_id, id)).unwrap());
    }
    assert_eq!(finds("jpg"), [hit("jpg", SECOND)]);
    let file = get(&mut app, &item, 0, SECOND, second);
    assert_eq!((file.width, file.height), (Some(30), Some(20)));
    mirror.close().unwrap();
    close_session(person.session_id).unwrap();
}

/// bridge-origin.md, "A file in key 36". Discord lists another size for all.
#[test]
fn saved_files_come_with_one_edit_and_only_if_they_are_whole() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "another name", None).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    node.set_files_stay(true);
    let folder = dir.path().join("saved files");
    std::fs::create_dir(&folder).unwrap();
    let save = |name: &str, bytes: &[u8]| {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let [film, cut, whole, words] = [
        save("film", b"film"),
        save("cut", &FILE[..FILE.len() - 1]),
        save("whole", FILE),
        save("words", b"words"),
    ];
    let lies_there = || {
        let entries = std::fs::read_dir(&folder).unwrap().map(Result::unwrap);
        let about = entries.map(|e| (e.file_name(), e.metadata().unwrap()));
        let about = about.map(|(name, m)| (name, m.len(), m.modified().unwrap()));
        about.collect::<std::collections::BTreeSet<_>>()
    };
    let untouched = lies_there();
    let listed: Vec<(u64, &[u8])> = vec![(11, FILE), (13, b"words"), (15, FILE), (18, b"film")];
    let message = id(NOW - 60_000);
    let mut m = old(message, "text", None, None, true);
    with_files(&mut m, &listed, None);
    let name = |saved: &[(u64, std::path::PathBuf)]| {
        let looks = mirror.look_at_files(CHANNEL, message, saved.to_vec());
        let looked = block_on(looks.unwrap())?;
        Some(mirror.name_files(CHANNEL, message, looked).unwrap())
    };
    assert!(name(&[(11, whole.clone())]).unwrap().is_empty());
    mirror.write_page(&[m.clone()], NOW).unwrap();

    let other = "it has another size, and is no whole picture";
    let told = name(&[
        (18, film),
        (11, cut.clone()),
        (11, whole.clone()),
        (15, cut),
        (13, words),
        (99, whole.clone()),
    ]);
    let told = told.unwrap();
    let expected = [
        (11, None),
        (13, Some(other)),
        (15, Some(other)),
        (18, None),
        (99, Some("the message does not have it")),
    ];
    assert_eq!(told, expected.into());
    let copies = || {
        let row = mirror.rows(CHANNEL).unwrap().remove(0);
        assert_eq!((row.text.as_str(), row.edited), ("text", false));
        row.origin.unwrap().now.copies.unwrap()
    };
    let shape = |c: &FileCopy| (c.id, c.size, c.width, c.height);
    let first: Vec<_> = copies().iter().map(shape).collect();
    let size = FILE.len() as u64;
    assert_eq!(first, [(11, size, Some(1), Some(1)), (18, 4, None, None)]);

    // One that cannot be read now decides nothing, also not of the others.
    let before = copies();
    let gone = folder.join("gone");
    assert_eq!(name(&[(15, whole.clone()), (18, gone)]), None);
    assert_eq!(copies(), before);
    // A better one comes later, and what Discord says next keeps them all.
    name(&[(15, whole.clone())]).unwrap();
    mirror.write(&m, NOW).unwrap();
    let all: Vec<_> = copies().iter().map(|c| c.id).collect();
    assert_eq!(all, [11, 18, 15]);
    // The same again signs nothing.
    let entries = copies();
    assert_eq!(name(&[(15, whole)]).unwrap(), [(15, None)].into());
    assert_eq!(copies(), entries);
    mirror.close().unwrap();
    assert_eq!(lies_there(), untouched, "nothing is written there");
}

/// The disk of a saved file goes at each step of looking at it. That is never a
/// reason against the file, and once the disk is back it is given.
#[test]
fn a_disk_that_goes_at_any_step_leaves_no_reason() {
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "another name", None).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    node.set_files_stay(true);
    let (disk, away) = (dir.path().join("disk"), dir.path().join("away"));
    std::fs::create_dir(&disk).unwrap();
    let path = disk.join("saved");
    std::fs::write(&path, FILE).unwrap();
    let message = id(NOW - 60_000);
    let mut m = old(message, "text", None, None, true);
    with_files(&mut m, &[(11, FILE)], None);
    mirror.write_page(&[m], NOW).unwrap();
    let look = || {
        let looks = mirror.look_at_files(CHANNEL, message, vec![(11, path.clone())]);
        let (node, nowhere) = (node.clone(), dir.path().join("nowhere"));
        std::thread::spawn(move || {
            let looked = block_on(looks.unwrap());
            // Whoever waits for another step hears that none comes.
            drop(node.only_hung(nowhere, 0));
            looked
        })
    };

    let holds = node.disk_holds();
    let mut steps = 0;
    loop {
        let held = holds.lock().unwrap();
        let begins = node.only_hung(disk.clone(), steps);
        let looks = look();
        // Every step waits in turn, until there is none so late.
        if begins.recv().is_err() {
            drop(held);
            assert!(looks.join().unwrap().is_some(), "it was there all the time");
            break;
        }
        std::fs::rename(&disk, &away).unwrap();
        drop(held);
        let looked = looks.join().unwrap();
        assert!(looked.is_none(), "step {steps} found a reason");
        std::fs::rename(&away, &disk).unwrap();
        steps += 1;
    }
    assert!(steps >= 5, "only {steps} steps ask the disk");
    let looked = look().join().unwrap().unwrap();
    let told = mirror.name_files(CHANNEL, message, looked).unwrap();
    assert_eq!(told, [(11, None)].into());
    mirror.close().unwrap();
}

// Its `main` is not for the tests.
#[allow(dead_code)]
#[path = "../src/bin/lalia-bridge.rs"]
mod program;

#[test]
fn a_disk_that_does_not_answer_holds_up_only_its_own_files() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let trial = dir.path().to_str().unwrap();
    found_trial(trial, "Person").unwrap();
    let mirror = Mirror::open(trial).unwrap();
    mirror.channel(CHANNEL, "another name", None).unwrap();
    let node = session_node(mirror.session_id()).unwrap();
    node.set_files_stay(true);
    let path = dir.path().join("saved");
    std::fs::write(&path, FILE).unwrap();
    let path = hex::encode(path.to_str().unwrap());
    let [first, second] = [60_000, 50_000].map(|before| id(NOW - before));
    let all = [first, second].map(|message| {
        let mut m = old(message, "old", None, None, true);
        with_files(&mut m, &[(11, FILE)], None);
        m
    });
    mirror.write_page(&all, NOW).unwrap();

    let (input, mut asks) = std::io::pipe().unwrap();
    let (out_lines, mut out) = std::io::pipe().unwrap();
    let (ended, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let served = program::serve(&mirror, BufReader::new(input), &mut out);
        mirror.close().unwrap();
        ended.send(served)
    });
    // What waits for the disk is a red test, and hangs nothing.
    let (says, answers) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(out_lines).lines();
        lines.try_for_each(|line| says.send(line.unwrap()))
    });
    let next = || answers.recv_timeout(LIMIT).expect("it waits for the disk");
    let hears = |line: &str| assert_eq!(next(), line);
    let holds = node.disk_holds();
    drop(node);
    let hangs = holds.lock().unwrap();
    writeln!(asks, "files {CHANNEL} {first} 11 {path}").unwrap();
    hears("ok");
    let live = there(id(NOW), "live", None);
    let MirroredState::There { origin, .. } = live.state else {
        unreachable!()
    };
    let origin = hex::encode(lalia_node::encode_cbor(&*origin).unwrap());
    let (message, text) = (live.message, hex::encode("live"));
    writeln!(asks, "put {CHANNEL} {message} {text} {origin} - new").unwrap();
    hears("ok");
    // The disk answers, also between the lines of a page, and the walk goes on.
    writeln!(asks, "page 1").unwrap();
    drop(hangs);
    writeln!(asks, "put {CHANNEL} {message} {text} {origin} - old").unwrap();
    let mut left = std::collections::BTreeMap::from([("ok", 1), ("here 11", 1), ("given", 1)]);
    for _ in 0..3 {
        *left.get_mut(&*next()).unwrap() -= 1;
    }
    assert!(left.values().all(|&n| n == 0), "{left:?}");
    writeln!(asks, "files {CHANNEL} {second} 11 {path}").unwrap();
    for line in ["ok", "here 11", "given"] {
        hears(line);
    }
    // The end does not wait for a disk either.
    let hangs = holds.lock().unwrap();
    writeln!(asks, "files {CHANNEL} {second} 11 {path}").unwrap();
    hears("ok");
    drop(asks);
    let served = end.recv_timeout(LIMIT);
    served.expect("the end waits for the disk").unwrap();
    drop(hangs);
}
