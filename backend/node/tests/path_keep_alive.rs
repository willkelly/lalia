//! Both sides keep a path open by sending on it, also a side that only
//! receives there. Its answers go over the path that carries its data, so the
//! other side hears nothing on this one. In noq-proto 1.7.0 what arrived put
//! off the keep-alive, and a call ended although the relay worked. Path 0 is
//! the relay.
#[path = "support/quic_pair.rs"]
#[allow(dead_code)]
mod quic_pair;

use noq_proto::{PathEvent, PathId, PathStatus};
use quic_pair::Pair;
use std::time::Duration;

#[test]
fn a_side_that_only_receives_on_a_path_keeps_it_open() {
    let mut pair = Pair::connect();
    let direct = pair.open_second().unwrap();
    pair.run(Duration::from_millis(20));
    for side in [&mut pair.client, &mut pair.server] {
        let conn = side.conn();
        conn.set_path_status(PathId::ZERO, PathStatus::Backup)
            .unwrap();
        conn.set_path_status(direct, PathStatus::Available).unwrap();
    }
    // Always a little before the client's own keep-alive of 5 s is due.
    for _ in 0..15 {
        let open = pair.server.conn().ping_path(PathId::ZERO).is_ok();
        assert!(open, "the server heard nothing there and closed it");
        pair.run(Duration::from_secs(4));
    }
    for side in [&pair.client, &pair.server] {
        let ended = |event: &PathEvent| matches!(event, PathEvent::Abandoned { .. });
        assert!(!side.events.iter().any(ended), "{:?}", side.events);
    }
}
