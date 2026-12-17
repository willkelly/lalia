//! Public network channel. Each authenticated link has independent
//! bidirectional sync. Only this event loop publishes history or receipts.
use super::{account, existing_identity, registration, stage};
use iroh::{EndpointId, endpoint::Connection};
use lalia::{
    Ack, Input,
    network_log::{
        Access, Log, ProfileLock, Salvage,
        safe::{POST as SAFE_POST, PRIVATE_WITNESS, RECEIPT as SAFE_RECEIPT},
    },
    network_routes::{self, Routes},
    network_seal as seal,
    network_sync::{Action, ChatKeys, ControlReply, Event, Feed, FolderSupport, notify_removal},
    network_view::{Snapshot, Status},
    transport,
};
use lalia_core::{
    GENERAL_CHAT, SAFE_CHAT,
    history::{
        self, Id,
        channel::{Channel, MAX_TEXT, channel_name_key, native_scope},
    },
    roster::CurrentNames,
    safe::Wire,
    signed::SigningKey,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::BufReader,
    sync::{Notify, mpsc, oneshot, watch},
    task::{JoinSet, block_in_place},
};

#[path = "network/attachments.rs"]
mod attachments;
#[path = "network/bookmarks.rs"]
mod bookmarks;
#[path = "network/commands.rs"]
mod commands;
#[cfg(target_os = "linux")]
#[path = "network/copies.rs"]
mod copies;
#[path = "network/direct.rs"]
mod direct;
#[path = "network/failover.rs"]
mod failover;
#[cfg(test)]
#[path = "network/file_requests.rs"]
mod file_requests;
#[path = "network/general.rs"]
mod general;
#[path = "network/notices.rs"]
mod notices;
#[path = "network/party.rs"]
mod party;
#[cfg(test)]
#[path = "network/paused.rs"]
mod paused;
#[path = "network/pending.rs"]
mod pending;
#[path = "network/profile.rs"]
mod profile;
#[path = "network/relay.rs"]
mod relay;
#[cfg(target_os = "linux")]
#[path = "network/runner.rs"]
mod runner;
#[path = "network/store.rs"]
mod store;
#[path = "network/stream.rs"]
mod stream;
#[cfg(target_os = "linux")]
#[path = "network/voice.rs"]
mod voice;
use notices::Notices;
use pending::{FORWARDED, HELD, Pending, UNVERIFIED, WITHDRAWN};
#[cfg(test)]
use profile::configure_fixture;
use profile::{Directory, Labels};
pub(super) use profile::{configure, require_settled_sign_in, require_storage};
use relay::Relay;
use store::Store;
use stream::Stream;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
pub(super) struct StaleDeviceReview;

impl std::fmt::Display for StaleDeviceReview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Device list changed. Review devices again.")
    }
}

impl std::error::Error for StaleDeviceReview {}

#[derive(Debug)]
pub(super) struct ProfileBusy;

impl std::fmt::Display for ProfileBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This profile is already open in another window.")
    }
}

impl std::error::Error for ProfileBusy {}

const UPDATE: &str = "Update Lalia to keep sending.";
const REJECTED: &str = "Another member rejected a message. Your saved messages are unchanged.";
const ACCOUNT_UPDATE: &str =
    "Update Lalia to check a change to your account. Sharing from this device is paused.";
const RECOVERY_CONFLICT: &str = "Conflicting recoveries for your account. Sharing is paused. Keep your recovery codes and this profile. This version cannot resolve the conflict. See doc/recovery.md.";
const DAMAGED: &str =
    "Some saved history could not be verified. Showing recovered messages offline.";
const STORAGE: &str = "Could not save network history. Check free space and permissions, then reopen Lalia. If the problem persists, keep this profile and restore a matching backup separately.";
const REMOVED: &str =
    "Your membership in this network has ended. You can read your saved messages.";
const PAUSED: &str =
    "Cannot verify this device’s last post. Sending is paused while history is recovered.";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

// Recheck the wall time when the first local deadline comes due. With
// nothing to clean up the driver waits only for input or network events.
async fn wait_for_expiry(deadline: Option<i64>) {
    let Some(deadline) = deadline else {
        return std::future::pending().await;
    };
    let time = now();
    if deadline > time {
        tokio::time::sleep(Duration::from_millis(deadline.abs_diff(time))).await;
    }
}

fn invalid(error: impl std::fmt::Debug) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("network history: {error:?}"),
    )
}

// Receipt time belongs to this device. It never travels with the packet.
fn saved(received: i64, wire: &Wire) -> io::Result<Vec<u8>> {
    let mut data = vec![SAFE_POST];
    data.extend(received.to_be_bytes());
    data.extend(wire.bytes().map_err(invalid)?);
    Ok(data)
}

enum Journal {
    Open(Store, Writer),
    ReadOnly(Box<Salvage>),
}

// A failed write keeps the profile lock but permanently revokes this
// handle's ability to write. Salvage is a separate startup-only path.
enum Writer {
    Live,
    Suspended,
}

impl Journal {
    fn live(log: Store) -> Self {
        Self::Open(log, Writer::Live)
    }

    fn failure(&self) -> Option<&'static str> {
        match self {
            Self::Open(_, Writer::Live) => None,
            Self::Open(_, Writer::Suspended) => Some(STORAGE),
            Self::ReadOnly(_) => Some(DAMAGED),
        }
    }

    fn suspend(&mut self) {
        if let Self::Open(_, writer) = self {
            *writer = Writer::Suspended;
        }
    }

    fn written<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.as_ref().is_err_and(|e| e.is::<io::Error>()) {
            self.suspend();
        }
        result
    }

    #[cfg(test)]
    fn open(dir: &Path, local: EndpointId, controls: &[Id]) -> io::Result<Self> {
        Self::locked(ProfileLock::acquire(dir)?, local, controls)
    }

    fn locked(lock: ProfileLock, local: EndpointId, controls: &[Id]) -> io::Result<Self> {
        Ok(match lock.recover(*local.as_bytes(), controls)? {
            Access::Live(log) => Self::live(Store::legacy(log)),
            Access::ReadOnly(log) => Self::ReadOnly(Box::new(log)),
        })
    }

    fn writer(&mut self) -> io::Result<&mut Store> {
        match self {
            Self::Open(log, Writer::Live) => Ok(log),
            Self::Open(_, Writer::Suspended) => Err(io::Error::other(STORAGE)),
            Self::ReadOnly(_) => Err(io::Error::other(DAMAGED)),
        }
    }

    fn archive_deadline(&self) -> Option<i64> {
        match self {
            Self::Open(Store::Legacy(log), Writer::Live) => log.next_archive_expiry(),
            Self::Open(..) => None,
            Self::ReadOnly(log) => log.next_archive_expiry(),
        }
    }

    fn expire_archives(&mut self, time: i64) {
        let result = match self {
            Self::Open(Store::Legacy(log), Writer::Live) => log.expire_archives(time),
            Self::Open(..) => return,
            Self::ReadOnly(log) => log.expire_archives(time),
        };
        if let Err(error) = result {
            eprintln!("Could not clean up network repair archives: {error}");
        }
    }
}

struct History {
    channel: Channel,
    local: EndpointId,
    sent: BTreeSet<Id>,
    // Local extension records are not network frames. Preserve their
    // bytes and relative order without making them available to peers.
    extensions: Vec<Vec<u8>>,
    pending: Pending,
    feed: Feed,
    log: Journal,
    repaired: bool,
    stream: Option<Stream>,
}

#[derive(Clone, Copy)]
enum Delivery {
    Local,
    Push(Id),   // Authenticated courier, not the claimed message author.
    Lookup(Id), // Requested event.
}

// Device ownership survives removal and can first become known during
// live adoption. It never confers permission to post or forward a packet.
fn local_author(directory: &Directory, local: EndpointId, device: &Id) -> bool {
    directory.roster.endpoint(device).as_ref() == Some(local.as_bytes())
}

impl History {
    fn append_extension(&mut self, record: Vec<u8>) -> io::Result<usize> {
        self.log.writer()?.append(&record)?;
        let index = self.extensions.len();
        self.extensions.push(record);
        Ok(index)
    }

    fn next_expiry(&self) -> Option<i64> {
        self.channel
            .next_expiry()
            .into_iter()
            .chain(self.pending.next_expiry())
            .chain(self.log.archive_deadline())
            .min()
    }

    fn reconcile_writer(
        &mut self,
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
    ) -> io::Result<()> {
        self.log.writer()?;
        let restoring = self.stream.is_none();
        let result = match self.stream.as_mut() {
            Some(writer) => writer.reconcile(&self.channel),
            None => Stream::restore(dir, directory, local, self)
                .map(|writer| self.stream = Some(writer)),
        };
        match result {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                self.stream = None;
                Ok(())
            }
            Ok(()) if restoring => {
                // Advertise readiness after a recovered writer lifts the pause.
                self.feed.refresh();
                Ok(())
            }
            other => other,
        }
    }

    fn open(directory: &Directory, log: Journal, local: EndpointId) -> io::Result<Self> {
        Self::replay(directory, log, local, true)
    }

    fn inspect(directory: &Directory, log: Journal, local: EndpointId) -> io::Result<Self> {
        Self::replay(directory, log, local, false)
    }

    fn replay(
        directory: &Directory,
        mut log: Journal,
        local: EndpointId,
        maintain: bool,
    ) -> io::Result<Self> {
        let archive = !directory.active(local);
        let mut channel = directory.channel()?;
        let mut feed = Feed::default();
        let mut sent = BTreeSet::new();
        let mut extensions = Vec::new();
        let mut witnesses = Vec::new();
        let mut pending = Pending::default();
        let mut prune = false;
        let mut replay = |bytes: &[u8]| -> io::Result<()> {
            let data = match bytes {
                [SAFE_POST, data @ ..] => data,
                [SAFE_RECEIPT, id @ ..] => {
                    let id = id.try_into().map_err(invalid)?;
                    sent.insert(id);
                    channel.set_unsent(&id, false);
                    return Ok(());
                }
                [UNVERIFIED | WITHDRAWN | FORWARDED | HELD, ..] => {
                    pending.insert(bytes.to_vec())?;
                    return Ok(());
                }
                [PRIVATE_WITNESS, packet @ ..] => {
                    witnesses.push(Wire::wrap(packet).ok_or_else(|| invalid("oversize proof"))?);
                    return Ok(());
                }
                [] => return Err(invalid("empty journal record")),
                _ => {
                    extensions.push(bytes.to_vec());
                    return Ok(());
                }
            };
            let (ms, packet) = data
                .split_first_chunk::<8>()
                .ok_or_else(|| invalid("short packet"))?;
            let wire = Wire::wrap(packet).ok_or_else(|| invalid("oversize packet"))?;
            // Local journal order need not follow predecessor links.
            // Verify every signature now and project removals after replay.
            let result = channel.stage(wire, i64::from_be_bytes(*ms), |_, _, _| true);
            match result {
                Err(history::Error::Unauthorized) => {
                    // The journal may predate a change to the roster.
                    // Keep the original receipt without serving the row.
                    let mut withdrawn = bytes.to_vec();
                    withdrawn[0] = WITHDRAWN;
                    pending.insert(withdrawn)?;
                    prune = true;
                }
                Err(error) => return Err(invalid(error)),
                Ok(post) => {
                    let id = post.id();
                    let own = local_author(directory, local, &post.device());
                    if post.fresh() && !post.fills_gap() {
                        feed.publish(id);
                    }
                    post.install();
                    if own && !sent.contains(&id) {
                        channel.set_unsent(&id, true);
                    }
                }
            }
            Ok(())
        };
        // A damaged signed packet must not hide other verified rows,
        // or be silently compacted away.
        let mut invalid_record = false;
        let accept = |bytes: &[u8]| {
            if replay(bytes).is_err() {
                invalid_record = true;
            }
            Ok(())
        };
        match &mut log {
            Journal::Open(log, Writer::Live) => log.replay(accept)?,
            Journal::Open(_, Writer::Suspended) => return Err(io::Error::other(STORAGE)),
            Journal::ReadOnly(log) => log.replay(accept)?,
        }
        // Restore negative evidence only after admitting the active set.
        // An interrupted roster change can leave the only evidence in a
        // formerly active packet. Inspect it before expiring its body.
        for proof in witnesses {
            if channel.remember_withdrawn(&proof).is_err() {
                invalid_record = true;
            }
        }
        invalid_record |= !pending.restore_withdrawals(&mut channel, directory, local, &sent);
        if !archive {
            for post in channel.update_roster(&directory.roster).map_err(invalid)? {
                let mut record = saved(post.received_ms, &post.wire)?;
                record[0] = if post.unsent { HELD } else { WITHDRAWN };
                pending.insert(record)?;
                prune = true;
            }
            feed.retain(|id| channel.packet(id).is_some());
        }
        if invalid_record && let Journal::Open(live, Writer::Live) = log {
            log = live.damaged();
        }
        let mut history = Self {
            channel,
            local,
            feed,
            log,
            sent,
            extensions,
            pending,
            repaired: false,
            stream: None,
        };
        let time = now();
        let expired = history.channel.expire(time);
        prune |= history.pending.expire(time);
        if !archive && !invalid_record {
            prune |= history.promote(directory)?;
        }
        // A promoted packet keeps its original local receipt.
        if prune {
            history.channel.expire(time);
        }
        if !maintain {
            return Ok(history);
        }
        history.log.expire_archives(time);
        if !invalid_record && matches!(history.log, Journal::ReadOnly(_)) {
            // Salvage already checked scope and every pinned control.
            // Publish only individually verified records. If archiving
            // or replacement fails, keep the exclusive offline view.
            match history.compact() {
                Ok(()) => history.repaired = true,
                Err(error) => eprintln!("Could not repair network history: {error}"),
            }
        } else if (expired || prune)
            && history.log.failure().is_none()
            && let Err(error) = history.compact()
        {
            eprintln!("Could not compact network history: {error}");
            if let Journal::Open(live, Writer::Live) = history.log {
                history.log = live.damaged();
            }
        }
        Ok(history)
    }

    fn recheck(&mut self, directory: &Directory) -> io::Result<()> {
        let withdrawn = self
            .channel
            .update_roster(&directory.roster)
            .map_err(invalid)?;
        let time = now();
        // An older pending link can immediately reinstate packets that
        // this control just withdrew. Remove their old feed positions
        // before publishing any of them again.
        let had_pending = self.pending.records().next().is_some();
        let mut changed = !withdrawn.is_empty();
        if changed {
            self.feed.retain(|id| self.channel.packet(id).is_some());
        }
        for post in withdrawn {
            let mut record = saved(post.received_ms, &post.wire)?;
            record[0] = if post.unsent { HELD } else { WITHDRAWN };
            self.pending.insert(record)?;
        }
        changed |= self.pending.expire(time);
        if had_pending {
            changed |= self.promote(directory)?;
        }
        if changed {
            self.channel.expire(time);
            self.compact()?;
        }
        Ok(())
    }

    // The signed directory is durable before this pass. Publish promoted
    // posts through the same atomic replacement as the new retained set.
    fn promote(&mut self, directory: &Directory) -> io::Result<bool> {
        self.pending.revisit(|wire, received, withdrawn| {
            let post =
                match self
                    .channel
                    .stage_roster(&directory.roster, &wire, received, withdrawn)
                {
                    Ok(Some(post)) => post,
                    Ok(None) | Err(history::Error::Unauthorized) => return Ok(false),
                    Err(_) => return Ok(!withdrawn),
                };
            if post.fresh() {
                if let Some(stream) = &mut self.stream {
                    stream.observe(&post)?;
                }
                let id = post.id();
                let own = local_author(directory, self.local, &post.device());
                let recovered = !withdrawn && post.offered_body();
                if post.fills_gap() {
                    self.feed.retain(|old| *old != id);
                }
                post.install();
                if own && self.channel.has_body(&id) {
                    // Promotion and these receipts share one atomic compaction.
                    if recovered {
                        self.sent.insert(id);
                    }
                    self.channel.set_unsent(&id, !self.sent.contains(&id));
                }
                self.feed.publish(id);
            }
            Ok(true)
        })
    }

    fn compact(&mut self) -> io::Result<()> {
        let channel = &self.channel;
        self.feed.retain(|id| channel.packet(id).is_some());
        self.sent
            .retain(|id| channel.packet(id).is_some() || channel.has_withdrawn_body(id));
        let records = self.feed.ids().map(|id| {
            let wire = channel
                .packet(id)
                .ok_or_else(|| invalid("missing packet"))?;
            let ms = channel
                .received_ms(id)
                .ok_or_else(|| invalid("missing receipt time"))?;
            saved(ms, wire)
        });
        let records = records
            .chain(channel.witnesses().map(|proof| {
                let mut bytes = vec![PRIVATE_WITNESS];
                bytes.extend(proof.bytes().map_err(invalid)?);
                Ok(bytes)
            }))
            .chain(self.sent.iter().map(|id| Ok(receipt(id))))
            .chain(self.pending.records().map(|record| Ok(record.to_vec())))
            .chain(self.extensions.iter().cloned().map(Ok));
        match &mut self.log {
            Journal::Open(log, Writer::Live) => log.replace_checked(records),
            Journal::Open(_, Writer::Suspended) => Err(io::Error::other(STORAGE)),
            Journal::ReadOnly(salvage) => {
                self.log = Journal::live(Store::legacy(salvage.repair(records, now())?));
                Ok(())
            }
        }
    }

    fn inventory(&self, after: u64, mut through: u64) -> Vec<(u64, Id)> {
        // Keep quarantined packets in the local replay order, but never
        // advertise even their IDs. An empty page means end of inventory.
        let time = now();
        loop {
            let mut page = self.feed.page(after, through);
            let Some(&(last, _)) = page.last() else {
                return page;
            };
            page.retain(|(_, id)| self.channel.relay_at(id, time).is_some());
            if !page.is_empty() {
                return page;
            }
            through = last - 1;
        }
    }

    fn receive(
        &mut self,
        dir: &Directory,
        wire: Wire,
        received: i64,
        delivery: Delivery,
    ) -> io::Result<(Ack, bool)> {
        let post = match self
            .channel
            .stage_roster(&dir.roster, &wire, received, false)
        {
            Ok(Some(post)) if matches!(delivery, Delivery::Lookup(expected) if post.id() != expected) =>
            {
                // This reply says nothing about the requested event. Keep
                // the lookup open for a different holder.
                return Ok((
                    Ack::Deferred {
                        reason: "Wrong message for this request.".into(),
                    },
                    false,
                ));
            }
            Ok(Some(post)) => post,
            // A later control can restore authority, but cannot repair a
            // malformed packet, bad signature or mismatched commitment.
            result @ (Ok(None) | Err(history::Error::Unauthorized)) => {
                // Stage only unsolicited packets with a missing grant.
                if let (Ok(None), Delivery::Push(courier)) = (result, delivery) {
                    let record = pending::forwarded(received, courier, &wire)?;
                    if self.pending.insert(record.clone())? {
                        self.log.writer()?.append(&record)?;
                    }
                }
                return Ok((
                    Ack::Deferred {
                        reason: "Waiting for membership evidence.".into(),
                    },
                    false,
                ));
            }
            Err(_) => {
                return Ok((
                    Ack::Rejected {
                        reason: "Could not verify this Safe mode message.".into(),
                    },
                    false,
                ));
            }
        };
        let id = post.id();
        let device = post.device();
        let own = local_author(dir, self.local, &device);
        let offered_body = post.offered_body();
        let fresh = post.fresh();
        if fresh {
            let bytes = saved(post.received_ms(), post.wire())?;
            // Once the signing checkpoint may have moved, do not allow a
            // second signature at this sequence on an uncertain I/O result.
            let mut stream = self.stream.take();
            if let Some(writer) = &mut stream {
                writer.observe(&post)?;
            }
            self.log.writer()?.append(&bytes)?;
            self.stream = stream;
            let filled = post.fills_gap();
            post.install();
            if filled {
                self.feed.retain(|old| old != &id);
            }
            self.feed.publish(id);
            // Even a bare header can complete a witnessed run. Its older
            // bodies are private here, so no network seek will fetch them.
            if !filled && self.pending.reaches(&self.channel, device, id) {
                let expired = self.pending.expire(received);
                if self.promote(dir)? || expired {
                    self.channel.expire(received);
                    self.compact()?;
                }
            }
        } else {
            self.log.writer()?.checkpoint()?;
        }
        if self.channel.packet(&id).is_none() || offered_body && !self.channel.has_body(&id) {
            // An offer can cross local cleanup. Don't promise that we
            // saved text if all we retained was the ordering proof.
            return Ok((
                Ack::Deferred {
                    reason: "Message not stored here.".into(),
                },
                fresh,
            ));
        }
        if own && offered_body && !self.sent.contains(&id) {
            if matches!(delivery, Delivery::Local) {
                self.channel.set_unsent(&id, true);
            } else {
                // A verified body recovered from another device is itself
                // evidence that device had the complete post.
                self.delivered(id)?;
                return Ok((Ack::ACCEPTED, true));
            }
        }
        Ok((Ack::ACCEPTED, fresh))
    }

    fn delivered(&mut self, id: Id) -> io::Result<()> {
        self.log.writer()?.append(&receipt(&id))?;
        self.sent.insert(id);
        self.channel.set_unsent(&id, false);
        Ok(())
    }

    fn awaiting_receipt(&self, id: &Id, packet: &Wire) -> bool {
        !self.sent.contains(id)
            && self.channel.has_body(id)
            && self.channel.packet(id) == Some(packet)
    }

    fn unsent(&self, directory: &Directory, id: &Id, packet: &Wire) -> bool {
        self.awaiting_receipt(id, packet)
            && self.channel.held_positions().any(|(grant, _, event)| {
                event == *id && local_author(directory, self.local, &grant.device)
            })
    }

    fn acknowledge(&mut self, id: Id, packet: &Wire) -> io::Result<bool> {
        if !self.awaiting_receipt(&id, packet) {
            return Ok(false);
        }
        self.delivered(id)?;
        Ok(true)
    }
}

fn receipt(id: &Id) -> Vec<u8> {
    let mut record = vec![SAFE_RECEIPT];
    record.extend(id);
    record
}

struct Live {
    blocks: direct::Exchange,
    #[cfg(target_os = "linux")]
    copies: copies::Placement,
    connection: Connection,
    retire: oneshot::Sender<Retirement>,
    #[cfg(target_os = "linux")]
    voice: voice::Lane,
    // A subscription can arrive before the signed permission on another
    // stream. Hold one unanswered request, scoped to this connection.
    folder_request: Option<((Id, FolderSupport), iroh::endpoint::SendStream)>,
}

impl Live {
    fn new(connection: Connection, retire: oneshot::Sender<Retirement>) -> Self {
        Self {
            blocks: direct::Exchange::default(),
            #[cfg(target_os = "linux")]
            copies: copies::Placement::default(),
            connection,
            retire,
            folder_request: None,
            #[cfg(target_os = "linux")]
            voice: voice::Lane::Closed,
        }
    }
}

fn path_kind(path: &iroh::endpoint::Path<'_>) -> Option<&'static str> {
    if !path.is_selected() {
        None
    } else if path.is_relay() {
        Some("relay")
    } else if path.is_ip() {
        Some("direct")
    } else {
        None
    }
}

// An otherwise idle chat can upgrade to direct UDP or fall back to the
// relay. Wake the snapshot writer only when the displayed path changes.
// Each wait checks the current paths first, including changes during spawn.
async fn sync_with_paths(
    connection: Connection,
    mut kind: Option<&'static str>,
    changed: Arc<Notify>,
    sync: impl Future<Output = ()>,
) {
    tokio::pin!(sync);
    let mut paths = connection.paths_stream();
    loop {
        tokio::select! {
            biased;
            () = &mut sync => return,
            // On close both waits return None. Let sync finish normally.
            Some(()) = async {
                match kind {
                    Some(_) => paths.wait_none(|p| path_kind(p) == kind).await.map(|_| ()),
                    None => paths.wait_any(|p| path_kind(p).is_some()).await.map(|_| ()),
                }
            } => {
                kind = connection.paths().iter().find_map(|p| path_kind(&p));
                changed.notify_one();
            }
        }
    }
}

// Both paths cancel the ordinary sync task first. The former member
// retains only the response stream for the proof it just persisted.
enum Retirement {
    Offer(Notice),
    Confirm(ControlReply, network_routes::Retired),
}

struct Notice {
    route: network_routes::Retired,
    tag: Id,
    directory: Arc<Directory>,
    changed: watch::Receiver<()>,
}

impl Notice {
    async fn send(mut self, endpoint: EndpointId) -> Option<(EndpointId, Id, bool)> {
        let roster = &self.directory.roster;
        tokio::select! {
            biased;
            _ = self.changed.changed() => None,
            result = notify_removal(self.route, roster) => Some((endpoint, self.tag, result.is_ok())),
        }
    }
}

#[derive(Default)]
struct View {
    sign_ins: Option<profile::alerts::SignIns>,
    network: lalia::network_view::View,
    discord: general::DiscordView,
    created_channel: Option<String>,
    created_note: Option<(Option<u64>, String)>,
    can_set_self_name: Option<bool>,
    self_name_set: Option<String>,
}

struct Session<'a> {
    dir: &'a Path,
    labels: Option<Labels>,
    directory: Arc<Directory>,
    relay: Relay,
    changed: watch::Sender<()>,
    notices: Notices,
    replacement: Option<Value>,
    key: SigningKey,
    local: EndpointId,
    history: History,
    general: Option<general::Chat>,
    direct: direct::Messages,
    #[cfg(target_os = "linux")]
    copies: Option<lalia::network_log::database::copies::Copies>,
    notes: general::Notes,
    calendar: general::Calendar,
    files: Option<attachments::Files>,
    parties: party::Parties,
    #[cfg(target_os = "linux")]
    runner: runner::Launch,
    #[cfg(target_os = "linux")]
    calls: voice::Calls,
    links: BTreeMap<EndpointId, Live>,
    warning: Option<&'static str>,
    rejected_during_pause: bool,
    status: BTreeMap<EndpointId, Status>,
    view: View,
}

impl Session<'_> {
    fn open_files(&mut self) {
        if self.files.is_none() {
            self.files = attachments::Files::open(self.dir)
                .map_err(|error| {
                    eprintln!("Could not open file storage: {error}");
                })
                .ok();
            self.restrict_private_files();
        }
    }

    fn restore_local(&mut self) {
        self.restore_bookmarks();
        self.refresh_names();
        if self.history.log.failure().is_none() && self.directory.active(self.local) {
            self.history.stream =
                Stream::restore(self.dir, &self.directory, self.local, &mut self.history).ok();
        }
    }

    fn activate(&mut self, routes: &mut Routes) -> io::Result<()> {
        self.restore_local();
        if self.history.log.failure().is_none() && self.directory.active(self.local) {
            let targets = self.directory.targets(self.local, &self.relay);
            self.status = targets
                .iter()
                .map(|target| (target.id, Status::Offline))
                .collect();
            routes.set(targets)?;
            self.notices = Notices::load(
                self.dir,
                &self.directory,
                self.local,
                &self.key,
                &self.relay,
            );
            self.listen_for_removed(routes)?;
        }
        Ok(())
    }

    fn listen_for_removed(&self, routes: &mut Routes) -> io::Result<()> {
        let targets = if self.history.log.failure().is_none() && self.directory.active(self.local) {
            self.notices.targets()
        } else {
            Vec::new()
        };
        routes.set_removed(targets)
    }

    // Apply the local storage fence before dispatch, including connections
    // reserved solely for a removal notice. Dropping a retired route closes it.
    fn admit_route(&self, event: network_routes::Event) -> Option<network_routes::Event> {
        // Teardown needs no authority. Suspension normally already removed
        // every link, in which case the event loop ignores the late close.
        if matches!(event, network_routes::Event::Offline { .. }) {
            return Some(event);
        }
        let active = self.history.log.failure().is_none() && self.directory.active(self.local);
        if let network_routes::Event::Online {
            endpoint,
            connection,
            ..
        } = &event
            && (!active || !self.directory.active(*endpoint))
        {
            connection.close(0u32.into(), b"network unavailable");
            return None;
        }
        active.then_some(event)
    }

    fn read_only(&self) -> Option<&'static str> {
        self.safe_read_only()
            .or_else(|| self.directory.roster.requires_update().then_some(UPDATE))
    }

    fn safe_read_only(&self) -> Option<&'static str> {
        if let Some(reason) = self.history.log.failure() {
            return Some(reason);
        }
        if !self.directory.active(self.local) {
            Some(self.directory.account_pause(self.local).unwrap_or(REMOVED))
        } else if self.history.stream.is_none() {
            Some(PAUSED)
        } else {
            None
        }
    }

    fn open_link(
        &mut self,
        connection: Connection,
        text_only: bool,
        retire: oneshot::Sender<Retirement>,
        events: mpsc::Sender<Event>,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        let endpoint = connection.remote_id();
        self.release_pass(endpoint, false);
        let feed = &self.history.feed;
        let link = Live::new(connection.clone(), retire);
        let chat = self.general.as_ref().filter(|_| !text_only);
        let keys = chat.is_some_and(|c| c.can_receive_epochs()).into();
        #[cfg(target_os = "linux")]
        if !text_only && self.probe_voice(&connection) {
            let (start, pending) = oneshot::channel();
            self.links.insert(
                endpoint,
                Live {
                    voice: voice::Lane::Waiting(start),
                    ..link
                },
            );
            return Box::pin(feed.session_with_voice(
                chat.map(|c| &c.feed),
                connection,
                events,
                keys,
                pending,
            ));
        }
        self.links.insert(endpoint, link);
        match chat {
            Some(chat) => {
                Box::pin(feed.session_full_with_keys(&chat.feed, connection, events, keys))
            }
            None => Box::pin(feed.session(connection, events)),
        }
    }

    async fn suspend(&mut self, routes: &mut Routes) -> io::Result<()> {
        if let Some(files) = &mut self.files {
            files.invalidate_routes();
        }
        self.history.log.suspend();
        self.refresh_names();
        self.history.stream = None;
        self.status.clear();
        #[cfg(target_os = "linux")]
        self.shutdown_voice().await;
        self.links.clear();
        self.recheck_passes();
        self.changed.send_replace(());
        routes.set_removed(Vec::new())?;
        routes.set(Vec::new())
    }

    fn wake_offline(&self, routes: &Routes) {
        for (&id, &status) in &self.status {
            if status == Status::Offline {
                routes.wake(id);
            }
        }
    }

    #[cfg(test)]
    fn command(&mut self, line: &[u8], routes: &mut Routes) -> (Option<u64>, Option<String>) {
        self.input(line, routes, &mut commands::Driver::default())
            .unwrap()
    }

    fn input(
        &mut self,
        line: &[u8],
        routes: &mut Routes,
        recall: &mut commands::Driver,
    ) -> Option<(Option<u64>, Option<String>)> {
        let Ok(mut command) = serde_json::from_slice::<Value>(line) else {
            return Some((None, Some("Invalid JSON command".into())));
        };
        let seq = command["seq"].as_u64();
        if !command["seq"].is_null() && seq.is_none() {
            commands::wipe(&mut command);
            return Some((None, Some("Invalid command sequence".into())));
        }
        if command["op"] == "remember_command" {
            let Some(seq) = seq else {
                commands::wipe(&mut command);
                return Some((None, Some("Invalid command history request.".into())));
            };
            return recall
                .remember(seq, command)
                .err()
                .map(|error| (Some(seq), Some(error.to_string())));
        }
        let snapshot = command["op"] == "snapshot";
        let result = self.execute(command, seq, routes);
        if snapshot
            && result.1.is_none()
            && let Some(seq) = seq
            && recall.start(
                seq,
                self.dir,
                seal::Key::command_history(&self.key),
                self.directory.genesis(),
            )
        {
            return None;
        }
        Some(result)
    }

    fn execute(
        &mut self,
        command: Value,
        seq: Option<u64>,
        routes: &mut Routes,
    ) -> (Option<u64>, Option<String>) {
        #[cfg(target_os = "linux")]
        if command["op"] == "voice" {
            return (seq, self.voice_command(command).err());
        }
        let private = command["chat"].as_str().filter(|id| id.starts_with('@'));
        if private.is_some()
            && !matches!(
                command["op"].as_str(),
                Some("submit" | "retry" | "displayed")
            )
        {
            return (seq, Some("Unsupported direct message operation.".into()));
        }
        let unblock = command["op"] == "set_dm_block" && command["blocked"] == false;
        let target = if unblock {
            command["account"]
                .as_str()
                .and_then(|id| direct::account(&format!("@{id}")))
        } else {
            private.and_then(direct::account)
        };
        if matches!(command["op"].as_str(), Some("file" | "library")) {
            return self.file_command(seq, command);
        }
        if command["op"] == "folder" {
            return self.folder_command(seq, command);
        }
        if command["op"] == "watch" {
            return self.watch_command(seq, command);
        }
        let wake = unblock
            || matches!(
                command["op"].as_str(),
                Some(
                    "create_channel"
                        | "create_note"
                        | "continue_notes"
                        | "set_self_name"
                        | "submit"
                        | "retry"
                        | "edit"
                        | "calendar"
                        | "react"
                        | "discord"
                )
            );
        let writing = self.history.stream.is_some();
        let writable = self.history.log.failure().is_none();
        let result = if command["op"] == "remove_sign_in" {
            self.remove_sign_in(&command, routes)
        } else {
            self.apply(command)
        };
        if (writable && self.history.log.failure().is_some())
            || (writing && self.history.stream.is_none())
        {
            // The event loop drains any authorized withdrawal before
            // dropping the routes. Do not run async teardown in block_in_place.
            self.history.log.suspend();
            return (seq, Some(STORAGE.into()));
        }
        if wake && result.is_ok() {
            if let Some(target) = target {
                self.wake_direct(target, routes);
            } else {
                self.wake_offline(routes);
            }
        }
        (seq, result.err().map(|e| e.to_string()))
    }

    fn wake_direct(&self, target: Id, routes: &Routes) {
        let own = self.directory.active_account(self.local);
        for (account, endpoint) in self.directory.roster.active_endpoints() {
            if (account == target || Some(account) == own)
                && let Ok(id) = EndpointId::from_bytes(&endpoint)
                && self.status.get(&id) == Some(&Status::Offline)
            {
                routes.wake(id);
            }
        }
    }

    fn remove_sign_in(&mut self, command: &Value, routes: &mut Routes) -> Result<()> {
        if let Some(reason) = self.read_only() {
            return Err(reason.into());
        }
        let next = self
            .view
            .sign_ins
            .as_ref()
            .ok_or("Review the current sign-in notice.")?
            .remove(self.dir, &self.directory, &self.history, &self.key, command)?;
        // A profile rename can succeed before the journal advances. As
        // for incoming cuts, never serve the previous audience on error.
        self.apply_directory(next, routes, None)
            .inspect_err(|_| self.history.log.suspend())?;
        Ok(())
    }

    fn publish_directory(&mut self, next: Directory) -> Result<()> {
        next.publish(self.dir, self.history.log.writer()?)?;
        if let Some(files) = &mut self.files {
            files.invalidate_routes();
        }
        self.directory = Arc::new(next);
        self.view.sign_ins = None;
        self.recheck_passes();
        let blocks = self.bootstrap_blocks();
        self.restrict_private_files();
        blocks?;
        let storing = self.direct.couriers_available();
        self.direct.reconcile_couriers(&self.directory.roster);
        #[cfg(target_os = "linux")]
        self.direct
            .resume_copies(&self.directory, &mut self.history);
        #[cfg(target_os = "linux")]
        if let Some(copies) = &mut self.copies
            && copies.reconcile(&self.directory.roster).is_err()
        {
            self.copies = None;
        }
        if storing && !self.direct.couriers_available() {
            self.history.feed.enable_couriers(false);
        }
        self.refresh_names();
        self.view.can_set_self_name = None;
        self.replacement = profile::alerts::snapshot(self.dir, &self.directory, self.local);
        self.rejected_during_pause &= self.directory.roster.requires_update();
        if let Some(chat) = &mut self.general {
            chat.adopt(self.dir, &self.directory, &self.history);
        }
        Ok(())
    }

    fn refresh_names(&mut self) {
        let directory = &self.directory;
        if self.history.log.failure().is_none() && directory.active(self.local) {
            self.history
                .feed
                .set_names(&directory.roster, &directory.names);
        } else {
            self.history
                .feed
                .set_names(&directory.roster, &CurrentNames::default());
        }
    }

    fn publish_names(&mut self, names: CurrentNames) -> Result<bool> {
        if names == self.directory.names {
            return Ok(false);
        }
        self.history.log.writer()?;
        // The profile rename can succeed before the directory sync. Do
        // not issue a second value at the same counter after an error.
        self.directory
            .save_names(self.dir, &names)
            .inspect_err(|_| self.history.log.suspend())?;
        Arc::make_mut(&mut self.directory).names = names;
        self.refresh_names();
        Ok(true)
    }

    fn refresh_history(&mut self) -> Result<()> {
        self.history.log.writer()?;
        self.history.recheck(&self.directory)?;
        if let Some(chat) = &mut self.general {
            chat.channel
                .recheck(&self.directory.roster)
                .map_err(invalid)?;
            chat.feed.refresh();
        }
        self.history
            .reconcile_writer(self.dir, &self.directory, self.local)?;
        self.history.feed.refresh();
        Ok(())
    }

    fn set_self_name(&mut self, command: Value) -> Result<()> {
        #[derive(serde::Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
        enum Command {
            SetSelfName {
                name: String,
                #[serde(rename = "seq")]
                _seq: u64,
            },
        }
        let Command::SetSelfName { name, .. } = serde_json::from_value(command)?;
        if let Some(reason) = self.read_only() {
            return Err(reason.into());
        }
        // Recheck the installed root even for an idempotent request.
        let next = self
            .directory
            .with_self_name(self.dir, self.local, &self.key, &name)?;
        self.publish_names(next)?;
        self.view.self_name_set = Some(name);
        Ok(())
    }

    fn apply(&mut self, mut command: Value) -> Result<()> {
        if command["op"] == "snapshot" {
            if let Some(channels) = command.get("discord_channels") {
                self.view.discord.subscribe(channels)?;
            }
            return Ok(());
        }
        if command["op"] == "discord-history" {
            return self
                .general
                .as_mut()
                .ok_or(general::UNAVAILABLE)?
                .discord_history(&command, &mut self.view.discord);
        }
        self.history.log.writer()?;
        #[cfg(target_os = "linux")]
        if matches!(
            command["op"].as_str(),
            Some("set_history_sharing" | "free_history_copies")
        ) {
            return self.copy_settings(command);
        }
        if command["op"] == "recognize_sign_in" {
            return self
                .view
                .sign_ins
                .as_mut()
                .ok_or("Review the current sign-in notice.")?
                .recognize(self.dir, &command["grant"]);
        }
        if let Some(chat) = command["chat"].as_str().filter(|id| id.starts_with('@')) {
            let account = direct::account(chat).ok_or("Invalid direct message account.")?;
            let result = self.direct_command(account, command);
            return self.history.log.written(result);
        }
        if command["op"] == "set_dm_block" {
            let result = self.set_dm_block(command);
            return self.history.log.written(result);
        }
        if command["op"] == "stop_block_wait" {
            return self.stop_block_wait(command);
        }
        if command["op"] == "continue_dm_recovery" {
            let result = self.continue_blocks(command);
            return self.history.log.written(result);
        }
        if command["op"] == "apply_dm_baseline" {
            let result = self.apply_baseline(command);
            return self.history.log.written(result);
        }
        if matches!(
            command["op"].as_str(),
            Some("set_courier" | "use_couriers" | "discard_damaged_couriers")
        ) {
            let result = self.courier_settings(command);
            return self.history.log.written(result);
        }
        if command["op"] == "set_self_name" {
            return self.set_self_name(command);
        }
        let native = command["chat"].as_str().and_then(native_scope);
        // Input discards local command metadata. Check the original fields
        // first so a required extension cannot turn into a plain text post.
        let allowed: Option<&[&str]> = match command["op"].as_str() {
            // Command.submit includes a null reply even for plain text.
            Some("submit") if command["chat"] == SAFE_CHAT && !command["reply"].is_null() => {
                return Err("Safe mode supports plain text only.".into());
            }
            Some("submit")
                if command["chat"] == SAFE_CHAT
                    || command["chat"] == GENERAL_CHAT
                    || native.is_some() =>
            {
                Some(&["id", "text", "reply", "ts"])
            }
            Some("retry") => Some(&["id"]),
            Some("displayed") => Some(&["event_id"]),
            Some("react") if command["chat"] == GENERAL_CHAT => {
                Some(&["msg", "emoji", "want", "opid"])
            }
            _ if native.is_some() => return Err("Unsupported operation for this channel.".into()),
            _ => None,
        };
        if let Some(allowed) = allowed
            && let Some(fields) = command.as_object()
            && fields.keys().any(|key| {
                !matches!(key.as_str(), "op" | "seq" | "chat") && !allowed.contains(&key.as_str())
            })
        {
            return Err("Unsupported message fields for this channel.".into());
        }
        if command["op"] == "displayed" {
            let id = command["event_id"]
                .as_str()
                .ok_or("missing displayed event")?;
            let id: Id = hex::decode(id)?
                .try_into()
                .map_err(|_| "invalid displayed event")?;
            if let Some(scope) = native {
                let chat = self.general.as_mut().ok_or(general::UNAVAILABLE)?;
                let rows = chat.native_rows(&self.directory, scope)?;
                chat.channel_displays
                    .advance(scope, &rows, id)
                    .map_err(invalid)?;
            } else {
                match command["chat"].as_str() {
                    Some(SAFE_CHAT) => self.history.channel.record_display(id),
                    Some(GENERAL_CHAT) => self
                        .general
                        .as_mut()
                        .ok_or(general::UNAVAILABLE)?
                        .channel
                        .record_display(id),
                    _ => return Err("Unknown channel".into()),
                }
                .map_err(invalid)?;
            }
            self.warning = None;
            return Ok(());
        }
        if command["op"] == "calendar" {
            let chat = if self.read_only().is_none() {
                self.general.as_mut()
            } else {
                None
            };
            let result = self.calendar.edit(
                chat,
                &mut self.history,
                &self.directory,
                &self.key,
                command["action"].take(),
            );
            return self.history.log.written(result);
        }
        let safe = command["chat"] == SAFE_CHAT
            && matches!(command["op"].as_str(), Some("submit" | "retry"));
        let restriction = if safe {
            self.safe_read_only()
        } else {
            self.read_only()
        };
        if let Some(reason) = restriction {
            if command["op"] == "edit" && reason == REMOVED {
                return Err("no permission to edit document".into());
            }
            return Err(reason.into());
        }
        if command["op"] == "create_channel" {
            let result = self
                .general
                .as_mut()
                .ok_or(general::UNAVAILABLE)?
                .create_channel(&mut self.history, &self.directory, &self.key, command);
            self.view.created_channel = Some(self.history.log.written(result)?);
            return Ok(());
        }
        if command["op"] == "create_note" || command["op"] == "continue_notes" {
            if !self.directory.roster.general_notes() {
                return Err("no permission to edit document".into());
            }
            if command["op"] == "continue_notes" {
                let result = self.notes.continue_notes(
                    self.general.as_mut().ok_or(general::UNAVAILABLE)?,
                    &mut self.history,
                    &self.directory,
                    &self.key,
                    &command,
                );
                return self.history.log.written(result);
            }
            let result = self.notes.create(
                self.general.as_mut().ok_or(general::UNAVAILABLE)?,
                &mut self.history,
                &self.directory,
                &self.key,
                &command,
            );
            self.view.created_note =
                Some((command["seq"].as_u64(), self.history.log.written(result)?));
            return Ok(());
        }
        if command["op"] == "discord" {
            let result = self
                .general
                .as_mut()
                .ok_or(general::UNAVAILABLE)?
                .import_discord(&mut self.history, &self.directory, &self.key, &command);
            return self.history.log.written(result);
        }
        match serde_json::from_value::<Input>(command)? {
            Input::React {
                chat,
                msg,
                emoji,
                want,
                opid,
            } if chat == GENERAL_CHAT => {
                let mut target = [0; 32];
                hex::decode_to_slice(msg, &mut target).map_err(|_| "Invalid reaction target")?;
                let result = self.general.as_mut().ok_or(general::UNAVAILABLE)?.react(
                    &mut self.history,
                    &self.directory,
                    &self.key,
                    opid,
                    history::channel::Reaction {
                        target,
                        emoji,
                        want,
                    },
                );
                self.history.log.written(result)
            }
            Input::Edit {
                chat,
                id,
                base,
                text,
                edit_token,
            } => {
                if chat != GENERAL_CHAT || !self.directory.roster.general_notes() {
                    return Err("unknown document".into());
                }
                let chat = self.general.as_mut().ok_or(general::UNAVAILABLE)?;
                let result = self.notes.edit(
                    chat,
                    &mut self.history,
                    &self.directory,
                    &self.key,
                    general::Draft {
                        id,
                        base,
                        text,
                        token: edit_token.map(general::Token::Edit),
                    },
                );
                self.history.log.written(result)
            }
            Input::Submit { message } if message.chat == GENERAL_CHAT || native.is_some() => {
                let chat = self.general.as_mut().ok_or(general::UNAVAILABLE)?;
                let result = chat.submit(&mut self.history, &self.directory, &self.key, message);
                self.history.log.written(result)
            }
            Input::Submit { mut message } if message.is_plain_text() => {
                let grant = self
                    .directory
                    .local_grant(self.local)
                    .ok_or("No permission to post")?;
                if message.text.len() > MAX_TEXT {
                    return Err("Message not sent. Limit: 16,384 UTF-8 bytes.".into());
                }
                self.history
                    .stream
                    .as_ref()
                    .ok_or(PAUSED)?
                    .check(&self.history.channel)
                    .map_err(|_| PAUSED)?;
                let received = now();
                message.ts = Some(received);
                let wire = match self.history.channel.compose(&grant, &self.key, &message) {
                    Ok(wire) => wire,
                    Err(history::Error::ConflictingGrant) => return Err(PAUSED.into()),
                    Err(_) => {
                        return Err(
                            "Cannot send this message. Check the text or start a new draft.".into(),
                        );
                    }
                };
                let result = self
                    .history
                    .receive(&self.directory, wire, received, Delivery::Local);
                match self.history.log.written(result.map_err(Into::into))? {
                    (Ack::Accepted { .. }, _) => Ok(()),
                    (Ack::Deferred { reason } | Ack::Rejected { reason }, _) => Err(reason.into()),
                }
            }
            Input::Retry { chat, id } => {
                let local = self
                    .directory
                    .local_grant(self.local)
                    .ok_or("No permission to post")?;
                let (rows, feed) = match chat.as_str() {
                    SAFE_CHAT => (
                        self.history.channel.rows().map_err(invalid)?,
                        &self.history.feed,
                    ),
                    _ if chat == GENERAL_CHAT || native.is_some() => {
                        let general = self.general.as_ref().ok_or(general::UNAVAILABLE)?;
                        if !self.directory.roster.permits_general(&local) {
                            return Err("No permission to post".into());
                        }
                        let rows = match native {
                            Some(scope) => {
                                general.check_channel_delivery(&self.directory, &scope)?;
                                general.native_rows(&self.directory, scope)?
                            }
                            None => general.channel.rows().map_err(invalid)?,
                        };
                        (rows, &general.feed)
                    }
                    _ => return Err("Unknown channel".into()),
                };
                if !rows.iter().any(|row| {
                    row.message.as_ref().is_some_and(|(device, post)| {
                        *device == local.device && post.chat == chat && post.id == id
                    })
                }) {
                    return Err("Unknown local message".into());
                }
                feed.refresh();
                Ok(())
            }
            _ => Err("Unsupported network operation or channel".into()),
        }
    }

    fn snapshot(&mut self, seq: Option<u64>, error: Option<String>) -> io::Result<Value> {
        let created_note = self.view.created_note.take();
        #[cfg(target_os = "linux")]
        self.refresh_private_history();
        let channel = &self.history.channel;
        let rows = channel.rows().map_err(invalid)?;
        let time = now();
        let roster = &self.directory.roster;
        let missing = rows
            .iter()
            .rev()
            .filter(|row| row.slot.state == history::SlotState::Missing)
            .map(|row| row.slot.key.event());
        // Header-only checkpoints have no visible body row. They need
        // the same lookup, but only until their original deadline.
        let bodies = channel.ids().filter(|id| channel.needs_packet(id, time));
        self.history.feed.seek(
            missing
                .chain(channel.missing_witnesses_at(roster, time))
                .chain(bodies),
        );
        let (general, native) = if let Some(chat) = &self.general {
            let rows = chat.channel.rows().map_err(invalid)?;
            let channels = chat.native_channels(&self.directory)?;
            chat.seek_with_channels(&self.directory, time, &rows, &channels);
            (
                Some((rows, &chat.sent)),
                roster
                    .general_channels()
                    .then_some((channels, chat.can_write_channels(&self.directory))),
            )
        } else {
            (None, None)
        };
        // Authors include withdrawn devices; links cover only direct peers.
        // Count each active account once, including our own if still active.
        let authors = self.directory.authors();
        let devices = self.directory.members(&authors);
        let mut snapshot = self.view.network.snapshot(Snapshot {
            genesis: self.directory.genesis(),
            local: self.local,
            routes: &self.status,
            rows,
            general,
            native,
            authors: &authors,
            sent: &self.history.sent,
            seq,
            error,
        });
        if let Some(chat) = self.view.created_channel.take()
            && snapshot["error"].is_null()
        {
            snapshot["created_channel"] = chat.into();
        }
        if let Some(name) = self.view.self_name_set.take()
            && snapshot["error"].is_null()
        {
            snapshot["self_name_set"] = name.into();
        }
        snapshot["network_member_count"] = devices.values().collect::<BTreeSet<_>>().len().into();
        snapshot["network_members"] = serde_json::json!(devices);
        if matches!(self.relay, Relay::Lalia { public: true, .. }) {
            snapshot["network_public_relays"] = true.into();
        }
        if let Some(row) = &self.replacement {
            snapshot["network_replacement"] = row.clone();
        }
        let sign_ins = self.view.sign_ins.get_or_insert_with(|| {
            profile::alerts::SignIns::load(self.dir, roster, self.local, &self.key)
        });
        if let Some(row) = sign_ins.current(roster, self.local) {
            snapshot["network_sign_in"] = row;
        }
        Labels::decorate(self.labels.as_ref(), &self.directory, &mut snapshot);
        for (id, link) in &self.links {
            if let Some(kind) = link.connection.paths().iter().find_map(|p| path_kind(&p)) {
                snapshot["routes"][id.to_string()]["path"] = kind.into();
            }
        }
        if let Some(reason) = self.read_only() {
            snapshot["network_read_only"] = reason.into();
            if reason == UPDATE {
                snapshot["network_receive_only"] = true.into();
                snapshot["network_safe_send"] = true.into();
            }
        } else if *self
            .view
            .can_set_self_name
            .get_or_insert_with(|| self.directory.can_set_self_name(self.dir, self.local))
        {
            snapshot["can_set_self_name"] = true.into();
        }
        let paused = roster.requires_update();
        self.rejected_during_pause &= paused;
        if paused {
            let warning = if self.rejected_during_pause {
                REJECTED
            } else {
                UPDATE
            };
            snapshot["network_warning"] = self.warning.unwrap_or(warning).into();
        } else if let Some(warning) = Labels::update_warning(self.labels.as_ref(), &self.directory)
        {
            snapshot["network_warning"] = warning.into();
        } else if roster.default_channel() == lalia_core::roster::DefaultChannel::Unsupported {
            snapshot["network_warning"] =
                "Update needed to open this network’s default channel. Safe mode is available."
                    .into();
        } else if self.general.is_none() && roster.general_conversation().is_some() {
            snapshot["network_warning"] = general::UNAVAILABLE.into();
        } else if let Some(warning) = self
            .general
            .as_ref()
            .and_then(general::Chat::recovery_warning)
        {
            snapshot["network_warning"] = warning.into();
        } else if let Some(warning) = self.warning {
            snapshot["network_warning"] = warning.into();
        } else if self.history.repaired {
            snapshot["network_warning"] =
                "Recovered saved history. Some messages may be missing until a peer reconnects."
                    .into();
        } else if let Some(warning) = self.notices.warning() {
            snapshot["network_warning"] = warning.into();
        } else if self
            .directory
            .discovery_suspended(self.status.keys().copied())
        {
            snapshot["network_warning"] =
                "Too many contacts for additional member links. Connecting to exchanged contacts only.".into();
        }
        self.direct
            .decorate(&mut snapshot, &authors, self.local, roster)?;
        #[cfg(target_os = "linux")]
        self.copy_status(&mut snapshot);
        self.block_status(&mut snapshot);
        self.file_view(&mut snapshot);
        self.watch_view(&mut snapshot);
        #[cfg(target_os = "linux")]
        if self.voice_eligible() {
            self.runner.decorate(&mut snapshot);
            self.voice_view(&mut snapshot);
        }
        let editable = self.read_only().is_none();
        if let Some(chat) = &mut self.general {
            snapshot["replies"] = (editable && chat.can_reply(&self.directory)).into();
            chat.decorate_reactions(&mut snapshot, &self.directory, &self.history, editable)?;
        }
        self.view
            .discord
            .decorate(&mut snapshot, self.general.as_mut(), &self.directory)?;
        // Index the final display spelling, including disambiguating suffixes.
        // ASCII titles need no hint, even on older clients.
        if let Some(chats) = snapshot["chats"].as_array_mut() {
            for chat in chats {
                if let Some(name) = chat["name"].as_str()
                    && !name.is_ascii()
                {
                    chat["search_key"] = channel_name_key(name).into();
                }
            }
        }
        self.calendar.decorate(
            &mut snapshot,
            self.general.as_ref(),
            &self.history,
            &self.directory,
            editable,
        )?;
        if let Some(reason) = snapshot["error"].as_str().and_then(|error| {
            lalia_core::notes::error_kind(error).or_else(|| general::discord_error_kind(error))
        }) {
            snapshot["error_kind"] = reason.into();
        }
        if self.directory.roster.general_notes()
            && let Some(chat) = &self.general
        {
            self.notes.decorate(
                &mut snapshot,
                chat,
                &self.history,
                &self.directory,
                editable,
            )?;
            if let Some((request, id)) = created_note
                && request == seq
                && snapshot["error"].is_null()
            {
                snapshot["created_note"] = id.into();
            }
        }
        Ok(snapshot)
    }

    fn receive(
        &mut self,
        routes: &Routes,
        wire: Wire,
        delivery: Delivery,
        answer: Option<oneshot::Sender<Ack>>,
    ) -> Result<bool> {
        let history = &mut self.history;
        let time = now();
        if let Delivery::Lookup(id) = delivery
            && !history.channel.needs_packet(&id, time)
        {
            return Ok(false);
        }
        let (ack, changed) = match history.receive(&self.directory, wire, time, delivery) {
            Ok(result) => result,
            Err(error) => {
                if let Some(answer) = answer {
                    let _ = answer.send(Ack::Deferred {
                        reason: "Could not save this message.".into(),
                    });
                }
                return Err(error.into());
            }
        };
        if let Some(answer) = answer {
            let _ = answer.send(ack);
        }
        if changed {
            history.reconcile_writer(self.dir, &self.directory, self.local)?;
            self.wake_offline(routes);
        }
        Ok(changed)
    }

    fn apply_directory(
        &mut self,
        next: Directory,
        routes: &mut Routes,
        source: Option<(EndpointId, ControlReply)>,
    ) -> Result<bool> {
        if next.controls_changed(&self.directory) {
            self.publish_directory(next)?;
            // Retire notices only when we also release their handoff reservations.
            self.changed.send_replace(());
            routes.set_removed(Vec::new())?;
            if !self.directory.active(self.local) {
                self.notices = Notices::default();
                self.history.stream = None;
                self.status.clear();
                if let Some((endpoint, answer)) = source
                    && let Some(link) = self.links.remove(&endpoint)
                    && let Some(route) = routes.retire(endpoint)
                {
                    let _ = link.retire.send(Retirement::Confirm(answer, route));
                }
                self.links.clear();
                routes.set(Vec::new())?;
                return Ok(true);
            }
            let targets = self.directory.targets(self.local, &self.relay);
            self.status = targets
                .iter()
                .map(|target| {
                    (
                        target.id,
                        self.status
                            .get(&target.id)
                            .copied()
                            .unwrap_or(Status::Offline),
                    )
                })
                .collect();
            self.notices
                .reconcile(&self.directory, self.local, &self.key, &self.relay);
            for (endpoint, live) in self
                .links
                .extract_if(.., |id, _| !self.status.contains_key(id))
            {
                if let Some(retired) = routes.retire(endpoint)
                    && let Some(tag) = self.notices.tag(endpoint)
                    && live
                        .retire
                        .send(Retirement::Offer(Notice {
                            route: retired,
                            tag,
                            directory: self.directory.clone(),
                            changed: self.changed.subscribe(),
                        }))
                        .is_ok()
                {
                    self.notices.handoffs.insert(endpoint);
                }
            }
            routes.set(targets)?;
            self.refresh_history()?;
            self.open_files();
            self.wake_offline(routes);
            self.listen_for_removed(routes)?;
            if let Some((_, answer)) = source {
                let _ = answer.send(Ack::ACCEPTED);
            }
            return Ok(true);
        }
        if let Some((_, answer)) = source {
            let _ = answer.send(Ack::ACCEPTED);
        }
        Ok(false)
    }

    fn sync(&mut self, event: Event, routes: &mut Routes) -> Result<bool> {
        let source = event.source;
        let Some(link) = self.links.get(&source.endpoint).filter(|link| {
            link.connection.stable_id() == source.connection
                && link.connection.close_reason().is_none()
        }) else {
            return Ok(false);
        };
        // Keep accepting offers and authenticating incoming messages.
        // Updates leave Safe's membership and text protocol intact.
        let paused = self.directory.roster.requires_update();
        let page_allowed =
            matches!(event.action, Action::FolderPage(..)) && self.read_only().is_none();
        let block_allowed = matches!(&event.action, Action::ChatBlock(..)) && self.can_watch();
        let members = self.directory.active(self.local) && self.directory.active(source.endpoint);
        let full = link.connection.alpn() == transport::ALPN && members;
        let general = self.general.as_mut().filter(|_| full);
        // A refusal may cross the control. Warn only for this device's
        // unacknowledged post, without displaying remote prose.
        if paused && !self.rejected_during_pause {
            self.rejected_during_pause = match &event.action {
                Action::ChatResult(id, Ack::Rejected { .. }) => {
                    general.as_ref().is_some_and(|chat| chat.unsent(id))
                }
                Action::Result(id, packet, Ack::Rejected { .. }) => {
                    self.history.unsent(&self.directory, id, packet)
                }
                _ => false,
            };
            if self.rejected_during_pause {
                return Ok(true);
            }
        }
        match event.action {
            #[cfg(target_os = "linux")]
            Action::Copies(step) => {
                return self.sync_copies(source.endpoint, full, step);
            }
            #[cfg(not(target_os = "linux"))]
            Action::Copies(_) => return Ok(false),
            Action::Courier(action) => {
                return self.sync_courier(*source.endpoint.as_bytes(), full, action);
            }
            Action::Direct(action) => {
                return self.sync_direct(source.endpoint, full, action);
            }
            Action::Name(revision, wire, answer) => {
                let roster = &self.directory.roster;
                if !full || paused || roster.account_authority(&revision).is_none() {
                    let _ = answer.send(Ack::Deferred {
                        reason: "Account names unavailable.".into(),
                    });
                    return Ok(false);
                }
                let Ok(names) = self.directory.names.merge(roster, revision, &wire) else {
                    let _ = answer.send(Ack::Rejected {
                        reason: "Unverified account name.".into(),
                    });
                    return Ok(false);
                };
                let changed = self.publish_names(names)?;
                let _ = answer.send(Ack::ACCEPTED);
                if changed {
                    self.wake_offline(routes);
                }
                return Ok(changed);
            }
            Action::ChatLive(challenge, features, stream) => {
                // Sync accepts just one subscription per full link. Hold
                // it across a pause or a late grant; only an authorized
                // folder refresh can take the stream and start writing.
                if link.folder_request.is_none() {
                    self.links.get_mut(&source.endpoint).unwrap().folder_request =
                        Some(((challenge, features), stream));
                    return Ok(true);
                }
                return Ok(false);
            }
            Action::ChatFile(..) if paused => {}
            Action::FolderPage(request, stream) => {
                if page_allowed
                    && let Some(chat) = general
                    && chat.can_offer(&self.directory)
                    && self.directory.roster.general_folders()
                    && self
                        .directory
                        .local_grant(source.endpoint)
                        .is_some_and(|grant| self.directory.roster.permits_general(&grant))
                    && let Some(files) = &mut self.files
                {
                    files.serve_page(&link.connection, request, stream);
                }
                return Ok(false);
            }
            Action::ChatBlock(request, stream) => {
                if block_allowed
                    && let Some(chat) = general
                    && self
                        .directory
                        .local_grant(source.endpoint)
                        .is_some_and(|grant| self.directory.roster.permits_general(&grant))
                    && let Some(files) = &mut self.files
                    && files.can_serve(chat, &self.directory, &request.event)
                {
                    files.serve_block(self.local, &link.connection, request, stream);
                }
                return Ok(false);
            }
            Action::ChatPage { answer, .. } if paused => {
                let _ = answer.send(Vec::new());
            }
            Action::ChatRead(_, _, answer) if paused => {
                let _ = answer.send(None);
            }
            Action::ChatFile(request, stream) => {
                if full {
                    self.serve_file(source.endpoint, request, stream);
                }
            }
            Action::ChatPage {
                after,
                through,
                answer,
            } => {
                let _ = answer.send(
                    general
                        .map_or_else(Vec::new, |chat| chat.page(&self.directory, after, through)),
                );
            }
            Action::ChatOffer(ids, answer) => {
                let _ = answer.send(general.map_or_else(Vec::new, |chat| {
                    ids.into_iter()
                        .filter_map(|(id, archived)| {
                            (chat.wants(&id, archived) || chat.awaiting_echo(&self.directory, &id))
                                .then_some(id)
                        })
                        .collect()
                }));
            }
            Action::ChatRead(id, hpke, answer) => {
                let keys = ChatKeys {
                    chat_hpke: hpke,
                    chat_slots: answer.slots,
                };
                let packet = match general {
                    Some(chat) => {
                        chat.read(&self.history, &self.directory, &link.connection, id, keys)?
                    }
                    None => None,
                };
                let _ = answer.send(packet);
            }
            Action::ChatReceive(id, packet, answer) => {
                let Some(chat) = general else {
                    let _ = answer.send(Ack::Rejected {
                        reason: "General unavailable.".into(),
                    });
                    return Ok(false);
                };
                let (ack, changed) = chat.receive(
                    &mut self.history,
                    &self.directory,
                    &link.connection,
                    id,
                    &packet,
                )?;
                let _ = answer.send(ack);
                if changed {
                    self.wake_offline(routes);
                }
                return Ok(changed);
            }
            Action::ChatResult(id, Ack::Accepted { .. }) => {
                if let Some(chat) = general {
                    return Ok(chat.acknowledge(&mut self.history, id)?);
                }
            }
            Action::ChatResult(..) => {}
            Action::Controls {
                offset,
                limit,
                answer,
            } => {
                let _ = answer.send(
                    self.directory
                        .controls()
                        .iter()
                        .skip(offset)
                        .take(limit)
                        .copied()
                        .collect(),
                );
            }
            Action::OfferControls(ids, answer) => {
                let _ = answer.send(
                    ids.into_iter()
                        .filter(|id| !self.directory.has_control(id))
                        .collect(),
                );
            }
            Action::Proof(id, answer) => {
                let _ = answer.send(self.directory.proof(&id));
            }
            Action::Control(record, answer) => {
                let next = match self.directory.merge(&record) {
                    Ok(next) => next,
                    Err(error) => {
                        let reason = match error {
                            lalia_core::roster::Error::Unsupported => {
                                "unsupported network control proof"
                            }
                            _ => "unverified network control",
                        };
                        let _ = answer.send(Ack::Deferred {
                            reason: reason.into(),
                        });
                        return Ok(false);
                    }
                };
                return self.apply_directory(next, routes, Some((source.endpoint, answer)));
            }
            Action::Page { answer, .. } if !members => {
                let _ = answer.send(Vec::new());
            }
            Action::Read(_, answer) if !members => {
                let _ = answer.send(None);
            }
            Action::Offer(ids, answer) => {
                let history = &self.history;
                let time = now();
                let staged = history.pending.held_from(source.endpoint.as_bytes());
                let _ = answer.send(
                    ids.into_iter()
                        .filter(|id| {
                            !staged.contains(id)
                                && (history.channel.needs_packet(id, time)
                                    || history.channel.awaiting_echo(id))
                        })
                        .collect(),
                );
            }
            Action::Page {
                after,
                through,
                answer,
            } => {
                let _ = answer.send(self.history.inventory(after, through));
            }
            Action::Read(id, answer) => {
                let _ = answer.send(self.history.channel.relay_at(&id, now()).cloned());
            }
            Action::Receive(wire, answer) => {
                return self.receive(
                    routes,
                    wire,
                    Delivery::Push(*source.endpoint.as_bytes()),
                    Some(answer),
                );
            }
            Action::Recovered(id, wire) => {
                return self.receive(routes, wire, Delivery::Lookup(id), None);
            }
            Action::Result(id, packet, Ack::Accepted { .. }) => {
                return Ok(self.history.acknowledge(id, &packet)?);
            }
            Action::Result(..) => {}
        }
        Ok(false)
    }
}

pub(super) async fn run(dir: &Path) -> Result<()> {
    open_chat(dir, None).await
}

async fn open_chat(dir: &Path, expected: Option<[Id; 3]>) -> Result<()> {
    let identity = existing_identity(dir)?;
    let local = identity.public();
    let (directory, lock, key) = Directory::acquire(dir, local)?;
    if let Some([network, endpoint, account]) = expected {
        directory.check_local(local, &key)?;
        if directory.genesis() != network
            || *local.as_bytes() != endpoint
            || directory.active_account(local) != Some(account)
        {
            return Err("The selected network profile changed.".into());
        }
    }
    #[cfg(feature = "storage-trial")]
    if let Some(mode) = std::env::var_os(lalia::network_discord::STORAGE_TRIAL) {
        return general::storage_trial(dir, local, directory, lock, key, mode);
    }
    let (relay, _) = directory.relay.configured()?;
    let log = directory.journal(lock, local, &key)?;
    let mut history = History::open(&directory, log, local)?;
    let general = directory.roster.general_conversation().and_then(|_| {
        general::Chat::open(dir, &directory, &mut history, &key)
            .map_err(|error| {
                eprintln!("Could not open General: {error}");
            })
            .ok()
    });
    let active = directory.active(local) && history.log.failure().is_none();
    let endpoint = relay
        .builder(
            active.then(|| directory.bind()),
            std::env::var_os("LALIA_RELAY_CA"),
        )?
        .secret_key(identity)
        .alpns(network_routes::alpns())
        .bind()
        .await?;
    let mut managed = active && matches!(relay, Relay::Lalia { .. });
    let mut failover = failover::Failover::new(&endpoint, managed);
    let mut routes = Routes::start_with_fallback(
        endpoint.clone(),
        Vec::new(),
        directory.genesis(),
        transport::CHAT_GENERATION,
        if managed { relay::public() } else { &[] },
    )?;
    let mut session = Session {
        dir,
        #[cfg(target_os = "linux")]
        copies: copies::open(&history, &key),
        direct: direct::Messages::open(dir, &directory, &mut history, &key),
        notes: general::Notes::default(),
        calendar: general::Calendar::default(),
        parties: party::Parties::default(),
        #[cfg(target_os = "linux")]
        runner: runner::Launch::default(),
        #[cfg(target_os = "linux")]
        calls: voice::Calls::default(),
        files: None,
        labels: Labels::load(dir, &directory.roster).ok(),
        replacement: profile::alerts::snapshot(dir, &directory, local),
        directory: Arc::new(directory),
        relay,
        changed: watch::Sender::default(),
        notices: Notices::default(),
        key,
        local,
        history,
        general,
        links: BTreeMap::new(),
        warning: None,
        rejected_during_pause: false,
        status: BTreeMap::new(),
        view: View::default(),
    };
    if let Err(error) = block_in_place(|| session.bootstrap_blocks()) {
        eprintln!("Could not establish private block coverage: {error}");
        session.history.log.suspend();
    }
    session.open_files();
    session.activate(&mut routes)?;
    let mut client = account::Session::new(
        BufReader::new(tokio::io::stdin()),
        dir,
        None,
        local.to_string(),
    );
    let (tx, mut rx) = mpsc::channel(32);
    let path_changed = Arc::new(Notify::new());
    let mut tasks = JoinSet::<Option<(EndpointId, Id, bool)>>::new();
    // Only authority changes and loss of the writer affect the subscription.
    let revision = |s: &Session<'_>| (s.directory.roster.tip(), s.history.log.failure());
    let mut monitored = revision(&session);
    let subscribe = |session: &Session<'_>| {
        profile::subscription::Monitor::open(
            dir,
            session.directory.clone(),
            session.local,
            &session.key,
            session.history.log.failure().is_none() && session.directory.active(local),
        )
    };
    let mut monitor = subscribe(&session);
    let mut lost = false;
    let mut suspended = session.history.log.failure().is_some();
    // Declared after the session: even on early return or cancellation
    // its worker drains before the journal releases the profile lock.
    let mut recall = commands::Driver::default();
    // A closing window can close either end of the pipe first. Drain
    // local checkpoints before returning the original I/O error.
    let outcome = loop {
        // A dispatch arm may skip snapshot publication. Observe storage
        // loss before selecting another event even in that case.
        if !suspended && session.history.log.failure().is_some() {
            session.suspend(&mut routes).await?;
            suspended = true;
        }
        #[cfg(target_os = "linux")]
        session.check_voice();
        // An inactive profile starts with no lookup services. A live
        // removal or storage failure must also stop periodic publication.
        if managed && (session.history.log.failure().is_some() || !session.directory.active(local))
        {
            managed = false;
            endpoint.address_lookup()?.clear();
            failover = failover::Failover::new(&endpoint, false);
        }
        if monitored != revision(&session) {
            monitored = revision(&session);
            monitor = subscribe(&session);
            lost = false;
        }
        let mut reply = None;
        let mut loaded = None;
        let mut correlation = (None, None);
        let deadline = session
            .history
            .next_expiry()
            .into_iter()
            .chain(
                session
                    .direct
                    .courier_deadline()
                    .filter(|_| session.history.log.failure().is_none()),
            )
            .min();
        let capacity = session.direct.next_capacity();
        tokio::select! {
            wake = async {
                #[cfg(target_os = "linux")]
                { session.calls.wait(&mut session.links, &mut session.runner).await }
                #[cfg(not(target_os = "linux"))]
                { std::future::pending::<()>().await }
            } => {
                #[cfg(target_os = "linux")]
                if !session.voice_event(wake) { continue; }
                #[cfg(not(target_os = "linux"))]
                let () = wake;
            }
            () = path_changed.notified() => {}
            fallback = failover.next() => {
                let Relay::Lalia { public, .. } = &mut session.relay else { unreachable!() };
                *public = fallback;
                routes.switch_relays(session.directory.targets(local, &session.relay))?;
                session.notices.switch_relays(&session.relay);
                session.listen_for_removed(&mut routes)?;
            }
            update = monitor.next() => match update {
                profile::subscription::Update::Directory(roster) => {
                    // Names may have advanced without changing the monitored tip.
                    let next = session.directory.with_roster(*roster);
                    if block_in_place(|| session.apply_directory(next, &mut routes, None)).is_err() {
                        session.history.log.suspend();
                    }
                }
                profile::subscription::Update::Replacement(row) => {
                    lost = row["phase"] == "unavailable";
                    if lost {
                        if let Some(saved) = &mut session.replacement {
                            saved["live_status_lost"] = true.into();
                        } else {
                            session.replacement = Some(row);
                        }
                    } else if row.is_null() {
                        // An unsigned empty status never dismisses a saved alert.
                        session.replacement = profile::alerts::snapshot(dir, &session.directory, local);
                    } else {
                        session.replacement = Some(row);
                    }
                }
            },
            input = client.next(|origin, operation| registration::send(dir.into(), endpoint.secret_key().clone(), origin, operation, reqwest::RequestBuilder::send)) => {
                match input {
                    Err(error) => break Err(error.into()),
                    Ok(None) => break Ok(()),
                    Ok(Some(account::Local::Line(line))) => {
                        let line = zeroize::Zeroizing::new(line);
                        // Dart sends the first request only after registering
                        // our PID. The audio link never delays a chat reply.
                        #[cfg(target_os = "linux")]
                        session.runner.start();
                        let Some(result) = block_in_place(|| session.input(&line, &mut routes, &mut recall)) else {
                            continue;
                        };
                        correlation = result;
                    }
                    Ok(Some(account::Local::Account(response))) => {
                        correlation.0 = response.seq;
                        reply = Some(response);
                    }
                }
            }
            (seq, error, history) = recall.next() => {
                correlation = (Some(seq), error);
                loaded = history;
            }
            () = session.notes.next() => {},
            update = attachments::Files::next(&mut session.files) => {
                correlation = block_in_place(|| session.file_update(update, &mut routes));
            }
            event = session.parties.next() => event.apply(&mut session),
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                let warning = session.notices.warning();
                if let Some((endpoint, tag, delivered)) = result?
                    && session.history.log.failure().is_none()
                    && block_in_place(|| session.notices.finish(dir, endpoint, tag, delivered)) {
                    session.listen_for_removed(&mut routes)?;
                }
                if session.notices.warning() == warning {
                    continue;
                }
            }
            route = routes.next() => match session.admit_route(route.ok_or("network listener stopped")?) {
                None => continue,
                Some(network_routes::Event::Removed { endpoint, route }) => {
                    if let Some(tag) = session.notices.tag(endpoint) {
                        tasks.spawn(Notice {
                            route,
                            tag,
                            directory: session.directory.clone(),
                            changed: session.changed.subscribe(),
                        }.send(endpoint));
                    }
                    continue;
                }
                Some(network_routes::Event::Online { endpoint, connection, text_generation }) => {
                    session.history.feed.courier_routes_changed();
                    session.status.insert(endpoint, text_generation.map_or(Status::Full, Status::Text));
                    if lost {
                        monitor = subscribe(&session);
                        lost = false;
                    }
                    if text_generation.is_none() && let Some(files) = &mut session.files {
                        files.source_online();
                    }
                    let (retire, mut retired) = oneshot::channel();
                    let sync = session.open_link(connection.clone(), text_generation.is_some(), retire, tx.clone());
                    let kind = connection.paths().iter().find_map(|p| path_kind(&p));
                    let sync = sync_with_paths(connection, kind, path_changed.clone(), sync);
                    tasks.spawn(async move {
                        let handoff = tokio::select! {
                            biased;
                            result = &mut retired => result.ok(),
                            _ = sync => {
                                // A racing handoff must either fail at send or
                                // return a result that releases its reservation.
                                retired.close();
                                retired.try_recv().ok()
                            }
                        };
                        match handoff {
                            Some(Retirement::Offer(notice)) => notice.send(endpoint).await,
                            Some(Retirement::Confirm(answer, route)) => {
                                let _ = answer.accept_removal(route).await;
                                None
                            }
                            None => None,
                        }
                    });
                }
                Some(network_routes::Event::Offline { endpoint }) => {
                    if session.links.remove(&endpoint).is_none() { continue; }
                    session.history.feed.wake_copies();
                    session.release_pass(endpoint, false);
                    session.history.feed.courier_routes_changed();
                    session.status.insert(endpoint, Status::Offline);
                }
            },
            Some(event) = rx.recv() => {
                match block_in_place(|| session.sync(event, &mut routes)) {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(error) => {
                        eprintln!("Network sync suspended: {error}");
                        session.history.log.suspend();
                    }
                }
            }
            () = capacity => {
                session.direct.release_capacity();
                continue;
            }
            () = wait_for_expiry(deadline) => {
                let time = now();
                if session.history.log.failure().is_none() {
                    let storing = session.direct.couriers_available();
                    block_in_place(|| session.direct.expire_couriers(time));
                    if storing && !session.direct.couriers_available() {
                        session.history.feed.enable_couriers(false);
                    }
                }
                if session.history.log.archive_deadline().is_some_and(|ms| ms <= time) {
                    block_in_place(|| session.history.log.expire_archives(time));
                }
                let changed = session.history.channel.expire(time);
                let changed = session.history.pending.expire(time) || changed;
                if changed && session.history.log.failure().is_none() {
                    if block_in_place(|| session.history.compact()).is_err() {
                        session.history.log.suspend();
                    } else {
                        session.history.feed.refresh();
                    }
                }
            }
        }
        if !suspended && session.history.log.failure().is_some() {
            session.suspend(&mut routes).await?;
            suspended = true;
        }
        #[cfg(target_os = "linux")]
        session.check_voice();
        if let Err(error) = block_in_place(|| -> io::Result<()> {
            let mut snapshot = session.snapshot(correlation.0, correlation.1)?;
            client.account.decorate(&mut snapshot, reply);
            let mut out = io::stdout().lock();
            if let Some(history) = loaded {
                history.write(&mut out, &mut snapshot)?;
            } else {
                writeln!(out, "{snapshot}")?;
            }
            if let Some((seq, error)) = session.parties.completion() {
                let mut completion = session.snapshot(seq, error)?;
                client.account.decorate(&mut completion, None);
                writeln!(out, "{completion}")?;
            }
            out.flush()
        }) {
            break Err(error.into());
        }
    };
    #[cfg(target_os = "linux")]
    session.shutdown_voice().await;
    drop(routes);
    drop(recall);
    let saved = block_in_place(|| session.checkpoint_bookmarks()).is_ok();
    if !saved {
        eprintln!("Could not save local chat bookmarks.");
    }
    // EOF may win the select with a successful receipt already queued.
    tasks.abort_all();
    while let Some(result) = tasks.join_next().await {
        if let Ok(Some((endpoint, tag, true))) = result
            && session.history.log.failure().is_none()
        {
            session.notices.finish(dir, endpoint, tag, true);
        }
    }
    endpoint.close().await;
    #[cfg(target_os = "linux")]
    if saved
        && outcome.is_ok()
        && let Journal::Open(Store::Sqlite(db), Writer::Live) = session.history.log
    {
        block_in_place(|| db.close())?;
    }
    outcome
}
