//! Exercise the actual full links, not an in-process replica of the room.
use super::*;

#[cfg(target_os = "linux")]
#[test]
fn seek_and_reshare_only_verified_watch_blocks_without_saving_a_movie() {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixStream},
    };
    const BLOCK: usize = 1024 * 1024;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    join(&bob, &carol, &pin, c);
    let mut movie = vec![0; 4 * BLOCK + 101];
    blake3::Hasher::new().finalize_xof().fill(&mut movie);
    let request = |player: &mut UnixStream, offset: usize, len: usize| {
        player.write_all(&(offset as u64).to_le_bytes()).unwrap();
        player.write_all(&(len as u32).to_le_bytes()).unwrap();
        let mut data = vec![0; len];
        player.read_exact(&mut data).map(|()| data)
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let card = Card::offer(&mut a, &alice, &root.path().join("café.bin"), &movie);
        let open = |peer: &mut Peer| {
            assert_eq!(peer.view["watch_streaming"], true);
            file(peer, card.action("stream")).unwrap();
            let token = peer.view["file_path"].as_str().unwrap();
            assert_eq!(
                hex::decode(token.strip_prefix("lalia-stream:").unwrap())
                    .unwrap()
                    .len(),
                32
            );
            assert_eq!(peer.view["file_stamp"], format!("stream:{}", movie.len()));
            let addr = SocketAddr::from_abstract_name(token.as_bytes()).unwrap();
            let stream = UnixStream::connect_addr(&addr).unwrap();
            peer.send(json!({"op":"snapshot"}));
            assert!(peer.view["file_path"].is_null());
            assert!(peer.view["file_stamp"].is_null());
            stream
        };
        let mut host = open(&mut a);
        assert_eq!(request(&mut host, 67, 12).unwrap(), movie[67..79]);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        for peer in [&mut b, &mut c] {
            peer.until(|s| card.find(s).is_some() && s["watch_available"] == true);
            let mut bad = card.action("stream");
            bad["id"] = json!(card.hash);
            file(peer, bad).unwrap_err();
            let mut bad = card.action("stream");
            bad["chat"] = json!(SAFE);
            file(peer, bad).unwrap_err();
        }
        let mut second = open(&mut b);
        // Read the trailer first, then jump back across a block boundary.
        assert_eq!(
            request(&mut second, 4 * BLOCK, 101).unwrap(),
            &movie[4 * BLOCK..]
        );
        assert_eq!(
            request(&mut second, BLOCK - 7, 30).unwrap(),
            &movie[BLOCK - 7..BLOCK + 23]
        );
        assert_eq!(
            request(&mut second, movie.len(), 1).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        card.check(&b, "offered");
        assert!(!card.blob(&bob).exists());
        drop(host);
        a.stop();
        b.until(|s| s["folders"]["connected"] == 1);
        // Only Bob is online. Carol can fetch a different slice of a block
        // Bob verified, but not the untouched middle or an opted-out block.
        let mut third = open(&mut c);
        assert_eq!(request(&mut third, 0, 1024).unwrap(), &movie[..1024]);
        assert!(request(&mut third, 2 * BLOCK, 1).is_err());
        let reshare = |peer: &mut Peer, enabled| {
            peer.send(
                json!({"op":"folder","action":{"op":"reshare","chat":GENERAL,"enabled":enabled}}),
            );
            assert_eq!(peer.view["folders"]["reshare"], enabled);
        };
        reshare(&mut b, false);
        let mut third = open(&mut c);
        assert!(request(&mut third, 4 * BLOCK, 101).is_err());
        reshare(&mut b, true);
        let mut third = open(&mut c);
        assert_eq!(
            request(&mut third, 4 * BLOCK, 101).unwrap(),
            &movie[4 * BLOCK..]
        );
        card.check(&c, "offered");
        assert!(!card.blob(&carol).exists());
        for peer in [bob, carol] {
            assert_eq!(
                fs::read_dir(peer.dir.join("network.blobs"))
                    .unwrap()
                    .count(),
                0
            );
        }
        b.stop();
        c.stop();
    });
}

fn watch(peer: &mut Peer, action: Value) {
    let room = &peer.view["watch"];
    peer.send(json!({"op":"watch", "session": room["session"],
        "revision":room["revision"], "action":action}));
}

fn refused(peer: &mut Peer, action: Value, expected: &str) {
    refused_at(
        peer,
        action,
        expected,
        peer.view["watch"]["revision"].clone(),
    );
}

fn refused_at(peer: &mut Peer, action: Value, expected: &str, revision: Value) {
    peer.seq += 1;
    let seq = peer.seq;
    let room = &peer.view["watch"];
    let line = json!({"op":"watch", "session":room["session"],
        "revision":revision, "action":action, "seq":seq});
    writeln!(peer.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    loop {
        let line = peer
            .updates
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        let next: Value = serde_json::from_str(&line).unwrap();
        if next["seq"] == seq {
            assert_eq!(next["error_kind"], expected, "{next}");
            assert_eq!(next["watch"]["session"], room["session"]);
            assert_eq!(next["watch"]["revision"], room["revision"]);
            peer.view = next;
            return;
        }
        assert!(next["error"].is_null(), "{next}");
    }
}

#[test]
fn general_party_requires_a_signed_file_and_explicit_visits_and_reclaims_control_on_disconnect() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    join(&alice, &carol, &pin, c);
    let source = root.path().join("café.bin");
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let card = Card::offer(&mut a, &alice, &source, b"Encrypted footage");
        let media = format!("general:{}:{}", card.event, card.hash);
        let host = |chat: &str, target: &str| {
            json!({"op":"host", "chat":chat,
            "media_id":target, "title":"Film", "duration_ms":120_000})
        };
        refused(&mut a, host(GENERAL, &media), "disconnected");
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        for peer in [&mut b, &mut c] {
            peer.until(|s| {
                s["watch_available"] == true
                    && s["network_member_count"] == 3
                    && card.find(s).is_some()
            });
            assert_eq!(peer.view["watch_chats"], json!([GENERAL]));
            refused(peer, host(GENERAL, &media), "not_allowed");
        }
        a.until(|s| s["watch_available"] == true);
        refused(&mut a, host(SAFE, &media), "not_allowed");
        refused(
            &mut a,
            host(GENERAL, &format!("general:{}:{}", card.event, card.event)),
            "not_allowed",
        );
        refused(
            &mut a,
            host(GENERAL, &format!("general:{}:{}", card.hash, card.hash)),
            "not_allowed",
        );
        refused(
            &mut a,
            host(GENERAL, "file:///private-folder/movie"),
            "not_allowed",
        );
        watch(&mut a, host(GENERAL, &media));
        let session = a.view["watch"]["session"].clone();
        let bob_id = b.view["local_endpoint"].clone();
        let carol_id = c.view["local_endpoint"].clone();
        for peer in [&mut b, &mut c] {
            peer.until(|s| s["watch"]["status"] == "preview");
            assert_eq!(peer.view["watch"]["session"], session);
            assert_eq!(peer.view["watch"]["media_id"], media);
            assert_eq!(peer.view["watch"]["member_count"], 1);
            assert_eq!(peer.view["watch"]["playing"], false);
            card.check(peer, "offered");
        }
        watch(&mut b, json!({"op":"dismiss"}));
        assert_eq!(b.view["watch"]["status"], "dismissed");
        assert_eq!(b.view["watch"]["media_id"], media);
        assert!(b.view["watch"].get("position_ms").is_none());
        watch(&mut b, json!({"op":"reopen"}));
        watch(&mut b, json!({"op":"join"}));
        c.until(|s| s["watch"]["member_count"] == 2);
        watch(&mut c, json!({"op":"join"}));
        b.until(|s| s["watch"]["member_count"] == 3);
        refused(&mut b, json!({"op":"play"}), "not_controller");
        refused(&mut c, json!({"op":"reclaim"}), "not_host");
        watch(&mut b, json!({"op":"request"}));
        c.until(|s| s["watch"]["request_count"] == 1);
        watch(&mut c, json!({"op":"request"}));
        a.until(|s| s["watch"]["request_count"] == 2);
        watch(&mut a, json!({"op":"decline","member":carol_id}));
        assert_eq!(a.view["watch"]["request_count"], 1);
        watch(&mut a, json!({"op":"grant","member":bob_id}));
        b.until(|s| s["watch"]["can_control"] == true);
        refused_at(&mut b, json!({"op":"play"}), "stale_revision", json!(1));
        watch(&mut b, json!({"op":"seek","position_ms":8000}));
        watch(&mut b, json!({"op":"play"}));
        c.until(|s| s["watch"]["playing"] == true);
        assert_eq!(c.view["watch"]["controller"], bob_id);
        watch(&mut c, json!({"op":"pause_for_me","position_ms":8100}));
        watch(&mut b, json!({"op":"seek","position_ms":35000}));
        c.until(|s| s["watch"]["play_from_ms"] == 35000);
        assert_eq!(c.view["watch"]["position_ms"], 8100);
        assert!(!card.blob(&carol).exists());
        assert!(!card.blob(&bob).exists());
        b.stop();
        a.until(|s| s["watch"]["can_control"] == true && s["watch"]["member_count"] == 2);
        watch(&mut a, json!({"op":"pause"}));
        let mut b = bob.start(scope);
        b.until(|s| s["watch"]["status"] == "preview");
        assert_eq!(b.view["watch"]["member_count"], 2);
        assert_eq!(b.view["watch"]["session"], session);
        watch(&mut b, json!({"op":"join"}));
        assert_eq!(b.view["watch"]["can_control"], false);
        watch(&mut b, json!({"op":"leave"}));
        assert_eq!(b.view["watch"]["reason"], "left");
        a.until(|s| s["watch"]["revision"] == b.view["watch"]["revision"]);
        watch(&mut a, json!({"op":"leave"}));
        for peer in [&mut b, &mut c] {
            peer.until(|s| s["watch"]["status"] == "ended");
            assert_eq!(peer.view["watch"]["member_count"], 0);
            assert_eq!(peer.view["rows"].as_array().unwrap().len(), 1);
        }
        // A guest who left before the end is just a preview. Carol was
        // privately paused, but the continuation point is the group's.
        refused(&mut b, json!({"op":"solo"}), "no_session");
        refused(&mut b, json!({"op":"rehost"}), "no_session");
        let position = a.view["watch"]["position_ms"].clone();
        assert_ne!(position, 8100);
        assert_eq!(c.view["watch"]["position_ms"], position);
        refused_at(&mut c, json!({"op":"solo"}), "stale_revision", json!(0));
        // No player or download on Carol yet. Watching solo needs no
        // publication rights, but starting a new party does.
        refused(&mut c, json!({"op":"rehost"}), "not_allowed");
        // A second invitation can race the choice. Keep the first frame
        // and both choices until Carol decides what to do with them.
        watch(&mut a, host(GENERAL, &media));
        c.until(|s| s["watch"]["invitations_waiting"] == 1);
        assert_eq!(c.view["watch"]["session"], session);
        assert_eq!(c.view["watch"]["position_ms"], position);
        watch(&mut c, json!({"op":"solo"}));
        assert_eq!(c.view["watch"]["solo"], true);
        assert_eq!(c.view["watch"]["position_ms"], position);
        assert_eq!(c.view["watch"]["playing"], false);
        let target = c.view["watch"]["target"].clone();
        watch(&mut c, json!({"op":"ready", "target":target}));
        assert_eq!(c.view["watch"]["play_from_ms"], position);
        assert_ne!(c.view["watch"]["session"], session);
        assert_eq!(c.view["watch"]["member_count"], 1);
        watch(&mut c, json!({"op":"pause"}));
        watch(&mut c, json!({"op":"seek","position_ms":1234}));
        watch(&mut c, json!({"op":"set_rate","rate_milli":1500}));
        assert_eq!(c.view["watch"]["position_ms"], 1234);
        assert_eq!(c.view["watch"]["rate_milli"], 1500);
        b.stop();
        a.stop();
        c.until(|s| s["watch_available"] == false);
        assert_eq!(c.view["watch"]["solo"], true);
        watch(&mut c, json!({"op":"play"}));
        watch(&mut c, json!({"op":"leave"}));
        assert!(c.view["watch"].is_null());
        c.stop();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_streaming_guest_can_host_a_fresh_party_at_the_final_paused_target() {
    streaming_handoff(false);
}

#[cfg(target_os = "linux")]
#[test]
fn a_streaming_party_stays_on_its_signed_channel_across_handoff() {
    streaming_handoff(true);
}

#[cfg(target_os = "linux")]
fn streaming_handoff(native: bool) {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixStream},
    };
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut footage = vec![0; 1024 * 1024 + 1];
        footage[..7].copy_from_slice(b"footage");
        *footage.last_mut().unwrap() = 42;
        let (chat, wrong) = if native {
            let [first, second] = ["first", "second"].map(|id| {
                a.send(json!({"op":"create_channel","id":id,"name":"Studio"}));
                a.view["created_channel"].as_str().unwrap().to_owned()
            });
            (first, vec![second, GENERAL.into()])
        } else {
            (GENERAL.into(), vec![SAFE.into()])
        };
        let card = Card::offer_in(
            &mut a,
            &alice,
            &root.path().join("café.bin"),
            &footage,
            &chat,
        );
        let media = format!("general:{}:{}", card.event, card.hash);
        let mut b = bob.start(scope);
        b.until(|s| s["watch_available"] == true && card.find(s).is_some());
        a.until(|s| s["watch_available"] == true);
        let host = |target: &str| {
            json!({"op":"host", "chat":target, "media_id":media,
            "title":"Film", "duration_ms":120_000})
        };
        for target in wrong {
            refused(&mut a, host(&target), "not_allowed");
            let mut stream = card.action("stream");
            stream["chat"] = json!(target);
            file(&mut b, stream).unwrap_err();
        }
        for peer in [&a, &b] {
            assert!(
                peer.view["watch_chats"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(chat))
            );
        }
        watch(&mut a, host(&chat));
        let old = a.view["watch"]["session"].clone();
        b.until(|s| s["watch"]["status"] == "preview");
        assert_eq!(b.view["watch"]["chat"], chat);
        card.check(&b, "offered");
        refused(&mut b, json!({"op":"solo"}), "no_session");
        watch(&mut b, json!({"op":"join"}));
        file(&mut b, card.action("stream")).unwrap();
        let token = b.view["file_path"].as_str().unwrap();
        let addr = SocketAddr::from_abstract_name(token.as_bytes()).unwrap();
        let mut player = UnixStream::connect_addr(&addr).unwrap();
        let mut read = |offset: u64| {
            player.write_all(&offset.to_le_bytes()).unwrap();
            player.write_all(&1u32.to_le_bytes()).unwrap();
            let mut byte = [0];
            player.read_exact(&mut byte).unwrap();
            byte[0]
        };
        assert_eq!(read(0), b'f');
        a.until(|s| s["watch"]["member_count"] == 2);
        // Cross both a local and a remote name change. The same socket
        // must fetch an uncached block without rejoining the party.
        let aid = a.view["local_endpoint"].as_str().unwrap().to_owned();
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        a.send(json!({"op":"set_self_name","name":"Host"}));
        b.until(|s| s["network_names"][&aid]["self_name"] == "Host");
        b.send(json!({"op":"set_self_name","name":"Guest"}));
        a.until(|s| s["network_names"][&bid]["self_name"] == "Guest");
        for peer in [&a, &b] {
            assert_eq!(peer.view["watch"]["session"], old);
            assert_eq!(peer.view["watch"]["member_count"], 2);
        }
        assert_eq!(read(1024 * 1024), 42);
        watch(&mut a, json!({"op":"seek","position_ms":43001}));
        watch(&mut a, json!({"op":"set_rate","rate_milli":1500}));
        watch(&mut a, json!({"op":"leave"}));
        b.until(|s| s["watch"]["status"] == "ended");
        let controls = b.view["watch"]["controls"].as_array().unwrap();
        assert!(controls.contains(&json!("solo")) && controls.contains(&json!("rehost")));
        watch(&mut b, json!({"op":"rehost"}));
        let next = b.view["watch"]["session"].clone();
        assert_ne!(next, old);
        assert_eq!(b.view["watch"]["host"], b.view["local_endpoint"]);
        assert_eq!(b.view["watch"]["member_count"], 1);
        assert_eq!(b.view["watch"]["media_id"], media);
        assert_eq!(b.view["watch"]["position_ms"], 43001);
        assert_eq!(b.view["watch"]["rate_milli"], 1500);
        assert_eq!(b.view["watch"]["playing"], false);
        a.until(|s| s["watch"]["session"] == next);
        for peer in [&a, &b] {
            assert_eq!(peer.view["watch"]["chat"], chat);
        }
        assert_eq!(a.view["watch"]["status"], "preview");
        assert_eq!(a.view["watch"]["position_ms"], 43001);
        watch(&mut a, json!({"op":"join"}));
        assert_eq!(a.view["watch"]["can_control"], false);
        assert_eq!(read(1), b'o');
        assert!(!card.blob(&bob).exists());
        watch(&mut b, json!({"op":"escape"}));
        a.until(|s| s["watch"].is_null());
        refused(&mut a, json!({"op":"solo"}), "no_session");
        refused(&mut a, json!({"op":"rehost"}), "no_session");
        b.stop();
        a.stop();
    });
}

#[test]
fn two_guests_can_rehost_and_the_original_host_can_choose_either_invitation() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    join(&alice, &carol, &pin, c);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let bytes = b"Shared footage";
        let card = Card::offer(&mut a, &alice, &root.path().join("café.bin"), bytes);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        for (p, profile) in [(&mut b, &bob), (&mut c, &carol)] {
            p.until(|s| s["watch_available"] == true && card.find(s).is_some());
            card.download(p, profile, bytes);
        }
        watch(
            &mut a,
            json!({"op":"host","chat":GENERAL,
            "media_id":format!("general:{}:{}",card.event,card.hash),
            "title":"Film","duration_ms":120_000}),
        );
        for (p, members) in [(&mut b, 1), (&mut c, 2)] {
            p.until(|s| s["watch"]["status"] == "preview" && s["watch"]["member_count"] == members);
            watch(p, json!({"op":"join"}));
        }
        a.until(|s| s["watch"]["member_count"] == 3);
        watch(&mut a, json!({"op":"seek","position_ms":32100}));
        watch(&mut a, json!({"op":"leave"}));
        for p in [&mut b, &mut c] {
            p.until(|s| s["watch"]["status"] == "ended");
            watch(p, json!({"op":"rehost"}));
        }
        a.until(|s| s["watch"]["invitations_waiting"] == 1);
        let first = a.view["watch"]["host"].clone();
        for i in 0..2 {
            watch(&mut a, json!({"op":"next_invitation"}));
            let preview = &a.view["watch"];
            assert_eq!(preview["host"] == first, i == 1);
            assert_eq!(preview["status"], "preview");
            assert_eq!(preview["member_count"], 1);
            assert_eq!(preview["position_ms"], 32100);
        }
        watch(&mut a, json!({"op":"join"}));
        refused(&mut a, json!({"op":"next_invitation"}), "room_active");
        watch(&mut a, json!({"op":"leave"}));
        watch(&mut a, json!({"op":"next_invitation"}));
        assert_ne!(a.view["watch"]["host"], first);
        a.stop();
        b.stop();
        c.stop();
    });
}

#[test]
fn a_removal_ends_an_active_controllers_visit_before_a_new_playback_target() {
    remove_controller(false);
}

#[test]
fn a_guest_who_learns_a_removal_first_gets_a_fresh_preview() {
    remove_controller(true);
}

fn remove_controller(guest_first: bool) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    // Alice can issue the removal while Bob hosts Carol and Dana.
    let ([alice, first, carol], pin, c) = network(root.path(), &binary);
    let second = Profile {
        dir: root.path().join("second"),
        binary: &binary,
    };
    join(&first, &second, &pin, peer_socket());
    // Alice's only link is to the first invitee. Carol always connects
    // just to Bob, the host. Dana is the other guest.
    let (bob, dana) = if guest_first {
        (second, first)
    } else {
        (first, second)
    };
    join(&bob, &carol, &pin, c);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut d = dana.start(scope);
        a.until(|s| s["network_member_count"] == 4);
        a.stop();
        let card = Card::offer(
            &mut b,
            &bob,
            &root.path().join("café.bin"),
            b"Shared footage",
        );
        let mut c = carol.start(scope);
        let cid = c.view["local_endpoint"].as_str().unwrap().to_owned();
        for guest in [&mut c, &mut d] {
            guest.until(|s| {
                s["watch_available"] == true
                    && s["network_member_count"] == 4
                    && card.find(s).is_some()
            });
        }
        b.until(|s| s["watch_available"] == true);
        watch(
            &mut b,
            json!({"op":"host","chat":GENERAL,
            "media_id":format!("general:{}:{}",card.event,card.hash),
            "title":"Film","duration_ms":120_000}),
        );
        d.until(|s| s["watch"]["status"] == "preview");
        watch(&mut d, json!({"op":"join"}));
        c.until(|s| s["watch"]["member_count"] == 2);
        watch(&mut c, json!({"op":"join"}));
        watch(&mut c, json!({"op":"request"}));
        b.until(|s| s["watch"]["request_count"] == 1);
        watch(&mut b, json!({"op":"grant","member":cid}));
        c.until(|s| s["watch"]["can_control"] == true);
        watch(&mut c, json!({"op":"seek","position_ms":18000}));
        d.until(|s| s["watch"]["position_ms"] == 18000);
        alice.network(&["remove", &cid]);
        let a = alice.start(scope);
        // Even when Bob receives the proof directly, his roster sync can
        // reach Dana before his watch update. Either order must converge.
        d.until(|s| {
            s["watch"]["status"] == "interrupted" || s["watch"]["controller"] == s["watch"]["host"]
        });
        if guest_first {
            assert_eq!(d.view["watch"]["status"], "interrupted");
        }
        if d.view["watch"]["status"] == "interrupted" {
            d.until(|s| s["watch"]["status"] == "preview");
            assert_eq!(d.view["watch"]["member_count"], 1);
            watch(&mut d, json!({"op":"join"}));
        }
        b.until(|s| {
            s["routes"].get(&cid).is_none()
                && s["watch"]["can_control"] == true
                && s["watch"]["revision"] == d.view["watch"]["revision"]
        });
        assert_eq!(b.view["watch"]["member_count"], 2);
        c.check_removed();
        assert!(c.view["watch"].is_null());
        refused(&mut c, json!({"op":"play"}), "not_allowed");
        refused(&mut c, json!({"op":"solo"}), "not_allowed");
        refused(&mut c, json!({"op":"rehost"}), "not_allowed");
        watch(&mut b, json!({"op":"seek","position_ms":27000}));
        d.until(|s| s["watch"]["position_ms"] == 27000);
        assert_eq!(d.view["watch"]["member_count"], 2);
        c.send(json!({"op":"snapshot"}));
        assert!(c.view["watch"].is_null());
        b.stop();
        d.until(|s| s["watch"]["status"] == "interrupted");
        for op in ["solo", "rehost"] {
            assert!(
                !d.view["watch"]["controls"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(op))
            );
            refused(&mut d, json!({"op":op}), "no_session");
        }
        a.stop();
        c.stop();
        d.stop();
    });
}
