use hegel::{TestCase, generators as gs};

use crate::signature_tests::{PLAIN, keys, signing};
use crate::update::{Offer, Problem, Update};
use crate::{Built, Choice, Manifest};

fn offer(number: u64) -> Offer {
    let built = Built {
        number: 4,
        version: "0.0.4".into(),
        commit: [0; 20],
        keys: keys(),
    };
    let mut release = Manifest::read(include_bytes!("../vectors/release.txt")).unwrap();
    release.number = number;
    release.version = format!("0.0.{number}");
    let object = signing(PLAIN).object(&release.write().unwrap());
    let choice = Choice::default();
    Offer::check(&built, &choice, None, "linux-x64", object.into_bytes()).unwrap()
}

/// Two windows, one disk. The oracle keeps receipts for the clicks and the
/// complete writes. An answer or a progress report may arrive after a call,
/// removal or a second click, even for the very same release.
#[hegel::test]
fn nothing_is_loaded_or_chosen_without_a_current_click(tc: TestCase) {
    let releases = [offer(5), offer(6), offer(7)];
    let mut apps = [Update::default(), Update::default()];
    let mut calls = [false; 2];
    let mut clicked = [None; 2];
    let mut closing = [false; 2];
    let mut disk = std::collections::BTreeSet::new();
    let mut pending = vec![];
    for _ in 0..120 {
        let i = tc.draw(gs::integers::<usize>().max_value(1));
        let app = &mut apps[i];
        let n = tc.draw(gs::integers::<usize>().max_value(2));
        let release = &releases[n];
        match tc.draw(gs::integers::<u8>().max_value(13)) {
            0..=2 => app.offer(release.clone()),
            3 | 4 => {
                let allowed =
                    !calls[i] && !closing[i] && clicked[i].is_none() && app.offered().is_some();
                let request = app.load();
                assert_eq!(request.is_some(), allowed);
                if let Some(id) = request {
                    let target = app.fresh(id, release.clone()).unwrap();
                    assert!(target.number >= release.number);
                    clicked[i] = Some(id);
                    pending.push((i, id, target));
                }
            }
            5..=7 if !pending.is_empty() => {
                let which = tc.draw(gs::integers::<usize>().max_value(pending.len() - 1));
                let (who, id, target) = pending.swap_remove(which);
                let app = &mut apps[who];
                let before = app.clone();
                let valid = clicked[who] == Some(id);
                let ok = tc.draw(gs::booleans());
                app.progress(id, 10);
                app.finish(id, if ok { Ok(()) } else { Err(Problem::Stopped) });
                if valid {
                    assert!(!calls[who]);
                    clicked[who] = None;
                    if ok {
                        disk.insert(target.number);
                        assert_eq!(app.ready(), Some(&target));
                    } else {
                        assert_eq!(app.problem(), Some(Problem::Stopped));
                        assert!(app.offered().is_some());
                    }
                } else {
                    assert_eq!(*app, before);
                }
            }
            8 => {
                calls[i] = !calls[i];
                app.busy(calls[i]);
                if calls[i] {
                    clicked[i] = None;
                    closing[i] = false;
                }
            }
            9 => {
                let ready = app.ready().cloned();
                app.removed();
                clicked[i] = None;
                assert_eq!(app.ready(), ready.as_ref());
                assert!(app.offered().is_none());
            }
            10 => {
                let allowed =
                    !calls[i] && !closing[i] && clicked[i].is_none() && app.ready().is_some();
                assert_eq!(app.restart(), allowed);
                closing[i] |= allowed;
            }
            11 => {
                let accepted = tc.draw(gs::booleans());
                let choice = app.closed(accepted);
                assert_eq!(choice.is_some(), closing[i] && accepted);
                if let Some(number) = choice {
                    assert!(disk.contains(&number) && !calls[i]);
                }
                closing[i] = false;
            }
            12 => {
                let last = releases.iter().rev().find(|r| disk.contains(&r.number));
                *app = Update::start(last.cloned());
                assert_eq!(app.ready(), last);
                clicked[i] = None;
                pending.retain(|(who, ..)| *who != i);
                calls[i] = false;
                closing[i] = false;
            }
            13 => {
                app.cancel();
                clicked[i] = None;
            }
            _ => {}
        }
        for (j, app) in apps.iter().enumerate() {
            assert_eq!(app.loading(), clicked[j]);
            assert_eq!(app.closing(), closing[j]);
            if let (Some(ready), Some(next)) = (app.ready(), app.offered()) {
                assert!(next.number > ready.number);
            }
        }
    }
}

#[test]
fn a_new_offer_does_not_replace_a_download_or_a_ready_copy() {
    let (five, six, seven) = (offer(5), offer(6), offer(7));
    let mut app = Update::default();
    app.offer(five.clone());
    let id = app.load().unwrap();
    assert_eq!(app.fresh(id, six.clone()), Some(six.clone()));
    app.offer(seven.clone());
    app.offer(five);
    app.progress(id, 123);
    assert_eq!(app.received(), 123);
    app.finish(id, Ok(()));
    assert_eq!(app.offered(), Some(&seven));
    assert!(app.restart());
    assert_eq!(app.closed(false), None);
    let id = app.load().unwrap();
    app.finish(id, Err(Problem::Offline));
    assert_eq!(app.ready(), Some(&six));
    assert_eq!(app.offered(), Some(&seven));
    assert!(app.restart());
    app.busy(true);
    app.busy(false);
    assert_eq!(app.closed(true), None);
    assert!(app.restart());
    assert_eq!(app.closed(true), Some(6));

    // The other window tried 6 and put it aside while this one was open.
    assert!(app.restart());
    app.put_aside(6);
    assert_eq!(app.closed(true), None);
    assert!(app.ready().is_none());
    assert_eq!(app.offered(), Some(&seven));
    let id = app.load().unwrap();
    app.put_aside(7);
    assert!(app.fresh(id, seven).is_none());
    assert!(app.offered().is_none());
    assert!(app.loading().is_none());
}
