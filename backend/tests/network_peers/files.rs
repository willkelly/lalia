//! A signed General post travels with history. Its bytes travel only on request.
use super::{Peer, Profile, SAFE, current_peer, peer_socket};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    net::UdpSocket,
    path::Path,
    thread,
};

const GENERAL: &str = "#general";

#[cfg(target_os = "linux")]
#[path = "files/folders.rs"]
mod folders;
#[path = "party.rs"]
mod party;

#[track_caller]
pub(super) fn file(peer: &mut Peer, action: Value) -> Result<(), String> {
    local(peer, "file", action)
}

#[track_caller]
fn local(peer: &mut Peer, op: &str, action: Value) -> Result<(), String> {
    peer.seq += 1;
    let seq = peer.seq;
    let command = json!({"op":op,"seq":seq,"action":action});
    writeln!(peer.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    peer.until(|s| s["seq"] == seq || s["file_pending"]["seq"] == seq);
    let pending = peer.view["file_pending"]["seq"] == seq;
    if pending {
        peer.until(|s| {
            if s["seq"] == seq {
                return true;
            }
            assert!(s["seq"].is_null());
            assert!(s.get("file_path").is_none());
            assert!(s.get("file_preview").is_none());
            assert!(!s.to_string().contains("private-folder"));
            false
        });
    }
    let view = &peer.view;
    assert!(view["file_pending"].is_null(), "{view}");
    assert!(!view.to_string().contains("private-folder"));
    if !matches!(action["op"].as_str(), Some("open" | "stream")) || !view["error"].is_null() {
        assert!(view.get("file_path").is_none(), "{view}");
    }
    if let Some(error) = view["error"].as_str() {
        assert_eq!(view["file_error"], error);
        return Err(error.to_owned());
    }
    assert!(view["file_error"].is_null(), "{view}");
    if matches!(
        action["op"].as_str(),
        Some("offer" | "open" | "export" | "confirm" | "preview")
    ) {
        assert!(pending, "missing pending push for {action}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn private_folder_review_only_releases_the_confirmed_bytes_to_general() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let folder = root.path().join("private-folder");
    fs::create_dir(&folder).unwrap();
    let source = folder.join("film.mp4");
    let bytes = b"Reviewed bytes for the encrypted channel";
    fs::write(&source, bytes).unwrap();
    fs::write(folder.join("never-listed.txt"), b"private").unwrap();
    let digest = blake3::hash(bytes).to_string();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let review = |a: &mut Peer| {
            local(a, "library", json!({"op":"choose","path":folder})).unwrap();
            assert_eq!(a.view["library"]["busy"], "scanning");
            a.until(|s| s["library"]["busy"].is_null());
            let page = &a.view["library"]["page"];
            assert_eq!(page["total"], 2);
            let mut action =
                json!({"op":"review","name":"film.mp4","chat":SAFE,"revision":page["revision"]});
            assert_eq!(
                local(a, "library", action.clone()).unwrap_err(),
                "invalid_chat"
            );
            action["chat"] = json!(GENERAL);
            local(a, "library", action).unwrap();
            assert_eq!(a.view["library"]["busy"], "measuring");
            a.until(|s| s["library"]["busy"].is_null());
            let r = &a.view["library"]["review"];
            assert_eq!(r["blob"], json!({"id":digest,"size":bytes.len()}));
            assert_eq!(r["recipient"], GENERAL);
            assert_eq!(r["chat"], GENERAL);
            assert_eq!(r["filename"], "film.mp4");
            assert!(a.view["file_peer"].is_null());
            assert_eq!(a.view["rows"], json!([]));
            assert_eq!(
                fs::read_dir(alice.dir.join("network.blobs"))
                    .unwrap()
                    .count(),
                0
            );
            json!({"op":"confirm","id":r["id"]})
        };
        let first = review(&mut a);
        fs::write(&source, vec![42; bytes.len()]).unwrap();
        assert_eq!(
            local(&mut a, "library", first.clone()).unwrap_err(),
            "file_changed"
        );
        fs::write(&source, bytes).unwrap();
        let second = review(&mut a);
        assert_eq!(local(&mut a, "library", first).unwrap_err(), "stale_review");
        local(&mut a, "library", second.clone()).unwrap();
        assert!(a.view["library"]["review"].is_null());
        assert_eq!(
            local(&mut a, "library", second).unwrap_err(),
            "stale_review"
        );
        local(&mut a, "library", json!({"op":"close"})).unwrap();
        assert!(a.view["library"]["page"].is_null());
        assert_eq!(a.view["rows"].as_array().unwrap().len(), 1);
        fs::remove_file(&source).unwrap();
        b.until(|s| s["files"][0]["filename"] == "film.mp4");
        for private in ["private-folder", "never-listed.txt", &digest] {
            assert!(!b.view.to_string().contains(private));
        }
        let card = &b.view["files"][0];
        assert_eq!(card["download"], "offered");
        assert_eq!(card["recipient"], GENERAL);
        let mut action =
            json!({"op":"download","chat":GENERAL,"sender":card["sender"],"id":card["id"]});
        file(&mut b, action.clone()).unwrap();
        b.until(|s| s["files"][0]["download"] == "cached");
        action["op"] = json!("open");
        file(&mut b, action).unwrap();
        assert_eq!(
            fs::read(b.view["file_path"].as_str().unwrap()).unwrap(),
            bytes
        );
        b.stop();
        a.stop();
    });
}

struct Card {
    chat: String,
    event: String,
    sender: String,
    hash: String,
    size: usize,
    filename: String,
}

impl Card {
    fn offer(peer: &mut Peer, profile: &Profile, path: &Path, bytes: &[u8]) -> Self {
        assert_eq!(peer.view["file_offer_chats"], json!([GENERAL]));
        Self::offer_in(peer, profile, path, bytes, GENERAL)
    }

    fn offer_in(peer: &mut Peer, profile: &Profile, path: &Path, bytes: &[u8], chat: &str) -> Self {
        fs::write(path, bytes).unwrap();
        file(
            peer,
            json!({"op":"offer","chat":chat,"id":"client","path":path}),
        )
        .unwrap();
        fs::remove_file(path).unwrap();
        let row = peer.view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "client")
            .unwrap();
        let event = row["event_id"].as_str().unwrap().to_owned();
        assert_eq!(hex::decode(&event).unwrap().len(), 32);
        let offer = peer.view["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == event)
            .unwrap();
        let hash = offer["blob"]["id"].as_str().unwrap().to_owned();
        assert_eq!(hex::decode(&hash).unwrap().len(), 32);
        assert_ne!(event, hash);
        let card = Self {
            chat: chat.to_owned(),
            event,
            sender: peer.view["local_endpoint"].as_str().unwrap().to_owned(),
            hash,
            size: bytes.len(),
            filename: path.file_name().unwrap().to_str().unwrap().to_owned(),
        };
        card.check(peer, "cached");
        card.check_cache(profile, bytes);
        card
    }

    fn action(&self, op: &str) -> Value {
        json!({"op":op,"chat":self.chat,"id":self.event,"sender":self.sender})
    }

    fn blob(&self, profile: &Profile) -> std::path::PathBuf {
        profile.dir.join("network.blobs").join(&self.hash)
    }

    #[track_caller]
    fn check_cache(&self, profile: &Profile, bytes: &[u8]) {
        let dir = profile.dir.join("network.blobs");
        let ciphertext = fs::read(self.blob(profile)).unwrap();
        assert_eq!(
            ciphertext.len(),
            bytes.len() + 16 * bytes.len().div_ceil(65536).max(1)
        );
        assert_eq!(blake3::hash(&ciphertext).to_string(), self.hash);
        let plaintext_hash = blake3::hash(bytes).to_string();
        assert_ne!(self.hash, plaintext_hash);
        assert!(!dir.join(plaintext_hash).try_exists().unwrap());
        if !bytes.is_empty() {
            let marker = &bytes[..bytes.len().min(32)];
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let stored = fs::read(&path).unwrap();
                assert!(
                    !stored.windows(marker.len()).any(|w| w == marker),
                    "plaintext in {path:?}"
                );
            }
        }
    }

    // Damage the last tag without changing the name, length or earlier chunks.
    fn flip_tag(&self, profile: &Profile) {
        let mut file = fs::File::options()
            .read(true)
            .write(true)
            .open(self.blob(profile))
            .unwrap();
        let mut last = [0];
        file.seek(SeekFrom::End(-1)).unwrap();
        file.read_exact(&mut last).unwrap();
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[last[0] ^ 1]).unwrap();
    }

    fn download(&self, peer: &mut Peer, profile: &Profile, bytes: &[u8]) {
        file(peer, self.action("download")).unwrap();
        peer.until(|s| {
            let card = self.find(s).unwrap();
            assert_ne!(card["download"], "failed", "{card}");
            card["download"] == "cached"
        });
        self.check(peer, "cached");
        self.check_cache(profile, bytes);
    }

    fn find<'a>(&self, view: &'a Value) -> Option<&'a Value> {
        view["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == self.event)
    }

    #[track_caller]
    fn check(&self, peer: &Peer, state: &str) {
        let view = &peer.view;
        assert!(view.get("file_path").is_none(), "{view}");
        assert!(!view.to_string().contains("private-folder"));
        let card = self.find(view).unwrap();
        let row = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["event_id"] == self.event)
            .unwrap();
        let local = view["local_endpoint"] == self.sender;
        let id = if local {
            "client".to_owned()
        } else {
            format!("{}:client", self.sender)
        };
        assert_eq!(row["chat"], self.chat);
        assert_eq!(row["id"], id);
        assert_eq!(row["author"], if local { "will" } else { &self.sender });
        assert_eq!(row["file"], json!({"id":self.event,"sender":self.sender}));
        assert_eq!(card["post_id"], row["id"]);
        assert_eq!(card["sender"], self.sender);
        assert_eq!(card["recipient"], self.chat);
        assert_eq!(card["chat"], self.chat);
        assert_eq!(card["filename"], self.filename);
        assert_eq!(card["blob"], json!({"id":self.hash,"size":self.size}));
        assert_eq!(card["download"], state, "{card}");
        let controls = card["controls"].as_array().unwrap();
        match state {
            "offered" => assert_eq!(card["controls"], json!(["download"])),
            "waiting" => assert!(controls.contains(&json!("cancel"))),
            "cached" => {
                assert_eq!(card["bytes"], self.size);
                assert!(controls.contains(&json!("open")));
                assert!(controls.contains(&json!("export")));
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn public_channel_files_follow_the_creation_through_download_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = super::chain(root.path(), &binary, ["alice", "bob"]);
    let source = root.path().join("score.png");
    let bytes = b"Signed offer in one of two identically named channels";
    fs::write(&source, bytes).unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let [chat, other] = ["one", "two"].map(|id| {
            a.send(json!({"op":"create_channel","id":id,"name":"Studio"}));
            a.view["created_channel"].as_str().unwrap().to_owned()
        });
        assert_ne!(chat, other);
        let targets = a.view["file_offer_chats"].as_array().unwrap();
        for target in [GENERAL, &chat, &other] {
            assert!(targets.contains(&json!(target)));
        }
        file(
            &mut a,
            json!({"op":"offer","chat":chat,"id":"file","path":source}),
        )
        .unwrap();
        let card = a.view["files"][0].clone();
        assert_eq!(card["chat"], chat);
        assert_eq!(card["recipient"], chat);
        assert_eq!(card["download"], "cached");
        let action = |op, target: &str| json!({"op":op,"chat":target,"id":card["id"],"sender":card["sender"]});
        let mut b = bob.start(scope);
        b.until(|s| s["files"][0]["id"] == card["id"]);
        for bad in [GENERAL, &other, SAFE] {
            assert!(file(&mut b, action("download", bad)).is_err());
        }
        file(&mut b, action("download", &chat)).unwrap();
        b.until(|s| s["files"][0]["download"] == "cached");
        a.stop();
        b.stop();
        let mut b = bob.start(scope);
        assert_eq!(b.view["files"][0]["chat"], chat);
        let rows = b.view["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["chat"], chat);
        assert_eq!(rows[0]["event_id"], card["id"]);
        for bad in [GENERAL, &other] {
            assert!(file(&mut b, action("preview", bad)).is_err());
            assert!(file(&mut b, action("open", bad)).is_err());
            assert!(file(&mut b, action("stream", bad)).is_err());
        }
        file(&mut b, action("preview", &chat)).unwrap();
        assert_eq!(b.view["file_preview"], hex::encode(bytes));
        let dest = root.path().join("exported");
        let mut export = action("export", &chat);
        export["path"] = json!(dest);
        file(&mut b, export).unwrap();
        assert_eq!(fs::read(dest).unwrap(), bytes);
        b.stop();
    });
}

#[test]
fn preview_rechecks_the_whole_cached_offer_before_releasing_any_bytes() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = super::chain(root.path(), &binary, ["alice", "bob"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let bytes = vec![42; 65537];
        let card = Card::offer(&mut a, &alice, &root.path().join("photo.JPG"), &bytes);
        let mut b = bob.start(scope);
        b.until(|s| card.find(s).is_some());
        let action = card.action("preview");
        assert!(file(&mut b, action.clone()).is_err());
        assert!(b.view.get("file_preview").is_none());
        card.download(&mut b, &bob, &bytes);
        a.stop();
        b.until(|s| s["online"] == false);
        let controls = &card.find(&b.view).unwrap()["controls"];
        assert!(controls.as_array().unwrap().contains(&json!("preview")));
        for sender in [Value::Null, b.view["local_endpoint"].clone()] {
            let mut wrong = action.clone();
            wrong["sender"] = sender;
            assert!(file(&mut b, wrong).is_err());
            assert!(b.view.get("file_preview").is_none());
        }
        file(&mut b, action.clone()).unwrap();
        assert_eq!(b.view["file_preview"], hex::encode(&bytes));
        card.check_cache(&bob, &bytes);
        b.send(json!({"op":"snapshot"}));
        assert!(b.view.get("file_preview").is_none());
        card.flip_tag(&bob);
        assert!(file(&mut b, action).is_err());
        assert!(b.view.get("file_preview").is_none());
        card.check(&b, "offered");
        b.stop();
    });
}

fn join(inviter: &Profile, guest: &Profile, pin: &[u8], port: UdpSocket) {
    let file = guest.dir.with_extension("json");
    let path = file.to_str().unwrap();
    fs::write(&file, pin).unwrap();
    fs::write(
        &file,
        guest.network(&["request", &port.local_addr().unwrap().to_string(), path]),
    )
    .unwrap();
    fs::write(&file, inviter.network(&["invite", path])).unwrap();
    guest.network(&["join", path]);
}

fn network<'a>(root: &Path, binary: &'a Path) -> ([Profile<'a>; 3], Vec<u8>, UdpSocket) {
    let profiles = ["alice", "bob", "carol"].map(|name| Profile {
        binary,
        dir: root.join(name),
    });
    let [alice, bob, _] = &profiles;
    let [a, b, c] = [(); 3].map(|_| peer_socket());
    let pin = alice.network(&["create", &a.local_addr().unwrap().to_string()]);
    join(alice, bob, &pin, b);
    (profiles, pin, c)
}

#[test]
fn late_joiner_downloads_through_a_restarted_relay_without_caching_there() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    let folder = root.path().join("private-folder");
    fs::create_dir(&folder).unwrap();
    let source = folder.join("café.bin");
    let export = folder.join("copy.bin");
    let mut bytes = vec![0; 2 * 1024 * 1024 + 731];
    blake3::Hasher::new().finalize_xof().fill(&mut bytes);

    thread::scope(|scope| {
        let mut a = alice.start(scope);
        fs::write(&source, b"not for Safe mode").unwrap();
        file(
            &mut a,
            json!({"op":"offer","chat":SAFE,"id":"safe","path":source}),
        )
        .unwrap_err();
        assert_eq!(a.view["rows"], json!([]));
        assert_eq!(a.view["files"], json!([]));
        let first = Card::offer(&mut a, &alice, &source, &bytes);
        let mut b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        b.until(|s| first.find(s).is_some());
        first.check(&b, "offered");
        a.stop();
        b.stop();
        assert!(!first.blob(&bob).try_exists().unwrap());

        // Carol wasn't a member when Alice posted. Only Bob has the history
        // available to her, and he has never had a copy of the bytes.
        join(&bob, &carol, &pin, c);
        let b = bob.start(scope);
        first.check(&b, "offered");
        let mut c = carol.start(scope);
        c.until(|s| first.find(s).is_some());
        first.check(&c, "offered");
        b.stop();
        c.stop();
        assert!(!first.blob(&carol).try_exists().unwrap());

        let mut c = carol.start(scope);
        first.check(&c, "offered");
        let mut wrong = first.action("download");
        wrong["sender"] = json!(bid);
        let mut unknown = first.action("download");
        unknown["id"] = json!("00".repeat(32));
        let mut digest = first.action("download");
        digest["id"] = json!(first.hash);
        let mut safe = first.action("download");
        safe["chat"] = json!(SAFE);
        for action in [wrong, unknown, digest, safe, first.action("open")] {
            file(&mut c, action).unwrap_err();
            first.check(&c, "offered");
        }
        file(&mut c, first.action("download")).unwrap();
        first.check(&c, "waiting");
        file(&mut c, first.action("cancel")).unwrap();
        first.check(&c, "offered");

        // Same client ID and basename, different author and content.
        let second = Card::offer(&mut c, &carol, &source, b"Carol's own copy");
        assert_ne!(first.event, second.event);
        let mut a = alice.start(scope);
        first.check(&a, "cached");
        let mut b = bob.start(scope);
        b.connected(&[(&first.sender, None), (&second.sender, None)]);
        a.until(|s| second.find(s).is_some());
        second.check(&a, "offered");
        a.connected(&[(&bid, None)]);
        c.connected(&[(&bid, None)]);
        first.check(&c, "offered");
        assert!(!first.blob(&carol).try_exists().unwrap());
        first.download(&mut c, &carol, &bytes);
        second.check(&c, "cached");
        b.send(json!({"op":"snapshot"}));
        for card in [&first, &second] {
            card.check(&b, "offered");
            assert!(!card.blob(&bob).try_exists().unwrap());
        }
        c.stop();
        b.stop();
        a.stop();

        // No peer or original source can repair the cache during this check.
        let mut c = carol.start(scope);
        assert_eq!(c.view["online"], false);
        first.check(&c, "cached");
        second.check(&c, "cached");
        file(
            &mut c,
            json!({"op":"export","chat":GENERAL,"id":first.event,"path":export}),
        )
        .unwrap();
        assert!(fs::read(&export).unwrap() == bytes);
        file(&mut c, first.action("open")).unwrap();
        let opened = c.view["file_path"].as_str().unwrap().to_owned();
        assert!(fs::read(&opened).unwrap() == bytes);
        assert_ne!(Path::new(&opened), first.blob(&carol));
        c.send(json!({"op":"snapshot"}));
        assert!(c.view.get("file_path").is_none());
        assert!(!c.view.to_string().contains(&opened));
        c.stop();
        let mut c = carol.start(scope);
        assert!(!Path::new(&opened).try_exists().unwrap());
        first.check_cache(&carol, &bytes);
        // A matching size and content-addressed name aren't proof of integrity.
        first.flip_tag(&carol);
        file(&mut c, first.action("open")).unwrap_err();
        c.stop();

        alice.network(&["remove", &bid]);
        let a = alice.start(scope);
        let mut b = bob.start(scope);
        b.check_removed();
        assert_eq!(b.view["watch_chats"], json!([]));
        assert_eq!(b.view["watch_available"], false);
        assert!(b.view["watch"].is_null());
        assert_eq!(b.view["file_offer_chats"], json!([]));
        assert_eq!(first.find(&b.view).unwrap()["controls"], json!([]));
        file(&mut b, first.action("download")).unwrap_err();
        file(
            &mut b,
            json!({"op":"offer","chat":GENERAL,"id":"late","path":export}),
        )
        .unwrap_err();
        assert!(!first.blob(&bob).try_exists().unwrap());
        b.stop();
        a.stop();
    });
}

#[test]
fn only_current_members_exchange_files_after_removal_including_an_empty_file() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    join(&alice, &carol, &pin, c);
    let source = root.path().join("café.bin");
    let export = root.path().join("empty.bin");
    let bytes = b"Only for the remaining members";

    thread::scope(|scope| {
        let b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        b.stop();
        alice.network(&["remove", &bid]);
        let mut a = alice.start(scope);
        let later = Card::offer(&mut a, &alice, &source, bytes);
        let mut b = bob.start(scope);
        b.check_removed();
        let mut c = carol.start(scope);
        c.until(|s| later.find(s).is_some());
        later.check(&c, "offered");
        later.download(&mut c, &carol, bytes);
        file(&mut c, later.action("open")).unwrap();
        assert_eq!(
            fs::read(c.view["file_path"].as_str().unwrap()).unwrap(),
            bytes.as_slice()
        );

        // Empty plaintext still needs an authenticated chunk from the peer.
        let empty = Card::offer(&mut c, &carol, &source, b"");
        a.until(|s| empty.find(s).is_some());
        empty.check(&a, "offered");
        assert!(!empty.blob(&alice).try_exists().unwrap());
        empty.download(&mut a, &alice, b"");
        file(&mut a, empty.action("open")).unwrap();
        assert!(
            fs::read(a.view["file_path"].as_str().unwrap())
                .unwrap()
                .is_empty()
        );
        file(
            &mut a,
            json!({"op":"export","chat":GENERAL,"id":empty.event,"path":export}),
        )
        .unwrap();
        assert!(fs::read(export).unwrap().is_empty());

        b.send(json!({"op":"snapshot"}));
        assert_eq!(b.view["rows"], json!([]));
        assert_eq!(b.view["files"], json!([]));
        for card in [&later, &empty] {
            file(&mut b, card.action("download")).unwrap_err();
            assert!(!card.blob(&bob).try_exists().unwrap());
        }
        b.stop();
        c.stop();
        a.stop();
    });
}

#[test]
fn cancelling_a_checkpointed_download_discards_it_and_retry_needs_a_clean_source() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let source = root.path().join("café.bin");
    let bytes = vec![0x5a; 2 * 1024 * 1024];
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let card = Card::offer(&mut a, &alice, &source, &bytes);
        let mut b = bob.start(scope);
        b.until(|s| card.find(s).is_some());
        card.check(&b, "offered");

        // Block the final rename, not the transfer. This keeps the checkpoint
        // cancellable even if the sender finishes before we see the first push.
        let destination = card.blob(&bob);
        fs::create_dir(&destination).unwrap();
        file(&mut b, card.action("download")).unwrap();
        b.until(|s| {
            let f = card.find(s).unwrap();
            assert_ne!(f["download"], "failed", "{f}");
            assert_ne!(f["download"], "cached", "{f}");
            f["download"] == "fetching" && f["bytes"].as_u64().unwrap() > 0
        });
        b.until(|s| card.find(s).unwrap()["download"] == "failed");
        assert_eq!(card.find(&b.view).unwrap()["failure"], "disk");
        fs::remove_dir(&destination).unwrap();
        let ciphertext = fs::read(card.blob(&alice)).unwrap();
        let stage = fs::read_dir(bob.dir.join("network.blobs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| fs::read(path).unwrap() == ciphertext)
            .expect("checkpointed ciphertext");
        file(&mut b, card.action("cancel")).unwrap();
        card.check(&b, "offered");
        assert_eq!(card.find(&b.view).unwrap()["bytes"], 0);
        assert!(!stage.try_exists().unwrap());
        assert!(!destination.try_exists().unwrap());

        // The author is online and has no original plaintext to reread.
        card.flip_tag(&alice);
        file(&mut b, card.action("download")).unwrap();
        b.until(|s| {
            let f = card.find(s).unwrap();
            assert_ne!(f["download"], "cached", "{f}");
            f["download"] == "failed"
        });
        let failed = card.find(&b.view).unwrap();
        assert_eq!(failed["failure"], "unavailable");
        assert_eq!(failed["retryable"], true);
        assert!(!destination.try_exists().unwrap());
        file(&mut b, card.action("open")).unwrap_err();

        card.flip_tag(&alice);
        card.download(&mut b, &bob, &bytes);
        file(&mut b, card.action("open")).unwrap();
        assert!(fs::read(b.view["file_path"].as_str().unwrap()).unwrap() == bytes);
        a.stop();

        // Even a bad final tag must prevent publishing a plaintext prefix.
        card.flip_tag(&bob);
        let rejected = root.path().join("rejected.bin");
        file(
            &mut b,
            json!({"op":"export","chat":GENERAL,"id":card.event,"path":rejected}),
        )
        .unwrap_err();
        assert!(!rejected.try_exists().unwrap());
        b.stop();
    });
}
