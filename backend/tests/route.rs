use hegel::{TestCase, generators as gs};
use lalia::route::{Effect::*, Event::*, Route};

const FIRST: [u8; 16] = [1; 16];
const SECOND: [u8; 16] = [2; 16];

#[hegel::test]
fn every_wake_is_consumed_without_parallel_dials(tc: TestCase) {
    // Model what the environment can observe: open sockets, unanswered
    // requests and wake events not yet serviced. A superseded socket can
    // still notify us of its close, but its id cannot be reused until then.
    for initiator in [false, true] {
        let mut route = Route::new(initiator);
        let mut live = Vec::new();
        let mut current = None;
        let mut closing = false;
        let mut failures = 0;
        let mut paused = false;
        let mut outstanding = false;
        let mut wakes = 0;
        let request = if initiator { Dial } else { Announce };
        let steps = tc.draw(gs::integers::<usize>().min_value(12).max_value(64));
        for _ in 0..steps {
            let mut choices = vec![Start, Activity, NetworkChanged, Ready(FIRST), Ready(SECOND)];
            if outstanding {
                choices.push(if initiator { DialFailed } else { Announced });
            }
            // On the listening side an incoming chat can arrive even if
            // the peer hasn't received the readiness announcement.
            if (!initiator || outstanding) && live.len() < 4 {
                let id = (0..4).find(|id| !live.contains(id)).unwrap();
                choices.extend([Opened(id, FIRST), Opened(id, SECOND)]);
            }
            for &id in &live {
                choices.extend([Closed(id), Paused(id)]);
            }
            // A queued save can finish before the socket reports Closed.
            if current.is_some() {
                choices.extend([SaveFailed, Saved]);
            }
            let event = tc.draw(gs::sampled_from(&choices));
            let effect = route.step(event);
            let mut immediate = None;
            match event {
                Opened(id, boot) => {
                    if initiator {
                        outstanding = false;
                    }
                    if !paused {
                        immediate = Some(Install);
                        live.push(id);
                        current = Some((id, boot));
                        closing = false;
                        wakes = 0;
                    }
                }
                DialFailed | Announced => outstanding = false,
                Closed(id) | Paused(id) => {
                    live.retain(|&other| other != id);
                    if current.is_some_and(|(active, _)| active == id) {
                        current = None;
                        closing = false;
                        if !paused && matches!(event, Closed(_)) {
                            wakes += 1;
                        }
                    }
                }
                SaveFailed => {
                    failures += 1;
                    paused = failures >= 2;
                    if !closing {
                        closing = true;
                        immediate = Some(Close);
                    }
                }
                Saved => {
                    failures = 0;
                    paused = false;
                }
                Start | Activity | NetworkChanged if current.is_none() => {
                    paused = false;
                    wakes += 1;
                }
                Ready(boot) if initiator && !paused && !closing => match current {
                    None => wakes += 1,
                    Some((_, old)) if old != boot => {
                        closing = true;
                        immediate = Some(Close);
                    }
                    _ => {}
                },
                _ => {}
            }
            if matches!(effect, Some(Dial | Announce)) {
                assert!(!outstanding && current.is_none() && !paused && wakes > 0);
                assert_eq!(effect, Some(request));
                outstanding = true;
                wakes = 0;
            } else {
                assert_eq!(effect, immediate, "{event:?}");
            }
            assert!(outstanding || wakes == 0, "lost wake after {event:?}");
            assert_eq!(route.suspended(), paused);
            for id in 0..4 {
                assert_eq!(route.current(id), current.is_some_and(|(i, _)| i == id));
            }
        }
    }
}

#[test]
fn restart_replaces_a_half_open_route_in_either_direction() {
    let mut a = Route::new(true);
    let mut b = Route::new(false);
    a.step(Opened(1, FIRST));
    b.step(Opened(2, FIRST));
    // B restarts first. Its new boot must wake A even before the old
    // connection reports a close. Repeated announcements need one dial.
    assert_eq!(a.step(Ready(SECOND)), Some(Close));
    assert_eq!(a.step(Ready(SECOND)), None);
    assert_eq!(a.step(Closed(1)), Some(Dial));
    assert_eq!(a.step(DialFailed), None);
    assert!(!a.current(1));
    assert_eq!(a.step(NetworkChanged), Some(Dial));
    assert_eq!(a.step(Opened(3, SECOND)), Some(Install));
    assert_eq!(a.step(Closed(1)), None);
    assert_eq!(a.step(Ready(SECOND)), None);
    assert!(a.current(3));
    // A restarts first. Its incoming chat supersedes the old one at B.
    assert_eq!(b.step(Opened(4, FIRST)), Some(Install));
    assert_eq!(b.step(Closed(2)), None);
    assert!(b.current(4));
}

#[test]
fn both_sides_wake_on_loss_and_recover_after_a_failed_dial() {
    for (role, effect, finished) in [(true, Dial, DialFailed), (false, Announce, Announced)] {
        let mut route = Route::new(role);
        route.step(Opened(1, FIRST));
        assert_eq!(route.step(Closed(1)), Some(effect));
        assert_eq!(route.step(finished), None);
        assert_eq!(route.step(NetworkChanged), Some(effect));
        assert_eq!(route.step(Activity), None);
        assert_eq!(route.step(finished), Some(effect));
        assert_eq!(route.step(finished), None);
    }
}

#[test]
fn persistent_storage_failure_waits_for_an_external_event() {
    let mut route = Route::new(true);
    route.step(Opened(1, FIRST));
    assert_eq!(route.step(SaveFailed), Some(Close));
    assert_eq!(route.step(Closed(1)), Some(Dial));
    route.step(Opened(2, FIRST));
    assert_eq!(route.step(SaveFailed), Some(Close));
    assert!(route.suspended());
    assert_eq!(route.step(Closed(2)), None);
    assert_eq!(route.step(Ready(FIRST)), None);
    assert_eq!(route.step(Activity), Some(Dial));
    route.step(Opened(3, FIRST));
    route.step(Saved);
    assert_eq!(route.step(SaveFailed), Some(Close));
    assert_eq!(route.step(Closed(3)), Some(Dial));
}
