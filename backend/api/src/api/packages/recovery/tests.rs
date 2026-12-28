use super::super::{dialog::Dialog, tests::fixture};
use super::*;
use hegel::{TestCase, generators as gs};
use std::fs;

#[test]
fn status_distinguishes_damage_from_installed_and_unavailable_slots() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let mut dialog = Dialog::open(&dir).unwrap();
    let valid = dir.join("filter-friends.lalia");
    let wrong = dir.join("filter-other.lalia");
    fs::write(&wrong, fixture()).unwrap();
    fs::write(&valid, fixture()).unwrap();
    fs::File::create(dir.join("filter-large.lalia"))
        .unwrap()
        .set_len(u64::try_from(lalia_release::package::MAX_LEN).unwrap() + 1)
        .unwrap();
    fs::write(dir.join("filter-broken.lalia"), b"bad").unwrap();
    fs::write(dir.join("filter-!.lalia"), b"bad").unwrap();

    let status = dialog.status().unwrap();
    assert!(status.unexpected, "malformed slot name went unnoticed");
    assert!(!status.more, "short listing reported truncation");
    assert!(
        matches!(
            status.slots.as_slice(),
            [
                Slot::Damaged { name: broken, reason: Damage::Invalid },
                Slot::Installed(details),
                Slot::Damaged { name: large, reason: Damage::TooLarge },
                Slot::Damaged { name: other, reason: Damage::WrongSlot },
            ] if broken == "broken" && details.name == "friends"
                && large == "large" && other == "other"
        ),
        "expected sorted slots with damage attributed to the filename"
    );
    for name in ["friends", "!", "missing"] {
        assert!(dialog.damaged_removal(name).is_err(), "offered {name}");
    }
    let button = dialog.damaged_removal("other").unwrap();
    assert_eq!(button.name, "other", "used the misplaced package's name");
    assert_eq!(button.reason, Damage::WrongSlot);
    dialog.confirm_damaged(&button).unwrap();
    assert!(!wrong.try_exists().unwrap(), "misplaced package survived");
    assert_eq!(fs::read(&valid).unwrap(), fixture(), "changed valid slot");

    // A regular file can have another name. Removing the slot must leave
    // the other name and all its bytes intact.
    let outside = root.path().join("other-name");
    fs::write(&outside, b"damaged").unwrap();
    fs::hard_link(&outside, &wrong).unwrap();
    let button = dialog.damaged_removal("other").unwrap();
    dialog.confirm_damaged(&button).unwrap();
    assert!(!wrong.try_exists().unwrap());
    assert_eq!(fs::read(&outside).unwrap(), b"damaged");

    #[cfg(unix)]
    {
        let target = root.path().join("outside");
        fs::write(&target, b"bad").unwrap();
        fs::write(&wrong, b"bad").unwrap();
        let button = dialog.damaged_removal("other").unwrap();
        fs::remove_file(&wrong).unwrap();
        std::os::unix::fs::symlink(&target, &wrong).unwrap();
        assert!(dialog.confirm_damaged(&button).is_err(), "accepted link");
        assert!(
            matches!(dialog.status().unwrap().slots.last(), Some(Slot::Unavailable(name)) if name == "other"),
            "link should be unavailable"
        );
        assert!(dialog.damaged_removal("other").is_err(), "offered link");
        assert!(wrong.is_symlink(), "removed link");
        assert_eq!(fs::read(target).unwrap(), b"bad", "changed link target");
    }
}

#[cfg(feature = "highlight-trial")]
#[test]
fn listing_counts_every_entry_except_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let mut library = Library::open(&dir).unwrap();
    for i in 0..33 {
        fs::write(dir.join(format!("filter-item{i}.lalia")), b"bad").unwrap();
        if i == 30 {
            library.require_space().unwrap();
        }
        if i >= 31 {
            let status = library.status().unwrap();
            assert_eq!(status.slots.len(), 32, "listing with {} slots", i + 1);
            assert_eq!(status.more, i == 32, "wrong truncation boundary");
            assert!(!status.unexpected, "counted lock as unexpected");
        }
    }
    assert_ne!(
        library.entry("missing").unwrap_err().kind(),
        io::ErrorKind::NotFound,
        "truncated lookup reported absence"
    );
    fs::remove_file(dir.join("filter-item32.lalia")).unwrap();
    let file = root.path().join("incoming");
    fs::write(&file, fixture()).unwrap();
    let review = super::super::Review::read(&file).unwrap();
    let pin = review.details().pin;
    assert!(
        library.publish(review, pin, None, |_| Ok(())).is_err(),
        "installed past listing limit"
    );
    fs::write(dir.join("filter-item32.lalia"), b"bad").unwrap();
    for i in 0..33 {
        fs::remove_file(dir.join(format!("filter-item{i}.lalia"))).unwrap();
        fs::write(dir.join(format!("filter-!{i}.lalia")), b"bad").unwrap();
    }
    let status = library.status().unwrap();
    assert!(status.more, "malformed entries bypassed the listing limit");
    assert!(
        status.unexpected && status.slots.is_empty(),
        "invalid slots"
    );
}

/// Keep old buttons across selections and dismissal. Only a matching
/// selection consumes the pending review, even when its recheck fails.
#[hegel::test(test_cases = 32)]
fn only_the_current_button_can_remove_the_reviewed_damage(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let mut dialog = Dialog::open(&dir).unwrap();
    let slot = dir.join("filter-friends.lalia");
    let neighbor = dir.join("filter-other.lalia");
    fs::write(&neighbor, b"bad").unwrap();
    let mut buttons = Vec::new();
    let mut pending = None;
    let actions = tc.draw(gs::vecs(gs::integers::<u8>().max_value(9)).max_size(24));
    // Replay after recreation, failed rechecks, tampering, failed ordinary
    // selection, cancellation, dismissal and an identical second review.
    let edges = [
        0, 1, 1, 0, 2, 1, 0, 3, 1, 0, 4, 1, 0, 5, 1, 0, 6, 1, 0, 7, 1, 0, 8, 1, 0, 8, 0, 9, 1, 0,
        0, 9, 1,
    ];
    for action in edges.into_iter().chain(actions) {
        match action {
            0 => {
                fs::write(&slot, b"bad").unwrap();
                let button = dialog.damaged_removal("friends").unwrap();
                assert_eq!(button.name, "friends", "reviewed another slot");
                assert_eq!(button.reason, Damage::Invalid);
                assert_eq!(fs::read(&slot).unwrap(), b"bad", "selection changed slot");
                pending = Some(buttons.len());
                buttons.push(button);
            }
            6 => {
                assert!(dialog.removal("missing").is_err(), "selected absent slot");
                pending = None;
            }
            7 => {
                dialog.begin();
                pending = None;
            }
            8 => {
                drop(dialog);
                dialog = Dialog::open(&dir).unwrap();
                pending = None;
            }
            _ => {
                let index = buttons
                    .len()
                    .saturating_sub(if action == 9 { 2 } else { 1 });
                let mut button = buttons[index].clone();
                let bytes = match action {
                    2 => b"sad".to_vec(),
                    3 => fixture(),
                    _ => b"bad".to_vec(),
                };
                if !slot.try_exists().unwrap() || fs::read(&slot).unwrap() != bytes {
                    fs::write(&slot, &bytes).unwrap();
                }
                match action {
                    4 => button.name = "other".into(),
                    5 => button.reason = Damage::WrongSlot,
                    _ => {}
                }
                let current = pending.take_if(|i| *i == index).is_some();
                let accepted = current && matches!(action, 1 | 9);
                assert_eq!(
                    dialog.confirm_damaged(&button).is_ok(),
                    accepted,
                    "button {index}, action {action}, current {current}"
                );
                if accepted {
                    assert!(!slot.try_exists().unwrap(), "confirmed damage survived");
                } else {
                    assert_eq!(fs::read(&slot).unwrap(), bytes, "changed rejected slot");
                }
            }
        }
        assert_eq!(fs::read(&neighbor).unwrap(), b"bad", "changed neighbor");
    }
}
