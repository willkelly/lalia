//! Feature implementations over `lalia-contract` (`structure-gate.md` §1).
//!
//! Pure zero-I/O modules (depends ONLY on `lalia-contract` and `lalia-proto`).
//! One module per feature.

#![deny(
    unused_must_use,
    clippy::let_underscore_must_use,
    clippy::let_underscore_future,
    clippy::wildcard_enum_match_arm,
    clippy::todo,
    clippy::unimplemented,
    clippy::dbg_macro
)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use lalia_contract::FeatureOps;
use lalia_proto::sync_gate::FeatureLabel;

pub mod chat;
pub mod personal;

pub use personal::{PersonalCommand, PersonalFeature, PersonalRefuse};

pub use chat::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, ChatRefuse, MENTION_LIMIT,
    chat_item_key, decode_chat_item_key,
};

/// Where each known label is registered. Without an implementation its
/// entries are kept unread; adding one rebuilds every chat.
pub fn feature(label: FeatureLabel) -> Option<FeatureOps> {
    match label {
        FeatureLabel::Chat => Some(FeatureOps::of::<ChatFeature>()),
        FeatureLabel::Personal => Some(FeatureOps::of::<PersonalFeature>()),
        FeatureLabel::Calendar
        | FeatureLabel::Folders
        | FeatureLabel::Notes
        | FeatureLabel::Bridge
        | FeatureLabel::Unknown(_) => None,
    }
}

/// Every implemented feature, for `lalia-node` and core tests.
pub fn builtin_features() -> Vec<FeatureOps> {
    FeatureLabel::ALL_KNOWN
        .iter()
        .filter_map(|&label| feature(label))
        .collect()
}
