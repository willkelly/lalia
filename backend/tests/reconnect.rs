//! An abrupt process exit sends no QUIC close. The survivor must learn
//! about the new process without a local command or an idle timeout.

use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::UdpSocket,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use iroh::SecretKey;
use serde_json::{Value, json};

struct Client {
    child: Child,
    lines: mpsc::Receiver<io::Result<String>>,
}

impl Client {
    fn start<'a>(scope: &'a thread::Scope<'a, '_>, dir: &Path) -> Self {
        Self::with_args(scope, dir, &[])
    }

    fn with_args<'a>(scope: &'a thread::Scope<'a, '_>, dir: &Path, args: &[&str]) -> Self {
        let (tx, lines) = mpsc::sync_channel(1);
        let child = Command::new(env!("CARGO_BIN_EXE_lalia-peer"))
            .arg(dir)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Self { child, lines };
        // Keep the child on the test thread so unwinding kills it and
        // releases the reader even if the peer never writes another line.
        let stdout = client.child.stdout.take().unwrap();
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        client
    }

    #[track_caller]
    fn snapshot(&self) -> Value {
        self.until(|_| true)
    }

    #[track_caller]
    fn until(&self, matches: impl Fn(&Value) -> bool) -> Value {
        self.expect(None, matches)
    }

    #[track_caller]
    fn expect(&self, error: Option<&str>, matches: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("waiting for peer snapshot")
                .unwrap();
            let value: Value = serde_json::from_str(&line).unwrap();
            if matches(&value) {
                assert_eq!(value["error"], json!(error), "{value}");
                if error.is_some() {
                    assert_eq!(value["error_kind"], json!(error), "{value}");
                }
                return value;
            }
            assert!(value["error"].is_null(), "{value}");
            assert!(Instant::now() < deadline, "missing peer update: {value}");
        }
    }

    fn submit(&mut self, id: &str) {
        let post = json!({"op":"submit","chat":"#dev","id":id,"text":id});
        writeln!(self.child.stdin.as_mut().unwrap(), "{post}").unwrap();
    }

    fn file(&mut self, seq: u64, action: Value) -> Value {
        self.action("file", seq, action, None)
    }

    fn action(&mut self, op: &str, seq: u64, action: Value, error: Option<&str>) -> Value {
        self.command(op, seq, action);
        self.expect(error, |s| s["seq"] == seq)
    }

    fn command(&mut self, op: &str, seq: u64, action: Value) {
        let command = json!({"op":op,"seq":seq,"action":action});
        writeln!(self.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    }
}

#[test]
fn chat_recorder_refuses_even_an_approved_file_without_file_policy() {
    let dirs = profiles(true);
    let [a, b] = dirs.each_ref().map(|d| d.path());
    let path = b.join("peer.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config.as_object_mut().unwrap().remove("file_recorder");
    config["recorder"] = json!(true);
    fs::write(path, config.to_string()).unwrap();
    let path = a.join("sample");
    fs::write(&path, "not authorized").unwrap();
    thread::scope(|scope| {
        let recorder = Client::with_args(scope, b, &["recorder"]);
        let mut sender = Client::start(scope, a);
        sender.until(|s| s["online"] == true);
        sender.file(1, json!({"op":"offer","id":"f","chat":"#dev","path":path}));
        sender.file(2, json!({"op":"approve","id":"f","chat":"#dev"}));
        let refused = sender.until(|s| s["files"][0]["retention"] == "refused");
        assert_eq!(refused["files"][0]["refusal"], "policy");
        let status = recorder.until(|s| s["refused"] == 1);
        assert_eq!(status["file_quota"], Value::Null);
        assert_eq!(
            status["policy_refusals"],
            json!({"disabled":1,"capacity":0,"publishing":0,"unspecified":0})
        );
        sender.file(3, json!({"op":"revoke","id":"f","chat":"#dev"}));
        let closed = recorder.until(|s| s["refused"] == 0);
        assert_eq!(closed["policy_refusals"]["disabled"], 0);
    });
}

#[test]
fn recorder_ignores_stdin_honors_approval_and_charges_retained_bytes_after_restart() {
    let dirs = profiles(true);
    let [a, b] = dirs.each_ref().map(|d| d.path());
    for (dir, flag) in [(a, "trust_recorder"), (b, "recorder")] {
        let path = dir.join("peer.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        config[flag] = json!(true);
        fs::write(path, config.to_string()).unwrap();
    }
    let source = a.join("sensitive-name");
    fs::write(&source, b"abc").unwrap();
    thread::scope(|scope| {
        let start = |limit: &str| {
            let mut client = Client::with_args(scope, b, &["recorder", limit]);
            client.command(
                "file",
                1,
                json!({"op":"offer","chat":"#dev","id":"injected","path":source}),
            );
            drop(client.child.stdin.take());
            client
        };
        let recorder = start("3");
        let mut sender = Client::start(scope, a);
        recorder.until(|s| s["online"] == true);
        sender.until(|s| s["online"] == true);
        sender.submit("private");
        let saved = sender.until(|s| s["rows"][0]["history"] == true);
        assert_eq!(saved["files"], json!([]));
        let offer = |id| json!({"op":"offer","id":id,"chat":"#dev","path":source});
        let approve = |id| json!({"op":"approve","id":id,"chat":"#dev"});
        sender.file(1, offer("a"));
        sender.submit("barrier");
        sender.until(|s| s["rows"][2]["history"] == true);
        let blobs = fs::read_dir(b)
            .unwrap()
            .map(Result::unwrap)
            .find(|e| e.file_name().to_string_lossy().starts_with("blobs-"))
            .unwrap()
            .path();
        let digest = blobs.join(blake3::hash(b"abc").to_string());
        assert!(!digest.exists());
        sender.file(2, approve("a"));
        let status = recorder.until(|s| s["retained"] == 1);
        assert_eq!(
            status["file_quota"],
            json!({"limit":3,"charged":3,"remaining":0,"unsettled":0})
        );
        assert!(!status.to_string().contains("sensitive-name"));
        assert!(!status.to_string().contains("private"));
        sender.until(|s| s["files"][0]["retention"] == "retained");
        assert_eq!(fs::read(&digest).unwrap(), b"abc");
        sender.file(3, json!({"op":"revoke","id":"a","chat":"#dev"}));
        recorder.until(|s| s["retained"] == 0);
        drop(recorder);
        let recorder = start("3");
        recorder.until(|s| s["online"] == true);
        fs::write(&source, b"d").unwrap();
        sender.file(4, offer("b"));
        sender.file(5, approve("b"));
        let refused = sender.until(|s| s["files"][1]["retention"] == "refused");
        assert_eq!(refused["files"][1]["refusal"], "policy");
        assert_eq!(refused["files"][1]["can_approve"], true);
        assert!(refused.get("policy_refusals").is_none());
        assert!(refused.get("file_quota").is_none());
        let status = recorder.until(|s| s["refused"] == 1);
        assert_eq!(
            status["policy_refusals"],
            json!({"disabled":0,"capacity":1,"publishing":0,"unspecified":0})
        );
        assert!(!blobs.join(blake3::hash(b"d").to_string()).exists());
        assert_eq!(fs::read(digest).unwrap(), b"abc");
        drop(recorder);
        let recorder = start("4");
        let status = recorder.until(|s| s["online"] == true && s["refused"] == 1);
        assert_eq!(status["policy_refusals"]["capacity"], 1);
        assert_eq!(
            status["file_quota"],
            json!({"limit":4,"charged":3,"remaining":1,"unsettled":0})
        );
        sender.file(6, approve("b"));
        sender.until(|s| s["files"][1]["retention"] == "retained");
        let status = recorder.until(|s| s["retained"] == 1);
        assert_eq!(status["policy_refusals"]["capacity"], 0);
        assert_eq!(
            fs::read(blobs.join(blake3::hash(b"d").to_string())).unwrap(),
            b"d"
        );
    });
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn profiles(record_files: bool) -> [tempfile::TempDir; 2] {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut keys = [SecretKey::generate(), SecretKey::generate()];
    keys.sort_by_key(|key| key.public());
    let ports = keys
        .each_ref()
        .map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    for i in 0..2 {
        let config = json!({
            "bind":ports[i].local_addr().unwrap(),
            "address":ports[1-i].local_addr().unwrap(),
            "remote":keys[1-i].public().to_string(),
            "file_recorder":record_files,
            "trust_file_recorder":record_files,
        });
        fs::write(dirs[i].path().join("identity"), keys[i].to_bytes()).unwrap();
        fs::write(dirs[i].path().join("peer.json"), config.to_string()).unwrap();
    }
    drop(ports);
    dirs
}

#[test]
fn a_committed_offer_repairs_its_post_on_the_next_chat_write() {
    let dirs = profiles(false);
    let dir = dirs[0].path();
    let ids = dirs.each_ref().map(|dir| {
        let seed = fs::read(dir.path().join("identity")).unwrap();
        SecretKey::from_bytes(&seed.try_into().unwrap()).public()
    });
    let chat = dir.join(format!("{}-{}.json", ids[0], ids[1]));
    let path = dir.join("example.txt");
    fs::write(&path, "example").unwrap();
    thread::scope(|scope| {
        let mut a = Client::start(scope, dir);
        writeln!(
            a.child.stdin.as_mut().unwrap(),
            r#"{{"op":"snapshot","seq":1}}"#
        )
        .unwrap();
        a.until(|s| s["seq"] == 1);
        // Block the first chat commit only. The independent file book
        // remains writable, and a successful offer must not be retried.
        fs::create_dir(&chat).unwrap();
        let sent = a.file(
            2,
            json!({"op":"offer","chat":"#dev","id":"one","path":path}),
        );
        assert_eq!(sent["file_error"], "file_post_failed");
        assert_eq!(sent["file_offer_chats"], json!(["#dev"]));
        assert!(sent["storage_error"].is_string());
        assert_eq!(sent["files"][0]["id"], "one");
        assert!(sent["files"][0].get("post_id").is_none());
        assert_eq!(sent["rows"], json!([]));
        fs::remove_dir(chat).unwrap();
        a.submit("recovered");
        let fixed = a.until(|s| s["files"][0]["post_id"].is_string());
        assert!(fixed["seq"].is_null() && fixed["file_error"].is_null());
        assert_eq!(fixed["rows"][0]["text"], "recovered");
        assert_eq!(fixed["files"][0]["post_id"], fixed["rows"][1]["id"]);
        assert_eq!(fixed["files"][0]["ts"], fixed["rows"][1]["ts"]);
        let b = Client::start(scope, dirs[1].path());
        let received = b.until(|s| s["files"][0]["post_id"].is_string());
        assert_eq!(received["files"][0]["ts"], fixed["files"][0]["ts"]);
        assert_eq!(received["rows"].as_array().unwrap().len(), 2);
    });
}

#[test]
fn explicit_publications_and_answers_replay_after_offline_changes() {
    let dirs = profiles(false);
    let private = dirs[0].path().join("private");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("unreviewed.mkv"), "private bytes").unwrap();
    thread::scope(|scope| {
        let [mut a, mut b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        for peer in [&a, &b] {
            let online = peer.until(|s| s["online"] == true);
            assert_eq!(online["catalog"]["total"], 0);
            assert_eq!(online["calendar"], json!([]));
        }
        let publish = json!({"op":"publish","chat":"#dev","id":"film","title":"AC/DC","edition":"Restored",
                "category":"Music","offer_id":"film-offer"});
        let mine = a.action("catalog", 1, publish, None);
        assert_eq!(mine["catalog"]["rows"][0]["mine"], true);
        let listed = b.until(|s| s["catalog"]["total"] == 1);
        let row = &listed["catalog"]["rows"][0];
        assert_eq!(row["title"], "AC/DC");
        assert_eq!(row["category"], "Music");
        assert_eq!(row["offer_id"], "film-offer");
        assert_eq!(row["controls"], json!([]));
        assert_eq!(listed["catalog"]["revision"], mine["catalog"]["revision"]);
        assert_eq!(row["edition"], "Restored");
        assert_eq!(row["owner"], mine["catalog"]["rows"][0]["owner"]);
        assert_eq!(row["mine"], false);
        assert_eq!(row["listed_only"], true);
        assert_eq!(listed["files"], json!([]));
        assert!(!listed.to_string().contains("unreviewed"));
        // Worst-case escaping must still fit the wrapped network frame.
        let mut event = json!({"op":"create","chat":"#dev","id":"show","title":"Premiere",
            "description":"\n\t".repeat(4096),"start_ms":100,"end_ms":200});
        let created = a.action("calendar", 2, event.clone(), None);
        let invitation = b.until(|s| s["calendar"][0]["revision"] == 1);
        assert_eq!(
            invitation["calendar"][0]["description"],
            created["calendar"][0]["description"]
        );
        assert_eq!(invitation["calendar"][0]["mine"], false);
        assert_eq!(invitation["calendar"][0]["controls"], json!(["rsvp"]));
        assert_eq!(created["calendar"][0]["mine"], true);
        assert_eq!(
            created["calendar"][0]["controls"],
            json!(["edit", "cancel"])
        );
        assert_eq!(invitation["calendar"][0]["organizer"], row["owner"]);
        let answer = json!({"op":"rsvp","chat":"#dev","id":"show","revision":1,"response":"going"});
        b.action("calendar", 3, answer, None);
        a.until(|s| s["calendar"][0]["rsvp"] == "going");

        // A saved answer waits for the same invitation on the new route.
        drop(a);
        b.action(
            "calendar",
            4,
            json!({"op":"rsvp","chat":"#dev","id":"show","revision":1,"response":"maybe"}),
            None,
        );
        drop(b);
        let [mut a, b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        a.until(|s| s["calendar"][0]["rsvp"] == "maybe");

        // B cannot have seen these updates. Restart A too so only the
        // durable records, not a pending session queue, can deliver them.
        drop(b);
        event["op"] = json!("edit");
        event["revision"] = json!(1);
        event["start_ms"] = json!(150);
        event["description"] = Value::Null;
        a.action("calendar", 4, event, None);
        a.action(
            "catalog",
            5,
            json!({"op":"unlist","chat":"#dev","id":"film"}),
            None,
        );
        drop(a);
        let [mut a, b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        let updated = b.until(|s| s["calendar"][0]["revision"] == 2 && s["catalog"]["total"] == 0);
        assert_eq!(updated["calendar"][0]["start_ms"], 150);
        assert!(updated["calendar"][0]["rsvp"].is_null());
        let restored = a.until(|s| s["online"] == true);
        assert_eq!(restored["calendar"][0]["revision"], 2);
        assert_eq!(
            restored["calendar"][0]["start_ms"],
            updated["calendar"][0]["start_ms"]
        );
        assert!(restored["calendar"][0]["rsvp"].is_null());
        assert_eq!(restored["catalog"]["total"], 0);

        // The surviving process must also replay on a replacement route,
        // without a command or a clean disconnect to prompt it.
        drop(b);
        a.action(
            "calendar",
            6,
            json!({"op":"cancel","chat":"#dev","id":"show","revision":2}),
            None,
        );
        a.action(
            "catalog",
            7,
            json!({"op":"publish","chat":"#dev","id":"film","title":"New edition"}),
            None,
        );
        let b = Client::start(scope, dirs[1].path());
        let replay =
            b.until(|s| s["calendar"][0]["cancelled"] == true && s["catalog"]["total"] == 1);
        assert_eq!(replay["catalog"]["rows"][0]["title"], "New edition");
        assert_eq!(replay["calendar"][0]["revision"], 3);
        assert_eq!(replay["calendar"][0]["controls"], json!([]));
        assert!(replay["calendar"][0]["rsvp"].is_null());
    });
}

#[test]
fn offline_watch_errors_keep_the_local_conversation_directory() {
    let dirs = profiles(false);
    thread::scope(|scope| {
        let mut peer = Client::start(scope, dirs[0].path());
        let initial = peer.action("snapshot", 10, Value::Null, None);
        assert_eq!(initial["watch_stream"], "offline");
        assert_eq!(initial["watch_chats"], json!(["#dev"]));
        let refused = peer.action("watch", 11, json!(["join"]), Some("invalid_command"));
        assert_eq!(refused["watch_chats"], initial["watch_chats"]);
        assert!(refused["watch"].is_null());
    });
}

#[test]
fn local_and_remote_publication_rejections_leave_chat_usable() {
    let dirs = profiles(false);
    let path = dirs[0].path().join("peer.json");
    let mut pair: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    pair["chats"] = json!([{"id":"#dev","name":"Dev","kind":"channel"},
        {"id":"#other","name":"Other","kind":"channel"}]);
    fs::write(path, pair.to_string()).unwrap();
    thread::scope(|scope| {
        let [mut a, b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        a.until(|s| s["online"] == true);
        b.until(|s| s["online"] == true);
        let mut listing = json!({"op":"publish","chat":"#dev","id":"book","title":"Title"});
        let mut with_path = listing.clone();
        with_path["path"] = json!("private/book");
        let refused = a.action("catalog", 1, with_path, Some("invalid_command"));
        assert_eq!(refused["catalog"]["total"], 0);
        let mut event = json!({"op":"create","chat":"#private","id":"meet","title":"Talk","start_ms":1,"end_ms":2});
        let refused = a.action("calendar", 2, event.clone(), Some("not_allowed"));
        assert_eq!(refused["calendar"], json!([]));
        listing["chat"] = json!("#other");
        event["chat"] = json!("#other");
        for (op, action, error) in [
            ("catalog", listing, "catalog_handoff_failed"),
            ("calendar", event, "calendar_handoff_failed"),
        ] {
            a.action(op, 3, action, None);
            let failed = a.expect(Some(error), |s| s["error_kind"] == error);
            assert!(failed["seq"].is_null());
            assert_eq!(failed["handoff"]["chat"], "#other");
            assert_eq!(failed["handoff"]["failure"]["reason"], "rejected");
            if op == "catalog" {
                assert_eq!(failed["handoff"]["id"], "book");
            } else {
                assert_eq!(failed["handoff"]["id"], "meet");
            }
        }
        let view = a.action("catalog", 4, json!({"op":"browse","chat":"#other"}), None);
        assert_eq!(
            view["catalog"]["rows"][0]["handoff_errors"]["catalog"],
            json!({"generation":1,"reason":"rejected"})
        );
        assert_eq!(
            view["calendar"][0]["handoff_errors"]["event"],
            json!({"revision":1,"reason":"rejected"})
        );
        a.submit("after-rejection");
        let received = b.until(|s| s["rows"][0]["text"] == "after-rejection");
        assert_eq!(received["calendar"], json!([]));
        assert_eq!(received["catalog"]["total"], 0);
        assert_eq!(received["files"], json!([]));
    });
}

fn pair_hash(dirs: &[tempfile::TempDir; 2]) -> blake3::Hash {
    let [a, b] = dirs.each_ref().map(|dir| {
        let seed = fs::read(dir.path().join("identity")).unwrap();
        SecretKey::from_bytes(&seed.try_into().unwrap())
            .public()
            .to_string()
    });
    blake3::hash(&serde_json::to_vec(&(a, b)).unwrap())
}

#[test]
fn unreadable_catalog_defers_publication_without_disabling_calendar() {
    let dirs = profiles(false);
    let hash = pair_hash(&dirs);
    let damaged = dirs[0].path().join(format!("catalog-{hash}.json"));
    fs::write(&damaged, "damaged").unwrap();
    thread::scope(|scope| {
        let [mut a, mut b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        let online = a.until(|s| s["online"] == true);
        assert_eq!(online["catalog_error"], "storage");
        assert!(online["catalog"].is_null());
        b.until(|s| s["online"] == true);
        let listing = json!({"op":"publish","chat":"#dev","id":"book","title":"A book"});
        a.action("catalog", 1, listing.clone(), Some("storage"));
        b.action("catalog", 2, listing, None);
        let notice = b.expect(Some("catalog_handoff_failed"), |s| s["error"].is_string());
        assert_eq!(notice["handoff"]["failure"]["reason"], "deferred");
        b.action(
            "calendar",
            3,
            json!({"op":"create","chat":"#dev","id":"meet",
            "title":"Talk","start_ms":1,"end_ms":2}),
            None,
        );
        let received = a.until(|s| s["calendar"][0]["title"] == "Talk");
        assert_eq!(received["catalog_error"], "storage");
        assert_eq!(fs::read(&damaged).unwrap(), b"damaged");
        drop(a);
        fs::remove_file(damaged).unwrap();
        let repaired = Client::start(scope, dirs[0].path());
        repaired.until(|s| s["catalog"]["total"] == 1);
        b.until(|s| {
            s["online"] == true
                && s["catalog"]["total"] == 1
                && s["catalog"]["rows"][0]["handoff_errors"].is_null()
        });
    });
}

#[test]
fn unreadable_file_book_preserves_chat_and_is_never_overwritten() {
    let dirs = profiles(false);
    let hash = pair_hash(&dirs);
    let damaged = dirs[0].path().join(format!("files-{hash}.out"));
    fs::write(&damaged, "damaged").unwrap();
    thread::scope(|scope| {
        let [mut a, mut b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        let online = a.until(|s| s["online"] == true);
        assert_eq!(online["file_error"], "storage");
        assert_eq!(online["file_offer_chats"], json!([]));
        assert_eq!(online["files"], json!([]));
        let refused = a.action("file", 1, json!({"op":"open"}), Some("storage"));
        assert_eq!(refused["file_error"], refused["error"]);
        let unrelated = a.action("watch", 2, json!({"op":"unknown"}), Some("invalid_command"));
        assert_eq!(unrelated["file_error"], "storage");
        assert!(unrelated.get("watch_retry_notice").is_none());
        b.submit("independent");
        let received = a.until(|s| s["rows"][0]["text"] == "independent");
        assert_eq!(received["file_error"], "storage");
        assert_eq!(fs::read(damaged).unwrap(), b"damaged");
    });
}

#[test]
#[cfg(unix)]
fn private_review_releases_only_confirmed_content_and_opens_the_verified_copy() {
    use std::os::unix::fs::MetadataExt;

    let dirs = profiles(false);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("clip.mp4");
    fs::write(&path, "media").unwrap();
    thread::scope(|scope| {
        let [mut a, b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        a.until(|s| s["online"] == true);
        b.until(|s| s["online"] == true);
        a.command("library", 1, json!({"op":"choose","path":folder.path()}));
        let busy = a.until(|s| s["seq"] == 1);
        assert_eq!(busy["library"]["busy"], "scanning");
        let page = a.until(|s| s["library"]["page"]["total"] == 1);
        assert_eq!(page["library"]["page"]["entries"][0]["kind"], "video");
        a.command(
            "library",
            2,
            json!({"op":"review","chat":"#dev","name":"clip.mp4"}),
        );
        let review = a.until(|s| s["library"]["review"].is_object());
        let id = &review["library"]["review"]["id"];
        assert_eq!(review["files"], json!([]));
        a.submit("before-confirmation");
        let before = b.until(|s| s["rows"][0]["text"] == "before-confirmation");
        assert_eq!(before["files"], json!([]));
        assert!(!before.to_string().contains("clip.mp4"));
        a.command("library", 3, json!({"op":"confirm","id":id}));
        let preparing = a.until(|s| s["file_pending"]["seq"] == 3);
        assert!(preparing["seq"].is_null());
        let sent = a.until(|s| s["seq"] == 3);
        assert_eq!(
            sent["files"][0]["blob"],
            review["library"]["review"]["blob"]
        );
        assert!(sent["file_pending"].is_null());
        fs::remove_file(&path).unwrap();
        let offered = b.until(|s| s["files"][0]["id"] == *id);
        assert_eq!(offered["files"][0]["controls"], json!(["download"]));
        assert!(offered["library"]["page"].is_null());
        let sender = &sent["files"][0]["sender"];
        let reference = json!({"sender":sender,"id":id});
        assert_eq!(sent["rows"][1]["file"], reference);
        assert_eq!(offered["rows"][1]["file"], reference);
        assert_eq!(sent["rows"][1]["ts"], offered["rows"][1]["ts"]);
        assert!(sent["rows"][1]["ts"].is_i64());
        assert_eq!(offered["rows"][1]["text"], "clip.mp4");
        let opened = a.file(
            4,
            json!({"op":"open","chat":"#dev","sender":sender,"id":id}),
        );
        let private = opened["file_path"].as_str().unwrap();
        assert_eq!(fs::read(private).unwrap(), b"media");
        let m = fs::metadata(private).unwrap();
        let identity = [
            m.dev().to_string(),
            m.ino().to_string(),
            m.len().to_string(),
            m.mtime().to_string(),
            m.mtime_nsec().to_string(),
            m.ctime().to_string(),
            m.ctime_nsec().to_string(),
        ]
        .join(":");
        assert_eq!(opened["file_stamp"], identity);
        a.command("library", 5, json!({"op":"close"}));
        let closed = a.until(|s| s["seq"] == 5);
        assert!(closed.get("file_path").is_none());
        assert!(closed.get("file_stamp").is_none());
    });
}

#[test]
fn missing_recorded_blob_expires_only_its_lease_after_restart() {
    let dirs = profiles(true);
    thread::scope(|scope| {
        let [mut a, mut b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        a.until(|s| s["online"] == true);
        b.until(|s| s["online"] == true);
        for (index, id) in ["first", "second"].into_iter().enumerate() {
            let path = dirs[0].path().join(id);
            fs::write(&path, id).unwrap();
            a.file(1, json!({"op":"offer","chat":"#dev","id":id,"path":path}));
            a.file(2, json!({"op":"approve","chat":"#dev","id":id}));
            a.until(|s| s["files"][index]["retention"] == "retained");
        }
        let saved = b.until(|s| s["files"][1]["retention"] == "retained");
        let open = |i: usize| {
            json!({"op":"open","chat":"#dev","id":saved["files"][i]["id"],
            "sender":saved["files"][i]["sender"]})
        };
        let first = b.file(3, open(0));
        drop(b);
        fs::remove_file(first["file_path"].as_str().unwrap()).unwrap();
        let mut b = Client::start(scope, dirs[1].path());
        let lost = a.until(|s| s["files"][0]["retention"] == "expired");
        assert_eq!(lost["files"][1]["retention"], "retained");
        let recovered = b.until(|s| {
            s["online"] == true
                && s["files"][0]["failure"] == "disk"
                && s["files"][1]["checking"] == false
        });
        assert_eq!(recovered["files"][1]["download"], "cached");
        let second = b.file(4, open(1));
        assert_eq!(
            fs::read(second["file_path"].as_str().unwrap()).unwrap(),
            b"second"
        );
        b.submit("after-loss");
        a.until(|s| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["text"] == "after-loss")
        });
    });
}

#[test]
fn paired_file_download_is_distinct_from_retention_and_survives_restart() {
    let dirs = profiles(true);
    let source = dirs[0].path().join("café.bin");
    let destination = dirs[1].path().join("chosen-name.bin");
    let bytes = vec![0x95; 2 * 1024 * 1024 + 731];
    fs::write(&source, &bytes).unwrap();
    thread::scope(|scope| {
        let [mut a, mut b] = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        a.until(|s| s["online"] == true);
        b.until(|s| s["online"] == true);
        let action = |op| json!({"op":op,"chat":"#dev","id":"attachment"});
        let mut offer = action("offer");
        offer["path"] = json!(source);
        let local = a.file(1, offer);
        assert_eq!(local["files"][0]["can_approve"], true);
        fs::remove_file(&source).unwrap();
        let offered = b.until(|s| s["files"][0]["download"] == "offered");
        assert_eq!(offered["files"][0]["filename"], "café.bin");
        assert_eq!(offered["files"][0]["bytes"], 0);
        assert!(
            !offered
                .to_string()
                .contains(dirs[0].path().to_str().unwrap())
        );
        let fetching = b.file(2, action("download"));
        assert_eq!(fetching["files"][0]["download"], "fetching");
        let cached = b.until(|s| s["files"][0]["download"] == "cached");
        assert_eq!(cached["files"][0]["bytes"], bytes.len());
        assert_eq!(cached["files"][0]["retention"], "unrequested");
        let approved = a.file(3, action("approve"));
        assert_eq!(approved["files"][0]["retention"], "saving");
        let retained = a.until(|s| s["files"][0]["retention"] == "retained");
        assert_eq!(retained["files"][0]["saved_bytes"], bytes.len());
        drop(b);
        let mut b = Client::start(scope, dirs[1].path());
        let restored = b.until(|s| s["online"] == true);
        assert_eq!(restored["files"][0]["download"], "cached");
        assert_eq!(restored["files"][0]["retention"], "retained");
        assert_eq!(restored["rows"][0]["file"], local["rows"][0]["file"]);
        a.file(4, action("revoke"));
        b.until(|s| s["files"][0]["access"] == "revoked");
        let mut export = action("export");
        export["path"] = json!(destination);
        b.file(5, export);
        assert_eq!(fs::read(destination).unwrap(), bytes);
        b.submit("chat-after-transfer");
        let after = a.until(|s| s["rows"][1]["text"] == "chat-after-transfer");
        assert_eq!(after["rows"][0]["status"], "sent");
        assert_eq!(after["rows"][0]["file"], local["rows"][0]["file"]);
    });
}

#[test]
fn abrupt_restart_of_either_endpoint_preserves_delivery() {
    let dirs = profiles(false);
    thread::scope(|scope| {
        let mut peers = dirs.each_ref().map(|d| Client::start(scope, d.path()));
        for peer in &peers {
            assert_eq!(peer.snapshot()["online"], true);
        }
        for i in 0..2 {
            // Terminate the old owner before rebinding its address and store.
            peers[i].child.kill().unwrap();
            peers[i].child.wait().unwrap();
            peers[i] = Client::start(scope, dirs[i].path());
            let online = peers[i].snapshot();
            assert_eq!(online["online"], true);
            assert_eq!(online["docs"][0]["revision"], i);
            assert_eq!(online["rows"].as_array().unwrap().len(), i);
            let id = format!("post-{i}");
            peers[i].submit(&id);
            // Watch readiness can produce an unsolicited snapshot at any
            // point, including between submission and its acknowledgment.
            let sending = peers[i].until(|s| !s["rows"][i].is_null());
            assert_eq!(sending["rows"][i]["status"], "sending");
            let sent = peers[i].until(|s| s["rows"][i]["status"] != "sending");
            assert_eq!(sent["rows"][i]["status"], "sent", "{sent}");
            assert_eq!(sent["rows"][i]["attempt"], 1);
            // A new connection can supersede the old one without an
            // intervening offline snapshot.
            let survivor = &peers[1 - i];
            let received = survivor.until(|s| !s["rows"][i].is_null());
            assert_eq!(received["online"], true, "{received}");
            assert_eq!(received["rows"].as_array().unwrap().len(), i + 1);
            assert_eq!(received["rows"][i]["text"], id, "{received}");
            assert_eq!(received["rows"][i]["status"], "received");

            let text = format!("Meet at six 🌱 · {i}");
            let edit = json!({"op":"edit","chat":"#dev","id":"notes","base":i,"text":text});
            writeln!(peers[i].child.stdin.as_mut().unwrap(), "{edit}").unwrap();
            let local = peers[i].until(|s| s["docs"][0]["revision"] != i);
            assert_eq!(local["docs"][0]["pending"], true);
            let remote = peers[1 - i].until(|s| s["docs"][0]["revision"] != i);
            assert_eq!(remote["docs"][0]["text"], text);
            assert_eq!(remote["docs"][0]["pending"], false);
            let shared = peers[i].until(|s| s["docs"][0]["pending"] != true);
            assert_eq!(shared["docs"][0]["shared"], i + 1);
            assert_eq!(shared["docs"][0]["pending"], false);
        }
    });
}
