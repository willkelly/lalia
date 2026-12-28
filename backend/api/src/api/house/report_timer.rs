//! Wake only to print progress, even if no more bytes have arrived.
use tokio::time::Instant;

pub(super) async fn due(next: Option<Instant>) {
    match next {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
