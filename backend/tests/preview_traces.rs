use std::path::Path;

use hegel::{TestCase, generators as gs};
use lalia::{Ack, Chat, Input, Kind, Peer, Send, driver::Driver};
use serde_json::{Value, json};

fn open(path: &Path) -> Driver {
    let peer = Peer::new("a".into(), "b".into())
        .with_chats(vec![Chat {
            id: "@b".into(),
            name: "Bob".into(),
            kind: Kind::Dm,
        }])
        .unwrap()
        .recording(false, true);
    Driver::paired(path, peer).unwrap()
}

// What must happen before another preview can go out? The post and the
// route are separate prerequisites, even when the preview is ready.
#[derive(Default, PartialEq)]
enum Preview {
    #[default]
    Absent,
    Ready,
    Live,
    NeedsProgress,
    Finished,
}

#[derive(Default)]
struct Row {
    id: &'static str,
    status: &'static str,
    history: bool,
    device: bool,
    preview: Preview,
    // Keep every issued frame available for late answers across restarts.
    posts: Vec<Send>,
    previews: Vec<Send>,
}

impl Row {
    fn confirmed(&self) -> bool {
        matches!(self.status, "sent" | "retained" | "delivered")
    }

    fn answer(&mut self, send: &Send, response: Option<&Ack>) {
        if send.post().is_some() {
            if let Some(Ack::Accepted { history, device }) = response {
                self.history |= history;
                self.device |= device;
                self.status = if self.device {
                    "delivered"
                } else if self.history {
                    "retained"
                } else {
                    "sent"
                };
            } else if self.status == "sending" && self.posts.last() == Some(send) {
                if matches!(response, Some(Ack::Rejected { .. })) {
                    self.status = "rejected";
                    if self.preview != Preview::Absent {
                        self.preview = Preview::Finished;
                    }
                } else {
                    self.status = "unconfirmed";
                }
            }
        } else if matches!(response, Some(Ack::Accepted { .. })) {
            self.preview = Preview::Finished;
        } else if self.previews.last() == Some(send) && self.preview != Preview::Finished {
            self.preview = match response {
                Some(Ack::Rejected { .. }) => Preview::Finished,
                _ => Preview::NeedsProgress,
            };
        }
    }

    fn check(&mut self, online: bool, progress: bool, sends: &mut Vec<Send>, view: &Value) {
        let id = self.id;
        let due =
            self.preview == Preview::Ready || (self.preview == Preview::NeedsProgress && progress);
        let post = self.status == "queued";
        if online && (post || (self.confirmed() && due)) {
            let (frame, attempts) = if post {
                self.status = "sending";
                let post = json!({"chat":"@b","id":id,"text":"https://example.org/",
                    "ts":null,"reply":null});
                (post, &mut self.posts)
            } else {
                self.preview = Preview::Live;
                let link = json!({"preview":{"chat":"@b","id":id,
                    "url":"https://example.org/","title":id,"description":"Site"}});
                (link, &mut self.previews)
            };
            let index = sends
                .iter()
                .position(|s| json!(s.frame) == frame)
                .unwrap_or_else(|| panic!("expected {frame} among {sends:?}"));
            let send = sends.swap_remove(index);
            assert!(send.attempt > attempts.last().map_or(0, |old| old.attempt));
            attempts.push(send);
        }

        let mut expected = json!({"chat":"@b","id":id,"author":"will","text":"https://example.org/",
            "ts":null,"reply":null,"status":self.status,"attempt":self.posts.len(),
            "reason":(self.status == "rejected").then_some("denied"),
            "peer":self.confirmed(),"history":self.history,"device":self.device,"reactions":{}});
        if self.preview != Preview::Absent {
            expected["preview"] =
                json!({"url":"https://example.org/","title":id,"description":"Site"});
        }
        assert_eq!(view, &expected);
    }
}

struct Trace<'a> {
    path: &'a Path,
    driver: Driver,
    online: bool,
    rows: [Row; 2],
}

impl Trace<'_> {
    fn step(&mut self, input: Input) {
        let progress = matches!(
            input,
            Input::Handoff {
                response: Some(Ack::Accepted { .. }),
                ..
            }
        );
        let mut sends = if matches!(input, Input::Restarted) {
            drop(std::mem::take(&mut self.driver));
            self.driver = open(self.path);
            vec![]
        } else {
            self.driver.apply(input).unwrap()
        };
        let snapshot = self.driver.snapshot(None, None);
        assert_eq!(snapshot["online"], self.online);
        assert_eq!(snapshot["error"], Value::Null);
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.check(self.online, progress, &mut sends, &snapshot["rows"][i]);
        }
        assert!(sends.is_empty(), "unexpected sends: {sends:?}");
    }

    fn connect(&mut self) {
        if !self.online {
            for row in &mut self.rows {
                if row.status == "unconfirmed" {
                    row.status = "queued";
                }
                if matches!(row.preview, Preview::Live | Preview::NeedsProgress) {
                    row.preview = Preview::Ready;
                }
            }
        }
        self.online = true;
        self.step(Input::Connected);
    }

    fn offline(&mut self, input: Input) {
        self.online = false;
        for row in &mut self.rows {
            if row.status == "sending" {
                row.status = "queued";
            }
        }
        self.step(input);
    }

    fn attach(&mut self, i: usize) {
        let row = &mut self.rows[i];
        if row.preview == Preview::Absent {
            row.preview = if row.status == "rejected" {
                Preview::Finished
            } else {
                Preview::Ready
            };
        }
        let id = row.id;
        self.step(
            serde_json::from_value(json!({"op":"preview","chat":"@b","id":id,
            "url":"https://example.org/","title":id,"description":"Site"}))
            .unwrap(),
        );
    }

    fn answer(&mut self, i: usize, send: Send, response: Option<Ack>) {
        self.rows[i].answer(&send, response.as_ref());
        self.step(Input::Handoff { send, response });
    }
}

fn response(tc: &TestCase) -> Option<Ack> {
    tc.draw(gs::sampled_from(&[
        Some(Ack::Accepted {
            history: tc.draw(gs::booleans()),
            device: tc.draw(gs::booleans()),
        }),
        Some(Ack::Rejected {
            reason: "denied".into(),
        }),
        Some(Ack::Deferred {
            reason: "busy".into(),
        }),
        None,
    ]))
}

#[hegel::test]
fn preview_handoffs_survive_reordering_and_restart(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut trace = Trace {
        path: &path,
        driver: open(&path),
        online: false,
        rows: ["one", "two"].map(|id| Row {
            id,
            status: "queued",
            ..Row::default()
        }),
    };
    for row in &trace.rows {
        let post = json!({"op":"submit","chat":"@b","id":row.id,"text":"https://example.org/"});
        let input = serde_json::from_value(post).unwrap();
        assert!(trace.driver.apply(input).unwrap().is_empty());
    }

    // Start either fully queued or at a race between two real attempts.
    // A successful handoff of the other row must release exactly one retry.
    if tc.draw(gs::booleans()) {
        let early = tc.draw(gs::booleans());
        if early {
            trace.attach(0);
        }
        trace.connect();
        trace.answer(0, trace.rows[0].posts[0].clone(), Some(Ack::ACCEPTED));
        if !early {
            trace.attach(0);
        }
        let lost = tc.draw(gs::booleans()).then(|| Ack::Deferred {
            reason: "busy".into(),
        });
        trace.answer(0, trace.rows[0].previews[0].clone(), lost);
        let other = trace.rows[1].posts[0].clone();
        trace.answer(1, other.clone(), Some(Ack::ACCEPTED));
        let attempt = tc.draw(gs::sampled_from(&[0, 1]));
        trace.answer(0, trace.rows[0].previews[attempt].clone(), response(&tc));
        // A stale deferral must not unlock another retry on progress.
        trace.answer(1, other, Some(Ack::ACCEPTED));
    } else {
        trace.attach(0);
    }

    #[derive(Clone, Copy, Debug)]
    enum Action {
        Attach,
        Connect,
        Disconnect,
        Restart,
        Post,
        Preview,
    }
    use Action::*;
    let actions = gs::sampled_from(&[
        Attach, Connect, Connect, Disconnect, Restart, Post, Post, Preview, Preview,
    ]);
    let steps = gs::vecs(gs::tuples!(gs::sampled_from(&[0, 1]), actions));
    for (i, action) in tc.draw(steps.min_size(12).max_size(40)) {
        match action {
            Attach => trace.attach(i),
            Connect => trace.connect(),
            Disconnect => trace.offline(Input::Disconnected),
            Restart => trace.offline(Input::Restarted),
            Post | Preview => {
                let row = &trace.rows[i];
                let attempts = if matches!(action, Post) {
                    &row.posts
                } else {
                    &row.previews
                };
                if !attempts.is_empty() {
                    let n = tc.draw(gs::integers::<usize>().max_value(attempts.len() - 1));
                    trace.answer(i, attempts[n].clone(), response(&tc));
                }
            }
        }
    }
    // Reopen and remove both gates, even for traces ending offline with
    // queued posts. Check for lost work as well as resurrected retries.
    trace.offline(Input::Restarted);
    trace.connect();
    for i in 0..trace.rows.len() {
        let row = &trace.rows[i];
        if row.status == "sending" {
            trace.answer(i, row.posts.last().unwrap().clone(), Some(Ack::ACCEPTED));
        }
    }
    trace.connect();
}
