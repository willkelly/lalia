use super::*;
use crate::network_log::{
    ProfileLock,
    database::{
        Live, Scope,
        copies::{Admission::*, DEFAULT_BYTES, PAGE, PAGE_BYTES},
    },
};
use std::{
    fs,
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
};

fn storage(path: &std::path::Path, view: &Roster) -> io::Result<Live> {
    let signer = key(43);
    let endpoint = key(23).verifying_key().to_bytes();
    let scope = Scope::member(view, endpoint, &signer)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    let lock = ProfileLock::acquire(path)?;
    for name in ["network.stream", "network.general.stream"] {
        let path = path.join(name);
        fs::write(&path, signer.verifying_key().to_bytes())?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let id = Live::prepare(&lock, &scope, view)?;
    let profile = serde_json::json!({"local_history":"sqlite","database_id":id});
    let profile_path = path.join("network.json");
    fs::write(&profile_path, profile.to_string())?;
    fs::set_permissions(profile_path, fs::Permissions::from_mode(0o600))?;
    Live::open(lock, &scope, view, id)
}

#[test]
fn disconnected_ends_survive_restart_and_only_the_owner_can_fill_a_hole() -> io::Result<()> {
    let (view, [code, ..]) = fixture();
    let dir = tempfile::tempdir()?;
    let db = storage(dir.path(), &view)?;
    let file = dir.path().join("profile.db");
    let before = fs::read(&file)?;
    let [alice, bob, sibling] = [21, 22, 24].map(|n| key(n).verifying_key().to_bytes());
    let writer = stream(&view, 1);
    let seal = |s, p| writer.seal_next(&key(41), &message(&view, s), p);
    let (first, a) = seal("first", None)?;
    let (second, b) = seal("second", Some(first))?;
    let (last, c) = seal("last", Some(second))?;
    let (fork, d) = seal("rival", Some(second))?;
    let mut store = db.copies(&key(43))?;
    for wrong in [bob, sibling, [0; 32]] {
        assert_eq!(store.deposit(&view, wrong, DEFAULT_BYTES, &a)?, Refused);
    }
    for bytes in [0, 1, a.len() as u64] {
        assert_eq!(store.deposit(&view, alice, bytes, &a)?, Full);
        assert_eq!(store.used(), 0);
    }
    assert_eq!(
        store.deposit(&view, alice, DEFAULT_BYTES, &a)?,
        Stored(first.address)
    );
    let used = store.used();
    assert!(used > a.len() as u64);
    assert_eq!(
        store.credit(&view, sibling, DEFAULT_BYTES),
        DEFAULT_BYTES / 2 - used
    );
    assert_eq!(store.deposit(&view, alice, 0, &a)?, Stored(first.address));
    assert_eq!(store.used(), used);
    assert_eq!(
        store.deposit(&view, alice, DEFAULT_BYTES, &c)?,
        Stored(last.address)
    );
    let reviewed = store.review();
    drop(store);
    let copies = dir.path().join("network.copies");
    let pending = copies.join(".pending");
    fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)?;
    let mut store = db.copies(&key(43))?;
    assert!(!pending.exists());
    assert_eq!(store.review(), reviewed);
    let mut ends = [first.address, last.address];
    ends.sort();
    assert_eq!(store.inventory(&view, sibling, None), ends);
    assert_eq!(store.inventory(&view, alice, Some(ends[0])), ends[1..]);
    assert_eq!(
        store.page(&view, sibling, last.address)?,
        std::slice::from_ref(&c)
    );
    assert!(store.inventory(&view, bob, None).is_empty());
    assert!(store.page(&view, bob, last.address)?.is_empty());
    assert_eq!(
        store.deposit(&view, alice, DEFAULT_BYTES, &b)?,
        Stored(second.address)
    );
    assert_eq!(
        store.deposit(&view, alice, DEFAULT_BYTES, &d)?,
        Stored(fork.address)
    );
    let mut ends = [last.address, fork.address];
    ends.sort();
    assert_eq!(store.inventory(&view, sibling, None), ends);
    let mut all = [first.address, second.address, last.address, fork.address];
    all.sort();
    assert_eq!(store.inventory(&view, alice, None), all);
    assert!(store.free(reviewed).is_err());
    let page = store.page(&view, sibling, last.address)?;
    assert_eq!(page, [c, b, a]);
    let keys = code.open_history(&view, grant(&view, 4).account)?;
    let mut expected = Some(last);
    for (wire, word) in page.iter().zip(["last", "second", "first"]) {
        let (post, _, parent) =
            range::Views::default().open(&view, wire, expected.unwrap(), &keys[0])?;
        assert_eq!(post.text(), word);
        assert!(post.local_wire().is_none());
        expected = parent;
    }
    assert!(expected.is_none());
    store.free(store.review())?;
    assert_eq!(store.used(), 0);
    assert_eq!(fs::read_dir(copies)?.count(), 0);
    assert_eq!(fs::read(file)?, before);
    Ok(())
}

#[test]
fn a_verified_removal_reclaims_only_that_accounts_bytes() -> io::Result<()> {
    let (view, _) = fixture();
    let dir = tempfile::tempdir()?;
    let db = storage(dir.path(), &view)?;
    let mut store = db.copies(&key(43))?;
    let [alice, bob] = [21, 22].map(|n| key(n).verifying_key().to_bytes());
    let mut text = message(&view, "synthetic private");
    let (sent, a) = stream(&view, 1).seal_next(&key(41), &text, None)?;
    text.origin = Origin::Remote;
    let (received, b) = stream(&view, 2).seal_next(&key(42), &text, None)?;
    store.deposit(&view, alice, DEFAULT_BYTES, &a)?;
    let used = store.used();
    store.deposit(&view, bob, DEFAULT_BYTES, &b)?;
    let later = view.remove(&key(1), grant(&view, 2).account, &[]).unwrap();
    assert!(store.page(&later, bob, received.address)?.is_empty());
    assert_eq!(store.deposit(&later, bob, DEFAULT_BYTES, &b)?, Refused);
    store.reconcile(&later)?;
    assert_eq!(store.used(), used);
    assert_eq!(store.page(&later, alice, sent.address)?, [a]);
    assert!(store.page(&view, bob, received.address)?.is_empty());
    drop(store);
    let copies = dir.path().join("network.copies");
    let pending = copies.join(".pending");
    symlink(dir.path().join("profile.db"), &pending)?;
    assert!(db.copies(&key(43)).is_err());
    assert!(pending.is_symlink());
    fs::remove_file(pending)?;
    let mut store = db.copies(&key(43))?;
    assert_eq!(
        store.deposit(&view, bob, DEFAULT_BYTES, &b)?,
        Stored(received.address)
    );
    let prior = store.review();
    drop(store);
    let file = copies.join(hex::encode(sent.address));
    let mut bytes = fs::read(&file)?;
    bytes[0] ^= 1;
    fs::write(&file, &bytes)?;
    let mut store = db.copies(&key(43))?;
    assert_eq!(store.unreadable(), 1);
    assert!(store.used() > used);
    assert!(store.inventory(&view, alice, None).is_empty());
    assert!(store.page(&view, alice, sent.address)?.is_empty());
    assert_eq!(store.page(&view, bob, received.address)?, [b]);
    assert!(store.free(prior).is_err());
    assert_eq!(fs::read(file)?, bytes);
    fs::write(copies.join(hex::encode(received.address)), b"torn")?;
    store.free(store.review())?;
    assert_eq!(store.used(), 0);
    assert_eq!(store.unreadable(), 0);
    assert_eq!(fs::read_dir(copies)?.count(), 0);
    db.checkpoint()
}

#[test]
fn range_pages_stop_at_either_bound() -> io::Result<()> {
    let (view, _) = fixture();
    let dir = tempfile::tempdir()?;
    let db = storage(dir.path(), &view)?;
    let mut store = db.copies(&key(43))?;
    let alice = key(21).verifying_key().to_bytes();
    for length in [10, 16_000] {
        let mut previous = None;
        let mut addresses = Vec::new();
        for i in 0..=PAGE {
            let text = message(&view, &format!("{i}{}", "x".repeat(length)));
            let (point, wire) = stream(&view, 1).seal_next(&key(41), &text, previous)?;
            assert_eq!(
                store.deposit(&view, alice, DEFAULT_BYTES, &wire)?,
                Stored(point.address)
            );
            previous = Some(point);
            addresses.push(point.address);
        }
        addresses.sort();
        let first = store.inventory(&view, alice, None);
        assert_eq!(first, addresses[..PAGE]);
        assert_eq!(
            store.inventory(&view, alice, first.last().copied()),
            addresses[PAGE..]
        );
        let page = store.page(&view, alice, previous.unwrap().address)?;
        let bytes = page.iter().map(|wire| wire.len() + 4).sum::<usize>();
        assert!(bytes <= PAGE_BYTES && page.len() <= PAGE);
        assert_eq!(page.len() == PAGE, length == 10);
        let next = range::Views::default()
            .verify(&view, page.last().unwrap())?
            .previous
            .unwrap();
        let rest = store.page(&view, alice, next.address)?;
        assert_eq!(rest.len() + page.len(), PAGE + 1);
        store.free(store.review())?;
    }
    Ok(())
}
