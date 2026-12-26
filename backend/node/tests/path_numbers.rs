//! A connection has a small stock of path numbers. A path that never reached
//! the other side must not use one up for good, or two devices in one house
//! stay on the relay until their connection ends. noq-proto 1.7.0 loses them,
//! so we build with a repaired copy, backend/vendor/noq-proto.
#[path = "support/quic_pair.rs"]
mod quic_pair;

use noq_proto::PathEvent;
use quic_pair::{LATENCY, Pair, STOCK};
use std::time::Duration;

/// Nothing arrives at the server's second address, or from there.
fn cut() -> Pair {
    let mut pair = Pair::connect();
    let second = pair.second;
    pair.loses = Box::new(move |d| [d.from, d.to].contains(&second));
    pair
}

#[test]
fn paths_the_other_side_never_saw_do_not_use_up_the_connection() {
    let mut pair = cut();
    for round in 0..3 * STOCK {
        let id = pair.open_second();
        let id = id.unwrap_or_else(|error| panic!("round {round}: {error}"));
        pair.run(Duration::from_secs(30));
        let events = std::mem::take(&mut pair.client.events);
        assert!(
            matches!(events[..], [
                PathEvent::Abandoned { id: given_up, .. },
                PathEvent::Discarded { id: gone, .. },
            ] if given_up == id && gone == id),
            "round {round}: {events:?}"
        );
        assert!(pair.server.events.is_empty(), "the server saw path {id}");
    }
    pair.loses = Box::new(|_| false);
    let id = pair.open_second().unwrap();
    pair.run(Duration::from_secs(1));
    for side in [&pair.client, &pair.server] {
        assert!(
            matches!(side.events[..], [PathEvent::Established { id: open, .. }] if open == id),
            "{:?}",
            side.events
        );
    }
}

/// A peer that opens and gives up paths as fast as it can must not make us
/// hold more of them than the limit allows. Path 0 carries the connection.
#[test]
fn given_up_numbers_are_replaced_only_after_their_state_is_gone() {
    let mut pair = cut();
    let mut opened = 0;
    for _ in 0..30 {
        while let Ok(id) = pair.open_second() {
            let now = pair.now;
            pair.client.conn().close_path(now, id, 0u8.into()).unwrap();
            opened += 1;
        }
        pair.run(LATENCY);
    }
    assert_eq!(opened, STOCK - 1, "within 30 ms");
    pair.run(Duration::from_secs(1));
    assert!(pair.open_second().is_ok(), "the numbers came back");
}
