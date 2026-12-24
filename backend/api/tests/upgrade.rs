//! Every landed version has to open the profiles of the versions before it.
//! `tests/profiles/VERSION` holds synthetic ones, as `examples/write_profile.rs`
//! wrote them in that version, with what each person saw then.
use std::path::Path;

use lalia_api::api::*;

#[path = "support/profile.rs"]
mod profile;
use profile::{PEOPLE, Person, shown};

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

/// Both people see what they saw before, can write to each other, and still
/// see everything after the next start.
fn goes_on(from: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let folder = |name: &str| dir.path().join(name);
    let mut people = PEOPLE.map(|name| {
        copy(&from.join(name), &folder(name));
        let mut person = Person::open(&folder(name));
        let frame = person.watch();
        let before = std::fs::read_to_string(from.join(format!("{name}.txt"))).unwrap();
        assert_eq!(shown(&frame, person.id), before, "{name} in {from:?}");
        (person, frame)
    });
    let [(ada, frame), (bo, _)] = &mut people;
    // The app may ask again for what the version before it has saved.
    let again = ada.post(&frame.channels.default_chat_id_hex, "Hello Bo", None);
    assert_eq!(again, ada.sees("Hello Bo", |_| true));
    connect_sessions(ada.id, bo.id).unwrap();
    let chats = frame.channels.channels.iter().map(|c| &c.id_hex);
    let chats: Vec<_> = chats.cloned().collect();
    assert_eq!(chats.len(), 2);
    for (n, chat) in chats.iter().enumerate() {
        let new = [format!("new from ada {n}"), format!("new from bo {n}")];
        ada.post(chat, &new[0], None);
        bo.post(chat, &new[1], None);
        for person in [&mut *ada, &mut *bo] {
            for text in &new {
                person.sees(text, |_| true);
            }
        }
    }
    // What is confirmed after the last look would be new at the next start.
    for (person, _) in &mut people {
        person.delivered();
    }
    let last = people.map(|(mut person, _)| {
        let shown = shown(&person.watch(), person.id);
        close_session(person.id).unwrap();
        shown
    });
    for (name, last) in PEOPLE.iter().zip(last) {
        let mut person = Person::open(&folder(name));
        assert_eq!(shown(&person.watch(), person.id), last, "{name} again");
        close_session(person.id).unwrap();
    }
}

#[test]
fn profiles_of_earlier_versions_open_and_go_on() {
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles");
    let versions: Vec<_> = std::fs::read_dir(all).unwrap().collect();
    assert!(!versions.is_empty());
    for version in versions {
        goes_on(&version.unwrap().path());
    }
}

/// So that the next version whose profiles matter can be written down too.
#[test]
fn profiles_of_this_version_open_and_go_on() {
    let dir = tempfile::tempdir().unwrap();
    profile::write(dir.path());
    goes_on(dir.path());
}
