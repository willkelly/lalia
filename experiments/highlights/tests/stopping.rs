//! Simulation of doc/design/extension-stop.md. No host, files or workers.
use hegel::{TestCase, generators as gs};
use std::collections::VecDeque;
use std::rc::Rc;

type CopyId = u8;
type Ticket = Rc<()>;

struct Run {
    copy: CopyId,
    after: usize,
    queue: VecDeque<usize>,
    busy: Option<usize>,
    paused: bool,
    failures: usize,
}

#[derive(Default)]
struct Round {
    deadline: u64,
    votes: Vec<(CopyId, Option<bool>)>,
    result: Option<bool>,
}

impl Round {
    fn settle(&mut self) {
        if self.result.is_none() && self.votes.iter().all(|(_, vote)| vote.is_some()) {
            self.result = Some(self.votes.iter().any(|(_, vote)| *vote == Some(true)));
        }
    }

    fn retire(&mut self, copy: CopyId) {
        self.votes.retain(|(id, _)| *id != copy);
        self.settle();
    }
}

struct Host {
    approved: Vec<CopyId>,
    start: Ticket,
    warming: bool,
    runs: Vec<Run>,
    stopping: Vec<CopyId>,
    rounds: Vec<Round>,
    arrival: usize,
}

impl Host {
    fn approved(copies: &[CopyId]) -> Self {
        Self {
            approved: copies.to_vec(),
            start: Rc::new(()),
            warming: false,
            runs: vec![],
            stopping: vec![],
            rounds: vec![],
            arrival: 0,
        }
    }

    fn begin(&mut self, button: &Ticket) -> bool {
        if !Rc::ptr_eq(button, &self.start)
            || self.warming
            || !self.runs.is_empty()
            || !self.stopping.is_empty()
            || self.approved.is_empty()
        {
            return false;
        }
        self.warming = true;
        true
    }

    fn ready(&mut self, button: &Ticket) {
        if self.warming && Rc::ptr_eq(button, &self.start) {
            self.warming = false;
            for &copy in &self.approved {
                self.runs.push(Run {
                    copy,
                    after: self.arrival,
                    queue: VecDeque::new(),
                    busy: None,
                    paused: false,
                    failures: 0,
                });
            }
        }
    }

    fn change(&mut self, copy: CopyId) {
        self.retire(copy);
        self.join();
        assert!(self.can_publish(copy), "published before exit");
    }

    fn can_publish(&self, copy: CopyId) -> bool {
        !self.stopping.contains(&copy) && !self.runs.iter().any(|run| run.copy == copy)
    }

    fn retire(&mut self, copy: CopyId) {
        if !self.approved.contains(&copy) {
            return;
        }
        if self.warming {
            self.stopping.extend(&self.approved);
        } else if self.runs.iter().any(|run| run.copy == copy) {
            self.stopping.push(copy);
        }
        self.approved.retain(|&id| id != copy);
        self.start = Rc::new(());
        self.warming = false;
        self.runs.retain(|run| run.copy != copy);
        for round in &mut self.rounds {
            round.retire(copy);
        }
    }

    fn join(&mut self) -> Vec<CopyId> {
        std::mem::take(&mut self.stopping)
    }

    fn stop(&mut self) {
        // An authority change invalidates the entire open decision before
        // we start tearing down individual runs, in any order.
        for round in &mut self.rounds {
            round.result.get_or_insert(false);
        }
        for id in self.approved.clone() {
            self.retire(id);
        }
    }

    // Two waiting places make a full FIFO common in short histories.
    fn offer(&mut self, now: u64) -> usize {
        self.arrival += 1;
        self.observed(self.arrival, now)
    }

    fn observed(&mut self, nr: usize, now: u64) -> usize {
        let item = self.rounds.len();
        let mut round = Round {
            deadline: now + 50,
            ..Round::default()
        };
        for run in &mut self.runs {
            if nr <= run.after {
                continue;
            }
            run.after = nr;
            if !run.paused && run.queue.len() < 2 {
                run.queue.push_back(item);
                round.votes.push((run.copy, None));
            }
        }
        round.settle();
        self.rounds.push(round);
        item
    }

    fn dispatch(&mut self, id: CopyId, now: u64) -> Option<usize> {
        let run = self.runs.iter_mut().find(|run| run.copy == id)?;
        if run.busy.is_some() || run.paused {
            return None;
        }
        while let Some(item) = run.queue.pop_front() {
            let round = &mut self.rounds[item];
            if now < round.deadline {
                run.busy = Some(item);
                return Some(item);
            }
            round.retire(id);
        }
        None
    }

    fn reply(&mut self, id: CopyId, item: usize, mark: bool, now: u64) {
        self.answer(id, item, Some(mark), now);
    }

    fn advance(&mut self, now: u64) {
        for run in &mut self.runs {
            if let Some(item) = run.busy
                && now >= self.rounds[item].deadline
            {
                run.busy = None;
                run.paused = true;
                self.rounds[item].retire(run.copy);
            }
            while let Some(&item) = run.queue.front() {
                if !run.paused && now < self.rounds[item].deadline {
                    break;
                }
                run.queue.pop_front();
                self.rounds[item].retire(run.copy);
            }
        }
    }

    fn answer(&mut self, id: CopyId, item: usize, mark: Option<bool>, now: u64) {
        let Some(run) = self.runs.iter_mut().find(|run| run.copy == id) else {
            return;
        };
        if run.busy != Some(item) {
            return;
        }
        run.busy = None;
        let round = &mut self.rounds[item];
        let (_, answer) = round.votes.iter_mut().find(|(who, _)| *who == id).unwrap();
        *answer = Some(mark == Some(true) && now < round.deadline);
        round.settle();
        run.failures = if mark.is_some() { 0 } else { run.failures + 1 };
        if now >= round.deadline || run.failures == 3 {
            run.paused = true;
            for queued in run.queue.drain(..) {
                self.rounds[queued].retire(id);
            }
        }
    }
}

fn running(ids: &[CopyId]) -> Host {
    let mut host = Host::approved(ids);
    let start = host.start.clone();
    assert!(host.begin(&start));
    host.ready(&start);
    host
}

#[test]
fn changing_the_selection_during_startup() {
    let mut host = Host::approved(&[3, 1, 2]);
    let old = host.start.clone();
    assert!(host.begin(&old));
    host.change(4);
    assert!(
        host.warming && Rc::ptr_eq(&old, &host.start),
        "unrelated install"
    );
    host.change(1);
    assert_eq!(host.approved, [3, 2], "surviving permissions");
    assert!(!host.warming, "partial startup");
    assert!(!host.begin(&old), "expired start");
    let fresh = host.start.clone();
    assert!(host.begin(&fresh));
    host.ready(&old);
    assert!(host.runs.is_empty(), "late prewarm");
    host.offer(7);
    host.ready(&fresh);
    assert_eq!(host.runs.len(), 2);
    host.observed(1, 8);
    assert_eq!(host.dispatch(2, 9), None, "arrival boundary");
    let next = host.offer(10);
    host.change(3);
    assert_eq!(host.runs.len(), 1, "surviving run");
    assert_eq!(host.dispatch(2, 11), Some(next), "survivor queue");
    host.reply(2, next, false, 12);
    host.observed(2, 13);
    assert_eq!(host.dispatch(2, 14), None, "replayed arrival");
    host.stop();
    assert!(host.runs.is_empty() && host.approved.is_empty(), "stop all");
    assert!(!host.begin(&fresh));
}

#[test]
fn votes_belong_to_one_open_round() {
    let mut host = running(&[1, 2, 3]);
    for item in 0..2 {
        assert_eq!(host.offer(0), item);
        for id in 1..=3 {
            assert_eq!(host.dispatch(id, 0), Some(item));
        }
        host.reply(1, item, true, 1);
        host.reply(2, item, false, 2);
        if item == 0 {
            host.reply(3, item, false, 3);
        }
    }
    host.change(1);
    host.reply(1, 1, true, 4);
    assert_eq!(host.rounds[0].result, Some(true), "completed decision");
    assert_eq!(host.rounds[1].result, None, "pending survivor");
    host.reply(3, 1, false, 5);
    assert_eq!(host.rounds[1].result, Some(false), "retired vote");
    let next = host.offer(6);
    assert_eq!(host.dispatch(1, 7), None, "retired input");
    assert_eq!(host.dispatch(2, 7), Some(next));
    host.change(2);
    host.change(2);
    host.reply(2, next, true, 8);
    assert_eq!(host.rounds[next].result, None, "double completion");
    host.change(3);
    assert_eq!(host.rounds[next].result, Some(false), "stranded round");

    let mut host = running(&[1, 2]);
    let open = host.offer(0);
    assert_eq!(host.dispatch(2, 0), Some(open));
    host.reply(2, open, true, 1);
    host.stop();
    assert_eq!(host.rounds[open].result, Some(false), "access lost");
}

#[test]
fn a_full_queue_and_a_timeout_are_local() {
    let mut host = running(&[1, 2, 3]);
    for i in 0..4 {
        host.offer(0);
        assert_eq!(host.dispatch(2, 0), Some(i), "independent admission");
        host.reply(2, i, true, 1);
    }
    assert_eq!(host.runs[0].queue.len(), 2, "bounded queue");
    assert_eq!(host.dispatch(3, 49), Some(0));
    host.reply(3, 0, true, 50);
    host.change(1);
    assert!(host.runs[1].paused, "timeout survived change");
    assert!(
        host.rounds.iter().all(|r| r.result == Some(true)),
        "lost survivor"
    );
    let next = host.offer(51);
    assert_eq!(host.dispatch(2, 52), Some(next));
    assert_eq!(host.dispatch(3, 52), None);
    host.reply(2, next, true, 101);
    assert_eq!(host.rounds[next].result, Some(false), "deadline extended");

    let mut host = running(&[1, 2]);
    let open = host.offer(10);
    assert_eq!(host.dispatch(2, 20), Some(open));
    host.change(1);
    host.reply(2, open, true, 60);
    assert_eq!(host.rounds[open].result, Some(false), "deadline restarted");
}

#[test]
fn expiry_without_a_reply_and_consecutive_failures() {
    let mut host = running(&[1, 2, 3]);
    let first = host.offer(0);
    assert_eq!(host.dispatch(1, 1), Some(first));
    assert_eq!(host.dispatch(2, 1), Some(first));
    host.answer(2, first, None, 2);
    let second = host.offer(10);
    assert_eq!(host.dispatch(2, 11), Some(second));
    host.answer(2, second, None, 12);
    host.advance(49);
    assert_eq!(host.rounds[first].result, None);
    host.advance(50);
    assert_eq!(host.rounds[first].result, Some(false), "no reply");
    assert_eq!(
        host.dispatch(3, 51),
        Some(second),
        "expired before dispatch"
    );
    host.change(3);
    assert_eq!(host.rounds[second].result, Some(false), "paused queue");
    let third = host.offer(52);
    assert_eq!(host.dispatch(1, 53), None, "dead worker");
    assert_eq!(host.dispatch(2, 53), Some(third));
    host.answer(2, third, None, 54);
    host.offer(55);
    assert_eq!(host.dispatch(2, 56), None, "failure history");
}

#[test]
fn shutdown_during_teardown_and_identical_reapproval() {
    let mut host = running(&[1, 2]);
    let old = host.start.clone();
    let item = host.offer(0);
    assert_eq!(host.dispatch(1, 1), Some(item));
    host.retire(1);
    assert!(!host.can_publish(1), "published before exit");
    host.stop();
    assert_eq!(host.join(), [1, 2], "shutdown lost a worker");
    assert!(host.can_publish(1));
    host.approved = vec![1, 2];
    assert!(!host.begin(&old));
    let pending = host.start.clone();
    assert!(host.begin(&pending));
    host.stop();
    assert_eq!(host.join(), [1, 2], "prewarm stop");
    host.approved = vec![1, 2];
    let fresh = host.start.clone();
    assert!(host.begin(&fresh));
    host.ready(&pending);
    assert!(host.runs.is_empty());
    host.ready(&fresh);
    let next = host.offer(2);
    assert_eq!(host.dispatch(1, 3), Some(next));
    host.reply(1, item, true, 4);
    host.change(2);
    assert_eq!(host.rounds[next].result, None, "stale reply");
    host.reply(1, next, false, 5);
    assert_eq!(host.rounds[next].result, Some(false));
}

// Hold each reply and draw its delivery relative to a library change.
// The independent answer depends only on the surviving permissions and
// the timely votes, except for a round already published before the change.
#[hegel::test(test_cases = 96)]
fn interleaved_changes(tc: TestCase) {
    let n = tc.draw(gs::integers::<u8>().min_value(2).max_value(4));
    let mut members: Vec<_> = (1..=n).collect();
    let mut host = Host::approved(&members);
    let button = host.start.clone();
    assert!(host.begin(&button));
    let early = tc.draw(gs::integers::<u8>().max_value(5));
    host.change(early);
    members.retain(|&id| id != early);
    host.ready(&button);
    if (1..=n).contains(&early) {
        assert!(host.runs.is_empty());
        let retry = host.start.clone();
        assert!(host.begin(&retry));
        host.ready(&retry);
    }
    for turn in 0..8 {
        let now = 100 * turn;
        let item = host.offer(now);
        let mut pending = Vec::new();
        for id in 1..=n {
            let actual = host.dispatch(id, now);
            assert_eq!(actual, members.contains(&id).then_some(item), "input scope");
            if actual.is_some() {
                pending.push((id, tc.draw(gs::booleans())));
            }
        }
        let split = tc.draw(gs::integers::<usize>().max_value(pending.len()));
        for &(id, mark) in &pending[..split] {
            host.reply(id, item, mark, now + 1);
        }
        let changed = tc.draw(gs::integers::<u8>().max_value(6));
        if changed == 6 {
            host.stop();
            members.clear();
        } else {
            host.change(changed);
            members.retain(|&id| id != changed);
        }
        for &(id, mark) in pending[split..].iter().rev() {
            host.reply(id, item, mark, now + 49);
            host.reply(id, item, !mark, now + 49);
        }
        let expected = pending
            .iter()
            .any(|(id, mark)| *mark && (split == pending.len() || members.contains(id)));
        assert_eq!(host.rounds[item].result, Some(expected), "vote history");
        assert_eq!(host.approved, members, "approval history");
    }
}
