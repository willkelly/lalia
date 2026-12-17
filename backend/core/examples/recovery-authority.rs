//! Offline adapter for exercising the service with the real roster verifier.
//! The service, not the submitting peer, invokes this on the signed evidence.
use lalia_core::roster::replacement::certification::certify_json;
use std::io::{self, Read};

fn main() -> io::Result<()> {
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut bytes = vec![];
    io::stdin().lock().take(LIMIT + 1).read_to_end(&mut bytes)?;
    let facts = (bytes.len() <= LIMIT as usize)
        .then(|| certify_json(&bytes))
        .flatten();
    serde_json::to_writer(io::stdout().lock(), &facts)?;
    Ok(())
}
