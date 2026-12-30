//! A program of its own, because the log takes what the whole process says.
#[allow(dead_code, reason = "used by other tests")]
#[path = "support/gated_node.rs"]
mod gated_node;
#[path = "../../test_common.rs"]
mod test_common;
#[path = "support/worker.rs"]
#[allow(dead_code, reason = "used by other tests")]
mod worker;

use gated_node::{Device, hold_disks, network};
use lalia_node::sync::Node;
use lalia_node::{Asked, ChatCommand, ChatFeature, CommandRequest, FeatureLabel, SaveTo};
use lalia_proto::chat::AttachmentRef;
use lalia_proto::roster::{AudienceKind, Role};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};
use test_common::{TestRosterBuilder, seed_aud};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What the app writes into the log that a person can send.
struct Log;

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0 += &format!(" {field}={value:?}");
    }
}

impl Subscriber for Log {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.is_event() && *meta.level() <= Level::WARN && meta.target().starts_with("lalia_")
    }
    fn event(&self, event: &Event<'_>) {
        let mut text = Text(event.metadata().target().to_owned());
        event.record(&mut text);
        let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
        said.push(text.0);
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// The copy of a sent file has begun to read it, and goes on only when what
/// this gives is dropped.
async fn copy_begins(node: &Node, dir: &Path) -> Sender<()> {
    let (chat, path) = (seed_aud(1), dir.join("own/a.txt"));
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "text").unwrap();
    node.set_files_stay(true);
    let number = node.next_draft_file().await.unwrap();
    let draft = node.add_draft_file(number, chat, FeatureLabel::Chat, path.clone(), false);
    let (file, _) = draft.await.unwrap().unwrap();
    let request = CommandRequest {
        chat,
        action_id: "post".to_owned(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Post {
            label: Default::default(),
            text: String::new(),
            reply_to: None,
            requested_ms: None,
            attachments: Some(vec![AttachmentRef {
                blob_hash: file.hash,
                size: file.size,
                name: file.name,
                mime: None,
                blind_ref: None,
                width: None,
                height: None,
            }]),
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };
    node.command::<ChatFeature>(request).await.unwrap();
    node.files_loaded().await.unwrap();
    let key = node.files(&[chat]).remove(0).0.key;
    let hangs = node.only_hung(path, 0);
    let held = hold_disks(node.disk_holds());
    let folder = dir.join("copies").to_str().unwrap().to_owned();
    let to = SaveTo {
        folder,
        is_own: true,
    };
    let asked = node.want_file(key, Some(to)).await.unwrap();
    assert_eq!(asked, Asked::Done);
    let began = tokio::task::spawn_blocking(move || hangs.recv());
    let began = worker::waits("the beginning of the copy", began).await;
    began.unwrap().unwrap();
    held
}

/// A stop wakes whoever waits, and a copy goes on after it. Both ask a writer
/// that takes nothing more. A log with an error in it would send people
/// looking for one.
#[test]
fn an_ordinary_end_says_nothing() {
    tracing::subscriber::set_global_default(Log).unwrap();
    let said = || SAID.lock().unwrap().clone();
    tracing::error!(target: "lalia_test", "heard");
    assert_eq!(said(), ["lalia_test message=heard"]);
    let mut roster = TestRosterBuilder::new(network(), 250)
        .version(1)
        .member(1, Role::Member, true)
        .device(1, 1, true)
        .audience(seed_aud(1), AudienceKind::Channel, &[1]);
    roster.audiences[0].initial_name = Some("general".to_owned());
    for copies in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let device = Device::open(1, dir.path()).await;
            let node = &device.node;
            device.apply(&roster.sign()).await;
            let downloads = dir.path().join("Lalia").to_str().unwrap().to_owned();
            node.start_folders(downloads).await.unwrap();
            node.lists_read().await.unwrap();
            let mut held = None;
            if copies {
                held = Some(copy_begins(node, dir.path()).await);
            }
            node.stop().await.unwrap();
            drop(held);
            let ended = async {
                // The turn that the stop has woken.
                node.lists_read().await.unwrap();
                let mut files = node.watch_files();
                while node.files_move() == Some("a copy") {
                    files.changed().await.unwrap();
                }
            };
            worker::waits("the last steps", ended).await;
            worker::shutdown(node, "device").await;
        });
        assert_eq!(said().len(), 1, "a copy {copies}: {:?}", said());
    }
}
