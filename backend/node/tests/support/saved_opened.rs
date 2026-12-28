//! T1b: a chat that somebody opens while the chats are prepared again. The
//! pages from before the run say what has to be seen.
use super::*;
use lalia_core::{EntryVisits, RebuildWorker, StepWorkerOutcome, StoreFault};
use lalia_node::{MAX_WINDOW_PAGE_SIZE, WindowPage, WindowPart, WindowRow};

struct Screen {
    store: CoreStore,
    worker: RebuildWorker,
    tape: Tape,
    now: u64,
}

fn key(row: &WindowRow) -> Option<&[u8]> {
    match row {
        WindowRow::Item { item_key, .. } => Some(item_key),
        WindowRow::NotShown { item_key, .. } => (!item_key.is_empty()).then_some(item_key),
    }
}

/// Lines for entries that cannot be shown come with the walk.
fn items(page: WindowPage) -> Vec<WindowRow> {
    let rows = page.rows.into_iter();
    rows.filter(|row| key(row).is_some()).collect()
}

impl Screen {
    fn page(&self, chat: AudienceId) -> WindowPage {
        let page = self.store.window_with_worker::<ChatFeature>(
            chat,
            &self.worker,
            None,
            WindowPart::Newest,
            MAX_WINDOW_PAGE_SIZE,
            None,
        );
        page.unwrap()
    }

    fn step(&mut self) -> Option<AudienceId> {
        match self.worker.step_once(&mut self.store, self.now).0 {
            StepWorkerOutcome::Idle => None,
            StepWorkerOutcome::Progressed { chat, .. }
            | StepWorkerOutcome::Finished { chat, .. } => Some(chat),
            other @ (StepWorkerOutcome::Stalled { .. } | StepWorkerOutcome::AlreadyDone { .. }) => {
                panic!("{other:?}")
            }
        }
    }

    /// The next turn is lost at its commit. After the delay the chat goes on.
    fn fail(&mut self, chat: AudienceId) {
        let stands = items(self.page(chat));
        self.store
            .set_fault(StoreFault::FailNextRebuildChunk("disk busy".into()));
        let (outcome, _) = self.worker.step_once(&mut self.store, self.now);
        assert!(
            matches!(&outcome, StepWorkerOutcome::Stalled { chat: c, error }
                if *c == chat && error.contains("disk busy")),
            "{outcome:?}"
        );
        let page = self.page(chat);
        assert!(matches!(page.status, ChatStatus::Stalled { .. }));
        assert!(page.has_more && page.older_cursor.is_none() && page.arrival == 0);
        assert_eq!(items(page), stands, "a lost turn changed the rows");
        self.now = self.worker.next_due_ms().unwrap();
    }

    fn visits(&self) -> EntryVisits {
        self.worker.observation(&self.store).unwrap().total_visits
    }

    /// The newest rows of `whole`, without a gap. Those of `written` have
    /// changed since. Whether all of them are there.
    fn check(&self, chat: AudienceId, whole: &[WindowRow], written: &BTreeSet<Vec<u8>>) -> bool {
        let page = self.page(chat);
        let preparing = matches!(page.status, ChatStatus::Preparing { .. });
        if preparing {
            assert!(page.has_more && page.older_cursor.is_none());
            assert_eq!(page.arrival, 0, "nothing can be read in a part of a page");
        }
        let rows = items(page);
        let behind = whole
            .len()
            .checked_sub(rows.len())
            .expect("more rows than there were");
        for (row, before) in rows.iter().zip(&whole[behind..]) {
            assert_eq!(key(row), key(before), "a gap in the newest rows");
            assert!(
                row == before || written.contains(key(row).unwrap()),
                "{row:?} was {before:?}"
            );
        }
        assert!(preparing || behind == 0, "a ready page lacks rows");
        behind == 0
    }

    fn entries_of(&self, chat: AudienceId, rows: &[WindowRow]) -> u64 {
        let on_page: BTreeSet<_> = rows.iter().filter_map(key).collect();
        let all = self.tape.history.memberships();
        let these = all
            .keys()
            .filter(|(id, item)| id.0 == chat && on_page.contains(item.2.as_slice()));
        these.count().try_into().unwrap()
    }
}

/// Every chat is prepared again, with one open; another one is opened after a
/// few turns, and somebody writes there before its page stands.
pub(super) fn opened(tc: &TestCase, store: CoreStore, tape: Tape, chats: &BTreeSet<AudienceId>) {
    let worker = RebuildWorker::from_store(&store).unwrap();
    let mut s = Screen {
        store,
        worker,
        tape,
        now: 0,
    };
    let pages: BTreeMap<_, _> = chats.iter().map(|&c| (c, items(s.page(c)))).collect();
    let names: Vec<_> = chats.iter().copied().collect();
    let pick = || names[tc.draw(gs::integers::<usize>().max_value(names.len() - 1))];
    let (first, second) = (pick(), pick());
    let rows = s.page(second).rows;
    let is_item = |row: &WindowRow| key(row).is_some();
    if let (Some(oldest), Some(newest)) = (
        rows.iter().position(is_item),
        rows.iter().rposition(is_item),
    ) && rows[oldest..newest].iter().any(|row| {
        matches!(
            row,
            WindowRow::NotShown {
                why: NotShown::Newer,
                ..
            }
        )
    }) {
        tc.event("a line of a later version inside the page to prepare");
    }
    for &chat in chats {
        s.store
            .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
            .unwrap();
    }
    s.worker = RebuildWorker::from_store(&s.store).unwrap();
    s.worker.show(vec![first]);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(12)) {
        s.step();
    }
    let chat = second;
    let mut whole = pages[&chat].clone();
    let mut written = BTreeSet::new();
    s.worker.show(vec![chat, first]);
    let before = s.visits();
    let mut write_at = tc.draw(gs::optional(gs::integers::<usize>().max_value(3)));
    // Late enough to meet an item that is begun.
    let mut fail_at = tc.draw(gs::optional(gs::integers::<usize>().max_value(3)));
    let mut turns = 0;
    let (mut writes, mut failures) = (0, 0);
    while !s.check(chat, &whole, &written) {
        // Rows go by the signed time. Below a row of the last millisecond that
        // can be signed there is no place for a new one.
        let below = whole.last().map_or(5, |row| match row {
            WindowRow::Item { place, .. } | WindowRow::NotShown { place, .. } => place + 1,
        });
        let last = below > crate::saved::MAX_STAMP;
        if write_at == Some(turns) {
            write_at = None;
            let newest = whole.last().and_then(|row| match row {
                WindowRow::Item { entry, .. } => *entry,
                WindowRow::NotShown { .. } => None,
            });
            // A reaction to a row of the page, or a new row below all others.
            let payload = match newest {
                None if last => continue,
                Some((device, event_id)) if tc.draw(gs::booleans()) || last => {
                    tc.event("reaction while the first page is prepared");
                    written.extend(whole.last().and_then(key).map(<[u8]>::to_vec));
                    ChatPayload::Reaction {
                        posted_time_ms: 9_000,
                        target: MessageRef { device, event_id },
                        emoji: "🙂".into(),
                        desired: ReactionState::Present,
                    }
                }
                _ => {
                    tc.event("post while the first page is prepared");
                    post(253_402_300_799_999, "now".into(), None)
                }
            };
            let posts = matches!(payload, ChatPayload::Post { .. });
            let mut event = fact(FeatureLabel::Chat, id(2, 9_000), encode(&payload).unwrap());
            event.1.chat = chat;
            s.tape.record(&event, false);
            receive(&mut s.store, event);
            writes += 1;
            if posts {
                let row = items(s.page(chat))
                    .pop()
                    .expect("a new post is seen at once");
                assert_eq!(key(&row), Some(&*model::item(id(2, 9_000))));
                whole.push(row);
                let all = whole.len();
                whole.drain(..all.saturating_sub(MAX_WINDOW_PAGE_SIZE));
            }
            continue;
        }
        if fail_at == Some(turns) {
            fail_at = None;
            tc.event(match turns {
                0 => "the first turn of the page fails",
                _ => "a later turn of the page fails",
            });
            s.fail(chat);
            failures += 1;
        }
        assert_eq!(
            s.step(),
            Some(chat),
            "another chat went before the opened one"
        );
        turns += 1;
    }
    let after = s.visits();
    assert_eq!(
        after.arrivals, before.arrivals,
        "the walk went before the first page"
    );
    // Each entry is read once and its winner taken out once, all of it
    // again after a write or a lost turn.
    let work = after.history + after.drained - before.history - before.drained;
    let page = s.entries_of(chat, &whole);
    assert!(
        work <= 2 * page * (1 + writes + failures),
        "{work} entries for a page made of {page}"
    );
    tc.event(match turns {
        0 => "first page: stood",
        1 => "first page: one turn",
        _ => "first page: more turns",
    });
    let posts = s.tape.facts.iter().filter(|(_, f)| is_post(f));
    let posts: Vec<_> = posts.map(|(&key, f)| (key, f.arrival)).collect();
    // Something comes to a message on either side of the walk.
    let turns = gs::vecs(gs::integers::<u64>().max_value(12)).max_size(3);
    let turns: BTreeSet<_> = tc.draw(turns).into_iter().collect();
    for n in 0.. {
        if turns.contains(&n) && !posts.is_empty() {
            let ((chat, target), nr) = posts[tc.draw(gs::integers().max_value(posts.len() - 1))];
            let run = s.store.chat_run_state(chat).unwrap().unwrap();
            tc.event(match run.next {
                Some(next) if u64::try_from(next).unwrap() > nr => "written behind the walk",
                Some(_) => "written in front of the walk",
                None => "written after the walk",
            });
            let (from, payload) = if tc.draw(gs::booleans()) {
                let text = format!("changed {n}");
                let edit = ChatPayload::Edit {
                    mentioned_member_ids: None,
                    target,
                    text,
                    posted_time_ms: 9_500,
                    link_preview: None,
                    origin: None,
                };
                (target.device, edit)
            } else {
                let reaction = ChatPayload::Reaction {
                    posted_time_ms: 9_500,
                    target,
                    emoji: "🙂".into(),
                    desired: ReactionState::Present,
                };
                (id(2, 0).device, reaction)
            };
            let from = MessageRef {
                device: from,
                event_id: seed_event(9_100 + n),
            };
            let mut event = fact(FeatureLabel::Chat, from, encode(&payload).unwrap());
            event.1.chat = chat;
            s.tape.record(&event, false);
            receive(&mut s.store, event);
            written.insert(model::item(target));
        }
        if s.step().is_none() {
            break;
        }
        s.check(chat, &whole, &written);
    }
    let view = model::view(&s.tape.facts);
    check(
        &s.store,
        &s.tape,
        Some(&view),
        &Runs::new(),
        "opened while prepared",
    );
}

/// Far more entries than a page has, in more than one chat.
#[hegel::test(test_cases = 12, show_statistics = true)]
fn an_opened_chat_costs_only_its_page(tc: TestCase) {
    let k = tc.draw(gs::integers::<usize>().min_value(1).max_value(60));
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir.path().join("store.sqlite"), k, false);
    let mut tape = Tape::default();
    let chats = BTreeSet::from([seed_aud(1), seed_aud(2)]);
    for &chat in &chats {
        let posts = tc.draw(gs::integers::<u64>().min_value(60).max_value(200));
        let mut write = |event, payload: ChatPayload| {
            let payload = encode(&payload).unwrap();
            let mut event = fact(FeatureLabel::Chat, event, payload);
            event.1.chat = chat;
            tape.record(&event, false);
            receive(&mut store, event);
        };
        for n in 1..=posts {
            // Some come late, so the newest rows are not the newest entries.
            let late = n % 7 == 0;
            let at = i64::try_from(if late { n / 2 } else { n }).unwrap();
            write(id(1, n), post(at, format!("item {n}"), None));
        }
        for n in 0..tc.draw(gs::integers::<u64>().max_value(80)) {
            let target = id(1, posts - n % 4);
            write(
                id(2, n + 1),
                ChatPayload::Reaction {
                    posted_time_ms: 1_000,
                    target,
                    emoji: format!("{n}"),
                    desired: ReactionState::Present,
                },
            );
        }
    }
    opened(&tc, store, tape, &chats);
}
