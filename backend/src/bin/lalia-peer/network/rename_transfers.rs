//! Compare surviving routes with a fresh projection of the signed journal.
use super::*;
use hegel::{TestCase, generators as gs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    Current,
    Bare,
    Exact,
}

#[hegel::test(test_cases = 64, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn only_a_new_player_can_acquire_routes_after_detachment(tc: TestCase) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (_client, _server, connection, _remote) = runtime.block_on(async {
        let local = async || crate::tests::local(tempfile::tempdir().unwrap().path()).await;
        let (a, b) = tokio::join!(local(), local());
        let (out, incoming) = tokio::join!(a.connect(b.addr(), transport::ALPN), async {
            b.accept().await.unwrap().await.unwrap()
        });
        (a, b, out.unwrap(), incoming)
    });
    let _guard = runtime.enter();
    let event = [1; 32];
    let allowed = BTreeSet::from([event]);
    let denied = BTreeSet::new();
    let mut links = BTreeMap::new();
    let mut playback = Playback::default();
    let (routes, observer) = watch::channel(Sources::ready(&links));
    let verified = tc.draw(gs::booleans());
    let original = playback.cache.clone();
    playback.player = Some(Player {
        event,
        media: "film".into(),
        verified: Arc::new(AtomicBool::new(verified)),
        local: Arc::default(),
        routes: Some(routes),
        task: tokio::spawn(std::future::pending()),
    });
    // A revoked projection can recover. Once an actual denial is observed,
    // the original reader can never recover network access.
    let mut denied_once = false;
    let mut alive = true;
    for step in 0..16 {
        let previous = match &*observer.borrow() {
            Sources::Ready { epoch, .. } => Some(epoch.clone()),
            _ => None,
        };
        // Force a live route change without a new epoch, then generate
        // peer churn independently of the authorization transitions.
        let online = step == 0 || tc.draw(gs::booleans());
        links.clear();
        if online {
            links.insert(
                connection.remote_id(),
                Live::new(connection.clone(), oneshot::channel().0),
            );
        }
        let revoke = step != 0 && tc.draw(gs::booleans());
        playback.invalidate_except(if revoke { &denied } else { &allowed });
        if revoke && !denied_once {
            assert!(matches!(*observer.borrow(), Sources::Pending));
        }
        let permit = step == 0 || tc.draw(gs::booleans());
        let solo = tc.draw(gs::sampled_from(&[
            Some("film"),
            Some("film"),
            Some("other"),
            None,
        ]));
        denied_once |= !permit;
        alive &= !denied_once || (verified && solo == Some("film"));
        let detached = playback.refresh(if permit { &allowed } else { &denied }, &links, solo);
        assert_eq!(detached, alive && denied_once);
        assert_eq!(playback.player.is_some(), alive);
        assert_eq!(playback.playing(event), verified && !denied_once);
        if denied_once {
            assert!(matches!(*observer.borrow(), Sources::LocalOnly));
            assert!(observer.has_changed().is_err());
            if alive {
                assert!(!Arc::ptr_eq(&original, &playback.cache));
            }
        } else {
            let Sources::Ready { epoch, peers } = &*observer.borrow() else {
                panic!("authorized player lost its routes");
            };
            assert_eq!(peers.len(), usize::from(online));
            if online {
                assert_eq!(peers[0].stable_id(), connection.stable_id());
            }
            assert_eq!(Arc::ptr_eq(epoch, previous.as_ref().unwrap()), !revoke);
        }
    }
}

#[hegel::test(test_cases = 12, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn renaming_preserves_even_offers_bound_to_an_exact_roster_tip(tc: TestCase) {
    use Offer::*;
    let mut offers = [
        Current,
        Exact,
        Bare,
        tc.draw(gs::sampled_from(&[Current, Exact, Bare])),
    ];
    for index in (1..offers.len()).rev() {
        offers.swap(index, tc.draw(gs::integers::<usize>().max_value(index)));
    }
    let playing = tc.draw(gs::integers::<usize>().max_value(offers.len() - 1));
    let concurrent = tc.draw(gs::booleans());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
    let local = existing_identity(path).unwrap().public();
    let (directory, key) = Directory::load(path, local).unwrap();
    let mut session = paused::session(path, Arc::new(directory.clone())).unwrap();
    session.open_files();
    for (index, offer) in offers.iter().enumerate() {
        let message = Envelope {
            chat: GENERAL_CHAT.into(),
            id: format!("offer-{index}"),
            text: format!("movie-{index}.mp4"),
            reply: None,
            ts: Some(1),
            extensions: Default::default(),
        };
        // Even the exact same object has separate permissions per event.
        let file = FileObject {
            size: 42,
            ciphertext: [7; 32],
            key: [8; 32],
        };
        match offer {
            Current => session
                .general
                .as_mut()
                .unwrap()
                .submit_body(&mut session.history, &directory, &key, message, Some(file))
                .unwrap(),
            Bare | Exact => session.legacy_file(message, file, *offer == Exact),
        }
    }
    session.snapshot(None, None).unwrap();
    let events: Vec<_> = session
        .general
        .as_ref()
        .unwrap()
        .feed
        .ids()
        .copied()
        .collect();
    assert_eq!(events.len(), offers.len());
    let files = session.files.as_mut().unwrap();
    assert_eq!(files.permitted.len(), offers.len());
    let expected = files.permitted.clone();
    let mut routes = vec![];
    for &id in &events {
        // Observe the same cancellation channels as the network tasks
        // without depending on a race between dispatch and completion.
        let grant = files.grants.entry(id).or_default().subscribe();
        let (stop, stopped) = oneshot::channel();
        files
            .downloads
            .insert(id, Transfer::new(&files.cards[&id], 1, stop));
        routes.push((id, grant, stopped));
    }
    let request = |id| json!({"chat":GENERAL_CHAT,"sender":local.to_string(),"id":hex::encode(id)});
    files
        .stream(&request(events[playing]), &session.links)
        .unwrap();
    let player = files.playback.player.as_ref().unwrap();
    let observer = player.routes.as_ref().unwrap().subscribe();
    let epoch = match &*observer.borrow() {
        Sources::Ready { epoch, .. } => epoch.clone(),
        _ => panic!("new player should have routes"),
    };
    let mut next = directory.with_self_name(path, local, &key, "Left").unwrap();
    if concurrent {
        let right = directory
            .with_self_name(path, local, &key, "Right")
            .unwrap();
        let winner = right.iter(&directory.roster).next().unwrap();
        next = next
            .merge(&directory.roster, winner.revision(), winner.wire())
            .unwrap();
    }
    assert!(session.publish_names(next).unwrap());
    assert_eq!(directory.roster.tip(), session.directory.roster.tip());
    // Observe the original grants before a new projection can replace them.
    let files = session.files.as_mut().unwrap();
    assert_eq!(files.permitted, expected);
    for (id, grant, mut stopped) in routes {
        assert!(!grant.has_changed().unwrap());
        assert!(matches!(
            stopped.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(
            session
                .general
                .as_ref()
                .unwrap()
                .file_allowed(&session.directory, &id)
        );
    }
    let player = files.playback.player.as_ref().unwrap();
    match &*observer.borrow() {
        Sources::Ready { epoch: current, .. } => {
            assert!(expected.contains(&player.event));
            assert!(Arc::ptr_eq(&epoch, current));
        }
        _ => panic!("rename invalidated an authorized player"),
    }
    files.invalidate_routes();
    session.snapshot(None, None).unwrap();
    let files = session.files.as_mut().unwrap();
    assert_eq!(files.permitted, expected);
    for id in events {
        assert_eq!(
            files.stream(&request(id), &session.links).is_ok(),
            expected.contains(&id)
        );
    }
}
