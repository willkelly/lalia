//! The registered features and their view versions decide whether saved
//! rows can be kept when a store opens.

use std::path::Path;

use lalia_contract::FeatureOps;
use lalia_core::{CURRENT_VIEW_VERSION, CoreConfig, CoreStore};
use lalia_features::{ChatFeature, builtin_features};
use lalia_proto::ids::{AudienceId, DeviceId, NetworkId};

/// Whether opening schedules the chat for a rebuild.
fn rebuilds(path: &Path, features: Vec<FeatureOps>) -> bool {
    let chat = AudienceId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    let config = lalia_core::sync::Config {
        network: NetworkId::from_bytes([3; 32]),
        service: device,
        local: device,
        limits: Default::default(),
    };
    let store = CoreStore::open(CoreConfig::persistent(path, features), config).unwrap();
    let pending = store.pending_rebuild_chats().unwrap();
    drop(store);
    // Leave a finished chat for the next open.
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO chats(chat,version) VALUES(?1,?2)
             ON CONFLICT(chat) DO UPDATE SET next=NULL",
            rusqlite::params![chat.as_bytes(), CURRENT_VIEW_VERSION],
        )
        .unwrap();
    pending == [chat]
}

#[test]
fn chats_rebuild_when_a_feature_is_added_changed_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let mut changed = builtin_features();
    changed[0].view_version += 1;
    let mut reordered = changed.clone();
    reordered.reverse();

    assert!(!rebuilds(&path, vec![FeatureOps::of::<ChatFeature>()]));
    assert!(!rebuilds(&path, vec![FeatureOps::of::<ChatFeature>()]));
    assert!(rebuilds(&path, builtin_features()), "added");
    assert!(!rebuilds(&path, builtin_features()));
    assert!(rebuilds(&path, changed), "changed");
    assert!(!rebuilds(&path, reordered), "the order does not matter");
    assert!(
        rebuilds(&path, vec![FeatureOps::of::<ChatFeature>()]),
        "removed"
    );
}
