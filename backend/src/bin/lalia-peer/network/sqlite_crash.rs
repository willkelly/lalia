//! Kill a real writer while it holds the SQLite transaction, then just
//! after FULL commit, before the independent witness rename.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::ExitStatusExt,
    process::{Command, Stdio},
};

const CHILD: &str = "LALIA_TEST_SQLITE_INTERRUPT";
const READY: &str = "packet boundary";

fn stop() -> ! {
    writeln!(io::stdout().lock(), "\n{READY}").unwrap();
    // The parent owns the pipe and the child PID. EOF also releases the
    // child if the parent fails before sending SIGKILL.
    let _ = io::stdin().read_exact(&mut [0]);
    panic!("parent disconnected before kill");
}

fn post(chat: &str, id: &str) -> Value {
    if chat == "notes" {
        return json!({"op":"edit","chat":GENERAL_CHAT,"id":"notes",
            "base": u64::from(id != "first"), "text":id,"edit_token":id});
    }
    json!({"op":"submit","chat":chat,"id":id,"text":id,"reply":null,"ts":null})
}

fn note_state(peer: &mut Session<'_>) -> Result<(Vec<u8>, usize)> {
    let Store::Sqlite(db) = peer.history.log.writer()? else {
        panic!("expected a selected writer");
    };
    let copy = db.note_copy("notes")?.unwrap();
    let receipts = peer
        .history
        .extensions
        .iter()
        .filter(|wire| wire.first() == Some(&lalia::network_log::tag::LOCAL_EDIT))
        .count();
    Ok((copy, receipts))
}

#[test]
fn kill_at_commit() -> Result<()> {
    if let Some(path) = std::env::var_os(CHILD) {
        let path = Path::new(&path);
        let local = existing_identity(path)?.public();
        let (directory, _) = Directory::load(path, local)?;
        let mut peer = session(path, Arc::new(directory))?;
        let Store::Sqlite(db) = peer.history.log.writer()? else {
            panic!("expected a selected writer");
        };
        db.interrupt_packet(std::env::var("COMMITTED")? == "true", stop);
        peer.apply(post(&std::env::var("CHAT")?, "interrupted"))?;
        panic!("missed the packet boundary");
    }
    for chat in [SAFE_CHAT, GENERAL_CHAT, "notes"] {
        for committed in [false, true] {
            let tmp = tempfile::tempdir()?;
            let path = &tmp.path().join("member");
            configure(path, &["create".into(), "127.0.0.1:4511".into()])?;
            configure(path, &["use-sqlite".into()])?;
            let local = existing_identity(path)?.public();
            let (directory, _) = Directory::load(path, local)?;
            let open = || session(path, Arc::new(directory.clone()));
            open()?.apply(post(chat, "first"))?;
            let before = if chat == "notes" {
                Some(note_state(&mut open()?)?)
            } else {
                None
            };
            let mut child = Command::new(std::env::current_exe()?)
                .args(["--exact", "network::paused::sqlite_crash::kill_at_commit"])
                .env(CHILD, path)
                .env("CHAT", chat)
                .env("COMMITTED", committed.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let output = BufReader::new(child.stdout.take().unwrap());
            let reached = output
                .lines()
                .any(|line| line.as_deref().is_ok_and(|s| s == READY));
            if reached {
                child.kill()?;
            }
            let status = child.wait()?;
            assert!(reached && status.signal() == Some(9), "{status}");

            let mut peer = open()?;
            if let Some((original, count)) = before {
                // The copy and receipt commit together, before General's
                // signing checkpoint. Neither can authorize a post alone.
                let (copy, receipts) = note_state(&mut peer)?;
                assert_eq!(copy != original, committed);
                assert_eq!(receipts, count + usize::from(committed));
                let view = peer.snapshot(None, None)?;
                assert_eq!(view["docs"][0]["text"], "first");
                assert_eq!(view["docs"][0]["last_edit"], "first");
                assert!(view["docs"][0]["recovery_text"].is_null());
            }
            peer.apply(post(chat, "next"))?;
            drop(peer);
            let mut peer = open()?;
            let snapshot = peer.snapshot(None, None)?;
            if chat == "notes" {
                assert_eq!(snapshot["docs"][0]["text"], "next");
                assert_eq!(snapshot["docs"][0]["last_edit"], "next");
                assert_eq!(snapshot["docs"][0]["revision"], 2);
                continue;
            }
            let rows = snapshot["rows"].as_array().unwrap();
            for text in ["first", "interrupted", "next"] {
                // Safe retains only a signed header before commit;
                // General has the complete encrypted checkpoint.
                let kept = text != "interrupted" || committed || chat == GENERAL_CHAT;
                assert_eq!(
                    rows.iter().filter(|r| r["text"] == text).count(),
                    usize::from(kept)
                );
            }
            let next = rows.iter().find(|r| r["text"] == "next").unwrap();
            let mut id = [0; 32];
            hex::decode_to_slice(next["event_id"].as_str().unwrap(), &mut id)?;
            if chat == SAFE_CHAT {
                let device = directory.local_grant(local).unwrap().device;
                let anchor = peer
                    .history
                    .channel
                    .signing_anchor(device)
                    .unwrap()
                    .unwrap();
                assert_eq!((anchor.sequence, anchor.id), (3, id));
            } else {
                assert_eq!(
                    peer.general.as_ref().unwrap().channel.sequence(&id),
                    Some(3)
                );
            }
        }
    }
    Ok(())
}
