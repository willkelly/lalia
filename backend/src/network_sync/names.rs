//! One shared, replaceable snapshot. A slow link holds one inventory page
//! and one signed value in each direction, never a queue of old names.
use super::*;
use lalia_core::roster::{AccountName, CurrentNames};
use std::ops::Bound::{Excluded, Unbounded};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Offer(
    #[serde(with = "id")] Id, // revision
    #[serde(with = "id")] Id, // term
    u64,
    #[serde(with = "id")] Id, // statement
);

impl From<&AccountName> for Offer {
    fn from(name: &AccountName) -> Self {
        Self(name.revision(), name.term(), name.counter(), name.id())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Request {
    Sync { name_sync: bool },
    Offer { name_offer: Vec<Offer> },
    Record { name: Record },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Record(#[serde(with = "id")] Id, String);

pub(super) struct Snapshot {
    roster: Arc<Roster>,
    names: CurrentNames,
    generation: u64,
    accounts: BTreeMap<Id, (u64, Offer)>,
}

impl Feed {
    /// Opt full sessions into current names. Call on the Safe feed before
    /// opening links, then after installing a roster or durable winner.
    /// On a controls change, install the new snapshot before calling
    /// `refresh` so that the control pass observes the new roster.
    pub fn set_names(&self, roster: &Roster, names: &CurrentNames) {
        self.names.send_if_modified(|slot| {
            let snapshot = slot.get_or_insert_with(|| Snapshot {
                roster: Arc::new(roster.clone()),
                names: CurrentNames::default(),
                generation: 0,
                accounts: BTreeMap::new(),
            });
            if snapshot.roster.tip() != roster.tip() {
                snapshot.roster = Arc::new(roster.clone());
            }
            let next = snapshot.generation + 1;
            let mut changed = false;
            let mut accounts = BTreeMap::new();
            for name in names.iter(roster) {
                let offer = Offer::from(name);
                let generation = match snapshot.accounts.get(&name.account()) {
                    Some(&(generation, old)) if old == offer => generation,
                    _ => {
                        changed = true;
                        next
                    }
                };
                accounts.insert(name.account(), (generation, offer));
            }
            snapshot.accounts = accounts;
            snapshot.names = names.clone();
            if changed {
                snapshot.generation = next;
            }
            changed
        });
    }
}

impl Snapshot {
    fn want(&self, offers: Vec<Offer>) -> Option<Vec<Offer>> {
        if offers.len() > PAGE {
            return None;
        }
        let mut revisions = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut wanted = vec![];
        for offer @ Offer(revision, term, counter, id) in offers {
            if counter == 0 || !revisions.insert(revision) || !ids.insert(id) {
                return None;
            }
            if self
                .roster
                .account_authority(&revision)
                .is_some_and(|a| a.term == term)
                && self
                    .names
                    .get(&self.roster, &revision)
                    .is_none_or(|old| (counter, id) > (old.counter(), old.id()))
            {
                wanted.push(offer);
            }
        }
        Some(wanted)
    }

    fn page(
        &self,
        sent: ControlsSent,
        since: u64,
        through: u64,
        after: Option<Id>,
    ) -> io::Result<Vec<(Id, Offer)>> {
        // Installing a new term precedes the Safe feed refresh. This is
        // not an empty last page: don't advance past unsent winners.
        if sent.names_tip != Some(self.roster.tip()) {
            return Err(io::Error::other("waiting for name controls"));
        }
        Ok(self
            .accounts
            .range((after.map_or(Unbounded, Excluded), Unbounded))
            .filter(|(_, (stamp, _))| *stamp > since && *stamp <= through)
            .take(PAGE)
            .map(|(&account, &(_, offer))| (account, offer))
            .collect())
    }
}

pub(super) type Work = mpsc::Receiver<(Request, SendStream)>;

pub(super) struct Lane {
    snapshot: watch::Receiver<Option<Snapshot>>,
    incoming: mpsc::Sender<(Request, SendStream)>,
    rescan: watch::Sender<()>,
}

impl Lane {
    pub(super) fn subscribe(names: &watch::Sender<Option<Snapshot>>) -> Option<(Self, Work)> {
        let snapshot = names.subscribe();
        snapshot.borrow().as_ref()?;
        let (incoming, work) = mpsc::channel(1);
        Some((
            Self {
                snapshot,
                incoming,
                rescan: watch::Sender::default(),
            },
            work,
        ))
    }

    pub(super) fn enqueue(&self, request: Request, stream: SendStream) {
        // Never block the shared reader on a name receipt or a busy driver.
        if let Err(error) = self.incoming.try_send((request, stream)) {
            let _ = error.into_inner().1.reset(0u32.into());
        }
    }

    fn view<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> T {
        read(self.snapshot.borrow().as_ref().expect("enabled names"))
    }

    pub(super) fn tip(&self) -> Id {
        self.view(|s| s.roster.tip())
    }
}

#[derive(Default)]
struct Reader {
    negotiated: bool,
    wanted: BTreeMap<Id, Offer>,
}

enum Incoming {
    Reply(Reply),
    Name(Id, Vec<u8>),
}

impl Reader {
    fn receive(&mut self, request: Request, lane: &Lane) -> Option<Incoming> {
        match request {
            Request::Sync { name_sync } => {
                *self = Self {
                    negotiated: true,
                    ..Self::default()
                };
                if name_sync {
                    lane.rescan.send_replace(());
                }
                Some(Incoming::Reply(Reply::Names { name_want: vec![] }))
            }
            _ if !self.negotiated => None,
            Request::Offer { name_offer } => {
                self.wanted.clear();
                self.wanted = lane
                    .view(|s| s.want(name_offer))?
                    .into_iter()
                    .map(|o| (o.3, o))
                    .collect();
                Some(Incoming::Reply(Reply::Names {
                    name_want: self.wanted.keys().copied().collect(),
                }))
            }
            Request::Record {
                name: Record(id, name),
            } => {
                let offered = self.wanted.remove(&id)?;
                let wire = decode_hex(&name)?;
                let roster = lane.view(|s| s.roster.clone());
                let verified = roster.verify_account_name(offered.0, &wire).ok()?;
                (Offer::from(&verified) == offered).then_some(Incoming::Name(offered.0, wire))
            }
        }
    }
}

impl Link {
    fn names_allowed(&self, lane: &Lane) -> bool {
        lane.view(|s| {
            !s.roster.requires_update()
                && s.roster.active(self.source.endpoint.as_bytes()).is_some()
        })
    }

    pub(super) async fn sync_names(&self, work: Option<Work>) -> io::Result<()> {
        let Some((lane, work)) = self.names.as_ref().zip(work) else {
            return Ok(());
        };
        tokio::select! {
            result = self.read_names(lane, work) => result,
            Err(error) = self.write_names(lane) => Err(error),
        }
    }

    async fn read_names(&self, lane: &Lane, mut work: Work) -> io::Result<()> {
        let mut reader = Reader::default();
        while let Some((request, mut stream)) = work.recv().await {
            let received = if matches!(request, Request::Sync { .. }) || self.names_allowed(lane) {
                reader.receive(request, lane)
            } else {
                reader.wanted.clear();
                None
            };
            let reply = match received {
                Some(Incoming::Reply(reply)) => reply,
                Some(Incoming::Name(revision, wire)) => Reply::receipt(
                    self.ask(|answer| Action::Name(revision, wire, answer))
                        .await
                        .unwrap_or_else(|_| replaced()),
                ),
                None => rejected(),
            };
            if transport::respond(&mut stream, &reply).await.is_err() {
                reader.wanted.clear();
            }
        }
        Ok(())
    }

    async fn write_names(&self, lane: &Lane) -> io::Result<()> {
        let mut updates = lane.snapshot.clone();
        let mut controls = self.controls_sent.subscribe();
        let mut rescan = lane.rescan.subscribe();
        let initial = self.safe.tail.borrow().revision;
        controls.mark_changed();
        let mut negotiated = None;
        let mut since = 0;
        loop {
            tokio::select! {
                result = controls.changed() => result.map_err(|_| closed())?,
                result = updates.changed() => result.map_err(|_| closed())?,
                result = rescan.changed() => {
                    result.map_err(|_| closed())?;
                    since = 0;
                }
            }
            let Some(sent) = *controls.borrow_and_update() else {
                continue;
            };
            if self.check_controls().is_err() {
                continue;
            }
            if negotiated != Some(sent) {
                // Reopen both directions after local authority changes,
                // even if we had no values to offer. Never echo a rescan.
                let probe = Request::Sync {
                    name_sync: sent.revision != initial,
                };
                match query(&self.connection, &probe).await {
                    Ok(Reply::Names { name_want }) if name_want.is_empty() => {}
                    Ok(Reply::Receipt(r)) if r.outcome() == Code::Unsupported => return Ok(()),
                    _ => continue,
                }
                negotiated = Some(sent);
                rescan.borrow_and_update();
                since = 0;
            }
            let through = updates.borrow_and_update().as_ref().unwrap().generation;
            since = match self.send_names(lane, sent, since, through).await {
                Ok(()) => through,
                Err(_) => 0,
            };
        }
    }

    async fn send_names(
        &self,
        lane: &Lane,
        sent: ControlsSent,
        since: u64,
        through: u64,
    ) -> io::Result<()> {
        let mut after = None;
        loop {
            self.check_controls()?;
            if !self.names_allowed(lane) {
                return Ok(());
            }
            let page = lane.view(|s| s.page(sent, since, through, after))?;
            let Some(&(last, _)) = page.last() else {
                return Ok(());
            };
            after = Some(last);
            let offer = Request::Offer {
                name_offer: page.iter().map(|&(_, o)| o).collect(),
            };
            let Reply::Names { name_want } = query(&self.connection, &offer).await? else {
                return Err(io::Error::other("invalid name request"));
            };
            for id in requested(page.iter().map(|(_, o)| o.3), &name_want)? {
                let (_, offer) = page.iter().find(|(_, o)| o.3 == id).unwrap();
                self.check_controls()?;
                if !self.names_allowed(lane) {
                    return Ok(());
                }
                let Some(name) = lane.view(|s| {
                    s.names
                        .get(&s.roster, &offer.0)
                        .filter(|n| n.id() == id)
                        .map(|n| Record(id, hex::encode(n.wire())))
                }) else {
                    // A busy account must not restart or stall the page.
                    continue;
                };
                exchange(&self.connection, &Request::Record { name }).await?;
                tokio::task::yield_now().await;
            }
        }
    }
}
