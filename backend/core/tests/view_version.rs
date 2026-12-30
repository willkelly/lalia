//! `CURRENT_VIEW_VERSION` is the digest of what the core saves for fixed
//! entries, so two branches that change it differ in that line, and what is
//! merged from them has its own.
//!
//! A rule that no entry here touches can change without the digest. Then add an
//! entry that shows it: that changes the digest too. What Chat decides about a
//! row (its place, its unread) is in both digests.
//!
//! The digest is taken over Debug text. A new compiler or library, or a renamed
//! field, can change it with no rule changed: then too every store is rebuilt
//! once, which takes long with a large history.

#[path = "../../test_common/store.rs"]
mod saved;
#[path = "../../test_common.rs"]
mod test_common;

use lalia_contract::AcceptedInput;
use lalia_core::{CURRENT_VIEW_VERSION, CoreConfig};
use lalia_features::builtin_features;
use lalia_proto::chat::{
    AuthorId, ChatPayload, Count, MessageRef, ReactionState, derive_personal_replica_id,
};
use lalia_proto::ids::NetworkId;
use lalia_proto::personal::{PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use rusqlite::types::Value;
use test_common::{seed_aud, seed_dev, seed_event, seed_member};

/// The event, author and payload of each message entry, in arrival order.
fn messages() -> Vec<(u64, u8, Vec<u8>)> {
    let message = |n| MessageRef {
        device: seed_dev(1),
        event_id: seed_event(n),
    };
    let post = |posted_time_ms, reply_to, count: Option<i64>| ChatPayload::Post {
        label: Default::default(),
        posted_time_ms,
        text: "post".into(),
        reply_to,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: count.map(|now| Count { now, prev: now - 1 }),
        poll: None,
    };
    let edit = |posted_time_ms, target| ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms,
        target,
        text: "edited".into(),
        link_preview: None,
        origin: None,
    };
    let react = |posted_time_ms, target, desired| ChatPayload::Reaction {
        posted_time_ms,
        target,
        emoji: "🔥".into(),
        desired,
    };
    let withdraw = ChatPayload::Withdraw {
        posted_time_ms: 5_000,
        target: message(1),
    };
    // Message 0 is edited, 1 is withdrawn, 2 is late and unread for its
    // reader, and 90 never comes. Another copy moves a reaction from 0 to 1.
    // The last post has no count.
    let mut entries: Vec<_> = [
        (1, post(1_000, None, Some(1_000))),
        (1, post(3_000, Some(message(0)), Some(1_002))),
        (2, post(2_000, Some(message(90)), Some(7))),
        (1, edit(4_001, message(0))),
        (1, edit(4_000, message(0))),
        (2, edit(4_002, message(0))),
        (2, react(4_000, message(0), ReactionState::Present)),
        (2, react(4_001, message(0), ReactionState::Absent)),
        (1, react(4_000, message(0), ReactionState::Present)),
        (2, react(4_000, message(90), ReactionState::Present)),
        (1, withdraw),
        (2, post(6_000, None, None)),
    ]
    .iter()
    .map(|(author, payload)| (*author, encode(payload).unwrap()))
    .collect();
    let unknown_kind = vec![0x82, 0x18, 0x63, 0xa0];
    entries.extend([(1, unknown_kind), (2, vec![0xff])]);
    let moved = react(4_000, message(1), ReactionState::Present);
    let entries = (0..)
        .zip(entries)
        .map(|(n, (author, payload))| (n, author, payload));
    entries.chain([(8, 1, encode(&moved).unwrap())]).collect()
}

/// Every row of the saved views. What the feature puts in a row is in the
/// feature's own version.
fn rows(db: &rusqlite::Connection) -> String {
    let mut out = String::new();
    // Of an entry only what the code of the view decides.
    let entries = "(SELECT nr,item,count FROM entries)";
    for table in ["chats", "items", "last_counts", "ranks", entries] {
        let mut rows = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let names: Vec<_> = rows.column_names().map(String::from).collect();
        let mut lines: Vec<String> = rows
            .query_map([], |row| {
                let mut line = table.to_owned();
                for name in &names {
                    if !matches!(name.as_str(), "data" | "version") {
                        let value: Value = row.get(name.as_str())?;
                        line += &format!(" {name}={value:?}");
                    }
                }
                Ok(line)
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        lines.sort_unstable();
        out += &lines.join("\n");
        out.push('\n');
    }
    out
}

#[test]
fn the_version_is_the_digest_of_the_saved_view() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let chat = seed_aud(1);
    let mut store = saved::open(CoreConfig::persistent(&path, builtin_features()));
    let personal = derive_personal_replica_id(NetworkId::from_bytes([7; 32]), seed_member(1));
    saved::grant(&mut store, 1, &[chat, personal]);
    let setting = encode(&PersonalPayload {
        stamp_ms: 6_000,
        setting: Setting::Alert(chat, None),
    });
    let messages = messages()
        .into_iter()
        .map(|(n, author, payload)| (chat, FeatureLabel::Chat, n, author, payload));
    let setting = (personal, FeatureLabel::Personal, 20, 1, setting.unwrap());
    for (seq, (chat, label, n, author, payload)) in (1..).zip(messages.chain([setting])) {
        let (device, event_id) = (seed_dev(author), seed_event(n));
        let entry = saved::stage(chat, device, event_id, label, &payload, seq);
        let input = AcceptedInput {
            chat,
            device,
            event_id,
            author: AuthorId::Member(seed_member(author)),
            signed_time_ms: None,
            payload,
        };
        saved::receive(&mut store, input, entry.unwrap());
    }
    for chat in [chat, personal] {
        saved::rebuild(&mut store, chat).unwrap();
    }
    drop(store);

    let rows = rows(&rusqlite::Connection::open(&path).unwrap());
    // Without it a fixture could miss how the core saves an effect.
    assert!(rows.contains("effect_chat=Blob"), "{rows}");
    let digest = blake3::hash(rows.as_bytes());
    let digest = u32::from_be_bytes(*digest.as_bytes().first_chunk().unwrap());
    assert!(
        CURRENT_VIEW_VERSION == digest,
        "CURRENT_VIEW_VERSION is {digest:#010x}, for\n{rows}"
    );
}
