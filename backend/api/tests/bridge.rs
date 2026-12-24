//! What a person has of a channel that the bridge's device writes.
use lalia_api::api::*;

const CHANNEL: u64 = 2;
const PRIVATE: &str = "only for readers of General";
const NOW: i64 = 1_700_000_000_000;

fn id(ms: i64) -> u64 {
    u64::try_from(ms - 1_420_070_400_000).unwrap() << 22
}

fn there(message: u64, text: &str, edited_ms: Option<i64>) -> Mirrored {
    Mirrored {
        channel: CHANNEL,
        message,
        state: MirroredState::There {
            author: "Ada".into(),
            text: text.into(),
            reply_to: None,
            edited_ms,
        },
    }
}

/// The id of the person's only mirrored channel, once it has this name.
fn named(app: &mut App, name: &str) -> String {
    loop {
        let frame = app.next().unwrap();
        let mut others = frame
            .channels
            .channels
            .iter()
            .filter(|c| c.kind == "channel" && c.name != "General");
        if let Some(chat) = others.next().filter(|c| c.name == name) {
            assert!(others.next().is_none());
            return chat.id_hex.clone();
        }
    }
}

/// The texts of the person's window, once it has as many rows.
fn wait(app: &mut App, rows: usize, last: &str) {
    loop {
        let frame = app.next().unwrap();
        let Some(shown) = frame.windows.first().and_then(|w| w.rows.as_ref()) else {
            continue;
        };
        let text = |row: &ItemRowDto| row.body.chat.as_ref().map(|c| c.text.clone());
        if shown.len() == rows && shown.last().and_then(text).as_deref() == Some(last) {
            return;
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
        None,
        Vec::new(),
    )
    .unwrap();

    let mirror = Mirror::open(trial).unwrap();
    connect_sessions(mirror.session_id(), person.session_id).unwrap();
    let mut app = App::open(person.session_id);
    // The person is there already when the channel is made.
    mirror.channel(CHANNEL, "discord").unwrap();
    let chat = named(&mut app, "discord");
    assert_ne!(chat, general);
    mirror.channel(CHANNEL, "discord").unwrap();
    mirror.channel(CHANNEL, "another name").unwrap();
    assert_eq!(named(&mut app, "another name"), chat);

    let window = WindowRequestDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
    };
    show_windows(person.session_id, 1, vec![window], vec![]).unwrap();
    let (first, second) = (id(NOW - 60_000), id(NOW - 30_000));
    // The later one comes first, as when a gap is filled.
    mirror.write(&there(second, "two", None), NOW).unwrap();
    mirror.write(&there(first, "one", None), NOW).unwrap();
    wait(&mut app, 2, "Ada: two");
    mirror.write(&there(second, "2", Some(NOW)), NOW).unwrap();
    wait(&mut app, 2, "Ada: 2");
    mirror.close().unwrap();
    close_session(person.session_id).unwrap();
    // The same search finds the text where it may be.
    assert!(holds(&path("person"), PRIVATE) && holds(&path("bridge"), "Ada: one"));
    assert!(!holds(&path("bridge"), PRIVATE));
}

/// Whether any file of a closed profile has the text.
fn holds(profile: &str, text: &str) -> bool {
    std::fs::read_dir(profile).unwrap().any(|file| {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    })
}
