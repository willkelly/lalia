use super::*;

pub(in super::super) fn clear(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "DELETE FROM block_head; DELETE FROM block_parent; DELETE FROM block_decision;
         DELETE FROM block_member; DELETE FROM block_source; DELETE FROM block_policy;",
    )
    .map_err(sql)
}

impl Policy {
    fn members(&self) -> impl Iterator<Item = (&'static str, Id)> + '_ {
        [
            ("blocked", &self.blocked),
            ("fence", &self.fences),
            ("pending", &self.pending),
        ]
        .into_iter()
        .flat_map(|(kind, set)| set.iter().map(move |&id| (kind, id)))
    }

    fn heads(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.targets
            .iter()
            .flat_map(|t| self.graph.heads(t).map(move |&id| (*t, id)))
    }

    fn sources(&self) -> impl Iterator<Item = (Id, bool)> + '_ {
        self.sources
            .iter()
            .map(|(&device, &coverage)| (device, coverage == Coverage::Baseline))
    }

    pub(in super::super) fn write(&self, db: &Connection) -> io::Result<()> {
        clear(db)?;
        db.execute(
            "INSERT INTO block_policy VALUES(1,?,?,?,?,?,?,?)",
            (
                self.owner,
                self.barrier,
                self.graph.root(),
                self.legacy_prefix,
                self.legacy,
                self.baseline,
                self.mode,
            ),
        )
        .map_err(sql)?;
        let mut insert = db
            .prepare("INSERT INTO block_decision VALUES(?,?,?,?,?,?)")
            .map_err(sql)?;
        let mut edge = db
            .prepare("INSERT INTO block_parent VALUES(?,?,?)")
            .map_err(sql)?;
        for (s, ordinal) in self.graph.decisions().zip(&self.ordinals) {
            let (revision, device) = s.signer();
            insert
                .execute((s.id(), ordinal, s.target(), revision, device, s.blocked()))
                .map_err(sql)?;
            for (index, parent) in (0u32..).zip(s.parents()) {
                edge.execute((s.id(), index, parent)).map_err(sql)?;
            }
        }
        let mut insert = db
            .prepare("INSERT INTO block_head VALUES(?,?)")
            .map_err(sql)?;
        for pair in self.heads() {
            insert.execute(pair).map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO block_member VALUES(?,?)")
            .map_err(sql)?;
        for pair in self.members() {
            insert.execute(pair).map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO block_source VALUES(?,?)")
            .map_err(sql)?;
        for pair in self.sources() {
            insert.execute(pair).map_err(sql)?;
        }
        Ok(())
    }

    pub(in super::super) fn compare(&self, db: &Connection) -> io::Result<()> {
        for table in [
            "block_policy",
            "block_decision",
            "block_parent",
            "block_head",
            "block_member",
            "block_source",
        ] {
            integrity(db, table)?;
        }
        compare(
            db,
            "SELECT owner,barrier,root,legacy_prefix,legacy,baseline,mode FROM block_policy",
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
            [(
                self.owner,
                self.barrier,
                self.graph.root(),
                self.legacy_prefix,
                self.legacy,
                self.baseline,
                self.mode.to_owned(),
            )],
        )?;
        compare(
            db,
            "SELECT decision,ordinal,target,revision,device,blocked FROM block_decision ORDER BY ordinal",
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
            self.graph
                .decisions()
                .zip(&self.ordinals)
                .map(|(s, &ordinal)| {
                    let (revision, device) = s.signer();
                    (s.id(), ordinal, s.target(), revision, device, s.blocked())
                }),
        )?;
        compare(
            db,
            "SELECT p.decision,p.position,p.parent FROM block_parent p
             LEFT JOIN block_decision d ON d.decision=p.decision ORDER BY d.ordinal,p.position",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            self.graph.decisions().flat_map(|s| {
                (0u32..)
                    .zip(s.parents())
                    .map(move |(index, &parent)| (s.id(), index, parent))
            }),
        )?;
        compare(
            db,
            "SELECT target,decision FROM block_head ORDER BY target,decision",
            |r| Ok((r.get(0)?, r.get(1)?)),
            self.heads(),
        )?;
        compare(
            db,
            "SELECT kind,account FROM block_member ORDER BY kind,account",
            |r| Ok((r.get(0)?, r.get(1)?)),
            self.members().map(|(kind, id)| (kind.to_owned(), id)),
        )?;
        compare(
            db,
            "SELECT device,baseline FROM block_source ORDER BY device",
            |r| Ok((r.get(0)?, r.get(1)?)),
            self.sources(),
        )
    }
}
