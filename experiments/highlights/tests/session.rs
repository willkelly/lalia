//! Executable tables for doc/design/extension-session.md. No I/O or guest.
use hegel::{TestCase, generators as gs};
use std::rc::Rc;

#[path = "../../../backend/api/src/api/packages/dialog/runner/timeouts.rs"]
mod timeouts;

type Ticket = Rc<()>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Off,
    Starting,
    On,
    Stopping,
    Failed,
}
use Phase::*;

#[derive(Clone, Copy, Debug)]
enum Event {
    Stop,
    RevokeRead,
    RevokeMark,
    Remove,
    Replace,
    Leave,
    End,
    Death,
}
use Event::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grant {
    channel: u8,
    read: bool,
    mark: bool,
}

const BOTH: Grant = Grant {
    channel: 1,
    read: true,
    mark: true,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    item: u8,
    text: &'static str,
    mine: bool,
    supported: bool,
}

struct Judgement {
    row: Row,
    waiting: Option<Ticket>,
    deadline: Option<u64>,
    retried: bool,
    marked: bool,
}

struct Session {
    phase: Phase,
    grant: Option<Grant>,
    run: Ticket,
    ended: bool,
    failed: bool,
    cleanup_due: bool,
    slow: timeouts::Timeouts,
    looking: bool,
    revision: u64,
    rows: Vec<Judgement>,
}

impl Session {
    fn installed(grant: Option<Grant>) -> Self {
        Self {
            phase: Off,
            grant,
            run: Rc::new(()),
            ended: false,
            failed: false,
            cleanup_due: false,
            slow: timeouts::Timeouts::default(),
            looking: false,
            revision: 0,
            rows: vec![],
        }
    }

    fn start(&mut self) -> Option<Ticket> {
        self.start_after_cleanup(true)
    }

    fn start_after_cleanup(&mut self, cleaned: bool) -> Option<Ticket> {
        let grant = self.grant?;
        if self.ended || !grant.read || !grant.mark || !matches!(self.phase, Off | Failed) {
            return None;
        }
        if self.cleanup_due && !cleaned {
            return None;
        }
        self.cleanup_due = false;
        self.phase = Starting;
        self.revision += 1;
        self.run = Rc::new(());
        Some(self.run.clone())
    }

    fn ready(&mut self, run: &Ticket) {
        if self.phase == Starting && Rc::ptr_eq(run, &self.run) {
            self.slow = timeouts::Timeouts::default();
            self.failed = false;
            self.phase = On;
            self.revision += 1;
        }
    }

    fn died(&mut self, run: &Ticket) {
        if Rc::ptr_eq(run, &self.run) {
            self.event(Death);
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Stop => {}
            RevokeRead => {
                if let Some(g) = &mut self.grant {
                    g.read = false;
                }
            }
            RevokeMark => {
                if let Some(g) = &mut self.grant {
                    g.mark = false;
                }
            }
            Remove | Replace | Leave | End => {
                self.grant = None;
                self.ended |= matches!(event, End);
            }
            Death if matches!(self.phase, Starting | On) => self.failed = true,
            Death => return,
        }
        if matches!(self.phase, Starting | On) {
            self.rows.clear();
            self.phase = Stopping;
        }
        self.revision += 1;
    }

    fn joined(&mut self, run: &Ticket, clean: bool) {
        if self.phase == Stopping && Rc::ptr_eq(run, &self.run) {
            self.cleanup_due = !clean;
            self.phase = if !clean || self.failed { Failed } else { Off };
            self.revision += 1;
        }
    }

    fn window(&mut self, channel: u8, rows: &[Row], now: u64) {
        self.page(channel, rows, now, true);
    }

    fn page(&mut self, channel: u8, rows: &[Row], _now: u64, looking: bool) {
        self.looking = looking;
        if self.phase != On || self.grant.is_none_or(|g| g.channel != channel) {
            self.rows.clear();
            return;
        }
        // Whole current window, after applying any frame delta. Newest first.
        let mut before = std::mem::take(&mut self.rows);
        for &row in rows
            .iter()
            .rev()
            .filter(|r| {
                !r.mine && r.supported && r.text.len() <= (256 << 10) - 5 && !r.text.contains("||")
            })
            .take(64)
        {
            let judgement = match before.iter().position(|j| j.row == row) {
                Some(i) => before.swap_remove(i),
                None if !looking => continue,
                None => Judgement {
                    row,
                    waiting: Some(Rc::new(())),
                    deadline: None,
                    retried: false,
                    marked: false,
                },
            };
            self.rows.push(judgement);
        }
    }

    fn dispatch(&mut self, now: u64) -> Option<Ticket> {
        let busy = self
            .rows
            .iter()
            .any(|j| j.waiting.is_some() && j.deadline.is_some());
        if busy || !self.looking {
            return None;
        }
        let next = self.rows.iter_mut().find(|j| j.waiting.is_some())?;
        next.deadline = Some(now + 50);
        next.waiting.clone()
    }

    fn disconnected(&mut self, ticket: &Ticket) {
        let Some(j) = self.rows.iter_mut().find(|j| {
            j.deadline.is_some()
                && j.waiting
                    .as_ref()
                    .is_some_and(|sent| Rc::ptr_eq(sent, ticket))
        }) else {
            return;
        };
        if j.retried {
            self.event(Death);
        } else {
            j.retried = true;
            j.waiting = Some(Rc::new(()));
            j.deadline = None;
        }
    }

    fn reply(&mut self, ticket: &Ticket, mark: bool, now: u64) {
        for j in &mut self.rows {
            if let Some(deadline) = j.deadline
                && j.waiting.as_ref().is_some_and(|q| Rc::ptr_eq(q, ticket))
            {
                j.waiting = None;
                let late = now >= deadline;
                self.slow.record(late);
                if late {
                    if self.slow.too_slow() {
                        self.event(Death);
                    }
                    return;
                }
                j.marked = mark;
                if j.marked {
                    self.revision += 1;
                }
                return;
            }
        }
    }

    fn question(&self, row: Row) -> Option<Ticket> {
        self.rows.iter().find(|j| j.row == row)?.waiting.clone()
    }

    fn visible(&self, channel: u8, displayed: Row) -> bool {
        self.grant.is_some_and(|g| g.channel == channel)
            && self.rows.iter().any(|j| j.marked && j.row == displayed)
    }
}

fn row(item: u8, text: &'static str) -> Row {
    Row {
        item,
        text,
        mine: false,
        supported: true,
    }
}

fn running() -> Session {
    let mut s = Session::installed(Some(BOTH));
    let run = s.start().unwrap();
    s.ready(&run);
    s
}

#[test]
fn every_runner_transition() {
    for phase in [Off, Starting, On, Stopping, Failed] {
        for event in [
            Stop, RevokeRead, RevokeMark, Remove, Replace, Leave, End, Death,
        ] {
            let mut s = Session::installed(Some(BOTH));
            if phase != Off {
                s.start().unwrap();
            }
            let run = s.run.clone();
            if matches!(phase, On | Stopping | Failed) {
                s.ready(&run);
            }
            if phase == Stopping {
                s.event(Stop);
            } else if phase == Failed {
                s.event(Death);
                s.joined(&run, true);
            }
            assert_eq!(s.phase, phase);
            let post = row(1, "film");
            s.window(1, &[post], 0);
            if phase == On {
                let question = s.dispatch(0).unwrap();
                s.reply(&question, true, 1);
                assert!(s.visible(1, post));
            }
            s.event(event);
            s.ready(&run);
            assert!(!s.visible(1, post), "mark survived stop");
            let expected = match event {
                Stop | Death => Some(BOTH),
                RevokeRead => Some(Grant {
                    read: false,
                    ..BOTH
                }),
                RevokeMark => Some(Grant {
                    mark: false,
                    ..BOTH
                }),
                _ => None,
            };
            assert_eq!(s.grant, expected, "wrong rights after {event:?}");
            assert_eq!(s.ended, matches!(event, End), "session ended");
            if !matches!(phase, Off | Failed) {
                assert!(s.start().is_none(), "started during cleanup");
                s.joined(&run, true);
            }
            let failed = phase == Failed || matches!((phase, event), (Starting | On, Death));
            assert_eq!(s.phase, if failed { Failed } else { Off }, "stop reason");
            assert_eq!(s.start().is_some(), expected == Some(BOTH), "revoked start");
        }
    }
}

#[test]
fn an_idle_exit_does_not_lose_the_next_question() {
    let mut s = running();
    let a = row(1, "film");
    let b = row(2, "film");
    s.window(1, &[a], 0);
    let first = s.dispatch(1).unwrap();
    s.disconnected(&first);
    let fresh = s.dispatch(100).expect("lost on idle exit");
    assert!(!Rc::ptr_eq(&first, &fresh), "reused dead question");
    s.disconnected(&first);
    s.reply(&fresh, true, 101);
    assert!(s.visible(1, a), "lost replacement answer");
    s.window(1, &[a, b], 102);
    let next = s.dispatch(102).unwrap();
    s.disconnected(&next);
    s.window(1, &[a], 103);
    assert!(s.dispatch(103).is_none(), "retried after deletion");
    s.window(1, &[a, b], 104);
    let next = s.dispatch(104).unwrap();
    s.disconnected(&next);
    let replacement = s.dispatch(200).unwrap();
    s.disconnected(&replacement);
    assert_eq!(s.phase, Stopping, "retried twice");
    assert!(!s.visible(1, a), "crash retained a mark");
}

#[test]
fn failed_cleanup_does_not_require_a_second_stop() {
    let mut s = running();
    let run = s.run.clone();
    s.event(Stop);
    s.joined(&run, false);
    assert_eq!(s.phase, Failed, "stuck stopping");
    assert!(s.cleanup_due, "lost cleanup reason");
    assert!(s.start_after_cleanup(false).is_none(), "lost reservation");
    assert_eq!(s.phase, Failed, "cleanup not confirmed");
    let fresh = s.start().expect("second Off required");
    s.ready(&fresh);
    assert_eq!(s.phase, On, "restart after cleanup");
    assert!(!s.cleanup_due, "stale cleanup reason");
}

#[test]
fn an_old_run_cannot_finish_a_new_one() {
    let mut s = Session::installed(Some(BOTH));
    let old = s.start().unwrap();
    s.event(Stop);
    s.joined(&old, true);
    let next = s.start().unwrap();
    s.ready(&old);
    assert_eq!(s.phase, Starting, "late prewarm");
    s.ready(&next);
    s.died(&old);
    assert_eq!(s.phase, On, "old worker death");
    s.event(Stop);
    s.joined(&old, true);
    assert_eq!(s.phase, Stopping, "wrong join");
    s.joined(&next, true);
    s.event(Replace);
    assert!(s.start().is_none(), "inherited approval");
    assert!(Session::installed(None).start().is_none(), "restart");
}

#[test]
fn eligibility_is_independent_of_alerts() {
    let mut s = running();
    let post = row(1, "film");
    let long = str::from_utf8(&[b'a'; (256 << 10) - 4]).unwrap();
    for (bad, reason) in [
        (Row { mine: true, ..post }, "own post"),
        (
            Row {
                supported: false,
                ..post
            },
            "unsupported",
        ),
        (row(1, "a ||film||"), "spoiler"),
        (row(1, long), "oversized"),
    ] {
        s.window(1, &[bad], 0);
        assert!(s.question(bad).is_none(), "{reason}");
    }
    s.window(2, &[post], 0);
    assert!(s.question(post).is_none(), "wrong channel");
    s.window(1, &[post], 0);
    let q = s.dispatch(0).unwrap();
    s.window(1, &[post], 49);
    s.reply(&q, true, 50);
    assert!(!s.visible(1, post), "renewed deadline");
    s.window(1, &[post], 51);
    assert!(s.question(post).is_none(), "redraw retried");
}

#[test]
fn a_result_belongs_to_the_displayed_text_and_one_question() {
    let mut s = running();
    let a = row(1, "film");
    let b = row(1, "Film");
    let c = row(2, "film");
    s.window(1, &[a], 0);
    let old = s.dispatch(0).unwrap();
    s.window(1, &[b], 1);
    assert!(s.question(b).is_some(), "missed edit");
    s.window(1, &[a], 2);
    let fresh = s.dispatch(2).unwrap();
    s.reply(&old, true, 3);
    assert!(!s.visible(1, a), "edit back");
    s.window(1, &[a, c], 4);
    s.reply(&fresh, true, 5);
    assert!(s.visible(1, a), "lost pending question");
    assert!(!s.visible(1, b), "wrong text");
    assert!(!s.visible(1, c), "wrong item");
    assert!(!s.visible(2, a), "cross-channel mark");
    s.reply(&fresh, false, 6);
    assert!(s.visible(1, a), "duplicate reply");
    s.window(1, &[a, c], 99);
    assert!(s.visible(1, a), "reaction erased mark");
    s.window(1, &[c, b], 100);
    assert!(!s.visible(1, a), "stale text retained");
    let pending = s.dispatch(100).unwrap();
    assert!(Rc::ptr_eq(&pending, &s.question(b).unwrap()));
    s.window(1, &[], 101);
    s.window(1, &[b], 102);
    s.reply(&pending, true, 103);
    assert!(!s.visible(1, b), "reply after hide");
    assert!(s.question(b).is_some(), "no question on reentry");
}

#[test]
fn focus_controls_new_questions_only() {
    let mut s = running();
    let a = row(1, "film");
    let b = row(2, "film");
    let edit = row(1, "edited");
    s.window(1, &[a], 0);
    let question = s.dispatch(0).unwrap();
    s.reply(&question, true, 1);
    s.page(1, &[a, b], 2, false);
    assert!(s.visible(1, a), "blink on defocus");
    assert!(s.question(b).is_none(), "input behind dialog");
    s.page(1, &[edit, b], 3, false);
    assert!(!s.visible(1, a), "defocused stale mark");
    assert!(s.question(edit).is_none(), "edit behind dialog");
    s.window(1, &[edit, b], 4);
    assert!(s.question(edit).is_some(), "missed edit on refocus");
    assert!(s.question(b).is_some(), "missed entry on refocus");
}

#[test]
fn a_silent_channel_wakes_for_results_and_stop() {
    let mut s = running();
    let post = row(1, "film");
    let other = row(2, "film");
    s.window(1, &[other, post], 0);
    let question = s.dispatch(0).unwrap();
    let previous = s.revision;
    s.reply(&question, true, 1);
    assert_ne!(previous, s.revision, "lost result wake");
    let visible = s.revision;
    s.window(1, &[post, other], 2);
    let pending = s.dispatch(2).unwrap();
    assert_eq!(visible, s.revision, "redraw loop");
    s.event(RevokeMark);
    assert_ne!(visible, s.revision, "lost stop wake");
    let revoked = s.revision;
    s.reply(&pending, true, 3);
    assert_eq!(revoked, s.revision, "retired reply");
    s.window(1, &[post, other], 4);
    assert!(s.question(post).is_none(), "disclosure after stop");
}

#[test]
fn at_most_one_window_of_work() {
    let mut s = running();
    let rows: Vec<_> = (0..65).map(|i| row(i, "film")).collect();
    s.window(1, &rows, 0);
    assert_eq!(s.rows.len(), 64, "window limit");
    assert!(s.question(rows[0]).is_none(), "oldest evicted");
    for (turn, &r) in rows[1..].iter().rev().enumerate() {
        let now = u64::try_from(turn).unwrap() * 5;
        let q = s.dispatch(now).expect("full window");
        assert!(Rc::ptr_eq(&q, &s.question(r).unwrap()), "newest first");
        assert!(s.dispatch(now).is_none(), "two outstanding");
        s.reply(&q, true, now + 5);
        assert!(s.visible(1, r), "expired while queued");
    }
    s.window(1, &rows[..64], 320);
    assert!(!s.visible(1, rows[64]), "mark after scroll");
    assert!(s.visible(1, rows[1]), "lost neighbor");
}

#[test]
fn only_started_checks_can_be_slow() {
    let mut s = running();
    let a = row(1, "film");
    let b = row(2, "film");
    s.window(1, &[a, b], 0);
    s.page(1, &[a], 1, false);
    assert!(s.dispatch(100).is_none(), "queued behind dialog");
    s.window(1, &[a], 200);
    assert!(s.question(b).is_none(), "queued after removal");
    for (i, delay) in [50, 51, 5, 50, 55, 50].into_iter().enumerate() {
        let start = 200 + u64::try_from(i).unwrap() * 100;
        let r = if i % 2 == 0 { a } else { b };
        s.window(1, &[r], start);
        let q = s.dispatch(start).expect("stopped too early");
        s.reply(&q, false, start + delay);
        if i < 5 {
            assert_eq!(s.phase, On, "not consecutive");
        }
    }
    let run = s.run.clone();
    s.joined(&run, true);
    assert_eq!(s.phase, Failed, "three slow replies");
    assert!(s.slow.too_slow(), "too slow reason");
}

#[test]
fn intermittent_timeouts_expire_after_64_completed_questions() {
    fn check(last: u64, stop: bool) {
        let mut s = running();
        for i in 0..=last {
            let now = i * 100;
            let r = row(if i % 2 == 0 { 1 } else { 2 }, "film");
            s.window(1, &[r], now);
            let mut q = s.dispatch(now).unwrap();
            if i == last {
                // Replacing a disconnected idle worker completes no question.
                s.disconnected(&q);
                q = s.dispatch(now).unwrap();
            }
            let late = matches!(i, 0 | 1 | 3 | 4 | 6 | 7 | 9) || i == last;
            s.reply(&q, false, now + if late { 50 } else { 1 });
            if i != last || !stop {
                assert_eq!(s.phase, On, "seven in the window at {i}");
            }
        }
        if stop {
            let run = s.run.clone();
            s.joined(&run, true);
            assert_eq!(s.phase, Failed, "eight timeouts in the window");
        }
    }
    check(10, true); // Two timeouts, one timely decline, repeated.
    check(63, true);
    check(64, false);
    check(66, false); // Two expired timeouts cannot return on a timely answer.
}

// The reference tracks the most recent uninterrupted display of one
// post. Draw edits, redraws, absences, restarts and out-of-order replies.
#[hegel::test(test_cases = 96)]
fn histories(tc: TestCase) {
    let mut s = running();
    let mut shown = None;
    let mut pending = None;
    let mut marked = false;
    let mut sent = vec![];
    for turn in 0..48 {
        let now = turn;
        let choice = tc.draw(gs::integers::<u8>().max_value(7));
        if choice <= 3 {
            let next = match choice {
                0 => None,
                1 => Some(row(1, "film")),
                2 => Some(row(1, "edited")),
                _ => Some(row(2, "film")),
            };
            s.window(1, next.as_slice(), now);
            if next != shown {
                shown = next;
                marked = false;
                pending = next.map(|r| {
                    let q = s.dispatch(now).expect("new display");
                    assert!(Rc::ptr_eq(&q, &s.question(r).unwrap()));
                    sent.push(q);
                    (sent.len() - 1, now)
                });
            }
        } else if choice == 4 {
            let run = s.run.clone();
            s.event(Stop);
            s.joined(&run, true);
            let new = s.start().unwrap();
            s.ready(&new);
            shown = None;
            pending = None;
            marked = false;
        } else if !sent.is_empty() {
            let i = if choice == 5 {
                tc.draw(gs::integers::<usize>().max_value(sent.len() - 1))
            } else {
                sent.len() - 1
            };
            s.reply(&sent[i], choice != 7, now);
            if let Some((n, start)) = pending
                && i == n
            {
                marked = choice != 7 && now - start < 50;
                pending = None;
            }
        }
        for r in [row(1, "film"), row(1, "edited"), row(2, "film")] {
            assert_eq!(s.visible(1, r), shown == Some(r) && marked, "history");
            assert_eq!(
                s.question(r).is_some(),
                shown == Some(r) && pending.is_some()
            );
        }
    }
}
