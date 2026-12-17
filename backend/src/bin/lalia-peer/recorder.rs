//! A headless client of the paired JSON Lines driver. File admission lives
//! in the coordinator, before a transfer or receipt can reach the driver.

use super::{Pair, Paired};
use iroh::Endpoint;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
};
use tokio::io::{AsyncWriteExt, BufReader};

pub(super) struct Service {
    pub limit: u64,
}

impl Service {
    pub fn new(pair: &Pair, args: &[OsString]) -> Result<Self, &'static str> {
        let limit = match args {
            // With file recording disabled the coordinator refuses every
            // approval, even for a cached file. Old copies can remain.
            [] if !pair.file_recorder && pair.recorder => u64::MAX,
            [bytes] if pair.file_recorder => bytes
                .to_str()
                .and_then(|s| s.parse().ok())
                .filter(|n| (1..=lalia_core::files::MAX_BYTES).contains(n))
                .ok_or("expected a positive file budget below 2^53 bytes")?,
            _ if pair.file_recorder => return Err("usage: lalia-peer PROFILE recorder FILE_BYTES"),
            _ => {
                return Err(
                    "enable recorder in peer.json for chat, or file_recorder for files with a byte budget",
                );
            }
        };
        Ok(Self { limit })
    }

    pub async fn run(
        self,
        dir: &Path,
        endpoint: Endpoint,
        pair: Pair,
        mut driver: Paired,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Keep the private command stream open even under a supervisor with
        // closed stdin. Never interpret console input or echo chat content.
        let (mut client, input) = tokio::io::duplex(128);
        client
            .write_all(b"{\"op\":\"snapshot\",\"limit\":1}\n")
            .await?;
        driver.service = Some(self);
        let mut last = Value::Null;
        super::run(
            dir,
            endpoint,
            pair,
            driver,
            reqwest::RequestBuilder::send,
            BufReader::new(input),
            |snapshot| {
                let files = snapshot["files"]
                    .as_array()
                    .ok_or_else(|| io::Error::other("missing file snapshot"))?;
                let count = |state: &str| {
                    files
                        .iter()
                        .filter(|f| f["access"] == "open" && f["retention"] == state)
                        .count()
                };
                let error = if !snapshot["storage_error"].is_null() {
                    Some("storage")
                } else {
                    (!snapshot["error"].is_null()).then_some("peer")
                };
                let mut status = json!({
                    "online":snapshot["online"], "saving":count("saving"),
                    "retained":count("retained"), "refused":count("refused"),
                    "policy_refusals":snapshot["policy_refusals"],
                    "file_quota":snapshot["file_quota"],
                    "file_error":snapshot["file_error"], "error":error,
                });
                for field in ["safe_mode", "update_needed"] {
                    if let Some(value) = snapshot.get(field) {
                        status[field] = value.clone();
                    }
                }
                if status != last {
                    writeln!(io::stdout().lock(), "{status}")?;
                    last = status;
                }
                Ok(())
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_does_not_enable_recording_and_file_service_requires_a_budget() {
        let mut pair: Pair = serde_json::from_value(json!({
            "remote":iroh::SecretKey::generate().public(),
            "trust_recorder":true,"trust_file_recorder":true
        }))
        .unwrap();
        assert!(Service::new(&pair, &[]).is_err());
        assert!(Service::new(&pair, &["42".into()]).is_err());
        pair.recorder = true;
        assert!(Service::new(&pair, &[]).is_ok());
        assert!(Service::new(&pair, &["42".into()]).is_err());
        pair.file_recorder = true;
        assert!(Service::new(&pair, &[]).is_err());
        for invalid in [
            "0",
            "-1",
            "9007199254740992",
            "18446744073709551616",
            "1 MiB",
        ] {
            assert!(Service::new(&pair, &[invalid.into()]).is_err());
        }
        assert!(Service::new(&pair, &["9007199254740991".into()]).is_ok());
        assert!(Service::new(&pair, &["42".into()]).is_ok());
    }
}
