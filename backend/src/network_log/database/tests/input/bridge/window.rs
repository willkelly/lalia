use super::*;
use crate::network_discord::fixture::edit;
use lalia_core::{discord, signed};
use serde_json::json;

#[test]
fn cold_views_match_the_eager_mirror_and_recheck_selection_before_handoff() -> io::Result<()> {
    let roster = roster();
    let pages = observations(&roster);
    let mut mirror = crate::network_discord::Mirror::default();
    for (grant, signed) in &pages {
        mirror.insert(&roster, grant, signed)?;
    }
    audited(&roster, pages, |db, log, roster, archive| {
        let views = db.fixture_bridge(log, roster, archive, || {})?;
        assert_eq!(views, mirror.page(None, 100));
        assert_eq!(views[2]["deleted"], true);
        let mut changed = false;
        let result = db.fixture_bridge(log, roster, archive, || {
            File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(log.dir.join(STREAM))
                .unwrap()
                .write_all(&[42; 32])
                .unwrap();
            changed = true;
        });
        assert!(changed && result.is_err());
        assert!(
            db.fixture_bridge(log, roster, archive, || panic!())
                .is_err()
        );
        Ok(())
    })
}

#[test]
fn a_cross_source_collision_straddles_both_full_cursor_boundaries() -> io::Result<()> {
    let roster = roster();
    // 99 keys on each side, then two sources claiming the same ID.
    // Splitting by message alone would skip one in *both* directions.
    let rows: Vec<_> = (1..=199).map(deleted).collect();
    let mut pages: Vec<_> = rows
        .chunks(64)
        .map(|rows| page(&roster, 10, rows))
        .collect();
    let mut other = message(100);
    other["channel_id"] = "11".into();
    pages.push(page(&roster, 10, &[other]));
    audited(&roster, pages, |db, _, _, _| {
        let mut stmt = db
            .db
            .prepare(
                "SELECT channel,first IS NULL FROM bridge_winner WHERE message=? ORDER BY channel",
            )
            .unwrap();
        let pair = stmt
            .query_map([100u64.to_be_bytes()], |row| {
                Ok((u64::from_be_bytes(row.get(0)?), row.get::<_, bool>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(pair, [(8, true), (11, false)]);
        Ok(())
    })
}

#[test]
fn signed_sources_and_winners_use_the_full_unsigned_order() -> io::Result<()> {
    let roster = roster();
    let genesis = roster.pin().genesis;
    // A zero snowflake isn't a signed position, even as a tombstone.
    for field in ["message_id", "guild_id", "channel_id"] {
        let mut row = deleted(1);
        row[field] = "0".into();
        assert!(discord::sign(&key(10), genesis, &[row]).is_err(), "{field}");
    }
    const MAX: u64 = u64::MAX;
    let mut pages = Vec::new();
    for (guild, channel) in [(MAX, 1), (256, 255), (255, MAX), (1, 256), (255, 256)] {
        let rows = [1, 255, 256, MAX].map(|n| {
            let mut row = message(n);
            row["guild_id"] = guild.to_string().into();
            row["channel_id"] = channel.to_string().into();
            row
        });
        let signed = page(&roster, 10, &rows);
        for (observed, name) in [(MAX, "first"), (256, "second")] {
            let title = json!({"guild_id":guild.to_string(), "channel_id":channel.to_string(),
                               "observed_ms":observed, "channel_name":name});
            pages.push((
                signed.0.clone(),
                discord::sign_title(&key(10), genesis, &title).unwrap(),
            ));
        }
        pages.push(signed);
    }
    audited(&roster, pages, |db, _, _, _| {
        let sources = [(1, 256), (255, 256), (255, MAX), (256, 255), (MAX, 1)];
        let rows = db
            .db
            .prepare(
                "SELECT guild,channel,observed,title FROM bridge_source ORDER BY guild,channel",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    u64::from_be_bytes(r.get(0)?),
                    u64::from_be_bytes(r.get(1)?),
                    u64::from_be_bytes(r.get(2)?),
                    r.get::<_, String>(3)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows, sources.map(|(g, c)| (g, c, MAX, "first".into())));
        let rows = db
            .db
            .prepare(
                "SELECT message,guild,channel FROM bridge_winner ORDER BY message,guild,channel",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    u64::from_be_bytes(r.get(0)?),
                    u64::from_be_bytes(r.get(1)?),
                    u64::from_be_bytes(r.get(2)?),
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let expected: Vec<_> = [1, 255, 256, MAX]
            .into_iter()
            .flat_map(|id| sources.map(|(g, c)| (id, g, c)))
            .collect();
        assert_eq!(rows, expected);
        Ok(())
    })
}

#[test]
fn a_name_tie_is_not_a_text_dispute_and_late_edits_never_undo_deletion() -> io::Result<()> {
    let roster = roster();
    let instant = "2026-01-01T01:00:00Z";
    let mut renamed = message(3);
    renamed["author_name"] = "Z".repeat(256).into();
    let mut late = edit(2, "later", "2026-01-02T01:00:00Z");
    late["author_name"] = "Later".into();
    let pages = [
        page(
            &roster,
            10,
            &[edit(1, "a", instant), message(2), message(3)],
        ),
        page(&roster, 11, &[edit(1, "b", instant), deleted(2), renamed]),
        page(&roster, 12, &[late]),
    ];
    audited(&roster, pages, |db, _, _, _| {
        let rows = db
            .db
            .prepare(
                "SELECT first,row_number,identity_disputed,text_disputed,origin
             FROM bridge_winner ORDER BY message",
            )
            .unwrap()
            .query_map([], |r| {
                let bytes: Vec<u8> = r.get(4)?;
                let signed::Value::Array(fields) = signed::decode(&bytes).unwrap() else {
                    panic!()
                };
                let signed::Value::Text(name) = &fields[3] else {
                    panic!()
                };
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, bool>(3)?,
                    name.clone(),
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (Some(1), Some(0), false, true, "Ada".into()),
                (None, None, false, false, "Later".into()),
                (Some(1), Some(2), false, false, "Z".repeat(256)),
            ]
        );
        Ok(())
    })
}
