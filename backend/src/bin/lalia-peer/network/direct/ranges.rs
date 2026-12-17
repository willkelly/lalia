//! Selected SQLCipher input only. These records never enter the private
//! delivery reducer. Pin exact signed packets, not the store's inventory.
use super::*;
use lalia::{
    network_log::tag::{FETCHED, ISSUED},
    network_seal::direct::history::{
        Stream,
        range::{self, Link, Point},
    },
    network_sync::copies::Offer,
};

#[derive(Clone, Copy)]
struct Original {
    event: Id,
    index: usize,
    previous: Id,
}

impl Original {
    fn reopen(self, session: &Session<'_>) -> Option<Text> {
        let [PRIVATE, bytes @ ..] = session.history.extensions.get(self.index)?.as_slice() else {
            return None;
        };
        let clear = seal::Key::direct(&session.key)
            .open_local_frame(session.directory.genesis(), self.previous, bytes)
            .ok()?;
        let frame = serde_json::from_slice(&clear).ok()?;
        let Record::Text(text) = journal::decode(&frame, &mut false).ok()?? else {
            return None;
        };
        Some(text)
    }
}

#[derive(Default, PartialEq)]
enum State {
    #[default]
    Deferred,
    Ready,
    Damaged,
}

#[derive(Default)]
pub(super) struct Ranges {
    views: range::Views,
    originals: Vec<Original>,
    issued: BTreeMap<Id, (Point, usize)>,
    last: BTreeMap<Id, Point>,
    pinned: BTreeMap<Id, Point>,
    positions: BTreeMap<range::Source, BTreeSet<u64>>,
    missing: BTreeMap<Id, BTreeSet<Point>>,
    fetched: Vec<(Point, usize)>,
    access: Option<Access>,
    opened: usize,
    conflicting: bool,
    incomplete: bool,
    state: State,
}

#[derive(PartialEq)]
struct Access {
    account: Id,
    device: Id,
    blocked: BTreeSet<Id>,
    keys: Vec<Id>,
}

impl Ranges {
    pub(super) fn original(&mut self, event: Id, index: usize, previous: Id) {
        self.originals.push(Original {
            event,
            index,
            previous,
        });
    }

    fn replay(&mut self, directory: &Directory, history: &History) {
        let roster = &directory.roster;
        if self.state != State::Deferred || roster.requires_update() {
            return;
        }
        let Some(grant) = directory.local_grant(history.local) else {
            return;
        };
        let Some(owner) = roster.stable_account(&grant.account) else {
            return;
        };
        // Do not issue from a partially replayed writer. A missing grant
        // or an update hold above can be resolved by later controls.
        self.state = State::Damaged;
        for (index, record) in history.extensions.iter().enumerate() {
            let (event, wire) = match record.as_slice() {
                [ISSUED, data @ ..] => {
                    let Some((event, wire)) = data.split_first_chunk::<32>() else {
                        return;
                    };
                    (Some(*event), wire)
                }
                [FETCHED, wire @ ..] => (None, wire),
                _ => continue,
            };
            let Ok(link) = self.views.verify(roster, wire) else {
                return;
            };
            let point = link.point;
            if point.source.owner != owner {
                return;
            }
            if let Some(event) = event {
                if grant.device != point.source.issuer
                    || self.last.get(&point.source.generation).copied() != link.previous
                    || self.issued.contains_key(&event)
                {
                    return;
                }
                self.issue(event, point, index);
            } else {
                self.pin(link, index);
            }
        }
        self.state = State::Ready;
    }

    fn issue(&mut self, event: Id, point: Point, index: usize) {
        self.issued.insert(event, (point, index));
        self.last.insert(point.source.generation, point);
        self.observe(point);
    }

    fn observe(&mut self, point: Point) {
        if self.pinned.insert(point.address, point).is_none() {
            self.conflicting |= !self
                .positions
                .entry(point.source)
                .or_default()
                .insert(point.number);
        }
        if let Some(claims) = self.missing.remove(&point.address) {
            self.conflicting |= !claims.contains(&point);
        }
    }

    fn pin(&mut self, link: Link, index: usize) {
        self.fetched.push((link.point, index));
        self.observe(link.point);
        if let Some(p) = link.previous {
            if let Some(parent) = self.pinned.get(&p.address) {
                self.conflicting |= *parent != p;
            } else {
                // A rival successor must not overwrite the correct locator.
                let claims = self.missing.entry(p.address).or_default();
                claims.insert(p);
                self.conflicting |= claims.len() > 1;
            }
        }
    }
}

impl Messages {
    pub(in crate::network) fn resume_copies(
        &mut self,
        directory: &Directory,
        history: &mut History,
    ) {
        if history.log.sqlite().is_some() {
            history.feed.enable_copies();
            self.ranges.replay(directory, history);
        }
    }

    pub(in crate::network) fn copies_damaged(&self) -> bool {
        self.ranges.state == State::Damaged
    }

    pub(in crate::network) fn missing_copies(&self) -> Vec<Id> {
        self.ranges.missing.keys().copied().collect()
    }

    pub(in crate::network) fn select_copies(
        &self,
        mut heads: Vec<Id>,
        confirmed: &mut BTreeSet<Id>,
    ) -> Option<Vec<Id>> {
        // A paused verifier must stop the scan. Filtering everything out
        // would tell the driver every advertised head was already pinned.
        if self.ranges.state != State::Ready {
            return None;
        }
        heads.retain(|id| {
            if self.ranges.pinned.contains_key(id) {
                confirmed.insert(*id);
                false
            } else {
                true
            }
        });
        Some(heads)
    }

    pub(in crate::network) fn history_partial(&self) -> bool {
        self.copies_damaged()
            || self.ranges.conflicting
            || self.ranges.incomplete
            || !self.ranges.missing.is_empty()
            || (!self.ranges.fetched.is_empty() && self.ranges.access.is_none())
    }
}

impl Session<'_> {
    pub(in crate::network) fn next_copy(
        &mut self,
        endpoint: EndpointId,
        cursor: usize,
        credit: u64,
    ) -> io::Result<Option<Offer>> {
        let roster = &self.directory.roster;
        let Some(grant) = self.directory.local_grant(self.local) else {
            return Ok(None);
        };
        let Some(generation) = roster.history_key(&grant.account) else {
            return Ok(None);
        };
        let Some(owner) = roster.stable_account(&grant.account) else {
            return Ok(None);
        };
        let ranges = &self.direct.ranges;
        if ranges.state != State::Ready {
            return Ok(None);
        }
        for (i, original) in ranges.originals.iter().copied().enumerate().skip(cursor) {
            let event = original.event;
            let Some(entry) = self.direct.entries.get(&event) else {
                continue;
            };
            let peer = if entry.post.sender == owner {
                entry.post.recipient
            } else {
                entry.post.sender
            };
            if self.direct.restricted().contains(&peer) {
                continue;
            }
            let issued = ranges.issued.get(&event).copied();
            let known = issued.map(|(point, index)| {
                (
                    point.address,
                    self.history.extensions[index][33..].len() as u64,
                )
            });
            if !self.prefer_store(endpoint, credit, event, known) {
                continue;
            }
            let (point, wire) = if let Some((point, index)) = issued {
                if point.source.generation != generation {
                    continue;
                }
                (point, self.history.extensions[index][33..].to_vec())
            } else {
                // Reopen the exact committed frame, including received wires
                // which the ordinary delivery reducer discarded after use.
                let Some(text) = original.reopen(self) else {
                    // A bad locator must not suspend the shared writer.
                    self.direct.ranges.state = State::Damaged;
                    return Ok(None);
                };
                let previous = ranges.last.get(&generation).copied();
                let handle = previous.map_or_else(rand::random, |p| p.source.handle);
                let Some(stream) = Stream::new(roster, owner, grant.device, handle) else {
                    return Ok(None);
                };
                let Ok((point, wire)) = stream.seal_next(&self.key, &text, previous) else {
                    continue;
                };
                let record = [&[ISSUED], event.as_slice(), &wire].concat();
                let index = self.history.append_extension(record)?;
                self.direct.ranges.issue(event, point, index);
                if wire.len() as u64 > credit {
                    // Now that the size is known, let a larger store take it.
                    self.history.feed.wake_copies();
                    return Ok(None);
                }
                (point, wire)
            };
            return Ok(Some(Offer {
                next: i + 1,
                address: point.address,
                wire,
            }));
        }
        Ok(None)
    }

    pub(in crate::network) fn import_copies(
        &mut self,
        address: Id,
        page: Vec<Vec<u8>>,
    ) -> io::Result<(Option<Id>, bool)> {
        let roster = &self.directory.roster;
        let Some(owner) = self
            .directory
            .local_grant(self.local)
            .and_then(|g| roster.stable_account(&g.account))
        else {
            return Ok((None, false));
        };
        let ranges = &mut self.direct.ranges;
        if ranges.state != State::Ready || ranges.pinned.contains_key(&address) {
            return Ok((None, false));
        }
        let mut expected = None;
        let mut packets = Vec::new();
        let mut verified = Vec::new();
        for wire in page {
            let Ok(link) = ranges.views.verify(roster, &wire) else {
                break;
            };
            let matches = match expected {
                Some(parent) => parent == link.point,
                None => {
                    link.point.address == address
                        && ranges
                            .missing
                            .get(&address)
                            .is_none_or(|claims| claims.contains(&link.point))
                }
            };
            if link.point.source.owner != owner
                || !matches
                || ranges.pinned.contains_key(&link.point.address)
            {
                break;
            }
            packets.push([&[FETCHED], wire.as_slice()].concat());
            verified.push(link);
            expected = link.previous;
            if expected.is_none_or(|p| ranges.pinned.contains_key(&p.address)) {
                expected = None;
                break;
            }
        }
        if packets.is_empty() {
            return Ok((None, false));
        }
        // One bounded page, one FULL commit and one witness. Publish
        // neither the pins nor the next request until they agree.
        self.history.log.writer()?.append_batch(&packets)?;
        let base = self.history.extensions.len();
        self.history.extensions.extend(packets);
        for (index, link) in (base..).zip(verified) {
            ranges.pin(link, index);
        }
        if expected.is_some() {
            // Other connected stores may have the missing predecessor but
            // no new head of their own. Wake them only on actual progress.
            self.history.feed.copy_gap_found();
        }
        Ok((expected.map(|p| p.address), true))
    }

    pub(in crate::network) fn refresh_private_history(&mut self) {
        if self.direct.ranges.fetched.is_empty() {
            return;
        }
        let roster = &self.directory.roster;
        // Recheck live access even when reusing rows. An unrelated control
        // doesn't change the exact historical frontier signed by the issuer.
        let access = self
            .general
            .as_ref()
            .zip(self.directory.local_grant(self.local))
            .filter(|_| self.direct.ready() && self.read_only().is_none())
            .map(|(chat, grant)| Access {
                account: grant.account,
                device: grant.device,
                blocked: self.direct.restricted().clone(),
                keys: chat.open_history_keys(),
            });
        let messages = &mut self.direct;
        let ranges = &mut messages.ranges;
        if ranges.access != access {
            messages.recovered.clear();
            for thread in messages
                .threads
                .values_mut()
                .filter(|t| !t.recovered.is_empty())
            {
                thread.recovered.clear();
                thread.projection.invalidate();
            }
            ranges.access = access;
            ranges.opened = 0;
            ranges.incomplete = false;
        }
        let (Some(access), Some(chat)) = (&ranges.access, &self.general) else {
            return;
        };
        for &(point, index) in &ranges.fetched[ranges.opened..] {
            let Some(key) = chat.history_secret(&point.source.generation) else {
                ranges.incomplete = true;
                continue;
            };
            let wire = &self.history.extensions[index][1..];
            let Ok((post, selection, _)) = ranges.views.open(roster, wire, point, key) else {
                ranges.incomplete = true;
                continue;
            };
            // Never use a store to reconstruct this installation's writer.
            let event = post.event;
            if post.device == access.device
                || messages.entries.contains_key(&event)
                || messages.recovered.contains_key(&event)
            {
                continue;
            }
            let (peer, origin) = if selection.incoming {
                (post.sender, Origin::Remote)
            } else {
                (post.recipient, Origin::Mirror)
            };
            if access.blocked.contains(&peer) {
                continue;
            }
            let thread = messages.threads.entry(peer).or_default();
            thread.recovered.insert((post.created, event));
            thread.projection.invalidate();
            messages.recovered.insert(
                event,
                Entry {
                    post,
                    received: selection.received,
                    origin,
                    via_courier: false,
                },
            );
        }
        ranges.opened = ranges.fetched.len();
    }
}

#[tokio::test]
async fn rival_signed_successors_cannot_hide_a_parent_or_settle_a_fork() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (a, b, _, _) = paused::profiles(tmp.path()).await?;
    let dir = tmp.path().join("alice");
    configure_fixture(&dir, &["use-sqlite".into()])?;
    let directory = Arc::new(Directory::load(&dir, a.id())?.0);
    let open = || paused::session(&dir, directory.clone());
    let mut peer = open()?;
    peer.bootstrap_blocks()?;
    let roster = &directory.roster;
    let local = directory.local_grant(a.id()).unwrap();
    let owner = roster.stable_account(&local.account).unwrap();
    let other = directory.local_grant(b.id()).unwrap();
    let chat = format!(
        "@{}",
        hex::encode(roster.stable_account(&other.account).unwrap())
    );
    peer.apply(json!({"op":"submit","chat":chat,"id":"a","text":"original"}))?;
    let text = peer.direct.ranges.originals[0].reopen(&peer).unwrap();
    let stream = Stream::new(roster, owner, local.device, [3; 32]).unwrap();
    let seal = |previous| stream.seal_next(&peer.key, &text, previous);
    let (first, wire) = seal(None)?;
    let (left, left_wire) = seal(Some(first))?;
    let (right, right_wire) = seal(Some(first))?;
    let (rival, rival_wire) = seal(Some(Point { number: 5, ..first }))?;
    let missing = (Some(first.address), true);
    assert_eq!(peer.import_copies(left.address, vec![left_wire])?, missing);
    assert!(!peer.direct.ranges.conflicting);
    assert_eq!(
        peer.import_copies(right.address, vec![right_wire])?,
        missing
    );
    assert!(peer.direct.ranges.conflicting);
    // Same address but a contradictory signed position. The real first
    // packet cannot advance this page, but can still fill the other gap.
    assert_eq!(
        peer.import_copies(rival.address, vec![rival_wire, wire.clone()])?,
        missing
    );
    drop(peer);
    let mut peer = open()?;
    assert_eq!(peer.direct.missing_copies(), [first.address]);
    assert_eq!(peer.import_copies(first.address, vec![wire])?, (None, true));
    drop(peer);
    let peer = open()?;
    assert!(peer.direct.missing_copies().is_empty());
    assert!(peer.direct.ranges.conflicting);
    for point in [first, left, right, rival] {
        assert_eq!(peer.direct.ranges.pinned.get(&point.address), Some(&point));
    }
    Ok(())
}

#[tokio::test]
async fn a_bad_copy_locator_leaves_live_chat_writable_and_a_hold_defers_replay() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (a, b, _, _) = paused::profiles(tmp.path()).await?;
    let dir = tmp.path().join("alice");
    configure_fixture(&dir, &["use-sqlite".into()])?;
    let directory = Arc::new(Directory::load(&dir, a.id())?.0);
    let peer = directory.local_grant(b.id()).unwrap().account;
    let chat = format!(
        "@{}",
        hex::encode(directory.roster.stable_account(&peer).unwrap())
    );
    let open = || paused::session(&dir, directory.clone());
    let mut sender = open()?;
    sender.bootstrap_blocks()?;
    sender.apply(json!({"op":"submit","chat":chat,"id":"first","text":"first"}))?;
    sender.direct.ranges.originals[0].previous[0] ^= 1;
    assert!(sender.next_copy(b.id(), 0, 100_000_000)?.is_none());
    let snapshot = sender.snapshot(None, None)?;
    assert!(
        snapshot["network_warning"]
            .as_str()
            .unwrap()
            .contains("DM history recovery paused")
    );
    assert!(
        sender
            .direct
            .select_copies(vec![[5; 32]; 64], &mut BTreeSet::new())
            .is_none()
    );
    for chat in [SAFE_CHAT, GENERAL_CHAT, &chat] {
        sender.apply(json!({"op":"submit","chat":chat,"id":"after","text":"after"}))?;
    }
    drop(sender);
    let mut sender = open()?;
    assert_eq!(
        sender.snapshot(None, None)?["rows"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let offer = sender.next_copy(b.id(), 0, 100_000_000)?.unwrap();
    // Start the private reducer with a future control. Once supported,
    // the original signed position must be reused, not issued a second time.
    let held = paused::pause(&dir, &directory)?;
    sender.direct = Messages::open(&dir, &held, &mut sender.history, &sender.key);
    assert!(!sender.direct.copies_damaged());
    assert!(sender.next_copy(b.id(), 0, 100_000_000)?.is_none());
    sender.direct.resume_copies(&directory, &mut sender.history);
    assert!(sender.next_copy(b.id(), 0, 100_000_000)?.unwrap().wire == offer.wire);
    Ok(())
}
