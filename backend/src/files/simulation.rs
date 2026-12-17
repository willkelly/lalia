//! Deterministic file sources. Exercise the real offer machine and card
//! projection without creating files, opening paths or simulating elapsed time.
use super::{
    Action, Card, Download, Error, Event, Key, Refusal, Report, Retention, Share, Source, State,
    core, parse_action,
};
use crate::{Peer, directory, driver::Driver};
use lalia_core::LOCAL;
use serde_json::{Value, json};

const REMOTE: &str = "mira";
const LIMIT: u64 = 8 << 30;

pub(crate) struct Files {
    local: &'static str,
    remote: &'static str,
    incoming: State,
    outgoing: State,
    reachable: bool,
}

impl Default for Files {
    fn default() -> Self {
        let peer = Peer::new(LOCAL.into(), REMOTE.into())
            .with_chats(directory().filter(|c| c.id != "@noah").collect())
            .expect("simulated directory");
        Self::new(peer, (LOCAL, REMOTE))
    }
}

impl Files {
    pub(crate) fn new(peer: Peer, (local, remote): (&'static str, &'static str)) -> Self {
        Self {
            local,
            remote,
            outgoing: State::new(peer.clone(), &[remote]).expect("simulated recorder"),
            incoming: State::new(peer, &[local]).expect("simulated recorder"),
            reachable: true,
        }
    }

    pub(crate) fn decorate(&self, snapshot: &mut Value) {
        snapshot["file_peer"] = json!(self.remote);
        snapshot["file_max_bytes"] = json!(LIMIT);
        let sending = Card {
            sending: true,
            online: self.reachable,
            trust_recorder: true,
            ..Card::default()
        };
        snapshot["files"] = self
            .outgoing
            .offers()
            .map(|r| sending.render(r))
            .chain(self.incoming.offers().map(|r| Card::default().render(r)))
            .collect();
    }

    pub(crate) fn line(
        &mut self,
        driver: &mut Driver,
        command: &Value,
    ) -> Option<Result<(), String>> {
        let op = command["op"].as_str()?;
        if !matches!(
            op,
            "file_offer"
                | "file_source"
                | "file_progress"
                | "file_deny"
                | "file_revoke"
                | "file_expire"
                | "file_recorder"
                | "file"
        ) {
            return None;
        }
        Some(self.run(driver, op, command).map_err(|e| e.to_string()))
    }

    fn run(&mut self, driver: &mut Driver, op: &str, cmd: &Value) -> Result<(), Error> {
        if op == "file" {
            return self.action(parse_action(
                cmd["action"].clone(),
                self.local,
                self.remote,
            )?);
        }
        let text = |field: &str, default: &str| match cmd.get(field) {
            None => Ok(default.to_owned()),
            Some(v) => v.as_str().map(str::to_owned).ok_or(Error::InvalidCommand),
        };
        let expected = if op == "file_recorder" {
            self.local
        } else {
            self.remote
        };
        let sender = text("sender", expected)?;
        if sender != expected && !(op == "file_offer" && sender == self.local) {
            return Err(Error::WrongPeer);
        }
        let key = (text("chat", "#dev")?, sender, text("id", "case")?);
        match op {
            "file_offer" => {
                let filename = text("filename", "case.zip")?;
                let size = cmd
                    .get("size")
                    .map_or(Some(24 << 20), Value::as_u64)
                    .ok_or(Error::InvalidCommand)?;
                let ts = cmd
                    .get("ts")
                    .map_or(Some(0), Value::as_i64)
                    .ok_or(Error::InvalidCommand)?;
                if size > LIMIT {
                    return Err(Error::TooLarge);
                }
                if key.2.len() > 1024 || key.2.contains(char::is_control) {
                    return Err(core::Error::InvalidOffer.into());
                }
                let (book, recipient) = if key.1 == self.local {
                    (&mut self.outgoing, self.remote)
                } else {
                    (&mut self.incoming, self.local)
                };
                let share = Share {
                    chat: key.0.clone(),
                    sender: key.1.clone(),
                    recipient: recipient.into(),
                    id: key.2.clone(),
                    blob: core::Blob {
                        // A deterministic fixture identifier, never a hash
                        // presented to the real blob transport.
                        id: *blake3::hash(format!("{size}:{filename}").as_bytes()).as_bytes(),
                        size,
                    },
                };
                let mut state = book.offer(&key.1, share, &filename)?;
                if book.get(&key).is_none() {
                    if key.1 == self.remote {
                        state = state
                            .step(&key, Event::Reachable(Source::Sender, self.reachable))?
                            .0;
                    }
                    // Only chat survives a simulator restart. Restore
                    // the card without resubmitting a restamped post.
                    if let Some(post) = driver.attachment_post(&key.0, &key.1, &key.2) {
                        if post.message().text != filename {
                            return Err(core::Error::ConflictingOffer.into());
                        }
                    } else {
                        driver
                            .simulate_attachment(&key.0, &key.1, &key.2, &filename, ts)
                            .map_err(|_| Error::PostFailed)?;
                    }
                }
                *book = state;
            }
            "file_source" => {
                let online = cmd["reachable"].as_bool().ok_or(Error::InvalidCommand)?;
                let mut state = self.incoming.clone();
                for row in self.incoming.offers() {
                    state = state
                        .step(&row.share.key(), Event::Reachable(Source::Sender, online))?
                        .0;
                }
                self.incoming = state;
                self.reachable = online;
            }
            "file_revoke" => {
                self.incoming = self.incoming.step(&key, Event::Revoke(self.remote))?.0
            }
            "file_expire" => self.incoming = self.incoming.step(&key, Event::Expire)?.0,
            "file_recorder" => self.record(&key, cmd)?,
            "file_deny" | "file_progress" => {
                let row = self.incoming.get(&key).ok_or(core::Error::UnknownOffer)?;
                let attempt = cmd
                    .get("attempt")
                    .map_or(Some(row.attempt), Value::as_u64)
                    .ok_or(Error::InvalidCommand)?;
                if op == "file_deny" {
                    if !matches!(row.download, Download::Fetching(Source::Sender)) {
                        return Err(core::Error::InvalidStage.into());
                    }
                    self.incoming = self.incoming.step(&key, Event::Denied(attempt))?.0;
                    return Ok(());
                }
                let bytes = cmd["bytes"].as_u64().ok_or(Error::InvalidCommand)?;
                let actual = row.share.blob;
                if (attempt == row.attempt && bytes < row.bytes) || bytes > actual.size {
                    return Err(core::Error::ProgressOutOfBounds.into());
                }
                if !matches!(row.download, Download::Fetching(_)) {
                    return Err(core::Error::InvalidStage.into());
                }
                self.incoming = if bytes == actual.size {
                    let measured = self
                        .incoming
                        .step(&key, Event::Measured { attempt, actual })?
                        .0;
                    measured.step(&key, Event::Published(attempt))?.0
                } else {
                    self.incoming
                        .step(&key, Event::Progress { attempt, bytes })?
                        .0
                };
            }
            _ => return Err(Error::InvalidCommand),
        }
        Ok(())
    }

    fn action(&mut self, action: Action) -> Result<(), Error> {
        let (book, key, event) = match action {
            Action::Download { chat, id } => (
                &mut self.incoming,
                (chat, self.remote.into(), id),
                Event::Download(self.local),
            ),
            Action::Cancel { chat, id } => (
                &mut self.incoming,
                (chat, self.remote.into(), id),
                Event::Cancel(self.local),
            ),
            Action::Open { chat, sender, id } if sender == self.local => {
                self.outgoing
                    .get(&(chat, sender, id))
                    .ok_or(core::Error::UnknownOffer)?;
                return Ok(());
            }
            Action::Open { sender, .. } if sender != self.remote => return Err(Error::WrongPeer),
            Action::Open { chat, id, .. }
            | Action::Export { chat, id, .. }
            | Action::Verify { chat, id } => {
                let row = self
                    .incoming
                    .get(&(chat, self.remote.into(), id))
                    .ok_or(core::Error::UnknownOffer)?;
                if row.download != Download::Cached {
                    return Err(Error::Unavailable);
                }
                return Ok(());
            }
            Action::Approve { chat, id } => {
                let key = (chat, self.local.into(), id);
                let row = self.outgoing.get(&key).ok_or(core::Error::UnknownOffer)?;
                let event = Event::Approve {
                    by: self.local,
                    recorder: self.remote,
                    lease: row.copies[0].approval_lease()?,
                };
                (&mut self.outgoing, key, event)
            }
            Action::Revoke { chat, id } => (
                &mut self.outgoing,
                (chat, self.local.into(), id),
                Event::Revoke(self.local),
            ),
            Action::Expire { chat, id } => (
                &mut self.outgoing,
                (chat, self.local.into(), id),
                Event::Expire,
            ),
            Action::Offer { .. } => return Err(Error::Unavailable),
            Action::CancelPending { .. } => return Err(Error::StalePending),
        };
        *book = book.step(&key, event)?.0;
        Ok(())
    }

    fn record(&mut self, key: &Key, cmd: &Value) -> Result<(), Error> {
        let row = self.outgoing.get(key).ok_or(core::Error::UnknownOffer)?;
        if !self.reachable {
            return Err(Error::Unavailable);
        }
        let copy = &row.copies[0];
        let lease = cmd
            .get("lease")
            .map_or(Some(copy.lease), Value::as_u64)
            .ok_or(Error::InvalidCommand)?;
        let report = match cmd["report"].as_str() {
            Some("progress") => {
                Report::Progress(cmd["bytes"].as_u64().ok_or(Error::InvalidCommand)?)
            }
            Some("retained") => Report::VerifiedRetention,
            Some("policy") => Report::RefusedFor(Refusal::Policy),
            Some("source_denied") => Report::RefusedFor(Refusal::SourceDenied),
            Some("cancelled") => Report::RefusedFor(Refusal::Cancelled),
            Some("revoked") => Report::Revoked,
            Some("expired") => Report::Expired,
            _ => return Err(Error::InvalidCommand),
        };
        // Only simulate work on a requested save, never manufacture early
        // evidence that would become a receipt on a later approval.
        match (copy.retention, report) {
            (Retention::Saving(old), Report::Progress(bytes))
                if lease == copy.lease && bytes < old =>
            {
                return Err(core::Error::ProgressOutOfBounds.into());
            }
            (Retention::Saving(_), _)
            | (
                Retention::Retained,
                Report::Revoked | Report::Expired | Report::VerifiedRetention,
            ) => {}
            _ => return Err(core::Error::InvalidStage.into()),
        }
        self.outgoing = self
            .outgoing
            .step(
                key,
                Event::Storage {
                    by: self.remote,
                    share: &row.share,
                    lease,
                    report,
                },
            )?
            .0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator::Simulator;
    use hegel::{TestCase, generators as gs};

    fn send(sim: &mut Simulator, cmd: Value) -> Value {
        sim.line(&serde_json::to_vec(&cmd).unwrap())
    }

    fn action(op: &str, sender: &str) -> Value {
        json!({"op":"file","action":{"op":op,"chat":"#dev","id":"case","sender":sender}})
    }

    #[hegel::test]
    fn a_recorder_needs_consent_and_a_current_lease(tc: TestCase) {
        let total = tc.draw(gs::integers::<u64>().min_value(1).max_value(LIMIT));
        let bytes = tc.draw(gs::integers::<u64>().min_value(1).max_value(total));
        let mut sim = Simulator::default();
        let mut line = |cmd| send(&mut sim, cmd);
        let report = |name| json!({"op":"file_recorder","report":name});
        let progress = |n| json!({"op":"file_recorder","report":"progress","bytes":n,"seq":7});
        let offered = line(json!({"op":"file_offer","sender":LOCAL,"size":total}));
        assert_eq!(offered["files"][0]["retention"], "unrequested");
        assert_eq!(offered["files"][0]["can_approve"], true);
        assert_eq!(line(report("retained"))["file_error"], "invalid_stage");
        let saving = line(action("approve", LOCAL));
        assert_eq!(saving["files"][0]["saved_bytes"], 0);
        assert_eq!(saving["files"][0]["can_approve"], false);
        assert_eq!(line(progress(bytes))["files"][0]["saved_bytes"], bytes);
        for invalid in [bytes - 1, total + 1] {
            let failed = line(progress(invalid));
            assert_eq!(failed["seq"], 7);
            assert_eq!(failed["error_kind"], "progress_out_of_bounds");
            assert_eq!(failed["files"][0]["saved_bytes"], bytes);
        }
        let offline = line(json!({"op":"file_source","reachable":false}));
        assert_eq!(offline["files"][0]["recorder_online"], false);
        assert_eq!(line(report("retained"))["file_error"], "unavailable");
        let online = line(json!({"op":"file_source","reachable":true}));
        assert_eq!(online["files"][0]["saved_bytes"], bytes);
        assert_eq!(line(progress(total))["files"][0]["retention"], "saving");

        let reason = tc.draw(gs::sampled_from(&[
            "policy",
            "source_denied",
            "cancelled",
            "expired",
            "revoked",
        ]));
        if matches!(reason, "expired" | "revoked") {
            assert_eq!(
                line(report("retained"))["files"][0]["retention"],
                "retained"
            );
        }
        let ended = line(report(reason));
        let card = &ended["files"][0];
        assert_eq!(card["access"], "open");
        if matches!(reason, "expired" | "revoked") {
            assert_eq!(card["retention"], reason);
        } else {
            assert_eq!(card["retention"], "refused");
            assert_eq!(card["refusal"], reason);
        }
        assert_eq!(card["can_approve"], reason != "cancelled");
        let renewed = line(action("approve", LOCAL));
        if reason == "cancelled" {
            assert_eq!(renewed["file_error"], "closed");
            return;
        }
        assert_eq!(renewed["files"], saving["files"]);
        for old in ["retained", "policy"] {
            let stale = line(json!({"op":"file_recorder","report":old,"lease":0}));
            assert!(stale["error"].is_null());
            assert_eq!(stale["files"], renewed["files"]);
        }
        let retained = line(json!({"op":"file_recorder","report":"retained","lease":1}));
        assert_eq!(retained["files"][0]["retention"], "retained");
        assert_eq!(retained["files"][0]["saved_bytes"], total);
        assert_eq!(retained["rows"], offered["rows"]);
    }

    #[hegel::test]
    fn repeating_a_sample_after_restart_keeps_its_post_and_time(tc: TestCase) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let open = || Simulator::open(&path).unwrap();
        let sender = if tc.draw(gs::booleans()) {
            LOCAL
        } else {
            REMOTE
        };
        let mut offer =
            json!({"op":"file_offer","id":"notes","filename":"notes.zip","sender":sender,"ts":123});
        let first = send(&mut open(), offer.clone());
        let mut sim = open();
        offer["ts"] = tc.draw(gs::integers::<i64>().min_value(124)).into();
        let mut changed = offer.clone();
        changed["filename"] = json!("other.zip");
        assert_eq!(send(&mut sim, changed)["file_error"], "conflicting_offer");
        let again = send(&mut sim, offer.clone());
        assert!(again["file_error"].is_null());
        assert_eq!(again["files"][0]["ts"], 123);
        assert_eq!(again["files"][0]["post_id"], first["files"][0]["post_id"]);
        assert_eq!(again["rows"].as_array().unwrap().len(), 1);
        offer["id"] = json!("new");
        let fresh = send(&mut sim, offer);
        assert!(fresh["file_error"].is_null());
        assert_eq!(fresh["rows"].as_array().unwrap().len(), 2);
        assert_ne!(fresh["files"][0]["post_id"], fresh["files"][1]["post_id"]);
    }

    #[hegel::test]
    fn opposite_directions_share_an_id_but_never_a_post_or_grant(tc: TestCase) {
        let mut sim = Simulator::default();
        let mut line = |cmd| send(&mut sim, cmd);
        let local = json!({"op":"file_offer","sender":LOCAL,"filename":"ours","ts":51});
        let remote = json!({"op":"file_offer","filename":"theirs","ts":77});
        let both = if tc.draw(gs::booleans()) {
            line(local.clone());
            line(remote)
        } else {
            line(remote);
            line(local.clone())
        };
        let rows = both["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(both["files"].as_array().unwrap().len(), 2);
        for card in both["files"].as_array().unwrap() {
            let row = rows.iter().find(|r| r["id"] == card["post_id"]).unwrap();
            assert_eq!(row["file"], json!({"id":"case","sender":card["sender"]}));
            assert_eq!(row["author"], card["sender"]);
            assert_eq!(row["text"], card["filename"]);
            assert_eq!(row["ts"], card["ts"]);
            assert_eq!(card["outgoing"], card["sender"] == LOCAL);
        }
        for cmd in [action("approve", REMOTE), action("download", LOCAL)] {
            let refusal = line(cmd);
            for field in ["error", "error_kind", "file_error"] {
                assert_eq!(refusal[field], "wrong_peer");
            }
        }
        let fetching = line(action("download", REMOTE));
        assert_eq!(fetching["files"][1]["download"], "fetching");
        line(action("approve", LOCAL));
        let (op, access) = if tc.draw(gs::booleans()) {
            ("expire", "expired")
        } else {
            ("revoke", "revoked")
        };
        let closed = line(action(op, LOCAL));
        assert_eq!(closed["files"][0]["access"], access);
        assert_eq!(closed["files"][0]["retention"], access);
        assert_eq!(closed["files"][0]["controls"], json!(["open"]));
        assert_eq!(closed["files"][1], fetching["files"][1]);
        assert_eq!(line(action("approve", LOCAL))["file_error"], "closed");
        assert_eq!(line(action("open", REMOTE))["file_error"], "unavailable");
        let open = line(action("open", LOCAL));
        assert!(open["error"].is_null() && open.get("file_path").is_none());
        let replay = line(local);
        assert_eq!(replay["rows"], both["rows"]);
        assert_eq!(replay["files"], closed["files"]);
    }

    #[hegel::test]
    fn denied_source_needs_readvertisement_and_a_fresh_attempt(tc: TestCase) {
        let bytes = tc.draw(gs::integers::<u64>().min_value(1).max_value(LIMIT - 1));
        let mut sim = Simulator::default();
        let mut line = |cmd| send(&mut sim, cmd);
        let offer = json!({"op":"file_offer","size":LIMIT});
        line(offer.clone());
        line(action("download", REMOTE));
        line(json!({"op":"file_progress","bytes":bytes}));
        let denied = line(json!({"op":"file_deny"}));
        assert_eq!(denied["files"][0]["waiting_for"], "source_denied");
        assert_eq!(denied["files"][0]["retryable"], false);
        line(json!({"op":"file_source","reachable":false}));
        line(json!({"op":"file_source","reachable":true}));
        assert_eq!(line(action("download", REMOTE))["files"], denied["files"]);
        let ready = line(offer);
        assert_eq!(ready["files"][0]["retryable"], true);
        assert_eq!(ready["files"][0]["download"], "waiting");
        let retry = line(action("download", REMOTE));
        assert_eq!(retry["files"][0]["download"], "fetching");
        assert_eq!(retry["files"][0]["bytes"], bytes);
        for stale in [
            json!({"op":"file_deny","attempt":1}),
            json!({"op":"file_progress","bytes":LIMIT,"attempt":1}),
        ] {
            let late = line(stale);
            assert!(late["error"].is_null());
            assert_eq!(late["files"], retry["files"]);
        }
        let done = line(json!({"op":"file_progress","bytes":LIMIT,"attempt":2}));
        assert_eq!(done["files"][0]["download"], "cached");
        assert_eq!(done["files"][0]["retention"], "unrequested");
    }

    #[hegel::test]
    fn interruption_keeps_exact_progress_and_only_one_card(tc: TestCase) {
        let mut sim = Simulator::default();
        let total = tc.draw(gs::integers::<u64>().min_value(2).max_value(LIMIT));
        let bytes = tc.draw(gs::integers::<u64>().min_value(1).max_value(total - 1));
        let offer = json!({"op":"file_offer","size":total});
        let action = |op| action(op, REMOTE);
        let progress = |bytes| json!({"op":"file_progress","bytes":bytes,"seq":42});
        let source = |reachable| json!({"op":"file_source","reachable":reachable});
        let mut line = |cmd| send(&mut sim, cmd);
        let first = line(offer.clone());
        assert_eq!(
            first["rows"][0]["file"],
            json!({"sender":"mira","id":"case"})
        );
        assert_eq!(first["files"][0]["download"], "offered");
        assert_eq!(line(action("download"))["files"][0]["download"], "fetching");
        line(progress(bytes));
        for invalid in [bytes - 1, total + 1] {
            let failed = line(progress(invalid));
            assert_eq!(failed["seq"], 42);
            assert_eq!(failed["error_kind"], "progress_out_of_bounds");
            assert_eq!(failed["files"][0]["bytes"], bytes);
        }
        assert_eq!(line(source(false))["files"][0]["download"], "waiting");
        assert_eq!(line(progress(total))["error_kind"], "invalid_stage");
        let repeated = line(offer);
        assert_eq!(repeated["rows"], first["rows"]);
        assert_eq!(repeated["files"].as_array().unwrap().len(), 1);
        assert_eq!(repeated["files"][0]["bytes"], bytes);
        let cancel = tc.draw(gs::booleans());
        if cancel {
            assert_eq!(line(action("cancel"))["files"][0]["bytes"], 0);
        }
        let resumed = line(source(true));
        if cancel {
            assert_eq!(resumed["files"][0]["download"], "offered");
            line(action("download"));
        } else {
            assert_eq!(resumed["files"][0]["bytes"], bytes);
        }
        assert_eq!(line(action("open"))["file_error"], "unavailable");
        assert_eq!(line(progress(total))["files"][0]["bytes"], total);
        let closed = line(json!({"op":"file_revoke"}));
        assert_eq!(closed["files"][0]["download"], "cached");
        assert_eq!(closed["files"][0]["access"], "revoked");
        let open = line(action("open"));
        assert!(open["error"].is_null() && open.get("file_path").is_none());
    }

    #[test]
    fn reveal_uses_the_post_id_even_when_its_row_has_left_the_window() {
        let mut sim = Simulator::default();
        send(&mut sim, json!({"op":"file_offer","ts":777}));
        send(
            &mut sim,
            json!({"op":"submit","chat":"#dev","id":"later","text":"newer"}),
        );
        let latest = send(&mut sim, json!({"op":"snapshot","limit":1}));
        let card = &latest["files"][0];
        assert_eq!(card["ts"], 777);
        assert_eq!(latest["rows"][0]["id"], "later");
        let mut request =
            json!({"op":"snapshot","chat":"#dev","limit":1,"through":card["post_id"],"seq":12});
        let revealed = send(&mut sim, request.clone());
        assert_eq!(revealed["seq"], 12);
        assert_eq!(revealed["rows"][0]["id"], card["post_id"]);
        assert_eq!(revealed["windows"]["#dev"], json!({"start":0,"total":2}));
        request["before"] = json!("later");
        let failed = send(&mut sim, request);
        assert!(failed["error"].is_string());
        assert_eq!(failed["rows"], latest["rows"]);
    }

    #[test]
    fn a_failed_post_cannot_leave_an_orphan_offer() {
        for sender in [LOCAL, REMOTE] {
            let offer = json!({"op":"file_offer","sender":sender});
            let posted = send(&mut Simulator::default(), offer.clone());
            let mut other = Simulator::default();
            send(
                &mut other,
                json!({"op":"submit","chat":"#dev","id":posted["rows"][0]["id"],"text":"unrelated"}),
            );
            let failed = send(&mut other, offer);
            assert_eq!(failed["file_error"], "file_post_failed");
            assert_eq!(failed["files"], json!([]));
            assert_eq!(failed["rows"][0]["text"], "unrelated");
        }
    }
}
