use std::{fs, io::Write};

use hegel::{TestCase, generators as gs};
use lalia::{Input, Row, Send, State, driver::Driver};
use serde_json::{Value, json};

fn target(tc: &TestCase, live: &State, op: &str) -> Value {
    let eligible = |row: &Value| match op {
        "timeout" => row["status"] == "sending",
        "retry" => row["status"] == "unconfirmed",
        "receipt" => row["author"] == "will",
        _ => true,
    };
    let targets: Vec<_> = live.rows().iter().map(Row::view).filter(eligible).collect();
    if targets.is_empty() {
        return live.rows()[0].view();
    }
    tc.draw(gs::sampled_from(targets))
}

fn run(
    tc: &TestCase,
    driver: &mut Driver,
    live: &State,
    op: &str,
    seq: usize,
) -> (Input, Option<Vec<Send>>) {
    let cmd = match op {
        "connect" => return (Input::Connected, driver.apply(Input::Connected).ok()),
        "disconnect" => return (Input::Disconnected, driver.apply(Input::Disconnected).ok()),
        "online" => json!({"op":op,"value":true}),
        "submit" | "incoming" => json!({"op":op,"chat":"@mira","id":seq.to_string(),
                                      "text":format!("post {seq}"),"author":"mira"}),
        "react" | "reacted" => json!({"op":op,"chat":"@mira","msg":target(tc,live,op)["id"],
                                     "member":"mira","emoji":"👍","want":tc.draw(gs::booleans()),
                                     "opid":seq.to_string()}),
        "receipt" => json!({"op":op,"chat":"@mira","id":target(tc,live,op)["id"],
                            "kind":tc.draw(gs::sampled_from(&["peer","history","device"]))}),
        _ => {
            let row = target(tc, live, op);
            json!({"op":op,"chat":"@mira","id":row["id"],"attempt":row["attempt"]})
        }
    };
    let (reply, sends) = driver.line(cmd.to_string().as_bytes());
    let ok = reply["error"].is_null();
    if !ok {
        assert!(sends.is_empty());
    }
    (serde_json::from_value(cmd).unwrap(), ok.then_some(sends))
}

fn check(driver: &mut Driver, state: &State) {
    assert_eq!(driver.online(), state.online());
    let rows = Value::Array(state.rows().iter().map(Row::view).collect());
    assert_eq!(driver.snapshot(None, None)["rows"], rows);
}

#[hegel::test]
fn every_crash_recovers_the_last_commit(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let journal = dir.path().join("chat.journal");
    let saved = dir.path().join("saved");
    let mut driver = Driver::open(&path).unwrap();
    let mut live = State::default();
    let mut durable = State::default();

    // Fail a whole batch after append, then lose the route with sends in flight.
    let start = [
        ("submit", false),
        ("submit", false),
        ("online", true),
        ("connect", false),
        ("disconnect", true),
    ];
    let ops = gs::sampled_from(&[
        "submit",
        "incoming",
        "connect",
        "disconnect",
        "receipt",
        "timeout",
        "retry",
        "react",
        "reacted",
    ]);
    let steps = gs::tuples!(ops, gs::weighted_booleans(0.25));
    let trace = tc.draw(gs::vecs(steps).min_size(6).max_size(24));
    for (seq, (op, blocked)) in start.into_iter().chain(trace).enumerate() {
        let writes = driver.writes();
        if blocked {
            fs::rename(&path, &saved).unwrap();
            fs::create_dir(&path).unwrap();
        }
        let (input, actual) = run(&tc, &mut driver, &live, op, seq);
        if blocked {
            fs::remove_dir(&path).unwrap();
            fs::rename(&saved, &path).unwrap();
        }
        let disconnected = matches!(input, Input::Disconnected);
        let (next, sends) = live.step(input).unwrap();
        let save = !disconnected && next.rows() != live.rows();
        let failed = blocked && save;
        assert_eq!(actual, (!failed).then_some(sends), "{op}");
        assert_eq!(driver.writes(), writes + u64::from(save && !failed));
        if !failed {
            live = next;
            if save {
                durable = live.clone();
            }
        }
        check(&mut driver, &live);

        // Tear an unpublished batch or leave garbage for the next writer.
        if journal.exists() && tc.draw(gs::booleans()) {
            let head: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let mut file = fs::OpenOptions::new().append(true).open(&journal).unwrap();
            file.write_all(b"[[0,\xff{").unwrap();
            let end = file.metadata().unwrap().len();
            let keep = gs::integers::<u64>()
                .min_value(head["bytes"].as_u64().unwrap())
                .max_value(end);
            file.set_len(tc.draw(keep)).unwrap();
        }
        let (restarted, _) = durable.step(Input::Restarted).unwrap();
        let copy = dir.path().join("copy");
        fs::copy(&path, &copy).unwrap();
        if journal.exists() {
            fs::copy(&journal, dir.path().join("copy.journal")).unwrap();
        }
        let mut probe = Driver::open(&copy).unwrap();
        check(&mut probe, &restarted);
        let (connected, sends) = restarted.step(Input::Connected).unwrap();
        assert_eq!(probe.apply(Input::Connected).unwrap(), sends);
        check(&mut probe, &connected);

        if tc.draw(gs::weighted_booleans(0.2)) {
            drop(driver);
            driver = Driver::open(&path).unwrap();
            live = restarted;
            check(&mut driver, &live);
        }
    }
}
