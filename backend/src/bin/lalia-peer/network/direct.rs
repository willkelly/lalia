//! Private local journal extensions. Never publish these IDs on a feed.
use super::*;
use lalia::network_seal::direct::{Delivered, Displayed, Origin, PRIVATE, Pause, Text};
use lalia::network_sync::{Direct, DirectAck, Push};
use lalia::network_view::TextRows;
use lalia_core::roster::direct::inbox::{BATCH, Inbox, Incoming};
#[cfg(test)]
use lalia_core::roster::direct::inbox::{MAX_UNREAD, MAX_UNREAD_BYTES};
use lalia_core::roster::direct::outbox::{Destination, Outbox};
use lalia_core::roster::direct::{
    Draft, Wire,
    gaps::{Gaps, Notice, Position},
};
use lalia_core::roster::{Roster, direct::Post};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::Instant;

const RETIRED: &str =
    "Original sending device is no longer authorized. Delivery may already have occurred.";
const REMOVED_PEER: &str =
    "Recipient is no longer a network member. Delivery may already have occurred.";
const UNAVAILABLE: &str = "Direct messages are unavailable for this account.";
const CHECKING: &str = "Checking blocks on your other devices…";
const STALE: &str = "Block settings changed. Review them again.";

pub(super) fn account(chat: &str) -> Option<Id> {
    let text = chat.strip_prefix('@')?;
    let mut id = [0; 32];
    hex::decode_to_slice(text, &mut id).ok()?;
    (hex::encode(id) == text).then_some(id)
}

#[path = "direct/blocks.rs"]
mod blocks;
pub(super) use blocks::Exchange;
#[path = "direct/chain.rs"]
mod chain;
#[path = "direct/dispatch.rs"]
mod dispatch;
#[path = "direct/journal.rs"]
mod journal;
#[path = "direct/pickup.rs"]
mod pickup;
#[path = "direct/projection.rs"]
mod projection;
#[cfg(target_os = "linux")]
#[path = "direct/ranges.rs"]
mod ranges;
#[path = "direct/storage.rs"]
mod storage;
use journal::Record;

/// The read-only synthetic benchmark admits only the two initial block
/// records, never private messages. Do not settle or repair any witness.
#[cfg(feature = "storage-trial")]
pub(super) fn trial_bootstrap(
    dir: &Path,
    genesis: Id,
    key: &SigningKey,
    records: &[Vec<u8>],
) -> io::Result<()> {
    let mut chain = chain::Chain::new(dir, genesis, key);
    let mut skipped = false;
    for (i, bytes) in records.iter().enumerate() {
        let [PRIVATE, data @ ..] = bytes.as_slice() else {
            return Err(invalid(STORAGE));
        };
        let frame = serde_json::from_slice(&chain.open(data)?)?;
        let record = journal::decode(&frame, &mut skipped).map_err(|_| invalid(STORAGE))?;
        if skipped
            || !matches!(
                (i, record),
                (
                    0,
                    Some(Record::AccountBlocks {
                        signup: Some(_),
                        ..
                    })
                ) | (1, Some(Record::BlockBaseline(_)))
            )
        {
            return Err(invalid(STORAGE));
        }
    }
    match (records.len(), chain.inspect()?) {
        (0, chain::Selection::Empty) | (2, chain::Selection::Exact) => Ok(()),
        _ => Err(invalid(STORAGE)),
    }
}

struct Entry {
    post: Post,
    received: i64,
    origin: Origin,
    via_courier: bool,
}

#[derive(Default)]
struct Thread {
    order: BTreeSet<(i64, Id)>,
    recovered: BTreeSet<(i64, Id)>,
    projection: projection::Cache,
    #[cfg(test)]
    builds: usize,
    // Only a live commit can extend a run, never a restored local row.
    writer: Option<(Id, Position, Id)>,
    clients: BTreeMap<String, Id>,
    displayed: (i64, Id),
    late: BTreeSet<Id>,
    inbox: Inbox,
    capacity: watch::Sender<()>,
    pickup: pickup::Pending,
}

impl Thread {
    fn position(thread: Option<&Self>, device: Id) -> io::Result<Option<Position>> {
        if let Some((writer, position, event)) = thread.and_then(|t| t.writer)
            && writer == device
        {
            return Ok(position.next(event));
        }
        let mut run = [0; 16];
        seal::random(&mut run)?;
        Ok(Some(Position::first(run)))
    }

    fn advance(&mut self, position: (i64, Id), live: Option<(u64, u64)>) {
        self.projection.invalidate();
        self.inbox.display(position, live);
        self.displayed = self.displayed.max(position);
    }
}

pub(super) struct Messages {
    started: Instant,
    phase: u64,
    chain: chain::Chain,
    threads: BTreeMap<Id, Thread>,
    entries: BTreeMap<Id, Entry>,
    recovered: BTreeMap<Id, Entry>,
    #[cfg(target_os = "linux")]
    ranges: ranges::Ranges,
    outgoing: Outbox,
    pause: Option<Pause>,
    skipped: bool,
    blocked: BTreeSet<Id>,
    gates: blocks::Gates,
    legacy_prefix: bool,
    checking: bool,
    ledger: Option<blocks::Ledger>,
    couriers: storage::Couriers,
    dispatch: dispatch::Dispatch,
}

impl Messages {
    pub(super) fn has_client(&self, peer: Id, id: &str) -> bool {
        self.threads
            .get(&peer)
            .is_some_and(|t| t.clients.contains_key(id))
    }

    pub(super) fn explicitly_blocked(&self, peer: &Id) -> bool {
        self.blocked.contains(peer)
    }

    pub(super) fn file_post(&self, event: &Id) -> Option<(&Post, &history::channel::FileObject)> {
        let entry = self
            .entries
            .get(event)
            .or_else(|| self.recovered.get(event))?;
        Some((&entry.post, entry.post.file()?))
    }

    pub(super) fn file_owner(
        &self,
        directory: &Directory,
        local: EndpointId,
        peer: Id,
    ) -> Option<Id> {
        if !self.ready() || self.restricted().contains(&peer) {
            return None;
        }
        let roster = &directory.roster;
        let grant = roster.direct_peer(local.as_bytes(), peer)?;
        roster.stable_account(&grant.account)
    }

    pub(super) fn blocks_known(&self) -> bool {
        self.pause.is_none()
    }

    pub(super) fn ready(&self) -> bool {
        self.blocks_known() && !self.checking
    }

    // The picker gets no DM rows, delivery state, or blocks on former
    // members. Only live chat may settle interrupted private writes.
    pub(super) fn friends(
        dir: &Path,
        directory: &Directory,
        history: &History,
        key: &SigningKey,
        members: &BTreeMap<String, String>,
        view: &mut Value,
    ) {
        let messages = Self::reduce(dir, directory, history, key);
        if messages.ready()
            && matches!(
                messages.chain.inspect(),
                Ok(chain::Selection::Empty | chain::Selection::Exact)
            )
        {
            let active: BTreeSet<_> = members.values().collect();
            view["direct_messages"] = true.into();
            view["blocked_accounts"] = json!(
                messages
                    .restricted()
                    .iter()
                    .map(hex::encode)
                    .filter(|id| active.contains(id))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn blocked(&self) -> &BTreeSet<Id> {
        self.restricted()
    }

    pub(super) fn open(
        dir: &Path,
        directory: &Directory,
        history: &mut History,
        key: &SigningKey,
    ) -> Self {
        let mut messages = Self::load(dir, directory, history, key);
        #[cfg(target_os = "linux")]
        messages.resume_copies(directory, history);
        if messages.blocks_known() {
            history.feed.enable_direct();
            if history.log.failure().is_none() {
                history.feed.enable_blocks();
                messages.couriers.open(dir, directory, history.local, key);
                messages.dispatch.expire(storage::millis(now()));
                history.feed.enable_couriers(messages.couriers.storing());
            }
        }
        messages
    }

    fn load(dir: &Path, directory: &Directory, history: &History, key: &SigningKey) -> Self {
        let mut messages = Self::reduce(dir, directory, history, key);
        let check = match messages.pause {
            None => messages.chain.reconcile(history.log.failure().is_none()),
            Some(Pause::Unsupported) => messages.chain.inspect().map(|_| ()),
            Some(Pause::Damaged) => Ok(()),
        };
        if let Err(error) = check {
            eprintln!("Could not verify private history: {error}");
            messages.pause = Some(Pause::Damaged);
        }
        messages
    }

    // Replay only. Migration must compare the independently settled tip
    // without running reconciliation, cleanup, or any of open's effects.
    fn reduce(dir: &Path, directory: &Directory, history: &History, key: &SigningKey) -> Self {
        let mut messages = Self {
            started: Instant::now(),
            phase: rand::random_range(0..BATCH),
            chain: chain::Chain::for_history(dir, directory.genesis(), key, history),
            threads: BTreeMap::new(),
            entries: BTreeMap::new(),
            recovered: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            ranges: ranges::Ranges::default(),
            outgoing: Outbox::default(),
            pause: None,
            skipped: false,
            blocked: BTreeSet::new(),
            gates: blocks::Gates::default(),
            legacy_prefix: false,
            checking: false,
            ledger: None,
            couriers: storage::Couriers::default(),
            dispatch: dispatch::Dispatch::default(),
        };
        for (index, bytes) in history.extensions.iter().enumerate() {
            if let [PRIVATE, data @ ..] = bytes.as_slice()
                && let Err(reason) = messages.replay(directory, history, index, data)
            {
                messages.pause = Some(reason);
                break;
            }
        }
        messages.finish_block_replay();
        messages.refresh_fences(&directory.roster);
        messages
    }

    fn elapsed(&self) -> u64 {
        self.started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }

    pub(super) fn next_capacity(&self) -> impl Future<Output = ()> + use<> {
        let deadline = self
            .threads
            .values()
            .flat_map(|thread| {
                thread
                    .inbox
                    .deadline()
                    .into_iter()
                    .chain(thread.pickup.wake)
            })
            .min()
            .map(|ms| self.started + Duration::from_millis(ms));
        async move {
            match deadline {
                Some(time) => tokio::time::sleep_until(time).await,
                None => std::future::pending().await,
            }
        }
    }

    pub(super) fn release_capacity(&mut self) {
        let time = self.elapsed();
        for thread in self.threads.values_mut() {
            if thread.inbox.release(time) || thread.pickup.wake.is_some_and(|due| due <= time) {
                thread.capacity.send_replace(());
                thread.pickup.notify(time);
            }
        }
    }

    fn replay(
        &mut self,
        directory: &Directory,
        history: &History,
        _index: usize,
        data: &[u8],
    ) -> std::result::Result<(), Pause> {
        let local = history.local;
        #[cfg(target_os = "linux")]
        let previous = self.chain.tip;
        let plaintext = self.chain.open(data).map_err(|_| Pause::Damaged)?;
        let frame: journal::Frame =
            serde_json::from_slice(&plaintext).map_err(|_| Pause::Damaged)?;
        self.chain.delimit(&frame.record);
        // Stop application at the first unsupported operation. Continue
        // authenticating ciphertext, including the frame that stopped us.
        if self.pause == Some(Pause::Unsupported) {
            return self.inspect_blocks(&directory.roster, local, &frame);
        }
        let record = match journal::decode(&frame, &mut self.skipped) {
            Ok(record) => record,
            Err(Pause::Unsupported) => {
                self.pause = Some(Pause::Unsupported);
                return self.inspect_blocks(&directory.roster, local, &frame);
            }
            Err(error) => return Err(error),
        };
        match self.replay_blocks(&directory.roster, local, &frame, record.as_ref()) {
            Ok(()) => {}
            Err(Pause::Unsupported) => {
                self.pause = Some(Pause::Unsupported);
                self.unbounded_blocks();
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        let Some(record) = record else {
            return Ok(());
        };
        match record {
            Record::Text(Text {
                origin,
                revision,
                device,
                received,
                wire,
            }) => {
                let post = if origin == Origin::Local {
                    directory
                        .roster
                        .restore_local_direct(revision, device, &wire)
                } else {
                    directory.roster.restore_direct(revision, device, &wire)
                }
                .ok_or(Pause::Damaged)?;
                #[cfg(target_os = "linux")]
                if history.log.sqlite().is_some() {
                    self.ranges.original(post.event, _index, previous);
                }
                self.install(post, received, origin, None);
            }
            Record::Delivered(Delivered {
                event,
                endpoint,
                recipient,
                via_courier,
            }) => {
                self.delivered(event, endpoint, recipient, via_courier)
                    .ok_or(Pause::Damaged)?;
            }
            Record::AccountBlocks { .. }
            | Record::AccountBlock { .. }
            | Record::BlockImport { .. }
            | Record::BlockKnown(_)
            | Record::BlockBaseline(_)
            | Record::BlockRecovery(_)
            | Record::BlockApply(_)
            | Record::BlockResolve { .. }
            | Record::BlockImportEnd(_) => {}
            Record::Block { peer, blocked } => {
                self.block(peer, blocked);
                if !blocked {
                    self.clear_custody(peer, false);
                }
            }
            Record::Custody(charge) => self.restore_custody(charge)?,
            Record::Dispatch(page) => self.dispatch.restore(page).ok_or(Pause::Damaged)?,
            Record::Deposit(seal::direct::dispatch::Deposit {
                peer,
                position,
                ticket,
                outcome,
            }) => {
                self.dispatch
                    .result(peer, position, ticket, outcome)
                    .ok_or(Pause::Damaged)?;
            }
            Record::Withdrawn(record) => self.dispatch.withdraw(record.peer),
            Record::Couriers(setting) => self.couriers.configure(setting)?,
            Record::Displayed(Displayed { peer, event }) => {
                let entry = self.entries.get(&event).ok_or(Pause::Damaged)?;
                self.threads
                    .get_mut(&peer)
                    .ok_or(Pause::Damaged)?
                    .advance((entry.post.created, event), None);
            }
        }
        Ok(())
    }

    fn save(&mut self, history: &mut History, record: &Record) -> io::Result<()> {
        let effect = self.ledger.as_ref().map(blocks::Ledger::unchanged);
        let data = zeroize::Zeroizing::new(journal::payload(record, effect)?);
        self.chain.append(history, &data)
    }

    fn block(&mut self, peer: Id, blocked: bool) {
        if blocked {
            self.blocked.insert(peer);
        } else {
            self.blocked.remove(&peer);
            if let Some(thread) = self.threads.get(&peer) {
                thread.capacity.send_replace(());
            }
        }
        self.gates.refresh(peer, blocked);
    }

    fn install(&mut self, post: Post, received: i64, origin: Origin, live: Option<u64>) {
        let remote = matches!(origin, Origin::Remote | Origin::Courier);
        let peer = if remote { post.sender } else { post.recipient };
        let thread = self.threads.entry(peer).or_default();
        if self.recovered.remove(&post.event).is_some() {
            thread.recovered.remove(&(post.created, post.event));
        }
        if !thread.order.insert((post.created, post.event)) {
            return;
        }
        thread.projection.invalidate().record(&post);
        if (post.created, post.event) < thread.displayed {
            thread.late.insert(post.event);
        }
        if origin == Origin::Local {
            if live.is_some()
                && let Some(position) = post.position
            {
                thread.writer = Some((post.device, position, post.event));
            }
            thread.clients.insert(post.client.clone(), post.event);
            self.outgoing.append(post.event, post.recipient);
            self.dispatch.queue(post.event, received);
        } else if remote {
            thread
                .inbox
                .record((post.created, post.event), post.text().len(), live);
        }
        self.entries.insert(
            post.event,
            Entry {
                post,
                received,
                origin,
                via_courier: origin == Origin::Courier,
            },
        );
    }

    fn delivered(
        &mut self,
        event: Id,
        endpoint: Id,
        recipient: bool,
        via_courier: bool,
    ) -> Option<bool> {
        let first = self.outgoing.committed(&event, endpoint, recipient)?;
        if first {
            let entry = self.entries.get_mut(&event)?;
            self.threads
                .get_mut(&entry.post.recipient)?
                .projection
                .invalidate();
            entry.via_courier = via_courier;
            self.dispatch.settled(event, entry.received);
        }
        Some(first)
    }

    fn accept(
        &mut self,
        history: &mut History,
        post: Post,
        wire: Wire,
        origin: Origin,
    ) -> io::Result<bool> {
        if self.entries.contains_key(&post.event) {
            return Ok(false);
        }
        let received = now();
        #[cfg(target_os = "linux")]
        let previous = self.chain.tip;
        self.save(
            history,
            &Record::Text(Text {
                origin,
                revision: post.revision,
                device: post.device,
                received,
                wire,
            }),
        )?;
        #[cfg(target_os = "linux")]
        if history.log.sqlite().is_some() {
            self.ranges
                .original(post.event, history.extensions.len() - 1, previous);
            history.feed.wake_copies();
        }
        self.install(post, received, origin, Some(self.elapsed()));
        Ok(true)
    }

    fn next(
        &self,
        roster: &Roster,
        local: &Id,
        peer: Id,
        endpoint: &Id,
        cursor: usize,
    ) -> Option<Push> {
        let grant = roster.active(local)?;
        let own = roster.stable_account(&grant.account)?;
        let destination = if peer == own {
            Destination::Mirror
        } else if self.restricted().contains(&peer) {
            return None;
        } else {
            Destination::Recipient(peer)
        };
        let (next, event) = self.outgoing.next(destination, endpoint, cursor, |id| {
            let entry = &self.entries[id];
            entry.post.matches_writer(&grant)
                && entry.post.sender == own
                && !self.restricted().contains(&entry.post.recipient)
                && roster.direct_peer(local, entry.post.recipient).is_some()
        })?;
        Some(Push {
            next,
            event,
            wire: self.entries[&event].post.local_wire()?.clone(),
        })
    }

    pub(super) fn decorate(
        &mut self,
        view: &mut Value,
        authors: &BTreeMap<Id, EndpointId>,
        local: EndpointId,
        roster: &Roster,
    ) -> io::Result<()> {
        if self.ready() {
            view["direct_messages"] = true.into();
            self.couriers.decorate(view);
        }
        if !self.ready() || self.skipped {
            let warning = match self.pause {
                Some(Pause::Unsupported) => {
                    view["direct_state"] = "paused_unsupported".into();
                    "Direct messages and voice are paused. Update Lalia to load the full block list."
                }
                Some(Pause::Damaged) => {
                    view["direct_state"] = "damaged".into();
                    "Could not verify the block list. Direct messages and voice are paused. Check storage and reopen Lalia. If needed, restore a matching profile backup."
                }
                None if self.checking => {
                    view["direct_state"] = "checking_blocks".into();
                    CHECKING
                }
                None => "Some saved direct message details require an update.",
            };
            view["network_warning"] = match view["network_warning"].as_str() {
                Some(previous) => format!("{previous} {warning}").into(),
                None => warning.into(),
            };
        }
        view["blocked_accounts"] = json!(
            self.restricted()
                .iter()
                .map(hex::encode)
                .collect::<Vec<_>>()
        );
        let pending: Vec<_> = self
            .restricted()
            .difference(&self.blocked)
            .filter(|target| self.gates.contains(target))
            .map(hex::encode)
            .collect();
        if !pending.is_empty() {
            view["pending_blocks"] = json!(pending);
        }
        if self.threads.is_empty() {
            return Ok(());
        }
        let mut names = BTreeMap::new();
        if let Some(hints) = view["network_names"].as_object() {
            for hint in hints.values() {
                if let Some(account) = hint["account"].as_str()
                    && let Some(label) = hint["local_label"]
                        .as_str()
                        .or_else(|| hint["self_name"].as_str())
                {
                    names
                        .entry(account.to_owned())
                        .or_insert_with(|| label.to_owned());
                }
            }
        }
        let grant = roster.active(local.as_bytes());
        let removed: BTreeSet<_> = roster.removed_accounts().collect();
        let time = storage::millis(now());
        for (peer, thread) in &mut self.threads {
            if thread.order.is_empty() && thread.recovered.is_empty() {
                continue;
            }
            let account = hex::encode(peer);
            let chat = format!("@{account}");
            let label = names
                .get(&account)
                .map(String::as_str)
                .unwrap_or(&account[..8]);
            view["chats"]
                .as_array_mut()
                .ok_or_else(|| invalid("missing snapshot chats"))?
                .push(json!({"id":chat,"name":format!("@{label}"),"kind":"dm","encrypted":true}));
            let rows = view["rows"]
                .as_array_mut()
                .ok_or_else(|| invalid("missing snapshot rows"))?;
            let retired_peer = removed.contains(peer);
            let projection = thread.rows(
                &self.entries,
                &self.recovered,
                &self.outgoing,
                authors,
                local,
            )?;
            rows.reserve(projection.len());
            for cached in projection {
                let entry = self
                    .entries
                    .get(&cached.event)
                    .or_else(|| self.recovered.get(&cached.event))
                    .ok_or_else(|| invalid("missing direct event"))?;
                let post = &entry.post;
                let mut row = cached.render(&chat, entry);
                if entry.origin == Origin::Local && !cached.sent {
                    let reason = if roster.retired_direct_writer(post, grant.as_ref()) {
                        Some(RETIRED)
                    } else if retired_peer {
                        Some(REMOVED_PEER)
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        row["status"] = "rejected".into();
                        row["reason"] = reason.into();
                        row["undeliverable"] = true.into();
                    } else {
                        self.dispatch.decorate(&mut row, entry, roster, time);
                    }
                }
                rows.push(row);
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    Submit {
        id: String,
        text: String,
        #[serde(rename = "ts")]
        _ts: Option<i64>,
        #[serde(rename = "reply")]
        _reply: Option<()>,
    },
    Retry {
        id: String,
    },
    Displayed {
        event_id: String,
    },
}

impl Session<'_> {
    pub(super) fn direct_command(&mut self, peer: Id, mut command: Value) -> Result<()> {
        let fields = command.as_object_mut().ok_or(UNAVAILABLE)?;
        fields.remove("chat");
        fields.remove("seq");
        let command = serde_json::from_value::<Command>(command)
            .map_err(|_| "Direct messages support plain text only.")?;
        if !self.direct.blocks_known() {
            return Err(UNAVAILABLE.into());
        }
        if self.direct.checking {
            return Err(CHECKING.into());
        }
        if let Command::Displayed { event_id } = command {
            let mut event = [0; 32];
            hex::decode_to_slice(event_id, &mut event)?;
            if self.direct.recovered.contains_key(&event) {
                return Ok(());
            }
            let entry = self.direct.entries.get(&event).ok_or(UNAVAILABLE)?;
            let position = (entry.post.created, event);
            let thread = self
                .direct
                .threads
                .get(&peer)
                .filter(|t| t.order.contains(&position))
                .ok_or(UNAVAILABLE)?;
            if position > thread.displayed || thread.inbox.unread_through(position) {
                self.direct.save(
                    &mut self.history,
                    &Record::Displayed(Displayed { peer, event }),
                )?;
                let live = (self.direct.elapsed(), self.direct.phase);
                self.direct
                    .threads
                    .get_mut(&peer)
                    .ok_or(UNAVAILABLE)?
                    .advance(position, Some(live));
            }
            return Ok(());
        }
        if let Some(reason) = self.read_only() {
            return Err(reason.into());
        }
        match command {
            Command::Submit { id, text, .. } => self.submit_direct(peer, &id, &text, None),
            Command::Retry { id } => {
                let grant = self.direct_grant(peer)?;
                let entry = self
                    .direct
                    .threads
                    .get(&peer)
                    .and_then(|t| t.clients.get(&id))
                    .and_then(|id| self.direct.entries.get(id))
                    .ok_or("Unknown local message")?;
                if self
                    .directory
                    .roster
                    .retired_direct_writer(&entry.post, Some(&grant))
                {
                    return Err(RETIRED.into());
                }
                self.history.feed.wake_direct(true);
                self.history.feed.wake_couriers(true);
                Ok(())
            }
            Command::Displayed { .. } => unreachable!(),
        }
    }

    fn direct_grant(&self, peer: Id) -> Result<history::PostGrant> {
        let grant = self
            .directory
            .roster
            .direct_peer(self.local.as_bytes(), peer)
            .ok_or(UNAVAILABLE)?;
        if self.direct.restricted().contains(&peer) {
            return Err("Unblock this account to send direct messages.".into());
        }
        Ok(grant)
    }

    pub(super) fn submit_direct(
        &mut self,
        peer: Id,
        id: &str,
        text: &str,
        file: Option<&history::channel::FileObject>,
    ) -> Result<()> {
        if !self.direct.ready() || self.read_only().is_some() {
            return Err(UNAVAILABLE.into());
        }
        let grant = self.direct_grant(peer)?;
        let thread = self.direct.threads.get(&peer);
        if text.len() > MAX_TEXT {
            return Err("Message not sent. Limit: 16,384 UTF-8 bytes.".into());
        }
        if self.direct.has_client(peer, id) {
            return Err("Duplicate local message ID.".into());
        }
        let last = self
            .direct
            .outgoing
            .last(&peer)
            .map_or(0, |id| self.direct.entries[id].post.created);
        let roster = &self.directory.roster;
        let wire = roster
            .sign_direct_body(
                self.local.as_bytes(),
                &self.key,
                peer,
                Draft {
                    client: id,
                    text,
                    created: now().max(last + 1),
                    position: Thread::position(thread, grant.device)?,
                },
                file,
            )
            .ok_or("Cannot send this direct message. Check the text or start a new draft.")?;
        let wire = Wire::from(wire);
        let post = roster
            .restore_local_direct(grant.account, grant.device, &wire)
            .ok_or(UNAVAILABLE)?;
        if file.is_some() {
            self.files
                .as_mut()
                .ok_or(UNAVAILABLE)?
                .remember_direct(&self.key, peer, self.local, post.event)?;
        }
        self.direct
            .accept(&mut self.history, post, wire, Origin::Local)?;
        self.history.feed.wake_direct(false);
        self.history.feed.wake_couriers(false);
        Ok(())
    }

    pub(super) fn set_dm_block(&mut self, command: Value) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Block {
            account: String,
            blocked: bool,
            review: Option<String>,
            #[serde(rename = "seq")]
            _seq: Option<u64>,
            #[serde(rename = "op")]
            _op: String,
        }
        let Block {
            account: id,
            blocked,
            review,
            ..
        } = serde_json::from_value(command)?;
        let peer = account(&format!("@{id}")).ok_or(UNAVAILABLE)?;
        if !self.direct.blocks_known()
            || (!self.direct.blocked.contains(&peer)
                && self
                    .directory
                    .roster
                    .direct_peer(self.local.as_bytes(), peer)
                    .is_none())
        {
            return Err(UNAVAILABLE.into());
        }
        if !blocked && (self.direct.checking || self.direct.gates.contains(&peer)) {
            return Err("Waiting for block settings from another device.".into());
        }
        if !blocked && (review.is_none() || review != self.block_review()) {
            return Err(STALE.into());
        }
        if self.direct.blocked.contains(&peer) != blocked
            || !blocked && self.direct.gates.fenced(&peer)
        {
            self.save_block(peer, blocked)?;
            self.direct.block(peer, blocked);
            self.restrict_private_files();
            self.history.feed.wake_blocks();
            self.history.feed.wake_couriers(true);
            if !blocked {
                self.direct.clear_custody(peer, true);
                self.history.feed.wake_direct(true);
            }
        }
        Ok(())
    }

    pub(super) fn sync_direct(
        &mut self,
        source: EndpointId,
        full: bool,
        action: Direct,
    ) -> Result<bool> {
        let roster = &self.directory.roster;
        let endpoint = *source.as_bytes();
        let local = self.local.as_bytes();
        let remote = self
            .directory
            .local_grant(source)
            .and_then(|grant| roster.stable_account(&grant.account))
            .filter(|_| full && self.direct.blocks_known() && self.read_only().is_none());
        match action {
            Direct::Blocks(step) => return self.exchange_blocks(source, remote.is_some(), step),
            Direct::Next(cursor, answer) => {
                let _ = answer.send(
                    remote
                        .filter(|_| self.direct.ready())
                        .and_then(|peer| self.direct.next(roster, local, peer, &endpoint, cursor)),
                );
            }
            Direct::Receive(wire, answer) => {
                let Some(peer) = remote else {
                    let _ = answer.send(Ok(DirectAck::Deferred));
                    return Ok(false);
                };
                let Some(post) = roster.receive_direct(local, &endpoint, &wire) else {
                    let _ = answer.send(Ok(DirectAck::Rejected));
                    return Ok(false);
                };
                let mirror = roster.stable_account(
                    &self
                        .directory
                        .local_grant(self.local)
                        .ok_or(UNAVAILABLE)?
                        .account,
                ) == Some(peer);
                let time = self.direct.elapsed();
                let existing = self.direct.entries.get(&post.event);
                let via_courier =
                    !mirror && existing.is_some_and(|entry| entry.origin == Origin::Courier);
                let incoming = if existing.is_some() {
                    Incoming::Duplicate
                } else if mirror {
                    Incoming::Mirror
                } else {
                    Incoming::Remote(post.text().len())
                };
                let account = if mirror { post.recipient } else { peer };
                let blocked = self.direct.checking || self.direct.restricted().contains(&account);
                let thread = self.direct.threads.entry(account).or_default();
                if (mirror && blocked && existing.is_none())
                    || !thread.inbox.admit(incoming, blocked, time)
                {
                    let _ = answer.send(Err(thread.capacity.subscribe()));
                    return Ok(false);
                }
                let changed = self.direct.accept(
                    &mut self.history,
                    post,
                    wire,
                    if mirror {
                        Origin::Mirror
                    } else {
                        Origin::Remote
                    },
                )?;
                let _ = answer.send(Ok(DirectAck::Accepted { via_courier }));
                return Ok(changed);
            }
            Direct::Accepted { event, via_courier } => {
                if let Some(peer) = remote
                    && let Some(entry) = self.direct.entries.get(&event)
                    && roster
                        .active(local)
                        .is_some_and(|grant| entry.post.matches_writer(&grant))
                {
                    let destination = if entry.post.sender == peer {
                        Destination::Mirror
                    } else {
                        Destination::Recipient(peer)
                    };
                    if !self
                        .direct
                        .outgoing
                        .needs_receipt(&event, &endpoint, destination)
                    {
                        return Ok(false);
                    }
                    let recipient = matches!(destination, Destination::Recipient(_));
                    let via_courier = recipient && via_courier;
                    self.direct.save(
                        &mut self.history,
                        &Record::Delivered(Delivered {
                            event,
                            endpoint,
                            recipient,
                            via_courier,
                        }),
                    )?;
                    return self
                        .direct
                        .delivered(event, endpoint, recipient, via_courier)
                        .ok_or_else(|| UNAVAILABLE.into());
                }
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
#[path = "direct/crash.rs"]
mod crash;
#[cfg(all(test, target_os = "linux"))]
#[path = "direct/migration.rs"]
mod migration;
#[cfg(test)]
#[path = "direct/properties.rs"]
mod properties;

#[cfg(test)]
pub(super) use properties::profiles as paired_profiles;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_an_authorized_full_link_can_accept_waiting_text() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (a, b, compatible, paused) = super::super::paused::profiles(tmp.path()).await?;
        let writer = tmp.path().join("alice");
        let mut author = super::super::paused::session(&writer, compatible.clone())?;
        let receiver = tmp.path().join("bob");
        let mut reader = super::super::paused::session(&receiver, compatible.clone())?;
        let stable = |id: EndpointId| {
            compatible
                .roster
                .stable_account(&compatible.local_grant(id).unwrap().account)
                .unwrap()
        };
        let target = stable(b.id());
        let peer = stable(a.id());
        let chat = format!("@{}", hex::encode(target));
        author.apply(json!({"op":"submit","chat":chat,"id":"1","text":"private"}))?;
        let (tx, rx) = oneshot::channel();
        author.sync_direct(b.id(), true, Direct::Next(0, tx))?;
        let push = rx.await?.unwrap();
        // Check before the wire leaves the writer. An empty third-party
        // snapshot alone could mean its reader discarded a leaked packet.
        let endpoint = SigningKey::from_bytes(&[41; 32]);
        let third = EndpointId::from_bytes(&endpoint.verifying_key().to_bytes())?;
        let guest = lalia_core::roster::Account::certify(
            compatible.roster.network(),
            &SigningKey::from_bytes(&[42; 32]),
            &[lalia_core::roster::Device {
                incarnation: [43; 32],
                endpoint: &endpoint,
                signing_key: &SigningKey::from_bytes(&[44; 32]),
            }],
        )
        .map_err(invalid)?;
        Arc::make_mut(&mut author.directory).roster = compatible
            .roster
            .invite(&author.key, guest)
            .map_err(invalid)?;
        assert!(author.directory.active(third));
        let (tx, rx) = oneshot::channel();
        author.sync_direct(third, true, Direct::Next(0, tx))?;
        assert!(rx.await?.is_none());
        author.sync_direct(
            third,
            true,
            Direct::Accepted {
                event: push.event,
                via_courier: true,
            },
        )?;
        assert!(!author.direct.outgoing.sent(&push.event));
        for full in [false, true] {
            if full {
                reader.directory = paused.clone();
            }
            let (tx, rx) = oneshot::channel();
            reader.sync_direct(a.id(), full, Direct::Receive(push.wire.clone(), tx))?;
            assert!(matches!(rx.await?, Ok(DirectAck::Deferred)));
            assert!(reader.direct.entries.is_empty());
        }
        author.directory = paused;
        let (tx, rx) = oneshot::channel();
        author.sync_direct(b.id(), true, Direct::Next(0, tx))?;
        assert!(rx.await?.is_none());
        assert!(
            author
                .apply(json!({"op":"retry","chat":chat,"id":"1"}))
                .is_err()
        );
        reader.directory = compatible.clone();
        for (count, bytes) in [(MAX_UNREAD, 1), (MAX_UNREAD_BYTES / MAX_TEXT, MAX_TEXT)] {
            let thread = reader.direct.threads.entry(peer).or_default();
            for n in 0..count {
                thread
                    .inbox
                    .record((i64::try_from(n)?, [0; 32]), bytes, None);
            }
            let (tx, rx) = oneshot::channel();
            reader.sync_direct(a.id(), true, Direct::Receive(push.wire.clone(), tx))?;
            let mut capacity = rx.await?.unwrap_err();
            assert!(reader.direct.entries.is_empty());
            reader
                .direct
                .threads
                .get_mut(&peer)
                .unwrap()
                .advance((1000, [0; 32]), Some((0, 10)));
            assert!(!capacity.has_changed()?);
            reader.direct.started = Instant::now() - Duration::from_millis(10);
            reader.direct.next_capacity().await;
            reader.direct.release_capacity();
            assert!(capacity.has_changed()?);
            capacity.changed().await?;
        }
        let (tx, rx) = oneshot::channel();
        reader.sync_direct(a.id(), true, Direct::Receive(push.wire, tx))?;
        assert_eq!(
            rx.await?.unwrap(),
            DirectAck::Accepted { via_courier: false }
        );
        assert!(reader.direct.entries.contains_key(&push.event));
        Ok(())
    }
}
