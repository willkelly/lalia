//! Apply the five-second startup deadline even when the preparing thread
//! hangs in a system call. This starts nothing again and repeats nothing.
pub(super) async fn due(at: std::time::Instant) {
    tokio::time::sleep_until(at.into()).await;
}
