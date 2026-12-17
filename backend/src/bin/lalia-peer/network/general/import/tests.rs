use super::*;
use crate::network::{
    GENERAL_CHAT, configure_fixture, existing_identity,
    general::tests::{message, reopen},
};
use lalia_core::roster::{Account, Device};
use serde_json::json;

#[cfg(target_os = "linux")]
#[path = "sqlite.rs"]
mod sqlite;

#[cfg(target_os = "linux")]
#[path = "quarantine.rs"]
mod quarantine;

// Both posts are genuine. Only the first was witnessed at removal.
fn removed_author(
    directory: &mut Directory,
    key: &SigningKey,
    root: &SigningKey,
    archive: &Key,
    payload: &[u8],
) -> Result<[Vec<u8>; 2]> {
    let endpoint = SigningKey::from_bytes(&[3; 32]);
    let signing_key = SigningKey::from_bytes(&[4; 32]);
    let guest = Account::certify(
        directory.roster.network(),
        &SigningKey::from_bytes(&[1; 32]),
        &[Device {
            incarnation: [2; 32],
            endpoint: &endpoint,
            signing_key: &signing_key,
        }],
    )
    .unwrap();
    let roster = directory.roster.invite(key, guest).unwrap();
    let author = roster.active(endpoint.verifying_key().as_bytes()).unwrap();
    let mut writer = General::open(&roster).unwrap();
    let post = |room: &mut General, id| -> Result<Vec<u8>> {
        let envelope = Envelope {
            text: "discordMirror".into(),
            ts: Some(10),
            ..message(id)
        };
        let wire = room
            .compose_discord_carrier(&roster, &author, &signing_key, &envelope, payload.to_vec())
            .unwrap();
        let staged = room.stage(&roster, &wire, 11).unwrap();
        let object = Object::seal(directory.genesis(), staged.id(), &wire)?;
        staged.install();
        let (deposit, _) = Epochs::default().seal_with(
            object,
            roster.tip(),
            author.device,
            &signing_key,
            1,
            |_, _| Ok(None),
        )?;
        Ok(record(&deposit, 11, archive)?)
    };
    let before = post(&mut writer, "before")?;
    let (heads, _) = roster
        .removal_heads(author.account, &[writer.history()], None)
        .unwrap();
    let after = post(&mut writer, "after")?;
    directory.roster = roster.remove(root, author.account, &heads).unwrap();
    assert!(
        directory
            .roster
            .active(endpoint.verifying_key().as_bytes())
            .is_none()
    );
    Ok([before, after])
}

#[test]
fn import_counts_every_frame_but_selects_first_bodies_in_local_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()])?;
    let local = existing_identity(path)?.public();
    let (mut directory, key) = Directory::load(path, local)?;
    let (mut history, mut chat) = reopen(path, &directory, &key);
    let stale = directory.clone();
    let root = SigningKey::from_bytes(&fs::read(path.join("network.root"))?.try_into().unwrap());
    let signer = SigningKey::from_bytes(&[44; 32]);
    let scope = directory
        .roster
        .authorize_discord(&root, signer.verifying_key().to_bytes(), 7, &[8])
        .unwrap();
    let mut page = |ids: &[u64]| -> Result<Vec<u8>> {
        let rows: Vec<_> = ids.iter().map(|id| {
            if *id == 3 {
                json!({
                    "guild_id":"7", "channel_id":"8", "message_id":"3",
                    "author_id":"4", "author_name":"Ada", "content":"synthetic cold row",
                    "timestamp":"2026-01-01T00:00:00Z", "edited_timestamp":null,
                    "reference_id":null, "type":0, "flags":0, "attachments":[], "deleted":false,
                })
            } else {
                json!({"guild_id":"7","channel_id":"8","message_id":id.to_string(),"deleted":true})
            }
        }).collect();
        let signed = lalia_core::discord::sign(&signer, directory.genesis(), &rows).unwrap();
        chat.import_discord(
            &mut history,
            &directory,
            &key,
            &json!({
                "op":"discord-import", "chat":GENERAL_CHAT, "authorization":hex::encode(&scope),
                "signed":hex::encode(signed),
            }),
        )?;
        Ok(history.extensions.last().unwrap().clone())
    };
    let first = page(&[1, 2])?;
    let second = page(&[3, 4, 5])?;
    let saved = stored(&first)?;
    assert!(saved.archive.is_some());
    let a = saved.id;
    let b = stored(&second)?.id;
    let (bare, _) = Sealed::open(chat.genesis, a, &chat.archive, saved.packet, None)?;
    let original = record(&bare, saved.received - 1, &chat.archive)?;
    let verified = saved.verify(chat.genesis, &chat.archive, &chat.channel)?;
    let [before, after] = removed_author(
        &mut directory,
        &key,
        &root,
        &chat.archive,
        verified.post().discord.as_ref().unwrap(),
    )?;
    directory.publish(path, history.log.writer()?)?;
    let witnessed = stored(&before)?.id;
    let withdrawn = stored(&after)?.id;
    let mut receipt = vec![RECEIPT];
    receipt.extend(a);
    // Safe's receipt is absent from extensions. General's own receipt,
    // opaque records, an archive upgrade and a retry also consume ordinals.
    let safe = [1; 33];
    let opaque = [255, 0];
    let packets = [
        safe.as_slice(),
        &second,
        &original,
        &receipt,
        &opaque,
        &first,
        &first,
        &after,
        &before,
    ];
    history.log.writer()?.replace(packets)?;
    let mut history = History::inspect(&directory, history.log, local)?;
    let archive = &chat.archive;
    let walk = |directory: &Directory, history: &History| {
        Import::walk(directory, history, archive, |_, _, _, _| Ok(())).map(drop)
    };
    assert!(walk(&stale, &history).is_err());
    let controls = directory.roster.controls().len() - 1;
    assert!(controls >= 2);
    let start = controls as u64;
    let mut units = vec![];
    let mut posts = vec![];
    let mut import = Import::walk(
        &directory,
        &history,
        archive,
        |n, frame, input, verified| {
            assert_eq!(n, units.len() as u64);
            if n < start {
                assert!(matches!(frame, Frame::Control(_)));
            } else {
                let packet = packets[(n - start) as usize];
                assert_eq!(frame, Frame::Packet(packet));
            }
            units.push(input);
            if let Some(frame) = verified {
                posts.push((frame.post().event, frame.binding().is_some()));
            }
            Ok(())
        },
    )?;
    assert_eq!(&units[..controls], vec![1; controls]);
    assert_eq!(&units[controls..], [1, 3, 2, 1, 1, 2, 2, 2, 2]);
    assert_eq!(
        posts,
        [
            (b, true),
            (a, false),
            (a, true),
            (a, true),
            (withdrawn, true),
            (witnessed, true)
        ]
    );
    #[cfg(target_os = "linux")]
    {
        use lalia::network_log::{
            ProfileLock,
            database::{Candidate, Scope},
        };
        use std::os::unix::fs::PermissionsExt;
        let staging = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let lock = || ProfileLock::acquire(staging.path());
        let scope = Scope::member(&directory.roster, *local.as_bytes(), &key)?;
        let id = Candidate::create(lock()?, &scope)?;
        let mut candidate = Candidate::open(lock()?, &scope, id)?;
        let Journal::Open(log, Writer::Live) = &history.log else {
            panic!("expected a committed source")
        };
        let log = log.journal()?;
        candidate.stage_controls(&directory.roster)?;
        candidate.stage_general(log, &directory.roster, archive)?;
        candidate.stage_general_positions(log, &directory.roster, archive)?;
        candidate.close()?;
        let reopened = Candidate::open(lock()?, &scope, id)?;
        reopened.audit_general_positions(log, &directory.roster, archive)?;
        reopened.verify_general_floor(log, &directory.roster, archive)?;
        let mut eager = Chat::replay(path, &directory, &history)?;
        eager.channel.recheck(&directory.roster).map_err(invalid)?;
        sqlite::audit(&reopened, &eager, &directory, &history)?;
    }
    {
        let audit = &import;
        assert!(
            audit
                .positions()
                .eq([(start + 1, b), (start + 2, a), (start + 8, witnessed)])
        );
        assert!(audit.load(start + 7, withdrawn).is_err());
        let eager = Chat::review(path, &directory, &history)?
            .discord_carriers(&directory.roster)
            .unwrap();
        assert_eq!(eager.len(), 3);
        for (ordinal, id) in audit.positions() {
            let (_, expected) = eager.iter().find(|(event, _)| *event == id).unwrap();
            assert_eq!(&*audit.load(ordinal, id)?, expected);
        }
        assert!(audit.load(start + 2, b).is_err());
        assert!(audit.load(start + 5, a).is_err());
    }
    // A second valid wrapping cannot stand in for the indexed ordinal.
    import.carriers.get_mut(&(start + 2)).unwrap().1 = &second;
    assert!(import.load(start + 2, a).is_err());
    drop(import);
    history.extensions.swap(0, 1);
    assert!(walk(&directory, &history).is_err());
    history.extensions.swap(0, 1);
    history.extensions.push(receipt.clone());
    assert!(walk(&directory, &history).is_err());
    history.extensions.pop();
    let mut damaged = first.clone();
    *damaged.last_mut().unwrap() ^= 1;
    for invalid in [damaged, vec![RECEIPT, 0]] {
        history.log.writer()?.replace([&first, &invalid])?;
        history.extensions = vec![first.clone(), invalid];
        assert!(walk(&directory, &history).is_err());
    }
    history.log.writer()?.replace([&first])?;
    history.extensions = vec![first.clone()];
    walk(&directory, &history)?;
    history.log.suspend();
    assert!(walk(&directory, &history).is_err());
    Ok(())
}
