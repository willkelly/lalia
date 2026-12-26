//! Newest shown name of a mirrored writer. Only the prefix already walked
//! counts: a live arrival below it will be read in its turn.
use crate::{CoreStore, FeatureRegistry, MAX_WINDOW_PAGE_SIZE, RebuildWorker, WindowVerifyCtx};
use anyhow::{Result, ensure};
use lalia_contract::{
    ChatStatus, FeatureDef, ItemRowView, ItemStatus, WindowCursor, WindowPart, WindowRow,
};
use lalia_proto::ids::{AudienceId, NetworkId};
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterName {
    Pending,
    Absent,
    /// As written. Clean before displaying, just like the author of a row.
    Named(String),
}

struct Post {
    writer: u64,
    name: Option<String>,
    at: WindowCursor,
    item: Vec<u8>,
}

fn post(registry: &FeatureRegistry, item: &[u8], view: &ItemRowView) -> Option<Post> {
    if view.status != ItemStatus::Shown {
        return None;
    }
    let ops = registry.ops(FeatureLabel::Chat)?;
    let (writer, name) = crate::guarded(ops.label, item, || (ops.writer)(&view.data)).ok()??;
    Some(Post {
        writer,
        name,
        at: WindowCursor {
            place: view.stamp,
            damage: false,
            tie: crate::names::tie(item),
        },
        item: item.to_vec(),
    })
}

#[derive(Default)]
enum Walk {
    #[default]
    Start,
    Before(WindowCursor),
    Done,
}

#[derive(Default)]
struct Chat {
    walk: Walk,
    winners: BTreeMap<u64, Post>,
    // Only winners have a reverse lookup. A deletion need not name its writer.
    sources: BTreeMap<Vec<u8>, u64>,
}

impl Chat {
    fn insert(&mut self, post: Post) -> bool {
        if let Some(old) = self.winners.get(&post.writer) {
            if old.at > post.at {
                return false;
            }
            self.sources.remove(&old.item);
        }
        self.sources.insert(post.item.clone(), post.writer);
        self.winners.insert(post.writer, post);
        true
    }

    fn change(&mut self, item: &[u8], now: Option<Post>) {
        if let Some(writer) = self.sources.get(item)
            && now
                .as_ref()
                .is_none_or(|post| post.writer != *writer || post.at < self.winners[writer].at)
        {
            // An earlier spelling may be anywhere behind the old winner.
            *self = Self::default();
            return;
        }
        if let Some(post) = now {
            match &self.walk {
                Walk::Start => {}
                Walk::Before(cursor) if post.at < *cursor => {}
                Walk::Before(_) | Walk::Done => {
                    self.insert(post);
                }
            }
        }
    }
}

/// Part of the item transaction. Dropped on rollback.
#[derive(Default)]
pub(crate) struct Report {
    pub(crate) active: bool,
    pub(crate) reset: BTreeMap<AudienceId, bool>,
    pub(crate) damaged: BTreeSet<AudienceId>,
    rows: Vec<(AudienceId, Vec<u8>, Option<Post>)>,
}

impl Report {
    pub(crate) fn item(
        &mut self,
        registry: &FeatureRegistry,
        chat: AudienceId,
        feature: FeatureLabel,
        item: &[u8],
        view: Option<&ItemRowView>,
    ) {
        if self.active && feature == FeatureLabel::Chat {
            let now = view.and_then(|view| post(registry, item, view));
            self.rows.push((chat, item.to_vec(), now));
        }
    }
}

#[derive(Default)]
pub(crate) struct Writers {
    pub(crate) active: bool,
    chats: BTreeMap<AudienceId, Chat>,
    asked: BTreeMap<u64, WriterName>,
    next: Option<AudienceId>,
    changed: watch::Sender<u64>,
}

impl Writers {
    fn answer(chats: &BTreeMap<AudienceId, Chat>, writer: u64) -> Result<WriterName, AudienceId> {
        let mut best = None;
        for (id, chat) in chats {
            if let Some(post) = chat.winners.get(&writer) {
                let key = (&post.at, id);
                if best.is_none_or(|(old, _)| key > old) {
                    best = Some((key, &post.name));
                }
            } else if !matches!(chat.walk, Walk::Done) {
                return Err(*id);
            }
        }
        Ok(best
            .and_then(|(_, name)| name.clone())
            .map_or(WriterName::Absent, WriterName::Named))
    }

    // The first missing writer also tells us which chat to walk. Keep doing
    // that until a requested winner changes, the chat ends or demand changes.
    fn refresh(&mut self) -> bool {
        self.next = None;
        let mut changed = false;
        for (&writer, answer) in &mut self.asked {
            let now = Self::answer(&self.chats, writer).unwrap_or_else(|id| {
                self.next.get_or_insert(id);
                WriterName::Pending
            });
            if *answer != now {
                *answer = now;
                changed = true;
            }
        }
        changed
    }

    fn publish(&mut self) {
        if self.refresh() {
            self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
        }
    }

    pub(crate) fn committed(&mut self, report: Report) {
        if !self.active
            || (report.reset.is_empty() && report.rows.is_empty() && report.damaged.is_empty())
        {
            return;
        }
        for id in report.damaged {
            if let Some(chat) = self.chats.get_mut(&id) {
                *chat = Chat::default();
            }
        }
        for (chat, ready) in report.reset {
            if ready {
                self.chats.insert(chat, Chat::default());
            } else {
                self.chats.remove(&chat);
            }
        }
        for (id, item, now) in report.rows {
            if let Some(chat) = self.chats.get_mut(&id) {
                chat.change(&item, now);
            }
        }
        self.publish();
    }

    pub(crate) fn damaged(&mut self, id: AudienceId) {
        if let Some(chat) = self.chats.get_mut(&id) {
            *chat = Chat::default();
            self.publish();
        }
    }
}

impl CoreStore {
    pub fn watch_writer_names(&self) -> watch::Receiver<u64> {
        self.wakes.writers.borrow().changed.subscribe()
    }

    /// Replace demand, including with an empty slice. No store read.
    pub fn writer_names(&mut self, writers: &[u64]) -> Vec<WriterName> {
        let names = self.wakes.writers.get_mut();
        names.asked = writers.iter().map(|&w| (w, WriterName::Pending)).collect();
        if names.active {
            names.refresh();
        }
        writers.iter().map(|w| names.asked[w].clone()).collect()
    }

    /// One verified window. True if another is wanted. No read or transaction
    /// spans turns; a commit between them can discard the cursor immediately.
    pub fn step_writer_names<F: FeatureDef>(
        &mut self,
        worker: &RebuildWorker,
        network_id: NetworkId,
    ) -> Result<bool> {
        ensure!(F::LABEL == FeatureLabel::Chat, "only chat names writers");
        let names = self.wakes.writers.get_mut();
        if names.asked.is_empty() {
            return Ok(false);
        }
        if !names.active {
            names.chats = self.conn.prepare(
                "SELECT a.chat FROM chat_access a LEFT JOIN chats c ON c.chat=a.chat WHERE c.next IS NULL",
            )?.query_map([], |r| Ok((AudienceId::from_bytes(r.get(0)?), Chat::default())))?
                .collect::<rusqlite::Result<_>>()?;
            names.active = true;
            names.publish();
        }
        let Some(id) = names.next else {
            return Ok(false);
        };
        let cursor = match &names.chats[&id].walk {
            Walk::Start => None,
            Walk::Before(at) => Some(at.clone()),
            Walk::Done => unreachable!(),
        };
        let part = cursor
            .as_ref()
            .map_or(WindowPart::Newest, WindowPart::Before);
        let ctx = WindowVerifyCtx {
            network_id,
            // Leave bad rows out on this page. An integrity error would
            // instead invalidate the prefix and its cursor together.
            show_damaged: true,
        };
        let page =
            self.window_with_worker::<F>(id, worker, None, part, MAX_WINDOW_PAGE_SIZE, Some(ctx))?;
        let names = self.wakes.writers.get_mut();
        if matches!(page.status, ChatStatus::Ready { .. }) {
            let chat = names.chats.entry(id).or_default();
            let mut found = false;
            for row in page.rows.into_iter().rev() {
                if let WindowRow::Item { item_key, view, .. } = row
                    && let Some(post) = post(&self.registry, &item_key, &view)
                {
                    let writer = post.writer;
                    found |= chat.insert(post) && names.asked.contains_key(&writer);
                }
            }
            chat.walk = page.older_cursor.map_or(Walk::Done, Walk::Before);
            if !found && matches!(chat.walk, Walk::Before(_)) {
                return Ok(true);
            }
        } else {
            names.chats.remove(&id);
        }
        names.publish();
        Ok(names.next.is_some())
    }
}
