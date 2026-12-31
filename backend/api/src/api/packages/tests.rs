#[cfg(feature = "highlight-trial")]
use super::*;
#[cfg(feature = "highlight-trial")]
use hegel::{TestCase, generators as gs};

pub(super) fn fixture() -> Vec<u8> {
    let signed = include_bytes!("../../../../release/vectors/extension.txt");
    [signed.as_slice(), b"\0asm\x0d\0\x01\0"].concat()
}

#[cfg(feature = "highlight-trial")]
#[test]
fn installation_probes_share_two_seconds_and_stop_on_failure() {
    for fail_at in [47, 48, 49] {
        let mut calls = 0;
        let mut deadline = None;
        let before = Instant::now();
        let result = exercise(|text, _, _, until| {
            assert_eq!(*deadline.get_or_insert(until), until);
            calls += 1;
            if calls == fail_at {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(if text.contains("film") { 3 } else { 0 })
        });
        let start = deadline.unwrap() - Duration::from_secs(2);
        assert!((before..=Instant::now()).contains(&start));
        assert_eq!(calls, fail_at.min(48));
        assert_eq!(result.is_ok(), fail_at > 48);
    }
}

#[cfg(feature = "highlight-trial")]
#[test]
fn the_review_owns_the_original_bytes_and_the_library_is_exclusive() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("incoming");
    fs::write(&file, fixture()).unwrap();
    let review = Review::read(&file).unwrap();
    let pin = review.details().pin;
    let original = fixture();
    let size = u64::try_from(original.len()).unwrap();
    let hash = lalia_node::blake3_hash(&original);
    assert!(review.matches_file(size, &hash));
    assert!(!review.matches_file(size + 1, &hash));
    assert!(!review.matches_file(size, &pin));
    fs::write(&file, b"changed").unwrap();
    let dir = root.path().join("local");
    let mut library = Library::open(&dir).unwrap();
    assert_eq!(
        Library::open(&dir).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    library
        .publish(review, pin, None, |body| {
            assert_eq!(body, b"\0asm\x0d\0\x01\0");
            Ok(())
        })
        .unwrap();
    let installed = dir.join("filter-friends.lalia");
    assert_eq!(fs::read(&installed).unwrap(), fixture());
    fs::write(dir.join("filter-broken.lalia"), b"incomplete").unwrap();
    assert!(library.list().unwrap().any(|item| item.is_err()));
    library.remove("friends", pin).unwrap();
    assert!(!installed.exists());
    fs::write(&file, fixture()).unwrap();
    let expired = Review::read(&file).unwrap().with_post(|| false);
    let result = library.publish(expired, pin, None, |_| panic!("checked expired post"));
    assert!(result.is_err());
    let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let source = live.clone();
    let expiring = Review::read(&file)
        .unwrap()
        .with_post(move || source.load(std::sync::atomic::Ordering::Acquire));
    let result = library.publish(expiring, pin, None, |_| {
        live.store(false, std::sync::atomic::Ordering::Release);
        Ok(())
    });
    assert!(
        result.is_err() && !installed.exists(),
        "published after revocation"
    );
    // A concurrent spawn may briefly hold a duplicate until exec. It
    // must not extend the lifetime of the application's library lock.
    #[cfg(unix)]
    {
        let inherited = library.lock.try_clone().unwrap();
        drop(library);
        assert!(Library::open(&dir).is_ok(), "inherited library lock");
        drop(inherited);
    }
}

/// Exercise the library without running a component. The independent
/// model keeps just presence. A rejected operation must preserve all bytes.
#[cfg(feature = "highlight-trial")]
#[hegel::test(test_cases = 32)]
fn installed_bytes_follow_confirmed_actions(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("incoming");
    let original = fixture();
    fs::write(&file, &original).unwrap();
    let dir = root.path().join("local");
    let slot = dir.join("filter-friends.lalia");
    let pin = Review::read(&file).unwrap().details().pin;
    let mut present = false;
    let actions = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(8))
            .min_size(1)
            .max_size(24),
    );
    for action in actions {
        let mut library = Library::open(&dir).unwrap();
        let result = match action {
            0..=4 => {
                let review = Review::read(&file).unwrap();
                let new = if action == 2 { [0; 32] } else { pin };
                let old = match action {
                    1 => Some(pin),
                    3 => Some([0; 32]),
                    4 if present => Some(pin),
                    _ => None,
                };
                library.publish(review, new, old, |_| {
                    if action == 4 {
                        Err(io::Error::other("failed check"))
                    } else {
                        Ok(())
                    }
                })
            }
            5 => library.remove("friends", pin),
            6 => library.remove("friends", [0; 32]),
            7 => library.remove("other", pin),
            _ => {
                let items = library
                    .list()
                    .unwrap()
                    .collect::<io::Result<Vec<_>>>()
                    .unwrap();
                assert_eq!(items.len(), usize::from(present));
                assert_eq!(library.status().unwrap().slots.len(), usize::from(present));
                continue;
            }
        };
        let accepted = match action {
            0 => !present,
            1 | 5 => present,
            _ => false,
        };
        assert_eq!(
            result.is_ok(),
            accepted,
            "action {action}, present {present}"
        );
        if accepted {
            present = action != 5;
        }
        assert_eq!(slot.try_exists().unwrap(), present);
        if present {
            assert_eq!(fs::read(&slot).unwrap(), original);
        }
    }
}
