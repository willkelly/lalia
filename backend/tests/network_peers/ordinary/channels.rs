//! Public channels share General's writer but have separate timelines.
use super::{GENERAL, Peer, check_chats, current_peer, history, pair, refused_offline, submit};
use serde_json::json;
use std::{fs, thread};

#[track_caller]
pub(super) fn name<'a>(peer: &'a Peer, id: &str) -> &'a str {
    let chat = peer.view["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap();
    assert_eq!(chat["kind"], "channel");
    assert_eq!(chat["encrypted"], true);
    chat["name"].as_str().unwrap()
}

#[track_caller]
pub(super) fn create(peer: &mut Peer, id: &str, title: &str) -> String {
    peer.send(json!({"op":"create_channel","id":id,"name":title}));
    let chat = peer.view["created_channel"].as_str().unwrap();
    let event = chat.strip_prefix("#native-").unwrap();
    assert_eq!(event.len(), 64);
    assert_eq!(hex::encode(hex::decode(event).unwrap()), event);
    assert!(name(peer, chat).starts_with(&format!("#{title}")));
    chat.to_owned()
}

#[cfg(target_os = "linux")]
#[test]
fn advancing_each_display_writes_nothing_until_close() {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags as Watch};
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, _], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut peer = alice.start(scope);
        let garden = create(&mut peer, "garden", "Garden");
        let mut posts = Vec::new();
        for chat in [GENERAL, super::SAFE, &garden] {
            for _ in 0..6 {
                let id = format!("p{}", posts.len());
                posts.push(submit(&mut peer, chat, &id, "Next"));
            }
        }
        let watch = || {
            let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
            inotify::add_watch(
                &fd,
                &alice.dir,
                Watch::MODIFY | Watch::CREATE | Watch::DELETE | Watch::MOVED_TO,
            )
            .unwrap();
            move || rustix::io::ioctl_fionread(&fd).unwrap() != 0
        };
        for pass in 0..2 {
            let changed = watch();
            for group in posts.as_chunks::<6>().0 {
                for post in &group[pass * 3..pass * 3 + 3] {
                    assert_ne!(post.row(&peer.view).unwrap()["already_displayed"], true);
                    peer.send(json!({"op":"displayed","chat":post.chat,"event_id":post.event}));
                    assert_eq!(post.row(&peer.view).unwrap()["already_displayed"], true);
                    assert!(!changed(), "profile modified on display of {}", post.chat);
                }
            }
            peer.stop();
            assert!(changed());
            for name in [
                "network.display",
                "network.general.display",
                "network.channels.display",
            ] {
                let size = fs::metadata(alice.dir.join(name)).unwrap().len();
                assert!(size <= 128, "{name} grew to {size} bytes");
            }
            peer = alice.start(scope);
            for (i, post) in posts.iter().enumerate() {
                let row = post.row(&peer.view).unwrap();
                assert_eq!(row["already_displayed"] == true, i % 6 < (pass + 1) * 3);
                assert_ne!(row["late"], true);
            }
        }
        let changed = watch();
        peer.stop();
        assert!(!changed(), "unchanged bookmarks were rewritten");
    });
}

#[test]
fn closing_the_output_pipe_does_not_lose_the_last_display() {
    use std::{io::Write, process::Stdio};
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, _], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut peer = alice.start(scope);
        let post = submit(&mut peer, GENERAL, "last", "Last one");
        peer.stop();

        let mut child = alice
            .command()
            .env("LALIA_RELAY", "direct")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let display = json!({"op":"displayed","chat":GENERAL,"event_id":post.event,"seq":1});
        writeln!(child.stdin.take().unwrap(), "{display}").unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success(), "lost the pipe error");

        let reopened = alice.start(scope);
        assert_eq!(post.row(&reopened.view).unwrap()["already_displayed"], true);
        reopened.stop();
    });
}

#[test]
fn same_named_channels_keep_separate_timelines_across_restart_and_sync() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let first = create(&mut a, "one", "Garden");
        assert_eq!(name(&a, &first), "#Garden");
        let flowers = submit(&mut a, &first, "flowers", "Plant the tulips");
        let general = submit(&mut a, GENERAL, "meeting", "Meet at noon");
        let second = create(&mut a, "two", "Garden");
        assert_ne!(first, second);
        let labels = [&first, &second].map(|id| name(&a, id).to_owned());
        assert_ne!(labels[0], labels[1]);
        let trees = submit(&mut a, &second, "trees", "Prune the pears");
        let posts = [&flowers, &general, &trees];
        history(&a, &[], &posts);

        // Both earlier messages are in the same signed log, but neither was painted.
        a.send(json!({"op":"displayed","chat":second,"event_id":trees.event}));
        a.stop();

        let mut a = alice.start(scope);
        history(&a, &[], &posts);
        for post in posts {
            let row = post.row(&a.view).unwrap();
            assert_eq!(row["already_displayed"] == true, post.event == trees.event);
            assert_ne!(row["late"], true);
        }
        assert_eq!(create(&mut a, "one", "Garden"), first);
        assert_eq!(create(&mut a, "two", "Garden"), second);
        assert_eq!(
            submit(&mut a, &second, &trees.id, trees.text).event,
            trees.event
        );
        a.send(json!({"op":"retry","chat":second,"id":trees.id}));
        refused_offline(
            &mut a,
            json!({"op":"create_channel","id":"two","name":"Orchard"}),
        );
        refused_offline(
            &mut a,
            json!({"op":"submit","chat":second,"id":trees.id,"text":"Changed text"}),
        );
        for (chat, post) in [
            (first.as_str(), &trees),
            (GENERAL, &trees),
            (second.as_str(), &general),
        ] {
            for command in [
                json!({"op":"displayed","chat":chat,"event_id":post.event}),
                json!({"op":"retry","chat":chat,"id":post.id}),
                json!({"op":"submit","chat":chat,"id":post.id,"text":post.text}),
            ] {
                refused_offline(&mut a, command);
            }
        }

        let mut b = bob.start(scope);
        for post in posts {
            post.delivered(&mut b);
            post.delivered(&mut a);
            assert_ne!(post.row(&b.view).unwrap()["already_displayed"], true);
        }
        for peer in [&a, &b] {
            check_chats(peer);
            assert_eq!(peer.view["chats"].as_array().unwrap().len(), 4);
            assert_eq!([&first, &second].map(|id| name(peer, id)), labels);
            history(peer, &posts, &[]);
        }
        a.stop();
        b.stop();
    });
}

#[test]
fn a_missing_creation_grant_blocks_new_posts_and_retries_until_repaired() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let chat = create(&mut a, "one", "Garden");
        let first = submit(&mut a, &chat, "first", "Ready");
        a.stop();
        let path = super::only_grant(&alice);
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let mut a = alice.start(scope);
        assert_eq!(name(&a, &chat), "#Garden");
        for command in [
            json!({"op":"create_channel","id":"one","name":"Garden"}),
            json!({"op":"submit","chat":chat,"id":"second","text":"Not yet"}),
            json!({"op":"retry","chat":chat,"id":"first"}),
        ] {
            assert!(refused_offline(&mut a, command).contains("sender grant"));
        }
        history(&a, &[], &[&first]);
        a.stop();
        fs::write(&path, saved).unwrap();
        let mut a = alice.start(scope);
        assert_eq!(create(&mut a, "one", "Garden"), chat);
        let second = submit(&mut a, &chat, "second", "Now");
        let mut b = bob.start(scope);
        for post in [&first, &second] {
            post.delivered(&mut b);
        }
        history(&b, &[&first, &second], &[]);
        a.stop();
        b.stop();
    });
}

#[test]
fn a_paused_writer_can_read_public_channels_without_advertising_creation() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let chat = create(&mut a, "one", "Garden");
        let post = submit(&mut a, &chat, "first", "Ready");
        let mut b = bob.start(scope);
        post.delivered(&mut b);
        a.stop();
        b.stop();
        fs::remove_file(bob.dir.join("network.general.stream")).unwrap();
        let mut b = bob.start(scope);
        assert_eq!(b.view["native_channels"], false);
        assert_eq!(name(&b, &chat), "#Garden");
        history(&b, &[&post], &[]);
        refused_offline(
            &mut b,
            json!({"op":"create_channel","id":"another","name":"More"}),
        );
        refused_offline(
            &mut b,
            json!({"op":"submit","chat":chat,"id":"no","text":"Paused"}),
        );
        submit(&mut b, super::SAFE, "ok", "Separate writer");
        b.stop();
    });
}

#[test]
fn invalid_channel_commands_never_publish_to_general() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, _], _) = pair(root.path(), &binary);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        for title in ["#Garden", "General", "Ｇeneral", "safe-mode", " Garden", ""] {
            refused_offline(
                &mut a,
                json!({"op":"create_channel","id":"one","name":title}),
            );
        }
        refused_offline(
            &mut a,
            json!({"op":"create_channel","id":"one","name":"Garden","chat":GENERAL}),
        );
        let chat = create(&mut a, "one", "Garden");
        let second = create(&mut a, "two", "Ｇarden");
        assert!(name(&a, &chat).starts_with("#Garden ("));
        assert!(name(&a, &second).starts_with("#Ｇarden ("));
        let entry = a.view["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == second)
            .unwrap();
        assert_eq!(entry["search_key"], name(&a, &second).replace('Ｇ', "g"));
        assert_eq!(entry["creation_key"], "garden");
        let post = submit(&mut a, &chat, "post", "Channel text");
        let source = root.path().join("seeds.txt");
        fs::write(&source, "Seeds").unwrap();
        for target in [
            "#Garden".to_owned(),
            format!("#native-{}", "ab".repeat(32)),
            format!("#native-{}", post.event),
            format!("{chat}0"),
            chat.to_ascii_uppercase(),
        ] {
            refused_offline(
                &mut a,
                json!({"op":"submit","chat":target,"id":"unknown","text":"Lost"}),
            );
            refused_offline(
                &mut a,
                json!({"op":"file","action":{"op":"offer","chat":target,"id":"file","path":source}}),
            );
        }
        for command in [
            json!({"op":"submit","chat":chat,"id":"extra","text":"Lost","unexpected":true}),
            json!({"op":"submit","chat":GENERAL,"id":"extra","text":"Lost","scope":chat}),
            json!({"op":"displayed","chat":chat,"event_id":post.event,"unexpected":true}),
            json!({"op":"retry","chat":chat,"id":post.id,"unexpected":true}),
            json!({"op":"submit","chat":chat,"id":"reply","text":"Lost","reply":post.event}),
            json!({"op":"submit","chat":GENERAL,"id":"reply","text":"Lost","reply":post.event}),
            json!({"op":"react","chat":chat,"msg":post.event,"emoji":"👍","want":true,"opid":"vote"}),
            json!({"op":"react","chat":GENERAL,"msg":post.event,"emoji":"👍","want":true,"opid":"vote"}),
        ] {
            refused_offline(&mut a, command);
        }
        a.send(json!({"op":"snapshot"}));
        assert_eq!(a.view["chats"].as_array().unwrap().len(), 4);
        assert_eq!(a.view["files"], json!([]));
        history(&a, &[], &[&post]);
        a.stop();
    });
}
