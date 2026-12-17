use super::{
    writer::{STEPS, invite, setup},
    *,
};
use crate::{
    network_log::{
        Log,
        database::{input::Head, writer::Boundary},
    },
    network_seal::{
        Epochs, Key as Archive, Object, Sealed,
        frame::{RECEIPT, STREAM, record, stored},
    },
};
use lalia_core::{Envelope, GENERAL_CHAT, history::channel::General};

mod bridge;
mod commands;
mod floor;
mod forward;
mod position;
mod private;
mod safe;
mod search;

fn save(
    room: &mut General,
    roster: &Roster,
    archive: &Archive,
    wire: &[u8],
) -> io::Result<Vec<u8>> {
    let post = room.restore(wire, 11).unwrap();
    let id = post.id();
    post.install();
    let genesis = roster.pin().genesis;
    let packet = Object::seal(genesis, id, wire)?.wrap(archive)?;
    let (bare, _) = Sealed::open(genesis, id, archive, &packet, None)?;
    record(&bare, 11, archive)
}

fn local() -> Id {
    key(2).verifying_key().to_bytes()
}

fn copies(roster: &Roster, archive: &Archive) -> io::Result<[Vec<u8>; 4]> {
    let room = General::open(roster).unwrap();
    let author = roster.active(&local()).unwrap();
    let genesis = roster.pin().genesis;
    let inner = room
        .compose(
            roster,
            &author,
            &key(4),
            &Envelope {
                id: "original".into(),
                chat: GENERAL_CHAT.into(),
                text: "synthetic first receipt".into(),
                ts: Some(10),
                reply: None,
                extensions: Default::default(),
            },
        )
        .unwrap();
    let event = room.inspect(&inner).unwrap().event;
    let deposit = |time, signer: &SigningKey| {
        let (object, _) = Epochs::default().seal_with(
            Object::seal(genesis, event, &inner)?,
            roster.tip(),
            author.device,
            signer,
            1,
            |_, _| Ok(Some([9; 32])),
        )?;
        record(&object, time, archive)
    };
    let original = deposit(3, &key(4))?;
    let (bare, _) = Sealed::open(genesis, event, archive, stored(&original)?.packet, None)?;
    Ok([
        record(&bare, 17, archive)?,
        original,
        deposit(-4, &key(4))?,
        deposit(2, &key(5))?,
    ])
}

#[test]
fn preserve_first_body_and_deposit_and_audit_every_occurrence() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, base) = setup(&secret)?;
    let roster = invite(&base, 10);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    let [bare, first, later, _] = copies(&roster, &archive)?;
    let event = stored(&bare)?.id;
    let receipt = [&[RECEIPT][..], &event].concat();
    log.append_batch(&[
        bare.as_slice(),
        &receipt,
        &first,
        &later,
        &bare,
        &receipt,
        &[255, 0],
    ])?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    assert!(db.stage_general(&log, &base, &archive).is_err());
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)?;
    db.close()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    let witness = fs::read(tmp.path().join(WITNESS))?;
    db.stage_general(&log, &roster, &archive)?;
    assert!(db.stage_controls(&invite(&roster, 20)).is_err());
    assert!(db.audit_general(&log, &roster, &Archive::fresh()?).is_err());
    assert!(fs::read(tmp.path().join(WITNESS))? == witness);
    let actual: (i64, i64, i64) = db
        .db
        .query_row(
            "SELECT first,received,deposit FROM general_event WHERE event=?",
            [event],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(actual, (1, 17, 3));
    let other = private_dir()?;
    let mut grown = Log::open(other.path(), local(), roster.controls())?;
    log.import_prefix(local(), roster.controls(), |_, frame| {
        if let crate::network_log::Frame::Packet(packet) = frame {
            grown.append(packet)?;
        }
        Ok(())
    })?;
    grown.append(&first)?;
    assert!(db.stage_general(&grown, &roster, &archive).is_err());
    assert!(fs::read(tmp.path().join(WITNESS))? == witness);
    db.close()?;
    for drift in [
        "UPDATE general_event SET first=3,received=3",
        "UPDATE general_event SET deposit=4",
        "UPDATE general_event SET deposit=NULL",
        "UPDATE general_event SET sequence=zeroblob(8)",
        "DELETE FROM general_event",
        "DELETE FROM general_receipt WHERE ordinal=6",
        "INSERT INTO general_receipt VALUES(7,zeroblob(32))",
        "UPDATE input SET control=0 WHERE ordinal=0",
        "DELETE FROM input WHERE ordinal=7",
        "INSERT INTO input VALUES(8,0,x'ff')",
    ] {
        let copy = private_dir()?;
        for name in [DATABASE, ENVELOPE, WITNESS] {
            fs::copy(tmp.path().join(name), copy.path().join(name))?;
        }
        let db = reopen(copy.path(), &scope, id)?;
        db.audit_general(&log, &roster, &archive)?;
        db.db.execute_batch(drift).unwrap();
        assert!(
            db.audit_general(&log, &roster, &archive).is_err(),
            "{drift}"
        );
    }
    let db = reopen(tmp.path(), &scope, id)?;
    db.db
        .execute_batch("UPDATE input SET wire=x'ff' WHERE ordinal=7")
        .unwrap();
    drop(db);
    assert!(reopen(tmp.path(), &scope, id).is_err());
    Ok(())
}

#[test]
fn wrong_endpoint_unsigned_upgrade_or_short_receipt_never_select_a_batch() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let archive = Archive::fresh()?;
    let [bare, first, _, wrong] = copies(&roster, &archive)?;
    let src = private_dir()?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    let witness = fs::read(tmp.path().join(WITNESS))?;
    let mut other = Log::open(src.path(), [7; 32], roster.controls())?;
    other.append(&first)?;
    assert!(db.stage_general(&other, &roster, &archive).is_err());
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.append(&first)?;
    assert!(Scope::member(&roster, local(), &key(2)).is_err());
    let mut broken = first.clone();
    *broken.last_mut().unwrap() ^= 1;
    for bad in [wrong, broken, vec![RECEIPT, 0]] {
        log.replace([&bare, &first, &bad])?;
        assert!(db.stage_general(&log, &roster, &archive).is_err());
        assert!(Head::read(&db.db)?.is_none());
        assert!(fs::read(tmp.path().join(WITNESS))? == witness);
    }
    Ok(())
}

#[test]
fn endpoint_alone_cannot_import_before_the_member_was_certified() -> io::Result<()> {
    let secret = key(12);
    let base = founder(&key(4));
    let roster = invite(&base, 10);
    let endpoint = key(11).verifying_key().to_bytes();
    let scope = Scope::member(&roster, endpoint, &secret)?;
    let tmp = private_dir()?;
    let id = create(tmp.path(), &scope)?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_controls(&base)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), endpoint, base.controls())?;
    log.checkpoint()?;
    let archive = Archive::fresh()?;
    assert!(db.stage_general(&log, &base, &archive).is_err());
    assert!(Head::read(&db.db)?.is_none());
    log.adopt(roster.controls())?;
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)
}

#[test]
fn a_partial_batch_chain_resumes_only_against_the_exact_selected_source() -> io::Result<()> {
    let secret = key(4);
    let archive = Archive::fresh()?;
    let [bare, first, later, _] = copies(&founder(&secret), &archive)?;
    // The tiny packets reach the row limit. The large ones cross 4 MiB
    // once framing is counted. In both cases the upgrade is in batch two.
    for (packet, count) in [(vec![255], 4095), (vec![255; 65536], 63)] {
        let (tmp, scope, id, roster) = setup(&secret)?;
        let src = private_dir()?;
        let mut log = Log::open(src.path(), local(), roster.controls())?;
        let mut packets = vec![packet.as_slice(); count];
        packets.insert(0, &bare);
        if packet.len() > 1 {
            packets.push(&packet);
        }
        packets.extend([first.as_slice(), &later]);
        log.append_batch(&packets)?;
        let mut db = reopen(tmp.path(), &scope, id)?;
        let mut commits = 0;
        let result = db.copy_general(&log, &roster, &archive, |at| {
            if at == Boundary::Committed {
                commits += 1;
            }
            if at == Boundary::Applied && commits == 1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        drop(db);
        let mut db = reopen(tmp.path(), &scope, id)?;
        assert_eq!(
            Head::read(&db.db)?.unwrap().next,
            i64::try_from(count + 1).unwrap()
        );
        assert!(db.audit_general(&log, &roster, &archive).is_err());
        let other = private_dir()?;
        let mut changed = Log::open(other.path(), local(), roster.controls())?;
        packets.pop();
        changed.append_batch(&packets)?;
        let witness = fs::read(tmp.path().join(WITNESS))?;
        assert!(db.stage_general(&changed, &roster, &archive).is_err());
        assert!(fs::read(tmp.path().join(WITNESS))? == witness);
        db.stage_general(&log, &roster, &archive)?;
        db.close()?;
        reopen(tmp.path(), &scope, id)?.audit_general(&log, &roster, &archive)?;
    }
    Ok(())
}

#[hegel::test(test_cases = 30)]
fn restart_and_retry_select_exact_batches_across_bare_and_signed_copies(tc: TestCase) {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret).unwrap();
    let archive = Archive::fresh().unwrap();
    let [bare, first, later, _] = copies(&roster, &archive).unwrap();
    let packets = [&bare, &first, &later];
    let input = tc.draw(
        gs::vecs(gs::integers::<usize>().max_value(2))
            .min_size(1)
            .max_size(12),
    );
    let src = private_dir().unwrap();
    let mut log = Log::open(src.path(), local(), roster.controls()).unwrap();
    log.append_batch(&input.iter().map(|&i| packets[i]).collect::<Vec<_>>())
        .unwrap();
    let stop = tc.draw(gs::integers::<usize>().max_value(STEPS.len() - 1));
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    let mut step = 0;
    let result = db.copy_general(&log, &roster, &archive, |at| {
        assert_eq!(at, STEPS[step]);
        if step == stop {
            return Err(io::ErrorKind::Interrupted.into());
        }
        step += 1;
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(db.audit_general(&log, &roster, &archive).is_err());
    drop(db);
    let mut db = reopen(tmp.path(), &scope, id).unwrap();
    assert_eq!(
        db.audit_general(&log, &roster, &archive).is_ok(),
        STEPS[..=stop].contains(&Boundary::Committed)
    );
    db.stage_general(&log, &roster, &archive).unwrap();
    let (received, deposit): (i64, Option<i64>) = db
        .db
        .query_row("SELECT received,deposit FROM general_event", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(received, [17, 3, -4][input[0]]);
    assert_eq!(
        deposit,
        input
            .iter()
            .position(|&i| i != 0)
            .map(|n| i64::try_from(n).unwrap())
    );
}
