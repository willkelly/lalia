use super::*;
use crate::voice::{
    Effect, EndReason, Event as Local, Route,
    tests::{account, key, roster},
};
mod traces;

const NOW: Duration = Duration::ZERO;

#[test]
fn directional_commitments_match_the_independent_sha256_vectors() {
    // Each field is 32 repetitions of its ordinal. Python hashlib over
    // fields 1..4, the direct tag and either 5..11,12..18 or 12..18,5..11.
    let seat = |n: u8| Seat {
        account: [n; 32],
        term: [n + 2; 32],
        endpoint: [n + 1; 32],
        grant: PostGrant {
            account: [n + 2; 32],
            membership: [n + 3; 32],
            device: [n + 4; 32],
            signing_key: [n + 5; 32],
        },
        incarnation: [n + 6; 32],
    };
    let mut pair = Pair {
        generation: Generation::default(),
        genesis: [3; 32],
        id: [4; 32],
        general: None,
        local: seat(5),
        remote: seat(12),
        progress: Progress::Absent,
    };
    let link = Link::new([1; 32], pair.local.endpoint, pair.remote.endpoint, 1200);
    let hash = |a, b| data_encoding::HEXLOWER.encode(&pair.commitment(&link, [2; 32], a, b));
    assert_eq!(
        hash(&pair.local, &pair.remote),
        "0d81e51f314925e33f358337dcc57790dc32dddb092019de27bdc499c64b6f51"
    );
    assert_eq!(
        hash(&pair.remote, &pair.local),
        "3094e7e1dd300f5db35f7eb011d3b592e86b29e55920dfcb548b79c7d64bd96e"
    );
    // hashlib.sha256 with b"general\\0" + bytes([19])*32 replacing
    // the direct tag in the first vector above.
    pair.general = Some([19; 32]);
    assert_eq!(
        data_encoding::HEXLOWER.encode(&pair.commitment(&link, [2; 32], &pair.local, &pair.remote)),
        "c13b6a64997dd2c90f444397bf678ff4ec45102ca369bad77e495a83e18fd12c"
    );
}

fn local(call: &mut Call, event: Local) -> Vec<Effect> {
    call.step(call.generation(), event, NOW)
}

fn talking() -> (Call, Request) {
    let mut call = Call::default();
    for e in [
        Local::Join,
        Local::SeatConfirmed,
        Local::RouteChanged(Route::Headphones),
    ] {
        let _ = local(&mut call, e);
    }
    let [Effect::PrepareMic(mic)] = local(&mut call, Local::Unmute)[..] else {
        panic!()
    };
    let _ = local(&mut call, Local::MicReady(mic));
    (call, mic)
}

fn setup(access: Access<'_>, reverse: bool) -> (Pair, Link) {
    let seat =
        |n| Seat::current(access.roster, key(n).verifying_key().to_bytes(), [n; 32]).unwrap();
    let (a, b) = if reverse {
        (seat(7), seat(4))
    } else {
        (seat(4), seat(7))
    };
    let link = Link::new([88; 32], a.endpoint, b.endpoint, 1200);
    (
        Pair::new(access, [42; 32], Scope::Direct, a, b).unwrap(),
        link,
    )
}

fn handshake(
    access: Access<'_>,
    a: &mut Pair,
    al: &mut Link,
    b: &mut Pair,
    bl: &mut Link,
) -> Ready {
    let first = a.step(access, Some(al), Event::Offer, NOW).send.unwrap();
    let other = b.step(access, Some(bl), Event::Offer, NOW).send.unwrap();
    let ack_a = a
        .step(access, Some(al), Event::Peer(other), NOW)
        .send
        .unwrap();
    let ack_b = b
        .step(access, Some(bl), Event::Peer(first), NOW)
        .send
        .unwrap();
    assert!(a.binding().is_none() && b.binding().is_none());
    assert!(
        a.step(access, Some(al), Event::Peer(ack_b), NOW)
            .send
            .is_none()
    );
    assert!(
        b.step(access, Some(bl), Event::Peer(ack_a), NOW)
            .send
            .is_none()
    );
    assert!(a.binding().is_some() && b.binding().is_some());
    ack_b
}

#[test]
fn a_rebind_cannot_acknowledge_an_index_before_it_was_offered() {
    let (call, _) = talking();
    let access = Access {
        call: &call,
        roster: &roster(),
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    let previous = handshake(access, &mut a, &mut al, &mut b, &mut bl);
    let next = Ready {
        receive: previous.receive + 1,
        echo: Some(previous.echo.unwrap() + 1),
        ..previous
    };
    let changed = a.step(access, Some(&mut al), Event::Peer(next), NOW);
    assert!(changed.flush.is_some());
    assert_eq!(Some(changed.send.unwrap().receive), next.echo);
    assert_eq!(a.state(), State::Offered);
    let _ = a.step(access, Some(&mut al), Event::Peer(next), NOW);
    assert_eq!(a.state(), State::Ready);
}

#[test]
fn offer_deadline_cannot_be_extended_and_mismatches_never_open_media() {
    let (call, _) = talking();
    let access = Access {
        call: &call,
        roster: &roster(),
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    let first = a
        .step(access, Some(&mut al), Event::Offer, NOW)
        .send
        .unwrap();
    let other = b
        .step(access, Some(&mut bl), Event::Offer, NOW)
        .send
        .unwrap();
    let late = b
        .step(access, Some(&mut bl), Event::Peer(first), NOW)
        .send
        .unwrap();
    for at in [1, 29] {
        let _ = a.step(
            access,
            Some(&mut al),
            Event::Peer(other),
            Duration::from_secs(at),
        );
        assert_eq!(a.deadline(), Some(TIMEOUT));
    }
    let expired = a.step(access, Some(&mut al), Event::Peer(late), TIMEOUT);
    assert!(expired.flush.is_some() && expired.send.is_none());
    assert_eq!(a.state(), State::Absent);
    let fresh = a
        .step(access, Some(&mut al), Event::Offer, TIMEOUT)
        .send
        .unwrap();
    assert!(fresh.receive > first.receive);
    assert!(
        a.step(access, Some(&mut al), Event::Peer(late), TIMEOUT)
            .send
            .is_none()
    );
    let reply = b
        .step(
            access,
            Some(&mut bl),
            Event::Peer(fresh),
            Duration::from_secs(29),
        )
        .send
        .unwrap();
    assert!(reply.receive > other.receive);
    let _ = a.step(access, Some(&mut al), Event::Peer(reply), TIMEOUT);
    assert_eq!(a.state(), State::Ready);
    let wrong = Ready {
        commitment: first.commitment,
        ..reply
    };
    let mismatch = a.step(access, Some(&mut al), Event::Peer(wrong), TIMEOUT);
    assert!(mismatch.reconcile && mismatch.flush.is_some());
    assert_eq!(a.state(), State::Paused);
    let _ = a.step(access, None, Event::Check, TIMEOUT * 2);
    assert_eq!(a.state(), State::Absent);
    al.issued = MAX_INDEX;
    assert!(
        a.step(access, Some(&mut al), Event::Offer, TIMEOUT * 2)
            .send
            .is_none()
    );
}

#[test]
fn unrelated_roster_growth_preserves_media_but_removal_and_leave_kill_queued_audio() {
    let (mut call, mic) = talking();
    let roster = roster();
    let blocked = BTreeSet::new();
    let access = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    handshake(access, &mut a, &mut al, &mut b, &mut bl);
    let binding = a.binding().unwrap();
    let frame = Frame {
        sequence: 7,
        opus: &[0xf8, 0xff, 0xfe],
    };
    let packet = a.send(access, &al, binding, mic, frame, NOW).unwrap();
    let queued = b.receive(access, &bl, &packet, NOW).unwrap().permit;
    let members = roster.invite(&key(5), account(9)).unwrap();
    let enlarged = Access {
        roster: &members,
        ..access
    };
    assert!(
        b.step(enlarged, Some(&mut bl), Event::Check, NOW)
            .flush
            .is_none()
    );
    assert!(b.permits_render(enlarged, &bl, queued));
    let removed = members
        .remove(&key(3), a.remote.grant.account, &[])
        .unwrap();
    let denied = Access {
        roster: &removed,
        ..access
    };
    assert!(!b.permits_render(denied, &bl, queued));
    assert!(
        a.send(
            denied,
            &al,
            binding,
            mic,
            Frame {
                sequence: 8,
                ..frame
            },
            NOW
        )
        .is_err()
    );
    assert!(
        a.step(denied, Some(&mut al), Event::Check, NOW)
            .flush
            .is_some()
    );
    assert_eq!(a.state(), State::Revoked);
    let _ = local(&mut call, Local::End(EndReason::Left));
    let _ = local(&mut call, Local::Join);
    let _ = local(&mut call, Local::SeatConfirmed);
    let again = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    assert!(!b.permits_render(again, &bl, queued));
    assert!(
        b.step(again, Some(&mut bl), Event::Offer, NOW)
            .send
            .is_none()
    );
    assert_eq!(b.state(), State::Revoked);
}

#[test]
fn fresh_offer_while_waiting_for_an_echo_retires_both_indices() {
    let (call, _) = talking();
    let access = Access {
        call: &call,
        roster: &roster(),
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    let first = a
        .step(access, Some(&mut al), Event::Offer, NOW)
        .send
        .unwrap();
    let peer = b
        .step(access, Some(&mut bl), Event::Offer, NOW)
        .send
        .unwrap();
    let _ = a.step(access, Some(&mut al), Event::Peer(peer), NOW);
    let fresh = Ready {
        receive: peer.receive + 1,
        ..peer
    };
    let rotated = a.step(access, Some(&mut al), Event::Peer(fresh), NOW);
    assert_eq!(rotated.flush.unwrap().receive, first.receive);
    let current = rotated.send.unwrap();
    assert!(current.receive > first.receive);
    assert_eq!(current.echo, Some(fresh.receive));
    let mut reply = Ready {
        echo: Some(current.receive),
        ..fresh
    };
    for bad in [
        Ready {
            receive: 0,
            ..reply
        },
        Ready {
            receive: MAX_INDEX + 1,
            ..reply
        },
        Ready {
            call: [43; 32],
            ..reply
        },
        Ready {
            echo: Some(first.receive),
            ..reply
        },
    ] {
        let effect = a.step(access, Some(&mut al), Event::Peer(bad), NOW);
        assert!(effect.flush.is_none() && effect.send.is_none());
        assert_eq!(a.state(), State::Offered);
    }
    let _ = a.step(access, Some(&mut al), Event::Peer(reply), NOW);
    assert_eq!(a.state(), State::Ready);
    let stale = Ready {
        commitment: [0; 32],
        ..peer
    };
    let ignored = a.step(access, Some(&mut al), Event::Peer(stale), NOW);
    assert!(ignored.flush.is_none() && !ignored.reconcile);
    assert_eq!(a.state(), State::Ready);
    al.issued = MAX_INDEX;
    reply.receive += 1;
    let exhausted = a.step(access, Some(&mut al), Event::Peer(reply), NOW);
    assert_eq!(exhausted.disabled, Some(Failure::IndexExhausted));
    assert!(exhausted.flush.is_some() && exhausted.send.is_none());
    assert_eq!(a.state(), State::Absent);
}

#[test]
fn framing_failure_disables_the_connection_across_calls_and_expiry() {
    let (call, _) = talking();
    let access = Access {
        call: &call,
        roster: &roster(),
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    handshake(access, &mut a, &mut al, &mut b, &mut bl);
    let old = a.binding();
    let failed = a.step(access, Some(&mut al), Event::ControlFailed, NOW);
    assert!(failed.flush == old && failed.disabled == Some(Failure::ControlStream));
    assert_eq!(a.state(), State::Paused);
    let _ = a.step(access, Some(&mut al), Event::Check, TIMEOUT);
    assert_eq!(a.state(), State::Absent);
    let (mut next, mut new_link) = setup(access, false);
    new_link.id = [99; 32];
    for pair in [&mut a, &mut next] {
        let refusal = pair.step(access, Some(&mut al), Event::Offer, TIMEOUT);
        assert!(refusal.send.is_none());
        assert_eq!(refusal.disabled, None);
        assert_eq!(al.failure(), Some(Failure::ControlStream));
    }
    let (_, mut broken) = setup(access, false);
    broken.fail();
    assert!(
        next.step(access, Some(&mut broken), Event::Offer, TIMEOUT)
            .send
            .is_none()
    );
    assert!(
        next.step(access, Some(&mut new_link), Event::Offer, TIMEOUT)
            .send
            .is_some()
    );
}

#[test]
fn migration_is_directional_and_rollover_requires_a_new_exchange() {
    let (call, mic) = talking();
    let access = Access {
        call: &call,
        roster: &roster(),
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    handshake(access, &mut a, &mut al, &mut b, &mut bl);
    let old = a.binding().unwrap();
    let frame = Frame {
        sequence: u32::MAX - 1,
        opus: &[0xf8, 0xff, 0xfe],
    };
    al.update_path(7);
    assert_eq!(
        a.send(access, &al, old, mic, frame, NOW),
        Err(SendError::Drop)
    );
    let incoming = b
        .send(access, &bl, b.binding().unwrap(), mic, frame, NOW)
        .unwrap();
    assert_eq!(a.receive(access, &al, &incoming, NOW).unwrap().frame, frame);
    al.update_path(8);
    assert!(a.send(access, &al, old, mic, frame, NOW).is_ok());
    assert_eq!(
        a.send(
            access,
            &al,
            old,
            mic,
            Frame {
                sequence: u32::MAX,
                ..frame
            },
            NOW
        ),
        Err(SendError::Rebind)
    );
    let restart = a.step(access, Some(&mut al), Event::Rebind, NOW);
    assert_eq!(a.state(), State::Offered);
    assert!(restart.flush == Some(old));
    let offer = restart.send.unwrap();
    assert!(offer.receive > old.receive);
    let reply = b
        .step(access, Some(&mut bl), Event::Peer(offer), NOW)
        .send
        .unwrap();
    let ack = a
        .step(access, Some(&mut al), Event::Peer(reply), NOW)
        .send
        .unwrap();
    let _ = b.step(access, Some(&mut bl), Event::Peer(ack), NOW);
    let first = Frame {
        sequence: 0,
        ..frame
    };
    let packet = a
        .send(access, &al, a.binding().unwrap(), mic, first, NOW)
        .unwrap();
    assert_eq!(b.receive(access, &bl, &packet, NOW).unwrap().frame, first);
}

#[test]
fn only_current_mutual_consent_survives_rebinds_and_interruptions() {
    let (mut call, mic) = talking();
    let roster = roster();
    let mut blocked = BTreeSet::new();
    let access = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    let (mut a, mut al) = setup(access, false);
    let (mut b, mut bl) = setup(access, true);
    let mut previous = handshake(access, &mut a, &mut al, &mut b, &mut bl);
    let mut used = BTreeSet::new();
    for sequence in 0..2u32 {
        let access = Access {
            call: &call,
            roster: &roster,
            blocked: &blocked,
            unrestricted: true,
        };
        let now = Duration::from_millis(u64::from(sequence) * 20);
        let old = a.binding().unwrap();
        let frame = Frame {
            sequence,
            opus: &[0xf8, 0xff, 0xfe],
        };
        let wire = b
            .send(access, &bl, b.binding().unwrap(), mic, frame, now)
            .unwrap();
        let queued = a.receive(access, &al, &wire, now).unwrap().permit;
        assert!(a.permits_render(access, &al, queued));
        assert!(used.insert((old.link, old.receive)));
        let mut restricted = access;
        restricted.unrestricted = false;
        assert!(!a.permits_render(restricted, &al, queued));
        let lost = a.step(restricted, Some(&mut al), Event::Check, now);
        assert!(lost.flush == Some(old));
        assert_eq!(a.state(), State::Paused);
        let replace = sequence == 1;
        if replace {
            let id = [u8::try_from(sequence).unwrap(); 32];
            al = Link::new(id, al.local, al.remote, 1200);
            bl = Link::new(id, bl.local, bl.remote, 1200);
            let _ = b.step(access, Some(&mut bl), Event::Offer, now);
        }
        let offer = a
            .step(access, Some(&mut al), Event::Offer, now)
            .send
            .unwrap();
        if !replace {
            let _ = a.step(access, Some(&mut al), Event::Peer(previous), now);
            assert_eq!(a.state(), State::Offered);
        }
        assert!(a.receive(access, &al, &wire, now).is_none());
        let reply = b
            .step(access, Some(&mut bl), Event::Peer(offer), now)
            .send
            .unwrap();
        let ack = a
            .step(access, Some(&mut al), Event::Peer(reply), now)
            .send
            .unwrap();
        let _ = b.step(access, Some(&mut bl), Event::Peer(ack), now);
        previous = reply;
        assert!(a.binding().is_some() && b.binding().is_some());
        assert!(!a.permits_render(access, &al, queued));
        assert!(a.send(access, &al, old, mic, frame, now).is_err());
        if !replace {
            assert!(a.receive(access, &al, &wire, now).is_none());
        }
    }
    let access = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    let frame = Frame {
        sequence: 42,
        opus: &[0xf8, 0xff, 0xfe],
    };
    let packet = b
        .send(access, &bl, b.binding().unwrap(), mic, frame, TIMEOUT)
        .unwrap();
    let queued = a.receive(access, &al, &packet, TIMEOUT).unwrap().permit;
    let _ = local(&mut call, Local::Deafen(true));
    let _ = local(&mut call, Local::Deafen(false));
    let access = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    assert!(!a.permits_render(access, &al, queued));
    assert!(
        a.send(access, &al, a.binding().unwrap(), mic, frame, TIMEOUT)
            .is_err()
    );
    blocked.insert(a.remote.account);
    let denied = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    assert!(
        a.step(denied, Some(&mut al), Event::Check, TIMEOUT)
            .flush
            .is_some()
    );
    blocked.clear();
    let again = Access {
        call: &call,
        roster: &roster,
        blocked: &blocked,
        unrestricted: true,
    };
    assert!(
        a.step(again, Some(&mut al), Event::Offer, TIMEOUT)
            .send
            .is_none()
    );
    assert_eq!(a.state(), State::Revoked);
}
