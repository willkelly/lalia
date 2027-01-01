//! Local trial in doc/design/house.md. Only the test makes or chooses roots.
use super::*;
use folders::{do_choose_folder, do_share_folder, do_start_folders};
use lalia_node::sync::folders::{FirstLook, ListState, Look};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

type Roots = [(&'static str, usize); 3];
type Progress = [(String, usize); 3];
const CALIBRE: &str = "Calibre Library";
const SIZE: usize = 16_385;

#[test]
fn resume_three_shares() {
    trial([(CALIBRE, 480), ("Movies", 350), ("TV", 1_200)]);
}

#[test]
#[ignore = "large House trial; see doc/design/house.md"]
fn calibre_movies_and_tv() {
    trial([(CALIBRE, 4_860), ("Movies", 3_500), ("TV", 12_000)]);
}

fn path(i: usize) -> String {
    format!("part-{:04}/item-{i:05}.bin", i / 10)
}

// More than one 16 KiB block so the checks have to be saved too.
fn contents(name: &str, i: usize) -> Vec<u8> {
    let mut bytes = format!("{name} {i}").into_bytes();
    bytes.resize(SIZE, 0);
    bytes
}

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

fn prepare() -> tempfile::TempDir {
    // The walker refuses hidden ancestors, including the usual .tmp prefix.
    let temp = tempfile::Builder::new().prefix("house-").tempdir().unwrap();
    let dir = temp.path().to_str().unwrap();
    let service = create_profile(format!("{dir}/service"), "Trial".into(), true).unwrap();
    let home = format!("{dir}/house");
    let offer = export_join(service.session_id).unwrap();
    let ask = prepare_join(home.clone(), "House".into(), None, offer).unwrap();
    let joined = admit_member_device(service.session_id, ask).unwrap();
    close_session(service.session_id).unwrap();
    close_session(open_joined_session(home, joined, true).unwrap().session_id).unwrap();
    temp
}

fn start_folders(root: &Path) -> (SessionOpenDto, Arc<Node>) {
    let dir = root.to_str().unwrap();
    let session = open_local_session(format!("{dir}/house"), true).unwrap();
    let id = session.session_id;
    let node = session_node(id).unwrap();
    do_start_folders(id, format!("{dir}/downloads")).unwrap();
    (session, node)
}

fn trial(roots: Roots) {
    if let Ok(stage) = std::env::var("HOUSE_READ") {
        read(roots, &stage);
        return;
    }
    let start = Instant::now();
    let temp = prepare();
    let mut dirs = Vec::new();
    for (name, count) in roots {
        let root = temp.path().join(name);
        fs::create_dir(&root).unwrap();
        dirs.push(root.clone());
        for i in 0..count {
            let file = root.join(path(i));
            if i % 10 == 0 {
                let part = file.parent().unwrap();
                fs::create_dir(part).unwrap();
                dirs.push(part.to_owned());
            }
            fs::write(&file, contents(name, i)).unwrap();
            mode(&file, 0o444);
        }
    }
    for dir in &dirs {
        mode(dir, 0o555);
    }
    eprintln!("setup {:?}", start.elapsed());
    let run = |stage: &str| {
        // These are the two halves of one test. Label their output so the
        // landing count sees only the parent harness's result.
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .args(["--include-ignored", "--nocapture"])
            .env("HOUSE_READ", stage)
            .current_dir(temp.path())
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();
        for line in String::from_utf8_lossy(&child.stdout).lines() {
            eprintln!("{stage}: {line}");
        }
        child.status.success()
    };
    let passed = run("first") && run("restart");
    for dir in &dirs {
        assert!(dir.metadata().unwrap().permissions().readonly());
        mode(dir, 0o755);
    }
    assert!(passed);
    assert!(temp.path().join("complete").exists());
    for (name, count) in roots {
        let root = temp.path().join(name);
        assert_eq!(root.read_dir().unwrap().count(), count / 10);
        for i in 0..count {
            let file = root.join(path(i));
            if i % 10 == 0 {
                assert_eq!(file.parent().unwrap().read_dir().unwrap().count(), 10);
            }
            assert!(file.metadata().unwrap().permissions().readonly());
            assert_eq!(fs::read(file).unwrap(), contents(name, i));
        }
    }
}

fn share(session: &SessionOpenDto, node: &Node, root: &Path, name: &str, count: usize) {
    let id = session.session_id;
    let chat = session.default_chat_id_hex.clone();
    let chosen = root.join(name).into_os_string().into_string().unwrap();
    let mut changes = node.watch_files();
    assert!(do_choose_folder(id, chat, chosen).unwrap());
    loop {
        changes.borrow_and_update();
        match node.first_look().unwrap() {
            FirstLook::Looking { .. } => wait(changes.changed()).unwrap(),
            FirstLook::Refused(reason) => panic!("{name}: {reason}"),
            FirstLook::Reviewed(review) => {
                assert_eq!(review.name, name);
                assert_eq!(review.files, count as u64);
                assert_eq!(review.bytes, (count * SIZE) as u64);
                assert_eq!(review.unread, 0);
                assert_eq!(review.left_out, Default::default());
                break;
            }
        }
    }
    let answer = do_share_folder(id, name.to_owned()).unwrap();
    assert!(answer.refusal.is_none(), "{answer:?}");
}

fn progress(node: &Node, root: &Path, roots: Roots) -> Progress {
    let own = node.own_folders().unwrap();
    assert_eq!(own.len(), roots.len());
    roots.map(|(name, count)| {
        let folder = own
            .iter()
            .find(|f| Path::new(&f.share.root) == root.join(name))
            .unwrap();
        assert_eq!(folder.problem, None);
        assert!(!folder.silent);
        let left = match folder.look {
            Look::Reading { left } => left + folder.unread,
            Look::Quiet => folder.unread,
            Look::Looking { .. } | Look::Away => panic!("{name}: {:?}", folder.look),
        };
        (hex::encode(&folder.share.share), count - left)
    })
}

fn read(roots: Roots, stage: &str) {
    let start = Instant::now();
    let root = std::env::current_dir().unwrap();
    let (session, node) = start_folders(&root);
    let id = session.session_id;
    if stage == "first" {
        for (name, count) in roots {
            share(&session, &node, &root, name, count);
        }
    }
    wait(node.looks_end()).unwrap();
    let before = progress(&node, &root, roots);
    eprintln!(
        "{stage}: walks {:?}, ready {:?}",
        start.elapsed(),
        before.each_ref().map(|p| p.1)
    );
    let reading = Instant::now();
    if stage == "first" {
        assert_eq!(before.each_ref().map(|p| p.1), [0, 0, 0]);
        let mut changes = node.watch_files();
        node.end_folder_minute();
        loop {
            changes.borrow_and_update();
            let saved = progress(&node, &root, roots);
            let [calibre, movies, tv] = saved.each_ref().map(|p| p.1);
            if tv >= roots[2].1 / 2 {
                assert!(tv > 0 && tv < roots[2].1);
                eprintln!("stop at {CALIBRE}={calibre} Movies={movies} TV={tv}");
                fs::write("checkpoint", postcard::to_allocvec(&saved).unwrap()).unwrap();
                break;
            }
            wait(changes.changed()).unwrap();
        }
    } else {
        let saved: Progress = postcard::from_bytes(&fs::read("checkpoint").unwrap()).unwrap();
        for (now, old) in before.iter().zip(saved) {
            assert_eq!(now.0, old.0);
            // A batch may finish between observing progress and closing.
            assert!(now.1 >= old.1);
        }
        assert!(before[2].1 < roots[2].1);
        node.end_folder_minute();
        wait(node.looks_end()).unwrap();
        assert_eq!(
            progress(&node, &root, roots).map(|p| p.1),
            roots.map(|p| p.1)
        );
        wait(node.lists_read()).unwrap();
        let shares = node.known_shares().unwrap();
        assert_eq!(shares.len(), roots.len());
        for ((name, count), (key, _)) in roots.into_iter().zip(before) {
            let (_, share, _) = shares
                .iter()
                .find(|(k, ..)| hex::encode(&k.1) == key)
                .unwrap();
            assert_eq!(share.state.name, name);
            assert_eq!(share.list, ListState::Here);
            assert_eq!(share.files.len(), count);
            let list = share.state.list.unwrap();
            assert_eq!(list.files, count as u64);
            assert_eq!(list.bytes, (count * SIZE) as u64);
            eprintln!("{name}: {} entries, {} list bytes", list.files, list.size);
            // The local view can have hashes that have yet to go out in a list.
            assert!(
                share.told == share.files,
                "{name}: incomplete published list"
            );
            for (i, listed) in share.told.iter().enumerate() {
                let bytes = contents(name, i);
                assert_eq!(listed.file.path, path(i));
                assert_eq!(listed.file.size, bytes.len() as u64);
                assert_eq!(
                    listed.file.hash.unwrap().as_bytes(),
                    &lalia_node::blake3_hash(&bytes)
                );
            }
        }
        fs::write("complete", []).unwrap();
    }
    eprintln!("{stage}: read and check {:?}", reading.elapsed());
    drop(node);
    close_session(id).unwrap();
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|s| s.starts_with("VmHWM:")).unwrap();
    eprintln!("{stage}: through close {:?}, {peak}", start.elapsed());
}

#[test]
fn house_shares_the_disk_mounted_by_the_operator() {
    // Slow, stalled and growing reads, with no publication in between.
    // Advance the same monotonic times that drive the operator's reports.
    let now = tokio::time::Instant::now();
    let mut meter = media::Meter::default();
    assert!(!meter.due(now, true));
    assert!(!meter.due(now + std::time::Duration::from_secs(599), true));
    let first = now + std::time::Duration::from_secs(600);
    assert!(meter.due(first, true));
    assert_eq!(
        meter.report(first, true, 6_000_000_000, Some(576_000_000_000)),
        "10.00 MB/s; about 16 h left"
    );
    let stalled = first + media::INTERVAL;
    assert!(meter.due(stalled, true));
    assert_eq!(
        meter.report(stalled, true, 6_000_000_000, Some(580_000_000_000)),
        "0.00 MB/s; finish unknown"
    );
    let end = stalled + std::time::Duration::from_secs(5);
    assert!(meter.due(end, false));
    assert_eq!(
        meter.report(end, false, 6_500_000_000, Some(0)),
        "100.00 MB/s; finished"
    );
    assert!(!meter.due(end, false));
    // A channel with no sender reports its standstill just once. A
    // different queue or the first byte brings the deadline back.
    let mut channels = media::Channels::default();
    let mut transfer = lalia_node::sync::files::Transfers {
        pending: true,
        ..Default::default()
    };
    assert!(channels.due(now, transfer, true));
    channels.rate(now, transfer, Some(100));
    for n in 1..600 {
        assert!(!channels.due(now + std::time::Duration::from_secs(n), transfer, false));
    }
    assert!(channels.due(first, transfer, false));
    assert_eq!(
        channels.rate(first, transfer, Some(100)),
        "0.00 MB/s; finish unknown"
    );
    assert_eq!(channels.next_report(), None);
    assert!(!channels.due(stalled, transfer, false));
    transfer.queue_change += 1;
    assert!(!channels.due(stalled, transfer, false));
    let again = stalled + media::INTERVAL;
    assert_eq!(channels.next_report(), Some(again));
    assert!(channels.due(again, transfer, false));
    channels.rate(again, transfer, Some(200));
    transfer.downloaded += 1;
    assert!(!channels.due(again, transfer, false));
    assert_eq!(channels.next_report(), Some(again + media::INTERVAL));
    transfer.pending = false;
    transfer.queue_change += 1;
    assert!(channels.due(again, transfer, false));
    channels.rate(again, transfer, Some(0));
    assert!(!channels.due(again, transfer, false));
    assert_eq!(channels.next_report(), None);
    let temp = prepare();
    let home = temp.path().join("house");
    let root = temp.path().join("Movies");
    let library = root.join("Family.PhotosLibrary");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("private"), b"private").unwrap();
    let mut log = Vec::new();
    for (disk, name) in [(b"A", "first.bin"), (b"B", "second.bin")] {
        fs::write(root.join(name), disk).unwrap();
        let session = open_local_session(home.to_str().unwrap().to_owned(), true).unwrap();
        let id = session.session_id;
        let node = session_node(id).unwrap();
        node.set_folder_volume(&root, Some(disk));
        // A local founder assigns General a random ID. The service derives it.
        let general = parse_hex32("chat_id", &session.default_chat_id_hex).unwrap();
        let chat = AudienceId::from_bytes(general);
        let mount = config::Mount {
            root: root.clone(),
            name: "Movies".into(),
        };
        let start = media::Media::start(&node, chat, home.clone(), vec![mount], &mut log);
        let mut media = wait(start).unwrap();
        let mut changes = node.watch_files();
        wait(media.advance(&node, &mut log)).unwrap();
        if disk == b"A" {
            // The first start asks to share it. On restart the share is saved.
            while matches!(node.first_look(), Some(FirstLook::Looking { .. })) {
                wait(changes.changed()).unwrap();
            }
            // A report wake between review and publication cannot start the share.
            wait(media.report(&node, &node.own_folders().unwrap(), &mut log)).unwrap();
            assert!(node.own_folders().unwrap().is_empty());
            assert!(matches!(node.first_look(), Some(FirstLook::Reviewed(_))));
            wait(media.advance(&node, &mut log)).unwrap();
            let report = String::from_utf8_lossy(&log);
            assert!(
                report.ends_with("libraries or apps skipped: 1\n"),
                "{report}"
            );
        }
        wait(node.looks_end()).unwrap();
        node.end_folder_minute();
        wait(node.looks_end()).unwrap();
        let Some(folder) = node.own_folders().unwrap().pop() else {
            panic!("expected a saved share: {}", String::from_utf8_lossy(&log));
        };
        assert_eq!(folder.problem, None);
        let reading = wait(node.folder_reading(&folder.share)).unwrap();
        assert_eq!((reading.files, reading.ready), (1, 1));
        assert_eq!(
            (reading.bytes, reading.ready_bytes, reading.read_bytes),
            (1, 1, 1)
        );
        node.look_again((folder.share.chat, folder.share.share));
        wait(node.looks_end()).unwrap();
        wait(node.lists_read()).unwrap();
        let shares = node.known_shares().unwrap();
        let [(_, share, _)] = shares.as_slice() else {
            panic!("expected one share: {}", String::from_utf8_lossy(&log));
        };
        assert_eq!(share.list, ListState::Here);
        assert_eq!(share.told.len(), 1);
        let file = &share.told[0].file;
        assert_eq!(file.path, name);
        assert_eq!(
            file.hash.unwrap().as_bytes(),
            &lalia_node::blake3_hash(disk)
        );
        drop(node);
        close_session(id).unwrap();
        fs::remove_file(root.join(name)).unwrap();
    }
}

#[test]
fn a_failed_read_cannot_remove_a_share_from_a_frame() {
    let temp = prepare();
    let root = temp.path();
    let library = root.join(CALIBRE);
    fs::create_dir(&library).unwrap();
    fs::write(library.join("book.epub"), contents(CALIBRE, 0)).unwrap();
    let (session, node) = start_folders(root);
    let id = session.session_id;
    share(&session, &node, root, CALIBRE, 1);
    wait(node.looks_end()).unwrap();
    wait(node.lists_read()).unwrap();
    let rt = get_session(id).unwrap();
    let mut reader = Reader::default();
    let failed = |_: &Node| Err("disk".to_owned());
    let first = rt.frame_with(&mut reader, 0, failed).unwrap().unwrap();
    assert!(!first.folders.unwrap().known);
    let frame = rt.frame(&mut reader, 0).unwrap().unwrap();
    let folders = frame.folders.unwrap();
    assert_eq!(folders.shared.len(), 1);
    assert_eq!(folders.shared[0].name, CALIBRE);

    // A lost frame needs the whole view, even if the disk now fails.
    let again = rt.frame_with(&mut reader, 0, failed).unwrap().unwrap();
    assert_eq!(again.folders.as_ref(), Some(&folders));
    show_windows(id, 1, vec![], vec![]).unwrap();
    let end = rt.frame_with(&mut reader, again.number, |node| {
        let poison =
            || node.inspect_sync(|_, _, _, _| std::panic::resume_unwind(Box::new("planted")));
        assert!(std::panic::catch_unwind(AssertUnwindSafe(poison)).is_err());
        folders::shared(node)
    });
    assert_eq!(end.unwrap_err(), Ended::Fault);
    assert_eq!(reader.folders, folders);
    drop(rt);
    drop(node);
    close_session(id).unwrap();
}

#[test]
fn changing_metadata_does_not_hold_up_books() {
    let temp = prepare();
    let root = temp.path();
    let library = root.join(CALIBRE);
    fs::create_dir(&library).unwrap();
    let book = contents(CALIBRE, 0);
    let cover = contents(CALIBRE, 1);
    let mut ready = vec![("book.epub", &book[..]), ("cover.jpg", &cover[..])];
    for (path, bytes) in &ready {
        fs::write(library.join(path), bytes).unwrap();
    }
    let mut metadata = contents(CALIBRE, 2);
    let db = library.join("metadata.db");
    fs::write(&db, &metadata).unwrap();

    let (session, node) = start_folders(root);
    share(&session, &node, root, CALIBRE, 3);
    wait(node.looks_end()).unwrap();
    let minute = || {
        node.end_folder_minute();
        wait(node.looks_end()).unwrap();
        let mut own = node.own_folders().unwrap();
        assert_eq!(own.len(), 1);
        let folder = own.pop().unwrap();
        assert_eq!(folder.look, Look::Quiet);
        assert_eq!(folder.problem, None);
        assert_eq!(folder.unread, 0);
        folder
    };
    let published = |expected: &[(&str, &[u8])]| {
        wait(node.lists_read()).unwrap();
        let shares = node.known_shares().unwrap();
        let [(_, share, _)] = shares.as_slice() else {
            panic!("expected one share");
        };
        assert_eq!(share.list, ListState::Here);
        assert_eq!(share.told.len(), expected.len());
        for (listed, &(path, bytes)) in share.told.iter().zip(expected) {
            let file = &listed.file;
            assert_eq!(file.path, path);
            assert_eq!(file.size, bytes.len() as u64);
            let hash = lalia_node::blake3_hash(bytes);
            assert_eq!(file.hash.unwrap().as_bytes(), &hash);
        }
    };

    for byte in 1..=3 {
        // Change the size even if the filesystem reports the same timestamp.
        metadata.push(byte);
        fs::write(&db, &metadata).unwrap();
        assert_eq!(minute().written, ["metadata.db"]);
        published(&ready);
    }

    let folder = minute();
    assert!(folder.written.is_empty());
    // Ask for the updated list now instead of waiting for the next hourly list.
    node.look_again((folder.share.chat, folder.share.share));
    wait(node.looks_end()).unwrap();
    ready.push(("metadata.db", &metadata));
    published(&ready);
    drop(node);
    close_session(session.session_id).unwrap();
}

#[test]
fn an_oversized_folder_keeps_its_last_good_list_on_restart() {
    let temp = prepare();
    let root = temp.path();
    let tv = root.join("TV");
    fs::create_dir(&tv).unwrap();
    let bytes = contents("TV", 0);
    let hash = lalia_node::blake3_hash(&bytes);
    fs::write(tv.join("first.bin"), &bytes).unwrap();

    let published = |node: &Node| {
        wait(node.lists_read()).unwrap();
        let shares = node.known_shares().unwrap();
        let [(key, share, _)] = shares.as_slice() else {
            panic!("expected one share");
        };
        assert_eq!(share.list, ListState::Here);
        assert_eq!(share.told.len(), 1);
        let file = &share.told[0].file;
        assert_eq!(file.path, "first.bin");
        assert_eq!(file.hash.unwrap().as_bytes(), &hash);
        (key.clone(), share.state.list.unwrap())
    };
    let (session, node) = start_folders(root);
    share(&session, &node, root, "TV", 1);
    wait(node.looks_end()).unwrap();
    node.end_folder_minute();
    wait(node.looks_end()).unwrap();
    let before = published(&node);
    drop(node);
    close_session(session.session_id).unwrap();

    // Let the next walk find 20,001 files, with no intervening notices.
    for i in 1..=20_000 {
        fs::write(tv.join(format!("{i}.bin")), []).unwrap();
    }
    let (session, node) = start_folders(root);
    wait(node.looks_end()).unwrap();
    let own = node.own_folders().unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].look, Look::Quiet);
    assert_eq!(
        own[0].problem.as_deref(),
        Some("This folder has more than 20,000 files. Share a folder inside it.")
    );
    assert_eq!(published(&node), before);
    drop(node);
    close_session(session.session_id).unwrap();
}
