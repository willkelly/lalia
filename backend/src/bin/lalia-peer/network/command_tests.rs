use super::*;
use lalia::network_commands::{FILE, open_legacy_repairing as open};
use lalia_core::signed::SigningKey;
use serde_json::json;
use std::fs;

const GENESIS: Id = [2; 32];

fn device() -> seal::Key {
    seal::Key::command_history(&SigningKey::from_bytes(&[1; 32]))
}

#[tokio::test]
async fn only_the_first_requested_reply_opens_history() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut driver = Driver::default();
    assert!(driver.start(1, dir, device(), GENESIS));
    assert!(!driver.start(2, dir, device(), GENESIS));
    let (seq, error, result) = driver.next().await;
    assert_eq!(seq, 1);
    assert!(error.is_none());
    assert!(result.unwrap().history.unwrap().is_empty());
    assert!(!driver.start(3, dir, device(), GENESIS));
    assert!(driver.pending.is_empty());
}

#[tokio::test]
async fn stalled_recall_allows_chat_dm_and_block_then_drains_queued_saves() -> Result<()> {
    use crate::network::{GENERAL_CHAT, ProfileLock, Routes, paused, transport};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("alice");
    let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
    let genesis = directory.genesis();
    let mut routes = Routes::start(a, vec![], genesis, transport::CHAT_GENERATION)?;
    let mut peer = paused::session(&dir, directory.clone())?;
    let target = directory
        .roster
        .stable_account(&directory.local_grant(b.id()).unwrap().account)
        .unwrap();
    let key = || seal::Key::command_history(&peer.key);
    let mut driver = Driver::default();
    let (release, held) = mpsc::channel::<()>();
    let (entered, mut ready) = tokio::sync::mpsc::channel(1);
    assert!(driver.launch(1, &dir, key(), genesis, move || {
        let _ = entered.try_send(());
        let _ = held.recv();
    }));
    assert_eq!(driver.next().await.0, 1);
    let mut input = |value| {
        peer.input(
            &serde_json::to_vec::<Value>(&value).unwrap(),
            &mut routes,
            &mut driver,
        )
    };
    assert!(input(json!({"op":"remember_command","seq":2,"text":"/help"})).is_none());
    ready.recv().await.unwrap();
    assert!(!dir.join(FILE).exists());
    assert!(ProfileLock::acquire(&dir).is_err());
    assert!(input(json!({"op":"remember_command","seq":3,"text":"/me next"})).is_none());
    for (seq, command) in [
        (4, json!({"op":"snapshot","seq":4})),
        (
            5,
            json!({"op":"submit","seq":5,"chat":GENERAL_CHAT,"id":"first","text":"public"}),
        ),
        (
            6,
            json!({"op":"submit","seq":6,"chat":format!("@{}",hex::encode(target)),"id":"second","text":"private"}),
        ),
        (
            7,
            json!({"op":"set_dm_block","seq":7,"account":hex::encode(target),"blocked":true}),
        ),
    ] {
        assert_eq!(input(command), Some((Some(seq), None)));
    }
    let view = peer.snapshot(None, None)?;
    assert!(view.get("command_history").is_none());
    assert_eq!(view["blocked_accounts"], json!([hex::encode(target)]));
    assert_eq!(view["rows"].as_array().unwrap().len(), 2);
    assert!(!dir.join(FILE).exists());
    release.send(())?;
    let (seq, error, loaded) = driver.next().await;
    assert_eq!((seq, error), (2, None));
    assert!(loaded.is_none());
    ready.recv().await.unwrap();
    drop(release);
    // EOF with an outstanding save and no consumer for its receipt.
    drop(driver);
    drop(peer);
    let peer = paused::session(&dir, directory)?;
    let (cache, _) = open(&dir, &seal::Key::command_history(&peer.key), genesis)?;
    assert!(cache.entries().eq([("/help", None), ("/me next", None)]));
    Ok(())
}

#[tokio::test]
async fn recall_limit_counts_in_flight_saves_but_not_the_open() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut driver = Driver::default();
    let (release, held) = mpsc::channel::<()>();
    let (entered, mut started) = tokio::sync::mpsc::channel(1);
    driver.launch(0, tmp.path(), device(), GENESIS, move || {
        let _ = entered.try_send(());
        let _ = held.recv();
    });
    let command = || json!({"text":"/help"});
    driver.remember(1, command())?;
    started.recv().await.unwrap();
    for seq in 2..=1000 {
        driver.remember(seq, command())?;
    }
    assert_eq!(driver.next().await.0, 0);
    assert_eq!(
        driver.remember(1001, command()).unwrap_err().to_string(),
        BUSY
    );
    drop(release);
    assert_eq!(driver.next().await.0, 1);
    driver.remember(1002, json!({"text":"/me saved"}))?;
    drop(driver);
    let (cache, _) = open(tmp.path(), &device(), GENESIS)?;
    assert!(cache.entries().eq([("/help", None), ("/me saved", None)]));
    Ok(())
}

#[tokio::test]
async fn panic_fails_the_active_request_and_does_not_reopen_the_store() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut driver = Driver::default();
    driver.launch(0, tmp.path(), device(), GENESIS, || {
        panic!("injected worker failure")
    });
    assert_eq!(driver.next().await.0, 0);
    driver.remember(1, json!({"text":"/help"}))?;
    let (seq, error, history) = driver.next().await;
    assert_eq!((seq, error), (1, Some(UNAVAILABLE.into())));
    assert!(history.is_none());
    assert!(!driver.start(2, tmp.path(), device(), GENESIS));
    drop(driver);
    assert!(!tmp.path().join(FILE).exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_return_drains_the_worker_under_the_profile_lock() -> Result<()> {
    use crate::network::ProfileLock;
    async fn fail(dir: &Path, proof: mpsc::Sender<bool>) -> Result<()> {
        let _lock = ProfileLock::acquire(dir)?;
        let mut driver = Driver::default();
        let (_release_on_return, held) = mpsc::channel::<()>();
        let path = dir.to_owned();
        driver.launch(0, dir, device(), GENESIS, move || {
            let _ = held.recv();
            proof.send(ProfileLock::acquire(&path).is_err()).unwrap();
        });
        assert_eq!(driver.next().await.0, 0);
        driver.remember(1, json!({"text":"/help"}))?;
        Err("injected driver failure".into())
    }
    let tmp = tempfile::tempdir()?;
    let (proof, checked) = mpsc::channel();
    assert_eq!(
        fail(tmp.path(), proof).await.unwrap_err().to_string(),
        "injected driver failure"
    );
    assert!(checked.try_recv()?);
    let _lock = ProfileLock::acquire(tmp.path())?;
    assert!(
        open(tmp.path(), &device(), GENESIS)?
            .0
            .entries()
            .eq([("/help", None)])
    );
    Ok(())
}

#[tokio::test]
async fn failed_worker_settles_every_accepted_sequence_once_without_overwriting() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut driver = Driver::default();
    let (release, held) = mpsc::channel::<()>();
    driver.launch(1, dir, device(), GENESIS, move || {
        let _ = held.recv();
    });
    assert_eq!(driver.next().await.0, 1);
    fs::write(dir.join(FILE), b"foreign")?;
    let command = || json!({"text":"/me private"});
    driver.remember(2, command())?;
    driver.remember(3, command())?;
    drop(release);
    for expected in [2, 3] {
        let (seq, error, history) = driver.next().await;
        assert_eq!(seq, expected);
        assert_eq!(error.as_deref(), Some(UNAVAILABLE));
        assert!(history.is_none());
    }
    assert!(driver.pending.is_empty());
    assert!(driver.remember(4, command()).is_err());
    assert_eq!(fs::read(dir.join(FILE))?, b"foreign");
    Ok(())
}
