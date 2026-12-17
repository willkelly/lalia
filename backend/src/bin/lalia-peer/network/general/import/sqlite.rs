use super::*;
use lalia::network_log::{
    ProfileLock,
    database::{Candidate, ForwardSource, Scope},
};
use std::os::unix::fs::PermissionsExt;

pub(super) fn audit(
    db: &Candidate,
    chat: &Chat,
    directory: &Directory,
    history: &History,
) -> io::Result<()> {
    let Journal::Open(log, Writer::Live) = &history.log else {
        return Err(invalid("unavailable import source"));
    };
    let log = log.journal()?;
    let roster = &directory.roster;
    let originals = chat.records.keys().map(|&event| {
        Ok(ForwardSource {
            event,
            packet: indexed(history, &chat.records, &event)?,
            offered: chat.channel.offers(roster, &event)
                && chat.evidence(directory, &event).is_some(),
        })
    });
    db.audit_general_sources(
        log,
        roster,
        &chat.archive,
        originals,
        |event, binding, sequence| {
            let id = binding
                .grant
                .ok_or_else(|| invalid("missing sender grant"))?;
            if !matches!(chat.records[&event].evidence, Evidence::Grant(grant) if grant == id)
                || !chat.proofs.binds(&id, binding, sequence)
                || !chat.proofs.included_in(&id, sequence, roster)
            {
                return Ok(false);
            }
            chat.proofs.bytes(&id)?;
            Ok(true)
        },
    )
}

pub(super) fn compare(
    chat: &Chat,
    directory: &Directory,
    history: &History,
    key: &SigningKey,
) -> Result<()> {
    let staging = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let lock = || ProfileLock::acquire(staging.path());
    let scope = Scope::member(&directory.roster, *history.local.as_bytes(), key)?;
    let id = Candidate::create(lock()?, &scope)?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    let Journal::Open(log, Writer::Live) = &history.log else {
        panic!("expected a committed source")
    };
    let log = log.journal()?;
    db.stage_controls(&directory.roster)?;
    db.stage_general(log, &directory.roster, &chat.archive)?;
    db.close()?;
    audit(
        &Candidate::open(lock()?, &scope, id)?,
        chat,
        directory,
        history,
    )?;
    Ok(())
}
