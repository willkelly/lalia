//! Disclosures shared by the two disposable test panels.
use lalia_api::api::extensions::{Details, PostedBy};
use std::fmt::Write;

pub(super) fn copy(text: &mut String, label: &str, details: &Details) {
    writeln!(text, "{label}: {}", details.name).unwrap();
    writeln!(text, "Publisher key: {}", details.publisher).unwrap();
    writeln!(text, "Component: {} bytes", details.component_bytes).unwrap();
    writeln!(text, "Package SHA-256: {}", hex::encode(details.pin)).unwrap();
}

pub(super) fn source(poster: &PostedBy) -> String {
    format!(
        "Posted by: {:?}\nPosting device: {}\nThe poster may have forwarded this file.\n",
        poster.author, poster.author_device_hex
    )
}

pub(super) const VERIFY: &str =
    "Compare the publisher key and package SHA-256 with the author over a trusted channel.\n";
pub(super) const ACCESS: &str = "Requested access (shown-text mark): read new eligible text and mention and reply facts \
     in one chat, and suggest a local mark. Lalia decides what rings.\n";
