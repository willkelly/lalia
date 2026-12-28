#![cfg(feature = "highlight-trial")]

use super::*;
use hegel::{TestCase, generators as gs};
use std::fs;

fn fixture() -> Vec<u8> {
    let signed = include_bytes!("../../../../../release/vectors/friends.txt");
    let component = include_bytes!("../../../../../../experiments/highlights/friends.wat");
    [signed.as_slice(), component.as_slice()].concat()
}

// Only one real signed example exists. Add synthetic siblings to its
// in-memory selection and record stops without starting any workers.
#[hegel::test(test_cases = 24)]
fn changes_remove_only_the_confirmed_slot(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let mut dialog = Dialog::open(&dir).unwrap();
    fs::write(dir.join("filter-friends.lalia"), fixture()).unwrap();
    let chat = AudienceId::from_bytes([1; 32]);
    let authority = || {
        Ok(Authority {
            roster: [1; 32],
            current: Arc::new(|| true),
        })
    };
    let access = |_| authority();
    let single = dialog.permission(chat, &["friends"], authority).unwrap();
    dialog.approve(&single, access).unwrap();
    let names = ["first", "second", "third", "friends"];
    let grant = dialog.approval.as_mut().unwrap();
    grant.copies = names
        .map(|name| Details {
            name: name.into(),
            ..single.copies[0].clone()
        })
        .into();
    let old = grant.clone();
    let (send, stops) = std::sync::mpsc::channel();
    let warming = tc.draw(gs::booleans());
    dialog.running = Some(Activation {
        names: names.map(String::from).into(),
        stop: Box::new(move |index| {
            let _sent = send.send(index);
            !warming && index.is_some()
        }),
    });
    let mut order = vec![0, 1, 2];
    if tc.draw(gs::booleans()) {
        order.reverse();
    }
    for (step, index) in order.into_iter().enumerate() {
        let name = names[index];
        let path = dir.join(format!("filter-{name}.lalia"));
        fs::write(&path, b"bad").unwrap();
        let remove = dialog.damaged_removal(name).unwrap();
        let failed = tc.draw(gs::booleans());
        if failed {
            fs::write(&path, b"changed").unwrap();
        }
        let before = dialog.approval.clone().unwrap();
        assert_eq!(dialog.confirm_damaged(&remove).is_err(), failed);
        let after = dialog.approval.as_ref().expect("unrelated grant lost");
        assert!(
            !Arc::ptr_eq(&before.selection, &after.selection),
            "old start"
        );
        let mut expected = before.copies;
        expected.retain(|d| d.name != name);
        assert_eq!(after.copies, expected, "remaining order");
        if !warming || step == 0 {
            assert_eq!(stops.try_recv().ok(), Some(Some(index)), "original worker");
        }
        assert!(stops.try_recv().is_err(), "stopped again");
        dialog.failed(&old);
        assert!(dialog.approval.is_some(), "obsolete prewarm failure");
    }
    let remaining = dialog.approved(access).unwrap().unwrap();
    assert_eq!(remaining.copies, single.copies);
    assert!(dialog.enable(&single, access, |_| false).is_err());
    assert_eq!(
        dialog.enable(&remaining, access, |_| false).is_ok(),
        warming,
        "fresh start only after cancelled startup"
    );
    dialog.revoke();
    if !warming {
        assert_eq!(stops.try_recv().ok(), Some(None), "lost remaining run");
    }
}

#[hegel::test(test_cases = 16)]
fn approval_requires_the_same_decision_copies_and_authority(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let source = root.path().join("incoming");
    let mut dialog = Dialog::open(&dir).unwrap();
    let bytes = fixture();
    let slot = dir.join("filter-friends.lalia");
    fs::write(&slot, &bytes).unwrap();
    fs::write(&source, &bytes).unwrap();

    let chat = AudienceId::from_bytes([1; 32]);
    let epoch = Arc::new(AtomicUsize::new(tc.draw(gs::integers::<usize>())));
    let authority = || {
        let epoch = epoch.clone();
        let seen = epoch.load(Ordering::Acquire);
        Authority {
            roster: [1; 32],
            current: Arc::new(move || epoch.load(Ordering::Acquire) == seen),
        }
    };
    let index = tc.draw(gs::integers::<usize>().max_value(31));
    let access = |_| Ok(authority());
    let request = |d: &mut Dialog| {
        d.permission(chat, &["friends"], || Ok(authority()))
            .unwrap()
    };
    let absent = |d: &mut Dialog| d.approved(access).unwrap().is_none();
    let grant = |d: &mut Dialog| {
        let button = request(d);
        d.approve(&button, access).unwrap();
        let active = d.approved(access).unwrap().expect("fresh approval");
        assert_eq!(active.chat, chat, "approved chat");
        assert_eq!(active.copies, button.copies, "approved copies");
    };

    grant(&mut dialog);
    let stale = request(&mut dialog);
    assert!(absent(&mut dialog), "new request retained approval");
    let current = request(&mut dialog);
    assert!(
        dialog.approve(&stale, access).is_err(),
        "stale confirmation"
    );
    dialog.approve(&current, access).unwrap();
    dialog.revoke();
    assert!(absent(&mut dialog), "explicit revocation");

    let mut changed = request(&mut dialog);
    changed.chat = AudienceId::from_bytes([2; 32]);
    assert!(dialog.approve(&changed, access).is_err(), "modified chat");
    assert!(absent(&mut dialog), "modified chat granted access");
    let mut changed = request(&mut dialog);
    changed.copies[0].pin[index] ^= 1;
    assert!(dialog.approve(&changed, access).is_err(), "modified pin");
    assert!(absent(&mut dialog), "modified pin granted access");

    // A valid signed package can still be outside the executable trial.
    let current = request(&mut dialog);
    fs::write(&slot, super::super::tests::fixture()).unwrap();
    assert!(dialog.approve(&current, access).is_err(), "changed copy");
    assert!(
        dialog
            .permission(chat, &["friends"], || Ok(authority()))
            .is_err(),
        "unreviewed component"
    );
    fs::write(&slot, &bytes).unwrap();
    assert!(absent(&mut dialog));

    let mut roster = authority();
    roster.roster[index] ^= 1;
    let button = request(&mut dialog);
    assert!(
        dialog.approve(&button, |_| Ok(roster.clone())).is_err(),
        "changed roster at confirmation"
    );
    grant(&mut dialog);
    assert!(
        dialog.approved(|_| Ok(roster)).is_err(),
        "changed roster at use"
    );
    assert!(absent(&mut dialog), "restored roster revived approval");
    let button = request(&mut dialog);
    epoch.fetch_add(1, Ordering::Release);
    assert!(
        dialog.approve(&button, access).is_err(),
        "restored access at confirmation"
    );
    grant(&mut dialog);
    epoch.fetch_add(1, Ordering::Release);
    assert!(dialog.approved(access).is_err(), "restored access at use");
    assert!(absent(&mut dialog), "restored access revived approval");
    grant(&mut dialog);
    let expired = dialog.approved(|_| Err(io::Error::other("expired")));
    assert!(expired.is_err(), "expired access");
    assert!(absent(&mut dialog), "expired access revived approval");

    let inspect = |d: &mut Dialog| {
        let selection = d.begin();
        d.inspected(selection, Review::read(&source).unwrap(), || Ok(None))
            .unwrap()
    };
    grant(&mut dialog);
    let selection = dialog.begin();
    let available = Arc::new(AtomicUsize::new(1));
    let saved = available.clone();
    let incoming = Review::read(&source)
        .unwrap()
        .with_post(move || saved.load(Ordering::Acquire) == 1);
    let expired = dialog.inspected(selection, incoming, || Ok(None)).unwrap();
    available.store(0, Ordering::Release);
    assert!(dialog.apply(&expired, |_| Ok(())).is_err());
    assert!(!absent(&mut dialog), "expired post stopped comparison");
    let update = inspect(&mut dialog);
    dialog.apply(&update, |_| Ok(())).unwrap();
    assert!(absent(&mut dialog), "identical update retained approval");

    grant(&mut dialog);
    let removal = dialog.removal("friends").unwrap();
    dialog.apply(&removal, |_| Ok(())).unwrap();
    assert!(absent(&mut dialog), "removal retained approval");
    let install = inspect(&mut dialog);
    dialog.apply(&install, |_| Ok(())).unwrap();
    assert!(absent(&mut dialog), "reinstall revived approval");

    grant(&mut dialog);
    let update = inspect(&mut dialog);
    let result = dialog.apply(&update, |_| Err(io::Error::other("failed check")));
    assert!(result.is_err(), "accepted failed replacement");
    assert!(absent(&mut dialog), "failed replacement retained approval");

    // An external unlink removes the file, not an already loaded copy.
    // Reinstalling identical bytes must not restore the old permission.
    grant(&mut dialog);
    let running = dialog.approved(access).unwrap().unwrap();
    let (stop, stopped) = std::sync::mpsc::channel();
    dialog
        .enable(&running, access, move |_| {
            let _sent = stop.send(());
            false
        })
        .unwrap();
    fs::remove_file(&slot).unwrap();
    let install = inspect(&mut dialog);
    assert!(install.current.is_none());
    assert!(stopped.try_recv().is_err());
    dialog
        .apply(&install, |_| {
            assert!(stopped.try_recv().is_ok(), "missing slot kept its worker");
            Ok(())
        })
        .unwrap();
    assert!(absent(&mut dialog), "missing slot kept its permission");

    grant(&mut dialog);
    drop(dialog);
    let mut reopened = Dialog::open(&dir).unwrap();
    assert!(absent(&mut reopened), "reopen retained approval");
}

#[hegel::test(test_cases = 16)]
fn enabling_consumes_one_exact_generation(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("local");
    let mut dialog = Dialog::open(&dir).unwrap();
    let slot = dir.join("filter-friends.lalia");
    let bytes = fixture();
    fs::write(&slot, &bytes).unwrap();
    let chat = AudienceId::from_bytes([1; 32]);
    let authority = || {
        Ok(Authority {
            roster: [1; 32],
            current: Arc::new(|| true),
        })
    };
    let access = |_| authority();
    let allow = |d: &mut Dialog| {
        let decision = d.permission(chat, &["friends"], authority).unwrap();
        d.approve(&decision, access).unwrap();
        decision
    };
    let expired = allow(&mut dialog);
    let failure = dialog.enable(
        &expired,
        |_| Err(io::Error::other("lost access")),
        |_| false,
    );
    assert!(failure.is_err(), "enable skipped access check");
    assert!(
        dialog.approved(access).unwrap().is_none(),
        "enable retained expired grant"
    );
    let replaced = allow(&mut dialog);
    fs::write(&slot, super::super::tests::fixture()).unwrap();
    assert!(
        dialog.enable(&replaced, access, |_| false).is_err(),
        "enabled a different copy"
    );
    fs::write(&slot, &bytes).unwrap();
    assert!(
        dialog.approved(access).unwrap().is_none(),
        "restoration revived enable"
    );
    let old = allow(&mut dialog);
    let button = allow(&mut dialog);
    let reject = |d: &mut Dialog, b: &Approval| d.enable(b, access, |_| false).is_err();
    assert!(reject(&mut dialog, &old), "stale enable");
    let mut altered = button.clone();
    altered.chat = AudienceId::from_bytes([2; 32]);
    assert!(reject(&mut dialog, &altered), "redirected enable");
    let mut altered = button.clone();
    altered.copies[0].pin[tc.draw(gs::integers::<usize>().max_value(31))] ^= 1;
    assert!(reject(&mut dialog, &altered), "modified enable digest");
    let (report, stopped) = std::sync::mpsc::channel();
    let before_stop = slot.clone();
    let original = bytes.clone();
    let copies = dialog
        .enable(&button, access, move |_| {
            // Drop can run while another assertion unwinds. Record the
            // observation here and assert only after the action returns.
            let _sent = report.send(fs::read(&before_stop).as_ref().ok() == Some(&original));
            false
        })
        .unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(
        copies[0].component(),
        include_bytes!("../../../../../../experiments/highlights/friends.wat")
    );
    copies[0].unchanged().unwrap();
    fs::write(&slot, super::super::tests::fixture()).unwrap();
    let changed = copies[0].unchanged();
    fs::write(&slot, bytes).unwrap();
    assert!(changed.is_err(), "changed during prewarm");
    dialog.failed(&old);
    assert!(
        dialog.approved(access).unwrap().is_some(),
        "late failure revoked new run"
    );
    assert!(reject(&mut dialog, &button), "double enable");
    assert_eq!(
        stopped.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    );
    match tc.draw(gs::integers::<u8>().max_value(4)) {
        0 => dialog.revoke(),
        1 => {
            let removal = dialog.removal("friends").unwrap();
            dialog.failed(&button);
            assert!(
                dialog.approved(access).unwrap().is_none(),
                "failed launch retained grant"
            );
            assert!(
                dialog.apply(&removal, |_| unreachable!()).is_ok(),
                "failure erased newer decision"
            );
        }
        2 => {
            allow(&mut dialog);
        }
        3 => {
            let removal = dialog.removal("friends").unwrap();
            dialog.apply(&removal, |_| unreachable!()).unwrap();
        }
        _ => {
            drop(dialog);
        }
    }
    let intact = stopped.try_recv();
    assert!(intact.is_ok(), "worker survived revocation");
    assert!(intact.unwrap(), "slot changed before teardown");
}
