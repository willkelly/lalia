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

pub mod app;
pub mod chat;
pub mod folders;
pub mod notes;
pub mod personal;
pub mod poll;

pub use app::{AppFeature, AppItem};
pub use notes::{NoteAct, NoteCommand, NoteItemData, NotePiece, NoteRefuse, NotesFeature, Stretch};
pub use personal::{PersonalCommand, PersonalFeature, PersonalRefuse};

pub use folders::{FoldersCommand, FoldersFeature, FoldersRefuse};
pub use lalia_proto::folders::{FolderList, FolderState};
pub use poll::{PollPart, PollView};

pub use chat::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, ChatRefuse, MENTION_LIMIT,
    chat_item_key, decode_chat_item_key,
};

/// Where each known label is registered. Without an implementation its
/// entries are kept unread; adding one rebuilds chats with its entries.
pub fn feature(label: FeatureLabel) -> Option<FeatureOps> {
    match label {
        FeatureLabel::Chat => Some(FeatureOps::of::<ChatFeature>()),
        FeatureLabel::Folders => Some(FeatureOps::of::<FoldersFeature>()),
        FeatureLabel::Personal => Some(FeatureOps::of::<PersonalFeature>()),
        FeatureLabel::Notes => Some(FeatureOps::of::<NotesFeature>()),
        FeatureLabel::App => Some(FeatureOps::of::<AppFeature>()),
        FeatureLabel::Calendar
        | FeatureLabel::Bridge
        | FeatureLabel::Page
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
