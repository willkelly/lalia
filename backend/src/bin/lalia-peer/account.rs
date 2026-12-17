//! Local account transitions. No registration data enters the paired driver.

use super::registration::{self, Operation, Outcome, Status};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, Split},
    task::JoinSet,
};

pub(super) struct Account {
    origin: Option<String>,
    endpoint: String,
    status: Option<Status>,
    cached: bool,
    outstanding: Option<Pending>,
}

struct Pending {
    seq: Option<u64>,
    checking: bool,
}

// Skip chat payloads rather than constructing a second copy of every post.
#[derive(Deserialize)]
struct Command {
    op: String,
    #[serde(default)]
    seq: Value,
    #[serde(default)]
    code: Value,
}

enum Effect {
    Send {
        origin: String,
        operation: Operation,
    },
    Respond(Reply),
    Cancel(Reply),
}

pub(super) enum Local {
    Line(Vec<u8>),
    Account(Reply),
}

/// Keep the reader and job outside `next`: the peer loop may select an
/// incoming chat event at any await point, even while aborting a job.
pub(super) struct Session<R> {
    pub account: Account,
    lines: Split<R>,
    reading: bool,
    jobs: JoinSet<Outcome>,
    cancel: Option<Reply>,
}

impl<R: AsyncBufRead + Unpin> Session<R> {
    pub fn new(input: R, dir: &Path, origin: Option<String>, endpoint: String) -> Self {
        let cached = origin
            .as_deref()
            .and_then(|s| registration::cached(dir, s, &endpoint));
        Self {
            account: Account::new(origin, endpoint, cached),
            lines: input.split(b'\n'),
            reading: true,
            jobs: JoinSet::new(),
            cancel: None,
        }
    }

    pub async fn next<F>(
        &mut self,
        mut send: impl FnMut(String, Operation) -> F,
    ) -> std::io::Result<Option<Local>>
    where
        F: Future<Output = Outcome> + Send + 'static,
    {
        while self.reading {
            if self.cancel.is_some() {
                if self.account.outstanding.is_some() {
                    self.jobs.shutdown().await;
                    let reply = self.account.complete(Err("registration_cancelled".into()));
                    return Ok(Some(Local::Account(reply)));
                }
                return Ok(self.cancel.take().map(Local::Account));
            }
            tokio::select! {
                line = self.lines.next_segment() => {
                    let Some(line) = line? else { self.reading = false; continue };
                    match self.account.line(&line) {
                        None => return Ok(Some(Local::Line(line))),
                        Some(Effect::Respond(reply)) => return Ok(Some(Local::Account(reply))),
                        Some(Effect::Cancel(reply)) => self.cancel = Some(reply),
                        Some(Effect::Send { origin, operation }) => {
                            self.jobs.spawn(send(origin, operation));
                        }
                    }
                }
                Some(result) = self.jobs.join_next(), if !self.jobs.is_empty() => {
                    let reply = self.account.complete(result.unwrap_or_else(|_| Err("client_error".into())));
                    return Ok(Some(Local::Account(reply)));
                }
            }
        }
        self.jobs.shutdown().await;
        Ok(None)
    }
}

// Only the originating command may receive the private URL or an error.
#[derive(Default)]
pub(super) struct Reply {
    pub seq: Option<u64>,
    error: Option<&'static str>,
    browser_url: Option<String>,
    retry_after: Option<u32>,
}

impl Account {
    fn new(origin: Option<String>, endpoint: String, cached: Option<String>) -> Self {
        Self {
            origin,
            endpoint,
            cached: cached.is_some(),
            status: cached.map(|account_id| Status::Registered { account_id }),
            outstanding: None,
        }
    }

    /// None passes ordinary commands through unchanged, including malformed
    /// JSON (the driver owns its diagnostics).
    fn line(&mut self, line: &[u8]) -> Option<Effect> {
        if !line.trim_ascii_start().starts_with(b"{") {
            return None;
        }
        let input: Command = serde_json::from_slice(line).ok()?;
        let operation = match input.op.as_str() {
            "register_begin" => Some(Ok(Operation::Begin)),
            "register_status" => Some(Ok(Operation::Status)),
            "register_finish" => Some(Operation::finish(input.code.as_str().unwrap_or_default())),
            "register_cancel" => None,
            _ => return None,
        };
        let seq = input.seq.as_u64();
        let reject = |error| {
            Some(Effect::Respond(Reply {
                seq,
                error: Some(error),
                ..Reply::default()
            }))
        };
        if !input.seq.is_null() && seq.is_none() {
            return reject("invalid seq");
        }
        let Some(origin) = &self.origin else {
            return reject("registration_unconfigured");
        };
        let Some(operation) = operation else {
            return Some(Effect::Cancel(Reply {
                seq,
                ..Reply::default()
            }));
        };
        if self.outstanding.is_some() {
            return reject("registration_busy");
        }
        let operation = match operation {
            Ok(op) => op,
            Err(error) => return reject(error),
        };
        self.outstanding = Some(Pending {
            seq,
            checking: matches!(operation, Operation::Status),
        });
        Some(Effect::Send {
            origin: origin.clone(),
            operation,
        })
    }

    fn complete(&mut self, outcome: Outcome) -> Reply {
        let Pending { seq, checking } =
            self.outstanding.take().expect("one completion per request");
        let mut reply = Reply {
            seq,
            ..Reply::default()
        };
        match outcome {
            Ok(mut status) => {
                if let Status::Pending { browser_url } = &mut status {
                    reply.browser_url = browser_url.take();
                }
                self.status = Some(status);
                self.cached = false;
            }
            Err(error) => {
                reply.error = Some(error.code);
                reply.retry_after = error.retry_after;
                match error.code {
                    "unknown_attempt"
                        if checking
                            && matches!(
                                self.status,
                                None | Some(Status::Unregistered | Status::Registered { .. })
                            ) =>
                    {
                        self.status = Some(Status::Unregistered);
                        reply.error = None;
                    }
                    "account_disabled" => self.status = Some(Status::Unregistered),
                    "account_storage_error" => self.status = None,
                    "invalid_code" => self.status = Some(Status::CodeRequired),
                    "code_exhausted"
                    | "code_unavailable"
                    | "unknown_attempt"
                    | "attempt_taken"
                    | "attempt_in_progress" => self.status = Some(Status::Retry),
                    _ => {}
                }
            }
        }
        reply
    }

    pub fn decorate(&self, snapshot: &mut Value, reply: Option<Reply>) {
        snapshot["local_endpoint"] = json!(self.endpoint);
        if let Some(error) = reply.as_ref().and_then(|r| r.error) {
            snapshot["error"] = json!(error);
            snapshot["error_kind"] = json!(error);
        }
        let Some(origin) = &self.origin else {
            return;
        };
        let state = match &self.status {
            None => "unknown",
            Some(Status::Unregistered) => "unregistered",
            Some(Status::Pending { .. }) => "pending",
            Some(Status::CodeRequired) => "code_required",
            Some(Status::Retry) => "retry",
            Some(Status::Registered { .. }) => "registered",
        };
        let mut account = json!({"origin":origin,"endpoint":self.endpoint,"state":state});
        if let Some(Status::Registered { account_id }) = &self.status {
            account["account_id"] = json!(account_id);
            if self.cached {
                account["cached"] = json!(true);
            }
        }
        if let Some(reply) = reply {
            if let Some(error) = reply.error {
                account["error"] = json!(error);
            }
            if let Some(delay) = reply.retry_after {
                account["retry_after"] = json!(delay);
            }
            if let Some(url) = reply.browser_url {
                account["browser_url"] = json!(url);
            }
        }
        snapshot["account"] = account;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use tokio::io::{AsyncWriteExt, BufReader};

    const ORIGIN: &str = "https://auth.example.org";
    const CODE: &str = "00123456";

    fn profile() -> Account {
        Account::new(Some(ORIGIN.into()), "ab".repeat(32), None)
    }

    fn snapshot(account: &Account, reply: Option<Reply>) -> Value {
        let mut result = json!({"seq":reply.as_ref().and_then(|r| r.seq), "error":null, "rows":[]});
        account.decorate(&mut result, reply);
        assert!(!result.to_string().contains(CODE));
        assert_eq!(result["error"], result["error_kind"]);
        if account.origin.is_some() {
            assert_eq!(result["account"]["error"], result["error"]);
        }
        result
    }

    #[tokio::test]
    async fn chat_overtakes_a_delayed_request() {
        let input = br#"{"op":"register_status","seq":1}
{"op":"submit","text":"hello","seq":2}
{"op":"register_begin","seq":3}
"#;
        let dir = tempfile::tempdir().unwrap();
        let (mut writer, reader) = tokio::io::duplex(512);
        writer.write_all(input).await.unwrap();
        let mut session = Session::new(
            BufReader::new(reader),
            dir.path(),
            Some(ORIGIN.into()),
            "ab".repeat(32),
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut response = Some(rx);
        let mut send = |origin: String, operation| {
            assert_eq!(origin, ORIGIN);
            assert!(matches!(operation, Operation::Status));
            let response = response
                .take()
                .expect("no parallel request or automatic retry");
            async move { response.await.unwrap() }
        };
        let Some(Local::Line(line)) = session.next(&mut send).await.unwrap() else {
            panic!()
        };
        assert_eq!(line, br#"{"op":"submit","text":"hello","seq":2}"#);
        let Some(Local::Account(busy)) = session.next(&mut send).await.unwrap() else {
            panic!()
        };
        assert_eq!(busy.seq, Some(3));
        assert_eq!(busy.error, Some("registration_busy"));
        assert!(tx.send(Ok(Status::CodeRequired)).is_ok());
        let Some(Local::Account(done)) = session.next(&mut send).await.unwrap() else {
            panic!()
        };
        assert_eq!(done.seq, Some(1));
        let result = snapshot(&session.account, Some(done));
        assert_eq!(result["account"]["state"], "code_required");
        drop(writer);
        assert!(session.next(send).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn cancel_and_eof_drop_the_request_before_returning() {
        let input = br#"{"op":"register_begin","seq":1}
{"op":"register_cancel","seq":2}
{"op":"register_cancel","seq":3}
{"op":"register_status","seq":4}
"#;
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(
            input.as_slice(),
            dir.path(),
            Some(ORIGIN.into()),
            "ab".repeat(32),
        );
        let (tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
        let (last, eof) = tokio::sync::oneshot::channel::<Outcome>();
        let mut requests = [rx, eof].into_iter();
        let mut send = |_, _| {
            let response = requests.next().unwrap();
            async move { response.await.unwrap() }
        };
        for (seq, error) in [(1, Some("registration_cancelled")), (2, None), (3, None)] {
            let Some(Local::Account(reply)) = session.next(&mut send).await.unwrap() else {
                panic!()
            };
            assert!(tx.is_closed());
            assert_eq!(reply.seq, Some(seq));
            assert_eq!(reply.error, error);
            assert_eq!(
                snapshot(&session.account, Some(reply))["account"]["state"],
                "unknown"
            );
        }
        assert!(session.next(send).await.unwrap().is_none());
        assert!(last.is_closed());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paired_loop_keeps_registration_out_of_chat_and_restarts_offline() {
        use crate::{Pair, Paired, Peer, run, tests::local};
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let endpoint = local(dir).await;
        let id = endpoint.id().to_string();
        let remote = iroh::SecretKey::generate().public();
        let offline = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let pair: Pair = serde_json::from_value(json!({
            "remote": remote, "bind":"127.0.0.1:0", "address":offline.local_addr().unwrap(),
            "registration_origin": ORIGIN,
        }))
        .unwrap();
        let store = dir.join("chat");
        let mut driver = Paired::open(&store, Peer::new(id.clone(), remote.to_string())).unwrap();
        for n in 1..=2 {
            let seed = json!({"op":"submit","id":n.to_string(),"chat":"#dev","text":"hello"});
            let (result, _) = driver.chat.line(seed.to_string().as_bytes());
            assert!(result["error"].is_null());
        }
        let files = || {
            (
                fs::read(&store).unwrap(),
                fs::read(dir.join("chat.journal")).unwrap(),
            )
        };
        let before = files();
        let url = || format!("{ORIGIN}/register/open#ticket={}", "cd".repeat(32));
        let post = move |request: reqwest::RequestBuilder| async move {
            let request = request.build().unwrap();
            let reply = http::Response::builder().header("content-type", "application/json");
            Ok(match request.url().path() {
                "/register/begin" => {
                    reply.body(json!({"status":"pending","browser_url":url()}).to_string())
                }
                "/register/status" => reply
                    .status(429)
                    .header("retry-after", "45")
                    .body(String::new()),
                "/register/finish" => {
                    let body: Value =
                        serde_json::from_slice(request.body().unwrap().as_bytes().unwrap())
                            .unwrap();
                    assert_eq!(body["code"], CODE);
                    reply.body(json!({"status":"registered","account_id":"A-9_"}).to_string())
                }
                _ => panic!(),
            }
            .unwrap()
            .into())
        };
        let (mut writer, reader) = tokio::io::duplex(512);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let exercise = async move {
            for (seq, (op, state)) in [
                ("snapshot", "unknown"),
                ("register_begin", "pending"),
                ("snapshot", "pending"),
                ("register_status", "pending"),
                ("register_finish", "registered"),
                ("snapshot", "registered"),
            ]
            .into_iter()
            .enumerate()
            {
                let mut command = json!({"op":op,"seq":seq});
                if op == "register_finish" {
                    command["code"] = json!(CODE);
                }
                writer
                    .write_all(format!("{command}\n").as_bytes())
                    .await
                    .unwrap();
                let result = rx.recv().await.unwrap();
                assert_eq!(result["seq"], seq);
                assert_eq!(result["account"]["state"], state);
                let error = if op == "register_status" {
                    json!("rate_limited")
                } else {
                    Value::Null
                };
                assert_eq!(result["error"], error);
                assert_eq!(result["error_kind"], error);
                assert_eq!(result["account"]["error"], error);
                assert_eq!(
                    result["account"]["retry_after"],
                    if error.is_null() {
                        Value::Null
                    } else {
                        json!(45)
                    }
                );
            }
            drop(writer);
            Ok(())
        };
        let peer = run(
            dir,
            endpoint,
            pair,
            driver,
            post,
            BufReader::new(reader),
            |snapshot| {
                assert_eq!(snapshot["account"]["origin"], ORIGIN);
                assert_eq!(snapshot["account"]["endpoint"], id);
                assert!(snapshot["account"].get("cached").is_none());
                assert_eq!(snapshot["rows"][0]["text"], "hello");
                let text = snapshot.to_string();
                assert!(!text.contains(&format!("\"{CODE}\"")));
                assert_eq!(
                    text.matches(&url()).count(),
                    usize::from(snapshot["seq"] == 1)
                );
                if !snapshot["seq"].is_null() {
                    tx.send(snapshot).unwrap();
                }
                Ok(())
            },
        );
        tokio::try_join!(peer, exercise).unwrap();
        assert_eq!(files(), before);

        let mut account = Session::new(tokio::io::empty(), dir, Some(ORIGIN.into()), id).account;
        let cached = snapshot(&account, None);
        assert_eq!(cached["account"]["state"], "registered");
        assert_eq!(cached["account"]["account_id"], "A-9_");
        assert_eq!(cached["account"]["cached"], true);
        for error in ["transport_error", "unknown_attempt"] {
            account.line(br#"{"op":"register_status"}"#);
            let reply = account.complete(Err(error.into()));
            let result = snapshot(&account, Some(reply));
            if error == "transport_error" {
                assert_eq!(result["account"]["cached"], true);
            } else {
                assert!(result["error"].is_null());
                assert_eq!(result["account"]["state"], "unregistered");
                assert!(result["account"].get("account_id").is_none());
            }
        }
    }

    #[test]
    fn registration_never_uses_a_command_origin_or_overwrites_the_first_request() {
        let mut account = profile();
        assert!(account.line(br#"["register_begin",1,null]"#).is_none());
        let begin = br#"{"op":"register_begin","origin":"https://other.example.org","seq":7}"#;
        let Some(Effect::Send {
            origin,
            operation: Operation::Begin,
        }) = account.line(begin)
        else {
            panic!()
        };
        assert_eq!(origin, ORIGIN);
        assert!(account.line(br#"{"op":"submit","text":"hi"}"#).is_none());
        let Some(Effect::Respond(busy)) = account.line(br#"{"op":"register_status","seq":8}"#)
        else {
            panic!()
        };
        let busy = snapshot(&account, Some(busy));
        assert_eq!(busy["seq"], 8);
        assert_eq!(busy["account"]["error"], "registration_busy");
        assert_eq!(busy["account"]["state"], "unknown");

        let url = format!("{ORIGIN}/register/open?ticket={}", "cd".repeat(32));
        let done = account.complete(Ok(Status::Pending {
            browser_url: Some(url.clone()),
        }));
        let first = snapshot(&account, Some(done));
        assert_eq!(first["seq"], 7);
        assert_eq!(first["account"]["browser_url"], url);
        assert_eq!(
            snapshot(&account, None)["account"],
            json!({
                "origin":ORIGIN, "endpoint":"ab".repeat(32), "state":"pending"
            })
        );

        let finish = br#"{"op":"register_finish","code":"00123456","seq":9}"#;
        let Some(Effect::Send {
            operation: Operation::Finish(code),
            ..
        }) = account.line(finish)
        else {
            panic!()
        };
        assert_eq!(code, CODE);
        let done = account.complete(Err("invalid_code".into()));
        let failed = snapshot(&account, Some(done));
        assert_eq!(failed["account"]["state"], "code_required");
        assert_eq!(failed["account"]["error"], "invalid_code");
        assert!(matches!(account.line(finish), Some(Effect::Send { .. })));
        let done = account.complete(Ok(Status::Registered {
            account_id: "A-9_".into(),
        }));
        assert_eq!(snapshot(&account, Some(done))["seq"], 9);
        assert_eq!(
            snapshot(&account, None)["account"],
            json!({
                "origin":ORIGIN, "endpoint":"ab".repeat(32), "state":"registered", "account_id":"A-9_"
            })
        );
    }

    #[test]
    fn invalid_and_unconfigured_commands_never_send() {
        let mut disabled = Account::new(None, "ab".repeat(32), None);
        let Some(Effect::Respond(r)) = disabled.line(br#"{"op":"register_begin","seq":1}"#) else {
            panic!()
        };
        let result = snapshot(&disabled, Some(r));
        assert_eq!(result["seq"], 1);
        assert_eq!(result["error"], "registration_unconfigured");
        assert!(result.get("account").is_none());
        let mut account = profile();
        for code in [
            json!(12345678),
            json!("0012345 "),
            Value::Null,
            json!(false),
        ] {
            let input = json!({"op":"register_finish","code":code,"seq":2});
            let Some(Effect::Respond(r)) = account.line(input.to_string().as_bytes()) else {
                panic!()
            };
            assert_eq!(r.seq, Some(2));
            assert_eq!(r.error, Some("invalid_code_format"));
        }
        let Some(Effect::Respond(r)) = account.line(br#"{"op":"register_status","seq":-1}"#) else {
            panic!()
        };
        assert_eq!(r.seq, None);
        assert_eq!(r.error, Some("invalid seq"));
        assert!(matches!(
            account.line(br#"{"op":"register_status"}"#),
            Some(Effect::Send { .. })
        ));
        let reply = account.complete(Err("unknown_attempt".into()));
        assert_eq!(reply.seq, None);
        assert_eq!(reply.error, None);
        assert_eq!(
            snapshot(&account, Some(reply))["account"]["state"],
            "unregistered"
        );
    }

    #[hegel::test]
    fn arbitrary_interleavings_preserve_correlation_and_disclose_only_current_results(
        tc: TestCase,
    ) {
        let mut account = profile();
        let mut outstanding = None;
        let mut expected = "unknown";
        let steps = tc.draw(gs::integers::<u64>().min_value(12).max_value(64));
        for seq in 0..steps {
            let action = tc.draw(gs::integers::<u8>().max_value(5));
            if action < 3 {
                let op =
                    ["register_begin", "register_status", "register_finish"][usize::from(action)];
                let input = json!({"op":op,"seq":seq,"code":CODE});
                match account.line(input.to_string().as_bytes()).unwrap() {
                    Effect::Send { origin, .. } => {
                        assert_eq!(origin, ORIGIN);
                        assert!(outstanding.replace((seq, action)).is_none());
                    }
                    Effect::Respond(reply) => {
                        assert!(outstanding.is_some());
                        assert_eq!(reply.seq, Some(seq));
                        assert_eq!(reply.error, Some("registration_busy"));
                    }
                    Effect::Cancel(_) => unreachable!(),
                }
            } else if action == 3 {
                assert!(account.line(br#"{"op":"snapshot"}"#).is_none());
            } else if let Some((sent, op)) = outstanding.take() {
                let (outcome, next) = match (tc.draw(gs::integers::<u8>().max_value(7)), op) {
                    (7, 1) if matches!(expected, "unknown" | "unregistered" | "registered") => {
                        (Err("unknown_attempt"), "unregistered")
                    }
                    (7, 1 | 2) => (Err("unknown_attempt"), "retry"),
                    (6, _) => (Err("registration_cancelled"), expected),
                    (5, _) => (Err("attempt_taken"), "retry"),
                    (4, _) => (Err("account_disabled"), "unregistered"),
                    (0, _) => (Err("transport_error"), expected),
                    (1, _) => (
                        Ok(Status::Registered {
                            account_id: "opaque".into(),
                        }),
                        "registered",
                    ),
                    (_, 0) => (
                        Ok(Status::Pending {
                            browser_url: Some("private".into()),
                        }),
                        "pending",
                    ),
                    (2, 1) => (Ok(Status::CodeRequired), "code_required"),
                    (_, 1) => (Ok(Status::Retry), "retry"),
                    (2, _) => (Err("invalid_code"), "code_required"),
                    _ => (Err("code_exhausted"), "retry"),
                };
                expected = next;
                let error = outcome
                    .as_ref()
                    .err()
                    .copied()
                    .filter(|&error| error != "unknown_attempt" || next != "unregistered");
                let done = account.complete(outcome.map_err(Into::into));
                let result = snapshot(&account, Some(done));
                assert_eq!(result["seq"], sent);
                assert_eq!(result["account"]["error"], json!(error));
                assert_eq!(
                    result["account"]["browser_url"].is_string(),
                    error.is_none() && next == "pending"
                );
            }
            let ordinary = snapshot(&account, None);
            let view = &ordinary["account"];
            assert_eq!(view["state"], expected);
            assert_eq!(view["account_id"].is_string(), expected == "registered");
            assert!(view.get("browser_url").is_none() && view.get("error").is_none());
        }
    }
}
