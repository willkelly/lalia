use super::*;
use iroh::Endpoint;
use lalia::blob::network::ReviewedSource;
use tokio::io::AsyncReadExt;

#[hegel::test(test_cases = 16, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn a_returning_bound_root_is_not_a_replacement_offer(tc: hegel::TestCase) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(remounts(tc))
        .unwrap();
}

async fn remounts(tc: hegel::TestCase) -> Result<()> {
    use crate::network::paused;
    use hegel::generators as gs;
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
    let mut holder = paused::session(&alice, directory.clone())?;
    let mut peer = Routes::start(
        b.clone(),
        vec![a.addr()],
        directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let (tx, _rx) = mpsc::channel(32);
    let (routes, online) = tokio::join!(paused::connect(&mut holder, &a, &b, tx), peer.next());
    let _routes = routes?;
    assert!(matches!(online, Some(network_routes::Event::Online { .. })));
    holder.open_files();
    holder.snapshot(None, None)?;
    let state = holder.files.as_mut().unwrap().folders.as_mut().unwrap();
    let share = Share::new(
        Arc::new(Listing {
            name: "Shared".into(),
            entries: vec![folders::Entry {
                path: "gone".into(),
                file: FileObject {
                    size: 1,
                    ciphertext: [1; 32],
                    key: [2; 32],
                },
                digest: [3; 32],
            }],
        }),
        false,
    )
    .unwrap();
    let retry = json!({"action":{"chat":GENERAL_CHAT,"op":"retry","sender":b.id(),
        "revision":hex::encode(share.revision),"prefix":""}});
    state.preferences.set_destination(tmp.path().to_owned())?;
    state.preferences.follow(b.id(), &share, String::new())?;
    state.shares.insert(b.id(), Arc::new(share));
    let follow = &mut state.preferences.follows[0];
    let path = follow.path.clone();
    fs::create_dir(&path)?;
    let bound = save::replacement(&path)?.0;
    follow.root_id = Some(bound);
    follow.previous = Some(BTreeMap::from([("gone".into(), sync::REMOVED)]));
    let away = tmp.path().join("away");
    for step in 0..8 {
        let original = match step {
            0 => true,
            1 => false,
            _ => tc.draw(gs::booleans()),
        };
        // The worker sees a missing mount. Restore the path only after
        // the worker exits and before the event loop handles its result.
        fs::rename(&path, &away)?;
        holder.snapshot(None, None)?;
        let slot = &mut holder
            .files
            .as_mut()
            .unwrap()
            .folders
            .as_mut()
            .unwrap()
            .saving;
        Saving::next(slot).await;
        assert!(matches!(&slot.as_ref().unwrap().completed,
            Some(Err(e)) if e.kind() == io::ErrorKind::NotConnected));
        if original {
            fs::rename(&away, &path)?;
        } else {
            fs::create_dir(&path)?;
        }
        let view = holder.snapshot(None, None)?;
        let row = &view["folders"]["follows"][0];
        assert_eq!(row["status"], "failed");
        if original {
            assert_eq!(row["replacement"], Value::Null);
        } else {
            assert_eq!(row["replacement"], hex::encode(save::replacement(&path)?.0));
            let mut rebind = retry.clone();
            rebind["action"]["op"] = "rebind".into();
            rebind["action"]["replacement"] = row["replacement"].clone();
            let candidate = tmp.path().join("candidate");
            let changed_contents = tc.draw(gs::booleans());
            if changed_contents {
                fs::write(path.join("local"), b"keep")?;
            } else {
                fs::rename(&path, &candidate)?;
                fs::create_dir(&path)?;
            }
            let refuse = |holder: &mut Session<'_>| {
                assert_eq!(
                    holder
                        .folder_action(Some(1), rebind.clone())
                        .unwrap_err()
                        .to_string(),
                    "stale_folder"
                );
            };
            refuse(&mut holder);
            assert!(holder.snapshot(None, None)?["folders"]["follows"][0]["replacement"].is_null());
            // Restoring the exact original offer cannot resurrect consent.
            if changed_contents {
                assert_eq!(fs::read(path.join("local"))?, b"keep");
                fs::remove_file(path.join("local"))?;
            } else {
                fs::remove_dir(&path)?;
                fs::rename(&candidate, &path)?;
            }
            refuse(&mut holder);
            fs::remove_dir(&path)?;
            fs::rename(&away, &path)?;
        }
        let follow = &holder
            .files
            .as_ref()
            .unwrap()
            .folders
            .as_ref()
            .unwrap()
            .preferences
            .follows[0];
        assert_eq!(follow.root_id, Some(bound));
        assert_eq!(follow.previous.as_ref().unwrap()["gone"], sync::REMOVED);
        holder.folder_action(Some(2), retry.clone())?;
    }
    Ok(())
}

async fn connect(client: &Endpoint, server: &Endpoint) -> (Connection, Connection) {
    let (out, incoming) = tokio::join!(client.connect(server.addr(), transport::ALPN), async {
        server.accept().await.unwrap().await.unwrap()
    });
    (out.unwrap(), incoming)
}

async fn accept(connection: &Connection) -> SendStream {
    let (send, mut recv) = connection.accept_bi().await.unwrap();
    recv.read_to_end(1024).await.unwrap();
    send
}

async fn subscribe(
    state: &mut Folders,
    out: &Connection,
    incoming: &Connection,
    genesis: Id,
) -> Result<iroh::endpoint::RecvStream> {
    let challenge = rand::random();
    let mut subscription = lalia::network_sync::subscribe_folders(out, challenge).await?;
    let key = SigningKey::from_bytes(&rand::random());
    let helper = out.remote_id();
    let link = state.links.get_mut(&incoming.remote_id()).unwrap();
    link.subscribe(
        accept(incoming).await,
        (challenge, lalia::network_sync::FolderSupport::LargeFiles),
        helper,
        genesis,
        &key,
        state.updates.subscribe(),
    );
    // The helper confirms the subscription but advertises no listing of its own.
    let mut frame = vec![0; subscription.read_u32().await? as usize];
    subscription.read_exact(&mut frame).await?;
    assert_eq!(
        folders::verify(
            key.verifying_key().to_bytes(),
            genesis,
            *helper.as_bytes(),
            challenge,
            1,
            &frame
        ),
        Ok(None)
    );
    Ok(subscription)
}

fn album(dir: &Path) -> io::Result<Arc<Tree>> {
    let entries = (0..5000).map(|i| {
        Ok(folders::Entry {
            path: format!("Album/{i:04}"),
            file: FileObject {
                size: i,
                ciphertext: [1; 32],
                key: [2; 32],
            },
            digest: [3; 32],
        })
    });
    Tree::build(dir, None, "Shared".into(), entries).map(Arc::new)
}

async fn subscribe_pages(out: &Connection, challenge: Id) -> Result<iroh::endpoint::RecvStream> {
    let (mut send, subscription) = out.open_bi().await?;
    send.write_all(&serde_json::to_vec(&json!({
        "chat_live":{"topic":"folders","challenge":hex::encode(challenge)},
        "folder_features":true,"folder_pages":true
    }))?)
    .await?;
    send.finish()?;
    Ok(subscription)
}

#[tokio::test]
async fn a_pause_fences_page_reads_before_the_next_snapshot() -> Result<()> {
    use crate::network::paused;
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, b, compatible, paused) = paused::profiles(tmp.path()).await?;
    let mut holder = paused::session(&alice, compatible)?;
    let (tx, mut rx) = mpsc::channel(32);
    let mut requester = Routes::start(
        b.clone(),
        vec![a.addr()],
        holder.directory.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let (routes, online) = tokio::join!(paused::connect(&mut holder, &a, &b, tx), requester.next());
    let mut routes = routes?;
    let Some(network_routes::Event::Online { connection, .. }) = online else {
        panic!()
    };
    holder.open_files();
    let mut subscription = subscribe_pages(&connection, [8; 32]).await?;
    loop {
        let event = rx.recv().await.unwrap();
        let subscribed = matches!(event.action, Action::ChatLive(_, FolderSupport::Pages, _));
        holder.sync(event, &mut routes)?;
        if subscribed {
            break;
        }
    }
    holder.snapshot(None, None)?;
    let tree = album(&alice)?;
    let state = holder.files.as_mut().unwrap().folders.as_mut().unwrap();
    state.announce(a.id(), Announcement::Paged(tree.clone(), false));
    for sequence in 1..=2 {
        let mut frame = vec![0; subscription.read_u32().await? as usize];
        subscription.read_exact(&mut frame).await?;
        let offer = folders::Manifest::verify(
            holder.key.verifying_key().to_bytes(),
            holder.directory.genesis(),
            *a.id().as_bytes(),
            [8; 32],
            sequence,
            &frame,
        )
        .unwrap();
        if let Some((folders::Manifest::Paged(root), false)) = offer {
            assert_eq!(&root, tree.root());
            break;
        }
        assert_eq!(sequence, 1);
        assert!(offer.is_none());
    }
    let query = lalia::network_sync::FolderPage {
        revision: tree.revision(),
        hash: tree.root().directory.hash,
        path: String::new(),
        row: Some(0),
    };
    for restricted in [false, true] {
        let mut reply = query.clone().open(&connection).await?;
        let event = rx.recv().await.unwrap();
        assert!(matches!(event.action, Action::FolderPage(..)));
        if restricted {
            holder.directory = paused.clone();
        }
        holder.sync(event, &mut routes)?;
        let bytes = reply.read_to_end(folders::pages::MAX_PAGE).await?;
        assert_eq!(bytes.is_empty(), restricted);
    }
    Ok(())
}

#[tokio::test]
async fn page_access_follows_the_signed_live_root_and_subscription() -> Result<()> {
    use folders::pages::{Child, Step};
    use iroh::endpoint::{QuicTransportConfig, ReadError, presets};
    use lalia::{folder_pages::Reader, network_sync::FolderPage};
    let profile = tempfile::tempdir()?;
    let server = crate::tests::local(profile.path()).await;
    // Hold both the signed announcement and a leaf mid-write.
    let client = Endpoint::builder(presets::Minimal)
        .transport_config(
            QuicTransportConfig::builder()
                .stream_receive_window(128u32.into())
                .build(),
        )
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")?
        .bind()
        .await?;
    let mut files = Files::open(profile.path())?;
    let genesis = [4; 32];
    let key = SigningKey::from_bytes(&[7; 32]);
    let tree = album(profile.path())?;
    let query = FolderPage {
        revision: tree.revision(),
        hash: tree.root().directory.hash,
        path: "Album".into(),
        row: Some(4321),
    };
    let (out, incoming) = connect(&client, &server).await;
    let denied =
        async |files: &mut Files, client: &Connection, server: &Connection, request: FolderPage| {
            let mut recv = request.clone().open(client).await.unwrap();
            files.serve_page(server, request, accept(server).await);
            assert!(matches!(
                recv.read(&mut [0]).await,
                Err(ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION))
            ));
        };
    let state = files.folders.insert(Folders::default());
    state.announce(server.id(), Announcement::Paged(tree.clone(), true));
    state.links.insert(
        client.id(),
        link::Link::new(incoming.clone(), genesis, [9; 32], state.tx.clone()),
    );
    denied(&mut files, &out, &incoming, query.clone()).await;
    let challenge = [8; 32];
    let mut subscription = subscribe_pages(&out, challenge).await?;
    let state = files.folders.as_mut().unwrap();
    state.links.get_mut(&client.id()).unwrap().subscribe(
        accept(&incoming).await,
        (challenge, FolderSupport::Pages),
        server.id(),
        genesis,
        &key,
        state.updates.subscribe(),
    );
    let mut frame = vec![0; subscription.read_u32().await? as usize];
    assert!(frame.len() > 128);
    let mut early = query.clone().open(&out).await?;
    files.serve_page(&incoming, query.clone(), accept(&incoming).await);
    assert!(matches!(
        early.read(&mut [0]).await,
        Err(ReadError::Reset(REVISION_GONE))
    ));
    subscription.read_exact(&mut frame).await?;
    let Some((folders::Manifest::Paged(root), true)) = folders::Manifest::verify(
        key.verifying_key().to_bytes(),
        genesis,
        *server.id().as_bytes(),
        challenge,
        1,
        &frame,
    )
    .unwrap() else {
        panic!("expected signed paged announcement")
    };
    let (live, grant) = watch::channel(());
    let mut reader = Reader::new(out.clone(), grant, root)?;
    let mut requests = 0;
    let mut leaf = query.clone();
    let resolve = reader.resolve("Album", Some(4321));
    let rows = async {
        tokio::pin!(resolve);
        loop {
            tokio::select! {
                rows = &mut resolve => break rows,
                stream = incoming.accept_bi() => {
                    let (send, mut recv) = stream.unwrap();
                    let request: FolderPage = serde_json::from_slice(&recv.read_to_end(1024).await.unwrap()).unwrap();
                    assert_eq!((&request.path, request.row, request.revision), (&query.path, query.row, query.revision));
                    leaf = request.clone();
                    requests += 1;
                    files.serve_page(&incoming, request, send);
                }
            }
        }
    }.await?;
    let Step::Rows { start, rows, .. } = rows else {
        panic!()
    };
    assert_eq!(rows[4321 - start as usize].name(), "4321");
    assert!((3..=6).contains(&requests));
    // A named lookup in the same leaf needs no second round trip.
    tokio::select! {
        found = reader.resolve("Album/4321", None) => {
            assert!(matches!(found?, Step::Found(Child::File(e)) if e.file.size == 4321));
        }
        _ = incoming.accept_bi() => panic!("cached page fetched again"),
    }
    live.send_replace(());
    assert!(reader.resolve("Album/4321", None).await.is_err());
    // Invalidate the grant in the same driver turn as admission, before
    // the worker can run. No queued response may survive revocation.
    let mut pending = leaf.clone().open(&out).await?;
    files.serve_page(&incoming, leaf.clone(), accept(&incoming).await);
    files.invalidate_routes();
    assert!(matches!(
        pending.read(&mut [0]).await,
        Err(ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION))
    ));
    let mut partial = leaf.clone().open(&out).await?;
    files.serve_page(&incoming, leaf.clone(), accept(&incoming).await);
    partial.read_exact(&mut [0]).await?;
    let state = files.folders.as_mut().unwrap();
    let unchanged = state.updates.subscribe();
    state.announce(server.id(), Announcement::Paged(tree.clone(), true));
    assert!(!unchanged.has_changed()?);
    files.invalidate_routes();
    loop {
        match partial.read(&mut [0; 128]).await {
            Err(ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION)) => break,
            Ok(Some(_)) => (),
            result => panic!("revoked page was not reset: {result:?}"),
        }
    }
    // Revoking the reader must also interrupt a source that never answers.
    let (live, grant) = watch::channel(());
    let mut blocked = Reader::new(out.clone(), grant, tree.root().clone())?;
    let (result, _held) = tokio::join!(blocked.resolve("", Some(0)), async {
        let held = accept(&incoming).await;
        live.send_replace(());
        held
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    tokio::select! {
        result = blocked.resolve("", Some(0)) => assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied),
        _ = incoming.accept_bi() => panic!("the cancelled reader regained its grant"),
    }
    denied(
        &mut files,
        &out,
        &incoming,
        FolderPage {
            row: Some(0),
            ..leaf.clone()
        },
    )
    .await;
    let stale = FolderPage {
        revision: [0; 32],
        ..leaf.clone()
    };
    let mut recv = stale.clone().open(&out).await?;
    files.serve_page(&incoming, stale, accept(&incoming).await);
    assert!(matches!(
        recv.read(&mut [0]).await,
        Err(ReadError::Reset(REVISION_GONE))
    ));
    let (other, replacement) = connect(&client, &server).await;
    denied(&mut files, &other, &replacement, leaf.clone()).await;
    // Invalid requests do not poison the generation; actual local damage
    // withdraws it and surfaces an actionable error on the owner.
    let root_file = profile
        .path()
        .read_dir()?
        .filter_map(|dir| dir.ok())
        .map(|dir| dir.path().join(hex::encode(query.hash)))
        .find(|p| p.is_file())
        .unwrap();
    fs::remove_file(root_file)?;
    // Both reports must finish even while the driver is busy.
    for _ in 0..2 {
        let mut damaged = leaf.clone().open(&out).await?;
        files.serve_page(&incoming, leaf.clone(), accept(&incoming).await);
        assert!(matches!(
            damaged.read(&mut [0]).await,
            Err(ReadError::Reset(REVISION_GONE))
        ));
    }
    Folders::next(&mut files.folders).await;
    let state = files.folders.as_ref().unwrap();
    assert!(matches!(*state.updates.borrow(), Announcement::Withdrawn));
    assert!(state.problem.is_some());
    let (_live, grant) = watch::channel(());
    let mut stale = Reader::new(out.clone(), grant, tree.root().clone())?;
    let (result, ()) = tokio::join!(stale.resolve("Album", Some(4321)), async {
        files.serve_page(&incoming, query, accept(&incoming).await);
    });
    assert_eq!(
        result.unwrap_err().kind(),
        io::ErrorKind::StaleNetworkFileHandle
    );
    tokio::select! {
        result = stale.resolve("", Some(0)) => assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied),
        _ = incoming.accept_bi() => panic!("a stale reader retried its retired revision"),
    }
    Ok(())
}

#[tokio::test]
async fn a_malformed_page_is_never_a_cached_absence() -> Result<()> {
    use lalia::folder_pages::Reader;
    let profile = tempfile::tempdir()?;
    let client_dir = tempfile::tempdir()?;
    let (server, client) = tokio::join!(
        crate::tests::local(profile.path()),
        crate::tests::local(client_dir.path())
    );
    let (out, incoming) = connect(&client, &server).await;
    let tree = album(profile.path())?;
    let (_live, grant) = watch::channel(());
    let mut reader = Reader::new(out, grant, tree.root().clone())?;
    let good = tree.page(
        tree.revision(),
        "",
        Some(0),
        tree.root().directory.hash,
        || false,
    )?;
    let mut changed = good.to_vec();
    changed[0] ^= 1;
    for bytes in [
        vec![],
        good[1..].to_vec(),
        changed,
        vec![0; folders::pages::MAX_PAGE + 1],
    ] {
        let (result, ()) = tokio::join!(reader.resolve("missing", None), async {
            let mut reply = accept(&incoming).await;
            reply.write_all(&bytes).await.unwrap();
            reply.finish().unwrap();
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    let (result, ()) = tokio::join!(reader.resolve("missing", None), async {
        let mut reply = accept(&incoming).await;
        reply.write_all(&good).await.unwrap();
        reply.finish().unwrap();
    });
    assert!(matches!(result?, folders::pages::Step::Absent));
    Ok(())
}

#[test]
fn a_selection_requires_every_page_of_the_requested_directory() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let scratch = lalia::folder_pages::Profile::open(tmp.path());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(select_directory(&scratch))?;
    // Runtime shutdown joins all blocking cleanup jobs, including those
    // from failed and abandoned selections.
    assert_eq!(tmp.path().read_dir()?.count(), 0);
    Ok(())
}

async fn select_directory(scratch: &lalia::folder_pages::Profile) -> Result<()> {
    use lalia::{folder_pages::Reader, network_sync::FolderPage};
    let profile = tempfile::tempdir()?;
    let client_dir = tempfile::tempdir()?;
    let (server, client) = tokio::join!(
        crate::tests::local(profile.path()),
        crate::tests::local(client_dir.path())
    );
    let (out, incoming) = connect(&client, &server).await;
    let row = |path| {
        Ok(folders::Entry {
            path,
            file: FileObject {
                size: 3,
                ciphertext: [1; 32],
                key: [2; 32],
            },
            digest: [3; 32],
        })
    };
    // Repeated hashes under different paths are distinct occurrences.
    // The selected directory fits inline, but its signed root does not.
    let rows = || {
        ["a", "b"]
            .into_iter()
            .flat_map(|name| (0..129).map(move |i| format!("{name}/{i:03}")))
            .chain(["z/end".into()])
    };
    let tree = Tree::build(
        profile.path(),
        None,
        "Shared".into(),
        rows()
            .map(|path| row(format!("Pick/{path}")))
            .chain((0..4096).map(|i| row(format!("Skip/{i:04}")))),
    )?;
    enum LastPage {
        Good,
        Truncated,
        Replaced,
        Revoke,
        Cancel,
    }
    let (live, _) = watch::channel(());
    // A real signature and the correct page hash do not establish counts.
    // Request::verify must reject the first inconsistent descriptor before
    // the walker trusts a row offset or an end-of-directory assertion.
    let key = SigningKey::from_bytes(&[7; 32]);
    let origin = *server.id().as_bytes();
    let bytes = tree.page(
        tree.revision(),
        "",
        Some(0),
        tree.root().directory.hash,
        || false,
    )?;
    let total = tree.root().directory.files;
    for (count, files) in [(1, total), (3, total), (2, total - 1), (2, total + 1)] {
        let mut root = tree.root().clone();
        root.directory.count = count;
        root.directory.files = files;
        let frame = FolderSupport::Pages
            .sign(
                &key,
                [4; 32],
                origin,
                [5; 32],
                1,
                Some((folders::Offer::Paged(&root), false)),
            )
            .unwrap();
        let Some((folders::Manifest::Paged(signed), _)) = folders::Manifest::verify(
            key.verifying_key().to_bytes(),
            [4; 32],
            origin,
            [5; 32],
            1,
            &frame,
        )
        .unwrap() else {
            panic!("expected signed root")
        };
        let reader = Reader::new(out.clone(), live.subscribe(), signed)?;
        let selection = reader.select_directory(scratch, "", 1 << 20);
        tokio::pin!(selection);
        tokio::select! {
            _ = &mut selection => panic!("no page requested"),
            mut reply = accept(&incoming) => {
                reply.write_all(&bytes).await.unwrap();
                reply.finish().unwrap();
            }
        }
        let result = tokio::select! {
            result = selection => result,
            _ = incoming.accept_bi() => panic!("descended through inconsistent counts"),
        };
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidData);
    }
    let select = async |prefix: &str, budget, last| {
        let reader = Reader::new(out.clone(), live.subscribe(), tree.root().clone()).unwrap();
        let selection = reader.select_directory(scratch, prefix, budget);
        tokio::pin!(selection);
        loop {
            tokio::select! {
                result = &mut selection => break result,
                stream = incoming.accept_bi() => {
                    let (mut send, mut recv) = stream.unwrap();
                    let q: FolderPage = serde_json::from_slice(&recv.read_to_end(1024).await.unwrap()).unwrap();
                    assert!(!q.path.starts_with("Skip"));
                    let mut bytes = tree.page(q.revision, &q.path, q.row, q.hash, || false).unwrap();
                    if q.path == "Pick/z" {
                        assert!(scratch.path().read_dir().unwrap().next().is_some());
                        match last {
                            LastPage::Truncated => { bytes.pop(); }
                            LastPage::Replaced => {
                                send.reset(REVISION_GONE).unwrap();
                                continue;
                            }
                            LastPage::Revoke => {
                                // The origin never answers. Revocation alone
                                // must release the pending read on its next poll.
                                live.send_replace(());
                                break tokio::select! {
                                    biased;
                                    result = &mut selection => result,
                                    _ = std::future::ready(()) => panic!("still waiting after revocation"),
                                };
                            }
                            LastPage::Cancel => break Err(io::ErrorKind::Interrupted.into()),
                            LastPage::Good => (),
                        }
                    }
                    send.write_all(&bytes).await.unwrap();
                    send.finish().unwrap();
                }
            }
        }
    };
    let budget = 1 << 20;
    for (prefix, limit, last, expected) in [
        ("missing", budget, LastPage::Good, io::ErrorKind::NotFound),
        (
            "Pick/z/end",
            budget,
            LastPage::Good,
            io::ErrorKind::NotADirectory,
        ),
        ("Pick", 8192, LastPage::Good, io::ErrorKind::StorageFull),
        (
            "Pick",
            budget,
            LastPage::Truncated,
            io::ErrorKind::InvalidData,
        ),
        (
            "Pick",
            budget,
            LastPage::Replaced,
            io::ErrorKind::StaleNetworkFileHandle,
        ),
        (
            "Pick",
            budget,
            LastPage::Revoke,
            io::ErrorKind::PermissionDenied,
        ),
        ("Pick", budget, LastPage::Cancel, io::ErrorKind::Interrupted),
    ] {
        assert_eq!(
            select(prefix, limit, last).await.err().unwrap().kind(),
            expected
        );
    }
    let complete = select("Pick", budget, LastPage::Good).await?;
    complete.check(server.id(), tree.revision(), "Pick")?;
    for (origin, revision, prefix) in [
        (client.id(), tree.revision(), "Pick"),
        (server.id(), [0; 32], "Pick"),
        (server.id(), tree.revision(), "Skip"),
    ] {
        assert_eq!(
            complete.check(origin, revision, prefix).unwrap_err().kind(),
            io::ErrorKind::StaleNetworkFileHandle
        );
    }
    assert_eq!(complete.origin(), server.id());
    assert_eq!(complete.revision(), tree.revision());
    assert_eq!(complete.prefix(), "Pick");
    assert_eq!(complete.directory().files, 259);
    assert_eq!(complete.directory().bytes, 777);
    assert!(
        complete
            .entries()
            .map(|result| result.unwrap().path)
            .eq(rows())
    );
    let mut replay = complete.entries();
    assert_eq!(replay.next().unwrap()?.path, "a/000");
    live.send_replace(());
    assert_eq!(
        replay.next().unwrap().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(replay.next().is_none());
    assert!(
        complete
            .check(server.id(), tree.revision(), "Pick")
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_verification_rebuilds_only_the_bad_measurement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("Books");
    fs::create_dir(&root)?;
    fs::write(root.join("one"), b"first")?;
    fs::write(root.join("two"), b"other")?;
    let mut source = source::Source::default();
    let key = SigningKey::from_bytes(&[7; 32]);
    source.load(dir.path(), [1; 32], [2; 32], &key);
    source.choose(root)?;
    while !source.update().await {}
    let review = source.view().unwrap();
    source.confirm(
        review["id"].as_str().unwrap(),
        dir.path(),
        [1; 32],
        [2; 32],
        &key,
    )?;
    let revision = source.revision.unwrap();
    let listing = source.visible().unwrap();
    let open = |source: &source::Source, i: usize| source.open(revision, &listing.entries[i]);
    let (_, first) = open(&source, 0).unwrap();
    let (other, second) = open(&source, 1).unwrap();
    // Produce a real tag mismatch without any write or watch event.
    let peer = tempfile::tempdir()?;
    let client = crate::tests::local(peer.path()).await;
    let server = crate::tests::local(dir.path()).await;
    let (out, incoming) = connect(&client, &server).await;
    let (mut request, mut recv) = out.open_bi().await?;
    request.finish()?;
    let send = accept(&incoming).await;
    let (_grant, allowed) = watch::channel(());
    let (result, received) = tokio::join!(
        blob_transport::serve_reviewed(&incoming, send, other, first.clone(), 0, allowed),
        recv.read_to_end(1024)
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert!(received.is_err());
    assert!(open(&source, 0).is_none());
    assert!(open(&source, 1).is_some());
    tokio::select! {
        biased;
        ready = source.update() => assert!(ready),
        _ = std::future::ready(()) => panic!("verification failure did not notify the scanner"),
    }
    assert!(source.busy());
    while !source.update().await {}
    assert!(source.view().is_none());
    assert!(!Arc::ptr_eq(&first, &open(&source, 0).unwrap().1));
    assert!(Arc::ptr_eq(&second, &open(&source, 1).unwrap().1));
    Ok(())
}

#[tokio::test]
async fn helper_serves_only_an_unmodified_copy_of_the_subscribed_revision() -> Result<()> {
    let local = async || crate::tests::local(tempfile::tempdir().unwrap().path()).await;
    let (publisher, helper, client) = tokio::join!(local(), local(), local());
    let dir = tempfile::tempdir()?;
    let mut files = Files::open(dir.path())?;
    let original = dir.path().join("original");
    let copy = dir.path().join("download");
    let bytes = vec![42; 64 * 1024 + 1];
    fs::write(&original, &bytes)?;
    let file = fs::File::open(&original)?;
    let size = file.metadata()?.len();
    let approved = ReviewedSource::measure(file.try_clone()?, size, None, &mut |_| Ok(()))?;
    let entry = folders::Entry {
        path: "notes.txt".into(),
        file: approved.object().clone(),
        digest: approved.digest(),
    };
    let listing = |name: &str| {
        let listing = Listing {
            name: name.into(),
            entries: vec![entry.clone()],
        };
        Arc::new(Share::new(Arc::new(listing), false).unwrap())
    };
    let share = listing("Notes");
    let sender = publisher.id();
    let card = share.card(sender, 0).unwrap();

    // Install a verified plaintext download without caching a card or blob.
    let (upstream, source) = connect(&helper, &publisher).await;
    let (_grant, allowed) = watch::channel(());
    let (served, stage) = tokio::join!(
        async {
            let send = accept(&source).await;
            blob_transport::serve_reviewed(&source, send, file, Arc::new(approved), 0, allowed)
                .await
        },
        fetch(
            files.store.clone(),
            helper.id(),
            std::slice::from_ref(&upstream),
            &card
        )
    );
    served?;
    let mut output = save::Update::new(&copy, true, true, BTreeMap::new(), || false)?;
    output.push(&stage?, &entry, || false)?;
    output.finish()?;
    fs::remove_file(original)?;

    let (out, incoming) = connect(&client, &helper).await;
    let genesis = [5; 32];
    let client_key = SigningKey::from_bytes(&rand::random());
    let state = files.folders.insert(Folders::default());
    state.links.insert(
        client.id(),
        link::Link::new(
            incoming.clone(),
            genesis,
            client_key.verifying_key().to_bytes(),
            state.tx.clone(),
        ),
    );
    state.copies.insert(
        card.event,
        CopySource {
            sender,
            revision: share.revision,
            index: 0,
            path: copy.clone(),
        },
    );
    state.shares.insert(sender, share);

    let request = async |files: &mut Files| {
        let request = FileRequest {
            event: card.event,
            offset: 0,
            via: vec![client.id()],
        };
        let recv = request.open(&out).await.unwrap();
        files.serve_folder(&incoming, request, accept(&incoming).await);
        recv
    };
    let denied = async |files: &mut Files| {
        let mut recv = request(files).await;
        assert_eq!(recv.read(&mut [0]).await.unwrap(), None);
        while let Some(result) = files.serving.join_next().await {
            result.unwrap();
        }
    };
    denied(&mut files).await;

    let state = files.folders.as_mut().unwrap();
    let _subscription = subscribe(state, &out, &incoming, genesis).await?;
    state.preferences.reshare = false;
    denied(&mut files).await;
    files.folders.as_mut().unwrap().preferences.reshare = true;

    // A private edit in the last chunk must prevent even the header being sent.
    let mut edited = bytes.clone();
    *edited.last_mut().unwrap() ^= 1;
    fs::write(&copy, edited)?;
    denied(&mut files).await;
    fs::write(&copy, bytes)?;

    let recv = request(&mut files).await;
    let store = Arc::new(BlobStore::open(dir.path().join("client"))?);
    let mut stage = Staged::new(store, card.blob, card.blob.size)?;
    assert_eq!(
        stage.receive_file(recv, 0, |_| Ok(())).await.unwrap(),
        card.blob
    );
    stage.verify_reviewed(&entry.file, entry.digest)?;

    // Between a listing update and refresh, the old copy is still indexed.
    // Only the revision changes: entry zero has the very same key and bytes.
    let state = files.folders.as_mut().unwrap();
    let renamed = listing("Renamed");
    assert_ne!(renamed.revision, state.copies[&card.event].revision);
    state.shares.insert(sender, renamed);
    denied(&mut files).await;
    Ok(())
}
