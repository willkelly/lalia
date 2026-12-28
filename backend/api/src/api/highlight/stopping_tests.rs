use super::*;

fn grant() -> Grant {
    Grant {
        chat: AudienceId::from_bytes([1; 32]),
        raise: true,
        suppress: false,
    }
}

fn post(nr: i64) -> Arc<Round> {
    Arc::new(Round {
        key: Candidate {
            revision: 1,
            show: 1,
            nr,
            item: vec![],
            facts: Facts {
                names_me: false,
                answers_me: false,
            },
            normal: false,
            deadline: Instant::now() + Duration::from_secs(5),
        },
        text: nr.to_string(),
        votes: Mutex::default(),
        count: 2,
    })
}

#[test]
fn a_retired_vote_cannot_decide_an_open_round() {
    let live = Run::new(None);
    let report = Mutex::new(Report::default());
    let finish = |round: &Round, valid| {
        round.complete(1, Vote::Abstain, &live, &report, || valid);
    };
    let closed = post(1);
    let open = post(2);
    let stale = post(3);
    for round in [&closed, &open, &stale] {
        round.complete(0, Vote::Friends, &live, &report, || true);
    }
    finish(&closed, true);
    live.retired.store(1, Ordering::Release);
    finish(&open, true);
    finish(&stale, false);
    let result = report.into_inner().unwrap();
    assert_eq!(result.compared, 2, "stale decision");
    assert_eq!(result.highlighted, 1, "revoked vote");
}

#[test]
fn retirement_during_dispatch_leaves_the_other_fifo_live() {
    for before in [false, true] {
        let live = Run::new(None);
        let report = Mutex::new(Report::default());
        let (began, held) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (sent, seen) = mpsc::channel();
        let (a, first) = Lane::pair(
            grant(),
            Box::new(move |text, _, _| {
                sent.send(text).unwrap();
                Ok(3)
            }),
        );
        let (delivered, received) = mpsc::channel();
        let (b, second) = Lane::pair(
            grant(),
            Box::new(move |text, _, deadline| {
                delivered.send((text, deadline)).unwrap();
                Ok(0)
            }),
        );
        thread::scope(|scope| {
            // A failed assertion must also disconnect both readers
            // and release a worker held at the validity check.
            let (a, b, release) = (a, b, release);
            // Hold the last validity check immediately before dispatch
            // or immediately after the filter returned its vote.
            let checks = std::cell::Cell::new(0);
            let (run, tally) = (&live, &report);
            let left = scope.spawn(move || {
                first.serve(0, run, tally, |key| {
                    let check = checks.get();
                    checks.set(check + 1);
                    if key.nr == 1 && check == usize::from(!before) {
                        began.send(()).unwrap();
                        resume.recv().unwrap();
                    }
                    true
                })
            });
            let right = scope.spawn(|| second.serve(1, &live, &report, |_| true));
            let open = post(1);
            assert!(a.0.offer(&open));
            held.recv().unwrap();
            let queued = post(2);
            assert!(a.0.offer(&queued));
            live.retired.store(1, Ordering::Release);
            for round in [&open, &queued] {
                assert!(b.0.offer(round));
            }
            drop(b);
            assert_eq!(right.join().unwrap().abstained, 2);
            for round in [&open, &queued] {
                assert_eq!(
                    received.try_recv().unwrap(),
                    (round.text.clone(), round.key.deadline),
                    "survivor progress"
                );
            }
            release.send(()).unwrap();
            a.0.stop();
            assert!(!a.0.offer(&post(3)), "closed queue");
            let retired = left.join().unwrap();
            assert_eq!(retired.highlighted, 0, "late reply");
            assert_eq!(retired.failed, 0);
        });
        let inputs: Vec<_> = seen.try_iter().collect();
        assert_eq!(inputs.len(), usize::from(!before), "retired dispatch");
        let result = report.into_inner().unwrap();
        assert_eq!(result.compared, 2, "lost round");
        assert_eq!(result.highlighted, 0);
    }
}

#[test]
fn shutdown_can_join_a_worker_already_stopping() {
    use crate::api::{close_session, create_profile};
    let root = tempfile::tempdir().unwrap();
    let session = create_profile(
        root.path().join("stop").to_str().unwrap().into(),
        "Reader".into(),
        true,
    )
    .unwrap();
    let chat = AudienceId::from_bytes(
        super::super::parse_hex32("chat", &session.default_chat_id_hex).unwrap(),
    );
    let id = session.session_id;
    let rt = get_session(id).unwrap();
    let grant = Grant { chat, ..grant() };
    let warming = Run::new(None);
    let result = attach(id, chat, BUDGET, warming.clone(), |_| {
        assert!(warming.retire(&rt, 0).is_none());
        Ok(vec![(grant, Box::new(|_, _, _| panic!("late launch")))])
    });
    assert_eq!(result.unwrap_err(), "revoked");
    assert!(rt.reader.lock().unwrap().highlight.is_none());

    struct Held(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl Drop for Held {
        fn drop(&mut self) {
            let _sent = self.0.send(());
            let _released = self.1.recv();
        }
    }
    let (dropping, observed) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    // Arm the blocking destructor only once attachment succeeds.
    let latch = Arc::new(Mutex::new(None));
    let worker = latch.clone();
    let live = Run::new(None);
    attach(id, chat, BUDGET, live.clone(), |_| {
        Ok(vec![
            (
                grant,
                Box::new(move |_, _, _| {
                    let _held = &worker;
                    Ok(0)
                }),
            ),
            (grant, Box::new(|_, _, _| Ok(0))),
        ])
    })
    .unwrap();
    *latch.lock().unwrap() = Some(Held(dropping, resume));
    drop(latch);
    thread::scope(|scope| {
        let stopping = scope.spawn(|| live.stop_one(&rt, 0));
        observed.recv().unwrap();
        let free = rt.reader.try_lock().is_ok();
        let retired = !live.active(0) && live.active(1);
        let waited = !stopping.is_finished();
        let task = free.then(|| cancel(&rt, None)).flatten();
        release.send(()).unwrap();
        assert!(free, "reader held while joining");
        assert!(retired, "wrong binding");
        assert!(waited, "returned before exit");
        join(&rt, task.expect("shutdown lost activation"));
        assert!(stopping.join().unwrap());
    });
    assert!(rt.reader.lock().unwrap().highlight.is_none());
    // stop_session signals closure before it can acquire the reader.
    // A concurrent Finish must not publish even if it wins that lock.
    attach(id, chat, BUDGET, Run::new(None), |_| {
        Ok(vec![(grant, Box::new(|_, _, _| Ok(0)))])
    })
    .unwrap();
    rt.closed_tx.send_replace(true);
    assert!(finish(id).is_err(), "report after close");
    drop(rt);
    close_session(id).unwrap();
}
