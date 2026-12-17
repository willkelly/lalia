use super::open_legacy_repairing as open;
use super::*;
use hegel::{TestCase, generators as gs};
use lalia_core::signed::SigningKey;
use std::fs;

const GENESIS: Id = [2; 32];

fn device() -> seal::Key {
    seal::Key::command_history(&SigningKey::from_bytes(&[1; 32]))
}

fn restart(dir: &Path) -> State {
    open(dir, &device(), GENESIS).map_or(State::Unavailable, |(cache, _)| State::Ready(cache))
}

#[hegel::test(test_cases = 24)]
fn interleaved_appends_restarts_and_damage_match_the_last_thousand(tc: TestCase) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let device = device();
    let mut expected: Vec<(String, Option<String>)> = Vec::new();
    let mut journal = Journal::default();
    // Begin near eviction without fsyncing a thousand individual commands.
    let n = tc.draw(gs::integers::<usize>().min_value(997).max_value(1005));
    for i in 0..n {
        let text = format!("/me {i}");
        journal.append((&text, None));
        expected.push((text, None));
    }
    Cache {
        journal,
        ..Cache::default()
    }
    .save(dir, &device, GENESIS)
    .unwrap();
    let mut state = restart(dir);
    let mut damaged = None;
    let ops = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(13))
            .min_size(5)
            .max_size(25),
    );
    for op in ops.into_iter().chain([6, 8, 1, 6]) {
        match op {
            6 | 7 => {
                state = restart(dir);
                if let Some(bytes) = damaged.take() {
                    assert!(!path.exists());
                    assert_eq!(fs::read(dir.join(BACKUP)).unwrap(), bytes);
                    expected.clear();
                }
            }
            8 if path.exists() => {
                // Change the authenticated bytes in place without changing length.
                let mut bytes = fs::read(&path).unwrap();
                bytes[1] ^= 1;
                if damaged.is_none() {
                    fs::write(&path, &bytes).unwrap();
                    damaged = Some(bytes);
                }
            }
            9 => {
                // Explicit user reset while closed.
                if path.exists() {
                    fs::remove_file(&path).unwrap();
                }
                expected.clear();
                damaged = None;
                state = restart(dir);
                state
                    .remember(dir, &device, GENESIS, ("/help", None))
                    .unwrap();
                expected.push(("/help".into(), None));
            }
            10..=12 if damaged.is_none() && path.exists() => {
                // Simulate a crash after starting another append, never
                // charging a torn entry against the model's retained list.
                let prefix = fs::read(&path).unwrap();
                state
                    .remember(dir, &device, GENESIS, ("/me torn", None))
                    .unwrap();
                let mut bytes = fs::read(&path).unwrap();
                if bytes.starts_with(&prefix) {
                    match op {
                        10 => bytes.truncate(prefix.len() + 2),
                        11 => bytes[prefix.len()..].fill(0),
                        _ => *bytes.last_mut().unwrap() ^= 1,
                    }
                } else {
                    // Crash before publishing a staged replacement.
                    bytes = prefix;
                }
                fs::write(&path, bytes).unwrap();
                state = restart(dir);
            }
            13 if damaged.is_none() => {
                let (_, stray) = stage(dir, b"unpublished").unwrap().keep().unwrap();
                state = restart(dir);
                assert!(!stray.exists());
            }
            _ => {
                let text = if op < 4 { "/query Zoë" } else { "/help" };
                let target = (op < 4).then(|| format!("@{:064x}", op % 2));
                let entry = (text, target.as_deref());
                let duplicate = expected
                    .last()
                    .is_some_and(|last| (last.0.as_str(), last.1.as_deref()) == entry);
                let result = state.remember(dir, &device, GENESIS, entry);
                if damaged.is_none() {
                    result.unwrap();
                    expected.push((text.into(), target));
                    expected.dedup();
                } else if !duplicate {
                    assert!(result.is_err());
                }
            }
        }
        if let Some(bytes) = &damaged {
            assert_eq!(&fs::read(&path).unwrap(), bytes);
        } else {
            let State::Ready(cache) = &state else {
                panic!("lost journal")
            };
            let last = &expected[expected.len().saturating_sub(1000)..];
            assert!(
                cache
                    .journal
                    .entries()
                    .eq(last.iter().map(|(text, id)| (text.as_str(), id.as_deref())))
            );
        }
    }
    assert!(matches!(state, State::Ready(_)));
}

#[test]
fn preserve_extensions_and_hidden_rows_but_refuse_critical_data() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let device = device();
    let extension = ("future".to_string(), vec![0, 255, 3]);
    let mut known = fields(("/help", None));
    known.insert(extension.0.clone(), extension.1.clone());
    let mut bad = fields(("/msg Sam secret", Some("@sam")));
    bad.remove("target");
    let original = Journal {
        extensions: Fields::from([extension]),
        rows: vec![known, bad],
        hidden: 1,
    };
    let mut initial = Cache {
        journal: original,
        ..Cache::default()
    };
    initial.save(dir, &device, GENESIS).unwrap();
    let mut state = restart(dir);
    state
        .remember(dir, &device, GENESIS, ("/me waves", None))
        .unwrap();
    let mut saved = open(dir, &device, GENESIS).unwrap().0.journal;
    assert_eq!(saved.extensions, initial.journal.extensions);
    assert_eq!(saved.rows[..2], initial.journal.rows);
    assert_eq!(
        saved.entries().collect::<Vec<_>>(),
        [("/help", None), ("/me waves", None)]
    );
    saved.rows[1].insert("requires".into(), vec![1]);
    assert!(Journal::decode(&saved.encode().unwrap()).is_err());
    saved.rows.pop();
    saved.rows.pop();
    saved.extensions.insert("requires".into(), vec![2]);
    assert!(Journal::decode(&saved.encode().unwrap()).is_err());
}

#[test]
fn migrate_legacy_only_after_authentication_and_complete_decode() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let device = device();
    let mut data = postcard::to_stdvec(&vec![("/me secret", None::<String>)]).unwrap();
    let bytes = device.seal_direct(GENESIS, &data).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert!(
        seal::Key::direct(&SigningKey::from_bytes(&[1; 32]))
            .open_direct(GENESIS, &bytes)
            .is_err()
    );
    assert!(
        decode(
            &seal::Key::command_history(&SigningKey::from_bytes(&[3; 32])),
            GENESIS,
            &bytes
        )
        .is_err()
    );
    assert!(decode(&device, [4; 32], &bytes).is_err());
    let mut state = restart(dir);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    state
        .remember(dir, &device, GENESIS, ("/help", None))
        .unwrap();
    assert_eq!(
        open(dir, &device, GENESIS)
            .unwrap()
            .0
            .journal
            .entries()
            .collect::<Vec<_>>(),
        [("/me secret", None), ("/help", None)]
    );
    data.push(1);
    let unsupported = device.seal_direct(GENESIS, &data).unwrap();
    fs::write(&path, &unsupported).unwrap();
    assert!(open(dir, &device, GENESIS).is_err());
    assert!(
        state
            .remember(dir, &device, GENESIS, ("/nick Sam", None))
            .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), unsupported);
    assert!(!dir.join(BACKUP).exists());
}

#[test]
fn appends_are_chained_and_compaction_keeps_the_newest_thousand() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let device = device();
    let larger = Journal {
        rows: (0..2000)
            .map(|i| fields((&format!("/me {i}"), None)))
            .collect(),
        ..Journal::default()
    };
    fs::write(
        &path,
        device
            .seal_direct(GENESIS, &larger.encode().unwrap())
            .unwrap(),
    )
    .unwrap();
    let mut state = restart(dir);
    for i in 2000..=2000 + COMPACT_AFTER + 1 {
        state
            .remember(dir, &device, GENESIS, (&format!("/me {i}"), None))
            .unwrap();
        if i == 2000 {
            let base = fs::read(&path).unwrap();
            let mut next = restart(dir);
            next.remember(dir, &device, GENESIS, ("/me next", None))
                .unwrap();
            let middle = fs::read(&path).unwrap();
            assert!(middle.starts_with(&base));
            next.remember(dir, &device, GENESIS, ("/me last", None))
                .unwrap();
            let all = fs::read(&path).unwrap();
            let deleted = [&base[..], &all[middle.len()..]].concat();
            assert!(decode(&device, GENESIS, &deleted).is_err());
            assert!(decode(&device, GENESIS, &all[..all.len() - 1]).is_err());
            fs::write(&path, base).unwrap();
            state = restart(dir);
        }
    }
    let (cache, recovered) = open(dir, &device, GENESIS).unwrap();
    assert!(recovered.is_none());
    assert_eq!(cache.journal.entries().count(), LIMIT);
    assert_eq!(
        cache.journal.entries().next().unwrap().0,
        format!("/me {}", 1002 + COMPACT_AFTER)
    );
    assert_eq!(
        cache.journal.entries().next_back().unwrap().0,
        format!("/me {}", 2001 + COMPACT_AFTER)
    );
}

#[test]
fn a_foreign_file_appearing_before_first_write_disables_saving_until_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut state = restart(dir);
    let path = dir.join(FILE);
    fs::write(&path, b"foreign").unwrap();
    let entry = ("/help", None);
    assert!(state.remember(dir, &device(), GENESIS, entry).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"foreign");
    fs::remove_file(&path).unwrap();
    assert!(state.remember(dir, &device(), GENESIS, entry).is_err());
    assert!(!path.exists());
    restart(dir)
        .remember(dir, &device(), GENESIS, entry)
        .unwrap();
}

#[hegel::test(test_cases = 32)]
fn torn_append_preserves_every_prior_command_and_the_next_save(tc: TestCase) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let device = device();
    let mut state = restart(dir);
    for text in ["/help", "/me first", "/me second"] {
        state.remember(dir, &device, GENESIS, (text, None)).unwrap();
    }
    let prefix = fs::read(&path).unwrap();
    state
        .remember(dir, &device, GENESIS, ("/me interrupted", None))
        .unwrap();
    let mut bytes = fs::read(&path).unwrap();
    let cut = tc.draw(
        gs::integers::<usize>()
            .min_value(prefix.len())
            .max_value(bytes.len() - 1),
    );
    if tc.draw(gs::booleans()) {
        bytes.truncate(cut);
    } else if cut < prefix.len() + 4 {
        bytes[prefix.len()..].fill(0);
    } else {
        let last = *bytes.last().unwrap();
        bytes[cut..].fill(0);
        // Change at least one authenticated byte even if the tag ended in zero.
        *bytes.last_mut().unwrap() = last ^ 1;
    }
    fs::write(&path, &bytes).unwrap();
    let (mut cache, warning) = open(dir, &device, GENESIS).unwrap();
    assert_eq!(warning, (bytes.len() > prefix.len()).then_some(TORN));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    cache.journal.append(("/me after", None));
    cache.save(dir, &device, GENESIS).unwrap();
    let (cache, warning) = open(dir, &device, GENESIS).unwrap();
    assert!(warning.is_none());
    assert!(cache.journal.entries().map(|e| e.0).eq([
        "/help",
        "/me first",
        "/me second",
        "/me after"
    ]));
    if bytes.len() > prefix.len() {
        assert_eq!(fs::read(dir.join(BACKUP)).unwrap(), bytes);
    }
}

#[test]
fn damaged_interior_length_cannot_destroy_later_frames_on_compaction() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let mut state = restart(dir);
    let remember =
        |s: &mut State, text: &str| s.remember(dir, &device(), GENESIS, (text, None)).unwrap();
    remember(&mut state, "/help");
    let offset = fs::read(&path).unwrap().len();
    remember(&mut state, "/me middle");
    remember(&mut state, "/me later");
    let mut bytes = fs::read(&path).unwrap();
    bytes[offset] ^= 0x40;
    fs::write(&path, &bytes).unwrap();
    let mut state = restart(dir);
    remember(&mut state, "/me new");
    assert_eq!(fs::read(dir.join(BACKUP)).unwrap(), bytes);
    let (cache, warning) = open(dir, &device(), GENESIS).unwrap();
    assert!(warning.is_none());
    assert!(
        cache
            .journal
            .entries()
            .map(|e| e.0)
            .eq(["/help", "/me new"])
    );
}

#[test]
fn future_appends_survive_compaction_or_disable_writes_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let device = device();
    let mut cache = Cache::default();
    cache.journal.append(("/help", None));
    cache.save(dir, &device, GENESIS).unwrap();
    let base = fs::read(&path).unwrap();
    let mut extra = Journal {
        extensions: Fields::from([("future".into(), vec![7])]),
        rows: vec![fields(("/me first", None)), fields(("/me second", None))],
        ..Journal::default()
    };
    let write = |frame: &Journal| {
        let sealed = device
            .seal_local_frame(
                GENESIS,
                cache.tail.unwrap().previous,
                &frame.encode().unwrap(),
            )
            .unwrap();
        let mut bytes = base.clone();
        bytes.extend(u32::try_from(sealed.len()).unwrap().to_be_bytes());
        bytes.extend(sealed);
        fs::write(&path, &bytes).unwrap();
        bytes
    };
    write(&extra);
    let (mut restored, _) = open(dir, &device, GENESIS).unwrap();
    restored.tail = None;
    restored.save(dir, &device, GENESIS).unwrap();
    let saved = open(dir, &device, GENESIS).unwrap().0.journal;
    assert_eq!(saved.extensions, extra.extensions);
    assert_eq!(saved.rows[1..], extra.rows);
    extra.rows[1].insert("requires".into(), vec![1]);
    let newer = write(&extra);
    assert!(matches!(restart(dir), State::Unavailable));
    assert_eq!(fs::read(&path).unwrap(), newer);
    assert!(!dir.join(BACKUP).exists());
}
