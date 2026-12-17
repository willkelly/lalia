use super::*;
use lalia_core::history::channel::native_chat;

#[test]
fn search_keeps_the_signed_scope_order_and_first_locator_after_restart() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let archive = Archive::fresh()?;
    let mut room = General::open(&roster).unwrap();
    let grant = roster.active(&local()).unwrap();
    let compose = |room: &General, id: &str, chat: &str, text: &str| {
        let post = Envelope {
            id: id.into(),
            chat: chat.into(),
            text: text.into(),
            ts: Some(10),
            reply: None,
            extensions: Default::default(),
        };
        if id == "create" {
            room.compose_channel_create(&roster, &grant, &secret, &post)
                .unwrap()
        } else {
            room.compose(&roster, &grant, &secret, &post).unwrap()
        }
    };
    let first = compose(&room, "first", GENERAL_CHAT, "River é🦊x \"中文\" OR * % _");
    let twin = compose(&room, "fork", GENERAL_CHAT, "also River \"中文\" 🦊");
    let first = save(&mut room, &roster, &archive, &first)?;
    let twin = save(&mut room, &roster, &archive, &twin)?;
    let last = compose(&room, "last", GENERAL_CHAT, "River river e\u{301}🦊x");
    let last = save(&mut room, &roster, &archive, &last)?;
    let create = compose(&room, "create", GENERAL_CHAT, "studio");
    let create = save(&mut room, &roster, &archive, &create)?;
    let chat = native_chat(&stored(&create)?.id);
    let native = compose(&room, "native", &chat, "before\0River after");
    let native = save(&mut room, &roster, &archive, &native)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    // Arrival, signed depth, and wall time are deliberately different.
    log.append_batch(&[&native, &last, &first, &create, &first, &twin])?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    assert!(
        db.audit_general_search(&log, &roster, &archive, GENERAL_CHAT, "River")
            .is_err()
    );
    db.rebuild_general_search(&log, &roster, &archive)?;
    db.close()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert_eq!(
        db.audit_general_search_until(&log, &roster, &archive, GENERAL_CHAT, "River", stop)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    db.audit_general_search_until(
        &log,
        &roster,
        &archive,
        GENERAL_CHAT,
        "🦊",
        Default::default(),
    )?;
    let mut docs = db
        .db
        .prepare("SELECT id,event,chat FROM search_doc ORDER BY id")
        .unwrap();
    let actual = docs
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Id>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        actual,
        [
            (0, stored(&native)?.id, chat.clone()),
            (1, stored(&last)?.id, GENERAL_CHAT.to_owned()),
            (2, stored(&first)?.id, GENERAL_CHAT.to_owned()),
            (5, stored(&twin)?.id, GENERAL_CHAT.to_owned()),
        ]
    );
    let hits =
        |chat: &str, literal: &str| db.fixture_matches(&log, &roster, &archive, chat, literal);
    let mut tied = [stored(&first)?.id, stored(&twin)?.id];
    tied.sort_unstable();
    assert_eq!(
        hits(GENERAL_CHAT, "River")?,
        [stored(&last)?.id, tied[1], tied[0]]
    );
    assert_eq!(hits(GENERAL_CHAT, "river")?, [stored(&last)?.id]);
    assert_eq!(hits(GENERAL_CHAT, "\"中文\"")?, [tied[1], tied[0]]);
    assert_eq!(hits(GENERAL_CHAT, "é🦊x")?, [stored(&first)?.id]);
    assert_eq!(hits(&chat, "River")?, [stored(&native)?.id]);
    assert_eq!(hits(&chat, "e\0R")?, [stored(&native)?.id]);
    assert!(hits(GENERAL_CHAT, "RIVER")?.is_empty());
    assert!(hits(&chat, "中文")?.is_empty());
    for literal in [
        "River",
        "river",
        "RIVER",
        "é🦊x",
        "e\u{301}🦊x",
        "🦊",
        "中文",
        "\"中文\"",
        "\" OR *",
        "OR * % _",
        "NEAR(a b)",
        "Riv\0",
        "studio",
        &"é".repeat(128),
    ] {
        db.audit_general_search(&log, &roster, &archive, GENERAL_CHAT, literal)?;
    }
    for literal in ["\0", "e\0R", "River after", "River", "studio", "中文"] {
        db.audit_general_search(&log, &roster, &archive, &chat, literal)?;
    }
    for literal in ["", &"é".repeat(129)] {
        assert_eq!(
            db.audit_general_search(&log, &roster, &archive, &chat, literal)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    Ok(())
}

#[test]
fn content_and_fts_must_agree_with_replay_even_if_they_agree_with_each_other() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let archive = Archive::fresh()?;
    let [bare, original, _, _] = copies(&roster, &archive)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.append_batch(&[&bare, &original])?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    let audit =
        |db: &Candidate| db.audit_general_search(&log, &roster, &archive, GENERAL_CHAT, "receipt");
    for drift in [
        "INSERT INTO search_fts(search_fts) VALUES('delete-all')",
        "UPDATE search_doc SET body='synthetic replacement';
         INSERT INTO search_fts(search_fts) VALUES('rebuild')",
        "UPDATE search_doc SET depth=zeroblob(8)",
        "UPDATE search_doc SET chat='#wrong'",
        "UPDATE search_doc SET id=1; INSERT INTO search_fts(search_fts) VALUES('rebuild')",
        "DELETE FROM search_doc; INSERT INTO search_fts(search_fts) VALUES('rebuild')",
    ] {
        db.rebuild_general_search(&log, &roster, &archive)?;
        audit(&db)?;
        db.db.execute_batch(drift).unwrap();
        assert!(audit(&db).is_err(), "{drift}");
    }
    db.rebuild_general_search(&log, &roster, &archive)?;
    audit(&db)?;
    let settled = fs::read(tmp.path().join(WITNESS))?;
    db.db
        .execute_batch("UPDATE general_event SET deposit=NULL")
        .unwrap();
    assert!(audit(&db).is_err());
    assert!(db.rebuild_general_search(&log, &roster, &archive).is_err());
    assert!(fs::read(tmp.path().join(WITNESS))? == settled);
    Ok(())
}

#[hegel::test(test_cases = 20)]
fn interrupted_rebuild_never_selects_half_a_search_index(tc: TestCase) {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret).unwrap();
    let archive = Archive::fresh().unwrap();
    let [bare, first, _, _] = copies(&roster, &archive).unwrap();
    let src = private_dir().unwrap();
    let mut log = Log::open(src.path(), local(), roster.controls()).unwrap();
    log.append_batch(&[&bare, &first]).unwrap();
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    db.stage_general(&log, &roster, &archive).unwrap();
    let stop = tc.draw(gs::integers::<usize>().max_value(STEPS.len() - 1));
    let mut step = 0;
    let fail = db.rebuild_search(&log, &roster, &archive, |at| {
        assert_eq!(at, STEPS[step]);
        if step == stop {
            return Err(io::ErrorKind::Interrupted.into());
        }
        step += 1;
        Ok(())
    });
    assert_eq!(fail.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(db);
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    let audit =
        |db: &Candidate| db.audit_general_search(&log, &roster, &archive, GENERAL_CHAT, "receipt");
    db.audit_general(&log, &roster, &archive).unwrap();
    assert_eq!(
        audit(&db).is_ok(),
        STEPS[..=stop].contains(&Boundary::Committed)
    );
    db.rebuild_general_search(&log, &roster, &archive).unwrap();
    audit(&db).unwrap();
}
