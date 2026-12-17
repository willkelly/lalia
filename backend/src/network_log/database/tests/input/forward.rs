use super::*;
use crate::network_log::database::ForwardSource;

#[test]
fn only_the_first_deposit_can_be_compared_even_if_a_later_copy_is_eligible() -> io::Result<()> {
    let secret = key(4);
    let (tmp, scope, id, roster) = setup(&secret)?;
    let archive = Archive::fresh()?;
    let [bare, first, later, _] = copies(&roster, &archive)?;
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.append_batch(&[&bare, &first, &bare, &later])?;
    let mut db = reopen(tmp.path(), &scope, id)?;
    db.stage_general(&log, &roster, &archive)?;
    let room = General::open(&roster).unwrap();
    let binding = |wire| -> io::Result<_> {
        Ok(stored(wire)?
            .verify(roster.pin().genesis, &archive, &room)?
            .binding()
            .unwrap())
    };
    let event = stored(&first)?.id;
    let original = binding(&first)?;
    let replacement = binding(&later)?;
    assert_ne!(original.handle, replacement.handle);
    let audit = |packet: &[u8], offered, grant, count| {
        let expected = (0..count).map(|_| {
            Ok(ForwardSource {
                event,
                packet,
                offered,
            })
        });
        db.audit_general_sources(
            &log,
            &roster,
            &archive,
            expected,
            |target, binding, sequence| {
                assert_eq!((target, binding, sequence), (event, original, 1));
                Ok(binding == grant)
            },
        )
    };
    audit(&first, true, original, 1)?;
    audit(&first, false, replacement, 1)?;
    assert!(audit(&first, true, replacement, 1).is_err());
    assert!(audit(&first, false, original, 1).is_err());
    assert!(audit(&later, true, replacement, 1).is_err());
    assert!(audit(&bare, true, original, 1).is_err());
    assert!(audit(&first, true, original, 0).is_err());
    assert!(audit(&first, true, original, 2).is_err());
    Ok(())
}

#[test]
fn a_bare_post_and_an_exact_view_deposit_have_different_control_requirements() -> io::Result<()> {
    let secret = key(4);
    let base = founder(&secret);
    let changed = invite(&base, 10);
    let archive = Archive::fresh()?;
    let [bare, _, _, _] = copies(&base, &archive)?;
    let genesis = base.pin().genesis;
    let frame = stored(&bare)?.verify(genesis, &archive, &General::open(&base).unwrap())?;
    let event = frame.post().event;
    let (exact, _) = Epochs::default().seal_with(
        Object::seal(genesis, event, frame.inner())?,
        base.tip(),
        frame.post().grant.device,
        &secret,
        1,
        |_, _| Ok(None),
    )?;
    let exact = record(&exact, 20, &archive)?;
    for (roster, packet, allowed) in [
        (&base, &bare, true),
        (&changed, &bare, true),
        (&base, &exact, true),
        (&changed, &exact, false),
    ] {
        let (tmp, scope, id, _) = setup(&secret)?;
        let src = private_dir()?;
        let mut log = Log::open(src.path(), local(), roster.controls())?;
        log.append(packet)?;
        let mut db = reopen(tmp.path(), &scope, id)?;
        db.stage_controls(roster)?;
        db.stage_general(&log, roster, &archive)?;
        let audit = |offered| {
            db.audit_general_sources(
                &log,
                roster,
                &archive,
                [Ok(ForwardSource {
                    event,
                    packet,
                    offered,
                })],
                |_, _, _| panic!("no detached grant"),
            )
        };
        audit(allowed)?;
        assert!(audit(!allowed).is_err());
    }
    Ok(())
}
