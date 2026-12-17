//! Offline, body-free DM projection. The oracle is the peer's complete
//! read-only reduction, including policy records we do not project here.
use super::*;
use direct::{Delivered, Displayed, Origin, Text};
use lalia_core::roster::direct::{Post, gaps::Position, inbox::Inbox, outbox::Outbox};
use serde::Deserialize;
use std::collections::BTreeMap;

/// A supported, complete peer replay of this exact locked history.
pub trait DirectHistory {
    fn originals(&self) -> impl Iterator<Item = &[u8]>;
    /// Ascending stable account, then signed creation time and event.
    fn rows(&self) -> impl Iterator<Item = io::Result<DirectRow<'_>>>;
    fn outbox(&self) -> &Outbox;
    fn blocks(&self) -> io::Result<BlockHistory<'_>>;
    fn preferences(&self) -> CourierPreferences;
    /// Ascending stable sender, then active charges in first arrival order.
    fn charges(&self) -> impl Iterator<Item = io::Result<direct::Charge>>;
    /// Deadlines and waiting by (expiry,event), choices by (event,courier),
    /// next positions by courier, jobs by (courier,position), then the tail.
    fn dispatch(&self) -> io::Result<impl Iterator<Item = DispatchFact>>;
}

pub struct DirectRow<'a> {
    pub peer: Id,
    pub post: &'a Post,
    pub received: i64,
    pub origin: Origin,
    pub via_courier: bool,
    pub late: bool,
    pub unread: bool,
    pub watermark: (i64, Id),
}

struct Event {
    first: i64,
    peer: Id,
    created: i64,
    received: i64,
    origin: Origin,
    revision: Id,
    device: Id,
    position: Option<Position>,
    late: bool,
    via_courier: bool,
}

impl Event {
    fn matches(&self, expected: &DirectRow<'_>, thread: &Thread) -> bool {
        let post = expected.post;
        self.peer == expected.peer
            && self.created == post.created
            && self.received == expected.received
            && self.origin == expected.origin
            && self.revision == post.revision
            && self.device == post.device
            && self.position == post.position
            && self.via_courier == expected.via_courier
            && self.late == expected.late
            && thread.inbox.unread((post.created, post.event)) == expected.unread
            && thread.watermark == expected.watermark
    }
}

#[derive(Default)]
struct Thread {
    watermark: (i64, Id),
    inbox: Inbox,
}

#[derive(Default)]
struct Projection {
    events: BTreeMap<Id, Event>,
    threads: BTreeMap<Id, Thread>,
    accepts: Vec<(i64, Delivered)>,
    marks: Vec<(i64, Displayed)>,
    outbox: Outbox,
    dispatch: dispatch::Dispatch,
}

impl Candidate {
    fn direct_projection(
        &self,
        db: &Connection,
        roster: &Roster,
        chain: &Chain,
        history: &impl DirectHistory,
    ) -> io::Result<(Projection, blocks::Policy)> {
        let [owner, device, local, _] = self.member;
        let mut policy = blocks::Policy::new(self.genesis, owner, local);
        let mut projection = Projection::default();
        chain.compare(db, history.originals(), |ordinal, clear| {
            let frame: direct::Frame = serde_json::from_slice(clear).map_err(|_| invalid())?;
            let kind = frame.kind().map_err(|reason| match reason {
                direct::Pause::Damaged => invalid(),
                direct::Pause::Unsupported => io::ErrorKind::Unsupported.into(),
            })?;
            policy.observe(roster, ordinal, &frame, kind)?;
            projection.dispatch.observe(ordinal, &frame, kind)?;
            match kind {
                Some("text") => {
                    let text = Text::deserialize(&frame.record["text"]).map_err(|_| invalid())?;
                    let post = roster
                        .restore_direct(text.revision, text.device, &text.wire)
                        .ok_or_else(invalid)?;
                    let peer = text.origin.peer(owner, device, &post).ok_or_else(invalid)?;
                    projection.insert(ordinal, peer, post, text.received, text.origin);
                }
                Some("delivered") => {
                    let ack = Delivered::deserialize(&frame.record["delivered"])
                        .map_err(|_| invalid())?;
                    // Never reorder acceptances after a later local event.
                    if projection
                        .outbox
                        .committed(&ack.event, ack.endpoint, ack.recipient)
                        .ok_or_else(invalid)?
                    {
                        let event = projection.events.get_mut(&ack.event).ok_or_else(invalid)?;
                        event.via_courier = ack.via_courier;
                        projection.dispatch.settle(ack.event, event.received)?;
                    }
                    projection.accepts.push((ordinal, ack));
                }
                Some("displayed") => {
                    let mark = Displayed::deserialize(&frame.record["displayed"])
                        .map_err(|_| invalid())?;
                    let event = projection
                        .events
                        .get(&mark.event)
                        .filter(|e| e.peer == mark.peer)
                        .ok_or_else(invalid)?;
                    let thread = projection.threads.get_mut(&mark.peer).ok_or_else(invalid)?;
                    let key = (event.created, mark.event);
                    thread.watermark = thread.watermark.max(key);
                    thread.inbox.display(key, None);
                    projection.marks.push((ordinal, mark));
                }
                _ => {}
            }
            Ok(())
        })?;
        if &projection.outbox != history.outbox()
            || !projection.dispatch.facts().eq(history.dispatch()?)
        {
            return Err(invalid());
        }
        policy.check(history)?;
        Ok((projection, policy))
    }

    /// Stage only in an isolated candidate. No text or receipt exposure.
    pub fn stage_direct(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        history: &impl DirectHistory,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let chain = self.private_chain(&source, key)?;
        let old = self.ready()?;
        let (head, (projection, policy)) =
            self.with_audited_general(log, roster, archive, &source, |s| {
                Ok((
                    s.head,
                    self.direct_projection(s.db, roster, &chain, history)?,
                ))
            })?;
        self.commit(
            old,
            roster,
            Some(head),
            |_| Ok(()),
            |tx| {
                chain.compare(tx, history.originals(), |_, _| Ok(()))?;
                policy.write(tx)?;
                policy.compare(tx)?;
                policy.pickup.write(tx)?;
                policy.pickup.compare(tx, history)?;
                projection.write(tx)?;
                projection.compare(tx, history)?;
                source.recheck(log)
            },
        )?;
        source.recheck(log)
    }

    pub fn audit_direct(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        key: &SigningKey,
        history: &impl DirectHistory,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let chain = self.private_chain(&source, key)?;
        self.with_audited_general(log, roster, archive, &source, |s| {
            let (projection, policy) = self.direct_projection(s.db, roster, &chain, history)?;
            policy.compare(s.db)?;
            policy.pickup.compare(s.db, history)?;
            projection.compare(s.db, history)
        })
    }
}

pub(super) fn clear(db: &Connection) -> io::Result<()> {
    dispatch::clear(db)?;
    db.execute_batch(
        "DELETE FROM direct_display; DELETE FROM direct_accept; DELETE FROM direct_event;",
    )
    .map_err(sql)
}

fn origin(value: Origin) -> &'static str {
    match value {
        Origin::Local => "local",
        Origin::Mirror => "mirror",
        Origin::Remote => "remote",
        Origin::Courier => "courier",
    }
}

impl Projection {
    fn insert(&mut self, first: i64, peer: Id, post: Post, received: i64, origin: Origin) {
        let std::collections::btree_map::Entry::Vacant(slot) = self.events.entry(post.event) else {
            return;
        };
        let thread = self.threads.entry(peer).or_default();
        let key = (post.created, post.event);
        match origin {
            Origin::Local => {
                self.outbox.append(post.event, peer);
                self.dispatch.local(post.event, received);
            }
            Origin::Mirror => (),
            Origin::Remote | Origin::Courier => thread.inbox.record(key, post.text().len(), None),
        }
        slot.insert(Event {
            first,
            peer,
            created: post.created,
            received,
            origin,
            revision: post.revision,
            device: post.device,
            position: post.position,
            late: key < thread.watermark,
            via_courier: origin == Origin::Courier,
        });
    }

    fn write(&self, db: &Connection) -> io::Result<()> {
        clear(db)?;
        let mut insert = db
            .prepare("INSERT INTO direct_event VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)")
            .map_err(sql)?;
        for (id, event) in &self.events {
            let hint = event.position.map(Position::parts);
            let unread = self.threads[&event.peer].inbox.unread((event.created, *id));
            insert
                .execute(rusqlite::params![
                    id,
                    event.first,
                    event.peer,
                    event.created,
                    event.received,
                    origin(event.origin),
                    event.revision,
                    event.device,
                    hint.map(|p| p.0),
                    hint.map(|p| p.1.to_be_bytes()),
                    hint.and_then(|p| p.2),
                    event.late,
                    unread
                ])
                .map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO direct_accept VALUES(?,?,?,?,?)")
            .map_err(sql)?;
        for (n, a) in &self.accepts {
            insert
                .execute((n, a.event, a.endpoint, a.recipient, a.via_courier))
                .map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO direct_display VALUES(?,?,?)")
            .map_err(sql)?;
        for (n, m) in &self.marks {
            insert.execute((n, m.peer, m.event)).map_err(sql)?;
        }
        self.dispatch.write(db)?;
        db.execute("UPDATE private_head SET projected=1", [])
            .map_err(sql)?;
        Ok(())
    }

    fn compare(&self, db: &Connection, history: &impl DirectHistory) -> io::Result<()> {
        self.dispatch.compare(db)?;
        for table in ["direct_event", "direct_accept", "direct_display"] {
            integrity(db, table)?;
        }
        if db
            .query_row(
                "SELECT projected FROM private_head WHERE singleton=1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(sql)?
            != 1
        {
            return Err(invalid());
        }
        let mut read = db.prepare(
            "SELECT event,first,peer,created,received,origin,revision,device,run,sequence,previous,late,unread,
             (SELECT via_courier FROM direct_accept a WHERE a.event=e.event AND recipient=1 ORDER BY ordinal LIMIT 1)
             FROM direct_event e INDEXED BY direct_order ORDER BY peer,created,event"
        ).map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        let mut count = 0;
        for expected in history.rows() {
            let expected = expected?;
            let post = expected.post;
            let event = self.events.get(&post.event).ok_or_else(invalid)?;
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            let hint = post.position.map(Position::parts);
            let first: Option<bool> = row.get(13).map_err(sql)?;
            if row.get::<_, Id>(0).map_err(sql)? != post.event
                || row.get::<_, i64>(1).map_err(sql)? != event.first
                || row.get::<_, Id>(2).map_err(sql)? != expected.peer
                || row.get::<_, i64>(3).map_err(sql)? != post.created
                || row.get::<_, i64>(4).map_err(sql)? != expected.received
                || row.get::<_, String>(5).map_err(sql)? != origin(expected.origin)
                || row.get::<_, Id>(6).map_err(sql)? != post.revision
                || row.get::<_, Id>(7).map_err(sql)? != post.device
                || row.get::<_, Option<[u8; 16]>>(8).map_err(sql)? != hint.map(|p| p.0)
                || row.get::<_, Option<[u8; 8]>>(9).map_err(sql)? != hint.map(|p| p.1.to_be_bytes())
                || row.get::<_, Option<Id>>(10).map_err(sql)? != hint.and_then(|p| p.2)
                || row.get::<_, bool>(11).map_err(sql)? != expected.late
                || row.get::<_, bool>(12).map_err(sql)? != expected.unread
                || first.is_some() != history.outbox().sent(&post.event)
                || first.unwrap_or(expected.origin == Origin::Courier) != expected.via_courier
                || !event.matches(&expected, &self.threads[&event.peer])
            {
                return Err(invalid());
            }
            count += 1;
        }
        if count != self.events.len() || rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        let mut read = db.prepare("SELECT ordinal,event,endpoint,recipient,via_courier FROM direct_accept ORDER BY ordinal").map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for (n, a) in &self.accepts {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, i64>(0).map_err(sql)? != *n
                || row.get::<_, Id>(1).map_err(sql)? != a.event
                || row.get::<_, Id>(2).map_err(sql)? != a.endpoint
                || row.get::<_, bool>(3).map_err(sql)? != a.recipient
                || row.get::<_, bool>(4).map_err(sql)? != a.via_courier
            {
                return Err(invalid());
            }
        }
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        let mut read = db
            .prepare("SELECT ordinal,peer,event FROM direct_display ORDER BY ordinal")
            .map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for (n, m) in &self.marks {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, i64>(0).map_err(sql)? != *n
                || row.get::<_, Id>(1).map_err(sql)? != m.peer
                || row.get::<_, Id>(2).map_err(sql)? != m.event
            {
                return Err(invalid());
            }
        }
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}
