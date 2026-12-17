//! Ordinary peer custody is independent of personal messages and courier mail.
use super::*;
use lalia::network_log::database::copies::{Admission, Copies, DEFAULT_BYTES};
use lalia::network_sync::copies::{Placement as Outcome, Request, Response, Step, WIRE_PAGE};

#[derive(Default)]
pub(super) struct Placement {
    capacity: Option<u64>,
    available: Option<(Id, u64)>,
    declined: bool,
    pending: Option<Id>,
    confirmed: BTreeSet<Id>,
}

impl Placement {
    fn start(&mut self, capacity: Option<u64>) {
        // A reviewed Free may have removed every confirmed object.
        if self.capacity.is_some() && self.capacity != capacity {
            self.confirmed.clear();
            self.declined = false;
        }
        self.capacity = capacity;
        self.pending = None;
    }

    fn contains(&self, id: Id) -> bool {
        self.pending == Some(id) || self.confirmed.contains(&id)
    }
}

// The signed event ID is already a digest. Use one half for each
// weighted draw, in endpoint order and without replacement.
fn selected(target: Id, event: Id, assigned: Option<Id>, mut stores: Vec<(Id, u64)>) -> bool {
    // Keep an assigned destination in the draw. Whichever peer answers
    // first, the other winner must remain selected as its scan progresses.
    for &seed in event.as_chunks::<16>().0 {
        let total: u128 = stores.iter().map(|&(_, weight)| u128::from(weight)).sum();
        if total == 0 {
            break;
        }
        let mut draw = u128::from_be_bytes(seed) % total;
        let index = stores
            .iter()
            .position(|&(_, weight)| {
                if draw < u128::from(weight) {
                    return true;
                }
                draw -= u128::from(weight);
                false
            })
            .unwrap();
        let winner = stores.remove(index).0;
        if Some(winner) == assigned {
            continue;
        }
        if winner == target {
            return true;
        }
        if assigned.is_some() {
            break;
        }
    }
    false
}

pub(super) const MAX_BYTES: u64 = 1_000_000_000_000;

impl Journal {
    pub(super) fn sqlite(&self) -> Option<&lalia::network_log::database::Live> {
        match self {
            Self::Open(Store::Sqlite(db), Writer::Live) => Some(db),
            _ => None,
        }
    }
}

pub(super) fn open(history: &History, key: &SigningKey) -> Option<Copies> {
    history.log.sqlite()?.copies(key).ok()
}

impl Session<'_> {
    pub(super) fn prefer_store(
        &self,
        endpoint: EndpointId,
        credit: u64,
        event: Id,
        issued: Option<(Id, u64)>,
    ) -> bool {
        if issued.is_some_and(|(_, size)| credit < size) {
            return false;
        }
        let mut assigned = None;
        let mut stores = Vec::new();
        for (&id, link) in &self.links {
            let placement = &link.copies;
            if issued.is_some_and(|(a, _)| placement.contains(a))
                && (id == endpoint || assigned.replace(*id.as_bytes()).is_some())
            {
                return false;
            }
            if id != endpoint
                && !placement.declined
                && let Some((peer, bytes)) = placement.available
                && issued.is_none_or(|(_, size)| bytes >= size)
                && !self.direct.blocked().contains(&peer)
            {
                stores.push((*id.as_bytes(), bytes));
            }
        }
        if stores.is_empty() {
            return true;
        }
        stores.push((*endpoint.as_bytes(), credit));
        stores.sort_unstable();
        selected(*endpoint.as_bytes(), event, assigned, stores)
    }

    fn serve_copy(&mut self, endpoint: Id, request: Request) -> io::Result<Response> {
        let roster = &self.directory.roster;
        let limit = self.directory.copy_bytes.unwrap_or(DEFAULT_BYTES);
        let Some(store) = &mut self.copies else {
            return Ok(Response::Refused);
        };
        Ok(match request {
            Request::Heads(after, _) => Response::Heads(
                store.credit(roster, endpoint, limit) / 4096 * 4096,
                store.inventory(roster, endpoint, after),
            ),
            Request::Fetch(address) => Response::Page(
                store
                    .page_bounded(roster, endpoint, address, WIRE_PAGE)?
                    .into_iter()
                    .map(hex::encode)
                    .collect(),
            ),
            Request::Deposit(encoded) => {
                let Ok(wire) = hex::decode(encoded) else {
                    return Ok(Response::Refused);
                };
                match store.deposit(roster, endpoint, limit, &wire)? {
                    Admission::Stored(address) => Response::Stored(address),
                    _ => Response::Refused,
                }
            }
        })
    }

    pub(super) fn sync_copies(
        &mut self,
        endpoint: EndpointId,
        full: bool,
        step: Step,
    ) -> Result<bool> {
        if !full || self.history.log.sqlite().is_none() || self.read_only().is_some() {
            return Ok(false);
        }
        let roster = &self.directory.roster;
        let Some(peer) = roster
            .active(endpoint.as_bytes())
            .and_then(|g| roster.stable_account(&g.account))
            .filter(|owner| roster.direct_peer(self.local.as_bytes(), *owner).is_some())
        else {
            return Ok(false);
        };
        let authorized = self.direct.ready() && !self.direct.blocked().contains(&peer);
        match step {
            Step::Serve(request, answer) => {
                let before = self.copies.as_ref().map(Copies::used);
                let response = self
                    .serve_copy(*endpoint.as_bytes(), request)
                    .unwrap_or_else(|_| {
                        self.copies = None;
                        Response::Refused
                    });
                let _ = answer.send(response);
                return Ok(before != self.copies.as_ref().map(Copies::used));
            }
            Step::Start(capacity, answer) => {
                if let Some(link) = self.links.get_mut(&endpoint) {
                    link.copies.start(capacity);
                }
                let _ = answer.send(self.direct.missing_copies());
            }
            Step::Select(heads, answer) => {
                if let Some(link) = self.links.get_mut(&endpoint)
                    && let Some(selected) =
                        self.direct.select_copies(heads, &mut link.copies.confirmed)
                {
                    let _ = answer.send(selected);
                }
            }
            Step::Import(address, page, answer) => {
                let (next, changed) = self.import_copies(address, page)?;
                let _ = answer.send((next, changed));
                return Ok(changed);
            }
            Step::Next(cursor, credit, answer) => {
                let credit = credit.min(MAX_BYTES);
                let Some(link) = self.links.get_mut(&endpoint) else {
                    return Ok(false);
                };
                let prior = link.copies.available.take();
                link.copies.available = (authorized && credit != 0).then_some((peer, credit));
                if prior.is_some() && link.copies.available.is_none() {
                    self.history.feed.wake_copies();
                }
                if link.copies.available.is_none() || link.copies.declined {
                    let _ = answer.send(None);
                    return Ok(false);
                }
                let damaged = self.direct.copies_damaged();
                let offer = self.next_copy(endpoint, cursor, credit)?;
                if let Some(link) = self.links.get_mut(&endpoint) {
                    link.copies.pending = offer.as_ref().map(|o| o.address);
                }
                let _ = answer.send(offer);
                return Ok(damaged != self.direct.copies_damaged());
            }
            Step::Placed(address, result) => {
                if let Some(link) = self.links.get_mut(&endpoint)
                    && link.copies.pending.take() == Some(address)
                {
                    match result {
                        Outcome::Stored => {
                            link.copies.confirmed.insert(address);
                        }
                        Outcome::Refused => {
                            link.copies.declined = true;
                            self.history.feed.wake_copies();
                        }
                        // Release the reservation. The next independent
                        // wake can try again; don't loop on a broken link.
                        Outcome::Interrupted => link.copies.available = None,
                    }
                }
            }
        }
        Ok(false)
    }

    pub(super) fn copy_status(&self, view: &mut Value) {
        if self.directory.database_id.is_none() {
            return;
        }
        let limit = self.directory.copy_bytes.unwrap_or(DEFAULT_BYTES);
        view["history_sharing_bytes"] = limit.into();
        if self.direct.history_partial() {
            view["private_history_partial"] = true.into();
        }
        let mut warn = |warning: &str| {
            view["network_warning"] = match view["network_warning"].as_str() {
                Some(previous) => format!("{previous} {warning}").into(),
                None => warning.into(),
            };
        };
        if self.direct.copies_damaged() {
            warn(
                "DM history recovery paused. Lalia could not verify a local copy. Chat is unaffected. If this persists after reopening, ask for help in Safe mode.",
            );
        }
        if let Some(copies) = &self.copies {
            view["history_sharing_used"] = copies.used().into();
            if copies.unreadable() != 0 {
                view["history_sharing_unreadable"] = copies.unreadable().into();
            }
            if copies.used() > limit {
                view["history_sharing_review"] = hex::encode(copies.review()).into();
            }
        } else {
            warn("History sharing paused. Check the network.copies directory and available space.");
        }
    }

    pub(super) fn copy_settings(&mut self, mut command: Value) -> Result<()> {
        #[derive(serde::Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
        enum Command {
            SetHistorySharing { bytes: u64 },
            FreeHistoryCopies { review: String },
        }
        if self.directory.database_id.is_none() {
            return Err("History sharing needs SQLite storage.".into());
        }
        command
            .as_object_mut()
            .ok_or("Expected a command.")?
            .remove("seq");
        let limit = self.directory.copy_bytes.unwrap_or(DEFAULT_BYTES);
        match serde_json::from_value(command)? {
            Command::SetHistorySharing { bytes } => {
                if bytes > MAX_BYTES {
                    return Err("Choose at most 1 TB for history sharing.".into());
                }
                if bytes > limit {
                    if let Some(reason) = self.read_only() {
                        return Err(reason.into());
                    }
                    self.copies
                        .as_ref()
                        .ok_or("History sharing is unavailable.")?;
                }
                let mut next = self.directory.as_ref().clone();
                next.copy_bytes = Some(bytes);
                next.save_names(self.dir, &next.names)
                    .inspect_err(|_| self.history.log.suspend())?;
                self.directory = Arc::new(next);
            }
            Command::FreeHistoryCopies { review } => {
                let copies = self
                    .copies
                    .as_mut()
                    .ok_or("History sharing is unavailable.")?;
                let reviewed = copies.review();
                if copies.used() <= limit || hex::encode(reviewed) != review {
                    return Err("Stored copies changed. Review them again.".into());
                }
                if copies.free(reviewed).is_err() {
                    self.copies = None;
                    return Err(
                        "Could not free stored copies. Check storage and reopen Lalia.".into(),
                    );
                }
            }
        }
        self.history.feed.copy_capacity_changed();
        Ok(())
    }
}

#[test]
fn credit_weights_the_draw_and_reservations_keep_the_other_winner() {
    let stores = [([1; 32], 1), ([2; 32], 2), ([3; 32], 3), ([4; 32], 0)];
    let mut counts = [0; 4];
    for first in 0_u128..6 {
        for second in 0_u128..5 {
            let mut event = [0; 32];
            event[..16].copy_from_slice(&first.to_be_bytes());
            event[16..].copy_from_slice(&second.to_be_bytes());
            let winners = |assigned| {
                stores
                    .iter()
                    .filter_map(|&(id, _)| {
                        selected(id, event, assigned, stores.to_vec()).then_some(id)
                    })
                    .collect::<Vec<_>>()
            };
            let pair = winners(None);
            assert_eq!(pair.len(), 2);
            assert!(!pair.contains(&[4; 32]));
            assert_eq!(winners(Some(pair[0])), [pair[1]]);
            assert_eq!(winners(Some(pair[1])), [pair[0]]);
            let only = winners(Some([4; 32]));
            assert_eq!(only.len(), 1);
            counts[usize::from(only[0][0]) - 1] += 1;
        }
    }
    assert_eq!(counts, [5, 10, 15, 0]);
}
