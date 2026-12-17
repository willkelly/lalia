//! Compare complete records before decoding, including errors and the final LF.
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdout, Command, Stdio},
};

use lalia::simulator::{JsonLines, Simulator};
use serde_json::{Value, json};

struct Pair {
    embedded: JsonLines,
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Pair {
    fn start(simulator: Simulator, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lalia-core"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            embedded: JsonLines::new(simulator),
            child,
            output,
        }
    }

    #[track_caller]
    fn send(&mut self, command: impl AsRef<[u8]>) -> Value {
        let line = command.as_ref();
        let input = self.child.stdin.as_mut().unwrap();
        input.write_all(line).unwrap();
        input.write_all(b"\n").unwrap();
        let mut reply = String::new();
        self.output.read_line(&mut reply).unwrap();
        assert_eq!(self.embedded.send(line).unwrap(), reply, "input: {line:?}");
        serde_json::from_str(&reply).unwrap()
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let mut tail = String::new();
        self.output.read_to_string(&mut tail).unwrap();
        assert!(self.child.wait().unwrap().success());
        assert!(tail.is_empty(), "unexpected output: {tail}");
    }
}

#[test]
fn full_and_windowed_history() {
    let mut pair = Pair::start(Simulator::default(), &[]);
    pair.send(r#"{"op":"snapshot"}"#);
    pair.send(r##"{"op":"submit","chat":"#dev","id":"a","text":"one\n二"}"##);
    pair.send(r##"{"op":"submit","chat":"#dev","id":"b","text":"two","reply":"a"}"##);
    let recent = pair.send(r#"{"op":"snapshot","limit":1,"seq":42}"#);
    assert_eq!(recent["windows"]["#dev"], json!({"start":1,"total":2}));
    assert_eq!(recent["rows"][0]["quoted"]["text"], "one\n二");
    let page = pair.send(r##"{"op":"snapshot","chat":"#dev","before":"b","limit":1}"##);
    assert_eq!(page["rows"][0]["id"], "a");
    let bad = pair.send(r#"{"op":"snapshot","limit":0}"#);
    assert_eq!(bad["error_kind"], "invalid_page");
    let full = pair.send(r#"{"op":"snapshot"}"#);
    assert!(full.get("windows").is_none());
    assert_eq!(full["rows"].as_array().unwrap().len(), 2);
    pair.finish();
}

#[test]
fn malformed_records_do_not_end_the_session() {
    let mut pair = Pair::start(Simulator::default(), &[]);
    for line in [
        b"".as_slice(),
        b"{",
        b"[]",
        b"\xff",
        br#"{"op":"snapshot","seq":-1}"#,
    ] {
        assert!(pair.send(line)["error"].is_string());
    }
    let bad = pair.send(r#"{"op":"edit","text":"\ud800","seq":41}"#);
    assert_eq!(bad["seq"], 41);
    assert!(bad["error"].is_string());
    assert!(pair.embedded.send(b"{}\n{}").is_err());
    let next = pair.send("{\"op\":\"snapshot\",\"seq\":42}\r");
    assert_eq!(next["seq"], 42);
    assert!(next["error"].is_null());
    pair.finish();
}

#[test]
fn independent_state_files_reopen_with_the_same_history() {
    let dir = tempfile::tempdir().unwrap();
    let embedded = dir.path().join("embedded");
    let child = dir.path().join("child");
    let start = || {
        Pair::start(
            Simulator::open(&embedded).unwrap(),
            &[child.to_str().unwrap()],
        )
    };
    let mut first = start();
    let sent = first.send(r##"{"op":"submit","seq":1,"chat":"#dev","id":"a","text":"saved"}"##);
    assert!(sent["error"].is_null());
    first.finish();
    let mut second = start();
    let view = second.send(r#"{"op":"snapshot","seq":2}"#);
    assert_eq!(view["rows"][0]["text"], "saved");
    second.finish();
}

#[test]
fn watch_session_and_revision_survive_between_records() {
    let mut pair = Pair::start(Simulator::default(), &[]);
    let preview = pair.send(r#"{"op":"watch_offer"}"#);
    let room = &preview["watch"];
    assert_eq!(room["status"], "preview");
    let join = json!({"op":"watch","seq":8,"session":room["session"],
        "revision":room["revision"],"action":{"op":"join"}});
    assert_eq!(pair.send(join.to_string())["watch"]["status"], "syncing");
    pair.send(r#"{"op":"watch_advance","ms":125}"#);
    let offline = pair.send(r#"{"op":"watch_disconnect"}"#);
    assert_eq!(offline["watch_stream"], "offline");
    pair.finish();
}

#[test]
fn invitation_from_other_endpoint_through_chat_handoff() {
    let mut creator = Pair::start(Simulator::setup_other(), &["--setup", "--other"]);
    let created = creator
        .send(r#"{"op":"invite_create","seq":1,"policy":{"addresses":["127.0.0.1:48102"]}}"#);
    let link = &created["invite_created"]["link"];
    assert!(link.is_string());
    let later = creator.send(r#"{"op":"snapshot"}"#);
    assert!(later.get("invite_created").is_none());
    creator.finish();

    let mut pair = Pair::start(Simulator::setup(), &["--setup"]);
    let inspect = json!({"op":"invite_inspect","seq":2,"link":link});
    let review = pair.send(inspect.to_string());
    let accept = json!({"op":"invite_accept","seq":3,"link_hash":review["setup"]["reviewed"],
        "expected_sender":created["setup"]["endpoint"],"trusted_origin":null,"bind":"127.0.0.1:48101"});
    assert_eq!(pair.send(accept.to_string())["setup"]["state"], "accepted");
    let chat = pair.send(r##"{"op":"submit","seq":4,"chat":"#dev","id":"a","text":"hi"}"##);
    assert!(chat.get("setup").is_none());
    assert_eq!(chat["rows"][0]["status"], "queued");
    pair.finish();
}
