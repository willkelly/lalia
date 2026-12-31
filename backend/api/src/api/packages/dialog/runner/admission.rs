//! Process-wide limits shared by all installed sessions.
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(super) fn reads() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(2))
}

pub(super) fn can_start(cores: usize, busy: usize) -> bool {
    busy < cores.min(4)
}

#[test]
fn starts_and_reads_have_independent_limits() {
    for (cores, limit) in [(1, 1), (3, 3), (4, 4), (5, 4)] {
        for busy in [limit - 1, limit, limit + 1] {
            assert_eq!(can_start(cores, busy), busy < limit);
        }
    }
    let lane = reads();
    for count in [1, 2, 3] {
        assert_eq!(lane.try_acquire_many(count).is_ok(), count <= 2);
    }
}
