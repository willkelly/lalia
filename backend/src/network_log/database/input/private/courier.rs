//! Device-local consent and blocked pickup credit only. Neither a
//! surviving charge nor its removal confers any delivery authority.
use super::*;
use crate::courier::spool::MAX_BUDGET;
use direct::{Charge, Setting};
use lalia_core::{history::channel::MAX_TEXT, roster::direct::inbox::MAX_UNREAD};
use serde::Deserialize;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Preferences {
    pub limit: usize,
    pub enabled: bool,
    pub disclosed: bool,
    pub purge: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            limit: 0,
            enabled: true,
            disclosed: false,
            purge: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Pickup {
    settings: Preferences,
    held: BTreeMap<Id, VecDeque<(i64, Charge)>>,
}

pub(super) fn clear(db: &Connection) -> io::Result<()> {
    db.execute_batch("DELETE FROM courier_charge; DELETE FROM courier_settings;")
        .map_err(sql)
}

impl Pickup {
    pub(super) fn observe(
        &mut self,
        ordinal: i64,
        frame: &direct::Frame,
        kind: Option<&str>,
        blocked: &std::collections::BTreeSet<Id>,
    ) -> io::Result<()> {
        match kind {
            Some("couriers") => {
                let setting =
                    Setting::deserialize(&frame.record["couriers"]).map_err(|_| invalid())?;
                match setting {
                    Setting::SetCourier { bytes } if bytes <= MAX_BUDGET => {
                        self.settings.limit = bytes;
                        self.settings.purge = bytes == 0;
                    }
                    Setting::UseCouriers { enabled, disclosed } => {
                        self.settings.enabled = enabled;
                        self.settings.disclosed |= disclosed;
                    }
                    _ => return Err(io::ErrorKind::Unsupported.into()),
                }
            }
            Some("custody") => {
                let charge =
                    Charge::deserialize(&frame.record["custody"]).map_err(|_| invalid())?;
                if !blocked.contains(&charge.peer) || !(1..=MAX_TEXT).contains(&charge.bytes) {
                    return Err(invalid());
                }
                let held = self.held.entry(charge.peer).or_default();
                if !held.iter().any(|(_, prior)| prior.event == charge.event) {
                    if held.len() == MAX_UNREAD {
                        held.pop_front();
                    }
                    held.push_back((ordinal, charge));
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn unblock(&mut self, peer: &Id) {
        self.held.remove(peer);
    }

    pub(super) fn write(&self, db: &Connection) -> io::Result<()> {
        clear(db)?;
        let s = self.settings;
        db.execute(
            "INSERT INTO courier_settings VALUES(1,?,?,?,?)",
            (integer(s.limit)?, s.enabled, s.disclosed, s.purge),
        )
        .map_err(sql)?;
        let mut insert = db
            .prepare("INSERT INTO courier_charge VALUES(?,?,?,?)")
            .map_err(sql)?;
        for (ordinal, charge) in self.held.values().flatten() {
            insert
                .execute((ordinal, charge.peer, charge.event, integer(charge.bytes)?))
                .map_err(sql)?;
        }
        Ok(())
    }

    pub(super) fn compare(&self, db: &Connection, history: &impl DirectHistory) -> io::Result<()> {
        integrity(db, "courier_settings")?;
        integrity(db, "courier_charge")?;
        let s = history.preferences();
        if s != self.settings {
            return Err(invalid());
        }
        compare(
            db,
            "SELECT budget,enabled,disclosed,purge FROM courier_settings",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            [(integer(s.limit)?, s.enabled, s.disclosed, s.purge)],
        )?;
        let mut expected = history.charges();
        let mut read = db
            .prepare("SELECT ordinal,peer,event,bytes FROM courier_charge ORDER BY peer,ordinal")
            .map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for (ordinal, charge) in self.held.values().flatten() {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if expected.next().transpose()?.as_ref() != Some(charge)
                || row.get::<_, i64>(0).map_err(sql)? != *ordinal
                || row.get::<_, Id>(1).map_err(sql)? != charge.peer
                || row.get::<_, Id>(2).map_err(sql)? != charge.event
                || row.get::<_, i64>(3).map_err(sql)? != integer(charge.bytes)?
            {
                return Err(invalid());
            }
        }
        if expected.next().transpose()?.is_some() || rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}
