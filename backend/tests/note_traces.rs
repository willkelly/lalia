use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use hegel::{TestCase, generators as gs};
use lalia::{Ack, Frame, Input, Peer, Send, driver::Driver};
use serde_json::Value;

const CHATS: [&str; 2] = ["#dev", "@mira"];

// Model facts about individual insertions, not a merge algorithm. The two
// readers can number the very same markers in different orders.
#[derive(Default)]
struct Note {
    seen: BTreeSet<char>,
    views: Vec<String>,
    local: BTreeMap<u64, char>,
    last_edit: Option<String>,
    accepted: BTreeSet<u64>,
    recorded: BTreeSet<u64>,
    refusals: BTreeMap<u64, String>,
    flight: Option<Send>,
    deferred: bool,
}

impl Note {
    fn head(&self) -> Option<u64> {
        self.local
            .keys()
            .copied()
            .find(|r| !self.accepted.contains(r))
    }

    fn check(&mut self, doc: &Value) {
        let head = self.head();
        assert_eq!(doc["saved"], true);
        assert_eq!(
            doc.get("last_edit").and_then(Value::as_str),
            self.last_edit.as_deref()
        );
        assert_eq!(doc["pending"], head.is_some());
        assert_eq!(doc["shared"], *self.accepted.last().unwrap_or(&0));
        assert_eq!(doc["retained"], *self.recorded.last().unwrap_or(&0));
        let refused = head.and_then(|r| self.refusals.get(&r));
        assert_eq!(
            doc.get("refused"),
            refused.cloned().map(Value::String).as_ref()
        );

        let text = doc["text"].as_str().unwrap();
        assert_eq!(doc["revision"], self.seen.len());
        assert_eq!(text.chars().count(), self.seen.len());
        assert_eq!(text.chars().collect::<BTreeSet<_>>(), self.seen);
        let previous = self.views.last().map_or("", String::as_str);
        assert_eq!(doc["from"], self.views.len().saturating_sub(1));
        let mut units: Vec<_> = previous.encode_utf16().collect();
        for splice in doc["splices"].as_array().unwrap() {
            let offset = |key: &str| usize::try_from(splice[key].as_u64().unwrap()).unwrap();
            let at = offset("at");
            let end = at + offset("delete");
            assert!(String::from_utf16(&units[..at]).is_ok());
            assert!(String::from_utf16(&units[end..]).is_ok());
            units.splice(at..end, splice["insert"].as_str().unwrap().encode_utf16());
        }
        assert_eq!(String::from_utf16(&units).unwrap(), text);
        if self.views.len() == self.seen.len() {
            self.views.push(text.to_owned());
        } else {
            assert_eq!(self.views.last().unwrap(), text);
        }
    }
}

struct Editor {
    path: PathBuf,
    peer: Peer,
    driver: Driver,
    recorder: bool,
    trust: bool,
    online: bool,
    notes: BTreeMap<&'static str, Note>,
    late: Vec<(Send, Option<Ack>)>,
}

fn chat(send: &Send) -> &str {
    let Frame::Note { note } = &send.frame else {
        panic!("unexpected send: {send:?}");
    };
    &note.chat
}

impl Editor {
    fn new(dir: &Path, me: &str, other: &str, tc: &TestCase) -> Self {
        let recorder = tc.draw(gs::booleans());
        let trust = tc.draw(gs::booleans());
        let chats = lalia::directory().filter(|c| CHATS.contains(&c.id.as_str()));
        let peer = Peer::new(me.into(), other.into())
            .with_chats(chats.collect())
            .unwrap()
            .recording(recorder, trust);
        let path = dir.join(me);
        let driver = Driver::paired(&path, peer.clone()).unwrap();
        let mut editor = Self {
            path,
            peer,
            driver,
            recorder,
            trust,
            online: false,
            notes: CHATS.map(|chat| (chat, Note::default())).into(),
            late: vec![],
        };
        editor.check();
        editor
    }

    fn check(&mut self) {
        let view = self.driver.snapshot(None, None);
        assert_eq!(view["online"], self.online);
        for (chat, note) in &mut self.notes {
            let doc = view["docs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|doc| doc["chat"] == *chat && doc["id"] == "notes")
                .unwrap();
            note.check(doc);
        }
    }

    fn apply(&mut self, input: Input) {
        let progress = matches!(
            input,
            Input::Handoff {
                response: Some(Ack::Accepted { .. }),
                ..
            }
        );
        for send in self.driver.apply(input).unwrap() {
            assert!(self.online);
            let note = self.notes.get_mut(chat(&send)).unwrap();
            assert_eq!(Some(send.attempt), note.head());
            assert!(
                note.flight.is_none(),
                "second outstanding send for {} revision {}",
                chat(&send),
                send.attempt
            );
            note.flight = Some(send);
        }
        for (chat, note) in &mut self.notes {
            if note.deferred {
                assert_eq!(note.flight.is_some(), progress, "deferred retry for {chat}");
                note.deferred = !progress;
            }
        }
        self.check();
    }

    fn connect(&mut self) {
        let fresh = !self.online;
        self.online = true;
        self.apply(Input::Connected);
        if fresh {
            for note in self.notes.values() {
                assert_eq!(note.flight.is_some(), note.head().is_some());
            }
        }
    }

    fn disconnect(&mut self) {
        self.online = false;
        for note in self.notes.values_mut() {
            note.flight = None;
            note.deferred = false;
        }
        self.apply(Input::Disconnected);
    }

    fn restart(&mut self) {
        self.online = false;
        self.late.clear();
        for note in self.notes.values_mut() {
            note.flight = None;
            note.deferred = false;
        }
        drop(std::mem::take(&mut self.driver));
        self.driver = Driver::paired(&self.path, self.peer.clone()).unwrap();
        self.check();
    }

    fn edit(&mut self, tc: &TestCase, chat: &str, marker: char, stale: bool) {
        let note = self.notes.get_mut(chat).unwrap();
        let current = note.seen.len();
        let base = if stale && current > 0 {
            tc.draw(gs::integers::<usize>().max_value(current - 1))
        } else {
            current
        };
        let mut draft: Vec<_> = note.views[base].chars().collect();
        let at = if draft.is_empty() {
            0
        } else {
            tc.draw(gs::integers::<usize>().max_value(draft.len()))
        };
        draft.insert(at, marker);
        let text: String = draft.into_iter().collect();
        let first = note.head().is_none();
        assert!(note.seen.insert(marker));
        note.local
            .insert(u64::try_from(current + 1).unwrap(), marker);
        let edit_token = tc
            .draw(gs::booleans())
            .then(|| format!("local-{}", u32::from(marker)));
        note.last_edit.clone_from(&edit_token);
        self.apply(Input::Edit {
            chat: chat.into(),
            id: "notes".into(),
            base: base.try_into().unwrap(),
            text: text.clone(),
            edit_token,
        });
        let note = &self.notes[chat];
        // Ignore concurrent insertions, but preserve the draft's own ordering.
        let merged = note.views.last().unwrap();
        assert!(
            merged
                .chars()
                .filter(|&c| text.contains(c))
                .eq(text.chars())
        );
        if first && self.online {
            assert!(note.flight.is_some());
        }
    }

    fn answer(&mut self, send: Send, response: Option<Ack>) {
        let note = self.notes.get_mut(chat(&send)).unwrap();
        let rev = send.attempt;
        match &response {
            Some(Ack::Accepted { history, .. }) => {
                if note.head() == Some(rev) {
                    // Even an old connection can prove this change arrived.
                    note.flight = None;
                    note.deferred = false;
                }
                note.accepted.insert(rev);
                if *history && self.trust {
                    note.recorded.insert(rev);
                }
            }
            Some(Ack::Rejected { reason }) => {
                if note.head() == Some(rev) {
                    note.deferred = false;
                }
                note.refusals.insert(rev, reason.clone());
            }
            _ => {}
        }
        self.apply(Input::Handoff { send, response });
    }

    fn exchange(&mut self, other: &mut Self, chat: &str, outcome: Outcome, delay: bool) {
        let note = self.notes.get_mut(chat).unwrap();
        let Some(send) = note.flight.take() else {
            return;
        };
        let response = match outcome {
            Outcome::Missing => None,
            Outcome::Deferred => Some(Ack::Deferred {
                reason: "busy".into(),
            }),
            Outcome::Rejected => Some(Ack::Rejected {
                reason: "unsupported".into(),
            }),
            Outcome::Deliver | Outcome::LostAck => {
                let ack = other.driver.receive_frame(send.frame.clone()).unwrap();
                if other.online {
                    assert!(
                        matches!(ack, Ack::Accepted { history, .. } if history == other.recorder),
                        "{ack:?}"
                    );
                    let marker = note.local[&send.attempt];
                    other.notes.get_mut(chat).unwrap().seen.insert(marker);
                } else {
                    assert!(matches!(ack, Ack::Deferred { .. }));
                }
                other.check();
                matches!(outcome, Outcome::Deliver).then_some(ack)
            }
        };
        if delay {
            self.late.push((send, response));
            self.disconnect();
        } else {
            note.deferred = matches!(response, None | Some(Ack::Deferred { .. }));
            self.answer(send, response);
        }
    }

    fn drain(&mut self, other: &mut Self) {
        for chat in CHATS {
            while let Some(head) = self.notes[chat].head() {
                self.exchange(other, chat, Outcome::Deliver, false);
                assert!(
                    self.notes[chat].accepted.contains(&head),
                    "stuck at {chat} {head}"
                );
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Outcome {
    Deliver,
    LostAck,
    Deferred,
    Missing,
    Rejected,
}

#[hegel::test]
fn paired_note_traces(tc: TestCase) {
    #[derive(Debug, Clone, Copy)]
    enum Action {
        Fresh,
        Stale,
        Connect,
        Disconnect,
        Restart,
        Reply(Outcome),
        Delay,
        Late,
    }
    use Action::*;
    use Outcome::*;
    let dir = tempfile::tempdir().unwrap();
    let mut a = Editor::new(dir.path(), "a", "b", &tc);
    let mut b = Editor::new(dir.path(), "b", "a", &tc);
    a.connect();
    b.connect();
    a.edit(&tc, "#dev", '🐋', false);
    b.edit(&tc, "#dev", 'B', false);
    a.edit(&tc, "@mira", 'M', false);
    let actions = gs::sampled_from(&[
        Fresh,
        Stale,
        Connect,
        Disconnect,
        Restart,
        Reply(Deliver),
        Reply(Deliver),
        Reply(LostAck),
        Reply(Deferred),
        Reply(Missing),
        Reply(Rejected),
        Delay,
        Late,
    ]);
    let steps = gs::tuples!(gs::booleans(), gs::sampled_from(&CHATS), actions);
    for (i, (reverse, chat, action)) in tc
        .draw(gs::vecs(steps).min_size(12).max_size(36))
        .into_iter()
        .enumerate()
    {
        let (from, to) = if reverse {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        match action {
            Fresh | Stale => {
                let block = if i % 2 == 0 { 0x1f600 } else { 0x400 };
                let marker = char::from_u32(block + u32::try_from(i).unwrap()).unwrap();
                from.edit(&tc, chat, marker, matches!(action, Stale));
            }
            Connect => from.connect(),
            Disconnect => from.disconnect(),
            Restart => from.restart(),
            Reply(outcome) => from.exchange(to, chat, outcome, false),
            Delay => {
                let outcome = tc.draw(gs::sampled_from(&[Deliver, Deferred, Missing, Rejected]));
                from.exchange(to, chat, outcome, true);
            }
            Late if !from.late.is_empty() => {
                let i = tc.draw(gs::integers::<usize>().max_value(from.late.len() - 1));
                let (send, response) = from.late.remove(i);
                from.answer(send, response);
            }
            Late => {}
        }
    }
    a.disconnect();
    b.disconnect();
    a.connect();
    b.connect();
    a.drain(&mut b);
    b.drain(&mut a);
    for chat in CHATS {
        assert_eq!(a.notes[chat].views.last(), b.notes[chat].views.last());
    }
}

// A successful handoff can wake deferred work in another chat. A result
// from a superseded route must not make a live retry eligible a second time.
#[hegel::test]
fn old_answers_during_a_retry(tc: TestCase) {
    use Outcome::*;
    let dir = tempfile::tempdir().unwrap();
    let mut a = Editor::new(dir.path(), "a", "b", &tc);
    let mut b = Editor::new(dir.path(), "b", "a", &tc);
    a.connect();
    b.connect();
    a.edit(&tc, "@mira", 'x', false);
    let live = tc.draw(gs::sampled_from(&[Missing, Deferred]));
    a.exchange(&mut b, "@mira", live, false);
    a.edit(&tc, "#dev", 'z', false);
    a.exchange(&mut b, "#dev", Deliver, false);
    let old = tc.draw(gs::sampled_from(&[Deliver, Missing, Deferred, Rejected]));
    a.exchange(&mut b, "@mira", old, true);
    a.edit(&tc, "#dev", 'y', false);
    a.connect();
    let (send, response) = a.late.pop().unwrap();
    a.answer(send, response);
    a.exchange(&mut b, "#dev", Deliver, false);
    a.drain(&mut b);
}
