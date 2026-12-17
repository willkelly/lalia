//! Put a verified control between a request and its in-flight post.
use super::configure_fixture as configure;
use super::*;
use hegel::{TestCase, generators as gs};
use serde_json::json;

#[path = "../../../../tests/network_peers/controls/founder.rs"]
pub(super) mod founder;

#[cfg(all(target_os = "linux", feature = "storage-trial"))]
#[path = "sqlite_crash.rs"]
mod sqlite_crash;

#[cfg(target_os = "linux")]
pub(super) fn snapshot(
    dir: &Path,
) -> io::Result<BTreeMap<std::path::PathBuf, (u64, blake3::Hash)>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else {
                assert!(kind.is_file());
                let bytes = fs::read(entry.path())?;
                files.insert(
                    entry.path(),
                    (entry.metadata()?.len(), blake3::hash(&bytes)),
                );
            }
        }
    }
    Ok(files)
}

pub(super) fn session(dir: &Path, directory: Arc<Directory>) -> Result<Session<'_>> {
    let local = existing_identity(dir)?.public();
    let key = SigningKey::from_bytes(&fs::read(dir.join("network.device"))?.try_into().unwrap());
    let log = directory.journal(ProfileLock::acquire(dir)?, local, &key)?;
    let mut history = History::open(&directory, log, local)?;
    let general = general::Chat::open(dir, &directory, &mut history, &key)?;
    let mut session = Session {
        dir,
        #[cfg(target_os = "linux")]
        copies: copies::open(&history, &key),
        labels: Some(Labels::load(dir, &directory.roster)?),
        direct: direct::Messages::open(dir, &directory, &mut history, &key),
        directory,
        relay: Relay::default(),
        changed: watch::Sender::default(),
        notices: Notices::default(),
        replacement: None,
        key,
        local,
        history,
        general: Some(general),
        notes: general::Notes::default(),
        calendar: general::Calendar::default(),
        parties: party::Parties::default(),
        #[cfg(target_os = "linux")]
        runner: runner::Launch::default(),
        #[cfg(target_os = "linux")]
        calls: voice::Calls::default(),
        files: None,
        links: BTreeMap::new(),
        warning: None,
        rejected_during_pause: false,
        status: BTreeMap::new(),
        view: View::default(),
    };
    session.restore_local();
    Ok(session)
}

#[hegel::test(test_cases = 24, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn a_repaired_path_does_not_reopen_a_suspended_writer(tc: TestCase) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    configure(dir, &["create".into(), "127.0.0.1:4511".into()]).unwrap();
    let local = existing_identity(dir).unwrap().public();
    let open = || {
        let (directory, _) = Directory::load(dir, local).unwrap();
        session(dir, Arc::new(directory)).unwrap()
    };
    let mut holder = open();
    let rename = json!({"op":"set_self_name","seq":1,"name":"New"});
    let post = |chat, id| json!({"op":"submit","chat":chat,"id":id,"text":"hello"});
    let first = tc.draw(gs::integers::<u8>().max_value(2));
    let (target, command) = match first {
        0 => ("network.json", rename.clone()),
        1 => ("network.journal", post(GENERAL_CHAT, "first")),
        _ => ("network.journal", post(SAFE_CHAT, "first")),
    };
    let path = dir.join(target);
    let saved = dir.join("original");
    if path.exists() {
        fs::rename(&path, &saved).unwrap();
    }
    fs::create_dir(&path).unwrap();
    let error = holder.apply(command).unwrap_err();
    assert!(
        error.is::<io::Error>() || error.is::<tempfile::PersistError>(),
        "{error}"
    );
    fs::remove_dir(&path).unwrap();
    if saved.exists() {
        fs::rename(&saved, &path).unwrap();
    }
    let disk = || {
        [
            "network.json",
            "network.head",
            "network.journal",
            "network.stream",
            "network.general.stream",
        ]
        .map(|name| fs::read(dir.join(name)).ok())
    };
    let before = disk();
    // A suspended session has no writer to hand out, even below the UI
    // command guard. In particular it cannot repair itself by compacting.
    for _ in 0..12 {
        match tc.draw(gs::integers::<u8>().max_value(6)) {
            0 => assert!(holder.refresh_history().is_err()),
            1 => assert!(holder.history.compact().is_err()),
            2 => holder.restore_local(),
            3 => holder.apply(json!({"op":"snapshot"})).unwrap(),
            n => {
                let command = match n {
                    4 => rename.clone(),
                    5 => post(SAFE_CHAT, "later"),
                    _ => post(GENERAL_CHAT, "later"),
                };
                assert_eq!(holder.apply(command).unwrap_err().to_string(), STORAGE);
            }
        }
        assert_eq!(holder.read_only(), Some(STORAGE));
        assert!(holder.history.log.writer().is_err());
        assert!(disk() == before);
    }
    drop(holder);
    let mut recovered = open();
    recovered.apply(post(GENERAL_CHAT, "after")).unwrap();
}

#[tokio::test]
async fn a_failed_append_fences_queued_live_and_retired_routes() -> Result<()> {
    use network_routes::Event as Route;
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, b, directory, _) = profiles(tmp.path()).await?;
    let mut holder = session(&alice, directory.clone())?;
    let mut routes = Routes::start(
        a.clone(),
        vec![b.addr()],
        directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let mut peer = Routes::start(
        b.clone(),
        vec![a.addr()],
        directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let (event, remote) = tokio::join!(routes.next(), peer.next());
    assert!(matches!(remote, Some(Route::Online { .. })));
    let Some(online @ Route::Online { .. }) = holder.admit_route(event.unwrap()) else {
        panic!("expected live link");
    };
    let retired = Route::Removed {
        endpoint: b.id(),
        route: routes.retire(b.id()).unwrap(),
    };
    let retired = holder.admit_route(retired).unwrap();
    let journal = alice.join("network.journal");
    let saved = tmp.path().join("saved");
    fs::rename(&journal, &saved)?;
    fs::create_dir(&journal)?;
    let post = json!({"op":"submit","chat":GENERAL_CHAT,"id":"one","text":"hello","seq":1});
    let answer = holder.command(&serde_json::to_vec(&post)?, &mut routes);
    assert_eq!(answer, (Some(1), Some(STORAGE.into())));
    fs::remove_dir(journal)?;
    fs::rename(saved, alice.join("network.journal"))?;
    assert!(holder.admit_route(online).is_none());
    assert!(holder.admit_route(retired).is_none());
    assert!(
        holder
            .admit_route(Route::Offline { endpoint: b.id() })
            .is_some()
    );
    Ok(())
}

pub(super) async fn endpoint(dir: &Path) -> Result<iroh::Endpoint> {
    Ok(Relay::default()
        .builder(None, None)?
        .secret_key(existing_identity(dir)?)
        .alpns(network_routes::alpns())
        .bind()
        .await?)
}

pub(super) async fn connect(
    session: &mut Session<'_>,
    local: &iroh::Endpoint,
    remote: &iroh::Endpoint,
    tx: mpsc::Sender<Event>,
) -> Result<Routes> {
    let mut routes = Routes::start(
        local.clone(),
        vec![remote.addr()],
        session.directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let Some(network_routes::Event::Online {
        connection,
        text_generation: None,
        ..
    }) = routes.next().await
    else {
        panic!("expected a full link");
    };
    tokio::spawn(session.open_link(connection, false, oneshot::channel().0, tx));
    Ok(routes)
}

pub(super) async fn profiles(
    tmp: &Path,
) -> Result<(
    iroh::Endpoint,
    iroh::Endpoint,
    Arc<Directory>,
    Arc<Directory>,
)> {
    let alice = tmp.join("alice");
    let bob = tmp.join("bob");
    let pin = tmp.join("pin");
    configure(&alice, &["create".into(), "127.0.0.1:4511".into()])?;
    let a = endpoint(&alice).await?;
    let (initial, _) = Directory::load(&alice, a.id())?;
    fs::write(&pin, serde_json::to_vec(&initial.roster.pin())?)?;
    configure(
        &bob,
        &["request".into(), "127.0.0.1:4512".into(), pin.into()],
    )?;
    configure(
        &alice,
        &["invite".into(), bob.join("network.request").into()],
    )?;
    let b = endpoint(&bob).await?;
    let (directory, _) = Directory::load(&alice, a.id())?;
    let paused = pause(&alice, &directory)?;
    Ok((a, b, Arc::new(directory), Arc::new(paused)))
}

pub(super) fn pause(dir: &Path, directory: &Directory) -> Result<Directory> {
    let (_, change) = founder::change(dir, &directory.roster, true);
    let proof = serde_json::to_vec(&json!({"Change": change}))?;
    let paused = directory.merge(&hex::encode(proof)).map_err(invalid)?;
    assert!(paused.roster.requires_update());
    Ok(paused)
}

#[tokio::test]
async fn names_are_verified_on_delivery_and_persisted_before_acceptance() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let bob = tmp.path().join("bob");
    let (a, b, directory, paused) = profiles(tmp.path()).await?;
    let mut sender = session(&alice, directory.clone())?;
    let mut reader = session(&bob, directory.clone())?;
    let (tx, _rx) = mpsc::channel(32);
    let (_sending, mut receiving) = tokio::try_join!(
        connect(&mut sender, &a, &b, tx.clone()),
        connect(&mut reader, &b, &a, tx)
    )?;
    let revision = directory.local_grant(a.id()).unwrap().account;
    let names = directory.with_self_name(&alice, a.id(), &sender.key, "Seen")?;
    let wire = names.get(&directory.roster, &revision).unwrap().wire();
    let source = lalia::network_sync::Source {
        endpoint: a.id(),
        connection: reader.links[&a.id()].connection.stable_id(),
    };
    let mut deliver = |reader: &mut Session<'_>, bytes| -> Result<_> {
        let (answer, mut reply) = oneshot::channel();
        let event = Event {
            source,
            action: Action::Name(revision, bytes, answer),
        };
        let changed = reader.sync(event, &mut receiving)?;
        Ok((changed, reply.try_recv()?))
    };
    reader.directory = paused;
    assert!(matches!(
        deliver(&mut reader, wire.to_vec())?,
        (false, Ack::Deferred { .. })
    ));
    reader.directory = directory;
    let mut damaged = wire.to_vec();
    damaged[0] ^= 1;
    assert!(matches!(
        deliver(&mut reader, damaged)?,
        (false, Ack::Rejected { .. })
    ));
    assert_eq!(reader.directory.names, CurrentNames::default());
    assert_eq!(deliver(&mut reader, wire.to_vec())?, (true, Ack::ACCEPTED));
    assert_eq!(Directory::load(&bob, b.id())?.0.names, names);
    assert_eq!(deliver(&mut reader, wire.to_vec())?, (false, Ack::ACCEPTED));
    // A failed profile replacement must neither acknowledge nor publish.
    sender.publish_names(names.clone())?;
    let newer = sender
        .directory
        .with_self_name(&alice, a.id(), &sender.key, "Not saved")?;
    let wire = newer
        .get(&reader.directory.roster, &revision)
        .unwrap()
        .wire()
        .to_vec();
    let path = bob.join("network.json");
    let saved = tmp.path().join("saved");
    fs::rename(&path, &saved)?;
    fs::create_dir(&path)?;
    let (answer, mut reply) = oneshot::channel();
    let event = Event {
        source,
        action: Action::Name(revision, wire, answer),
    };
    assert!(reader.sync(event, &mut receiving).is_err());
    assert!(matches!(
        reply.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(reader.directory.names, names);
    assert!(reader.history.log.failure().is_some());
    fs::remove_dir(&path)?;
    fs::rename(saved, path)?;
    assert_eq!(Directory::load(&bob, b.id())?.0.names, names);
    Ok(())
}

async fn crossing(chat: &str) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let bob = tmp.path().join("bob");
    let (a, b, compatible, paused) = profiles(tmp.path()).await?;
    let mut sender = session(&alice, compatible.clone())?;
    let mut reader = session(&bob, compatible.clone())?;
    sender.apply(json!({"op":"submit","chat":chat,"id":"first","text":"crossing"}))?;
    let original = sender.snapshot(None, None)?["rows"][0].clone();
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        connect(&mut sender, &a, &b, tx.clone()),
        connect(&mut reader, &b, &a, tx)
    )?;

    // First an in-flight post, then an inventory offered after the pause.
    for (id, text) in [("first", "crossing"), ("second", "after")] {
        if id == "second" {
            sender.apply(json!({"op":"submit","chat":chat,"id":id,"text":text}))?;
        }
        let mut received = false;
        loop {
            let event = rx.recv().await.expect("original link closed");
            if event.source.endpoint == sender.local {
                let post = matches!(event.action, Action::ChatReceive(..) | Action::Receive(..));
                if post {
                    assert!(!received);
                    received = true;
                    if id == "first" {
                        reader.directory = paused.clone();
                    }
                }
                let changed = reader.sync(event, &mut receiving)?;
                if post {
                    assert!(changed);
                }
                continue;
            }
            let receipt = match &event.action {
                Action::ChatResult(_, ack) | Action::Result(_, _, ack) => {
                    assert!(received);
                    assert_eq!(*ack, Ack::ACCEPTED);
                    true
                }
                _ => false,
            };
            let changed = sender.sync(event, &mut sending)?;
            if receipt {
                assert!(changed);
                break;
            }
        }
        let snapshot = reader.snapshot(None, None)?;
        assert_eq!(snapshot["network_receive_only"], true);
        assert_eq!(snapshot["network_safe_send"], true);
        assert_eq!(snapshot["network_read_only"], UPDATE);
        assert_eq!(snapshot["watch_chats"], json!([]));
        assert_eq!(snapshot["watch_available"], false);
        assert!(snapshot["watch"].is_null());
        let (_, error) = reader.watch_command(Some(42), json!({"action":{"op":"join"}}));
        assert_eq!(error.as_deref(), Some("not_allowed"));
        let last = snapshot["rows"].as_array().unwrap().last().unwrap();
        assert_eq!(last["text"], text);
        assert_eq!(last["status"], "received");
        assert_eq!(
            sender.snapshot(None, None)?["rows"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["status"],
            "sent"
        );
    }
    assert!(
        reader
            .apply(json!({"op":"submit","chat":GENERAL_CHAT,"id":"mine","text":"draft"}))
            .is_err()
    );
    let source = lalia::network_sync::Source {
        endpoint: sender.local,
        connection: reader.links[&sender.local].connection.stable_id(),
    };
    let (answer, page) = oneshot::channel();
    reader.sync(
        Event {
            source,
            action: Action::Page {
                after: 0,
                through: u64::MAX,
                answer,
            },
        },
        &mut receiving,
    )?;
    assert_eq!(page.await?.is_empty(), chat != SAFE_CHAT);
    let (answer, page) = oneshot::channel();
    reader.sync(
        Event {
            source,
            action: Action::ChatPage {
                after: 0,
                through: u64::MAX,
                answer,
            },
        },
        &mut receiving,
    )?;
    assert!(page.await?.is_empty());
    let first: Id = hex::decode(original["event_id"].as_str().unwrap())?
        .try_into()
        .unwrap();
    let (answer, packet) = oneshot::channel();
    reader.sync(
        Event {
            source,
            action: Action::Read(first, answer),
        },
        &mut receiving,
    )?;
    assert_eq!(packet.await?.is_some(), chat == SAFE_CHAT);
    let snapshot = reader.snapshot(None, None)?;
    assert_eq!(snapshot["rows"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["rows"][0]["event_id"], original["event_id"]);
    // A refusal of the same post concerns neither its courier nor its
    // author once another member has acknowledged it.
    sender.directory = paused.clone();
    for (peer, remote, routes) in [
        (&mut reader, a.id(), &mut receiving),
        (&mut sender, b.id(), &mut sending),
    ] {
        let source = lalia::network_sync::Source {
            endpoint: remote,
            connection: peer.links[&remote].connection.stable_id(),
        };
        let refused = Ack::Rejected {
            reason: "untrusted error".into(),
        };
        let action = if chat == GENERAL_CHAT {
            Action::ChatResult(first, refused)
        } else {
            Action::Result(
                first,
                peer.history.channel.packet(&first).unwrap().clone(),
                refused,
            )
        };
        assert!(!peer.sync(Event { source, action }, routes)?);
        assert_eq!(peer.snapshot(None, None)?["network_warning"], UPDATE);
    }
    reader.apply(json!({"op":"displayed","chat":chat,"event_id":original["event_id"]}))?;
    let displayed = reader.snapshot(None, None)?;
    assert_eq!(displayed["rows"][0]["text"], "crossing");
    reader.checkpoint_bookmarks()?;
    drop(reader);
    let mut reopened = session(&bob, paused)?;
    assert_eq!(reopened.snapshot(None, None)?["rows"], displayed["rows"]);
    // Model a reader that understands the control and permits this draft.
    reopened.directory = compatible;
    assert_eq!(reopened.snapshot(None, None)?["rows"], displayed["rows"]);
    reopened.apply(json!({"op":"submit","chat":chat,"id":"mine","text":"draft"}))?;
    assert_eq!(reopened.snapshot(None, None)?["rows"][2]["text"], "draft");
    Ok(())
}

#[tokio::test]
async fn only_the_current_pause_warns_about_a_refused_outgoing_post() -> Result<()> {
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, compatible, paused) = profiles(tmp.path()).await?;
        let mut member = session(&alice, compatible.clone())?;
        let mut reader = session(&bob, compatible.clone())?;
        reader.apply(json!({"op":"submit","chat":chat,"id":"mine","text":"in flight"}))?;
        let original = reader.snapshot(None, None)?["rows"][0].clone();
        assert_eq!(original["status"], "queued");
        let (tx, mut rx) = mpsc::channel(32);
        let (mut at_member, mut at_reader) = tokio::try_join!(
            connect(&mut member, &a, &b, tx.clone()),
            connect(&mut reader, &b, &a, tx)
        )?;
        loop {
            let event = rx.recv().await.expect("original link closed");
            if event.source.endpoint == reader.local {
                match event.action {
                    Action::Receive(_, answer) | Action::ChatReceive(_, _, answer) => {
                        // The packet has crossed the link before the pause.
                        reader.directory = paused.clone();
                        assert_eq!(reader.snapshot(None, None)?["network_warning"], UPDATE);
                        answer
                            .send(Ack::Rejected {
                                reason: "untrusted error".into(),
                            })
                            .unwrap();
                    }
                    _ => {
                        member.sync(event, &mut at_member)?;
                    }
                }
            } else {
                let receipt = matches!(event.action, Action::ChatResult(..) | Action::Result(..));
                let changed = reader.sync(event, &mut at_reader)?;
                if receipt {
                    assert!(changed);
                    break;
                }
            }
        }
        reader.apply(json!({"op":"displayed","chat":chat,"event_id":original["event_id"]}))?;
        let warning = reader.snapshot(None, None)?;
        assert_eq!(warning["network_warning"], REJECTED);
        assert_eq!(warning["rows"][0]["status"], "queued");
        assert_eq!(warning["rows"][0]["text"], "in flight");
        reader.directory = compatible;
        assert!(reader.snapshot(None, None)?["network_warning"].is_null());
        reader.directory = paused;
        assert_eq!(reader.snapshot(None, None)?["network_warning"], UPDATE);
    }
    Ok(())
}

pub(super) async fn offer_file(
    holder: &mut Session<'_>,
    routes: &mut Routes,
    path: &Path,
    contents: &[u8],
) -> io::Result<Value> {
    offer_file_in(holder, routes, GENERAL_CHAT, path, contents).await
}

pub(super) async fn offer_file_in(
    holder: &mut Session<'_>,
    routes: &mut Routes,
    chat: &str,
    path: &Path,
    contents: &[u8],
) -> io::Result<Value> {
    fs::write(path, contents)?;
    let offer = json!({"op":"offer","chat":chat,"id":"example","path":path});
    let command = json!({"op":"file","seq":1,"action":offer});
    assert_eq!(
        holder.command(&serde_json::to_vec(&command)?, routes),
        (None, None)
    );
    loop {
        let update = attachments::Files::next(&mut holder.files).await;
        let (seq, error) = holder.file_update(update, routes);
        assert_eq!(error, None);
        if let Some(seq) = seq {
            assert_eq!(seq, 1);
            return holder.snapshot(None, None);
        }
    }
}

pub(super) async fn watch_handshake<'a>(
    host: &mut Session<'a>,
    guest: &mut Session<'a>,
) -> Result<()> {
    for side in [&mut *host, &mut *guest] {
        assert_eq!(side.snapshot(None, None)?["watch_available"], false);
    }
    for side in [&mut *host, &mut *guest] {
        side.parties.next().await.apply(side);
        assert_eq!(side.snapshot(None, None)?["watch_available"], false);
    }
    for side in [host, guest] {
        side.parties.next().await.apply(side);
        assert_eq!(side.snapshot(None, None)?["watch_available"], true);
    }
    Ok(())
}

#[tokio::test]
async fn a_watch_reset_repairs_once_without_replacing_the_chat_link() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let bob = tmp.path().join("bob");
    let (a, b, directory, _) = profiles(tmp.path()).await?;
    let mut host = session(&alice, directory.clone())?;
    let mut guest = session(&bob, directory)?;
    host.open_files();
    guest.open_files();
    let (tx, _rx) = mpsc::channel(32);
    let (_a, _b) = tokio::try_join!(
        connect(&mut host, &a, &b, tx.clone()),
        connect(&mut guest, &b, &a, tx)
    )?;
    let original = host.links[&b.id()].connection.clone();
    watch_handshake(&mut host, &mut guest).await?;
    for first in [true, false] {
        let files = guest.files.take();
        guest.snapshot(None, None)?;
        let withdrawal = host.parties.next().await;
        assert!(withdrawal.is_withdrawal());
        host.parties.reset_stream(b.id());
        withdrawal.apply(&mut host);
        assert!(host.parties.available(b.id()));
        guest.files = files;
        for side in [&mut host, &mut guest] {
            side.parties.next().await.apply(side);
            assert_eq!(side.snapshot(None, None)?["watch_available"], false);
        }
        assert_eq!(host.parties.has_stream(b.id()), first);
        assert_eq!(guest.parties.has_stream(a.id()), first);
        if first {
            watch_handshake(&mut host, &mut guest).await?;
        }
        assert!(original.close_reason().is_none());
        assert_eq!(
            original.stable_id(),
            host.links[&b.id()].connection.stable_id()
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_in_flight_watch_offer_cannot_restore_a_removed_link() -> Result<()> {
    watch_withdrawal(Withdrawal::DuringJoin).await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn access_loss_keeps_only_local_blocks_of_an_already_playing_solo_stream() -> Result<()> {
    for when in [
        Withdrawal::Ended,
        Withdrawal::Solo,
        Withdrawal::File,
        Withdrawal::Paused,
        Withdrawal::Cached,
        Withdrawal::Fetching,
        Withdrawal::Storage,
    ] {
        watch_withdrawal(when).await?;
    }
    Ok(())
}

enum Withdrawal {
    DuringJoin,
    Ended,
    Solo,
    File,
    Paused,
    Cached,
    Fetching,
    Storage,
}

async fn watch_withdrawal(when: Withdrawal) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let bob = tmp.path().join("bob");
    let (a, b, admitted, _) = profiles(tmp.path()).await?;
    let root = SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
    let mut removed = (*admitted).clone();
    let account = admitted.local_grant(b.id()).unwrap().account;
    removed.roster = admitted.roster.remove(&root, account, &[]).unwrap();
    let mut host = session(&alice, admitted.clone())?;
    let mut guest = session(&bob, admitted.clone())?;
    host.open_files();
    guest.open_files();
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        connect(&mut host, &a, &b, tx.clone()),
        connect(&mut guest, &b, &a, tx)
    )?;
    watch_handshake(&mut host, &mut guest).await?;

    const BLOCK: u64 = lalia::blob::network::PLAY_BLOCK;
    let snapshot = offer_file(
        &mut host,
        &mut sending,
        &tmp.path().join("film.mp4"),
        &vec![42; (2 * BLOCK + 1) as usize],
    )
    .await?;
    let card = &snapshot["files"][0];
    let media = format!(
        "general:{}:{}",
        card["id"].as_str().unwrap(),
        card["blob"]["id"].as_str().unwrap()
    );
    while guest.snapshot(None, None)?["files"][0]["id"] != card["id"] {
        let event = rx.recv().await.unwrap();
        if event.source.endpoint == host.local {
            guest.sync(event, &mut receiving)?;
        } else {
            host.sync(event, &mut sending)?;
        }
    }
    let start = json!({"action":{"op":"host","chat":GENERAL_CHAT,
        "media_id":media,"title":"Film","duration_ms":10_000}});
    assert_eq!(host.watch_command(Some(2), start), (Some(2), None));
    let room = host.snapshot(None, None)?["watch"].take();
    guest.parties.next().await.apply(&mut guest);
    assert_eq!(guest.snapshot(None, None)?["watch"]["status"], "preview");
    let join =
        json!({"session":room["session"],"revision":room["revision"],"action":{"op":"join"}});
    assert_eq!(guest.watch_command(Some(3), join), (None, None));
    // Dispatch a real Join with the original link and room in place but
    // the new membership. Restore the old view before refresh, so that
    // retiring the connection can't hide an incorrectly admitted visit.
    let queued = host.parties.next().await;
    assert!(queued.is_join());
    let removed = Arc::new(removed);
    #[cfg(target_os = "linux")]
    if !matches!(when, Withdrawal::DuringJoin) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        queued.apply(&mut host);
        let joined = host.snapshot(None, None)?["watch"].take();
        assert_eq!(joined["member_count"], 2);
        let leave = json!({"session":joined["session"],"revision":joined["revision"],
            "action":{"op":"leave"}});
        assert_eq!(host.watch_command(Some(4), leave), (Some(4), None));
        assert_eq!(host.snapshot(None, None)?["watch"]["status"], "ended");
        // As in the peer loop, drain the Join receipt after its snapshot.
        // The ordered link can also deliver clock samples during Join.
        let mut receipts = Vec::new();
        let ended = loop {
            guest.parties.next().await.apply(&mut guest);
            let room = guest.snapshot(None, None)?["watch"].take();
            receipts.extend(guest.parties.completion());
            if room["status"] == "ended" {
                break room;
            }
        };
        assert_eq!(receipts, [(Some(3), None)]);
        assert!(
            ended["controls"]
                .as_array()
                .unwrap()
                .contains(&json!("solo"))
        );
        if matches!(when, Withdrawal::Ended) {
            guest.directory = removed;
            assert!(guest.snapshot(None, None)?["watch"].is_null());
            return Ok(());
        }
        let open = json!({"op":"file","action":{"op":"stream","chat":GENERAL_CHAT,
            "id":card["id"],"sender":card["sender"]}});
        let cached = matches!(when, Withdrawal::Cached);
        if cached {
            let mut download = open.clone();
            download["action"]["op"] = "download".into();
            assert_eq!(guest.file_command(Some(40), download), (Some(40), None));
            let mut requested = false;
            loop {
                let state = guest.snapshot(None, None)?["files"][0]["download"].take();
                if state == "cached" {
                    assert!(requested);
                    break;
                }
                assert_ne!(state, "failed");
                tokio::select! {
                    update = attachments::Files::next(&mut guest.files) => {
                        guest.file_update(update, &mut receiving);
                    }
                    event = rx.recv() => {
                        let event = event.unwrap();
                        if event.source.endpoint == host.local {
                            guest.sync(event, &mut receiving)?;
                        } else {
                            if matches!(event.action, Action::ChatFile(..)) {
                                assert!(!requested, "rename restarted the download");
                                requested = true;
                                // Change the requester's name before the
                                // provider has answered the first request.
                                guest.apply(json!({"op":"set_self_name","seq":41,"name":"Guest"}))?;
                                assert_eq!(guest.snapshot(Some(41), None)?["self_name_set"], "Guest");
                            }
                            host.sync(event, &mut sending)?;
                        }
                    }
                }
            }
        }
        assert_eq!(guest.file_command(Some(4), open.clone()), (Some(4), None));
        let path = guest.snapshot(None, None)?["file_path"].take();
        let mut stream =
            tokio::net::UnixStream::connect(format!("\0{}", path.as_str().unwrap())).await?;
        let read = async |stream: &mut tokio::net::UnixStream, offset| -> io::Result<u8> {
            stream.write_u64_le(offset).await?;
            stream.write_u32_le(1).await?;
            stream.read_u8().await
        };
        for offset in [0, BLOCK] {
            let byte = read(&mut stream, offset);
            tokio::pin!(byte);
            loop {
                tokio::select! {
                    result = &mut byte => { assert_eq!(result?, 42); break; }
                    event = rx.recv() => {
                        let event = event.unwrap();
                        if event.source.endpoint == host.local {
                            guest.sync(event, &mut receiving)?;
                        } else {
                            host.sync(event, &mut sending)?;
                        }
                    }
                }
            }
        }
        let solo = json!({"session":ended["session"],"revision":ended["revision"],
            "action":{"op":"solo"}});
        assert_eq!(guest.watch_command(Some(5), solo), (Some(5), None));
        let private = guest.snapshot(None, None)?["watch"].take();
        let ready = json!({"session":private["session"],"revision":private["revision"],
            "action":{"op":"ready","target":private["target"]}});
        assert_eq!(guest.watch_command(Some(6), ready), (Some(6), None));
        assert_eq!(guest.snapshot(None, None)?["watch"]["playing"], true);
        if matches!(when, Withdrawal::Fetching) {
            // Hold the next request open on the provider. Withdrawal
            // must cancel it even before the new projection is ready.
            stream.write_u64_le(2 * BLOCK).await?;
            stream.write_u32_le(1).await?;
            let send = loop {
                let event = rx.recv().await.unwrap();
                if let Action::ChatBlock(request, send) = event.action {
                    assert_eq!(request.index, 2);
                    break send;
                }
            };
            guest.publish_directory((*removed).clone())?;
            tokio::select! {
                biased;
                early = stream.read_u8() => panic!("decoder answered before refresh: {early:?}"),
                stopped = send.stopped() => assert!(stopped?.is_some()),
            }
            let view = guest.snapshot(None, None)?;
            assert_eq!(view["watch"]["local_only"], true);
            assert_eq!(
                stream.read_u8().await.unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
            return Ok(());
        }
        let view = if matches!(when, Withdrawal::File) {
            // Remove just the offer from the projection. Keep the link and
            // watch authority live so neither can mask a missed file check.
            let mut view = json!({"rows":[]});
            guest.file_view(&mut view);
            guest.watch_view(&mut view);
            assert_eq!(view["watch_available"], true);
            view
        } else if matches!(when, Withdrawal::Storage) {
            guest.suspend(&mut receiving).await?;
            guest.snapshot(None, None)?
        } else {
            let next = if matches!(when, Withdrawal::Paused) {
                pause(&alice, &admitted)?
            } else {
                let mut next = (*guest.directory).clone();
                next.roster = next.roster.remove(&root, account, &[]).unwrap();
                next
            };
            guest.publish_directory(next)?;
            guest.snapshot(None, None)?
        };
        let room = &view["watch"];
        assert_eq!(room["local_only"], true);
        assert_eq!(room["playing"], true);
        let action =
            |op| json!({"session":room["session"],"revision":room["revision"],"action":{"op":op}});
        assert!(guest.watch_command(Some(7), action("rehost")).1.is_some());
        assert!(guest.file_command(Some(8), open).1.is_some());
        assert_eq!(
            guest.watch_command(Some(9), action("pause")),
            (Some(9), None)
        );
        for offset in [0, BLOCK, BLOCK * 2] {
            if offset == BLOCK {
                // Even restoring membership and the same live routes
                // must not put this player back online.
                guest.directory = admitted.clone();
                assert_eq!(guest.snapshot(None, None)?["watch"]["local_only"], true);
            }
            let byte = read(&mut stream, offset);
            tokio::pin!(byte);
            loop {
                tokio::select! {
                    result = &mut byte => {
                        if offset == BLOCK * 2 && !cached {
                            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
                        } else {
                            assert_eq!(result?, 42);
                        }
                        break;
                    }
                    Some(event) = rx.recv() => {
                        assert!(!matches!(event.action, Action::ChatBlock(..) | Action::ChatFile(..)));
                    }
                }
            }
        }
        return Ok(());
    }
    host.directory = removed.clone();
    queued.apply(&mut host);
    host.directory = admitted.clone();
    assert_eq!(host.snapshot(None, None)?["watch"]["member_count"], 1);

    let files = guest.files.take();
    guest.snapshot(None, None)?;
    host.parties.next().await.apply(&mut host);
    assert_eq!(host.snapshot(None, None)?["watch_available"], false);

    guest.files = files;
    guest.snapshot(None, None)?;
    let queued = host.parties.next().await;
    // Interpose the signed removal after receipt but before dispatch. Inspect
    // the original view so refresh cannot hide a missed check by retiring
    // the connection itself.
    host.directory = removed;
    queued.apply(&mut host);
    host.directory = admitted;
    assert_eq!(host.snapshot(None, None)?["watch_available"], false);
    Ok(())
}

#[tokio::test]
async fn a_subscription_arriving_during_a_pause_waits_for_authority() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (a, b, compatible, paused) = profiles(tmp.path()).await?;
    let alice = tmp.path().join("alice");
    let bob = tmp.path().join("bob");
    let mut host = session(&alice, compatible.clone())?;
    let mut guest = session(&bob, compatible.clone())?;
    host.open_files();
    guest.open_files();
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, _receiving) = tokio::try_join!(
        connect(&mut host, &a, &b, tx.clone()),
        connect(&mut guest, &b, &a, tx)
    )?;
    host.directory = paused;
    guest.snapshot(None, None)?;
    loop {
        let event = rx.recv().await.unwrap();
        if matches!(event.action, Action::ChatLive(..)) {
            assert_eq!(event.source.endpoint, b.id());
            host.sync(event, &mut sending)?;
            break;
        }
    }
    assert!(host.snapshot(None, None)?.get("folders").is_none());
    assert!(host.links[&b.id()].folder_request.is_some());
    host.directory = compatible;
    assert_eq!(host.snapshot(None, None)?["folders"]["connected"], 1);
    assert!(host.links[&b.id()].folder_request.is_none());
    Ok(())
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn live_folder_review_expires_on_a_pause_even_before_the_next_snapshot() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, _, compatible, paused) = profiles(tmp.path()).await?;
    let mut holder = session(&alice, compatible.clone())?;
    holder.open_files();
    let mut routes = Routes::start(a, vec![], compatible.genesis(), transport::CHAT_GENERATION)?;
    let folder = tmp.path().join("unshared");
    fs::create_dir(&folder)?;
    fs::write(folder.join("draft"), b"private")?;
    let request = |seq, mut action: Value| {
        action["chat"] = GENERAL_CHAT.into();
        serde_json::to_vec(&json!({"seq":seq,"op":"folder","action":action})).unwrap()
    };
    assert!(holder.snapshot(None, None)?["folders"].is_object());
    let choose = request(1, json!({"op":"choose","path":folder}));
    assert_eq!(holder.command(&choose, &mut routes), (Some(1), None));
    let review = loop {
        let update = attachments::Files::next(&mut holder.files).await;
        holder.file_update(update, &mut routes);
        let mut folders = holder.snapshot(None, None)?["folders"].take();
        if folders["busy"] == false {
            assert!(folders["scan"].is_null());
            break folders["review"].take();
        }
        assert!(folders["review"].is_null());
        assert!(folders["shares"].as_array().unwrap().is_empty());
    };
    assert!(review["id"].is_string());
    let confirm = request(2, json!({"op":"confirm","id":review["id"]}));
    holder.directory = paused;
    assert_eq!(
        holder.command(&confirm, &mut routes),
        (Some(2), Some("not_trusted".into()))
    );
    assert!(holder.snapshot(None, None)?.get("folders").is_none());
    holder.directory = compatible;
    assert!(holder.snapshot(None, None)?["folders"]["review"].is_null());
    assert_eq!(
        holder.command(&confirm, &mut routes),
        (Some(2), Some("stale_review".into()))
    );
    assert!(!alice.join("network.folder").exists());
    Ok(())
}

#[tokio::test]
async fn a_pause_invalidates_folder_reviews_and_fences_in_flight_imports() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, _, compatible, paused) = profiles(tmp.path()).await?;
    let mut holder = session(&alice, compatible.clone())?;
    holder.open_files();
    let mut routes = Routes::start(a, vec![], compatible.genesis(), transport::CHAT_GENERATION)?;
    let folder = tmp.path().join("private");
    fs::create_dir(&folder)?;
    fs::write(folder.join("film.mp4"), "unpublished")?;
    let request = |seq, action| {
        serde_json::to_vec(&json!({"seq":seq,"op":"library","action":action})).unwrap()
    };
    for stage in ["review", "confirm", "publish"] {
        for (seq, action) in [
            (1, json!({"op":"choose","path":folder})),
            (
                2,
                json!({"op":"review","chat":GENERAL_CHAT,"name":"film.mp4"}),
            ),
        ] {
            assert_eq!(
                holder.command(&request(seq, action), &mut routes),
                (Some(seq), None)
            );
            let done = attachments::Files::next(&mut holder.files).await;
            assert_eq!(holder.file_update(done, &mut routes), (None, None));
        }
        let review = holder.snapshot(None, None)?["library"]["review"].take();
        assert!(review["id"].is_string());
        let confirm = request(3, json!({"op":"confirm","id":review["id"]}));
        if stage == "publish" {
            assert_eq!(holder.command(&confirm, &mut routes), (None, None));
            loop {
                let done = attachments::Files::next(&mut holder.files).await;
                if let attachments::Update::Disk(ref result) = done {
                    assert!(result.1.is_ok());
                    holder.directory = paused.clone();
                    let (seq, error) = holder.file_update(done, &mut routes);
                    assert_eq!(seq, Some(3));
                    assert_eq!(error.as_deref(), Some("not_trusted"));
                    break;
                }
                holder.file_update(done, &mut routes);
            }
        } else {
            holder.directory = paused.clone();
            if stage == "confirm" {
                // Even before refresh discards the review, don't start a copy.
                let (seq, error) = holder.command(&confirm, &mut routes);
                assert_eq!(seq, Some(3));
                assert_eq!(error.as_deref(), Some("not_trusted"));
            }
        }
        let view = holder.snapshot(None, None)?;
        assert!(view.get("library").is_none());
        assert!(view["file_pending"].is_null());
        assert_eq!(view["files"], json!([]));
        assert_eq!(fs::read_dir(alice.join("network.blobs"))?.count(), 0);
        holder.directory = compatible.clone();
        assert!(holder.snapshot(None, None)?["library"]["page"].is_null());
        let (seq, error) = holder.command(&confirm, &mut routes);
        assert_eq!(seq, Some(3));
        assert_eq!(error.as_deref(), Some("stale_review"));
    }
    Ok(())
}

#[tokio::test]
async fn a_pause_fences_direct_general_lookups_files_and_shares() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, b, compatible, paused) = profiles(tmp.path()).await?;
    let mut holder = session(&alice, compatible)?;
    let (tx, mut rx) = mpsc::channel(32);
    let mut requester = Routes::start(
        b.clone(),
        vec![a.addr()],
        holder.directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let (routes, online) = tokio::join!(connect(&mut holder, &a, &b, tx), requester.next());
    let mut routes = routes?;
    let Some(network_routes::Event::Online { connection, .. }) = online else {
        panic!("expected a live requester");
    };
    holder.open_files();
    let snapshot = offer_file(
        &mut holder,
        &mut routes,
        &tmp.path().join("example.txt"),
        b"private contents",
    )
    .await?;
    let id = snapshot["rows"][0]["event_id"].as_str().unwrap();
    let file = lalia::network_sync::FileRequest {
        event: hex::decode(id)?.try_into().unwrap(),
        via: vec![b.id()],
        offset: 0,
    };
    let source = lalia::network_sync::Source {
        endpoint: b.id(),
        connection: holder.links[&b.id()].connection.stable_id(),
    };
    let refusal = Action::ChatResult(
        file.event,
        Ack::Rejected {
            reason: "General unavailable".into(),
        },
    );
    assert!(!holder.sync(
        Event {
            source,
            action: refusal
        },
        &mut routes
    )?);
    assert!(holder.snapshot(None, None)?["network_warning"].is_null());
    let lookup = json!({"chat_fetch":format!("id:{id}"),"chat_hpke":true,"chat_slots":true});
    for restricted in [false, true] {
        if restricted {
            // Leave the old cache permissions in place: the next snapshot
            // has not run yet. Authorization must be checked at service.
            holder.directory = paused.clone();
        }
        let (reply, served) =
            tokio::join!(transport::query::<Value>(&connection, &lookup), async {
                loop {
                    let event = rx.recv().await.unwrap();
                    let read = matches!(event.action, Action::ChatRead(..));
                    holder.sync(event, &mut routes)?;
                    if read {
                        break Result::<()>::Ok(());
                    }
                }
            });
        served?;
        let reply = reply?;
        if restricted {
            assert_eq!(reply["code"], "not_held");
            assert!(reply["chat"].is_null() && reply["chat_archive"].is_null());
        } else {
            assert_eq!(reply["chat"][0], id);
            assert!(reply["chat_archive"].is_string());
        }
        let mut stream = file.open(&connection).await?;
        let event = rx.recv().await.unwrap();
        assert!(matches!(event.action, Action::ChatFile(..)));
        holder.sync(event, &mut routes)?;
        let bytes = stream.read_to_end(4096).await?;
        assert_eq!(bytes.is_empty(), restricted);
        let request = lalia::network_sync::BlockRequest {
            event: file.event,
            index: 0,
        };
        let mut stream = request.open(&connection).await?;
        let event = rx.recv().await.unwrap();
        assert!(matches!(event.action, Action::ChatBlock(..)));
        holder.sync(event, &mut routes)?;
        let bytes = stream.read_to_end(4096).await?;
        assert_eq!(bytes.is_empty(), restricted);
        let dest = tmp
            .path()
            .join(if restricted { "blocked" } else { "shared" });
        let exported = holder.general.as_ref().unwrap().export(
            &holder.history,
            &dest,
            Some((&holder.directory, &holder.key)),
        );
        assert_eq!(exported.is_err(), restricted);
        assert_eq!(dest.exists(), !restricted);
        assert_eq!(dest.join("general.share").exists(), !restricted);
    }
    Ok(())
}

#[tokio::test]
async fn general_keeps_receiving_but_never_relays_while_paused() -> Result<()> {
    crossing(GENERAL_CHAT).await
}

#[tokio::test]
async fn update_allows_only_plain_safe_posts_with_a_known_writer_floor() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (_, _, _, paused) = profiles(tmp.path()).await?;
    let dir = tmp.path().join("alice");
    let mut peer = session(&dir, paused)?;
    let post =
        json!({"op":"submit","chat":SAFE_CHAT,"id":"help","text":"help","reply":null,"ts":null});
    let retry = json!({"op":"retry","chat":SAFE_CHAT,"id":"help"});
    for field in ["reply", "file", "requires"] {
        let mut rich = post.clone();
        rich[field] = "unknown".into();
        assert!(peer.apply(rich).is_err());
    }
    peer.apply(post.clone())?;
    peer.apply(retry.clone())?;
    assert_eq!(
        peer.snapshot(None, None)?["rows"].as_array().unwrap().len(),
        1
    );
    peer.history.stream = None;
    let snapshot = peer.snapshot(None, None)?;
    assert_eq!(snapshot["network_read_only"], PAUSED);
    assert!(snapshot.get("network_safe_send").is_none());
    for command in [post, retry] {
        assert_eq!(peer.apply(command).unwrap_err().to_string(), PAUSED);
    }
    Ok(())
}

#[tokio::test]
async fn safe_keeps_receiving_and_relaying_while_paused() -> Result<()> {
    crossing(SAFE_CHAT).await
}
