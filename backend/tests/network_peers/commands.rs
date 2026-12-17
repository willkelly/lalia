use super::*;

fn reject(peer: &mut Peer, mut command: Value) {
    peer.seq += 1;
    command["seq"] = peer.seq.into();
    writeln!(peer.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    loop {
        let line = peer.updates.recv().unwrap();
        assert!(!line.contains("private"));
        let view: Value = serde_json::from_str(&line).unwrap();
        assert!(view.get("command_history").is_none());
        if !view["seq"].is_null() {
            assert_eq!(view["seq"], peer.seq);
            assert!(view["error"].is_string());
            break;
        }
    }
}

#[test]
fn command_history_only_on_first_requested_view_after_restart() {
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [alice] = chain(root.path(), &binary, ["Alice"]);
    let path = alice.dir.join("network.commands");
    thread::scope(|scope| {
        let mut command = alice.command();
        command.env("LALIA_RELAY", "direct");
        let mut peer = Peer::spawn(scope, command);
        reject(&mut peer, json!({"op":"snapshot","discord_channels":false}));
        peer.send(json!({"op":"snapshot"}));
        assert_eq!(peer.view["command_history"], json!([]));
        let remember = |text: &str| json!({"op":"remember_command","text":text});
        for text in ["private", "//private", "/me\nprivate"] {
            reject(&mut peer, remember(text));
        }
        reject(
            &mut peer,
            remember(&format!("/me private{}", "é".repeat(16 * 1024))),
        );
        let text = format!("/msg Sam private{}", "x".repeat(16 * 1024));
        let a = format!("@{}", "a".repeat(64));
        let b = format!("@{}", "b".repeat(64));
        for target in [&a, &a, &b] {
            peer.send(json!({"op":"remember_command","text":text,"target":target}));
            assert!(!peer.view.to_string().contains("private"));
            assert!(peer.view.get("command_history").is_none());
        }
        peer.send(json!({"op":"remember_command","text":"/help","target":null,"future":true}));
        peer.send(json!({"op":"snapshot"}));
        assert!(peer.view.get("command_history").is_none());
        peer.stop();

        let sealed = fs::read(&path).unwrap();
        assert!(!sealed.windows(7).any(|w| w == b"private"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        let mut peer = alice.start(scope);
        assert_eq!(
            peer.view["command_history"],
            json!([[text, a], [text, b], ["/help", null]])
        );
        peer.send(json!({"op":"snapshot"}));
        assert!(peer.view.get("command_history").is_none());
        peer.stop();

        fs::write(&path, b"unsupported").unwrap();
        let mut peer = alice.start(scope);
        assert_eq!(peer.view["command_history"], json!([]));
        assert!(peer.view["network_warning"].is_string());
        peer.send(remember("/me private"));
        peer.stop();
        let peer = alice.start(scope);
        assert_eq!(peer.view["command_history"], json!([["/me private", null]]));
        peer.stop();
        assert_eq!(
            fs::read(alice.dir.join("network.commands.unreadable")).unwrap(),
            b"unsupported"
        );
    });
}
