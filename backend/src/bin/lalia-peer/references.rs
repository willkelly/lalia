//! One incoming reference can overtake the receipt for our own post.
//! Keep its response stream open until that receipt, not a list of
//! deferred frames to retry on every subsequent handoff.

use lalia::{Ack, Frame, Input, Send, driver::Driver};
use lalia_core::PendingParent;
use tokio::sync::oneshot;

struct Waiting {
    frame: Frame,
    answer: oneshot::Sender<Ack>,
}

#[derive(Default)]
pub(super) struct References(Option<Waiting>);

fn check(
    driver: &mut Driver,
    frame: Frame,
    answer: oneshot::Sender<Ack>,
) -> Result<(Ack, bool, oneshot::Sender<Ack>), String> {
    match driver.receive_update(frame) {
        Ok((ack, changed)) => Ok((ack, changed, answer)),
        Err(error) => {
            let _ = answer.send(Ack::Deferred {
                reason: "local save failed".into(),
            });
            Err(error)
        }
    }
}

impl References {
    pub fn pending(&self) -> bool {
        self.0.is_some()
    }

    pub fn receive(
        &mut self,
        driver: &mut Driver,
        frame: Frame,
        answer: oneshot::Sender<Ack>,
    ) -> Result<(bool, Option<Send>), String> {
        let saved = if self.0.is_none()
            && let Some(PendingParent::Sending(parent) | PendingParent::Unconfirmed(parent)) =
                driver.pending_parent(&frame)
        {
            Some((
                frame.clone(),
                Input::RecoverParent {
                    chat: parent.chat.clone(),
                    id: parent.id.clone(),
                },
            ))
        } else {
            None
        };
        let (response, changed, answer) = check(driver, frame, answer)?;
        // Only park a stream if we have committed an independent send.
        // The ordinary writer can itself be blocked on a crossing reply.
        if let Some((frame, recover)) = saved
            && matches!(response, Ack::Deferred { .. })
            && let Some(send) = driver.apply(recover)?.pop()
        {
            self.0 = Some(Waiting { frame, answer });
            return Ok((true, Some(send)));
        }
        let _ = answer.send(response);
        Ok((changed, None))
    }

    // Called after committing a post result, including an acceptance
    // from an earlier attempt. Revalidate before answering the stream.
    pub fn progress(&mut self, driver: &mut Driver) -> Result<(bool, Option<Send>), String> {
        let Some(waiting) = self.0.take() else {
            return Ok((false, None));
        };
        if matches!(
            driver.pending_parent(&waiting.frame),
            Some(PendingParent::Sending(_))
        ) {
            self.0 = Some(waiting);
            return Ok((false, None));
        }
        let (response, changed, answer) = check(driver, waiting.frame, waiting.answer)?;
        let _ = answer.send(response);
        Ok((changed, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia::Peer;
    use serde_json::json;

    fn submit(id: &str, reply: Option<&str>) -> Input {
        serde_json::from_value(json!({
            "op":"submit","chat":"#dev","id":id,"text":id,"reply":reply
        }))
        .unwrap()
    }

    fn finish(driver: &mut Driver, send: Send, response: Option<Ack>) {
        assert!(
            driver
                .apply(Input::Handoff { send, response })
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn crossed_replies_do_not_wait_for_retries_behind_them() {
        for (retry_a, retry_b) in [(false, false), (true, false), (false, true), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let open = |local: &str, remote: &str| {
                let mut d = Driver::paired(
                    &dir.path().join(local),
                    Peer::new(local.into(), remote.into()),
                )
                .unwrap();
                d.apply(Input::Connected).unwrap();
                d
            };
            let mut a = open("a", "b");
            let mut b = open("b", "a");
            let lose = |sender: &mut Driver, receiver: &mut Driver| {
                let [p] = sender.apply(submit("p", None)).unwrap().try_into().unwrap();
                assert_eq!(
                    receiver.receive_frame(p.frame.clone()).unwrap(),
                    Ack::ACCEPTED
                );
                finish(sender, p, None);
            };
            lose(&mut a, &mut b);
            lose(&mut b, &mut a);

            let queue = |d: &mut Driver, target: &str, retry: bool| {
                let [reply] = d
                    .apply(submit("r", Some(target)))
                    .unwrap()
                    .try_into()
                    .unwrap();
                let behind = if retry {
                    d.apply(Input::Retry {
                        chat: "#dev".into(),
                        id: "p".into(),
                    })
                    .unwrap()
                } else {
                    vec![]
                };
                assert_eq!(behind.len(), usize::from(retry));
                (reply, behind)
            };
            let (ra, behind_a) = queue(&mut a, "b:p", retry_a);
            let (rb, behind_b) = queue(&mut b, "a:p", retry_b);
            let mut left = References::default();
            let mut right = References::default();
            let (ta, mut answer_a) = oneshot::channel();
            let (tb, mut answer_b) = oneshot::channel();
            let pa = left
                .receive(&mut a, rb.frame.clone(), tb)
                .unwrap()
                .1
                .unwrap();
            let pb = right
                .receive(&mut b, ra.frame.clone(), ta)
                .unwrap()
                .1
                .unwrap();
            assert_eq!(pa.attempt, 2 + u64::from(retry_a));
            assert_eq!(pb.attempt, 2 + u64::from(retry_b));
            // Only the independent lanes can run until both heads settle.
            let ack_a = b.receive_frame(pa.frame.clone()).unwrap();
            let ack_b = a.receive_frame(pb.frame.clone()).unwrap();
            finish(&mut a, pa, Some(ack_a));
            finish(&mut b, pb, Some(ack_b));
            assert!(left.progress(&mut a).unwrap().1.is_none());
            assert!(right.progress(&mut b).unwrap().1.is_none());
            finish(&mut a, ra, Some(answer_a.try_recv().unwrap()));
            finish(&mut b, rb, Some(answer_b.try_recv().unwrap()));
            for (d, behind) in [(&mut a, behind_a), (&mut b, behind_b)] {
                for stale in behind {
                    finish(d, stale, None);
                }
                let view = d.snapshot(None, None);
                let rows = view["rows"].as_array().unwrap();
                assert_eq!(rows.len(), 4);
                assert!(
                    rows.iter()
                        .all(|row| row["status"] == "sent" || row["status"] == "received")
                );
            }
        }
    }

    #[test]
    fn failed_connect_save_defers_without_parking_or_retrying() {
        let dir = tempfile::tempdir().unwrap();
        let mut a =
            Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
        a.apply(Input::Connected).unwrap();
        let [p] = a.apply(submit("p", None)).unwrap().try_into().unwrap();
        finish(&mut a, p, None);
        a.apply(Input::Disconnected).unwrap();
        std::fs::remove_file(dir.path().join("chat.journal")).unwrap();
        assert!(a.apply(Input::Connected).is_err());
        assert!(!a.online());
        let before = a.snapshot(None, None);
        let frame = serde_json::from_value(json!({
            "chat":"#dev","id":"r","text":"reply","reply":"a:p"
        }))
        .unwrap();
        let mut refs = References::default();
        let (tx, mut rx) = oneshot::channel();
        assert_eq!(refs.receive(&mut a, frame, tx).unwrap(), (false, None));
        assert!(matches!(rx.try_recv(), Ok(Ack::Deferred { .. })));
        assert!(!refs.pending());
        assert_eq!(a.snapshot(None, None)["rows"], before["rows"]);
    }

    #[test]
    fn a_crossing_reply_gets_its_answer_on_receipt_or_one_recovery() {
        #[derive(Clone, Copy)]
        enum Case {
            Early,
            LostBefore,
            LostAfter,
            Late,
            LostTwice,
            Conflict,
        }
        use Case::*;
        for case in [Early, LostBefore, LostAfter, Late, LostTwice, Conflict] {
            let dir = tempfile::tempdir().unwrap();
            let open = |local: &str, remote: &str| {
                let mut d = Driver::paired(
                    &dir.path().join(local),
                    Peer::new(local.into(), remote.into()),
                )
                .unwrap();
                d.apply(Input::Connected).unwrap();
                d
            };
            let mut a = open("a", "b");
            let mut b = open("b", "a");
            let mut refs = References::default();
            let [parent] = a.apply(submit("p", None)).unwrap().try_into().unwrap();
            let mut stored = parent.post().unwrap().clone();
            if matches!(case, Conflict) {
                stored.text = "other".into();
            }
            assert_eq!(b.receive(stored).unwrap(), Ack::ACCEPTED);
            let [reply] = b
                .apply(submit("r", Some("a:p")))
                .unwrap()
                .try_into()
                .unwrap();
            if matches!(case, LostBefore) {
                finish(&mut a, parent.clone(), None);
            }
            let (tx, mut rx) = oneshot::channel();
            let (_, recovery) = refs.receive(&mut a, reply.frame.clone(), tx).unwrap();
            let recovery = recovery.unwrap();
            assert_eq!(recovery.frame, parent.frame);
            assert_eq!(recovery.attempt, 2);
            assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty));
            // A second stream cannot displace the held one or start a second replay.
            let (other, mut second) = oneshot::channel();
            assert_eq!(
                refs.receive(&mut a, reply.frame.clone(), other).unwrap(),
                (false, None)
            );
            assert!(matches!(second.try_recv(), Ok(Ack::Deferred { .. })));
            if !matches!(case, LostBefore) {
                let answer = matches!(case, Early).then_some(Ack::ACCEPTED);
                finish(&mut a, parent.clone(), answer);
                assert!(refs.progress(&mut a).unwrap().1.is_none());
            }
            if !matches!(case, Early) {
                assert!(refs.pending());
                let answer = b.receive_frame(recovery.frame.clone()).unwrap();
                if matches!(case, Late) {
                    finish(&mut a, parent, Some(Ack::ACCEPTED));
                    assert!(refs.progress(&mut a).unwrap().1.is_none());
                    assert!(!refs.pending());
                }
                finish(
                    &mut a,
                    recovery,
                    (!matches!(case, LostTwice)).then_some(answer),
                );
                assert!(refs.progress(&mut a).unwrap().1.is_none());
            }
            assert!(!refs.pending());
            let answer = rx.try_recv().unwrap();
            let status = match case {
                Conflict => {
                    assert!(matches!(answer, Ack::Rejected { .. }));
                    "rejected"
                }
                LostTwice => {
                    assert!(matches!(answer, Ack::Deferred { .. }));
                    "unconfirmed"
                }
                _ => {
                    assert_eq!(answer, Ack::ACCEPTED);
                    "sent"
                }
            };
            finish(&mut b, reply, Some(answer));
            assert_eq!(b.snapshot(None, None)["rows"][1]["status"], status);
            drop(a);
            let mut restored = open("a", "b");
            assert_eq!(
                restored.snapshot(None, None)["rows"]
                    .as_array()
                    .unwrap()
                    .len(),
                if status == "sent" { 2 } else { 1 }
            );
        }
    }
}
