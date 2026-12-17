//! General and its public channels use full links, even when the same relay carries Safe mode.
use super::{Peer, Profile, SAFE, current_peer, online, peer_socket};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    net::UdpSocket,
    path::{Path, PathBuf},
    thread,
};

const GENERAL: &str = "#general";

#[path = "ordinary/channels.rs"]
mod channels;

fn join(inviter: &Profile, guest: &Profile, pin: &[u8], port: UdpSocket) {
    let file = guest.dir.with_extension("json");
    let path = file.to_str().unwrap();
    let addr = port.local_addr().unwrap().to_string();
    fs::write(&file, pin).unwrap();
    fs::write(&file, guest.network(&["request", &addr, path])).unwrap();
    fs::write(&file, inviter.network(&["invite", path])).unwrap();
    guest.network(&["join", path]);
}

fn pair<'a>(root: &Path, binary: &'a Path) -> ([Profile<'a>; 2], Vec<u8>) {
    let profiles = ["alice", "bob"].map(|name| Profile {
        binary,
        dir: root.join(name),
    });
    let [alice, bob] = &profiles;
    let [a, b] = [(); 2].map(|_| peer_socket());
    let pin = alice.network(&["create", &a.local_addr().unwrap().to_string()]);
    join(alice, bob, &pin, b);
    (profiles, pin)
}

fn chain<'a>(root: &Path, current: &'a Path, third: &'a Path) -> [Profile<'a>; 3] {
    let port = peer_socket();
    let ([alice, bob], pin) = pair(root, current);
    let carol = Profile {
        binary: third,
        dir: root.join("carol"),
    };
    join(&bob, &carol, &pin, port);
    [alice, bob, carol]
}

fn endpoint(peer: &Peer) -> String {
    peer.view["local_endpoint"].as_str().unwrap().to_owned()
}

fn check_chats(peer: &Peer) {
    let view = &peer.view;
    assert_eq!(view["default_chat"], GENERAL);
    let chats = view["chats"].as_array().unwrap();
    for (id, name) in [(GENERAL, "General"), (SAFE, "Safe mode")] {
        let chat = chats.iter().find(|chat| chat["id"] == id).unwrap();
        assert_eq!(chat["name"], name);
        assert_eq!(chat["kind"], "channel");
        assert_eq!(chat["encrypted"] == true, id == GENERAL);
    }
}

struct Post {
    chat: String,
    id: String,
    text: &'static str,
    author: String,
    event: String,
    ts: i64,
}

#[track_caller]
fn submit(peer: &mut Peer, chat: &str, id: &str, text: &'static str) -> Post {
    send_post(peer, chat, id, text, None)
}

#[track_caller]
fn send_post(
    peer: &mut Peer,
    chat: &str,
    id: &str,
    text: &'static str,
    parent: Option<&str>,
) -> Post {
    peer.send(json!({"op":"submit", "chat":chat, "id":id, "text":text, "reply":parent}));
    let row = peer.view["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["chat"] == chat && r["id"] == id)
        .unwrap();
    assert_eq!(row["text"], text);
    assert_eq!(row["reply_event"], json!(parent));
    assert!(row["reply_unavailable"].is_null());
    Post {
        chat: chat.to_owned(),
        id: id.to_owned(),
        text,
        author: endpoint(peer),
        event: row["event_id"].as_str().unwrap().to_owned(),
        ts: row["ts"].as_i64().unwrap(),
    }
}

impl Post {
    fn row<'a>(&self, view: &'a Value) -> Option<&'a Value> {
        view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["event_id"] == self.event)
    }

    #[track_caller]
    fn delivered(&self, peer: &mut Peer) {
        let status = if peer.view["local_endpoint"] == self.author {
            "sent"
        } else {
            "received"
        };
        peer.until(|s| {
            self.row(s)
                .is_some_and(|r| r["status"] == status && r["text"] == self.text)
        });
    }
}

// Match by the original event, independent of arrival order or chat grouping.
// Check immediately so a reconnect cannot mask lost receipts or a leaked post.
#[track_caller]
fn history(peer: &Peer, delivered: &[&Post], queued: &[&Post]) {
    let rows = peer.view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), delivered.len() + queued.len(), "{rows:?}");
    for (posts, sent) in [(delivered, true), (queued, false)] {
        for post in posts {
            let row = post.row(&peer.view).unwrap();
            assert_eq!(row["chat"], post.chat);
            assert_eq!(row["text"], post.text);
            assert_eq!(row["ts"], post.ts);
            if peer.view["local_endpoint"] == post.author {
                assert_eq!(row["author"], "will");
                assert_eq!(row["id"], post.id);
                assert_eq!(row["status"], if sent { "sent" } else { "queued" });
                assert_eq!(row["peer"], sent);
            } else {
                assert!(sent);
                assert_eq!(row["author"], post.author);
                assert_eq!(row["id"], format!("{}:{}", post.author, post.id));
                assert_eq!(row["status"], "received");
                assert_eq!(row["peer"], false);
            }
        }
    }
}

fn check_hidden(path: &Path, bytes: &[u8], private: &[u8]) {
    for value in [private, hex::encode(private).as_bytes()] {
        assert!(
            !bytes.windows(value.len()).any(|w| w == value),
            "private material in {path:?}"
        );
    }
}

fn check_storage(dir: &Path, posts: &[&Post]) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_storage(&path, posts);
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        for post in posts {
            check_hidden(&path, &bytes, post.text.as_bytes());
        }
    }
}

/// Offline commands cannot race incoming posts or delivery receipts.
#[track_caller]
pub(super) fn refused_offline(peer: &mut Peer, mut action: serde_json::Value) -> String {
    assert_eq!(peer.view["online"], false);
    peer.seq += 1;
    action["seq"] = peer.seq.into();
    writeln!(peer.child.stdin.as_mut().unwrap(), "{action}").unwrap();
    let reply: serde_json::Value = serde_json::from_str(&peer.updates.recv().unwrap()).unwrap();
    assert_eq!(reply["seq"], peer.seq);
    assert_eq!(reply["rows"], peer.view["rows"]);
    reply["error"].as_str().unwrap().to_owned()
}

#[test]
fn replies_cannot_change_targets_on_retry_or_fall_back_to_plain_text() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, _], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let first = submit(&mut a, GENERAL, "one", "Original");
        let second = submit(&mut a, GENERAL, "two", "Another post");
        let safe = submit(&mut a, SAFE, "safe", "Other channel");
        let answer = |chat: &str, parent: &str| json!({"op":"submit","chat":chat,"id":"answer","text":"My answer","reply":parent});
        for invalid in [&first.id, &"A".repeat(64), &"a".repeat(64), &safe.event] {
            assert_eq!(
                refused_offline(&mut a, answer(GENERAL, invalid)),
                "Cannot send to General. Check your message or start a new draft."
            );
        }
        refused_offline(&mut a, answer(SAFE, &first.event));
        refused_offline(&mut a, answer(SAFE, &safe.event));
        let reply = send_post(&mut a, GENERAL, "answer", "My answer", Some(&first.event));
        a.stop();
        let mut a = alice.start(scope);
        refused_offline(&mut a, answer(GENERAL, &second.event));
        a.send(answer(GENERAL, &first.event));
        history(&a, &[], &[&first, &second, &safe, &reply]);
        a.send(json!({"op":"react","chat":GENERAL,"msg":reply.event,
            "emoji":"🎉","want":true,"opid":"confirm"}));
        let row = a.view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["event_id"] == reply.event)
            .unwrap();
        assert_eq!(row["reply_event"], first.event);
        assert_eq!(row["reactions"]["🎉"]["members"], json!(["will"]));
        a.stop();
    });
}

#[test]
#[ignore = "requires LALIA_PRE_REACTION_PEER from before General reactions"]
fn an_older_courier_forwards_the_grant_and_opaque_reaction() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let older = PathBuf::from(env::var_os("LALIA_PRE_REACTION_PEER").unwrap());
    let [mut alice, bob, mut carol] = chain(root.path(), &older, &older);
    alice.binary = &binary;
    carol.binary = &binary;
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let post = submit(&mut a, GENERAL, "first", "Before enabling reactions");
        assert_eq!(a.view["reactions"], false);
        assert_eq!(a.view["watch_chats"], json!([]));
        let name = "Hidden workshop";
        refused_offline(
            &mut a,
            json!({"op":"create_channel","id":"room","name":name}),
        );
        a.stop();
        alice.network(&["enable-reactions"]);
        let mut a = alice.start(scope);
        assert_eq!(a.view["reactions"], true);
        assert_eq!(a.view["replies"], false);
        let denied = json!({"op":"submit","chat":GENERAL,
            "id":"answer","text":"Not authorized","reply":post.event});
        assert_eq!(
            refused_offline(&mut a, denied),
            "Replies are not enabled in this network."
        );
        a.stop();
        alice.network(&["enable-replies"]);
        alice.network(&["enable-watch"]);
        alice.network(&["enable-channels"]);
        let mut a = alice.start(scope);
        assert_eq!(a.view["replies"], true);
        assert_eq!(a.view["watch_chats"], json!([GENERAL]));
        // Bob lacks the optional names lane. A rename must not affect
        // his ability to relay chat and its permissions.
        let nickname = "Workshop host";
        a.send(json!({"op":"set_self_name","name":nickname}));
        assert_eq!(a.view["self_name_set"], nickname);
        a.send(json!({"op":"react","chat":GENERAL,"msg":post.event,
            "emoji":"👍","want":true,"opid":"one"}));
        let answer = send_post(
            &mut a,
            GENERAL,
            "answer",
            "Private reply body",
            Some(&post.event),
        );
        let chat = channels::create(&mut a, "room", name);
        let scoped = submit(&mut a, &chat, "scoped", "Only visible in the workshop");
        let later = submit(&mut a, GENERAL, "later", "After the unknown operation");
        let mut b = bob.start(scope);
        post.delivered(&mut b);
        later.delivered(&mut b);
        a.until(|v| post.row(v).unwrap()["reactions"]["👍"]["pending"] == false);
        b.until(|v| {
            v["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["gap"] == "unsupported")
                .count()
                == 4 // reaction, reply, creation and scoped text
        });
        assert_eq!(b.view["reactions"], false);
        // The old courier can carry the signed permission, but it has no
        // watch stream. Successful chat sync cannot enable a party.
        assert_eq!(a.view["watch_available"], false);
        let check_opaque = |b: &Peer| {
            let snapshot = b.view.to_string();
            for hidden in [nickname, name, &chat, scoped.text, answer.text] {
                assert!(!snapshot.contains(hidden), "{snapshot}");
            }
            for row in b.view["rows"].as_array().unwrap() {
                assert!(row["text"] == "" || row["text"] == post.text || row["text"] == later.text);
            }
        };
        check_opaque(&b);
        a.stop();
        b.stop();
        let b = bob.start(scope);
        check_opaque(&b);
        let mut c = carol.start(scope);
        c.until(|v| {
            v["reactions"] == true
                && post.row(v).is_some_and(|r| {
                    r["reactions"]["👍"]["members"]
                        .as_array()
                        .is_some_and(|m| m.len() == 1)
                })
        });
        later.delivered(&mut c);
        answer.delivered(&mut c);
        scoped.delivered(&mut c);
        history(&c, &[&post, &answer, &later, &scoped], &[]);
        assert!(c.view["network_names"][&post.author]["self_name"].is_null());
        assert_eq!(channels::name(&c, &chat), format!("#{name}"));
        // The signed channel survived the old courier. It is a valid
        // Watch target even though Bob cannot carry the live stream.
        assert_eq!(c.view["watch_chats"], json!([GENERAL, chat]));
        assert_eq!(c.view["watch_available"], false);
        let reply = answer.row(&c.view).unwrap();
        assert_eq!(reply["reply_event"], post.event);
        assert!(reply["reply_unavailable"].is_null());
        b.stop();
        c.stop();
    });
}

#[test]
fn a_restarted_courier_supplies_the_winner_to_a_late_joiner() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], pin) = pair(root.path(), &binary);
    let carol = Profile {
        binary: &binary,
        dir: root.path().join("carol"),
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let id = endpoint(&a);
        let mut b = bob.start(scope);
        a.send(json!({"op":"set_self_name", "name":"First"}));
        b.until(|v| v["network_names"][&id]["self_name"] == "First");
        for i in 0..12 {
            a.send(json!({"op":"set_self_name","name":format!("Alias {i}")}));
        }
        let post = submit(&mut a, GENERAL, "one", "During rename");
        let current = |v: &Value| v["network_names"][&id]["self_name"] == "Alias 11";
        b.until(current);
        post.delivered(&mut b);
        a.stop();
        b.stop();
        bob.network(&["label", &id, "My private label"]);
        join(&bob, &carol, &pin, peer_socket());
        let mut c = carol.start(scope);
        assert!(!current(&c.view));
        let b = bob.start(scope);
        assert_eq!(
            b.view["network_names"][&id]["local_label"],
            "My private label"
        );
        c.until(current);
        post.delivered(&mut c);
        b.stop();
        c.stop();
        let c = carol.start(scope);
        assert!(current(&c.view));
        c.stop();
    });
}

#[test]
fn general_reactions_follow_signed_posts_across_offline_restart_and_a_courier() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        assert_eq!(a.view["reactions"], true);
        let post = submit(&mut a, GENERAL, "first", "An ordinary signed message");
        let change = |want, id: &str| {
            json!({
                "op":"react","chat":GENERAL,"msg":post.event,"emoji":"🎉","want":want,"opid":id
            })
        };
        let state = |v: &serde_json::Value| v["rows"][0]["reactions"]["🎉"].clone();
        let account = |p: &Peer| p.view["network_names"][endpoint(p)]["account"].clone();
        let founder = account(&a);
        assert!(founder.is_string());
        for (field, value) in [
            ("chat", json!(SAFE)),
            ("msg", json!(post.id)),
            ("msg", json!("ab".repeat(32))),
            ("member", json!("someone-else")),
            ("emoji", json!("   ")),
            ("emoji", json!("a\u{202e}b")),
            ("emoji", json!("a".repeat(16_385))),
            ("op", json!("reacted")),
        ] {
            let mut command = change(true, "first");
            command[field] = value;
            refused_offline(&mut a, command);
        }
        a.send(change(true, "first"));
        let pending = json!({"members":["will"],"pending":true});
        assert_eq!(state(&a.view), pending);
        a.stop();
        let archive = root.path().join("reaction-archive");
        alice.network(&["share-archive", archive.to_str().unwrap()]);
        for entry in fs::read_dir(&archive).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                check_hidden(&path, &fs::read(&path).unwrap(), "🎉".as_bytes());
            }
        }
        bob.network(&["read-archive", archive.to_str().unwrap()]);
        let b = bob.start(scope);
        assert_eq!(state(&b.view), json!({"members":[founder],"pending":false}));
        history(&b, &[&post], &[]);
        b.stop();
        let mut a = alice.start(scope);
        assert_eq!(state(&a.view), pending);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let guest = account(&c);
        assert_ne!(guest, founder);
        c.until(|v| state(v)["members"] == json!([founder]));
        a.until(|v| state(v)["pending"] == false);
        c.send(change(true, "first"));
        for p in [&mut a, &mut b, &mut c] {
            p.until(|v| {
                state(v)["members"].as_array().is_some_and(|m| m.len() == 2)
                    && state(v)["pending"] == false
            });
            history(p, &[&post], &[]);
        }
        let members = state(&b.view);
        let members = members["members"].as_array().unwrap();
        assert!(members.contains(&founder) && members.contains(&guest));
        b.stop();
        a.until(|v| v["online"] == false);
        a.send(change(false, "undo"));
        let removed = json!({"members":[guest],"pending":true});
        assert_eq!(state(&a.view), removed);
        // Replaying an older operation cannot revive it.
        a.send(change(true, "first"));
        assert_eq!(state(&a.view), removed);
        a.stop();
        let mut a = alice.start(scope);
        assert_eq!(state(&a.view), removed);
        let mut b = bob.start(scope);
        c.until(|v| state(v) == json!({"members":["will"],"pending":false}));
        for p in [&mut a, &mut b] {
            p.until(|v| state(v) == json!({"members":[guest],"pending":false}));
        }
        c.send(change(false, "undo"));
        for p in [&mut a, &mut b, &mut c] {
            p.until(|v| v["rows"][0]["reactions"] == json!({}));
            history(p, &[&post], &[]);
        }
        a.stop();
        b.stop();
        c.stop();
    });
}

#[test]
fn a_live_storage_failure_disconnects_until_the_profile_reopens() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let aid = endpoint(&a);
        let bid = endpoint(&b);
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None)]);
        let first = submit(&mut a, GENERAL, "first", "Before the interruption");
        first.delivered(&mut b);
        first.delivered(&mut a);

        let restore = alice.block_journal();
        a.seq += 1;
        let seq = a.seq;
        let post =
            json!({"op":"submit","chat":GENERAL,"id":"second","text":"Interrupted","seq":seq});
        writeln!(a.child.stdin.as_mut().unwrap(), "{post}").unwrap();
        a.until(|s| s["seq"] == seq);
        a.check_read_only("Could not save network history");
        b.until(|s| !online(s, &aid));

        restore();
        let waiting = submit(&mut b, GENERAL, "later", "Written during suspension");
        a.send(json!({"op":"snapshot"}));
        a.check_read_only("Could not save network history");
        assert!(waiting.row(&a.view).is_none());
        assert_eq!(b.view["online"], false);
        a.stop();
        let mut a = alice.start(scope);
        waiting.delivered(&mut a);
        waiting.delivered(&mut b);
        let second = submit(&mut a, GENERAL, "second", "Interrupted");
        second.delivered(&mut b);
        second.delivered(&mut a);
        a.stop();
        b.stop();
    });
}

#[test]
fn general_recovers_an_interrupted_append_before_signing_again() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    alice.network(&["create", &port.local_addr().unwrap().to_string()]);
    drop(port);
    let stream = alice.dir.join("network.general.stream");
    let safe = alice.dir.join("network.stream");
    let unused = fs::read(&safe).unwrap();
    let journal = alice.dir.join("network.journal");
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let prefix = fs::read(&journal).unwrap();
        let restore = alice.block_journal();
        a.seq += 1;
        let seq = a.seq;
        let text = "Only the sealed checkpoint can restore this text";
        let command = json!({"op":"submit","chat":GENERAL,"id":"1","text":text,"seq":seq});
        writeln!(a.child.stdin.as_mut().unwrap(), "{command}").unwrap();
        a.until(|s| s["seq"] == seq);
        assert!(a.view["network_read_only"].is_string());
        assert_eq!(a.view["rows"], json!([]));
        restore();
        let saved = fs::read(&stream).unwrap();
        // Repairing the disk doesn't resolve the interrupted append. Neither
        // a rename nor a new post may advance signed state until recovery.
        let profile = fs::read(alice.dir.join("network.json")).unwrap();
        let reason = a.view["network_read_only"].as_str().unwrap().to_owned();
        for command in [
            json!({"op":"set_self_name","name":"Other"}),
            json!({"op":"submit","chat":GENERAL,"id":"2","text":"Not yet"}),
        ] {
            assert_eq!(refused_offline(&mut a, command), reason);
        }
        assert_eq!(fs::read(alice.dir.join("network.json")).unwrap(), profile);
        assert_eq!(fs::read(&stream).unwrap(), saved);
        assert_eq!(fs::read(&journal).unwrap(), prefix);
        a.stop();
        let mut a = alice.start(scope);
        let original = a.view["rows"][0]["event_id"].clone();
        assert!(original.is_string());
        assert_eq!(a.view["rows"][0]["text"], text);
        let retry = submit(&mut a, GENERAL, "1", text);
        assert_eq!(retry.event, original);
        history(&a, &[], &[&retry]);
        assert_eq!(fs::read(&stream).unwrap(), saved);
        a.stop();
        fs::remove_file(&stream).unwrap();
        let mut a = alice.start(scope);
        assert_eq!(fs::read(&stream).unwrap(), saved);
        let next = submit(&mut a, GENERAL, "2", "Continue the same signed stream");
        history(&a, &[], &[&retry, &next]);
        assert!(
            a.view["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("disputed").is_none())
        );
        a.stop();
        assert_eq!(fs::read(&safe).unwrap(), unused);
        check_storage(&alice.dir, &[&retry, &next]);
    });
}

fn checkpoint(profile: &Profile) -> [(&'static str, Vec<u8>); 3] {
    ["network.journal", "network.head", "network.general.stream"]
        .map(|file| (file, fs::read(profile.dir.join(file)).unwrap()))
}

fn only_grant(profile: &Profile) -> PathBuf {
    let mut files = fs::read_dir(profile.dir.join("network.epochs")).unwrap();
    let grant = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    grant
}

#[test]
fn archive_segments_are_identical_at_the_reader_and_restore_an_older_profile() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    let checkpoint = checkpoint(&alice);
    let saved = root.path().join("saved");
    let mirror = root.path().join("mirror");
    let archive = saved.to_str().unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let first = submit(
            &mut a,
            GENERAL,
            "1",
            "A message that must survive a lost journal",
        );
        let second = submit(
            &mut a,
            GENERAL,
            "2",
            "Its successor shares the sender epoch",
        );
        let reply = submit(&mut b, GENERAL, "1", "A different device and sender epoch");
        let posts = [&first, &second, &reply];
        for post in posts {
            post.delivered(&mut a);
            post.delivered(&mut b);
        }
        a.stop();
        b.stop();
        alice.network(&["archive", archive]);
        bob.network(&["archive", mirror.to_str().unwrap()]);
        for dir in [&saved, &mirror] {
            check_storage(dir, &posts);
            assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
            assert_eq!(fs::read_dir(dir.join("epochs")).unwrap().count(), 2);
        }
        let mut segments = Vec::new();
        for entry in fs::read_dir(&saved).unwrap() {
            let file = entry.unwrap();
            if file.file_name() == "epochs" {
                for proof in fs::read_dir(file.path()).unwrap() {
                    let proof = proof.unwrap();
                    let bytes = fs::read(proof.path()).unwrap();
                    assert_eq!(proof.file_name(), blake3::hash(&bytes).to_string().as_str());
                    assert_eq!(
                        bytes,
                        fs::read(mirror.join("epochs").join(proof.file_name())).unwrap()
                    );
                    segments.push(proof.path());
                }
                continue;
            }
            let data = fs::read(file.path()).unwrap();
            let other = fs::read(mirror.join(file.file_name())).unwrap();
            if file.file_name() == "general.index" {
                assert_ne!(data, other);
            } else {
                assert_eq!(data, other);
                assert_eq!(file.file_name(), blake3::hash(&data).to_string().as_str());
                segments.push(file.path());
            }
        }
        let restore = ["restore-archive", archive];
        let refuse = |profile: &Profile| {
            let result = profile
                .command()
                .arg("network")
                .args(restore)
                .output()
                .unwrap();
            assert!(!result.status.success());
        };
        refuse(&bob); // Same membership, different local archive key.
        // Roll back only the shared journal and General writer. A General
        // backup must never bless that rollback of the private prefix.
        let private = alice.dir.join("network.direct-head");
        let tip = fs::read(&private).unwrap();
        for (file, data) in &checkpoint {
            fs::write(alice.dir.join(file), data).unwrap();
        }
        let index = saved.join("general.index");
        for path in segments.iter().chain([&index]) {
            let bytes = fs::read(path).unwrap();
            fs::remove_file(path).unwrap();
            refuse(&alice);
            fs::write(path, &bytes[..bytes.len() - 1]).unwrap();
            refuse(&alice);
            for (file, data) in &checkpoint {
                assert_eq!(&fs::read(alice.dir.join(file)).unwrap(), data);
            }
            fs::write(path, bytes).unwrap();
        }
        assert_eq!(
            alice.network(&restore),
            b"Recovered 3 missing General messages.\n"
        );
        assert_eq!(
            alice.network(&restore),
            b"Recovered 0 missing General messages.\n"
        );
        let mut a = alice.start(scope);
        history(&a, &posts, &[]);
        assert_eq!(a.view["direct_state"], "damaged");
        assert!(a.view.get("direct_messages").is_none());
        let next = submit(&mut a, GENERAL, "3", "Continue after restoring without Bob");
        history(&a, &posts, &[&next]);
        assert!(
            a.view["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("disputed").is_none())
        );
        a.stop();
        assert_eq!(fs::read(private).unwrap(), tip);
    });
}

#[track_caller]
fn refuse_read(profile: &Profile, archive: &Path) {
    let result = profile
        .command()
        .args(["network", "read-archive"])
        .arg(archive)
        .output()
        .unwrap();
    assert!(
        !result.status.success(),
        "{:?} read {archive:?}",
        profile.dir
    );
}

#[test]
fn general_without_the_account_history_key_recovers_envelopes_on_reconnect() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    let key = bob.dir.join("network.history-key");
    let backup = root.path().join("bob-key");
    fs::rename(&key, &backup).unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let backlog = submit(&mut a, GENERAL, "1", "While Bob was offline");
        let mut b = bob.start(scope);
        assert!(
            b.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("recovery code")
        );
        assert!(b.view["network_read_only"].is_null());
        backlog.delivered(&mut b);
        let live = submit(&mut a, GENERAL, "2", "While Bob was connected");
        live.delivered(&mut b);
        let reply = submit(&mut b, GENERAL, "1", "I can read both messages");
        let posts = [&backlog, &live, &reply];
        for post in posts {
            post.delivered(&mut a);
        }
        reply.delivered(&mut b);
        a.stop();
        b.stop();
        // Only Bob's own reply has an epoch. Alice sent exporter-wrapped
        // text even though Bob's account has a certified history key.
        assert_eq!(
            fs::read_dir(bob.dir.join("network.epochs"))
                .unwrap()
                .count(),
            1
        );

        let mut b = bob.start(scope);
        assert!(b.view["network_warning"].is_string());
        history(&b, &posts, &[]);
        let retry = submit(&mut b, GENERAL, &reply.id, reply.text);
        assert_eq!(retry.event, reply.event);
        history(&b, &posts, &[]);
        b.stop();

        let check_partial = |name: &str| {
            let partial = root.path().join(name);
            let result = bob
                .command()
                .args(["network", "archive"])
                .arg(&partial)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert_eq!(result.stdout, b"Archived 1 General messages. Skipped 2.\n");
            let warning = String::from_utf8(result.stderr).unwrap();
            for post in [&backlog, &live] {
                assert!(warning.contains(&post.event), "{warning}");
            }
            assert!(partial.join("general.index").is_file());
        };
        check_partial("without-key");
        fs::rename(&backup, &key).unwrap();
        check_partial("without-peer");

        let mut b = bob.start(scope);
        history(&b, &posts, &[]);
        let mut a = alice.start(scope);
        // Upgrades don't add rows. The first delivery can start the
        // newest-first inventory; the next must follow that entire pass.
        let next = submit(&mut a, GENERAL, "3", "After restoring the key");
        next.delivered(&mut b);
        let last = submit(&mut a, GENERAL, "4", "After the reconnect inventory");
        last.delivered(&mut b);
        next.delivered(&mut a);
        last.delivered(&mut a);
        let all = [&backlog, &live, &reply, &next, &last];
        assert!(b.view["network_warning"].is_null());
        history(&a, &all, &[]);
        history(&b, &all, &[]);
        a.stop();
        b.stop();

        // Bob now holds the original envelopes. Without his account key
        // the local copies survive, but only his own reply can be shared.
        fs::rename(&key, &backup).unwrap();
        let unverified = root.path().join("unverified");
        let result = bob
            .command()
            .args(["network", "share-archive"])
            .arg(&unverified)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(result.stdout, b"Archived 1 General messages. Skipped 4.\n");
        carol.network(&["read-archive", unverified.to_str().unwrap()]);
        let c = carol.start(scope);
        let rows = c.view["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0]["gap"].is_string());
        assert_eq!(rows[0]["text"], "");
        assert_eq!(rows[1]["event_id"], reply.event);
        assert_eq!(rows[1]["text"], reply.text);
        c.stop();
        fs::rename(&backup, &key).unwrap();

        let private = root.path().join("private");
        let shared = root.path().join("shared");
        for (op, dest) in [("archive", &private), ("share-archive", &shared)] {
            assert_eq!(
                bob.network(&[op, dest.to_str().unwrap()]),
                b"Archived 5 General messages. Skipped 0.\n"
            );
        }
        carol.network(&["read-archive", shared.to_str().unwrap()]);
        let c = carol.start(scope);
        history(&c, &all, &[]);
        c.stop();
    });
}

#[test]
fn an_offline_reader_can_replay_two_general_segments_from_another_reader() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    let private = root.path().join("private");
    let shared = root.path().join("shared");
    thread::scope(|scope| {
        // Finish a single sender epoch before Alice learns of Carol's invitation.
        let mut a = alice.start(scope);
        let mut posts: Vec<_> = (1..=64)
            .map(|n| submit(&mut a, GENERAL, &n.to_string(), "Across a segment boundary"))
            .collect();
        posts.push(send_post(
            &mut a,
            GENERAL,
            "65",
            "A reply to the first archived post",
            Some(&posts[0].event),
        ));
        let posts: Vec<_> = posts.iter().collect();
        history(&a, &[], &posts);
        let mut b = bob.start(scope);
        for post in &posts {
            post.delivered(&mut b);
        }
        history(&b, &posts, &[]);
        a.stop();
        b.stop();

        alice.network(&["archive", private.to_str().unwrap()]);
        bob.network(&["share-archive", shared.to_str().unwrap()]);
        let keys = [
            "identity",
            "network.root",
            "network.device",
            "network.archive",
            "network.history-key",
            "network.recipient",
        ]
        .map(|name| fs::read(bob.dir.join(name)).unwrap());
        let mut segments = Vec::new();
        for file in fs::read_dir(&shared).unwrap() {
            let file = file.unwrap();
            if file.file_name() == "epochs" {
                let epochs: Vec<_> = fs::read_dir(file.path()).unwrap().collect();
                assert_eq!(epochs.len(), 1);
                let proof = epochs[0].as_ref().unwrap();
                let bytes = fs::read(proof.path()).unwrap();
                assert_eq!(
                    bytes,
                    fs::read(private.join("epochs").join(proof.file_name())).unwrap()
                );
                for key in &keys {
                    check_hidden(&proof.path(), &bytes, key);
                }
                continue;
            }
            let bytes = fs::read(file.path()).unwrap();
            check_hidden(&file.path(), &bytes, posts[0].text.as_bytes());
            check_hidden(&file.path(), &bytes, posts[64].text.as_bytes());
            for key in &keys {
                check_hidden(&file.path(), &bytes, key);
            }
            if file.file_name() == "general.share" {
                check_hidden(&file.path(), &bytes, &hex::decode(&posts[0].event).unwrap());
                continue;
            }
            assert_eq!(bytes, fs::read(private.join(file.file_name())).unwrap());
            assert_eq!(file.file_name(), blake3::hash(&bytes).to_string().as_str());
            segments.push((bytes[0], file.path()));
        }
        segments.sort();
        let [(1, last), (64, _)] = segments.as_slice() else {
            panic!("expected one full segment and one final post: {segments:?}");
        };

        // A bad final segment must not publish the first 64 posts, and
        // already having all the events must not bypass verification.
        let bytes = fs::read(last).unwrap();
        let read = ["read-archive", shared.to_str().unwrap()];
        for expected in [&[][..], posts.as_slice()] {
            fs::write(last, &bytes[..bytes.len() - 1]).unwrap();
            refuse_read(&carol, &shared);
            let c = carol.start(scope);
            history(&c, expected, &[]);
            c.stop();
            fs::write(last, &bytes).unwrap();
            carol.network(&read);
        }
        let c = carol.start(scope);
        history(&c, &posts, &[]);
        assert_eq!(c.view["rows"][64]["reply_event"], posts[0].event);
        assert!(c.view["rows"][64]["reply_unavailable"].is_null());
        c.stop();

        // Carol joined after the original sender grant. Restoring that
        // grant and the exact signed deposits lets her regrant both ranges.
        let regrant = root.path().join("regrant");
        assert_eq!(
            carol.network(&["share-archive", regrant.to_str().unwrap()]),
            b"Archived 65 General messages. Skipped 0.\n"
        );
        for (_, path) in segments {
            assert_eq!(
                fs::read(regrant.join(path.file_name().unwrap())).unwrap(),
                fs::read(path).unwrap()
            );
        }
        let grant = only_grant(&carol);
        let name = grant.file_name().unwrap();
        let original = fs::read(shared.join("epochs").join(name)).unwrap();
        assert_eq!(fs::read(&grant).unwrap(), original);
        assert_eq!(
            fs::read(regrant.join("epochs").join(name)).unwrap(),
            original
        );
        assert_ne!(
            fs::read(shared.join("general.share")).unwrap(),
            fs::read(regrant.join("general.share")).unwrap()
        );
    });
}

#[test]
fn a_shared_archive_uses_current_membership_even_for_past_posts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let port = peer_socket();
    let ([alice, bob], pin) = pair(root.path(), &binary);
    let [carol, outsider] = ["carol", "outsider"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let before = root.path().join("before");
    let after = root.path().join("after");
    thread::scope(|scope| {
        let b = bob.start(scope);
        let bid = endpoint(&b);
        b.stop();
        let mut a = alice.start(scope);
        let first = submit(&mut a, GENERAL, "1", "While Bob was a member");
        a.stop();
        alice.network(&["share-archive", before.to_str().unwrap()]);
        alice.network(&["remove", &bid]);
        let mut a = alice.start(scope);
        let second = submit(&mut a, GENERAL, "2", "After Bob left, before Carol joined");
        let safe = submit(&mut a, SAFE, "3", "Safe mode is not part of this archive");
        a.stop();
        join(&alice, &carol, &pin, port);
        alice.network(&["share-archive", after.to_str().unwrap()]);
        check_storage(&after, &[&first, &second, &safe]);

        // Bob has never connected to Alice. His local grant is still active.
        refuse_read(&bob, &after);
        bob.network(&["read-archive", before.to_str().unwrap()]);
        let b = bob.start(scope);
        assert!(b.view["network_read_only"].is_null());
        history(&b, &[&first], &[]);
        b.stop();
        let other = peer_socket();
        outsider.network(&["create", &other.local_addr().unwrap().to_string()]);
        drop(other);
        refuse_read(&outsider, &after);
        refuse_read(&carol, &before);

        let share = after.join("general.share");
        let mut bytes = fs::read(&share).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&share, &bytes).unwrap();
        refuse_read(&carol, &after);
        let c = carol.start(scope);
        history(&c, &[], &[]);
        c.stop();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(share, bytes).unwrap();
        carol.network(&["read-archive", after.to_str().unwrap()]);
        let c = carol.start(scope);
        history(&c, &[&first, &second], &[]);
        c.stop();

        // Once Bob knows he was removed, even a share addressed to him fails.
        let a = alice.start(scope);
        let mut b = bob.start(scope);
        b.check_removed();
        b.stop();
        a.stop();
        refuse_read(&bob, &before);
    });
}

#[test]
fn reading_a_shared_archive_does_not_restore_private_receipts() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    let shared = root.path().join("shared");
    thread::scope(|scope| {
        // Save the empty General state after private setup. This restore
        // must leave the independent private prefix readable.
        alice.start(scope).stop();
        let empty = checkpoint(&alice);
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let post = submit(
            &mut a,
            GENERAL,
            "1",
            "The signed date survives, not the receipt",
        );
        post.delivered(&mut b);
        post.delivered(&mut a);
        a.stop();
        b.stop();
        alice.network(&["share-archive", shared.to_str().unwrap()]);

        // Even the exporting account gets only the signed content back.
        for (file, data) in empty {
            fs::write(alice.dir.join(file), data).unwrap();
        }
        let now = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis()
        };
        let start = now();
        let read = ["read-archive", shared.to_str().unwrap()];
        alice.network(&read);
        let end = now();
        let a = alice.start(scope);
        history(&a, &[], &[&post]);
        assert_eq!(a.view["direct_messages"], true);
        assert!(a.view.get("direct_state").is_none());
        a.stop();
        let saved = checkpoint(&alice);
        let [_, _, (_, stream)] = &saved;
        let received = u64::from_be_bytes(stream[1..9].try_into().unwrap());
        assert!((start..=end).contains(&u128::from(received)));
        alice.network(&read);
        assert_eq!(checkpoint(&alice), saved);
        // An inventory match is not a receipt. Recover actual delivery
        // evidence from the peer who already holds the signed body.
        let mut a = alice.start(scope);
        history(&a, &[], &[&post]);
        let b = bob.start(scope);
        post.delivered(&mut a);
        a.stop();
        b.stop();
        let a = alice.start(scope);
        history(&a, &[&post], &[]);
        a.stop();
    });
}

#[test]
fn a_restarted_writer_warns_when_no_peer_can_repair_a_queued_post() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let lost = submit(&mut a, GENERAL, "1", "Only Alice ever held this grant");
        a.stop();
        fs::remove_file(only_grant(&alice)).unwrap();

        let mut a = alice.start(scope);
        history(&a, &[], &[&lost]);
        assert!(
            a.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("cannot be delivered")
        );
        let mut b = bob.start(scope);
        let next = submit(&mut a, GENERAL, "2", "A fresh epoch can still be sent");
        next.delivered(&mut b);
        next.delivered(&mut a);
        history(&a, &[&next], &[&lost]);
        assert!(
            a.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("sender grants")
        );
        assert!(
            b.view["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["text"] != lost.text)
        );
        a.stop();
        b.stop();
    });
}

#[test]
fn a_restarted_writer_reoffers_only_safe_history_after_live_grant_repair() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let port = peer_socket();
    let ([alice, bob], pin) = pair(root.path(), &binary);
    let carol = Profile {
        binary: &binary,
        dir: root.path().join("carol"),
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let early = submit(&mut b, GENERAL, "1", "Before Carol joined");
        early.delivered(&mut a);
        early.delivered(&mut b);
        a.stop();
        b.stop();

        // Restore the membership and matching journal, but keep the
        // writer's latest signed position in network.general.stream.
        let backup = || {
            ["network.json", "network.head", "network.journal"].map(|name| {
                let path = bob.dir.join(name);
                let bytes = fs::read(&path).unwrap();
                (path, bytes)
            })
        };
        let old = backup();
        let epochs = bob.dir.join("network.epochs");
        let first = only_grant(&bob);
        join(&bob, &carol, &pin, port);
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let current = submit(&mut b, GENERAL, "2", "Bob knows about Carol");
        current.delivered(&mut a);
        current.delivered(&mut b);
        a.stop();
        b.stop();
        let latest = backup();
        let grant = fs::read_dir(&epochs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| *path != first)
            .unwrap();
        let original = fs::read(&grant).unwrap();
        for (path, bytes) in old {
            fs::write(path, bytes).unwrap();
        }
        let mut b = bob.start(scope);
        let stale = submit(&mut b, GENERAL, "3", "Written with the restored membership");
        b.stop();
        for (path, bytes) in latest {
            fs::write(path, bytes).unwrap();
        }
        fs::remove_file(&grant).unwrap();

        let mut b = bob.start(scope);
        history(&b, &[&early, &current], &[&stale]);
        assert!(
            b.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("sender grants")
        );
        let mut c = carol.start(scope);
        // The second delivery follows the initial newest-first inventory.
        // The gap before these posts also prompts a lookup of the stale ID.
        let next = submit(&mut b, GENERAL, "4", "Back on current membership");
        next.delivered(&mut c);
        let last = submit(&mut b, GENERAL, "5", "After the initial inventory");
        last.delivered(&mut c);
        next.delivered(&mut b);
        last.delivered(&mut b);
        for row in c.view["rows"].as_array().unwrap() {
            assert!(
                row["gap"].is_string()
                    || row["event_id"] == next.event
                    || row["event_id"] == last.event,
                "{row}"
            );
        }
        assert!(!grant.exists());

        // Alice is Bob's only source for the lost grant. Carol has no
        // route to Alice and needs Bob to revisit the withheld positions.
        let a = alice.start(scope);
        early.delivered(&mut c);
        current.delivered(&mut c);
        b.until(|s| {
            s["network_warning"]
                .as_str()
                .is_some_and(|w| w.contains("older membership"))
        });
        assert_eq!(fs::read(&grant).unwrap(), original);
        a.stop();
        b.stop();
        c.stop();
        let b = bob.start(scope);
        assert!(
            b.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("older membership")
        );
        history(&b, &[&early, &current, &next, &last], &[&stale]);
        b.stop();
        let c = carol.start(scope);
        assert!(
            c.view["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["text"] != stale.text)
        );
        c.stop();
    });
}

#[test]
fn repairing_a_grant_on_one_link_retries_deferred_posts_on_another() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        a.until(|s| s["network_member_count"] == 3);
        let first = submit(&mut a, GENERAL, "1", "Carol can restore this grant");
        first.delivered(&mut c);
        first.delivered(&mut b);
        first.delivered(&mut a);
        c.stop();
        b.stop();
        let second = submit(&mut a, GENERAL, "2", "Carol never saw this one");
        a.stop();

        // Force a durable-save failure for just this epoch. Bob must defer
        // Alice's second post while continuing to accept her next epoch.
        let file = only_grant(&bob);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let mut b = bob.start(scope);
        let mut a = alice.start(scope);
        let third = submit(&mut a, GENERAL, "3", "Fresh sender epoch");
        third.delivered(&mut b);
        let fourth = submit(&mut a, GENERAL, "4", "After the deferred inventory");
        fourth.delivered(&mut b);
        fourth.delivered(&mut a);
        third.delivered(&mut a);
        history(&a, &[&first, &third, &fourth], &[&second]);
        assert!(
            b.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("sender grants")
        );
        fs::remove_dir(&file).unwrap();

        // No new publish or restart on Alice's link. Only Carol can
        // repair the file, and only Alice can supply the deferred body.
        let c = carol.start(scope);
        second.delivered(&mut b);
        second.delivered(&mut a);
        assert!(b.view["network_warning"].is_null());
        history(&b, &[&first, &second, &third, &fourth], &[]);
        a.stop();
        b.stop();
        c.stop();
    });
}

#[test]
fn a_live_writer_repairs_a_lost_epoch_from_a_previously_delivered_post() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let first = submit(&mut a, GENERAL, "1", "Already held by Bob");
        first.delivered(&mut b);
        first.delivered(&mut a);
        let file = only_grant(&alice);
        let original = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();

        let second = submit(&mut a, GENERAL, "2", "Only Alice has this post");
        a.send(json!({"op":"snapshot"}));
        let safe = submit(&mut b, SAFE, "1", "Safe mode keeps syncing");
        safe.delivered(&mut a);
        safe.delivered(&mut b);
        second.delivered(&mut b);
        second.delivered(&mut a);
        assert_eq!(fs::read(file).unwrap(), original);
        for peer in [&a, &b] {
            history(peer, &[&first, &second, &safe], &[]);
        }
        a.stop();
        b.stop();
    });
}

#[test]
fn general_relays_live_and_offline_posts_across_restarts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [aid, bid, cid] = [&a, &b, &c].map(endpoint);
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None), (&cid, None)]);
        c.connected(&[(&bid, None)]);
        for peer in [&a, &b, &c] {
            check_chats(peer);
        }

        let hello = submit(&mut a, GENERAL, "1", "Alice to Carol through Bob");
        hello.delivered(&mut c);
        let reply = submit(&mut c, GENERAL, "1", "Carol to Alice through Bob");
        reply.delivered(&mut a);
        reply.delivered(&mut b);
        hello.delivered(&mut a);
        reply.delivered(&mut c);
        // Learning the other author's identity must not add a direct route.
        a.connected(&[(&bid, None)]);
        c.connected(&[(&bid, None)]);
        for peer in [&a, &b, &c] {
            history(peer, &[&hello, &reply], &[]);
        }
        c.stop();
        b.stop();
        a.until(|s| !online(s, &bid));
        let offline = submit(&mut a, GENERAL, "2", "Only Alice has this yet");
        history(&a, &[&hello, &reply], &[&offline]);
        a.stop();

        let posts = [&hello, &reply, &offline];
        check_storage(&alice.dir, &posts);
        let mut a = alice.start(scope);
        history(&a, &[&hello, &reply], &[&offline]);
        // A client retry after a lost response must reuse the signed event.
        submit(&mut a, GENERAL, &offline.id, offline.text);
        history(&a, &[&hello, &reply], &[&offline]);
        let mut b = bob.start(scope);
        offline.delivered(&mut b);
        offline.delivered(&mut a);
        history(&a, &posts, &[]);
        a.stop();
        b.stop();
        let a = alice.start(scope);
        history(&a, &posts, &[]);
        a.stop();

        // Only the restarted relay can supply the missing body.
        check_storage(&bob.dir, &posts);
        let mut b = bob.start(scope);
        history(&b, &posts, &[]);
        let mut c = carol.start(scope);
        offline.delivered(&mut c);
        history(&c, &posts, &[]);

        // Wait until Bob and Carol have both learned of the removal.
        alice.network(&["remove", &cid]);
        let mut a = alice.start(scope);
        c.check_removed();
        let reason = c.view["network_read_only"].clone();
        b.until(|s| online(s, &aid) && s["routes"].get(&cid).is_none());
        c.seq += 1;
        let seq = c.seq;
        let command = json!({"op":"submit","chat":GENERAL,"id":"3","text":"Not allowed","seq":seq});
        writeln!(c.child.stdin.as_mut().unwrap(), "{command}").unwrap();
        c.until(|s| s["seq"] == seq);
        assert_eq!(c.view["error"], reason);
        let later = submit(&mut a, GENERAL, "3", "After Carol learned of removal");
        later.delivered(&mut b);
        c.send(json!({"op":"snapshot"}));
        history(&c, &posts, &[]);
        assert_eq!(c.view["routes"], json!({}));
        a.stop();
        b.stop();
        c.stop();
        for profile in [&alice, &bob, &carol] {
            check_storage(&profile.dir, &[&hello, &reply, &offline, &later]);
        }
    });
}

#[test]
fn a_live_relay_retracts_only_unwitnessed_posts_in_both_chats_at_removal() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [aid, bid, cid] = [&a, &b, &c].map(endpoint);
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None), (&cid, None)]);
        c.connected(&[(&bid, None)]);

        let first = submit(&mut c, GENERAL, "1", "First in Carol's stream");
        let second = submit(&mut c, GENERAL, "2", "Second in the same stream");
        let last = submit(&mut c, GENERAL, "3", "Last seen by Alice");
        let safe = submit(&mut c, SAFE, "safe-1", "Alice saw only one Safe post");
        c.send(json!({"op":"set_self_name","name":"Witnessed"}));
        a.until(|s| s["network_names"][&cid]["self_name"] == "Witnessed");
        let witnessed = [&first, &second, &last, &safe];
        for peer in [&mut a, &mut b, &mut c] {
            for post in witnessed {
                post.delivered(peer);
            }
            history(peer, &witnessed, &[]);
        }
        a.stop();
        b.until(|s| !online(s, &aid) && online(s, &cid));
        alice.network(&["remove", &cid]);

        // Bob has a higher signed counter, but it was never witnessed by Alice.
        c.send(json!({"op":"set_self_name","name":"Too late"}));
        b.until(|s| s["network_names"][&cid]["self_name"] == "Too late");

        // Safe position two is outside its cut even though General position
        // two is covered. Bob acknowledges all three before learning either cut.
        let fourth = submit(&mut c, GENERAL, "4", "Only Bob saw this");
        let late = submit(&mut c, SAFE, "safe-2", "Only Bob saw this in Safe mode");
        let fifth = submit(&mut c, GENERAL, "5", "And its successor");
        let chat = channels::create(&mut c, "local", "Sketches");
        let sketch = submit(&mut c, &chat, "6", "Only saved by Bob and Carol");
        let all = [
            &first, &second, &last, &safe, &fourth, &late, &fifth, &sketch,
        ];
        for peer in [&mut b, &mut c] {
            fourth.delivered(peer);
            late.delivered(peer);
            fifth.delivered(peer);
            sketch.delivered(peer);
            history(peer, &all, &[]);
        }

        let mut a = alice.start(scope);
        b.until(|s| online(s, &aid) && s["routes"].get(&cid).is_none());
        assert!(b.view["network_read_only"].is_null());
        history(&b, &witnessed, &[]);
        assert_eq!(b.view["network_names"][&cid]["self_name"], "Witnessed");
        assert_eq!(b.view["chats"].as_array().unwrap().len(), 2);
        c.check_removed();
        assert_eq!(c.view["network_names"][&cid]["self_name"], "Witnessed");
        assert_eq!(channels::name(&c, &chat), "#Sketches");
        for command in [
            json!({"op":"submit","chat":chat,"id":"new","text":"After removal"}),
            json!({"op":"retry","chat":chat,"id":sketch.id}),
            json!({"op":"create_channel","id":"another","name":"More sketches"}),
        ] {
            assert_eq!(
                refused_offline(&mut c, command),
                c.view["network_read_only"]
            );
        }
        history(&c, &all, &[]);
        a.send(json!({"op":"snapshot"}));
        history(&a, &witnessed, &[]);
        a.stop();
        b.stop();
        c.stop();

        // Replay each journal in isolation so a neighbor cannot repair it.
        for profile in [&alice, &bob] {
            let peer = profile.start(scope);
            history(&peer, &witnessed, &[]);
            assert_eq!(peer.view["network_names"][&cid]["self_name"], "Witnessed");
            assert_eq!(peer.view["chats"].as_array().unwrap().len(), 2);
            peer.stop();
        }
        let mut c = carol.start(scope);
        c.check_removed();
        assert_eq!(channels::name(&c, &chat), "#Sketches");
        history(&c, &all, &[]);
        c.stop();
    });
}

#[test]
fn missing_links_restore_only_their_own_withheld_chat_prefixes() {
    use lalia::network_log::{Log, tag};
    use lalia_core::roster::{Directory, Pin};

    fn journal(profile: &Profile, id: &str) -> Log {
        #[derive(serde::Deserialize)]
        struct Saved {
            pin: Pin,
            directory: Directory,
        }
        let bytes = fs::read(profile.dir.join("network.json")).unwrap();
        let Saved { pin, directory } = serde_json::from_slice(&bytes).unwrap();
        let roster = directory.verify(&pin, pin.genesis).unwrap();
        let local = id.parse::<iroh::EndpointId>().unwrap();
        Log::open(&profile.dir, *local.as_bytes(), roster.controls()).unwrap()
    }

    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [aid, bid, cid] = [&a, &b, &c].map(endpoint);
        b.connected(&[(&aid, None), (&cid, None)]);

        // Neither reader writes posts. Wait for each durable delivery before
        // signing the next so both journals have the same packet boundaries.
        let mut publish = |chat, id: &str, text| {
            let post = submit(&mut c, chat, id, text);
            post.delivered(&mut b);
            post.delivered(&mut a);
            post
        };
        let g1 = publish(GENERAL, "1", "First General post");
        let s1 = publish(SAFE, "2", "First Safe post");
        let g2 = publish(GENERAL, "3", "Second General post");
        let s2 = publish(SAFE, "4", "Second Safe post");
        let general = publish(GENERAL, "5", "General bridge");
        let safe = publish(SAFE, "6", "Safe bridge");
        let g4 = publish(GENERAL, "7", "General tip");
        let s4 = publish(SAFE, "8", "Safe tip");
        let prefix = [&g1, &s1, &g2, &s2];
        let all = [&g1, &s1, &g2, &s2, &general, &safe, &g4, &s4];
        history(&a, &all, &[]);
        history(&b, &all, &[]);
        c.stop();
        b.stop();
        a.stop();
        alice.network(&["remove", &cid]);

        // Simulate partial copies without changing any packet or control.
        // Only Bob has the prefixes. Alice initially has just the removal,
        // whose detached tips name the two missing bridges, not their parents.
        let keep = |profile: &Profile, id: &str, count: usize| {
            let mut log = journal(profile, id);
            let mut private = Vec::new();
            let mut records = Vec::new();
            log.replay(|bytes| {
                match bytes[0] {
                    tag::PRIVATE => private.push(bytes.to_vec()),
                    tag::SAFE_POST | tag::GENERAL_POST | tag::ARCHIVED => {
                        records.push(bytes.to_vec())
                    }
                    // Bob journals receipts for Safe posts relayed to Alice.
                    tag::SAFE_RECEIPT => (),
                    other => panic!("unexpected journal tag {other}"),
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(records.len(), all.len());
            log.replace(private.iter().chain(&records[..count]))
                .unwrap();
            (private, records)
        };
        keep(&bob, &bid, prefix.len());
        let (private, saved) = keep(&alice, &aid, 0);
        let mut b = bob.start(scope);
        history(&b, &prefix, &[]);
        assert!(b.view["routes"].get(&cid).is_some());
        let a = alice.start(scope);
        b.until(|s| online(s, &aid) && s["routes"].get(&cid).is_none());
        history(&b, &[], &[]);
        a.stop();
        b.stop();

        // Replay the withdrawals alone. Then let Alice recover just one
        // bridge at a time. No other peer can retransmit either prefix.
        let mut b = bob.start(scope);
        history(&b, &[], &[]);
        let mut supply = |record: &[u8], bridge: &Post, expected: &[&Post]| {
            journal(&alice, &aid)
                .replace(private.iter().map(Vec::as_slice).chain([record]))
                .unwrap();
            let a = alice.start(scope);
            bridge.delivered(&mut b);
            history(&b, expected, &[]);
            a.stop();
            b.until(|s| !online(s, &aid));
        };
        let restored = [&g1, &g2, &general, &s1, &s2, &safe];
        supply(&saved[prefix.len()], &general, &restored[..3]);
        supply(&saved[prefix.len() + 1], &safe, &restored);
        b.stop();
        let b = bob.start(scope);
        history(&b, &restored, &[]);
        b.stop();
    });
}

#[test]
fn a_new_reader_gets_both_histories_up_to_the_founders_removal() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let port = peer_socket();
    let ([alice, bob], pin) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let [aid, bid] = [&a, &b].map(endpoint);
        a.connected(&[(&bid, None)]);
        let first = submit(&mut b, GENERAL, "1", "First in General");
        let second = submit(&mut b, GENERAL, "2", "Second in General");
        let last = submit(&mut b, GENERAL, "3", "Last seen by Alice");
        let safe = submit(&mut b, SAFE, "4", "Also in Safe mode");
        b.send(json!({"op":"set_self_name","name":"Last chosen"}));
        a.until(|s| s["network_names"][&bid]["self_name"] == "Last chosen");
        let posts = [&safe, &first, &second, &last];
        for post in posts {
            post.delivered(&mut a);
            post.delivered(&mut b);
        }
        history(&a, &posts, &[]);
        a.stop();
        b.stop();

        alice.network(&["remove", &bid]);
        // Bob can still sign the next position until Alice comes back online.
        let mut b = bob.start(scope);
        let extra = submit(&mut b, GENERAL, "5", "Unknown to Alice at removal");
        history(&b, &posts, &[&extra]);
        let carol = Profile {
            binary: &binary,
            dir: root.path().join("carol"),
        };
        join(&alice, &carol, &pin, port);
        // The signed removal alone supplies the name, before any live sync.
        let fresh = carol.start(scope);
        assert_eq!(
            fresh.view["network_names"][&bid]["self_name"],
            "Last chosen"
        );
        fresh.stop();
        let mut a = alice.start(scope);
        b.check_removed();
        b.stop();
        a.send(json!({"op":"snapshot"}));
        history(&a, &posts, &[]);

        let mut c = carol.start(scope);
        c.connected(&[(&aid, None)]);
        for post in posts {
            post.delivered(&mut c);
        }
        history(&c, &posts, &[]);
        a.stop();
        c.stop();

        let c = carol.start(scope);
        history(&c, &posts, &[]);
        assert_eq!(c.view["network_names"][&bid]["self_name"], "Last chosen");
        c.stop();
    });
}

#[test]
fn general_waits_for_full_compatibility_while_safe_mode_syncs() {
    let Some(next) = env::var_os("LALIA_NEXT_PEER") else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let current = current_peer();
    let [alice, bob, mut carol] = chain(root.path(), &current, Path::new(&next));
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [bid, cid] = [&b, &c].map(endpoint);
        c.connected(&[(&bid, Some("remote"))]);
        b.until(|s| online(s, &cid));
        check_chats(&b);
        check_chats(&c);
        let left = submit(&mut b, GENERAL, "1", "Bob waits for a full link");
        let right = submit(&mut c, GENERAL, "1", "Carol waits for a full link");

        // A Safe round trip proves both directions made progress.
        let question = submit(&mut b, SAFE, "2", "Can we use Safe mode?");
        question.delivered(&mut c);
        let answer = submit(&mut c, SAFE, "2", "Yes, Safe mode works");
        answer.delivered(&mut b);
        question.delivered(&mut b);
        answer.delivered(&mut c);
        let safe = [&question, &answer];
        history(&b, &safe, &[&left]);
        history(&c, &safe, &[&right]);
        assert_eq!(b.view["watch_available"], false);

        let mut a = alice.start(scope);
        let aid = endpoint(&a);
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None), (&cid, Some("local"))]);
        left.delivered(&mut a);
        left.delivered(&mut b);
        answer.delivered(&mut a);
        question.delivered(&mut a);
        b.until(|s| s["watch_available"] == true);
        let visible = [&question, &answer, &left];
        history(&a, &visible, &[]);
        history(&b, &visible, &[]);
        c.send(json!({"op":"snapshot"}));
        history(&c, &safe, &[&right]);
        c.stop();
        b.stop();
        a.stop();

        // Change only the binary. Check each side before it can reconnect.
        carol.binary = &current;
        let mut c = carol.start(scope);
        history(&c, &safe, &[&right]);
        let mut a = alice.start(scope);
        history(&a, &visible, &[]);
        let mut b = bob.start(scope);
        b.connected(&[(&aid, None), (&cid, None)]);
        c.connected(&[(&bid, None)]);
        left.delivered(&mut c);
        right.delivered(&mut c);
        right.delivered(&mut a);
        right.delivered(&mut b);
        c.until(|s| s["watch_available"] == true);
        for peer in [&a, &b, &c] {
            history(peer, &[&question, &answer, &left, &right], &[]);
        }
        a.stop();
        b.stop();
        c.stop();
        for profile in [&alice, &bob, &carol] {
            check_storage(&profile.dir, &[&left, &right]);
        }
    });
}
