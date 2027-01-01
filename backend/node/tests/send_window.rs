//! A path may become relayed with more than a relay window already
//! outstanding. Drive the acknowledgements explicitly.
#[path = "support/quic_pair.rs"]
#[allow(dead_code)]
mod quic_pair;

use noq_proto::{Dir, WriteError};
use quic_pair::Pair;
use std::time::Duration;

#[test]
fn shrinking_the_window_waits_for_acks_then_sync_and_pictures_go_on() {
    let mut pair = Pair::connect();
    let conn = pair.client.conn();
    let pictures = conn.streams().open(Dir::Uni).unwrap();
    let sync = conn.streams().open(Dir::Bi).unwrap();
    let picture = vec![0; 100_000];
    assert_eq!(
        conn.send_stream(pictures).write(&picture),
        Ok(picture.len())
    );
    conn.set_send_window(32768);
    for stream in [sync, pictures] {
        assert_eq!(
            conn.send_stream(stream).write(b"x"),
            Err(WriteError::Blocked)
        );
    }
    pair.run(Duration::from_secs(1));
    let conn = pair.client.conn();
    assert_eq!(conn.send_stream(sync).write(b"x"), Ok(1));
    assert_eq!(conn.send_stream(pictures).write(&picture), Ok(32767));
}
