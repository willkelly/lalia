//! A posted film between the app, which holds a number, and the player,
//! which gets a stream for it (`backend/api/src/film.rs`).
#![cfg(unix)]
use std::fs;
use std::future::Future;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use lalia_api::api::files::*;
use lalia_api::api::folders::*;
use lalia_api::api::subtitles::*;
use lalia_api::api::voice::*;
use lalia_api::api::*;
use lalia_node::sync::folders::{FirstLook, Look};
use tokio::runtime::Runtime;

#[path = "support/player.rs"]
mod player;
use player::{read, take};
#[path = "support/subtitles.rs"]
mod subtitles;

fn waits<T>(future: Pin<&mut impl Future<Output = T>>) -> bool {
    let mut now = Context::from_waker(Waker::noop());
    matches!(future.poll(&mut now), Poll::Pending)
}

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);

fn ends<T>(run: &Runtime, what: &str, future: impl Future<Output = T>) -> T {
    let ended = run.block_on(async { tokio::time::timeout(LIMIT, future).await });
    ended.unwrap_or_else(|_| panic!("{what} does not end"))
}

async fn play(session: u64, key: FileKeyDto) -> Result<Option<FilmDto>, ApiError> {
    let id = do_prepare_film(session, key)?;
    let answer = do_film(session, id).await?;
    match answer.outcome {
        FilmOutcomeDto::Ready => assert_eq!(answer.film.as_ref().unwrap().id, id),
        FilmOutcomeDto::Stopped => assert!(answer.film.is_none()),
        FilmOutcomeDto::Dropped => panic!("the player never dropped this opening"),
    }
    Ok(answer.film)
}

#[test]
fn a_film_goes_to_one_player_and_every_wait_for_it_ends() {
    // Nothing below a hidden folder is shared.
    let mut dir = tempfile::Builder::new();
    let dir = dir.prefix("lalia").tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let (chat, mut a) = (founder.default_chat_id_hex, founder.session_id);
    // More than the store keeps in its table.
    let mut bytes: Vec<u8> = (0..1_u32 << 18).flat_map(u32::to_le_bytes).collect();
    bytes[..subtitles::HEAD.len()].copy_from_slice(subtitles::HEAD);
    fs::write(sub("film.mkv"), &bytes).unwrap();
    let file = choose_file(a, chat.clone(), sub("film.mkv"), true);
    let file = file.unwrap().unwrap();
    let post = |a, op: &str, files| {
        let sent = do_send_post(
            a,
            chat.clone(),
            op.into(),
            op.into(),
            op.into(),
            None,
            looked(a, files).unwrap(),
        );
        sent.unwrap().item.unwrap()
    };
    let item = post(a, "film", vec![file]);
    let words = post(a, "words", vec![]);
    let key = |item: &str| FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: item.to_owned(),
        part: 0,
    };
    let run = Runtime::new().unwrap();
    let open = |a| {
        ends(&run, "a click on Play", play(a, key(&item)))
            .unwrap()
            .unwrap()
    };

    assert_eq!(
        ends(&run, "a click on Play", play(a, key(&words))).unwrap(),
        None
    );
    // The close reaches the bridge before the asynchronous open starts.
    let abandoned = do_prepare_film(a, key(&item)).unwrap();
    drop_film(a, abandoned);
    let (first, second) = (open(a), open(a));
    ends(&run, "late open", do_film(a, abandoned)).unwrap_err();
    ends(&run, "unknown open", do_film(a, 0)).unwrap_err();
    assert!(take(a, abandoned).is_none());
    assert!(subtitles::lookup(a, abandoned, 0).is_none());
    ends(&run, "duplicate open", do_film(a, first.id)).unwrap_err();
    assert_eq!(first.size, bytes.len() as u64);
    let mut player = take(a, first.id).unwrap();
    assert!(take(a, first.id).is_none(), "two players for one film");
    // Neither closes a film that somebody else holds.
    for _ in 0..2 {
        drop_film(a, first.id);
        drop_film(a, second.id);
    }
    assert!(take(a, second.id).is_none());
    assert!(subtitles::lookup(a, second.id, 0).is_none());
    assert_eq!(
        read(&mut player, 1 << 19, 9).unwrap(),
        bytes[1 << 19..][..9]
    );
    let known = Some(FilmLoadDto {
        waits: false,
        at: (1 << 19) + 9,
        to: first.size,
    });
    let progress = do_film_load(a, first.id, None);
    assert_eq!(ends(&run, "after the read", progress).unwrap(), known);
    assert!(!ends(&run, "a closed film", do_film_gone(a, second.id)).unwrap());
    {
        let mut gone = pin!(do_film_gone(a, first.id));
        assert!(waits(gone.as_mut()), "the player still has it");
        let mut more = pin!(do_film_load(a, first.id, known));
        assert!(waits(more.as_mut()), "unchanged load reported twice");
        // The watcher took the task. Subtitle reads must still work, and
        // must not report a new loading position to the app.
        subtitles::check(a, first.id);
        let opening = do_prepare_subtitles(a, key(&item)).unwrap();
        let path = sub("local.vtt");
        fs::write(
            &path,
            "WEBVTT\n\n00:01.000 --> 00:03.000\nOne\n\n00:01.000 --> 00:04.000\nTwo\n",
        )
        .unwrap();
        let revision = do_choose_subtitle(a, opening, 0, Some(vec![path.clone()])).unwrap();
        let next = do_subtitle_state(a, opening, revision, Some(SubtitleStateDto::Loading));
        assert_eq!(
            ends(&run, "the file", next).unwrap(),
            Some(SubtitleStateDto::Ready)
        );
        fs::remove_file(path).unwrap();
        use subtitles::Item::{Line, Script};
        let wanted = vec![
            Script(2, vec![]),
            Line(1_000_000_000, 2_000_000_000, b"One".to_vec()),
            Line(1_000_000_000, 3_000_000_000, b"Two".to_vec()),
        ];
        assert_eq!(subtitles::file(a, opening, revision).unwrap(), wanted);
        let pair = do_prepare_subtitles(a, key(&item)).unwrap();
        let idx = sub("local.idx");
        let data = sub("Local.SUB");
        let header = "size: 320x180\npalette: 000000,111111,222222,333333,444444,555555,666666,777777,888888,999999,aaaaaa,bbbbbb,cccccc,dddddd,eeeeee,ffffff\n";
        let index = format!(
            "{header}file: ignored\nid: fr, index: 2\ntimestamp: 00:00:01:000, filepos: 0\n"
        );
        let packet = [0, 10, 0, 5, 1, 0, 0, 0, 5, 255];
        let bytes = [&[0, 0, 1, 0xbd, 0, 14, 0x80, 0, 0, 0x22][..], &packet].concat();
        let choose =
            || do_choose_subtitle(a, pair, 0, Some(vec![idx.clone(), data.clone()])).unwrap();
        let wait = |rev| {
            let next = do_subtitle_state(a, pair, rev, Some(SubtitleStateDto::Loading));
            ends(&run, "the pair", next).unwrap().unwrap()
        };
        for changed in [&idx, &data] {
            fs::write(&idx, &index).unwrap();
            fs::write(&data, &bytes).unwrap();
            let rev = choose();
            assert_eq!(wait(rev), SubtitleStateDto::Indexed);
            // A different file can have exactly the same length and date.
            let meta = fs::metadata(changed).unwrap();
            let replacement = sub("replacement");
            fs::write(&replacement, vec![0; usize::try_from(meta.len()).unwrap()]).unwrap();
            fs::File::options()
                .write(true)
                .open(&replacement)
                .unwrap()
                .set_modified(meta.modified().unwrap())
                .unwrap();
            fs::rename(replacement, changed).unwrap();
            assert_eq!(
                wait(do_subtitle_pictures(a, pair, rev, true).unwrap()),
                SubtitleStateDto::Gone
            );
        }
        fs::write(&idx, &index).unwrap();
        fs::write(&data, bytes).unwrap();
        let rev = choose();
        assert_eq!(wait(rev), SubtitleStateDto::Indexed);
        let streams = do_subtitle_streams(a, pair, rev).unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!((streams[0].index, streams[0].language.as_str()), (2, "fr"));
        assert!(subtitles::dvd(a, pair, rev, 2, 0).is_none());
        let ready = do_subtitle_pictures(a, pair, rev, true).unwrap();
        assert!(do_subtitle_pictures(a, pair, rev, true).is_err());
        assert_eq!(wait(ready), SubtitleStateDto::Ready);
        assert_eq!(do_subtitle_pictures(a, pair, ready, false).unwrap(), ready);
        fs::remove_file(&idx).unwrap();
        fs::remove_file(&data).unwrap();
        assert!(subtitles::file(a, pair, ready).is_none());
        assert!(subtitles::dvd(a, pair, ready, 1, 0).is_none());
        let head = || Script(5, header.as_bytes().to_vec());
        assert_eq!(
            subtitles::dvd(a, pair, ready, 2, 0).unwrap(),
            [head(), Line(0, 1_000_000_000, vec![])]
        );
        assert_eq!(
            subtitles::dvd(a, pair, ready, 2, 1_000_000_000).unwrap(),
            [head(), Line(1_000_000_000, u64::MAX, packet.to_vec())]
        );
        drop_subtitles(a, pair);
        assert!(subtitles::dvd(a, pair, ready, 2, 0).is_none());
        assert!(waits(more.as_mut()), "a subtitle moved the player's aim");
        drop(player);
        assert_eq!(ends(&run, "the last load", more).unwrap(), None);
        assert!(
            !ends(&run, "a closed film", gone).unwrap(),
            "only the player closed"
        );
        assert_eq!(subtitles::file(a, opening, revision).unwrap(), wanted);
        drop_subtitles(a, opening);
        assert!(subtitles::file(a, opening, revision).is_none());
    }
    assert!(subtitles::lookup(a, first.id, 0).is_none());

    // One that plays at the end of the session.
    let third = open(a);
    let mut player = take(a, third.id).unwrap();
    {
        let mut gone = pin!(do_film_gone(a, third.id));
        assert!(waits(gone.as_mut()));
        subtitles::check(a, third.id);
        close_session(a).unwrap();
        assert!(subtitles::lookup(a, third.id, 3).is_none());
        assert!(
            !ends(&run, "a closed film", gone).unwrap(),
            "only the session closed"
        );
    }
    read(&mut player, 0, 1).unwrap_err();
    assert!(!ends(&run, "a closed session", do_film_gone(a, third.id)).unwrap());
    let progress = do_film_load(a, third.id, None);
    assert_eq!(ends(&run, "a closed session", progress).unwrap(), None);

    // The store lost the bytes. The click waits until somebody has them.
    a = open_local_session(sub("a"), true).unwrap().session_id;
    let node = session_node(a).unwrap();
    run.block_on(node.files_ready()).unwrap();
    let mut removed = 0;
    for entry in fs::read_dir(dir.path().join("a/lalia.sqlite3-files/data")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "data") {
            fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    assert_eq!(removed, 1);
    {
        let mut rows = node.watch_files();
        let old = do_prepare_film(a, key(&item)).unwrap();
        let id = do_prepare_film(a, key(&item)).unwrap();
        let mut film = pin!(do_film(a, id));
        ends(&run, "the look at the disk", async {
            loop {
                let wanted = |row: &lalia_node::FileRow| row.bytes == lalia_node::Bytes::Wanted;
                if node.file_table().unwrap().iter().any(wanted) {
                    break;
                }
                tokio::select! {
                    film = &mut film => panic!("nothing to play, but {film:?}"),
                    changed = rows.changed() => changed.unwrap(),
                }
            }
        });
        // The earlier click reaches the node later. Closing that one
        // ends its call before any bytes come and leaves this one waiting.
        let mut earlier = pin!(do_film(a, old));
        assert!(waits(earlier.as_mut()));
        drop_film(a, old);
        assert_eq!(
            ends(&run, "abandoned open", earlier).unwrap(),
            FilmOpenDto {
                outcome: FilmOutcomeDto::Dropped,
                film: None
            }
        );
        assert!(take(a, old).is_none());
        drop_film(a, old);
        assert!(waits(film.as_mut()));
        let late = do_prepare_film(a, key(&item)).unwrap();
        do_cancel_file(a, key(&item)).unwrap();
        assert_eq!(
            ends(&run, "a click on Play", film).unwrap(),
            FilmOpenDto {
                outcome: FilmOutcomeDto::Stopped,
                film: None
            },
            "Cancel wins"
        );
        let answer = ends(&run, "Play claimed after Cancel", do_film(a, late)).unwrap();
        assert_eq!(answer.outcome, FilmOutcomeDto::Stopped);
        assert!(answer.film.is_none());
    }
    // Without a player, and without the bytes.
    let film = FilmIdDto {
        feature: FeatureDto::Chat,
        item: item.clone(),
        part: 0,
    };
    do_join_film(a, chat.clone(), film.clone()).unwrap();
    let voice = |wanted: &dyn Fn(&VoiceFrameDto) -> bool| {
        ends(&run, "voice", async {
            let mut last = 0;
            loop {
                let frame = next_voice(a, last).await.unwrap();
                if wanted(&frame) {
                    break frame;
                }
                last = frame.number;
            }
        })
    };
    let room = |frame: &VoiceFrameDto| Some(frame.mine.as_ref()?.film.as_ref()?.id.clone());
    voice(&|frame| room(frame) == Some(film.clone()));
    post(a, "more words", vec![]);
    do_withdraw_post(a, chat.clone(), "gone".into(), item.clone(), false).unwrap();
    let left = voice(&|frame| frame.mine.is_none());
    assert_eq!(left.notice.unwrap().kind, VoiceNoticeKindDto::FilmDeleted);
    assert_eq!(
        ends(&run, "a click on Play", play(a, key(&item))).unwrap(),
        None
    );

    // A permanent deletion ends the room even though no deleted row remains.
    let file = choose_file(a, chat.clone(), sub("film.mkv"), true)
        .unwrap()
        .unwrap();
    let item = post(a, "another film", vec![file]);
    let film = FilmIdDto {
        item: item.clone(),
        ..film
    };
    do_join_film(a, chat.clone(), film.clone()).unwrap();
    voice(&|frame| room(frame) == Some(film.clone()));
    let answer = do_withdraw_post(a, chat.clone(), "erase".into(), item.clone(), true).unwrap();
    assert!(answer.refusal.is_none(), "{answer:?}");
    let left = voice(&|frame| frame.mine.is_none());
    assert_eq!(left.notice.unwrap().kind, VoiceNoticeKindDto::FilmDeleted);
    assert_eq!(
        ends(&run, "deleted film", play(a, key(&item))).unwrap(),
        None
    );
    assert_eq!(fs::read(sub("film.mkv")).unwrap(), bytes);

    // The same with a film that only lies in a shared folder.
    fs::create_dir(dir.path().join("Films")).unwrap();
    fs::write(sub("Films/b.mp4"), &bytes[4..]).unwrap();
    do_start_folders(a, sub("Downloads")).unwrap();
    assert!(do_choose_folder(a, chat.clone(), sub("Films")).unwrap());
    let mut changed = node.watch_files();
    let mut until = |what: &str, done: &dyn Fn() -> bool| {
        ends(&run, what, async {
            while !done() {
                changed.changed().await.unwrap();
            }
        });
    };
    until("the first look", &|| {
        matches!(node.first_look(), Some(FirstLook::Reviewed(_)))
    });
    let shared = do_share_folder(a, "share".into()).unwrap().item.unwrap();
    let share = format!("{chat}{shared}");
    let hash = || {
        let (_, known, _) = node.known_shares()?.pop()?;
        known.files.first()?.file.hash
    };
    until("the look", &|| {
        let own = node.own_folders().unwrap();
        matches!(own[..], [ref own] if matches!(own.look, Look::Reading { left: 1 }))
    });
    // Nobody has read it yet, and it opens at once, straight from the folder.
    assert_eq!(hash(), None);
    let film_key = |hash| folder_film_key(share.clone(), "b.mp4".into(), hash).unwrap();
    let unread = film_key(None);
    let play_unread = || ends(&run, "Play on an unread film", play(a, unread.clone()));
    let early = [(); 2].map(|()| {
        let open = play_unread().unwrap().unwrap();
        assert_eq!(open.size, bytes.len() as u64 - 4);
        (open.id, take(a, open.id).unwrap())
    });
    let [(first, mut early), (second, mut late)] = early;
    let name = ends(&run, "its name", do_file_name(a, unread.clone())).unwrap();
    assert_eq!(name.as_deref(), Some("b.mp4"));
    let unknown = folder_film_key(share.clone(), "c.mp4".into(), None).unwrap();
    let opened = ends(&run, "a film that is not there", play(a, unknown));
    assert_eq!(opened.unwrap(), None);
    node.end_folder_minute();
    until("the list", &|| hash().is_some());
    let end = bytes.len() as u64 - 4;
    assert_eq!(
        read(&mut early, end - 9, 9).unwrap(),
        bytes[bytes.len() - 9..],
        "a film goes on when its file is read"
    );
    drop(early);
    assert!(!ends(&run, "a closed film", do_film_gone(a, first)).unwrap());
    let key = film_key(Some(hex::encode(hash().unwrap().as_bytes())));
    let film = FilmIdDto {
        feature: key.feature,
        item: key.item.clone(),
        part: key.part,
    };
    do_join_film(a, chat.clone(), film.clone()).unwrap();
    voice(&|frame| room(frame) == Some(film.clone()));
    let name = ends(&run, "its name", do_file_name(a, key.clone())).unwrap();
    assert_eq!(name.as_deref(), Some("b.mp4"));
    let open = ends(&run, "a click on Play", play(a, key.clone())).unwrap();
    let open = open.unwrap();
    assert_eq!(open.size, bytes.len() as u64 - 4);
    let mut player = take(a, open.id).unwrap();
    assert_eq!(
        read(&mut player, 1 << 19, 9).unwrap(),
        bytes[4..][1 << 19..][..9]
    );
    // The folder has the film no more, and nobody plays it here. The room
    // stays, and later the folder has it again.
    drop(player);
    assert!(!ends(&run, "a closed film", do_film_gone(a, open.id)).unwrap());
    let is_listed = |hash| {
        let own = node.own_folders().unwrap();
        if matches!(own[..], [ref own] if matches!(own.look, Look::Reading { .. })) {
            node.end_folder_minute();
        }
        let (_, known, _) = node.known_shares().unwrap().pop().unwrap();
        known.files.iter().any(|listed| listed.file.hash == hash)
    };
    let played = hash();
    fs::write(sub("Films/a.txt"), "a").unwrap();
    fs::rename(sub("Films/b.mp4"), sub("b.mp4")).unwrap();
    fs::write(sub("Films/b.mp4"), "another film").unwrap();
    assert!(
        read(&mut late, 0, 9).is_err(),
        "bytes of a file that the look did not find"
    );
    assert!(!ends(&run, "a film that has changed", do_film_gone(a, second)).unwrap());
    assert!(play_unread().is_err());
    fs::remove_file(sub("Films/b.mp4")).unwrap();
    do_look_again(a, share.clone()).unwrap();
    until("a list without the film", &|| !is_listed(played));
    assert_eq!(play_unread().unwrap(), None);
    ends(&run, "the use of the film", async {
        let mut changed = node.watch_files();
        while do_file_name(a, key.clone()).await.unwrap().is_some() {
            changed.changed().await.unwrap();
        }
    });
    fs::rename(sub("b.mp4"), sub("Films/b.mp4")).unwrap();
    do_look_again(a, share.clone()).unwrap();
    until("a list with the film", &|| is_listed(played));
    assert_eq!(room(&voice(&|_| true)), Some(film), "I was put out");
    let open = ends(&run, "a click on Play", play(a, key.clone())).unwrap();
    let open = open.unwrap();
    let mut player = take(a, open.id).unwrap();
    assert_eq!(read(&mut player, 0, 9).unwrap(), bytes[4..][..9]);
    let from_disk = play_unread().unwrap().unwrap();
    let mut late = take(a, from_disk.id).unwrap();
    assert_eq!(read(&mut late, 0, 9).unwrap(), bytes[4..][..9]);
    do_stop_folder(a, share.clone(), "stop".into()).unwrap();
    assert!(
        ends(
            &run,
            "an unread film without its folder",
            do_film_gone(a, from_disk.id)
        )
        .unwrap()
    );
    assert_eq!(play_unread().unwrap(), None);
    assert!(ends(&run, "a film without its folder", do_film_gone(a, open.id)).unwrap());
    let left = voice(&|frame| frame.mine.is_none());
    assert_eq!(left.notice.unwrap().kind, VoiceNoticeKindDto::FilmUnshared);
    assert_eq!(ends(&run, "a click on Play", play(a, key)).unwrap(), None);
    let unclaimed = do_prepare_film(a, unread.clone()).unwrap();
    stop_session(a).unwrap();
    ends(&run, "after stopping", do_film(a, unclaimed)).unwrap_err();
    do_prepare_film(a, unread).unwrap_err();
    close_session(a).unwrap();
}
