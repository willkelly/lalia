use super::*;

#[hegel::test(test_cases = 12)]
fn later_bare_copies_cannot_replace_a_quarantined_deposit(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let before = tc.draw(gs::integers::<usize>().max_value(3));
    let after = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let split = tc.draw(
        gs::integers::<usize>()
            .min_value(1)
            .max_value(before + after + 1),
    );
    check_quarantine(before, after, split).unwrap();
}

fn check_quarantine(before: usize, after: usize, split: usize) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()])?;
    let local = existing_identity(path)?.public();
    let (directory, key) = Directory::load(path, local)?;
    let (mut history, mut chat) = reopen(path, &directory, &key);
    chat.submit(&mut history, &directory, &key, message("synthetic"))?;
    let valid = history.extensions.last().unwrap().clone();
    let saved = stored(&valid)?;
    let event = saved.id;
    let original = saved.verify(chat.genesis, &chat.archive, &chat.channel)?;
    let binding = original.binding().unwrap();
    let grant = binding.grant.unwrap();
    // Genuine signature, different epoch key referencing the original
    // detached proof. The conflict is unknowable until that file returns.
    let (conflict, _) = Epochs::default().seal_with(
        Object::seal(chat.genesis, event, original.inner())?,
        directory.roster.tip(),
        binding.device,
        &key,
        original.post().sequence,
        |_, _| Ok(Some(grant)),
    )?;
    let deposit = record(&conflict, 20, &chat.archive)?;
    let (bare, _) = Sealed::open(chat.genesis, event, &chat.archive, saved.packet, None)?;
    let bare = record(&bare, 10, &chat.archive)?;
    let path_to_grant = path.join("network.epochs").join(hex::encode(grant));
    let proof = fs::read(&path_to_grant)?;
    fs::remove_file(&path_to_grant)?;
    let mut packets = vec![&bare; before];
    packets.push(&deposit);
    history.log.writer()?.replace(&packets)?;
    let mut history = History::inspect(&directory, history.log, local)?;
    let mut pending = Chat::replay(path, &directory, &history)?;
    pending
        .channel
        .recheck(&directory.roster)
        .map_err(invalid)?;
    assert!(matches!(pending.records[&event].evidence, Evidence::Grant(id) if id == grant));
    assert!(pending.evidence(&directory, &event).is_none());
    sqlite::compare(&pending, &directory, &history, &key)?;
    packets.extend(vec![&bare; after]);
    packets.push(&valid);
    history.log.writer()?.replace(&packets[..split])?;
    history = History::inspect(&directory, history.log, local)?;
    let mut prefix = Chat::replay(path, &directory, &history)?;
    prefix.channel.recheck(&directory.roster).map_err(invalid)?;
    sqlite::compare(&prefix, &directory, &history, &key)?;
    history.log.writer()?.replace(&packets)?;
    let history = History::inspect(&directory, history.log, local)?;
    fs::write(path_to_grant, proof)?;
    let mut eager = Chat::replay(path, &directory, &history)?;
    eager.channel.recheck(&directory.roster).map_err(invalid)?;
    assert!(matches!(
        eager.records[&event].evidence,
        Evidence::Quarantined
    ));
    assert_eq!(indexed(&history, &eager.records, &event)?, deposit);
    assert!(eager.evidence(&directory, &event).is_none());
    sqlite::compare(&eager, &directory, &history, &key)?;
    Ok(())
}
