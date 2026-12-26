//! Search gives exactly the rows of the windows that have the words, newest
//! first. The windows themselves are compared with the model of each feature.
use std::cell::Cell;

use super::*;
use lalia_node::search::{End, Pace, Search, Words};
use lalia_node::{ChatFeature, FeatureDef, ItemStatus, WindowPart, WindowRow};
use lalia_proto::roster::audience_kind_of;

type Rows = BTreeMap<AudienceId, Vec<WindowRow>>;

/// Every drawn text has a number, so most have this in them.
const OFTEN: &str = "1";

/// Every message of a page has this in it until somebody edits it.
pub(super) const IN_PAGE: &str = "of a page";

/// What became of the messages in pages.
pub(super) const PAGE_HITS: [&str; 4] = [
    "found by search in a page",
    "found by search in a page, edited",
    "not found by search in a page, deleted",
    "search found a late key of a page",
];

const SMALL: Pace = Pace {
    turn: 2,
    hits: 1,
    some: 3,
    none: 3,
};

/// One hit is given out, and more of them wait.
const WAITING: Pace = Pace {
    turn: 64,
    hits: 1,
    some: 64,
    none: 64,
};

/// A search that stands still while the history goes on.
#[derive(Default)]
pub(super) struct Asked {
    /// It went on since. Until then the history has time to change its hits.
    used: Cell<bool>,
    search: Option<Search>,
}

impl Asked {
    /// The person asks, and gets one answer. Each search waits for a rest, but
    /// one that stands before too little is asked anew at once.
    pub(super) fn look(&mut self, node: &Node) {
        let used = self.used.take();
        if used || self.search.as_ref().is_none_or(|s| s.checked < 3) {
            let mut search = node.new_search(Words::new(OFTEN), &[]).unwrap();
            let found = node.search::<ChatFeature>(&mut search, WAITING, || true);
            assert!(!matches!(found.unwrap().end, End::Failed(_)));
            self.search = Some(search);
        }
    }

    /// Whatever has changed since, the rest of its hits are messages that
    /// everybody can see here now.
    pub(super) fn go_on(&self, node: &Node, settled: &[AudienceId], seen: &Seen) {
        self.used.set(true);
        let Some(mut search) = self.search.clone() else {
            return;
        };
        let list = listed(node);
        let missing = |a: &&AudienceId| searched(**a) && !list.contains(a);
        assert_eq!(settled.iter().find(missing), None, "a chat not listed");
        let hits = all::<ChatFeature>(node, &mut search);
        seen.many("search went on", hits.len());
        for (chat, row) in &hits {
            assert!(node.trust().unwrap().rights(node.device_id(), *chat).reads);
            if settled.contains(chat) {
                let WindowRow::Item { item_key, .. } = row else {
                    panic!("{row:?}")
                };
                let window = node.window_with_names::<ChatFeature>(
                    *chat,
                    Some(item_key),
                    WindowPart::Newest,
                    1,
                );
                assert_eq!(window.unwrap().page.rows, std::slice::from_ref(row));
                assert!(text(row).is_some_and(|text| text.contains(OFTEN)));
            }
        }
    }
}

impl History {
    /// A search has read a message and not given it out yet. Then it is deleted.
    /// A chat that is being prepared takes the message, but no search looks into
    /// it, and nothing in it can be deleted yet.
    pub(super) async fn delete_waiting_hit(&mut self, i: usize, r: Room, totals: &mut Seen) {
        let text = format!("gone {}", self.posts.len());
        self.post_text(i, r, text.clone(), totals).await;
        let p = &self.peers[i];
        let target = p.message(self.order.last().unwrap().2);
        let mut search = p.node.new_search(Words::new(&text), &[r.a()]).unwrap();
        // Its worker can make it ready meanwhile, but never the other way.
        let status = p.node.chat_state(r.a()).unwrap().0;
        let one = Pace {
            some: 0,
            none: 0,
            ..WAITING
        };
        while search.checked == 0 {
            let found = p.node.search::<ChatFeature>(&mut search, one, || true);
            let found = found.unwrap();
            assert!(found.hits.is_empty(), "{:?}", found.hits);
            if matches!(found.end, End::More) {
                continue;
            }
            // The app says "Nothing found so far." only if it hears of the chat.
            assert!(
                matches!(found.end, End::Done)
                    && search.preparing == 1
                    && matches!(
                        status,
                        ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. }
                    ),
                "{:?}, {} left out, {status:?}",
                found.end,
                search.preparing,
            );
            self.features.seen.count("a search left a chat out");
            return;
        }
        let waits = all::<ChatFeature>(&p.node, &mut search.clone());
        assert_eq!(waits.len(), 1);
        let event = self.next_event();
        let id = (r.a(), self.peers[i].message(event));
        let withdraw = features::delete(id, target);
        let sent = self.send(i, r, Some(event), Ask::Again(&withdraw, false), totals);
        assert!(sent.await.is_some());
        let hits = all::<ChatFeature>(&self.peers[i].node, &mut search);
        assert!(hits.is_empty(), "deleted while it waited");
        self.features.seen.count("a waiting hit went away");
    }
}

/// A search for a message that is here without its key.
pub(super) struct Late {
    search: Search,
    chat: AudienceId,
    entry: (DeviceId, EventId),
    text: String,
}

impl Late {
    /// It has looked into one chat only, the last one, and has the others
    /// before it. `writer` can read the message.
    pub(super) fn ask(
        node: &Node,
        writer: &Node,
        chat: AudienceId,
        entry: (DeviceId, EventId),
    ) -> Option<Self> {
        let chats = listed(node);
        let text = shown(writer, chat, entry)?;
        let words = Words::new(&text);
        if words.is_empty() || !chats.contains(&chat) || chats.last() == Some(&chat) {
            return None;
        }
        let mut search = node.new_search(words, &[]).unwrap();
        let one = Pace {
            some: 0,
            none: 0,
            ..SMALL
        };
        let found = node.search::<ChatFeature>(&mut search, one, || true);
        let found = found.unwrap();
        assert!(found.hits.is_empty() && matches!(found.end, End::More));
        Some(Self {
            search,
            chat,
            entry,
            text,
        })
    }

    /// The same search goes on, if the message can be read now. Somebody can
    /// have changed it before. Then this says nothing.
    pub(super) fn try_on(self, node: &Node, settled: &[AudienceId], seen: &Seen) -> Option<Self> {
        if !settled.contains(&self.chat) {
            return Some(self);
        }
        let text = shown(node, self.chat, self.entry);
        let Some(text) = text else { return Some(self) };
        if text == self.text {
            self.go_on(node, seen);
            seen.count(PAGE_HITS[3]);
        }
        None
    }

    /// The key is here, and the same search goes on.
    pub(super) fn go_on(mut self, node: &Node, seen: &Seen) {
        assert!(shown(node, self.chat, self.entry).is_some());
        let hits = all::<ChatFeature>(node, &mut self.search);
        let late = |(chat, row): &(_, _)| *chat == self.chat && entry_of(row) == Some(self.entry);
        assert!(hits.iter().any(late), "the key came during the search");
        seen.count("search found a late key");
    }
}

fn entry_of(row: &WindowRow) -> Option<(DeviceId, EventId)> {
    match row {
        WindowRow::Item { entry, .. } | WindowRow::NotShown { entry, .. } => *entry,
    }
}

/// The text of this message in the window, if it is one with a text.
fn shown(node: &Node, chat: AudienceId, entry: (DeviceId, EventId)) -> Option<String> {
    let window = node.window_with_names::<ChatFeature>(chat, None, WindowPart::Newest, 1000);
    let rows = window.unwrap().page.rows;
    let row = rows.iter().find(|row| entry_of(row) == Some(entry))?;
    text(row).map(str::to_owned)
}

/// Nobody searches the settings.
fn searched(a: AudienceId) -> bool {
    audience_kind_of(a).chat_screen().is_some()
}

/// The chats that the app is given. A store that a test has written past its
/// node lists none.
fn listed(node: &Node) -> BTreeSet<AudienceId> {
    let channels = node.channels(&[], |_| Default::default()).unwrap();
    assert_eq!(channels.problem, None);
    channels
        .list
        .channels
        .iter()
        .map(|c| c.audience_id)
        .collect()
}

fn text(row: &WindowRow) -> Option<&str> {
    match row {
        WindowRow::Item { view, .. } if view.status == ItemStatus::Shown => view.text.as_deref(),
        WindowRow::Item { .. } | WindowRow::NotShown { .. } => None,
    }
}

fn all<F: FeatureDef>(node: &Node, search: &mut Search) -> Vec<(AudienceId, WindowRow)> {
    let mut hits = Vec::new();
    loop {
        let before = search.checked;
        let found = node.search::<F>(search, SMALL, || true).unwrap();
        // One turn can pass the end by what it reads.
        assert!(search.checked - before <= SMALL.none + 1, "a long answer");
        assert!(found.hits.len() <= SMALL.hits);
        for hit in found.hits {
            let [row] = <[_; 1]>::try_from(hit.page.rows).expect("one row");
            hits.push((hit.chat, row));
        }
        match found.end {
            End::More => {}
            End::Done => return hits,
            end @ (End::Failed(_) | End::Dropped) => panic!("{end:?}"),
        }
    }
}

/// `all_rows` has the whole of each chat that is settled, oldest first.
pub(super) fn check<F: FeatureDef>(
    node: &Node,
    all_rows: &Rows,
    paged: &BTreeSet<MessageRef>,
    seen: &Seen,
) {
    if F::LABEL != ChatFeature::LABEL {
        return;
    }
    let list = listed(node);
    let chats: Vec<_> = (all_rows.keys().copied())
        .filter(|a| searched(*a) && list.contains(a))
        .collect();
    if chats.is_empty() {
        return;
    }
    let mut rows = Vec::new();
    for &chat in &chats {
        for (at, row) in all_rows[&chat].iter().enumerate() {
            if let (Some(text), WindowRow::Item { place, .. }) = (text(row), row) {
                rows.push(((*place, chat, at), text, row));
            }
        }
    }
    rows.sort_unstable_by_key(|(place, ..)| std::cmp::Reverse(*place));
    // A whole text, a part of one, all, none, and two words in any order.
    let mut questions = vec!["1".to_owned(), "2 1".to_owned(), "nowhere".to_owned()];
    questions.extend(rows.last().map(|(_, text, _)| (*text).to_owned()));
    let is_paged = |(device, event_id)| paged.contains(&MessageRef { device, event_id });
    let in_page = |row: &&WindowRow| entry_of(row).is_some_and(is_paged);
    if !paged.is_empty() {
        questions.push(IN_PAGE.to_owned());
        // The search for their first text must not find these.
        let paged = chats.iter().flat_map(|a| &all_rows[a]).filter(in_page);
        let deleted = paged.filter(|row| match row {
            WindowRow::Item { view, .. } => view.status == ItemStatus::Deleted,
            WindowRow::NotShown { .. } => false,
        });
        seen.many(PAGE_HITS[2], deleted.count());
    }
    for question in questions {
        let words = Words::new(&question);
        if words.is_empty() {
            continue;
        }
        let mut search = node.new_search(words, &chats).unwrap();
        let hits = all::<F>(node, &mut search);
        let has = |text: &str| question.split_whitespace().all(|word| text.contains(word));
        let wanted: Vec<_> = (rows.iter())
            .filter(|(_, text, _)| has(text))
            .map(|&((_, chat, _), _, row)| (chat, row.clone()))
            .collect();
        assert_eq!(hits, wanted, "search for {question:?}");
        let count: usize = chats.iter().map(|a| all_rows[a].len()).sum();
        assert_eq!(search.checked, count as u64, "each message is read once");
        assert_eq!(search.preparing, 0);
        seen.many("found by search", hits.len());
        for (_, row) in hits.iter().filter(|(_, row)| in_page(&row)) {
            let first = text(row).is_some_and(|text| text.contains(IN_PAGE));
            seen.count(PAGE_HITS[usize::from(!first)]);
        }
    }
}
