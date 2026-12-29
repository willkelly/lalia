//! T1, T3, T4. The oracle keeps the original input history; no production
//! query supplies its cursor, memberships, timestamps or visible rows.
use super::*;
use lalia_test_fixtures::{EntryChange, old_view};
#[path = "saved_walk.rs"]
mod rebuild;

use saved::Run;

pub(super) fn numbers(tape: &Tape, chat: AudienceId) -> impl Iterator<Item = u64> {
    tape.history
        .numbers()
        .filter_map(move |(id, nr)| (id.0 == chat).then_some(nr))
}

fn write(store: &mut CoreStore, tape: &mut Tape, event: Delivery) {
    tape.record(&event, false);
    receive(store, event);
}

fn root(n: u64) -> Delivery {
    fact(
        FeatureLabel::Chat,
        id(1, n),
        encode(&post(1, format!("item {n}"), None)).unwrap(),
    )
}

fn change(n: usize, target: u64, stamp: i64) -> Delivery {
    let mut e = edit(seed_aud(1), target, stamp);
    e.1.event_id = seed_event(u64::try_from(n).unwrap());
    e
}

#[hegel::test(test_cases = 12, show_statistics = true)]
fn one_key_across_classification_pages(tc: TestCase) {
    // The original quadratic counterexample. Sign in the reverse of
    // receipt order so the final drain must not replay arrival order.
    let mut opaque = vec![root(1)];
    opaque.extend((0..9).map(|i| change(3 + i, 1, i64::try_from(10 - i).unwrap())));
    exercise_with_pages(&tc, opaque, History::OpaqueUpgrade, 2, true);

    // The last full page and the short page move each edit to a distinct
    // ordinary message. Exhaustion costs extra even with just one edit.
    let k = tc.draw(gs::integers::<usize>().min_value(2).max_value(8));
    let rest = tc.draw(gs::integers::<usize>().min_value(0).max_value(k - 1));
    let total = 5 * k + rest;
    // One origin, then a message and an edit per destination. For an
    // even total, repeat the first destination before the measured pages.
    let mut targets: Vec<_> = (2..).take((total - 1) / 2).collect();
    if total.is_multiple_of(2) {
        targets.insert(0, 2);
    }
    move_edits(k, 1, &targets);

    let k = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let count = tc.draw(gs::integers::<usize>().min_value(2 * k + 1).max_value(13));
    let (from, to) = if tc.draw(gs::booleans()) {
        (1, 2)
    } else {
        (2, 1)
    };
    move_edits(k, from, &vec![to; count]);
}

// The former reader placed all edits on one Create. Observe every
// saved row at each commit, including partial selection and drain.
fn move_edits(k: usize, from: u64, targets: &[u64]) {
    let chat = seed_aud(1);
    let count = targets.len();
    // Each destination's edit count and newest timestamp, newest first.
    let mut destinations = BTreeMap::new();
    for (i, &to) in targets.iter().enumerate() {
        let key = model::item(id(1, to));
        let (edits, _) = destinations.entry(key).or_insert((0, count + 2 - i));
        *edits += 1;
    }
    let roots = destinations.len() + 1;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("move.sqlite");
    let mut store = open(&path, k, false);
    let mut tape = Tape::default();
    for n in 1..=u64::try_from(roots).unwrap() {
        write(&mut store, &mut tape, root(n));
    }
    let mut changes = vec![];
    let mut moved = vec![];
    for (i, &to) in targets.iter().enumerate() {
        let nr = roots + 1 + i;
        let stamp = i64::try_from(count + 2 - i).unwrap();
        let old = change(nr, from, stamp);
        write(&mut store, &mut tape, old.clone());
        write(&mut store, &mut tape, old);
        let current = change(nr, to, stamp);
        changes.push((
            EntryChange {
                payload: Some(current.1.payload.clone()),
                stamp: Some(None),
                ..Default::default()
            },
            i64::try_from(nr).unwrap(),
        ));
        moved.push(current);
    }
    let prior = sql::collect(snapshot(&store, None).unwrap()).items;
    assert_eq!(prior.len(), roots);
    drop(store);
    old_view(&path, chat, &changes).unwrap();
    let mut store = open(&path, k, false);
    let total = count + roots;
    let origin_nr = usize::try_from(from).unwrap();
    let mut plan: Vec<_> = (0..=total / k)
        .map(|i| {
            let a = k.min(total - i * k);
            let marks = a.saturating_sub(roots.saturating_sub(i * k));
            // Only the original Create and the edits need a later fold.
            let crossed = i * k + a;
            let held = crossed.saturating_sub(roots) + usize::from(crossed >= origin_nr);
            rebuild::Turn {
                marks,
                ..rebuild::classify(a, held)
            }
        })
        .collect();
    let origin = model::item(id(1, from));
    let mut keys = BTreeMap::from([(origin.clone(), (count + 1, 0, 1))]);
    for (key, &(edits, _)) in &destinations {
        keys.insert(key.clone(), (edits + 1, edits, edits));
    }
    plan.extend(rebuild::folds(k, keys.values().copied()));
    let mut settled = 0;
    let mut input = moved.iter();
    let mut turns = plan.iter();
    rebuild::walk(&mut store, chat, total, k, &plan, |s, _, _, _| {
        let turn = turns.next().unwrap();
        for _ in 0..turn.marks {
            tape.record(input.next().unwrap(), false);
        }
        let raw = sql::collect(snapshot(s, None).unwrap());
        assert_eq!(raw.items.len(), roots);
        assert_eq!(raw.next_nr, i64::try_from(tape.history.nr()).unwrap());
        settled += turn.finished;
        for (index, key) in keys.keys().enumerate() {
            let row = raw.items.iter().find(|r| r.item == *key).unwrap();
            if index >= settled {
                let mut before = prior.iter().find(|r| r.item == *key).unwrap().clone();
                if before.row < 0 && row.row > 0 {
                    // It was an ordinary message. Its new row keeps the place
                    // and the count until it is folded.
                    before.row = row.row;
                    before.data.clear();
                    before.text = None;
                }
                assert_eq!(*row, before);
            } else {
                let text = if *key == origin {
                    format!("item {from}")
                } else {
                    format!("revision {}", destinations[key].1)
                };
                assert_eq!(row.text.as_ref(), Some(&text));
                assert_eq!(
                    u64::try_from(row.changed).unwrap(),
                    tape.history
                        .changed(&(chat, FeatureLabel::Chat, key.clone()))
                        .unwrap()
                );
            }
        }
    });
    assert_eq!((settled, input.len(), turns.len()), (roots, 0, 0));
    check(
        &store,
        &tape,
        Some(&model::view(&tape.facts)),
        &Runs::new(),
        "multi-page MOVE",
    );
    // Every returning edit has a prior mark at its destination. The
    // old mark and current winner can share a page or straddle two.
    drop(store);
    let mut returns = Vec::new();
    let mut changes = vec![];
    for i in 0..moved.len() {
        let prior = change(roots + 1 + i, from, i64::try_from(count + 2 - i).unwrap());
        let nr = total + 2 * (i + 1);
        changes.push((
            EntryChange {
                payload: Some(prior.1.payload.clone()),
                ..Default::default()
            },
            nr.try_into().unwrap(),
        ));
        returns.push(prior);
    }
    old_view(&path, chat, &changes).unwrap();
    let mut store = open(&path, k, false);
    let n = roots + 2 * count;
    let mut plan: Vec<_> = (0..=n / k)
        .map(|i| {
            let a = k.min(n - i * k);
            let hits = (i * k..i * k + a)
                .filter(|&index| index >= roots && (index - roots) % 2 == 1)
                .count();
            rebuild::Turn {
                probes: hits,
                marks: hits,
                ..rebuild::classify(a, i * k + a)
            }
        })
        .collect();
    let mut keys = BTreeMap::from([(origin, (count + 1, count, 1 + 2 * count))]);
    for (key, (edits, _)) in destinations {
        keys.insert(key, (edits + 1, 0, 1));
    }
    plan.extend(rebuild::folds(k, keys.into_values()));
    let mut turns = plan.iter();
    let mut input = returns.iter();
    rebuild::walk(&mut store, chat, n, k, &plan, |s, _, _, _| {
        for _ in 0..turns.next().unwrap().marks {
            tape.record(input.next().unwrap(), false);
        }
        assert_eq!(
            s.max_nr().unwrap(),
            i64::try_from(tape.history.nr()).unwrap()
        );
    });
    assert_eq!((input.len(), turns.len()), (0, 0));
    check(
        &store,
        &tape,
        Some(&model::view(&tape.facts)),
        &Runs::new(),
        "reactivate prior destinations",
    );
}

#[hegel::test(test_cases = 12, show_statistics = true)]
fn last_pending_key_retired_live(tc: TestCase) {
    use lalia_core::{RebuildWorker, StepWorkerOutcome, StoreFault};
    use rebuild::Turn;
    #[derive(Clone, Copy, PartialEq)]
    enum Interrupt {
        None,
        Reopen,
        Regrant,
        Stall,
    }
    use Interrupt::{Regrant, Reopen, Stall};
    let chat = seed_aud(1);
    let now = 0;
    let edit_at = |n, stamp| {
        let mut e = edit(chat, 1, stamp);
        e.1.event_id = seed_event(n);
        e
    };
    let revision = |s: &CoreStore| (s.chat_token(chat), *s.watch_state().borrow());
    {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open(&dir.path().join("tail.sqlite"), 1, false);
        let mut tape = Tape::default();
        write(
            &mut store,
            &mut tape,
            fact(
                FeatureLabel::Chat,
                id(1, 1),
                encode(&post(1, "start".into(), None)).unwrap(),
            ),
        );
        write(&mut store, &mut tape, edit_at(2, 2));
        store
            .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
            .unwrap();
        let mut worker = RebuildWorker::from_store(&store).unwrap();
        let mut plan = vec![
            rebuild::classify(1, 1),
            rebuild::classify(1, 1),
            rebuild::classify(0, 1),
            Turn {
                probes: 1,
                held: 1,
                ..Default::default()
            },
        ];
        plan.extend(rebuild::folds(1, [(3, 2, 1)]));
        for (i, &turn) in plan.iter().enumerate() {
            let before = revision(&store);
            let outcome = worker.step_once(&mut store, now).0;
            let ready = i + 1 == plan.len();
            assert_eq!(
                outcome,
                if ready {
                    StepWorkerOutcome::Finished {
                        chat,
                        skipped_bad_entries: 0,
                    }
                } else {
                    StepWorkerOutcome::Progressed {
                        chat,
                        skipped_bad_entries: 0,
                    }
                }
            );
            turn.check(&worker.observation(&store).unwrap(), chat, 1);
            let run = store.chat_run_state(chat).unwrap().unwrap();
            assert_eq!(
                (run.done_rows, run.total_rows),
                (
                    if ready {
                        4
                    } else if i == 0 {
                        1
                    } else {
                        3
                    },
                    4
                )
            );
            assert_eq!(store.chat_token(chat) > before.0, i < 2 || ready);
            if i == 0 {
                let at = revision(&store);
                write(&mut store, &mut tape, edit_at(3, 3));
                // The chat shows what is written while it is prepared. An own
                // entry that no other device has yet wakes the list too.
                assert_eq!(revision(&store), (at.0 + 1, at.1 + 1));
                assert_eq!(store.chat_run_state(chat).unwrap().unwrap(), run);
            }
        }
        check(
            &store,
            &tape,
            Some(&model::view(&tape.facts)),
            &Runs::new(),
            "probe-only turn",
        );
    }
    let k = tc.draw(gs::integers::<usize>().min_value(2).max_value(4));
    let pages = tc.draw(gs::integers::<usize>().min_value(3).max_value(5));
    for restart in [false, true] {
        // Leave a partially selected Create plus pages*K-1 staged edits.
        // A new generation also leaves one obsolete durable key. Its
        // deletion must use the one spare slot in the last cleanup page.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abandoned.sqlite");
        let mut store = open(&path, k, false);
        let mut tape = Tape::default();
        let n = pages * k + 1;
        write(
            &mut store,
            &mut tape,
            fact(
                FeatureLabel::Chat,
                id(1, 1),
                encode(&post(1, "start".into(), None)).unwrap(),
            ),
        );
        for i in 2..=n {
            write(
                &mut store,
                &mut tape,
                edit_at(i.try_into().unwrap(), i.try_into().unwrap()),
            );
        }
        let mut worker = RebuildWorker::default();
        let begin = |s: &mut CoreStore, w: &mut RebuildWorker| {
            s.start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
                .unwrap();
            w.on_start_rebuild(s, chat, CURRENT_VIEW_VERSION).unwrap();
        };
        let step =
            |s: &mut CoreStore, w: &mut RebuildWorker, turn: Turn, done: usize, finish: bool| {
                let before = s.chat_token(chat);
                let prior = s.chat_run_state(chat).unwrap().unwrap();
                let (outcome, promoted) = w.step_once(s, now);
                assert!(promoted.is_empty());
                assert_eq!(
                    outcome,
                    if finish {
                        StepWorkerOutcome::Finished {
                            chat,
                            skipped_bad_entries: 0,
                        }
                    } else {
                        StepWorkerOutcome::Progressed {
                            chat,
                            skipped_bad_entries: 0,
                        }
                    }
                );
                let metrics = w.observation(s).unwrap();
                turn.check(&metrics, chat, k);
                assert_eq!(metrics.idle, finish);
                let run = s.chat_run_state(chat).unwrap().unwrap();
                assert_eq!(
                    (run.done_rows, run.total_rows),
                    (done.try_into().unwrap(), (2 * n).try_into().unwrap())
                );
                assert_eq!(run.next.is_none(), finish);
                assert_eq!(
                    s.chat_token(chat) > before,
                    finish || run.done_rows != prior.done_rows
                );
                let snap = sql::read(sql::collect(snapshot(s, None).unwrap()));
                assert_eq!(snap.chats[&chat].held, u64::try_from(turn.held).unwrap());
                assert_eq!(snap.items.len(), 1);
                assert_eq!(
                    snap.items[0].text,
                    Some(format!("revision {}", s.max_nr().unwrap()))
                );
            };
        begin(&mut store, &mut worker);
        let classify = |i: usize| rebuild::classify(k.min(n - i * k), n.min((i + 1) * k));
        for i in 0..=pages {
            let turn = classify(i);
            step(&mut store, &mut worker, turn, turn.held, false);
        }
        let plan = rebuild::folds(k, [(n, n - 1, n)]);
        for &turn in &plan[..pages] {
            step(&mut store, &mut worker, turn, n, false);
        }
        if restart {
            begin(&mut store, &mut worker);
        } else {
            write(
                &mut store,
                &mut tape,
                edit_at((n + 1).try_into().unwrap(), (n + 1).try_into().unwrap()),
            );
        }
        for i in 0..pages {
            let last = i + 1 == pages;
            let mut turn = if restart {
                classify(i)
            } else {
                Turn::default()
            };
            turn.discarded = k - usize::from(last);
            turn.obsolete = usize::from(last && restart);
            step(
                &mut store,
                &mut worker,
                turn,
                if restart { turn.held } else { 2 * n },
                last && !restart,
            );
        }
        if restart {
            step(&mut store, &mut worker, classify(pages), n, false);
            for turn in plan {
                step(
                    &mut store,
                    &mut worker,
                    turn,
                    2 * n - turn.held,
                    turn.held == 0,
                );
            }
        }
        check(
            &store,
            &tape,
            Some(&model::view(&tape.facts)),
            &Runs::new(),
            "discarded candidates",
        );
    }
    for (retire, interrupt) in [
        (true, Interrupt::None),
        (true, Reopen),
        (false, Interrupt::None),
        (false, Reopen),
        (false, Regrant),
        (false, Stall),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.sqlite");
        let mut store = open(&path, 2, false);
        store
            .commit_tx_plan(&lalia_core::TxPlan {
                listed: Some(vec![chat]),
                ..Default::default()
            })
            .unwrap();
        let mut tape = Tape::default();
        let root = fact(
            FeatureLabel::Chat,
            id(1, 1),
            encode(&post(1, "start".into(), None)).unwrap(),
        );
        for e in [root, edit_at(2, 3), edit_at(3, 2)] {
            write(&mut store, &mut tape, e);
        }
        store
            .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
            .unwrap();
        let mut worker = RebuildWorker::from_store(&store).unwrap();
        let now = std::cell::Cell::new(0);
        let run = Runs::from([(
            chat,
            Run {
                cap: 3,
                next: 4,
                total: 6,
                held: 3,
            },
        )]);
        let held = |s: &CoreStore, w: &RebuildWorker, t: &Tape| {
            let m = w.observation(s).unwrap();
            assert!(matches!(&m.queue[..], [(c,_,_)] if *c == chat));
            assert_eq!(m.chats[&chat].held, 3);
            check(s, t, Some(&model::view(&t.facts)), &run, "held credits");
        };
        let step =
            |s: &mut CoreStore, w: &mut RebuildWorker, t: &Tape, turn: Turn, k, finish: bool| {
                let before = revision(s);
                let (outcome, promoted) = w.step_once(s, now.get());
                let expected = if finish {
                    StepWorkerOutcome::Finished {
                        chat,
                        skipped_bad_entries: 0,
                    }
                } else {
                    StepWorkerOutcome::Progressed {
                        chat,
                        skipped_bad_entries: 0,
                    }
                };
                assert_eq!(outcome, expected, "{turn:?}");
                let promotion = interrupt == Stall && now.get() == 1000 && turn.history == 2;
                assert_eq!(promoted, if promotion { vec![chat] } else { vec![] });
                turn.check(&w.observation(s).unwrap(), chat, k);
                if turn.held == 3 {
                    held(s, w, t);
                }
                if turn.arrivals == 0 && !finish && !promotion {
                    assert_eq!(revision(s), before, "held page woke a reader");
                } else {
                    let after = revision(s);
                    assert!(after.0 > before.0 && after.1 > before.1);
                }
            };
        // Stop one add short of publication: signed order applies
        // revision 2 before revision 3.
        let page = rebuild::folds(2, [(3, 2, 3)]);
        assert_eq!(page.len(), 3);
        for turn in [
            rebuild::classify(2, 2),
            rebuild::classify(1, 3),
            page[0],
            page[1],
        ] {
            step(&mut store, &mut worker, &tape, turn, 2, false);
        }
        let before = revision(&store);
        write(&mut store, &mut tape, edit_at(3, 2)); // exact duplicate
        write(
            &mut store,
            &mut tape,
            fact(
                FeatureLabel::Chat,
                id(1, 4),
                encode(&post(4, "other".into(), None)).unwrap(),
            ),
        );
        if retire {
            write(&mut store, &mut tape, edit_at(5, 5));
        }
        held(&store, &worker, &tape);
        // Each new entry shows in the chat at once, and an own one wakes the
        // list of chats too. The duplicate wakes neither.
        let new = 1 + u64::from(retire);
        assert_eq!(revision(&store), (before.0 + new, before.1 + new));
        match interrupt {
            Interrupt::None => (),
            Reopen => {
                drop(worker);
                drop(store);
                store = open(&path, 1, false);
                worker = RebuildWorker::from_store(&store).unwrap();
                held(&store, &worker, &tape);
            }
            Regrant => {
                for (version, readable) in [(2, false), (3, true)] {
                    let mut chats = granted().to_vec();
                    chats.retain(|&other| readable || other != chat);
                    super::store::grant(&mut store, version, &chats);
                    assert_eq!(
                        worker.on_access_change(&store, [chat]).unwrap(),
                        (vec![chat], readable)
                    );
                    if !readable {
                        assert_eq!(
                            worker.chat_status(&store, chat).unwrap(),
                            ChatStatus::Denied
                        );
                        assert_eq!(
                            worker.step_once(&mut store, now.get()).0,
                            StepWorkerOutcome::Idle
                        );
                    }
                }
                held(&store, &worker, &tape);
            }
            Stall => {
                let before = sql::collect(snapshot(&store, None).unwrap());
                let screen = store.chat_token(chat);
                store.set_fault(StoreFault::FailNextRebuildChunk(
                    "synthetic store error".into(),
                ));
                assert!(matches!(worker.step_once(&mut store, now.get()).0,
                    StepWorkerOutcome::Stalled {chat:c,error} if c==chat && error.contains("synthetic store error")));
                assert_eq!(sql::collect(snapshot(&store, None).unwrap()), before);
                assert!(
                    store.chat_token(chat) > screen,
                    "the screen stays on preparing"
                );
                now.set(999);
                assert_eq!(
                    worker.step_once(&mut store, now.get()).0,
                    StepWorkerOutcome::Idle
                );
                now.set(1000);
            }
        }
        let k = if interrupt == Reopen { 1 } else { 2 };
        // A live refold leaves only the worker's completion. Otherwise
        // an interrupted attempt repeats selection with the current K.
        let mut rest = if retire {
            vec![Turn::default()]
        } else if interrupt == Interrupt::None {
            vec![page[2]]
        } else {
            rebuild::folds(k, [(3, 2, 3)])
        };
        if matches!(interrupt, Regrant | Stall) || retire && interrupt != Reopen {
            rest[0].discarded = 1;
        }
        for turn in rest {
            step(&mut store, &mut worker, &tape, turn, k, turn.held == 0);
        }
        assert!(!worker.has_pending());
        let saved = sql::read(sql::collect(snapshot(&store, None).unwrap()));
        assert_eq!(saved.chats[&chat].progress, (6, 6));
        check(
            &store,
            &tape,
            Some(&model::view(&tape.facts)),
            &Runs::new(),
            "last obligation",
        );
    }
}

pub(super) fn edit(chat: AudienceId, target: u64, at: i64) -> Delivery {
    let mut event = fact(
        FeatureLabel::Chat,
        id(1, 3),
        encode(&ChatPayload::Edit {
            mentioned_member_ids: None,
            target: id(1, target),
            text: format!("revision {at}"),
            posted_time_ms: at,
            link_preview: None,
            origin: None,
        })
        .unwrap(),
    );
    event.1.chat = chat;
    event
}

pub(super) struct Workload {
    rows: Vec<u64>,
    // Original number -> (item after classification, On candidate).
    members: BTreeMap<u64, (Item, bool)>,
}

pub(super) fn workload(
    tape: &Tape,
    chats: impl IntoIterator<Item = AudienceId>,
    upgrade: bool,
) -> BTreeMap<AudienceId, Workload> {
    chats
        .into_iter()
        .map(|chat| {
            let mut rows: Vec<_> = numbers(tape, chat).collect();
            rows.sort_unstable();
            let mut members = BTreeMap::new();
            for ((id, key), m) in tape.history.memberships() {
                if id.0 == chat {
                    assert!(!upgrade);
                    let on = m.present && is_on(&tape.facts[id]);
                    members.insert(m.nr, (key.clone(), on));
                }
            }
            if upgrade {
                for (&(c, id), f) in &tape.facts {
                    if c != chat {
                        continue;
                    }
                    let (key, _, _) = model::metadata(f.feature, id, &f.payload_cbor);
                    if !key.is_empty() {
                        members.insert(f.arrival, ((chat, f.feature, key), is_on(f)));
                    }
                }
            }
            (chat, Workload { rows, members })
        })
        .collect()
}

fn is_on(f: &Input) -> bool {
    f.feature == FeatureLabel::Chat
        && match decode(&f.payload_cbor) {
            Ok(
                ChatPayload::Edit { .. }
                | ChatPayload::Reaction { .. }
                | ChatPayload::Withdraw { .. }
                | ChatPayload::Vote { .. }
                | ChatPayload::Close { .. },
            ) => true,
            Ok(ChatPayload::Unknown(_)) => matches!(
                model::later(&f.payload_cbor),
                Some((model::Later::Change(_), _))
            ),
            Ok(ChatPayload::Post { .. }) | Err(_) => false,
        }
}

// Freeze every original page before any re-extraction assigns new numbers.
pub(super) fn walk(
    store: &mut CoreStore,
    original: BTreeMap<AudienceId, Workload>,
    k: usize,
    mut observe: impl FnMut(&CoreStore, &Runs, &[u64], &[Item]),
) {
    let mut runs: Runs = original
        .iter()
        .map(|(&chat, work)| (chat, Run::start(work.rows.iter().copied())))
        .collect();
    observe(store, &runs, &[], &[]);
    // An ordinary message is done when the walk reads it. No key is noted.
    let ordinary: BTreeSet<Item> = sql::collect(snapshot(store, None).unwrap())
        .items
        .into_iter()
        .filter(|r| r.row < 0 && !r.is_damage)
        .map(|r| {
            let chat = AudienceId::from_bytes(r.chat.as_slice().try_into().unwrap());
            let feature = FeatureLabel::from_tag(r.feature.try_into().unwrap());
            (chat, feature, r.item)
        })
        .collect();
    for (chat, Workload { rows, mut members }) in original {
        members.retain(|_, (item, _)| !ordinary.contains(item));
        let mut plan = vec![];
        let mut keys = BTreeMap::new();
        for (item, on) in members.values() {
            let (rows, candidates) = keys.entry(item.clone()).or_insert((0, 0));
            *rows += 1;
            *candidates += usize::from(*on);
        }
        let mut held = 0;
        for i in 0..=rows.len() / k {
            let arrivals = &rows[i * k..rows.len().min((i + 1) * k)];
            held += arrivals
                .iter()
                .filter(|nr| members.contains_key(nr))
                .count();
            plan.push(rebuild::classify(arrivals.len(), held));
        }
        let pages = plan.len();
        plan.extend(rebuild::folds(k, keys.values().map(|&(n, d)| (n, d, n))));
        let mut pending: Vec<_> = keys.into_keys().collect();
        let mut slices = plan.iter();
        let mut crossed = 0;
        rebuild::walk(
            store,
            chat,
            rows.len(),
            k,
            &plan,
            |store, done, cursor, _| {
                let turn = slices.next().unwrap();
                pending.drain(..turn.finished);
                let mut run = runs.remove(&chat).unwrap();
                let page = &rows[crossed..crossed + turn.arrivals];
                crossed += page.len();
                if plan.len() - slices.len() >= pages {
                    run.next = run.cap + 1;
                } else if let Some(&last) = page.last() {
                    run.next = last + 1;
                }
                run.held = u64::try_from(turn.held).unwrap();
                assert_eq!(done, 2 * crossed - turn.held);
                let next = (slices.len() > 0).then_some(run);
                assert_eq!(
                    cursor,
                    next.map(|r| (
                        i64::try_from(r.next).unwrap(),
                        i64::try_from(r.cap).unwrap()
                    ))
                );
                if let Some(next) = next {
                    runs.insert(chat, next);
                }
                observe(store, &runs, page, &pending);
            },
        );
        assert!(pending.is_empty());
    }
    assert!(runs.is_empty());
}

// T3 at the saved boundary. The same faults can affect a Create or
// a departure. Keep a healthy sibling, including the destination of
// the move, and visit every cell before reporting mismatches.
// Every cell opens a store of its own several times, so few cases have many
// draws each. Twelve took over 30 seconds on a busy machine.
#[hegel::test(test_cases = 3, show_statistics = true)]
fn saved_row_class_controls_membership_and_count(tc: TestCase) {
    use saved::{Class, PayloadKind, RowShape};
    const K: usize = 10;
    // T3 checks classification across real closes and reopens. On Linux,
    // keep these short-lived files on tmpfs so disk flushes for each cell
    // don't exhaust the generation budget.
    let shm = std::path::Path::new("/dev/shm");
    let root = if cfg!(target_os = "linux") && shm.is_dir() {
        shm.to_owned()
    } else {
        std::env::temp_dir()
    };
    let mut wrong = vec![];
    for departure in [false, true] {
        let nr = if departure { 4 } else { 1 };
        let valid = RowShape {
            chat: 32,
            nr,
            device: 32,
            event: 16,
            mark: i64::from(departure),
            author: !departure,
            signed: (!departure).then_some(0),
            payload: PayloadKind::Known,
        };
        let mut cells = vec![(
            EntryChange {
                nr: Some(nr),
                ..Default::default()
            },
            valid,
        )];
        if !departure {
            // An older version did not count it. The walk does.
            cells.push((
                EntryChange {
                    count: Some(Some(0)),
                    ..Default::default()
                },
                valid,
            ));
            // An older version read another time, and either the count or
            // none. Its place is not where the entry is saved, so it needs a
            // row.
            for count in [Some(1), None] {
                cells.push((
                    EntryChange {
                        stamp: Some(Some(9)),
                        count: Some(count),
                        ..Default::default()
                    },
                    valid,
                ));
            }
            cells.push((
                EntryChange {
                    author: Some(vec![0xff]),
                    ..Default::default()
                },
                RowShape {
                    author: false,
                    ..valid
                },
            ));
        }
        for n in [-1, 0] {
            cells.push((
                EntryChange {
                    nr: Some(n),
                    ..Default::default()
                },
                RowShape { nr: n, ..valid },
            ));
        }
        for n in [0, 1, 31, 33] {
            cells.push((
                EntryChange {
                    chat: Some(vec![0; n]),
                    ..Default::default()
                },
                RowShape { chat: n, ..valid },
            ));
            cells.push((
                EntryChange {
                    device: Some(vec![0; n]),
                    ..Default::default()
                },
                RowShape { device: n, ..valid },
            ));
        }
        for n in [0, 1, 15, 17] {
            cells.push((
                EntryChange {
                    event: Some(vec![0; n]),
                    ..Default::default()
                },
                RowShape { event: n, ..valid },
            ));
        }
        for mark in [-1, 2] {
            cells.push((
                EntryChange {
                    mark: Some(mark),
                    ..Default::default()
                },
                RowShape { mark, ..valid },
            ));
        }
        while !cells.is_empty() {
            let (change, shape) =
                cells.swap_remove(tc.draw(gs::integers::<usize>().max_value(cells.len() - 1)));
            let chat = seed_aud(tc.draw(gs::integers::<u8>().min_value(1).max_value(3)));
            let stamp = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
            let shape = RowShape {
                signed: shape.signed.map(|_| stamp),
                ..shape
            };
            let class = shape.classify();
            let dir = tempfile::tempdir_in(&root).unwrap();
            let path = dir.path().join("saved.sqlite");
            let mut store = open(&path, K, false);
            let mut tape = Tape::default();
            for i in 1..=2 {
                let mut input = fact(
                    FeatureLabel::Chat,
                    id(1, i),
                    encode(&post(stamp, format!("item {i}"), None)).unwrap(),
                );
                input.1.chat = chat;
                write(&mut store, &mut tape, input);
            }
            if departure {
                for i in 1..=2 {
                    write(&mut store, &mut tape, edit(chat, i, 2));
                }
            }
            // Only a message with a second entry has a row that can be left
            // over, so both of its entries lose their chat.
            let joined = !departure && change.chat.is_some();
            let mut changes = vec![(change.clone(), nr)];
            if joined {
                write(&mut store, &mut tape, edit(chat, 1, stamp + 1));
                changes.push((change.clone(), 3));
            }
            drop(store);
            old_view(&path, chat, &changes).unwrap();
            let last = if departure { 5 } else { 2 };
            let max = last + i64::from(joined);
            let mut expected = vec![];
            if departure || class == Class::Assigned {
                expected.push((
                    model::item(id(1, 1)),
                    if class == Class::Departure { 4 } else { 1 },
                    "item 1".to_string(),
                ));
            }
            expected.push((
                model::item(id(1, 2)),
                last,
                if departure { "revision 2" } else { "item 2" }.to_string(),
            ));
            let original = if departure { 4 } else { 2 } + usize::from(joined);
            let lost = if joined {
                2
            } else {
                usize::from(class == Class::Global)
            };
            let total = original - lost;
            for pass in 1..=2 {
                let mut store = open(&path, K, false);
                assert_eq!(store.pending_rebuild_chats().unwrap(), [chat]);
                // Only losing the sole Create's location leaves its old key
                // untouched. A surviving Create or a trusted damage row
                // refolds that key. A second run has nothing left to sweep.
                let stale = usize::from(pass == 1 && joined);
                let mut previous = sql::collect(snapshot(&store, None).unwrap()).items;
                // An ordinary message is done when the walk reads it. One that
                // lost its other entries is ordinary for the second run.
                let ordinary = previous.iter().filter(|r| r.row < 0 && !r.is_damage);
                let misplaced = usize::from(pass == 1 && change.stamp.is_some());
                let noted = total - ordinary.count() + misplaced;
                if misplaced > 0 {
                    // The walk corrects its count before it gets its row.
                    let old = previous.iter_mut().find(|r| r.row == -1).unwrap();
                    old.count = Some(1);
                }
                let mut plan = vec![rebuild::classify(total, noted)];
                if noted > 0 {
                    plan.push(rebuild::Turn {
                        history: noted,
                        ..Default::default()
                    });
                }
                if stale > 0 {
                    plan.push(rebuild::Turn {
                        stale,
                        ..Default::default()
                    });
                }
                rebuild::walk(
                    &mut store,
                    chat,
                    total,
                    K,
                    &plan,
                    |store, progress, cursor, _| {
                        if cursor.is_some() {
                            let page = store.window::<ChatFeature>(chat, None, 50).unwrap();
                            let entries = u64::try_from(total).unwrap();
                            assert!(matches!(
                                page.status,
                                ChatStatus::Preparing { done, total, .. } if (done, total) == (u64::try_from(progress).unwrap(), 2*entries)
                            ));
                            assert_eq!(
                                lalia_core::RebuildWorker::default()
                                    .chat_state(store, chat)
                                    .unwrap()
                                    .1,
                                UnreadCount::Unknown
                            );
                            let raw = sql::collect(snapshot(store, None).unwrap());
                            let shown = prepared_rows(store, chat, &raw.items, 50);
                            sql::window_rows(chat, FeatureLabel::Chat, &shown, page.rows, |_| None);
                            if progress < 2 * total {
                                assert!(
                                    raw.items
                                        .iter()
                                        .filter(|r| !r.is_damage)
                                        .eq(previous.iter().filter(|r| !r.is_damage))
                                );
                                assert_eq!(
                                    raw.items.iter().filter(|r| r.is_damage).count(),
                                    usize::from(matches!(class, Class::Damage { .. }))
                                );
                            } else {
                                assert_eq!(raw.items.len(), expected.len() + stale);
                            }
                        }
                    },
                );
                let global = store.store_damage_rows().unwrap();
                assert_eq!(global.len(), lost, "{change:?}");
                if let Some(row) = global.first() {
                    assert_eq!((row.chat_raw.len(), row.nr), (shape.chat, shape.nr));
                    assert!(!row.reason.is_empty());
                }
                let raw = sql::collect(snapshot(&store, None).unwrap());
                let items = sql::items(raw.items);
                let damage = items
                    .iter()
                    .filter_map(|i| i.own_row().map(|(_, nr, place)| (nr, place)))
                    .collect::<Vec<_>>();
                let want = match class {
                    Class::Damage { place, nr } => vec![(u64::try_from(nr).unwrap(), place)],
                    Class::Global | Class::Departure | Class::Unassigned | Class::Assigned => {
                        vec![]
                    }
                };
                assert_eq!(damage, want, "{change:?} departure={departure} pass={pass}");
                let mut rows: Vec<_> = items
                    .into_iter()
                    .filter(|r| r.own_row().is_none())
                    .map(|r| {
                        assert_eq!(r.chat, chat);
                        let place = store.load_item_place(chat, FeatureLabel::Chat, &r.key);
                        assert_eq!(place.unwrap(), Some(stamp), "{change:?}");
                        (
                            r.key,
                            i64::try_from(r.changed).unwrap(),
                            r.text.unwrap_or_default(),
                        )
                    })
                    .collect();
                rows.sort();
                let facts = raw.entries.len();
                let unread = lalia_core::RebuildWorker::default()
                    .chat_state(&store, chat)
                    .unwrap()
                    .1;
                let highest = store.max_nr().unwrap();
                if rows != expected
                    || unread != lalia_node::UnreadCount::Known(expected.len().try_into().unwrap())
                    || highest != max
                    || facts != original
                {
                    let revisions: Vec<_> = rows.iter().map(|r| r.1).collect();
                    wrong.push((
                        departure,
                        change.clone(),
                        pass,
                        facts,
                        unread,
                        highest,
                        revisions,
                    ));
                }
                if pass == 1 {
                    store
                        .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
                        .unwrap();
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "T3 (departure,field,pass,facts,unread,max,changed): {wrong:?}"
    );
}

// T3/T4. A previous extractor assigned this signed entry to the first
// item. The current one may point elsewhere or leave it unassigned. Fold
// the departure and destination before advancing over the old number.
#[test]
fn changed_extraction_refolds_both_ends_including_no_item() {
    let chat = seed_aud(1);
    let moving = id(1, 3);
    let future = vec![0x82, 0x04, 0xa0];
    assert!(matches!(decode(&future), Ok(ChatPayload::Unknown(_))));
    let mut wrong = vec![];
    for (class, payload) in [
        ("on", edit(chat, 2, 2).1.payload),
        ("create", encode(&post(1, "new".into(), None)).unwrap()),
        ("future", future),
        ("damage", vec![0xff]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("extraction.sqlite");
        let mut store = open(&path, 1, false);
        let mut tape = Tape::default();
        for i in 1..=2 {
            write(
                &mut store,
                &mut tape,
                fact(
                    FeatureLabel::Chat,
                    id(1, i),
                    encode(&post(1, format!("item {i}"), None)).unwrap(),
                ),
            );
        }
        let old = edit(chat, 1, 2);
        write(&mut store, &mut tape, old);
        let current = fact(FeatureLabel::Chat, moving, payload);
        // Only the interpretation changes at upgrade. The old view and
        // membership remain until the run visits the original row.
        drop(store);
        let change = EntryChange {
            payload: Some(current.1.payload.clone()),
            ..Default::default()
        };
        old_view(&path, chat, &[(change, 3)]).unwrap();
        let mut store = open(&path, 1, false);
        // MOVE adds one departure. Its second credit follows the
        // destination when assigned, otherwise the origin.
        // The second message is ordinary, so it is done when the walk reads it.
        let mut plan: Vec<_> = [1, 1, 2].map(|n| rebuild::classify(1, n)).into();
        plan[2].marks = 1;
        plan.push(rebuild::classify(0, 2));
        let assigned = matches!(class, "on" | "create");
        let mut folds =
            BTreeMap::from([(model::item(id(1, 1)), (2, 0, if assigned { 1 } else { 2 }))]);
        match class {
            "on" => {
                folds.insert(model::item(id(1, 2)), (2, 1, 1));
            }
            "create" => {
                folds.insert(model::item(moving), (1, 0, 1));
            }
            _ => {}
        }
        plan.extend(rebuild::folds(1, folds.into_values()));
        let mut slices = plan.iter();
        let mut crossed = 0;
        rebuild::walk(&mut store, chat, 3, 1, &plan, |store, _, cursor, _| {
            crossed += slices.next().unwrap().arrivals;
            assert_eq!(
                cursor,
                (slices.len() > 0).then(|| (i64::try_from(crossed + 1).unwrap(), 3))
            );
            assert_eq!(store.max_nr().unwrap(), if crossed < 3 { 3 } else { 5 });
        });
        tape.record(&current, false);
        // It was signed as a post of the first hour.
        tape.hours.insert((chat, moving), Some(0));
        let expected = model::view(&tape.facts);
        let snapshot = sql::read(sql::collect(snapshot(&store, None).unwrap()));
        let actual: Vec<_> = snapshot
            .entries
            .iter()
            .filter(|r| r.chat == chat && r.id == moving)
            .map(|r| (&r.item, r.mark, r.nr, r.first, r.payload.as_slice()))
            .collect();
        let old_key = model::item(id(1, 1));
        let new_key = model::metadata(current.0, moving, &current.1.payload).0;
        if actual
            != [
                (&old_key, true, 4, 3, &[][..]),
                (&new_key, false, 5, 5, current.1.payload.as_slice()),
            ]
        {
            wrong.push((class, actual.len(), store.max_nr().unwrap()));
            continue;
        }
        check_chat(&snapshot, &tape, &expected, &Runs::new(), class);
        store
            .start_chat_rebuild_version(chat, CURRENT_VIEW_VERSION)
            .unwrap();
        walk(
            &mut store,
            workload(&tape, [chat], false),
            1,
            |store, runs, _, _| {
                assert_eq!(store.max_nr().unwrap(), 5);
                check_chat(
                    &sql::read(sql::collect(lalia_core::snapshot(store, None).unwrap())),
                    &tape,
                    &expected,
                    runs,
                    class,
                );
            },
        );
    }
    assert!(
        wrong.is_empty(),
        "T4 (destination, rows for moved entry, max nr), expected 2 and 5: {wrong:?}"
    );
}
