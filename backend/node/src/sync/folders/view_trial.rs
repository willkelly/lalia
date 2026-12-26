//! Asks the search of `view.rs` about folders that a test has made up, so that
//! the app's tests can compare it with their stand-in. One line for each thing,
//! its words divided by tabs.
use lalia_contract::FileRef;
use lalia_core::{Bytes, FileKey, FileRow, Save};
use lalia_proto::chat::AuthorId;
use lalia_proto::files::{FolderFile, ListedFile};
use lalia_proto::folders::{FolderList, FolderState};
use lalia_proto::ids::{DeviceId, MemberId};
use lalia_proto::sync_gate::FeatureLabel;

use super::super::get::Uses;
use super::super::view::*;
use super::super::*;
use crate::sync::files::FileState;

const NONE: &str = "-";

struct Made {
    key: ShareKey,
    person: String,
    own: bool,
    first: bool,
    seen: Vec<ListedFile>,
    known: KnownShare,
}

fn hash(content: &str) -> BlobHash {
    BlobHash::from_bytes(*blake3::hash(content.as_bytes()).as_bytes())
}

fn key(share: &str) -> ShareKey {
    (AudienceId::from_bytes([0; 32]), share.as_bytes().to_vec())
}

fn known<T>(word: Option<T>) -> T {
    word.expect("a word that the test and this file share")
}

fn number(word: &str) -> u64 {
    known(word.parse().ok())
}

fn option(word: &str) -> Option<&str> {
    (word != NONE).then_some(word)
}

/// `path size content date newer`
fn file(words: &[&str]) -> ListedFile {
    let [path, size, content, date, newer] = words[..] else {
        panic!("a file: {words:?}");
    };
    ListedFile {
        file: FolderFile {
            path: path.to_owned(),
            size: number(size),
            hash: option(content).map(hash),
            date_ms: option(date).map(|date| known(date.parse().ok())),
        },
        newer: newer == "1",
    }
}

fn share(nr: u8, words: &[&str]) -> Made {
    let [share, person, name, own, list, first] = words[..] else {
        panic!("a share: {words:?}");
    };
    let list = match list {
        "none" => ListState::None,
        "notHere" => ListState::NotHere,
        "here" => ListState::Here,
        "older" => ListState::Older,
        "unreadable" => ListState::Unreadable,
        _ => panic!("a list: {list}"),
    };
    let device = DeviceId::from_bytes([nr; 32]);
    let entry = FolderList {
        hash: hash(share),
        size: 0,
        files: 0,
        bytes: 0,
        stamp_ms: 0,
    };
    Made {
        key: key(share),
        person: person.to_owned(),
        own: own == "1",
        first: first == "1",
        seen: Vec::new(),
        known: KnownShare {
            state: FolderState {
                author: AuthorId::Device(device),
                device,
                name: name.to_owned(),
                list: Some(entry),
                stopped: false,
                stamp_ms: 0,
                newer: false,
            },
            member: MemberId::from_bytes([nr; 32]),
            list,
            shown: matches!(list, ListState::Here | ListState::Older).then(|| hash(share)),
            files: Arc::default(),
            told: Arc::default(),
            seen: Seen::Nothing,
            bad: None,
        },
    }
}

/// `share path size content saved`
fn used(words: &[&str]) -> ((ShareKey, String), (FileRow, FileState)) {
    let [share, path, size, content, saved] = words[..] else {
        panic!("a use: {words:?}");
    };
    let saved = saved == "1";
    let (chat, item) = key(share);
    let row = FileRow {
        key: FileKey {
            chat,
            feature: FeatureLabel::Folders,
            item: item.clone(),
            part: 0,
        },
        file: FileRef {
            hash: hash(content),
            size: number(size),
            name: path.to_owned(),
            shape: None,
        },
        bytes: if saved { Bytes::Here } else { Bytes::Wanted },
        stored: saved,
        lies: None,
        given: false,
        save: Save::No,
        place: None,
        original_known: false,
    };
    let state = if saved {
        FileState::Here
    } else {
        FileState::Waiting
    };
    (((chat, item), path.to_owned()), (row, state))
}

/// `place share path kind notHere order descending limit words`
fn asked(words: &[&str]) -> Asked {
    let [
        place,
        share,
        path,
        kind,
        not_here,
        order,
        down,
        limit,
        words,
    ] = words[..]
    else {
        panic!("a question: {words:?}");
    };
    Asked {
        question: Question {
            place: match place {
                "whatsNew" => Place::WhatsNew,
                "all" => Place::All,
                "here" => Place::Here,
                _ => panic!("a place: {place}"),
            },
            share: option(share).map(key),
            path: path.to_owned(),
            words: words.to_owned(),
            kind: option(kind).map(|kind| {
                let all = [Kind::Film, Kind::Music, Kind::Picture, Kind::Document];
                let mut all = all.into_iter().chain([Kind::Other]);
                known(all.find(|k| word(k) == kind))
            }),
            not_here: not_here == "1",
            order: match order {
                "name" => Order::Name,
                "size" => Order::Size,
                "date" => Order::Date,
                _ => panic!("an order: {order}"),
            },
            descending: down == "1",
        },
        limit: known(limit.parse().ok()),
    }
}

/// As Dart writes it.
fn word(of: &impl std::fmt::Debug) -> String {
    let word = format!("{of:?}");
    let (first, rest) = word.split_at(1);
    first.to_ascii_lowercase() + rest
}

/// The answer, and then what "all" ticks.
pub fn try_view(text: &str) -> String {
    let mut shares: Vec<Made> = Vec::new();
    let (mut uses, mut question) = (Uses::new(), None);
    for line in text.lines() {
        let words: Vec<_> = line.split('\t').collect();
        let (what, words) = known(words.split_first());
        match *what {
            "share" => shares.push(share(known(shares.len().try_into().ok()), words)),
            "seen" => known(shares.last_mut()).seen.push(file(words)),
            "now" => {
                let share = known(shares.last_mut());
                Arc::make_mut(&mut share.known.files).push(file(words));
            }
            "use" => uses.extend([used(words)]),
            "ask" => question = Some(asked(words)),
            _ => panic!("a line: {line}"),
        }
    }
    for made in &mut shares {
        let by_path = |a: &ListedFile, b: &ListedFile| a.file.path.cmp(&b.file.path);
        Arc::make_mut(&mut made.known.files).sort_by(by_path);
        made.seen.sort_by(by_path);
        if !made.first {
            let seen = std::mem::take(&mut made.seen);
            made.known.seen = Seen::Files(hash("seen"), Arc::new(seen));
        }
    }
    let listed: Vec<_> = shares
        .iter()
        .map(|made| Listed {
            key: &made.key,
            known: &made.known,
            own: made.own,
            person: &made.person,
            why: None,
        })
        .collect();
    let asked = known(question);
    let answer = known(answer(&listed, &uses, &asked, &|| true).ok());
    let picks = known(picks(&listed, &uses, &asked.question).ok());

    let name = |key: &ShareKey| String::from_utf8_lossy(&key.1).into_owned();
    let date = |date: Option<i64>| date.map_or(NONE.to_owned(), |date| date.to_string());
    let mut lines = vec![format!(
        "answer gone:{} files:{} bytes:{} canGet:{}",
        answer.gone, answer.files, answer.bytes, answer.can_get
    )];
    let kinds = answer.kinds.iter();
    lines.extend(kinds.map(|(kind, files)| format!("kind {} {files}", word(kind))));
    lines.extend(answer.folders.iter().map(|f| {
        format!(
            "folder {}/{} files:{} bytes:{} date:{} here:{} new:{} canGet:{} first:{}",
            name(&f.share),
            f.path,
            f.files,
            f.bytes,
            date(f.date_ms),
            f.here,
            f.new_files,
            f.can_get,
            f.first
        )
    }));
    lines.extend(answer.rows.iter().map(|row| {
        format!(
            "row {}/{} size:{} ready:{} date:{} newer:{} change:{} own:{} olderHere:{} use:{}",
            name(&row.share),
            row.file.path,
            row.file.size,
            row.file.hash.is_some(),
            date(row.file.date_ms),
            row.newer,
            row.change.as_ref().map_or(NONE.to_owned(), word),
            row.own,
            row.older_here,
            row.used
                .as_ref()
                .map_or(NONE.to_owned(), |(_, state)| word(state))
        )
    }));
    let missing = answer.missing.iter();
    lines.extend(missing.map(|(share, list, _)| format!("missing {} {}", name(share), word(list))));
    let lists = answer.lists.iter();
    lines.extend(lists.map(|(share, _)| format!("list {}", name(share))));
    let picks = picks.iter();
    lines.extend(picks.map(|pick| format!("pick {}/{}", name(&pick.key), pick.path)));
    lines.join("\n")
}
