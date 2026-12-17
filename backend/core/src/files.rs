//! Explicit file offers for a pair. The driver supplies authenticated actors,
//! local storage results and policy, never claims from a post. Commit the
//! candidate before releasing its effects, in order, for the same offer key.

use std::{collections::BTreeMap, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Extensions, Peer, blank};

/// Largest byte count representable exactly by all Dart clients.
pub const MAX_BYTES: u64 = (1 << 53) - 1;

/// A display name for a file offer, never a path.
pub fn valid_filename(filename: &str) -> bool {
    let bidi_control = |c| {
        matches!(c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
    };
    !blank(filename)
        && filename.len() <= 255
        && !matches!(filename, "." | "..")
        && !filename.contains(['/', '\\', ':'])
        && !filename.contains(char::is_control)
        && !filename.contains(bidi_control)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidOffer,
    InvalidFilename,
    InvalidRecorder,
    ConflictingOffer,
    UnknownOffer,
    NotRecipient,
    NotSender,
    Closed,
    WrongEvidence,
    TooLarge,
    InvalidStage,
    ProgressOutOfBounds,
    AttemptsExhausted,
    InvalidSnapshot,
}

/// Raw BLAKE3 of the complete stream and its exact byte count.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Blob {
    pub id: [u8; 32],
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub chat: String,
    pub sender: String,
    pub recipient: String,
    pub id: String,
    pub blob: Blob,
}

pub type Key = (String, String, String);

impl Share {
    pub fn key(&self) -> Key {
        (self.chat.clone(), self.sender.clone(), self.id.clone())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Source {
    Sender,
    Recorder(String),
    /// Re-measure the entire local stage without opening a network reader.
    Local,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Access {
    Open,
    Revoked,
    Expired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Failure {
    Integrity,
    Disk,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Download {
    Offered,
    Waiting,
    Fetching(Source),
    Publishing,
    Cached,
    Failed(Failure),
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Retention {
    Unrequested,
    Saving(u64),
    Retained,
    Refused,
    Revoked,
    Expired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Refusal {
    Policy,
    Cancelled,
    SourceDenied,
}

/// Local evidence only. The receipt carries just `Refusal::Policy`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PolicyRefusal {
    Disabled,
    Capacity,
    Publishing,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SourceStatus {
    #[default]
    Allowed,
    Failed,
    Denied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitingFor {
    Reachability,
    Retention,
    SourceFailed,
    SourceDenied,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Route {
    #[serde(skip)]
    pub online: bool,
    #[serde(default)]
    pub status: SourceStatus,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Replica {
    pub recorder: String,
    pub retention: Retention,
    /// Per share and recorder. Zero is the original, unnumbered lease.
    #[serde(default)]
    pub lease: u64,
    #[serde(default)]
    pub route: Route,
    #[serde(default)]
    pub refusal: Option<Refusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_policy: Option<(u64, PolicyRefusal)>,
    /// Exact authenticated evidence may precede the matching approval.
    /// Never exposed as a receipt, progress or a source before consent.
    #[serde(default)]
    pending: Option<(Retention, Option<Refusal>)>,
}

/// A cache hit, even for the whole file, makes no durability promise.
#[derive(Clone, Copy, Debug)]
pub enum Report {
    Progress(u64),
    Cached,
    /// The trusted recorder verified and committed this share under the
    /// approved storage policy. A generic peer or message ack cannot do this.
    VerifiedRetention,
    Refused,
    RefusedFor(Refusal),
    LocalPolicy(PolicyRefusal),
    Revoked,
    Expired,
}

#[derive(Clone, Debug)]
pub enum Event<'a> {
    Download(&'a str),
    Cancel(&'a str),
    Reachable(Source, bool),
    /// Trusted local stage inspected after restart. Never raises the prefix.
    Reconcile(u64),
    /// The local cache or private stage is unusable.
    LocalLoss(Failure),
    /// Absolute contiguous verified prefix, not a delta.
    Progress {
        attempt: u64,
        bytes: u64,
    },
    /// Computed locally over the entire staged file, including resumed bytes.
    Measured {
        attempt: u64,
        actual: Blob,
    },
    Published(u64),
    /// Reader failure while fetching, disk failure while publishing.
    Failed(u64),
    /// The current reader's source refused access, not the whole offer.
    Denied(u64),
    Approve {
        by: &'a str,
        recorder: &'a str,
        lease: u64,
    },
    Storage {
        by: &'a str,
        share: &'a Share,
        lease: u64,
        report: Report,
    },
    Revoke(&'a str),
    /// Local policy ended the offer, not just one recorder's lease.
    Expire,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Effect {
    /// Start a new reader for this offer. Resume only its verified prefix.
    Fetch {
        attempt: u64,
        source: Source,
        blob: Blob,
        offset: u64,
    },
    /// Invalidate the attempt before handling the next effect.
    Stop { attempt: u64, discard: bool },
    /// Atomically install the same immutable bytes measured for this attempt.
    Publish { attempt: u64, blob: Blob },
    Retain {
        recorder: String,
        share: Share,
        lease: u64,
    },
    Release {
        recorder: String,
        share: Share,
        lease: u64,
    },
}

/// Read-only card and copy details. Only State can admit or transition a row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub share: Share,
    pub filename: String,
    #[serde(default)]
    pub sender: Route,
    /// An exact open offer after denial permits one explicit retry. It does
    /// not make the route reachable, even on reconnect or after a restart.
    #[serde(default)]
    readvertised: bool,
    #[serde(default)]
    pub copies: Vec<Replica>,
    pub access: Access,
    pub download: Download,
    pub attempt: u64,
    pub bytes: u64,
    #[serde(skip)]
    archived: bool,
    #[serde(skip)]
    extensions: BTreeMap<String, Extensions>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct State {
    peer: Peer,
    recorders: Vec<String>,
    offers: BTreeMap<Key, Arc<Offer>>,
}

impl State {
    /// Ordered local policy, independent of chat receipts. The first recorder
    /// (R2 in the prototype) is required for the sender to promise availability.
    pub fn new(peer: Peer, recorders: &[&str]) -> Result<Self, Error> {
        if recorders
            .iter()
            .enumerate()
            .any(|(i, id)| blank(id) || recorders[..i].contains(id))
        {
            return Err(Error::InvalidRecorder);
        }
        Ok(Self {
            peer,
            recorders: recorders.iter().map(|s| (*s).into()).collect(),
            offers: BTreeMap::new(),
        })
    }

    pub fn get(&self, key: &Key) -> Option<&Offer> {
        self.offers
            .get(key)
            .filter(|o| !o.archived)
            .map(Arc::as_ref)
    }

    pub fn offers(&self) -> impl Iterator<Item = &Offer> {
        self.offers
            .values()
            .filter(|o| !o.archived)
            .map(Arc::as_ref)
    }

    /// Storage accounting includes archived keys and closure tombstones.
    pub fn stored_offer_count(&self) -> usize {
        self.offers.len()
    }

    /// Roots for storage cleanup only. Archived stages must survive a
    /// temporary change of chats or policy without becoming routable.
    pub fn stages(&self) -> impl Iterator<Item = (&Key, Blob)> {
        self.offers
            .iter()
            .filter(|(_, offer)| offer.staged())
            .map(|(key, offer)| (key, offer.share.blob))
    }

    /// Hide rows disallowed by additional local policy until the next restore.
    /// Archived keys remain reserved, including after another row is committed.
    pub fn restrict(&mut self, allowed: impl Fn(&Offer) -> bool) {
        for offer in self.offers.values_mut() {
            if !offer.archived && !allowed(offer) {
                Arc::make_mut(offer).archived = true;
            }
        }
    }

    fn validate(&self, by: &str, share: &Share, filename: &str) -> Result<(), Error> {
        let peer = &self.peer;
        if blank(&share.chat)
            || by != share.sender
            || !((by == peer.local && share.recipient == peer.remote)
                || (by == peer.remote && share.recipient == peer.local))
            || by == share.recipient
            || blank(by)
            || blank(&share.recipient)
            || blank(&share.id)
        {
            return Err(Error::InvalidOffer);
        }
        if !valid_filename(filename) {
            return Err(Error::InvalidFilename);
        }
        Ok(())
    }

    /// A repeated authenticated offer reveals the same card, even after
    /// closure. Apply any accompanying closure in the same transaction.
    pub fn offer(&self, by: &str, share: Share, filename: &str) -> Result<Self, Error> {
        self.validate(by, &share, filename)?;
        if share.blob.size > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        let key = share.key();
        if !self.peer.allows(&share.chat) || self.offers.get(&key).is_some_and(|o| o.archived) {
            return Err(Error::InvalidOffer);
        }
        let mut next = self.clone();
        if let Some(old) = next.offers.get_mut(&key) {
            if old.share != share || old.filename != filename {
                return Err(Error::ConflictingOffer);
            }
            if old.access == Access::Open && old.sender.status == SourceStatus::Denied {
                Arc::make_mut(old).readvertised = true;
            }
            return Ok(next);
        }
        if self.recorders.contains(&share.sender) {
            return Err(Error::InvalidRecorder);
        }
        next.offers.insert(
            key,
            Arc::new(Offer {
                share,
                filename: filename.into(),
                sender: Route::default(),
                readvertised: false,
                copies: self
                    .recorders
                    .iter()
                    .map(|id| Replica {
                        recorder: id.clone(),
                        retention: Retention::Unrequested,
                        lease: 0,
                        route: Route::default(),
                        refusal: None,
                        local_policy: None,
                        pending: None,
                    })
                    .collect(),
                access: Access::Open,
                download: Download::Offered,
                attempt: 0,
                bytes: 0,
                archived: false,
                extensions: BTreeMap::new(),
            }),
        );
        Ok(next)
    }

    pub fn step(&self, key: &Key, event: Event<'_>) -> Result<(Self, Vec<Effect>), Error> {
        let mut next = self.clone();
        let offer = next
            .offers
            .get_mut(key)
            .filter(|o| !o.archived)
            .ok_or(Error::UnknownOffer)?;
        let effects = Arc::make_mut(offer).apply(event)?;
        Ok((next, effects))
    }

    pub fn save(&self) -> Result<Vec<u8>, Error> {
        let mut rows = Vec::with_capacity(self.offers.len());
        for offer in self.offers.values() {
            let mut row =
                serde_json::to_value(offer.as_ref()).map_err(|_| Error::InvalidSnapshot)?;
            for (path, fields) in &offer.extensions {
                let object = row
                    .pointer_mut(path)
                    .and_then(Value::as_object_mut)
                    .ok_or(Error::InvalidSnapshot)?;
                object.extend(fields.clone());
            }
            rows.push(row);
        }
        serde_json::to_vec(&rows).map_err(|_| Error::InvalidSnapshot)
    }

    /// Only restore trusted local storage. Each share keeps the specific
    /// ordered recorder policy it was offered under. New policy applies to
    /// new shares. Removed chats remain on disk, outside lookup and routing.
    pub fn restore(peer: Peer, recorders: &[&str], saved: &[u8]) -> Result<Self, Error> {
        let mut state = Self::new(peer, recorders)?;
        let offers: Vec<Value> =
            serde_json::from_slice(saved).map_err(|_| Error::InvalidSnapshot)?;
        for raw in offers {
            let mut offer: Offer =
                serde_json::from_value(raw.clone()).map_err(|_| Error::InvalidSnapshot)?;
            state.validate(&offer.share.sender, &offer.share, &offer.filename)?;
            let key = offer.share.key();
            if !offer.valid() || state.offers.contains_key(&key) {
                return Err(Error::InvalidSnapshot);
            }
            let known = serde_json::to_value(&offer).map_err(|_| Error::InvalidSnapshot)?;
            collect_extensions("", &raw, &known, &mut offer.extensions);
            offer.archived =
                !state.peer.allows(&offer.share.chat) || offer.share.blob.size > MAX_BYTES;
            if matches!(offer.download, Download::Fetching(_) | Download::Publishing) {
                offer.download = Download::Waiting;
            }
            state.offers.insert(key, Arc::new(offer));
        }
        Ok(state)
    }
}

// Keep additive fields at every record boundary without making extension
// data part of the authenticated Share/Blob identity. Object paths are stable:
// a row's recorder list is immutable, and enum payloads contain no records.
fn collect_extensions(
    path: &str,
    raw: &Value,
    known: &Value,
    extras: &mut BTreeMap<String, Extensions>,
) {
    match (raw, known) {
        (Value::Object(raw), Value::Object(known)) => {
            for (name, value) in raw {
                if let Some(field) = known.get(name) {
                    collect_extensions(&format!("{path}/{name}"), value, field, extras);
                } else {
                    extras
                        .entry(path.into())
                        .or_default()
                        .insert(name.clone(), value.clone());
                }
            }
        }
        (Value::Array(raw), Value::Array(known)) => {
            for (i, (a, b)) in raw.iter().zip(known).enumerate() {
                collect_extensions(&format!("{path}/{i}"), a, b, extras);
            }
        }
        _ => {}
    }
}

fn progress(old: u64, bytes: u64, size: u64) -> Result<u64, Error> {
    if bytes > size {
        return Err(Error::ProgressOutOfBounds);
    }
    Ok(old.max(bytes))
}

impl Replica {
    pub fn policy_refusal(&self) -> Option<PolicyRefusal> {
        // Older readers preserve unknown fields even across a renewal.
        let (lease, reason) = self.local_policy?;
        (lease == self.lease && self.refusal == Some(Refusal::Policy)).then_some(reason)
    }

    pub fn can_approve(&self) -> bool {
        !matches!(self.retention, Retention::Saving(_) | Retention::Retained)
            && self.approval_lease().is_ok()
    }

    /// Only an explicit sender command may allocate another lease. A terminal
    /// report received before consent retires the old evidence, not the right
    /// to approve. This also handles pending terminal reports in old books.
    pub fn approval_lease(&self) -> Result<u64, Error> {
        use Retention::*;
        // A recorder's local cancellation is a decision about this offer,
        // not a transient failure that the sender may clear by retrying.
        if self.refusal == Some(Refusal::Cancelled)
            || matches!(self.pending, Some((Refused, Some(Refusal::Cancelled))))
        {
            return Err(Error::Closed);
        }
        if matches!(self.retention, Refused | Revoked | Expired)
            || matches!(self.pending, Some((Refused | Revoked | Expired, _)))
        {
            self.lease.checked_add(1).ok_or(Error::AttemptsExhausted)
        } else {
            Ok(self.lease)
        }
    }

    fn report(&mut self, report: Report, size: u64) -> Result<(), Error> {
        use Retention::*;
        let early = self.retention == Unrequested;
        let (old, reason) = if early {
            self.pending.unwrap_or((Saving(0), None))
        } else {
            (self.retention, self.refusal)
        };
        let next = match (old, report) {
            (Saving(n), Report::Progress(bytes)) => (Saving(progress(n, bytes, size)?), None),
            (Saving(_), Report::Cached) => (Saving(size), None),
            (Saving(_), Report::VerifiedRetention) => (Retained, None),
            (Saving(_), Report::Refused) => (Refused, None),
            (Saving(_), Report::RefusedFor(reason)) => (Refused, Some(reason)),
            (Saving(_), Report::LocalPolicy(reason)) => {
                if early {
                    return Err(Error::InvalidStage);
                }
                self.local_policy = Some((self.lease, reason));
                (Refused, Some(Refusal::Policy))
            }
            (Saving(_) | Retained, Report::Revoked) => (Revoked, None),
            (Saving(_) | Retained, Report::Expired) => (Expired, None),
            _ => (old, reason),
        };
        if early {
            self.pending = Some(next);
        } else {
            (self.retention, self.refusal) = next;
        }
        Ok(())
    }
}

impl Offer {
    fn staged(&self) -> bool {
        self.attempt != 0
            && matches!(
                self.download,
                Download::Fetching(_)
                    | Download::Publishing
                    | Download::Waiting
                    | Download::Failed(Failure::Disk)
            )
    }

    /// None for direct-only shares. Additional replicas do not substitute for
    /// the required recorder, even though they can serve downloads.
    pub fn sender_retention(&self) -> Option<Retention> {
        self.copies.first().map(|c| c.retention)
    }

    pub fn proof(&self, recorder: &str) -> Option<(&str, &Share)> {
        self.copies
            .iter()
            .find(|c| c.recorder == recorder && c.retention == Retention::Retained)
            .map(|c| (c.recorder.as_str(), &self.share))
    }

    fn sources(&self) -> impl Iterator<Item = (Source, Route)> + '_ {
        std::iter::once((Source::Sender, self.sender)).chain(
            self.copies
                .iter()
                .filter(|c| c.retention == Retention::Retained)
                .map(|c| (Source::Recorder(c.recorder.clone()), c.route)),
        )
    }

    fn reachable(&self) -> impl Iterator<Item = Source> + '_ {
        self.sources()
            .filter(|(_, r)| {
                self.access == Access::Open && r.online && r.status == SourceStatus::Allowed
            })
            .map(|(s, _)| s)
    }

    pub fn available(&self, source: &Source) -> bool {
        if *source == Source::Local {
            self.access == Access::Open && self.bytes == self.share.blob.size
        } else {
            self.reachable().any(|s| &s == source)
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self.download, Download::Failed(_))
            || (self.download == Download::Waiting
                && (self.readvertised
                    || self.available(&Source::Local)
                    || self
                        .sources()
                        .any(|(_, route)| route.status == SourceStatus::Failed)))
    }

    pub fn can_request_sender(&self) -> bool {
        self.access == Access::Open
            && (self.sender.status != SourceStatus::Denied || self.readvertised)
    }

    pub fn waiting_for(&self) -> Option<WaitingFor> {
        if self.download != Download::Waiting {
            return None;
        }
        let saving = self
            .copies
            .iter()
            .any(|c| matches!(c.retention, Retention::Saving(_)));
        let mut reason = WaitingFor::SourceDenied;
        for (_, route) in self.sources() {
            match route.status {
                SourceStatus::Failed => return Some(WaitingFor::SourceFailed),
                SourceStatus::Allowed if saving => reason = WaitingFor::Retention,
                SourceStatus::Allowed => reason = WaitingFor::Reachability,
                SourceStatus::Denied => {}
            }
        }
        Some(reason)
    }

    fn valid(&self) -> bool {
        use Download::*;
        let size = self.share.blob.size;
        let open = self.access == Access::Open;
        if self.bytes > size || (!open && !matches!(self.download, Closed | Cached)) {
            return false;
        }
        if self.readvertised && (!open || self.sender.status != SourceStatus::Denied) {
            return false;
        }
        let started = self.attempt != 0;
        if !started && (self.bytes != 0 || self.sender.status != SourceStatus::Allowed) {
            return false;
        }
        if !self.copies.iter().enumerate().all(|(i, c)| {
            if blank(&c.recorder)
                || c.recorder == self.share.sender
                || self.copies[..i]
                    .iter()
                    .any(|other| other.recorder == c.recorder)
                || (c.refusal.is_some() && c.retention != Retention::Refused)
                || (c.retention == Retention::Unrequested && c.lease != 0)
                || c.pending.is_some_and(|(status, reason)| {
                    !open
                        || c.retention != Retention::Unrequested
                        || status == Retention::Unrequested
                        || matches!(status, Retention::Saving(n) if n > size)
                        || (reason.is_some() && status != Retention::Refused)
                })
            {
                return false;
            }
            let unused = c.route.status == SourceStatus::Allowed;
            match c.retention {
                Retention::Saving(n) => open && unused && n <= size,
                Retention::Retained => open && (unused || started),
                Retention::Unrequested | Retention::Refused => unused,
                Retention::Revoked | Retention::Expired => unused || started,
            }
        }) {
            return false;
        }
        match &self.download {
            Offered => self.bytes == 0,
            Closed => !open && self.bytes == 0,
            Waiting => true,
            Fetching(Source::Local) => started && self.bytes == size,
            Fetching(source) => {
                started
                    && self
                        .sources()
                        .any(|(s, r)| &s == source && r.status == SourceStatus::Allowed)
            }
            Failed(Failure::Integrity) => started && self.bytes == 0,
            Failed(Failure::Disk) => started && (self.bytes == 0 || self.bytes == size),
            Publishing | Cached => started && self.bytes == size,
        }
    }

    fn replica(&mut self, id: &str) -> Result<&mut Replica, Error> {
        self.copies
            .iter_mut()
            .find(|c| c.recorder == id)
            .ok_or(Error::InvalidRecorder)
    }

    fn route(&mut self, source: &Source) -> Result<&mut Route, Error> {
        match source {
            Source::Sender => Ok(&mut self.sender),
            Source::Recorder(id) => Ok(&mut self.replica(id)?.route),
            Source::Local => Err(Error::InvalidStage),
        }
    }

    fn limit_prefix(&mut self, stable: u64) {
        self.bytes = self.bytes.min(stable);
        for copy in &mut self.copies {
            if copy.recorder == self.share.recipient
                && let Retention::Saving(n) = &mut copy.retention
            {
                *n = (*n).min(self.bytes);
            }
        }
    }

    fn apply(&mut self, event: Event<'_>) -> Result<Vec<Effect>, Error> {
        use Download::*;
        use Effect::*;
        let mut effects = Vec::new();
        let blob = self.share.blob;
        let attempt = self.attempt;
        let fetching = matches!(self.download, Fetching(_));
        let active = fetching || self.download == Publishing;
        let staged = self.staged();
        match event {
            Event::Download(by) | Event::Cancel(by) if by != self.share.recipient => {
                return Err(Error::NotRecipient);
            }
            Event::Download(_) if matches!(self.download, Offered | Waiting | Failed(_)) => {
                if self.readvertised {
                    self.readvertised = false;
                    self.sender.status = SourceStatus::Allowed;
                }
                for route in std::iter::once(&mut self.sender)
                    .chain(self.copies.iter_mut().map(|c| &mut c.route))
                {
                    if route.status == SourceStatus::Failed {
                        route.status = SourceStatus::Allowed;
                    }
                }
                self.download = Waiting;
            }
            Event::Reconcile(stable) => {
                if !matches!(self.download, Waiting | Failed(Failure::Disk)) {
                    return Err(Error::InvalidStage);
                }
                self.limit_prefix(stable);
                self.download = Waiting;
            }
            Event::LocalLoss(failure) => {
                if !staged && self.download != Cached {
                    return Err(Error::InvalidStage);
                }
                if active && failure == Failure::Disk {
                    effects.push(Stop {
                        attempt,
                        discard: false,
                    });
                }
                self.limit_prefix(0);
                self.download = if self.access == Access::Open {
                    Failed(failure)
                } else {
                    Closed
                };
                // Losing this recipient's bytes says nothing about other
                // recorders. End its lease even if old receipts are replayed.
                for copy in &mut self.copies {
                    if copy.recorder == self.share.recipient
                        && copy.retention == Retention::Retained
                    {
                        copy.retention = Retention::Expired;
                    }
                }
            }
            Event::Cancel(_) if active || matches!(self.download, Waiting | Failed(_)) => {
                self.download = Offered
            }
            Event::Reachable(source, online) => {
                let route = self.route(&source)?;
                route.online = online;
                if online && route.status == SourceStatus::Failed {
                    route.status = SourceStatus::Allowed;
                }
            }
            Event::Progress { .. }
            | Event::Measured { .. }
            | Event::Published(_)
            | Event::Denied(_)
            | Event::Failed(_)
                if !active =>
            {
                return Ok(effects);
            }
            Event::Progress { attempt: id, bytes } if id == attempt && fetching => {
                self.bytes = progress(self.bytes, bytes, blob.size)?;
            }
            Event::Measured {
                attempt: id,
                actual,
            } if id == attempt && fetching => {
                if actual == blob {
                    self.bytes = blob.size;
                    self.download = Publishing;
                    effects.push(Publish { attempt, blob });
                } else {
                    self.download = Failed(Failure::Integrity);
                }
            }
            Event::Published(id) if id == attempt && self.download == Publishing => {
                self.download = Cached
            }
            Event::Failed(id)
                if id == attempt
                    && matches!(self.download, Publishing | Fetching(Source::Local)) =>
            {
                self.download = Failed(Failure::Disk);
                effects.push(Stop {
                    attempt,
                    discard: false,
                });
            }
            Event::Denied(id) | Event::Failed(id) if id == attempt => {
                if let Fetching(source) = self.download.clone()
                    && source != Source::Local
                {
                    self.route(&source)?.status = if matches!(event, Event::Denied(_)) {
                        SourceStatus::Denied
                    } else {
                        SourceStatus::Failed
                    };
                }
            }
            Event::Approve {
                by,
                recorder,
                lease,
            } => {
                if by != self.share.sender {
                    return Err(Error::NotSender);
                }
                if self.access != Access::Open {
                    return Err(Error::Closed);
                }
                let copy = self.replica(recorder)?;
                if copy.can_approve() && lease >= copy.approval_lease()? {
                    let pending = copy.pending.take().filter(|_| lease == copy.lease);
                    copy.route.status = SourceStatus::Allowed;
                    copy.lease = lease;
                    copy.local_policy = None;
                    (copy.retention, copy.refusal) =
                        pending.unwrap_or((Retention::Saving(0), None));
                    if matches!(copy.retention, Retention::Saving(_) | Retention::Retained) {
                        effects.push(Retain {
                            recorder: recorder.into(),
                            share: self.share.clone(),
                            lease,
                        });
                    }
                }
            }
            Event::Storage {
                by,
                share,
                lease,
                report,
            } => {
                if share != &self.share {
                    return Err(Error::WrongEvidence);
                }
                let open = self.access == Access::Open;
                let copy = self.replica(by)?;
                if open && lease == copy.lease {
                    copy.report(report, blob.size)?;
                }
            }
            Event::Revoke(by) if by != self.share.sender => return Err(Error::NotSender),
            Event::Revoke(_) | Event::Expire if self.access == Access::Open => {
                self.readvertised = false;
                let expired = matches!(event, Event::Expire);
                self.access = if expired {
                    Access::Expired
                } else {
                    Access::Revoked
                };
                if self.download != Cached {
                    self.download = Closed;
                }
                for copy in &mut self.copies {
                    copy.pending = None;
                    if matches!(copy.retention, Retention::Saving(_) | Retention::Retained) {
                        copy.retention = if expired {
                            Retention::Expired
                        } else {
                            Retention::Revoked
                        };
                        effects.push(Release {
                            recorder: copy.recorder.clone(),
                            share: self.share.clone(),
                            lease: copy.lease,
                        });
                    }
                }
            }
            _ => {} // Duplicate commands and late callbacks.
        }
        if staged && matches!(self.download, Offered | Failed(Failure::Integrity) | Closed) {
            self.limit_prefix(0);
            effects.insert(
                0,
                Stop {
                    attempt,
                    discard: true,
                },
            );
        }
        if let Fetching(source) = &self.download
            && !self.available(source)
        {
            effects.push(Stop {
                attempt,
                discard: false,
            });
            self.download = Waiting;
        }
        if self.download == Waiting {
            let source = if self.bytes == blob.size {
                Source::Local
            } else {
                let Some(source) = self.reachable().next() else {
                    return Ok(effects);
                };
                source
            };
            self.attempt = attempt.checked_add(1).ok_or(Error::AttemptsExhausted)?;
            self.download = Fetching(source.clone());
            effects.push(Fetch {
                attempt: self.attempt,
                source,
                blob,
                offset: self.bytes,
            });
        }
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    use super::{Effect::*, Source::*, *};
    use hegel::{TestCase, generators as gs};
    use serde_json::json;

    const BLOB: Blob = Blob {
        id: [7; 32],
        size: 24,
    };
    const POLICY: &[&str] = &["r2", "nas"];
    const GET: Event = Event::Download("will");
    const CANCEL: Event = Event::Cancel("will");
    const REVOKE: Event = Event::Revoke("mira");

    fn peer() -> Peer {
        Peer::new("will".into(), "mira".into())
    }

    fn share() -> Share {
        Share {
            chat: "#dev".into(),
            sender: "mira".into(),
            recipient: "will".into(),
            id: "m42".into(),
            blob: BLOB,
        }
    }

    fn offer() -> State {
        State::new(peer(), POLICY)
            .unwrap()
            .offer("mira", share(), "case.zip")
            .unwrap()
    }

    fn card(s: &State) -> &Offer {
        s.get(&share().key()).unwrap()
    }

    fn apply(s: &mut State, event: Event<'_>) -> Vec<Effect> {
        let (next, effects) = s.step(&share().key(), event).unwrap();
        *s = next;
        effects
    }

    fn approve(recorder: &str) -> Event<'_> {
        Event::Approve {
            by: "mira",
            recorder,
            lease: 0,
        }
    }

    fn report<'a>(by: &'a str, share: &'a Share, report: Report) -> Event<'a> {
        Event::Storage {
            by,
            share,
            lease: 0,
            report,
        }
    }

    fn retain(s: &mut State, by: &str) {
        apply(s, approve(by));
        apply(s, report(by, &share(), Report::VerifiedRetention));
        apply(s, Event::Reachable(Recorder(by.into()), true));
    }

    fn restart(s: &State) -> State {
        State::restore(peer(), POLICY, &s.save().unwrap()).unwrap()
    }

    #[test]
    fn validate_participants_policy_and_display_names() {
        let s = offer();
        for name in [
            "",
            ".",
            "..",
            "../case",
            "a\\b",
            "c:foo",
            "a\0b",
            "x\u{202e}gpj",
            "\u{061c}",
            "\u{200f}",
            "\u{2069}",
            &"é".repeat(128),
        ] {
            assert_eq!(s.offer("mira", share(), name), Err(Error::InvalidFilename));
        }
        for bad in [
            Share {
                sender: "eve".into(),
                ..share()
            },
            Share {
                recipient: "eve".into(),
                ..share()
            },
            Share {
                chat: "#other".into(),
                ..share()
            },
        ] {
            assert_eq!(
                s.offer(&bad.sender, bad.clone(), "x"),
                Err(Error::InvalidOffer)
            );
        }
        assert_eq!(s.offer("will", share(), "x"), Err(Error::InvalidOffer));
        assert_eq!(
            State::new(peer(), &["r2", "r2"]),
            Err(Error::InvalidRecorder)
        );
        assert_eq!(
            State::new(peer(), &["mira"])
                .unwrap()
                .offer("mira", share(), "x"),
            Err(Error::InvalidRecorder)
        );
        for event in [
            Event::Cancel("mira"),
            Event::Download("mira"),
            Event::Revoke("will"),
            Event::Approve {
                by: "will",
                recorder: "r2",
                lease: 0,
            },
            approve("eve"),
            report("eve", &share(), Report::VerifiedRetention),
        ] {
            assert!(s.step(&share().key(), event).is_err());
        }
    }

    #[test]
    fn replays_preserve_progress_and_conflicts_do_not_replace_the_card() {
        let mut s = offer();
        apply(&mut s, Event::Reachable(Sender, true));
        apply(&mut s, GET);
        apply(
            &mut s,
            Event::Progress {
                attempt: 1,
                bytes: 8,
            },
        );
        let other = Share {
            sender: "will".into(),
            recipient: "mira".into(),
            ..share()
        };
        s = s.offer("will", other.clone(), "other").unwrap();
        assert_eq!(s.get(&other.key()).unwrap().bytes, 0);
        assert_eq!(card(&s).bytes, 8);
        assert_eq!(s.offer("mira", share(), "case.zip").unwrap(), s);
        assert_eq!(
            s.offer("mira", share(), "renamed"),
            Err(Error::ConflictingOffer)
        );
        let changed = Share {
            blob: Blob { size: 23, ..BLOB },
            ..share()
        };
        assert_eq!(
            s.offer("mira", changed, "case.zip"),
            Err(Error::ConflictingOffer)
        );
        apply(&mut s, REVOKE);
        assert_eq!(s.offer("mira", share(), "case.zip").unwrap(), s);
    }

    #[test]
    fn only_approved_exact_verified_copies_count() {
        let mut s = offer();
        let claim = share();
        let proof = report("r2", &claim, Report::VerifiedRetention);
        assert_eq!(
            apply(&mut s, approve("r2")),
            [Retain {
                recorder: "r2".into(),
                lease: 0,
                share: share()
            }]
        );
        assert!(apply(&mut s, approve("r2")).is_empty());
        for wrong in [
            Share {
                id: "m43".into(),
                ..share()
            },
            Share {
                recipient: "eve".into(),
                ..share()
            },
            Share {
                blob: Blob { size: 23, ..BLOB },
                ..share()
            },
        ] {
            assert_eq!(
                s.step(
                    &claim.key(),
                    report("r2", &wrong, Report::VerifiedRetention)
                ),
                Err(Error::WrongEvidence)
            );
        }
        apply(&mut s, approve("nas"));
        for bytes in [8, 8, 3] {
            apply(&mut s, report("nas", &claim, Report::Progress(bytes)));
        }
        apply(&mut s, report("r2", &claim, Report::Cached));
        apply(&mut s, Event::Reachable(Recorder("r2".into()), true));
        assert!(apply(&mut s, GET).is_empty());
        assert_eq!(card(&s).waiting_for(), Some(WaitingFor::Retention));
        assert!(card(&s).proof("r2").is_none());
        assert!(matches!(apply(&mut s, proof)[..], [Fetch { .. }]));
        assert_eq!(card(&s).proof("r2"), Some(("r2", &claim)));
        assert_eq!(card(&s).sender_retention(), Some(Retention::Retained));
        assert_eq!(card(&s).copies[1].retention, Retention::Saving(8));
    }

    #[test]
    fn switch_sources_at_eight_and_resume_without_counting_twice() {
        let mut s = offer();
        retain(&mut s, "nas");
        assert_eq!(card(&s).sender_retention(), Some(Retention::Unrequested));
        retain(&mut s, "r2");
        apply(&mut s, Event::Reachable(Sender, true));
        apply(&mut s, GET);
        apply(
            &mut s,
            Event::Progress {
                attempt: 1,
                bytes: 8,
            },
        );
        for (event, attempt, by) in [(Event::Failed(1), 1, "r2"), (Event::Denied(2), 2, "nas")] {
            assert_eq!(
                apply(&mut s, event),
                [
                    Stop {
                        attempt,
                        discard: false
                    },
                    Fetch {
                        attempt: attempt + 1,
                        source: Recorder(by.into()),
                        blob: BLOB,
                        offset: 8
                    }
                ]
            );
        }
        apply(&mut s, Event::Failed(3));
        assert_eq!(card(&s).waiting_for(), Some(WaitingFor::SourceFailed));
        s = restart(&s);
        assert!(apply(&mut s, Event::Reachable(Recorder("r2".into()), true)).is_empty());
        assert_eq!(
            apply(&mut s, Event::Reachable(Sender, true)),
            [Fetch {
                attempt: 4,
                source: Sender,
                blob: BLOB,
                offset: 8
            }]
        );
        apply(
            &mut s,
            Event::Progress {
                attempt: 4,
                bytes: 8,
            },
        );
        assert_eq!(card(&s).bytes, 8);
        apply(
            &mut s,
            Event::Measured {
                attempt: 4,
                actual: BLOB,
            },
        );
        apply(&mut s, Event::Published(4));
        apply(&mut s, REVOKE);
        assert_eq!(card(&s).download, Download::Cached);
        assert_eq!(card(&s).access, Access::Revoked);
    }

    #[test]
    fn only_offer_closure_releases_every_live_lease_and_discards_progress() {
        for (end, access) in [(REVOKE, Access::Revoked), (Event::Expire, Access::Expired)] {
            let mut s = offer();
            retain(&mut s, "r2");
            apply(&mut s, approve("nas"));
            apply(&mut s, GET);
            apply(
                &mut s,
                Event::Progress {
                    attempt: 1,
                    bytes: 8,
                },
            );
            let effects = apply(&mut s, end);
            for &by in POLICY {
                assert!(effects.contains(&Release {
                    recorder: by.into(),
                    lease: 0,
                    share: share()
                }));
            }
            assert!(effects.contains(&Stop {
                attempt: 1,
                discard: true
            }));
            s = restart(&s);
            for late in [
                GET,
                REVOKE,
                Event::Expire,
                Event::Reachable(Sender, true),
                report("r2", &share(), Report::VerifiedRetention),
            ] {
                assert!(apply(&mut s, late).is_empty());
            }
            assert_eq!(card(&s).access, access);
            assert_eq!(card(&s).download, Download::Closed);
            assert!(card(&s).proof("r2").is_none());
            assert_eq!(card(&s).bytes, 0);
        }
    }

    #[test]
    fn disk_and_integrity_failures_require_explicit_recovery() {
        let mut s = offer();
        apply(&mut s, Event::Reachable(Sender, true));
        for (attempt, actual) in [
            (
                1,
                Blob {
                    id: [8; 32],
                    ..BLOB
                },
            ),
            (2, Blob { size: 23, ..BLOB }),
            (3, BLOB),
        ] {
            apply(&mut s, GET);
            assert_eq!(
                s.step(&share().key(), Event::Progress { attempt, bytes: 25 }),
                Err(Error::ProgressOutOfBounds)
            );
            apply(&mut s, Event::Progress { attempt, bytes: 24 });
            apply(&mut s, Event::Published(attempt));
            let effects = apply(&mut s, Event::Measured { attempt, actual });
            if actual != BLOB {
                assert_eq!(
                    effects,
                    [Stop {
                        attempt,
                        discard: true
                    }]
                );
                assert_eq!(card(&s).download, Download::Failed(Failure::Integrity));
                assert_eq!(card(&s).bytes, 0);
            } else {
                assert_eq!(
                    effects,
                    [Publish {
                        attempt,
                        blob: BLOB
                    }]
                );
                apply(&mut s, Event::Failed(attempt));
                assert_eq!(card(&s).download, Download::Failed(Failure::Disk));
                assert_eq!(card(&s).bytes, 24);
            }
        }
    }

    #[test]
    fn losing_the_local_cache_does_not_end_an_independent_lease() {
        let mut s = State::new(peer(), &["will", "nas"])
            .unwrap()
            .offer("mira", share(), "case.zip")
            .unwrap();
        retain(&mut s, "nas");
        apply(&mut s, GET);
        apply(
            &mut s,
            Event::Measured {
                attempt: 1,
                actual: BLOB,
            },
        );
        apply(&mut s, Event::Published(1));
        retain(&mut s, "will");
        assert!(apply(&mut s, Event::LocalLoss(Failure::Integrity)).is_empty());
        s = restart(&s);
        assert!(card(&s).proof("will").is_none());
        assert!(card(&s).proof("nas").is_some());
        apply(&mut s, Event::Reachable(Recorder("nas".into()), true));
        assert!(matches!(
            &apply(&mut s, GET)[..],
            [Fetch { source: Recorder(id), offset: 0, .. }] if id == "nas"
        ));
    }

    #[test]
    fn restart_invalidates_readers_and_publishers_not_bytes_or_leases() {
        let mut s = offer();
        retain(&mut s, "r2");
        apply(&mut s, approve("nas"));
        apply(&mut s, report("nas", &share(), Report::Progress(6)));
        apply(&mut s, GET);
        apply(
            &mut s,
            Event::Progress {
                attempt: 1,
                bytes: 8,
            },
        );
        for (attempt, bytes) in [(1, 8), (2, 24)] {
            s = restart(&s);
            assert_eq!(card(&s).download, Download::Waiting);
            assert_eq!(card(&s).bytes, bytes);
            assert_eq!(card(&s).proof("r2"), Some(("r2", &share())));
            assert_eq!(card(&s).copies[1].retention, Retention::Saving(6));
            assert!(apply(&mut s, Event::Published(attempt)).is_empty());
            let (effects, source) = if bytes == BLOB.size {
                (apply(&mut s, Event::Reconcile(bytes)), Local)
            } else {
                (apply(&mut s, Event::Reachable(Sender, true)), Sender)
            };
            assert_eq!(
                effects,
                [Fetch {
                    attempt: attempt + 1,
                    source,
                    blob: BLOB,
                    offset: bytes
                }]
            );
            assert!(
                apply(
                    &mut s,
                    Event::Measured {
                        attempt,
                        actual: BLOB
                    }
                )
                .is_empty()
            );
            apply(
                &mut s,
                Event::Measured {
                    attempt: attempt + 1,
                    actual: BLOB,
                },
            );
        }
        apply(&mut s, Event::Published(3));
        assert_eq!(card(&restart(&s)).download, Download::Cached);
    }

    #[test]
    fn restore_fails_closed_on_impossible_state() {
        let saved = offer().save().unwrap();
        assert!(State::restore(Peer::new("eve".into(), "will".into()), POLICY, &saved).is_err());
        let row = json!(card(&offer()));
        let invalid = |v| State::restore(peer(), POLICY, &serde_json::to_vec(&v).unwrap()).is_err();
        assert!(invalid(json!([row, row])));
        for (field, value) in [
            ("download", json!("UnknownPhase")),
            ("download", json!("Cached")),
            ("bytes", json!(25)),
            ("access", json!("Expired")),
            ("filename", json!("../other")),
        ] {
            let mut bad = row.clone();
            bad[field] = value;
            assert!(invalid(json!([bad])));
        }
        let mut bad = row.clone();
        bad["copies"][0]["retention"] = json!({"Saving": 25});
        assert!(invalid(json!([bad])));
        let mut bad = row;
        bad["copies"][0]["recorder"] = json!("mira");
        assert!(invalid(json!([bad])));
    }

    #[test]
    fn a_policy_receipt_alone_does_not_identify_the_local_reason() {
        let mut s = offer();
        apply(&mut s, approve("r2"));
        apply(
            &mut s,
            report("r2", &share(), Report::RefusedFor(Refusal::Policy)),
        );
        assert_eq!(card(&restart(&s)).copies[0].policy_refusal(), None);

        // An older writer renewed and refused the lease but preserved
        // the unknown detail from an earlier refusal.
        let mut saved = json!([card(&s)]);
        saved[0]["copies"][0]["lease"] = json!(1);
        saved[0]["copies"][0]["local_policy"] = json!([0, "Capacity"]);
        let restored =
            State::restore(peer(), POLICY, &serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(card(&restored).copies[0].policy_refusal(), None);
    }

    #[test]
    fn old_books_keep_extensions_and_policy_even_while_archived() {
        use crate::{Chat, Kind};
        let row = json!({
            "share":{"chat":"#dev","id":"m42","sender":"mira","recipient":"will",
                "blob":{"id":BLOB.id,"size":24,"codec":"future"},"scope":[42]},
            "filename":"case.zip", "sender":{"status":"Allowed","hint":false},
            "copies":[{"recorder":"r2","retention":"Retained","route":{"tag":"x"},"policy":123}],
            "access":"Open", "download":"Waiting", "attempt":1, "bytes":8,
            "extra":{"foo":[1, null, "ok"]}
        });
        let other = peer()
            .with_chats(vec![Chat {
                id: "#else".into(),
                name: "Else".into(),
                kind: Kind::Channel,
            }])
            .unwrap();
        let mut hidden = State::restore(other, &[], &serde_json::to_vec(&[&row]).unwrap()).unwrap();
        assert!(hidden.offers().next().is_none() && hidden.get(&share().key()).is_none());
        assert_eq!(hidden.step(&share().key(), GET), Err(Error::UnknownOffer));
        assert!(hidden.offer("mira", share(), "case.zip").is_err());
        hidden = hidden
            .offer(
                "mira",
                Share {
                    chat: "#else".into(),
                    ..share()
                },
                "else",
            )
            .unwrap();
        let mut restored = State::restore(peer(), &["new"], &hidden.save().unwrap()).unwrap();
        assert_eq!(card(&restored).bytes, 8);
        assert!(card(&restored).proof("r2").is_some());
        assert!(restored.step(&share().key(), approve("new")).is_err());
        let other = Share {
            id: "next".into(),
            ..share()
        };
        restored = restored.offer("mira", other.clone(), "new").unwrap();
        assert_eq!(
            restored.get(&other.key()).unwrap().copies[0].recorder,
            "new"
        );
        apply(&mut restored, Event::Reachable(Recorder("r2".into()), true));
        let saved: Value = serde_json::from_slice(&restored.save().unwrap()).unwrap();
        let kept = saved
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["share"]["chat"] == "#dev" && r["share"]["id"] == "m42")
            .unwrap();
        for ptr in [
            "/extra",
            "/share/scope",
            "/share/blob/codec",
            "/sender/hint",
            "/copies/0/policy",
            "/copies/0/route/tag",
        ] {
            assert_eq!(row.pointer(ptr), kept.pointer(ptr));
        }
    }

    #[test]
    fn byte_counts_are_safe_for_dart() {
        let admit = |size| {
            State::new(peer(), &[]).unwrap().offer(
                "mira",
                Share {
                    blob: Blob { size, ..BLOB },
                    ..share()
                },
                "file",
            )
        };
        assert!(admit(MAX_BYTES).is_ok());
        assert_eq!(admit(MAX_BYTES + 1), Err(Error::TooLarge));
    }

    #[hegel::test]
    fn retention_ordering_requires_approval_and_keeps_early_evidence(tc: TestCase) {
        let mut s = offer();
        let claim = share();
        let mut approved = false;
        let mut verified = false;
        let mut requests = 0;
        for event in tc.draw(gs::permutations(&[
            approve("r2"),
            approve("r2"),
            report("r2", &claim, Report::Progress(8)),
            report("r2", &claim, Report::Cached),
            report("r2", &claim, Report::VerifiedRetention),
        ])) {
            match event {
                Event::Approve { .. } => approved = true,
                Event::Storage {
                    report: Report::VerifiedRetention,
                    ..
                } => verified = true,
                _ => {}
            }
            requests += apply(&mut s, event).len();
            s = restart(&s);
            assert_eq!(card(&s).proof("r2").is_some(), approved && verified);
            if !approved {
                assert_eq!(card(&s).sender_retention(), Some(Retention::Unrequested));
            }
        }
        assert_eq!(requests, 1);
        let (end, expected) = tc.draw(gs::sampled_from(&[
            (Report::Expired, Retention::Expired),
            (Report::Revoked, Retention::Revoked),
            (Report::Refused, Retention::Refused),
        ]));
        apply(&mut s, approve("nas"));
        if expected != Retention::Refused && tc.draw(gs::booleans()) {
            apply(&mut s, report("nas", &claim, Report::VerifiedRetention));
        }
        apply(&mut s, report("nas", &claim, end));
        for replay in tc.draw(gs::permutations(&[
            approve("nas"),
            report("nas", &claim, Report::VerifiedRetention),
            report("nas", &claim, Report::Cached),
            report("nas", &claim, end),
        ])) {
            assert!(apply(&mut s, replay).is_empty());
            assert_eq!(card(&s).copies[1].retention, expected);
            assert_eq!(card(&s).sender_retention(), Some(Retention::Retained));
        }
    }

    #[hegel::test]
    fn denial_requires_both_new_evidence_and_explicit_retry(tc: TestCase) {
        let mut s = offer();
        let bytes = tc.draw(gs::integers::<u64>().max_value(BLOB.size - 1));
        apply(&mut s, Event::Reachable(Sender, true));
        apply(&mut s, GET);
        apply(&mut s, Event::Progress { attempt: 1, bytes });
        apply(&mut s, Event::Denied(1));
        let mut fresh = false;
        for action in tc.draw(gs::permutations(&[
            "restart", "offer", "online", "offline", "offer", "online",
        ])) {
            if !fresh {
                assert!(apply(&mut s, GET).is_empty());
            }
            match action {
                "restart" => s = restart(&s),
                "offer" => {
                    s = s.offer("mira", share(), "case.zip").unwrap();
                    fresh = true;
                }
                _ => {
                    assert!(apply(&mut s, Event::Reachable(Sender, action == "online")).is_empty())
                }
            }
            assert_eq!(card(&s).retryable(), fresh);
            assert_eq!(card(&s).waiting_for(), Some(WaitingFor::SourceDenied));
            assert_eq!(card(&s).bytes, bytes);
        }
        assert!(apply(&mut s, Event::Reachable(Sender, true)).is_empty());
        assert_eq!(
            apply(&mut s, GET),
            [Fetch {
                attempt: 2,
                source: Sender,
                blob: BLOB,
                offset: bytes
            }]
        );
        apply(&mut s, Event::Denied(2));
        assert!(!card(&s).retryable());
        let mut s = s.offer("mira", share(), "case.zip").unwrap();
        apply(&mut s, tc.draw(gs::sampled_from(&[REVOKE, Event::Expire])));
        let mut s = restart(&s).offer("mira", share(), "case.zip").unwrap();
        assert!(!card(&s).retryable());
        assert!(apply(&mut s, GET).is_empty());
        assert_eq!(card(&s).download, Download::Closed);
    }

    #[test]
    fn a_terminal_report_before_consent_retires_only_the_old_lease() {
        let claim = share();
        let mut legacy = json!([card(&offer())]);
        let copy = &mut legacy[0]["copies"][0];
        copy.as_object_mut().unwrap().remove("lease");
        copy["pending"] = json!(["Revoked", null]);
        copy["hint"] = json!({"future": ["value"]});
        let mut s = State::restore(peer(), POLICY, &serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(card(&s).sender_retention(), Some(Retention::Unrequested));
        let lease = card(&s).copies[0].approval_lease().unwrap();
        assert_eq!(lease, 1);
        assert_eq!(
            apply(
                &mut s,
                Event::Approve {
                    by: "mira",
                    recorder: "r2",
                    lease
                }
            ),
            [Retain {
                recorder: "r2".into(),
                share: claim.clone(),
                lease
            }]
        );
        s = restart(&s);
        let saved: Value = serde_json::from_slice(&s.save().unwrap()).unwrap();
        assert_eq!(
            saved[0]["copies"][0]["hint"],
            legacy[0]["copies"][0]["hint"]
        );
        for stale in [Report::VerifiedRetention, Report::Revoked, Report::Refused] {
            apply(&mut s, report("r2", &claim, stale));
            assert_eq!(card(&s).sender_retention(), Some(Retention::Saving(0)));
        }
        apply(
            &mut s,
            Event::Storage {
                by: "r2",
                share: &claim,
                lease,
                report: Report::VerifiedRetention,
            },
        );
        assert!(card(&s).proof("r2").is_some());
    }

    #[hegel::test]
    fn any_verified_prefix_can_finish_after_failures_and_restart(tc: TestCase) {
        let mut s = offer();
        retain(&mut s, "nas");
        apply(&mut s, Event::Reachable(Sender, true));
        apply(&mut s, GET);
        let prefix = tc.draw(gs::integers::<u64>().max_value(23));
        apply(
            &mut s,
            Event::Progress {
                attempt: 1,
                bytes: prefix,
            },
        );
        apply(&mut s, Event::Failed(1));
        apply(&mut s, Event::Failed(2));
        assert!(card(&s).retryable());
        assert_eq!(
            apply(&mut s, GET),
            [Fetch {
                attempt: 3,
                source: Sender,
                blob: BLOB,
                offset: prefix
            }]
        );
        apply(&mut s, Event::Failed(3));
        assert_eq!(
            card(&s).download,
            Download::Fetching(Recorder("nas".into()))
        );
        s = restart(&s);
        let stable = tc.draw(gs::integers::<u64>().max_value(30));
        assert!(apply(&mut s, Event::Reconcile(stable)).is_empty());
        assert_eq!(
            apply(&mut s, Event::Reachable(Sender, true)),
            [Fetch {
                attempt: 5,
                source: Sender,
                blob: BLOB,
                offset: prefix.min(stable)
            }]
        );
        apply(
            &mut s,
            Event::Measured {
                attempt: 5,
                actual: BLOB,
            },
        );
        apply(&mut s, Event::Reachable(Sender, false));
        let mut attempt = 5;
        for restore in tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(6)) {
            apply(&mut s, Event::Failed(attempt));
            assert!(card(&s).retryable());
            let event = if restore {
                s = restart(&s);
                Event::Reconcile(BLOB.size)
            } else {
                GET
            };
            attempt += 1;
            assert_eq!(
                apply(&mut s, event),
                [Fetch {
                    attempt,
                    source: Local,
                    blob: BLOB,
                    offset: BLOB.size
                }]
            );
            assert_eq!(
                apply(
                    &mut s,
                    Event::Measured {
                        attempt,
                        actual: BLOB
                    }
                ),
                [Publish {
                    attempt,
                    blob: BLOB
                }]
            );
        }
        apply(&mut s, Event::Published(attempt));
        assert_eq!(card(&restart(&s)).download, Download::Cached);
    }

    #[hegel::test]
    fn one_reader_one_prefix_and_no_publication_without_measurement(tc: TestCase) {
        use Download::*;
        let claim = share();
        let mut s = offer();
        retain(&mut s, "r2");
        apply(&mut s, Event::Reachable(Sender, true));
        apply(&mut s, GET);
        let mut requested = true;
        for i in 0..40 {
            let old = card(&s).clone();
            let by = tc.draw(gs::sampled_from(POLICY));
            let source = tc.draw(gs::sampled_from(&[Sender, Recorder(by.into())]));
            let attempt = tc.draw(gs::sampled_from(&[
                old.attempt,
                old.attempt,
                old.attempt.saturating_sub(1),
            ]));
            let bytes = tc.draw(gs::integers::<u64>().max_value(24));
            let storage = tc.draw(gs::sampled_from(&[
                Report::Progress(bytes),
                Report::Cached,
                Report::VerifiedRetention,
                Report::Refused,
                Report::Revoked,
                Report::Expired,
            ]));
            let mut alphabet = vec![
                GET,
                CANCEL,
                Event::Reachable(source.clone(), true),
                Event::Reachable(source, false),
                Event::Progress { attempt, bytes },
                Event::Measured {
                    attempt,
                    actual: BLOB,
                },
                Event::Measured {
                    attempt,
                    actual: Blob {
                        id: [0; 32],
                        ..BLOB
                    },
                },
                Event::Published(attempt),
                Event::Failed(attempt),
                Event::Denied(attempt),
                approve(by),
                report(by, &claim, storage),
            ];
            if i >= 30 {
                alphabet.extend([REVOKE, Event::Expire]);
            }
            let event = tc.draw(gs::sampled_from(alphabet));
            let (next, effects) = match s.step(&claim.key(), event.clone()) {
                Err(Error::Closed) => {
                    assert!(matches!(event, Event::Approve { .. }) && old.access != Access::Open);
                    continue;
                }
                result => result.unwrap(),
            };
            let now = card(&next);
            let reader = matches!(old.download, Fetching(_));
            let current = reader && attempt == old.attempt;
            let mut prefix = old.bytes;
            match event {
                Event::Download(_) if old.access == Access::Open && old.download != Cached => {
                    requested = true
                }
                Event::Progress { .. } if current => prefix = prefix.max(bytes),
                Event::Measured { actual, .. } if current => {
                    prefix = if actual == BLOB { BLOB.size } else { 0 };
                    requested = actual == BLOB;
                }
                Event::Cancel(_) | Event::Revoke(_) | Event::Expire if old.download != Cached => {
                    prefix = 0;
                    requested = false;
                }
                Event::Failed(id) if old.download == Fetching(Local) && id == old.attempt => {
                    requested = false
                }
                Event::Failed(id) | Event::Published(id)
                    if old.download == Publishing && id == old.attempt =>
                {
                    requested = false
                }
                _ => {}
            }
            let mut live = reader || old.download == Publishing;
            let mut last = old.attempt;
            for effect in effects {
                match effect {
                    Stop { attempt, discard } => {
                        assert_eq!(attempt, last);
                        assert!(!discard || prefix == 0);
                        live = false;
                    }
                    Fetch {
                        attempt,
                        source,
                        offset,
                        blob,
                    } => {
                        assert!(!live && attempt > last && now.available(&source));
                        assert_eq!((offset, blob), (prefix, BLOB));
                        assert_eq!(now.download, Fetching(source));
                        last = attempt;
                        live = true;
                    }
                    Publish { attempt, blob } => {
                        assert!(current && matches!(event, Event::Measured { actual: BLOB, .. }));
                        assert_eq!((attempt, blob), (last, BLOB));
                    }
                    Retain { .. } => assert!(matches!(event, Event::Approve { .. })),
                    Release { .. } => assert!(matches!(event, Event::Revoke(_) | Event::Expire)),
                }
            }
            if old.download == Publishing && matches!(event, Event::Published(id) if id == last) {
                live = false;
                assert_eq!(now.download, Cached);
            } else {
                assert_eq!(now.download == Cached, old.download == Cached);
            }
            assert_eq!((now.bytes, now.attempt), (prefix, last));
            assert_eq!(requested, live || now.download == Waiting);
            assert_eq!(live, matches!(now.download, Fetching(_) | Publishing));
            if let Fetching(source) = &now.download {
                assert!(now.available(source));
            }
            if now.download == Waiting {
                assert!(now.reachable().next().is_none());
            }
            let recovered = restart(&next);
            let after = card(&recovered);
            assert_eq!(
                (after.bytes, after.attempt, after.access),
                (prefix, last, now.access)
            );
            assert_eq!(after.sender_retention(), now.sender_retention());
            assert_eq!(
                after.download,
                if live { Waiting } else { now.download.clone() }
            );
            s = next;
        }
    }
}
