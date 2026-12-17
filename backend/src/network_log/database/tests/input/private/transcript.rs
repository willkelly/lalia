use super::*;
use direct::Origin;
use lalia_core::roster::direct::{Draft, Post, gaps::Position, outbox::Outbox};
use serde_json::{Value, json};

mod dispatch;

struct Replay {
    blocked: std::collections::BTreeSet<Id>,
    packets: Vec<Vec<u8>>,
    post: Post,
    second: Option<Post>,
    outbox: Outbox,
    dispatch: Vec<DispatchFact>,
    disclosed: bool,
    expect_bad_dispatch: bool,
}

impl DirectHistory for Replay {
    fn dispatch(&self) -> io::Result<impl Iterator<Item = DispatchFact>> {
        assert!(
            !self.expect_bad_dispatch,
            "bad courier record reached comparison"
        );
        Ok(self.dispatch.iter().cloned())
    }

    fn preferences(&self) -> CourierPreferences {
        CourierPreferences {
            disclosed: self.disclosed,
            ..CourierPreferences::default()
        }
    }

    fn charges(&self) -> impl Iterator<Item = io::Result<direct::Charge>> {
        std::iter::empty()
    }

    fn originals(&self) -> impl Iterator<Item = &[u8]> {
        self.packets.iter().map(Vec::as_slice)
    }

    fn rows(&self) -> impl Iterator<Item = io::Result<DirectRow<'_>>> {
        std::iter::once(&self.post).chain(&self.second).map(|post| {
            Ok(DirectRow {
                peer: post.recipient,
                post,
                received: 90,
                origin: Origin::Local,
                via_courier: self.outbox.sent(&post.event),
                late: false,
                unread: false,
                watermark: (self.post.created, self.post.event),
            })
        })
    }

    fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    fn blocks(&self) -> io::Result<BlockHistory<'_>> {
        Ok(BlockHistory {
            legacy_prefix: true,
            blocked: &self.blocked,
            account: None,
        })
    }
}

impl Replay {
    fn new(roster: &Roster, secret: &SigningKey) -> Self {
        let recipient = roster.active(&key(11).verifying_key().to_bytes()).unwrap();
        let peer = roster.stable_account(&recipient.account).unwrap();
        let local = local();
        let author = roster.active(&local).unwrap();
        let wire = roster
            .sign_direct_draft(
                &local,
                secret,
                peer,
                Draft {
                    client: "client",
                    text: "synthetic local",
                    created: 12,
                    position: Position::first([2; 16]).next([7; 32]),
                },
            )
            .unwrap();
        let post = roster
            .restore_local_direct(author.account, author.device, &wire.into())
            .unwrap();
        let mut outbox = Outbox::default();
        outbox.append(post.event, peer);
        assert_eq!(outbox.committed(&post.event, [1; 32], false), Some(false));
        assert_eq!(outbox.committed(&post.event, [2; 32], true), Some(true));
        Self {
            blocked: Default::default(),
            packets: vec![],
            post,
            second: None,
            outbox,
            dispatch: Vec::new(),
            disclosed: false,
            expect_bad_dispatch: false,
        }
    }

    fn records(&self) -> Vec<Value> {
        let event = self.post.event;
        let text = json!({"text":{
            "origin":"local","received":90,"revision":self.post.revision,"device":self.post.device,
            "wire":hex::encode(&**self.post.local_wire().unwrap()),
        }});
        let receipt = |endpoint: u8, recipient: bool, via_courier: bool| {
            let endpoint = [endpoint; 32];
            json!({"delivered":{ "recipient":recipient, "event":event, "endpoint":endpoint,
                                 "via_courier":via_courier}})
        };
        let mut retry = text.clone();
        retry["text"]["received"] = 99.into();
        vec![
            text,
            receipt(1, false, false),
            retry,
            receipt(2, true, true),
            receipt(2, true, false),
            json!({"displayed":{"peer":self.post.recipient, "event":event}}),
        ]
    }

    fn write(
        &mut self,
        log: &mut Log,
        secret: &SigningKey,
        genesis: Id,
        records: Vec<Value>,
    ) -> io::Result<()> {
        let mut tip = [0; 32];
        let frames = Archive::direct(secret);
        self.packets.clear();
        for record in records {
            let clear =
                serde_json::to_vec(&json!({"critical":true,"requires":[],"record":record}))?;
            let sealed = frames.seal_local_frame(genesis, tip, &clear)?;
            self.packets
                .push([&[direct::PRIVATE], sealed.as_slice()].concat());
            tip = direct::next(tip, &sealed);
        }
        log.replace(&self.packets)?;
        anchor(&log.dir, secret, genesis, tip)
    }
}

#[test]
fn duplicate_text_and_acceptances_keep_first_attribution_and_all_originals() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let mut replay = Replay::new(&roster, &secret);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    replay.write(&mut log, &secret, roster.pin().genesis, replay.records())?;
    let archive = Archive::fresh()?;
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
    let audit = |db: &Candidate| db.audit_direct(&log, &roster, &archive, &secret, &replay);
    assert!(audit(&db).is_err());
    for drift in [
        "UPDATE direct_event SET first=first+2",
        "UPDATE direct_event SET received=99",
        "UPDATE direct_event SET sequence=x'ffffffffffffffff'",
        "UPDATE direct_event SET unread=1",
        "UPDATE direct_accept SET via_courier=0 WHERE via_courier=1",
        "UPDATE direct_accept SET recipient=1 WHERE recipient=0",
        "DELETE FROM direct_accept WHERE ordinal=(SELECT max(ordinal) FROM direct_accept)",
        "DELETE FROM direct_display",
    ] {
        db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
        audit(&db)?;
        assert_eq!(db.db.execute(drift, []).unwrap(), 1);
        assert!(audit(&db).is_err(), "{drift}");
    }
    db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
    assert!(audit(&db).is_err());
    Ok(())
}

#[test]
fn authenticated_frames_cannot_reorder_an_early_ack_or_relabel_a_writer() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let mut replay = Replay::new(&roster, &secret);
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    for change in [
        "early",
        "mirror",
        "remote",
        "courier",
        "wrong_thread",
        "bad_signature",
    ] {
        let mut records = replay.records();
        match change {
            "early" => records.swap(0, 1),
            "wrong_thread" => records[5]["displayed"]["peer"] = json!(vec![8; 32]),
            "bad_signature" => records[0]["text"]["wire"] = "ff".into(),
            _ => records[0]["text"]["origin"] = change.into(),
        }
        replay.write(&mut log, &secret, roster.pin().genesis, records)?;
        let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
        db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
        let before = db.ready()?;
        assert!(
            db.stage_direct(&log, &roster, &archive, &secret, &replay)
                .is_err(),
            "{change}"
        );
        assert_eq!(db.ready()?, before);
    }
    Ok(())
}
