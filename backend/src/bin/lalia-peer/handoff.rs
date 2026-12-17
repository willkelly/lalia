//! Process-local delivery diagnostics, never evidence for either coordinator.
use super::{Control, Outbound, publications};
use lalia::{Ack, calendar, files};
use lalia_core::files::{Access, Retention};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Weak},
};
use tokio::sync::mpsc;

// The operation also determines direction: we only send our own offers,
// approvals, events and listings, and answer the other side's offers/events.
#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
struct Key {
    op: &'static str,
    chat: String,
    id: String,
}

impl Key {
    fn new(op: &'static str, chat: &str, id: &str) -> Self {
        Self {
            op,
            chat: chat.into(),
            id: id.into(),
        }
    }

    fn error(&self) -> &'static str {
        match self.op {
            "event" | "rsvp" => "calendar_handoff_failed",
            "catalog" => "catalog_handoff_failed",
            _ => "file_handoff_failed",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum Version {
    Offer {
        access: &'static str,
    },
    Approval {
        lease: u64,
    },
    Report {
        lease: u64,
        #[serde(skip)]
        terminal: bool,
    },
    Event {
        revision: u64,
    },
    Rsvp {
        revision: u64,
        serial: u64,
    },
    Listing {
        generation: u64,
    },
}

fn identify(control: &Control) -> (Key, Version) {
    use publications::Message::*;
    match control {
        Control::File(control) => match &control.file {
            files::Message::Offer { file, access, .. } => {
                let access = match access {
                    Access::Open => "open",
                    Access::Revoked => "revoked",
                    Access::Expired => "expired",
                };
                (
                    Key::new("offer", &file.chat, &file.id),
                    Version::Offer { access },
                )
            }
            files::Message::Approve { file, lease } => (
                Key::new("approve", &file.chat, &file.id),
                Version::Approval { lease: *lease },
            ),
            files::Message::Retention {
                file,
                lease,
                retention,
                ..
            } => (
                Key::new("retention", &file.chat, &file.id),
                Version::Report {
                    lease: *lease,
                    terminal: matches!(
                        retention,
                        Retention::Expired | Retention::Revoked | Retention::Refused
                    ),
                },
            ),
        },
        Control::Publication(Calendar(calendar::Message::Event(event))) => (
            Key::new("event", &event.chat, &event.id),
            Version::Event {
                revision: event.revision,
            },
        ),
        Control::Publication(Calendar(calendar::Message::Rsvp {
            chat,
            id,
            revision,
            reply,
            ..
        })) => (
            Key::new("rsvp", chat, id),
            Version::Rsvp {
                revision: *revision,
                serial: reply.serial,
            },
        ),
        Control::Publication(Catalog(message)) => {
            let (chat, id, generation) = message.publication();
            (
                Key::new("catalog", chat, id),
                Version::Listing { generation },
            )
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
struct Failure {
    reason: &'static str,
    #[serde(flatten)]
    version: Version,
}

pub(super) struct Attempt {
    key: Key,
    token: Arc<Version>,
    previous: Option<Failure>,
}

impl Attempt {
    pub fn finish(self, response: Option<Ack>) -> Option<Feedback> {
        // Never forward arbitrary peer text, or interpret history/device bits.
        let reason = match response {
            Some(Ack::Accepted { .. }) => None,
            Some(Ack::Deferred { .. }) => Some("deferred"),
            Some(Ack::Rejected { reason }) => Some(match (self.key.op, reason.as_str()) {
                (_, "unsupported or oversized envelope") | ("event" | "rsvp", "unsupported") => {
                    "unsupported"
                }
                ("rsvp", "stale_revision") => "stale_revision",
                _ => "rejected",
            }),
            None => Some("unconfirmed"),
        };
        let failure = reason.map(|reason| Failure {
            reason,
            version: *self.token,
        });
        // No event at all for ordinary success or an unchanged replay.
        (failure != self.previous).then_some(Feedback {
            key: self.key,
            token: self.token,
            failure,
        })
    }
}

pub(super) struct Feedback {
    key: Key,
    token: Arc<Version>,
    failure: Option<Failure>,
}

impl Feedback {
    pub fn error(&self) -> Option<String> {
        self.failure.map(|_| self.key.error().into())
    }

    pub fn decorate(&self, snapshot: &mut Value) {
        if let Some(failure) = self.failure {
            snapshot["error_kind"] = self.key.error().into();
            snapshot["handoff"] = json!(self.key);
            snapshot["handoff"]["failure"] = json!(failure);
        }
    }
}

#[derive(Default)]
struct Replay {
    notified: Vec<&'static str>,
    dirty: bool,
}

#[derive(Default)]
pub(super) struct Handoffs {
    // One slot per local contribution, never per send, lease or progress tick.
    pending: HashMap<Key, Weak<Version>>,
    failures: BTreeMap<Key, Failure>,
    replay: Option<Replay>,
}

impl Handoffs {
    fn begin(&mut self, control: &Control) -> Attempt {
        let (key, version) = identify(control);
        // A fresh identity even for two reports for the same lease. Keep the
        // last failure visible while the replacement is queued/in flight.
        let token = Arc::new(version);
        self.pending.insert(key.clone(), Arc::downgrade(&token));
        Attempt {
            previous: self.failures.get(&key).copied(),
            key,
            token,
        }
    }

    pub fn send(&mut self, tx: &mpsc::UnboundedSender<Outbound>, control: Control) {
        let attempt = self.begin(&control);
        let _ = tx.send(Outbound::Control(control, attempt));
    }

    pub fn replay(&mut self) {
        self.pending.clear();
        self.replay = Some(Replay::default());
    }

    pub fn replayed(&mut self) -> bool {
        // Ordinary successes sent no feedback. Drop their correlation keys,
        // keeping later commands and results still in the event channel.
        self.pending.retain(|_, token| token.strong_count() != 0);
        self.replay.take().is_some_and(|replay| replay.dirty)
    }

    pub fn apply(&mut self, feedback: Feedback) -> Option<Feedback> {
        let current = self.pending.get(&feedback.key)?.upgrade()?;
        if !Arc::ptr_eq(&current, &feedback.token) {
            return None;
        }
        self.pending.remove(&feedback.key);
        if let Some(failure) = feedback.failure {
            self.failures.insert(feedback.key.clone(), failure);
        } else {
            self.failures.remove(&feedback.key);
        }
        // Show the first refusal per feature promptly, then one snapshot
        // after replay, even if the peer rejects an entire book.
        if let Some(replay) = &mut self.replay {
            let kind = feedback.key.error();
            if feedback.failure.is_none() || replay.notified.contains(&kind) {
                replay.dirty = true;
                return None;
            }
            replay.notified.push(kind);
        }
        Some(feedback)
    }

    fn row(&mut self, row: &mut Value, op: &'static str, relevant: bool) {
        let (Some(chat), Some(id)) = (row["chat"].as_str(), row["id"].as_str()) else {
            return;
        };
        let key = Key::new(op, chat, id);
        if !relevant {
            // The peer can retire an answer or lease without us sending a
            // replacement. Late feedback then has no current target.
            self.pending.remove(&key);
            self.failures.remove(&key);
            return;
        }
        // A fresh approval can move a terminal lease back to saving without
        // sending a report until a cache check completes. Invalidate only
        // the old attempt; its warning stays until the new report succeeds.
        if op == "retention"
            && row["retention"] == "saving"
            && let Some(token) = self.pending.get(&key).and_then(Weak::upgrade)
            && matches!(*token, Version::Report { terminal: true, .. })
        {
            self.pending.remove(&key);
        }
        if let Some(failure) = self.failures.get(&key) {
            row["handoff_errors"][op] = json!(failure);
        }
    }

    pub fn decorate(&mut self, snapshot: &mut Value) {
        if self.pending.is_empty() && self.failures.is_empty() {
            return;
        }
        if let Some(rows) = snapshot["files"].as_array_mut() {
            for row in rows {
                let open = row["access"] == "open";
                if row["outgoing"] == true {
                    self.row(row, "offer", true);
                    let active = matches!(row["retention"].as_str(), Some("saving" | "retained"));
                    self.row(row, "approve", open && active);
                } else {
                    self.row(row, "retention", open);
                }
            }
        }
        let remote = snapshot["remote_endpoint"].clone();
        if let Some(rows) = snapshot["calendar"].as_array_mut() {
            for row in rows {
                if row["organizer"] == remote {
                    let answered = !row["rsvp"].is_null() || row["rsvp_unsupported"] == true;
                    self.row(row, "rsvp", answered);
                } else {
                    self.row(row, "event", true);
                }
            }
        }
        let page = &mut snapshot["catalog"];
        let Some(rows) = page.get_mut("rows").and_then(Value::as_array_mut) else {
            return;
        };
        for row in rows {
            if row["mine"] == true {
                self.row(row, "catalog", true);
            }
        }
        // Unlistings have no visible row. Page failures independently using
        // the same chat and bounds, without changing the live listing count.
        let Some(chat) = page["chat"].as_str() else {
            return;
        };
        let offset = page["offset"].as_u64().unwrap_or_default();
        let limit = page["limit"].as_u64().unwrap_or_default();
        let mut errors = vec![];
        let mut total = 0;
        for (key, failure) in self.failures.range(Key::new("catalog", chat, "")..) {
            if key.op != "catalog" || key.chat != chat {
                break;
            }
            if total >= offset && total - offset < limit {
                errors.push(json!({"id": key.id, "failure": failure}));
            }
            total += 1;
        }
        if total > 0 {
            page["handoff_total"] = total.into();
            page["handoff_errors"] = errors.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(value: Value) -> Control {
        serde_json::from_value(value).unwrap()
    }

    fn reject(attempt: Attempt) -> Feedback {
        attempt
            .finish(Some(Ack::Rejected {
                reason: "private diagnostic".into(),
            }))
            .unwrap()
    }

    #[test]
    fn unsupported_lease_survives_offer_success_and_stale_feedback() {
        let file = json!({"chat":"#dev","id":"f","size":8,"hash":"00".repeat(32)});
        let approve = |lease| control(json!({"file":{"op":"approve","file":file,"lease":lease}}));
        let snapshot = || {
            json!({"files":[
            {"chat":"#dev","id":"f","outgoing":true,"access":"open","retention":"saving","saved_bytes":0},
            {"chat":"#dev","id":"f","outgoing":false,"access":"open","retention":"retained"},
            {"chat":"#other","id":"f","outgoing":true,"access":"open","retention":"saving"}
        ],"calendar":[],"catalog":null})
        };
        let mut state = Handoffs::default();
        let first = state.begin(&approve(1));
        let refusal = first
            .finish(Some(Ack::Rejected {
                reason: "unsupported or oversized envelope".into(),
            }))
            .unwrap();
        let notice = state.apply(refusal).unwrap();
        let mut view = snapshot();
        notice.decorate(&mut view);
        assert_eq!(
            view["handoff"],
            json!({"op":"approve","chat":"#dev","id":"f",
            "failure":{"reason":"unsupported","lease":1}})
        );
        state.replay();
        let offer =
            control(json!({"file":{"op":"offer","file":file,"access":"Open","filename":"f"}}));
        assert!(state.begin(&offer).finish(Some(Ack::ACCEPTED)).is_none());
        let replay = state.begin(&approve(1));
        let replaced = state.begin(&approve(2));
        let current = state.begin(&approve(2));
        assert!(!state.replayed());
        assert!(
            state
                .apply(replay.finish(Some(Ack::ACCEPTED)).unwrap())
                .is_none()
        );
        assert!(state.apply(reject(replaced)).is_none());
        let mut view = snapshot();
        state.decorate(&mut view);
        assert!(view["catalog"].is_null());
        assert_eq!(
            view["files"][0]["handoff_errors"],
            json!({"approve":{"reason":"unsupported","lease":1}})
        );
        for index in [1, 2] {
            assert!(view["files"][index]["handoff_errors"].is_null());
        }
        // Even an accepted ack claiming durable chat receipts is not proof.
        let accepted = Ack::Accepted {
            history: true,
            device: true,
        };
        let update = state
            .apply(current.finish(Some(accepted)).unwrap())
            .unwrap();
        assert!(update.error().is_none());
        let mut view = snapshot();
        state.decorate(&mut view);
        assert_eq!(view, snapshot());
    }

    #[test]
    fn awaiting_a_new_cache_check_invalidates_the_previous_report() {
        let report = |lease, retention| {
            control(json!({"file":{"op":"retention","lease":lease,
            "file":{"chat":"#dev","id":"f","hash":"00".repeat(32),"size":1},"retention":retention}}))
        };
        let mut state = Handoffs::default();
        let expired = report(2, "Expired");
        let failure = reject(state.begin(&expired));
        state.apply(failure).unwrap();
        let late = state.begin(&expired);
        let mut view = json!({"files":[{"chat":"#dev","id":"f","outgoing":false,
            "access":"open","retention":"saving"}],"calendar":[],"catalog":null});
        state.decorate(&mut view);
        assert!(
            state
                .apply(late.finish(Some(Ack::ACCEPTED)).unwrap())
                .is_none()
        );
        assert_eq!(view["files"][0]["handoff_errors"]["retention"]["lease"], 2);
        let fresh = state.begin(&report(3, "Retained"));
        let update = state
            .apply(fresh.finish(Some(Ack::ACCEPTED)).unwrap())
            .unwrap();
        assert!(update.error().is_none());
    }

    #[test]
    fn newer_answer_and_then_new_invitation_retire_in_flight_feedback() {
        let dir = tempfile::tempdir().unwrap();
        let mut organizer = publications::Publications::open(
            dir.path(),
            lalia::Peer::new("b".into(), "a".into()),
            "b",
            "a",
        );
        for mut action in [json!({"op":"create"}), json!({"op":"edit","revision":1})] {
            action["chat"] = "#dev".into();
            action["id"] = "e".into();
            action["title"] = "Meeting".into();
            action["start_ms"] = 10.into();
            action["end_ms"] = 20.into();
            let line = json!({"op":"calendar","action":action}).to_string();
            assert!(
                organizer
                    .line(line.as_bytes(), |_| {})
                    .unwrap()
                    .error
                    .is_none()
            );
        }
        let answer = |serial| {
            control(json!({"calendar":{"op":"rsvp","chat":"#dev","id":"e",
            "revision":1,"reply":{"serial":serial,"response":"maybe"}}}))
        };
        let mut state = Handoffs::default();
        let old = state.begin(&answer(1));
        let latest = state.begin(&answer(2));
        assert!(state.apply(reject(old)).is_none());
        let mut stale = |serial| {
            let Control::Publication(message) = answer(serial) else {
                unreachable!()
            };
            let (ack, changed) = organizer.receive("a", message, |_| panic!("unexpected send"));
            assert!(!changed);
            Some(ack)
        };
        let failed = state.apply(latest.finish(None).unwrap()).unwrap();
        assert_eq!(failed.error().as_deref(), Some("calendar_handoff_failed"));
        let mut view = json!({"remote_endpoint":"b","files":[],"catalog":null,"calendar":[
            {"chat":"#dev","organizer":"a","id":"e","revision":1,"rsvp":"maybe"},
            {"chat":"#dev","organizer":"b","id":"e","revision":1,"rsvp":null,"rsvp_unsupported":true}
        ]});
        state.decorate(&mut view);
        assert!(view["calendar"][0]["handoff_errors"].is_null());
        assert_eq!(
            view["calendar"][1]["handoff_errors"]["rsvp"],
            json!({"revision":1,"serial":2,"reason":"unconfirmed"})
        );
        let replay = state.begin(&answer(2));
        state.apply(replay.finish(stale(2)).unwrap()).unwrap();
        state.decorate(&mut view);
        assert_eq!(
            view["calendar"][1]["handoff_errors"]["rsvp"],
            json!({"revision":1,"serial":2,"reason":"stale_revision"})
        );
        let pending = state.begin(&answer(3));
        view["calendar"][1] =
            json!({"chat":"#dev","organizer":"b","id":"e","revision":2,"rsvp":null});
        state.decorate(&mut view);
        let mut current = json!(answer(1));
        current["calendar"]["revision"] = 2.into();
        let new = state.begin(&control(current));
        assert!(state.apply(pending.finish(stale(3)).unwrap()).is_none());
        assert!(new.finish(Some(Ack::ACCEPTED)).is_none());
        view["calendar"][1]["rsvp"] = "going".into();
        state.decorate(&mut view);
        assert!(view["calendar"][1]["handoff_errors"].is_null());
    }

    #[test]
    fn rejected_tombstones_page_separately_and_replays_coalesce() {
        let mut state = Handoffs::default();
        let tombstone = |id| {
            control(json!({"catalog":{"chat":"#dev","id":format!("b{id}"),
            "generation":2,"title":null}}))
        };
        state.replay();
        for i in 0..100 {
            let change = reject(state.begin(&tombstone(i)));
            assert_eq!(state.apply(change).is_some(), i == 0);
        }
        assert!(state.replayed());
        let mut view = json!({"files":[],"calendar":[],
            "catalog":{"chat":"#dev","rows":[],"offset":1,"limit":1,"total":0}});
        state.decorate(&mut view);
        let page = &view["catalog"];
        assert_eq!(page["total"], 0);
        assert_eq!(page["handoff_total"], 100);
        assert_eq!(
            page["handoff_errors"],
            json!([{"id":"b1","failure":{"reason":"rejected","generation":2}}])
        );
        state.replay();
        for i in 0..100 {
            let duplicate = state.begin(&tombstone(i));
            assert!(
                duplicate
                    .finish(Some(Ack::Rejected {
                        reason: "different text".into()
                    }))
                    .is_none()
            );
        }
        assert!(!state.replayed());
        let old = state.begin(&tombstone(1));
        let relist =
            control(json!({"catalog":{"chat":"#dev","id":"b1","generation":3,"title":"Title"}}));
        let current = state.begin(&relist);
        assert!(
            state
                .apply(old.finish(Some(Ack::ACCEPTED)).unwrap())
                .is_none()
        );
        assert!(
            state
                .apply(current.finish(Some(Ack::ACCEPTED)).unwrap())
                .is_some()
        );
        state.decorate(&mut view);
        assert_eq!(view["catalog"]["handoff_total"], 99);
    }
}
