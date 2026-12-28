use lalia_api::api::{search::mention_count, session_node};
use tokio::runtime::Runtime;

/// Like the app, ask again only on a new revision. These readers are
/// ready: a missing count on a stable revision is a failure, even at zero.
#[track_caller]
pub fn count(runtime: &Runtime, session: u64) -> u32 {
    let state = session_node(session).unwrap().watch_state();
    let mut revision = *state.borrow();
    loop {
        if let Some(n) = runtime.block_on(mention_count(session, revision)).unwrap() {
            return n;
        }
        let now = *state.borrow();
        assert_ne!(revision, now, "missing count for session {session}");
        eprintln!("session {session}: count cancelled at {revision}, now {now}");
        revision = now;
    }
}
