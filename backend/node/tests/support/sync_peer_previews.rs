//! The signed identities are known before delivery. On a settled device
//! only the facts with lost keys are missing, even after an upgrade.
use super::*;
use lalia_node::sync::app_reader::{Operation, Preview};
use lalia_proto::app::Root;

pub(super) const REQUIRED: [&str; 6] = [
    "App foreign child checked",
    "App different author checked",
    "App reopened opaque",
    "App partial upgrade",
    "App upgraded preview",
    "App forwarded preview",
];

// A live delivery can publish trust while a grant counts signed originals.
// Only a superseded observation calls for another look. A current refusal
// or a stopped writer is a failure of the history.
fn live_writer(
    node: &Arc<Node>,
    chat: AudienceId,
    package: &[u8],
) -> anyhow::Result<Arc<lalia_node::sync::app_writer::Grant>> {
    loop {
        let watch = node.watch_access()?;
        match watch.grant_app(chat, package.to_vec(), 1) {
            Err(_) if !watch.current() => continue,
            result => return result,
        }
    }
}

impl Kit {
    /// Only name roots whose originals this device has seen. Restarts,
    /// missed deliveries and older versions all affect the choice.
    pub(super) async fn click(
        &mut self,
        p: &Peer,
        chat: AudienceId,
        name: MessageRef,
        mut pick: Pick,
    ) -> Option<Written> {
        use lalia_node::sync::app_writer::AppAction;
        use lalia_proto::app::{self, Cause};
        use lalia_proto::wire::encode;

        let version = Version::of(p);
        if !version.known.contains(&FeatureLabel::App) {
            return None;
        }
        let before = Device::read(&p.node, &version, self, None);
        if !before.ready(chat) {
            return None;
        }
        let package = [[7; 32].as_slice(), b"board"].concat();
        let here = before.tape.live_numbers();
        let mut roots = Vec::new();
        for (&key, &hash) in &self.app_ids {
            if key.0 == chat
                && here.contains_key(&key)
                && let Some(item) = self.app_item(key)
                && item.root.is_none()
                && item.format == 1
                && *item.package == package
            {
                roots.push(Root {
                    audience: chat,
                    device: key.1.device,
                    event: key.1.event_id,
                    hash,
                });
            }
        }
        let root = pick.of(&roots).filter(|_| pick.next(4) != 0);
        // The peer suite counts originals and changes under these two labels.
        let (command, kind) = if root.is_some() {
            ("Apply", 1)
        } else {
            ("Start", 0)
        };
        let data = pick.0.to_be_bytes().to_vec();
        let links: Vec<_> = pick
            .of(&roots)
            .filter(|id| Some(*id) != root)
            .into_iter()
            .collect();
        let body = app::Body::encode(&data, &links).unwrap();
        let action = AppAction::Record {
            root,
            kind,
            data,
            links,
        };
        if action.starts() {
            p.node
                .acknowledge_readers(chat, lalia_node::sync::readers::ReaderKind::Records)
                .await
                .unwrap();
        }
        let grant = live_writer(&p.node, chat, &package).unwrap();
        let send = || async {
            let answer = grant
                .click(hex::encode(name.event_id.as_bytes()), action.clone())
                .await?;
            if let CommandOutcome::Refused(CommandRefusal::StoreError(why)) = answer {
                return Err(anyhow::anyhow!(why));
            }
            Ok(answer)
        };
        let answer = p.act("commit", send).await;
        let CommandOutcome::Done {
            device,
            event_id,
            nr,
            replayed: false,
        } = answer
        else {
            panic!("App {command}: {answer:?}");
        };
        assert_eq!(device, name.device);
        let id = (chat, MessageRef { device, event_id });
        let after = Device::read(&p.node, &version, self, Some(id));
        let nr = u64::try_from(nr).unwrap();
        assert_eq!(after.tape.live_numbers()[&id], nr);
        // Arrivals while the click was queued also set the top place.
        let places = after
            .saved
            .entries
            .iter()
            .filter(|e| e.chat == chat && e.feature == FeatureLabel::App && e.nr < nr)
            .map(|e| self.stamps[&(chat, e.id)]);
        let stamp = model::stamp(p.now, model::Rule::Follow(model::top(p.now, places))).unwrap();
        let value = encode(&app::Operation {
            stamp_ms: stamp,
            package: &package,
            format: 1,
            kind,
            body: &body,
            root,
            cause: Some(Cause::Click),
        })
        .unwrap();
        let item = Some(Key(chat, FeatureLabel::App, chat::plain::item(id.1)));
        let fact = Fact { id, item, value };
        assert_eq!(after.tape.winner(&id), Some(&fact), "signed App {command}");
        let written = Written {
            stamp,
            feature: "App",
            command,
            fact,
            early: false,
            overtaken: false,
            cases: Vec::new(),
            files: Vec::new(),
        };
        self.record(&written);
        Some(written)
    }

    pub fn signed_app(&mut self, id: Id, hash: EntryHash) {
        assert!(self.app_ids.insert(id, hash).is_none());
    }

    fn app_item(&self, key: Id) -> Option<lalia_node::AppItem> {
        let op = chat::plain::app::operation(&self.facts[&key].value).ok()?;
        Some(op.shown(fixture_author(key.1.device)))
    }

    // Pick a real association for the partial upgrade. Neither a stale
    // reference nor a reference to another child can stand for a lost root.
    pub(super) fn app_parent(&self, child: Id) -> Option<Root> {
        if !self.app_ids.contains_key(&child) || self.sent_twice(child) {
            return None;
        }
        let child_item = self.app_item(child)?;
        let root = child_item.root?;
        let message = MessageRef {
            device: root.device,
            event_id: root.event,
        };
        let key = (root.audience, message);
        if root.audience != child.0 || self.app_ids.get(&key) != Some(&root.hash) {
            return None;
        }
        let parent = self.app_item(key)?;
        (parent.root.is_none()
            && parent.format == child_item.format
            && parent.package == child_item.package)
            .then_some(root)
    }

    pub(super) fn check_previews(&self, node: &Node, chat: AudienceId, locked: &BTreeSet<Id>) {
        let mut shown = Vec::new();
        let mut notice = false;
        for (&key, &hash) in &self.app_ids {
            let (audience, message) = key;
            if audience != chat || locked.contains(&key) {
                continue;
            }
            // A restored writer can reuse an App event for Chat. The
            // winner then contributes neither an App root nor a notice.
            if matches!(self.facts[&key].item, Some(Key(_, FeatureLabel::Chat, _))) {
                continue;
            }
            let id = Root {
                audience,
                device: message.device,
                event: message.event_id,
                hash,
            };
            if let Some(item) = self.app_item(key) {
                shown.push(Operation {
                    id,
                    item,
                    links: vec![],
                });
            } else {
                assert_eq!(node.app_preview(chat, id).unwrap(), Preview::Incomplete);
                notice = true;
            }
        }
        // The settled facts predict each link independently of the reader's
        // lookup and of the grouping reference.
        let originals: Vec<_> = shown
            .iter()
            .filter(|op| op.item.root.is_none())
            .filter_map(|op| {
                lalia_proto::app::Body::read(op.item.body.as_deref()?)?;
                Some((op.id, op.item.package.clone()))
            })
            .collect();
        for op in &mut shown {
            if let Some(body) = op
                .item
                .body
                .as_deref()
                .and_then(|bytes| lalia_proto::app::Body::read(bytes))
            {
                op.links = body
                    .links
                    .into_iter()
                    .map(|link| {
                        (link != op.id
                            && Some(link) != op.item.root
                            && originals
                                .iter()
                                .any(|(id, package)| *id == link && *package == op.item.package))
                        .then_some(link)
                    })
                    .collect();
            }
        }
        // The random history sends at most seven pairs and seven clicks. The separate
        // limit history tests selection when a preview cannot fit them.
        shown.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
        for first in &shown {
            let answer = node.app_preview(chat, first.id).unwrap();
            if first.item.root.is_some() {
                assert_eq!(answer, Preview::Pending);
                continue;
            }
            if notice {
                assert_eq!(answer, Preview::Incomplete);
                continue;
            }
            let Preview::Read {
                root,
                children,
                oversized,
                overflow,
            } = answer
            else {
                panic!("missing App preview: {answer:?}");
            };
            assert_eq!(&*root, first);
            let expected = shown.iter().filter(|op| {
                op.item.root == Some(first.id)
                    && op.item.format == first.item.format
                    && op.item.package == first.item.package
            });
            assert!(children.iter().eq(expected), "App preview associations");
            assert!(!overflow);
            let mut all = std::iter::once(first).chain(&children);
            assert_eq!(oversized, all.any(|op| op.item.size > 1024));
            self.seen.many("App child checked", children.len());
            let foreign = children
                .iter()
                .filter(|op| op.id.device != node.device_id());
            self.seen.many("App foreign child checked", foreign.count());
            let others = children
                .iter()
                .filter(|op| op.item.author != first.item.author);
            self.seen
                .many("App different author checked", others.count());
        }
    }
}
