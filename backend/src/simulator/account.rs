//! Process-local registration fixture. No profile, signing key or HTTP client.

use serde::Serialize;
use serde_json::{Value, json};

pub(super) const ORIGIN: &str = "https://registry.invalid";
const CODE: &str = "01234567";

// The registry and the last state reported to the app can differ. In
// particular, begin returns a link without replacing a live code or its
// remaining guesses (cloudflare/registration.mjs, Registry.device).
#[derive(Default)]
enum Attempt {
    #[default]
    Missing,
    Pending,
    Code(u8),
    Exhausted,
    Registered,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    #[default]
    Unknown,
    Unregistered,
    Pending,
    CodeRequired,
    Retry,
    Registered,
}

enum Request {
    Begin,
    Status,
    Finish { correct: bool },
}

#[derive(Debug, PartialEq)]
enum Reply {
    Ack,
    Browser,
    Error(&'static str, Option<u32>),
}

// A control and the request it completes share a single simulator snapshot.
#[derive(Debug, PartialEq)]
pub(super) struct Response {
    completed: Option<u64>,
    reply: Reply,
}

#[derive(Default)]
pub(super) struct Account {
    attempt: Attempt,
    state: State,
    fault: Option<(&'static str, Option<u32>)>,
    held: Option<(u64, Request)>,
}

impl Account {
    pub(super) fn line(&mut self, command: &Value) -> Option<Response> {
        let op = command["op"].as_str()?;
        match op {
            "account_error" | "account_confirm" | "account_expire" | "account_hold"
            | "account_release" | "register_begin" | "register_status" | "register_finish"
            | "register_cancel" => {}
            _ => return None,
        }
        let mut completed = None;
        let reply = match op {
            _ if !command["seq"].is_null() && !command["seq"].is_u64() => {
                Reply::Error("invalid seq", None)
            }
            "account_error" => self.arm(command),
            "account_confirm" => self.confirm(),
            "account_expire" => match self.attempt {
                Attempt::Missing | Attempt::Registered => Reply::Error("invalid_request", None),
                _ => {
                    // Only the registry knows about expiry until the next request.
                    self.attempt = Attempt::Missing;
                    Reply::Ack
                }
            },
            "register_cancel" | "account_release" => match self.held.take() {
                Some((seq, request)) => {
                    completed = Some(seq);
                    if op == "register_cancel" {
                        Reply::Error("registration_cancelled", None)
                    } else {
                        self.deliver(request)
                    }
                }
                None if op == "register_cancel" => Reply::Ack,
                None => Reply::Error("invalid_request", None),
            },
            _ if self.held.is_some() => Reply::Error("registration_busy", None),
            "account_hold" => {
                let request = &command["request"];
                match request["seq"].as_u64() {
                    Some(seq) => self.submit(request, Some(seq)),
                    None => Reply::Error("invalid_request", None),
                }
            }
            _ => self.submit(command, None),
        };
        Some(Response { completed, reply })
    }

    fn arm(&mut self, command: &Value) -> Reply {
        self.fault = Some(
            match (command["error_kind"].as_str(), command.get("retry_after")) {
                (Some("transport_error"), None) => ("transport_error", None),
                (Some("account_disabled"), None) => ("account_disabled", None),
                (Some("rate_limited"), None) => ("rate_limited", None),
                (Some("rate_limited"), Some(delay)) => {
                    let Some(seconds) = delay.as_u64().and_then(|d| u32::try_from(d).ok()) else {
                        return Reply::Error("invalid_request", None);
                    };
                    ("rate_limited", Some(seconds))
                }
                _ => return Reply::Error("invalid_request", None),
            },
        );
        Reply::Ack
    }

    fn confirm(&mut self) -> Reply {
        match self.attempt {
            Attempt::Missing | Attempt::Registered | Attempt::Exhausted => {
                return Reply::Error("invalid_request", None);
            }
            Attempt::Pending => self.attempt = Attempt::Code(5),
            Attempt::Code(_) => {}
        }
        self.state = State::CodeRequired;
        Reply::Ack
    }

    fn submit(&mut self, command: &Value, hold: Option<u64>) -> Reply {
        let request = match command["op"].as_str() {
            Some("register_begin") => Request::Begin,
            Some("register_status") => Request::Status,
            Some("register_finish") => {
                let code = command["code"].as_str().unwrap_or_default();
                if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Reply::Error("invalid_code_format", None);
                }
                Request::Finish {
                    correct: code == CODE,
                }
            }
            _ => return Reply::Error("invalid_request", None),
        };
        if let Some(seq) = hold {
            self.held = Some((seq, request));
            Reply::Ack
        } else {
            self.deliver(request)
        }
    }

    fn deliver(&mut self, request: Request) -> Reply {
        if let Some((kind, delay)) = self.fault.take() {
            if kind == "account_disabled" {
                self.attempt = Attempt::Missing;
                self.state = State::Unregistered;
            }
            return Reply::Error(kind, delay);
        }
        match request {
            Request::Begin => self.begin(),
            Request::Status => self.status(),
            Request::Finish { correct } => self.finish(correct),
        }
    }

    fn begin(&mut self) -> Reply {
        if matches!(self.attempt, Attempt::Registered) {
            return Reply::Ack;
        }
        if matches!(self.attempt, Attempt::Missing | Attempt::Exhausted) {
            self.attempt = Attempt::Pending;
        }
        self.state = State::Pending;
        Reply::Browser
    }

    fn status(&mut self) -> Reply {
        self.state = match self.attempt {
            Attempt::Missing
                if matches!(
                    self.state,
                    State::Pending | State::CodeRequired | State::Retry
                ) =>
            {
                self.state = State::Retry;
                return Reply::Error("unknown_attempt", None);
            }
            Attempt::Missing => State::Unregistered,
            Attempt::Pending => State::Pending,
            Attempt::Code(_) => State::CodeRequired,
            Attempt::Exhausted => State::Retry,
            Attempt::Registered => State::Registered,
        };
        Reply::Ack
    }

    fn finish(&mut self, correct: bool) -> Reply {
        // A failed early submission changes the peer's view to
        // retry, but doesn't cancel a pending browser confirmation.
        let error = match self.attempt {
            Attempt::Missing => "unknown_attempt",
            Attempt::Pending | Attempt::Exhausted => "code_unavailable",
            Attempt::Registered => return Reply::Ack,
            Attempt::Code(_) if correct => {
                self.attempt = Attempt::Registered;
                self.state = State::Registered;
                return Reply::Ack;
            }
            Attempt::Code(1) => {
                self.attempt = Attempt::Exhausted;
                "code_exhausted"
            }
            Attempt::Code(left) => {
                self.attempt = Attempt::Code(left - 1);
                self.state = State::CodeRequired;
                return Reply::Error("invalid_code", None);
            }
        };
        self.state = State::Retry;
        Reply::Error(error, None)
    }

    pub(super) fn decorate(&self, snapshot: &mut Value, response: Option<Response>) {
        let endpoint = snapshot
            .get("local_endpoint")
            .cloned()
            .unwrap_or_else(|| json!(super::setup::Endpoint::First.id()));
        let mut account = json!({"origin": ORIGIN, "endpoint": endpoint, "state": self.state});
        if matches!(self.state, State::Registered) {
            account["account_id"] = json!("sim-account");
        }
        if let Some((seq, _)) = &self.held {
            account["in_flight"] = json!(seq);
        }
        if let Some(Response { completed, reply }) = response {
            let target = if let Some(seq) = completed {
                account["completion"] = json!({"seq":seq});
                &mut account["completion"]
            } else {
                &mut account
            };
            match reply {
                Reply::Ack => {}
                Reply::Browser => {
                    target["browser_url"] =
                        json!(format!("{ORIGIN}/register/open#ticket={}", "cd".repeat(32)));
                }
                Reply::Error(kind, delay) => {
                    if completed.is_none() {
                        snapshot["error"] = json!(kind);
                        snapshot["error_kind"] = json!(kind);
                    }
                    target["error"] = json!(kind);
                    if let Some(seconds) = delay {
                        target["retry_after"] = json!(seconds);
                    }
                }
            }
        }
        snapshot["account"] = account;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    fn view(account: &Account) -> Value {
        let mut snapshot = json!({"rows": [], "seq": 42});
        account.decorate(&mut snapshot, None);
        let view = snapshot.as_object_mut().unwrap().remove("account").unwrap();
        assert_eq!(snapshot, json!({"rows": [], "seq": 42}));
        view
    }

    fn send(account: &mut Account, command: &Value) -> Value {
        let result = account.line(command).unwrap();
        let seq = command["seq"].as_u64();
        let mut snapshot = json!({"seq":seq});
        account.decorate(&mut snapshot, Some(result));
        assert_eq!(snapshot["seq"], json!(seq));
        assert_eq!(snapshot["error"], snapshot["error_kind"]);
        assert_eq!(snapshot["error"], snapshot["account"]["error"]);
        snapshot["account"].take()
    }

    fn step(
        account: &mut Account,
        command: Value,
        state: &str,
        error: Option<&str>,
    ) -> Option<Value> {
        let mut reply = send(account, &command);
        let mut expected =
            json!({"state":state, "origin":"https://registry.invalid", "endpoint":"ab".repeat(32)});
        if state == "registered" {
            expected["account_id"] = json!("sim-account");
        }
        assert_eq!(view(account), expected);
        let delay = reply.as_object_mut().unwrap().remove("retry_after");
        if error != Some("rate_limited") {
            assert_eq!(delay, None);
        }
        if let Some(kind) = error {
            expected["error"] = json!(kind);
        } else if command["op"] == "register_begin" && state == "pending" {
            expected["browser_url"] = json!(format!(
                "https://registry.invalid/register/open#ticket={}",
                "cd".repeat(32)
            ));
        }
        assert_eq!(reply, expected);
        delay
    }

    fn finish(code: impl Serialize) -> Value {
        json!({"op":"register_finish","code":code})
    }

    fn fault(kind: &str) -> Value {
        json!({"op":"account_error","error_kind":kind})
    }

    #[test]
    fn rejected_commands_cannot_replace_or_consume_an_armed_fault() {
        let a = &mut Account::default();
        step(a, fault("transport_error"), "unknown", None);
        let mut invalid = fault("rate_limited");
        invalid["retry_after"] = json!(u64::from(u32::MAX) + 1);
        step(a, invalid, "unknown", Some("invalid_request"));
        step(a, fault("private data"), "unknown", Some("invalid_request"));
        let invalid = json!({"op":"register_begin","seq":-1});
        step(a, invalid, "unknown", Some("invalid seq"));
        step(a, finish(12345678), "unknown", Some("invalid_code_format"));
        for request in [
            json!({"op":"register_status"}),
            json!({"op":"register_cancel","seq":3}),
            json!({"op":"account_hold","seq":3}),
        ] {
            step(
                a,
                json!({"op":"account_hold","request":request}),
                "unknown",
                Some("invalid_request"),
            );
        }
        let invalid = json!({"op":"account_hold","request":{"op":"register_finish","seq":3}});
        step(a, invalid, "unknown", Some("invalid_code_format"));
        step(
            a,
            json!({"op":"account_expire"}),
            "unknown",
            Some("invalid_request"),
        );
        let status = json!({"op":"register_status"});
        step(a, status, "unknown", Some("transport_error"));
    }

    #[test]
    fn status_distinguishes_missing_pending_and_exhausted_attempts() {
        let a = &mut Account::default();
        assert_eq!(view(a)["state"], "unknown");
        let status = || json!({"op":"register_status"});
        step(a, status(), "unregistered", None);
        step(a, finish("01234567"), "retry", Some("unknown_attempt"));
        step(a, status(), "retry", Some("unknown_attempt"));
        let begin = json!({"op":"register_begin","origin":"https://other.invalid"});
        step(a, begin, "pending", None);
        step(a, finish("01234567"), "retry", Some("code_unavailable"));
        step(a, status(), "pending", None);
        step(a, json!({"op":"account_confirm"}), "code_required", None);
        for _ in 0..4 {
            step(a, finish("11111111"), "code_required", Some("invalid_code"));
        }
        step(a, finish("11111111"), "retry", Some("code_exhausted"));
        step(
            a,
            json!({"op":"account_confirm"}),
            "retry",
            Some("invalid_request"),
        );
        step(a, finish("01234567"), "retry", Some("code_unavailable"));
        step(a, status(), "retry", None);
        step(a, json!({"op":"register_begin"}), "pending", None);
        step(a, json!({"op":"account_confirm"}), "code_required", None);
        step(a, finish("01234567"), "registered", None);
        step(
            a,
            json!({"op":"account_expire"}),
            "registered",
            Some("invalid_request"),
        );
        step(a, json!({"op":"register_begin"}), "registered", None);
        step(a, finish("11111111"), "registered", None);
    }

    #[hegel::test]
    fn expiry_and_exhaustion_require_a_fresh_begin(tc: TestCase) {
        let a = &mut Account::default();
        let confirm = || json!({"op":"account_confirm"});
        let status = || json!({"op":"register_status"});
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(2).max_value(5)) {
            step(a, json!({"op":"register_begin"}), "pending", None);
            let phase = tc.draw(gs::sampled_from(&["pending", "code_required", "retry"]));
            if phase != "pending" {
                step(a, confirm(), "code_required", None);
                let guesses = if phase == "retry" {
                    5
                } else {
                    tc.draw(gs::integers::<u8>().max_value(4))
                };
                for guess in 1..=guesses {
                    if guess == 5 {
                        step(a, finish("11111111"), "retry", Some("code_exhausted"));
                    } else {
                        step(a, finish("11111111"), "code_required", Some("invalid_code"));
                    }
                }
            }
            let expired = phase != "retry" || tc.draw(gs::booleans());
            if expired {
                step(a, json!({"op":"account_expire"}), phase, None);
            }
            step(a, confirm(), phase, Some("invalid_request"));
            step(a, status(), "retry", expired.then_some("unknown_attempt"));
            let error = if expired {
                "unknown_attempt"
            } else {
                "code_unavailable"
            };
            step(a, finish(CODE), "retry", Some(error));
            step(a, confirm(), "retry", Some("invalid_request"));
        }
        step(a, json!({"op":"register_begin"}), "pending", None);
        step(a, confirm(), "code_required", None);
        step(a, finish(CODE), "registered", None);
    }

    #[hegel::test]
    fn held_requests_act_once_at_release_or_not_at_all(tc: TestCase) {
        let mut a = Account::default();
        let mut immediate = Account::default();
        let requests = [
            json!({"op":"register_begin"}),
            json!({"op":"register_status"}),
            finish(CODE),
            finish("11111111"),
        ];
        let events = [
            fault("transport_error"),
            json!({"op":"account_error","error_kind":"rate_limited","retry_after":17}),
            json!({"op":"account_confirm"}),
            json!({"op":"account_expire"}),
        ];
        for turn in 0..tc.draw(gs::integers::<u64>().min_value(3).max_value(10)) {
            let seq = turn * 10;
            if tc.draw(gs::booleans()) {
                let fault = fault("transport_error");
                assert_eq!(send(&mut a, &fault), send(&mut immediate, &fault));
            }
            let mut request = tc.draw(gs::sampled_from(&requests));
            request["seq"] = json!(seq);
            let hold = json!({"op":"account_hold","seq":seq+1,"request":request});
            let mut pending = view(&immediate);
            pending["in_flight"] = json!(seq);
            assert_eq!(send(&mut a, &hold), pending);
            assert_eq!(a.line(&json!({"op":"snapshot"})), None);
            assert_eq!(view(&a), pending);
            let concurrent = tc.draw(gs::sampled_from(&requests));
            for other in [
                &hold,
                &concurrent,
                &json!({"op":"register_finish","seq":seq+2}),
            ] {
                let mut busy = pending.clone();
                busy["error"] = json!("registration_busy");
                assert_eq!(send(&mut a, other), busy);
            }
            let mut invalid = pending;
            invalid["error"] = json!("invalid seq");
            assert_eq!(
                send(&mut a, &json!({"op":"register_cancel","seq":-1})),
                invalid
            );
            for event in tc.draw(gs::vecs(gs::sampled_from(&events)).max_size(3)) {
                let mut expected = send(&mut immediate, &event);
                expected["in_flight"] = json!(seq);
                assert_eq!(send(&mut a, &event), expected);
            }

            // Compare with a client that sent nothing until this point.
            let mut completion = json!({"seq":seq});
            let op = if tc.draw(gs::booleans()) {
                completion["error"] = json!("registration_cancelled");
                "register_cancel"
            } else {
                let reply = send(&mut immediate, &request);
                for key in ["error", "retry_after", "browser_url"] {
                    if let Some(value) = reply.get(key) {
                        completion[key] = value.clone();
                    }
                }
                "account_release"
            };
            let mut expected = view(&immediate);
            expected["completion"] = completion;
            assert_eq!(send(&mut a, &json!({"op":op,"seq":seq+3})), expected);
            assert_eq!(view(&a), view(&immediate));
            assert_eq!(
                send(&mut a, &json!({"op":"register_cancel"})),
                view(&immediate)
            );
            let mut empty = view(&immediate);
            empty["error"] = json!("invalid_request");
            assert_eq!(send(&mut a, &json!({"op":"account_release"})), empty);
            let status = json!({"op":"register_status"});
            assert_eq!(send(&mut a, &status), send(&mut immediate, &status));
        }
    }

    #[hegel::test]
    fn only_delivered_well_formed_guesses_spend_the_budget(tc: TestCase) {
        let a = &mut Account::default();
        step(a, json!({"op":"register_begin"}), "pending", None);
        step(a, json!({"op":"account_confirm"}), "code_required", None);
        let wrong = || finish("12345678");
        let actions = &[
            "register_begin",
            "register_status",
            "register_cancel",
            "account_confirm",
            "malformed",
            "interrupted",
            "cancelled",
        ];
        let guesses = tc.draw(gs::integers::<u8>().max_value(4));
        let mut state = "code_required";
        for turn in 0..=guesses {
            for op in tc.draw(gs::vecs(gs::sampled_from(actions)).max_size(10)) {
                match op {
                    "malformed" => {
                        let code = tc.draw(gs::sampled_from(&[
                            json!(12345678),
                            json!("1234567"),
                            json!("０1234567"),
                            json!("1234567 "),
                        ]));
                        step(a, finish(code), state, Some("invalid_code_format"));
                    }
                    "interrupted" => {
                        step(a, fault("transport_error"), state, None);
                        step(a, wrong(), state, Some("transport_error"));
                    }
                    "cancelled" => {
                        let mut request = wrong();
                        request["seq"] = json!(turn);
                        let hold = json!({"op":"account_hold","request":request});
                        assert_eq!(send(a, &hold)["in_flight"], turn);
                        let reply = send(a, &json!({"op":"register_cancel"}));
                        assert_eq!(
                            reply["completion"],
                            json!({"seq":turn,"error":"registration_cancelled"})
                        );
                        assert_eq!(view(a)["state"], state);
                    }
                    _ => {
                        state = match op {
                            "register_begin" => "pending",
                            "register_cancel" => state,
                            _ => "code_required",
                        };
                        step(a, json!({"op":op}), state, None);
                    }
                }
            }
            if turn < guesses {
                state = "code_required";
                step(a, wrong(), state, Some("invalid_code"));
            }
        }
        if guesses == 4 && tc.draw(gs::booleans()) {
            step(a, wrong(), "retry", Some("code_exhausted"));
        } else {
            step(a, finish("01234567"), "registered", None);
        }
    }

    #[hegel::test]
    fn one_shot_faults_are_correlated_with_the_next_request(tc: TestCase) {
        let a = &mut Account::default();
        let mut state = "unknown";
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(2).max_value(10)) {
            let mut limit = fault("rate_limited");
            if tc.draw(gs::booleans()) {
                limit["retry_after"] = json!(tc.draw(gs::integers::<u32>()));
            }
            step(a, limit.clone(), state, None);
            step(a, json!({"op":"register_cancel"}), state, None);
            assert_eq!(a.line(&json!({"op":"snapshot"})), None);
            assert_eq!(view(a)["state"], state);
            let op = tc.draw(gs::sampled_from(&[
                "register_status",
                "register_begin",
                "register_finish",
            ]));
            let command = json!({"op":op,"code":"01234567"});
            let delay = step(a, command, state, Some("rate_limited"));
            assert_eq!(delay.as_ref(), limit.get("retry_after"));
            let status = || json!({"op":"register_status"});
            if state == "unknown" {
                state = "unregistered";
            }
            step(a, status(), state, None);
            if state == "registered" {
                step(a, fault("account_disabled"), state, None);
                state = "unregistered";
                step(a, status(), state, Some("account_disabled"));
                step(a, status(), state, None);
            } else {
                step(a, json!({"op":"register_begin"}), "pending", None);
                step(a, json!({"op":"account_confirm"}), "code_required", None);
                state = "registered";
                step(a, finish("01234567"), state, None);
            }
        }
    }
}
