//! A process that is killed in the middle of a write to its store loses
//! nothing that it confirmed, and the store goes on from there.
#[path = "../../test_common/store.rs"]
#[allow(dead_code)]
mod store;
#[path = "../../test_common.rs"]
mod test_common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use lalia_core::{CoreConfig, CoreStore};
use lalia_node::{AcceptedInput, ChatFeature, WindowRow, builtin_features};
use lalia_proto::chat::{AuthorId, ChatPayload};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use test_common::{seed_aud, seed_dev, seed_event, seed_member};

const STORE: &str = "LALIA_TEST_KILLED_WRITER";
const KILLS: u64 = 40;

fn open(path: &Path) -> CoreStore {
    let mut store = store::open(CoreConfig::persistent(path, builtin_features()));
    if !store.is_readable(seed_aud(1)).unwrap() {
        store::grant(&mut store, 1, &[seed_aud(1)]);
    }
    store
}

fn count(store: &CoreStore) -> u64 {
    store.max_nr().unwrap().try_into().unwrap()
}

/// Own posts and posts of the other device in turn, of very different sizes.
fn write(store: &mut CoreStore, n: u64) {
    let d = if n.is_multiple_of(2) { 1 } else { 2 };
    let at = i64::try_from(n).unwrap();
    let payload = encode(&ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: at,
        text: text(n),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: None,
    })
    .unwrap();
    let input = AcceptedInput {
        chat: seed_aud(1),
        device: seed_dev(d),
        event_id: seed_event(n),
        author: AuthorId::Member(seed_member(d)),
        signed_time_ms: None,
        payload,
    };
    let entry = store::stage(
        input.chat,
        input.device,
        input.event_id,
        FeatureLabel::Chat,
        &input.payload,
        n,
    )
    .unwrap();
    store::receive(store, input, entry);
}

fn text(n: u64) -> String {
    format!("{n} ").repeat(usize::try_from(n * 37 % 3_000).unwrap() + 1)
}

/// Not a test of its own: the process that the other test starts and kills.
#[test]
fn writer_process() {
    let Some(path) = std::env::var_os(STORE) else {
        return;
    };
    let mut store = open(Path::new(&path));
    let mut out = std::io::stdout().lock();
    loop {
        let n = count(&store) + 1;
        write(&mut store, n);
        writeln!(out, "saved {n}").unwrap();
        out.flush().unwrap();
    }
}

#[test]
fn a_killed_process_loses_nothing_it_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("killed.sqlite");
    let mut total = 0;
    let mut unconfirmed = 0;
    for round in 0..KILLS {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["writer_process", "--exact", "--nocapture"])
            .env(STORE, &path)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let saved = |line: std::io::Result<String>| {
            let line = line.unwrap();
            let (_, n) = line.split_once("saved ")?;
            n.parse::<u64>().ok()
        };
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = lines.by_ref().filter_map(saved).nth((round % 7) as usize);
        child.kill().unwrap();
        child.wait().unwrap();
        // It may have confirmed more before the signal arrived.
        let confirmed = lines.filter_map(saved).last().or(first).unwrap();
        assert!(confirmed > total, "the store did not go on");

        let mut store = open(&path);
        total = count(&store);
        assert!(
            (confirmed..=confirmed + 1).contains(&total),
            "confirmed {confirmed}, saved {total}"
        );
        unconfirmed += total - confirmed;
        check(&store, total);
        if round % 10 == 9 {
            store::rebuild(&mut store, seed_aud(1)).unwrap();
            check(&store, total);
        }
    }
    eprintln!("{KILLS} kills, {total} posts, {unconfirmed} saved but not confirmed");
}

/// The newest page shows the last posts, whole and in order.
fn check(store: &CoreStore, total: u64) {
    let page = store.window::<ChatFeature>(seed_aud(1), None, 50).unwrap();
    let shown: Vec<_> = page
        .rows
        .into_iter()
        .map(|row| match row {
            WindowRow::Item { view, .. } => view.text.unwrap(),
            damaged => panic!("{damaged:?}"),
        })
        .collect();
    let first = total.saturating_sub(49).max(1);
    assert_eq!(shown, (first..=total).map(text).collect::<Vec<_>>());
}
