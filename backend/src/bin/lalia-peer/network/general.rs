//! Encrypted network-wide conversation. Local journal compaction preserves
//! the wrapped packets verbatim, including when performed by the offline CLI.
use super::{
    Ack, BTreeMap, BTreeSet, Connection, Directory, EndpointId, Feed, History, Id, Path, Result,
    SigningKey, history, invalid, io, local_author, now,
    seal::{Binding, Direction, Epochs, Key, Object, Sealed},
};
use lalia::{
    network_seal::frame::{ARCHIVED, POST, RECEIPT, STREAM, record, stored},
    network_sync::{ChatKeys, ChatPacket},
};
use lalia_core::{
    Envelope,
    history::channel::{General, NativeChannels},
};
use std::{fs, path::PathBuf, sync::Arc};
use zeroize::Zeroizing;

#[path = "archive.rs"]
pub(super) mod archive;
#[path = "calendar.rs"]
mod calendar;
#[path = "general/channels.rs"]
mod channels;
#[path = "discord.rs"]
mod discord;
#[cfg(feature = "storage-trial")]
pub(super) use discord::trial::run as storage_trial;
pub(super) use discord::{DiscordView, discord_error_kind};
#[cfg(any(test, feature = "storage-trial"))]
#[path = "general/import.rs"]
mod import;
#[path = "note.rs"]
mod note;
#[path = "reactions.rs"]
mod reactions;
#[path = "share.rs"]
mod share;
pub(super) use calendar::Calendar;
pub(super) use note::{Draft, Notes, Token};

pub(super) const DISPLAY: &str = "network.general.display";
pub(super) const UNAVAILABLE: &str =
    "Could not open General. Check this device’s saved network keys and history.";

#[derive(PartialEq)]
enum Recovery {
    Clean,
    Partial,
    // Only a single identified hole can be repaired by a checkpoint.
    Damaged(Option<Id>),
}

pub(super) struct Chat {
    pub channel: General,
    local: EndpointId,
    pub(super) channel_displays: history::ChannelDisplays,
    pub feed: Feed,
    pub sent: BTreeSet<Id>,
    reactions: Option<reactions::Projection>,
    discord: Option<discord::Projection>,
    // Index the wrapped journal instead of retaining a second working
    // copy of every ciphertext and unwrapped content key.
    records: BTreeMap<Id, Location>,
    proofs: share::Proofs,
    own: BTreeSet<Id>,
    archive: Key,
    epochs: Epochs,
    genesis: Id,
    checkpoint: PathBuf,
    position: Option<(u64, Id)>,
    recovery: Recovery,
}

pub(super) fn create(dir: &Path, device: &SigningKey) -> io::Result<()> {
    let path = dir.join(STREAM);
    crate::publish(
        &path,
        super::stage(&path, device.verifying_key().as_bytes())?,
    )
}

fn save(path: &Path, record: &[u8]) -> io::Result<()> {
    super::stage(path, record)?.persist(path)?;
    #[cfg(unix)]
    fs::File::open(crate::parent_dir(path))?.sync_all()?;
    Ok(())
}

enum Origin<'a> {
    Local(&'a SigningKey),
    Note(&'a SigningKey, &'a Draft, Option<&'a note::LocalCopy>),
    Remote(Sealed, Option<Arc<[u8]>>),
    #[cfg(test)]
    History(Sealed, Arc<[u8]>),
}

struct Location {
    index: usize,
    evidence: Evidence,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Evidence {
    Bare,
    // The signed post is readable, but even a verified grant with the
    // referenced ID would not authenticate this particular deposit.
    Quarantined,
    // Older signed deposits bind a control set but carry no frontier
    // proving which decisions that set contains.
    ExactView(Id),
    Grant(Id),
}

impl From<Binding> for Evidence {
    fn from(binding: Binding) -> Self {
        binding
            .grant
            .map_or(Self::ExactView(binding.controls), Self::Grant)
    }
}

fn indexed<'a>(
    history: &'a History,
    records: &BTreeMap<Id, Location>,
    id: &Id,
) -> io::Result<&'a [u8]> {
    let bytes = records
        .get(id)
        .and_then(|loc| history.extensions.get(loc.index))
        .ok_or_else(|| invalid("missing sealed post"))?;
    if stored(bytes)?.id != *id {
        return Err(invalid("wrong archived event"));
    }
    Ok(bytes)
}

impl Chat {
    pub fn open(
        dir: &Path,
        directory: &Directory,
        history: &mut History,
        key: &SigningKey,
    ) -> io::Result<Self> {
        let mut chat = Self::replay(dir, directory, history)?;
        if directory.active(history.local) {
            if history.log.failure().is_none() {
                chat.recover_writer(directory, history, key)?;
            }
            chat.channel.recheck(&directory.roster).map_err(invalid)?;
        }
        chat.sent.retain(|id| chat.own.contains(id));
        Ok(chat)
    }

    /// A review cannot change the local writer's checkpoint. Its only
    /// possible extra record belongs to the reviewer, never the subject.
    pub fn review(dir: &Path, directory: &Directory, history: &History) -> io::Result<General> {
        let chat = Self::replay(dir, directory, history)?;
        // Never approve a removal against a silently shortened history.
        if matches!(chat.recovery, Recovery::Damaged(_)) {
            return Err(invalid("incomplete General history"));
        }
        let mut channel = chat.channel;
        channel.recheck(&directory.roster).map_err(invalid)?;
        Ok(channel)
    }

    pub fn recovery_warning(&self) -> Option<String> {
        let mut warnings = Vec::new();
        match self.recovery {
            Recovery::Clean => {}
            Recovery::Partial => warnings.push(
                "Some saved General history could not be verified. Missing messages may return when a peer reconnects.".into(),
            ),
            Recovery::Damaged(_) => warnings.push(
                "Sending in General is paused because saved posts are damaged. Sync with another peer and restart. If that fails, request a new invitation with a fresh profile.".into(),
            ),
        }
        if self.proofs.unresolved() {
            warnings.push(
                "Some General messages are saved here but cannot be delivered or forwarded because sender grants are missing or could not be verified. Sync with a peer that has them or restore them from backup.".into(),
            );
        }
        if self.missing_keys() != 0 {
            warnings.push("Some earlier messages are locked. Connect another device on this account or use your recovery code to unlock them.".into());
        }
        if let Some(device) = self.proofs.regressed.first() {
            warnings.push(format!(
                "General device {} used an older membership list. Affected messages are saved here but will not be forwarded.",
                hex::encode(device)
            ));
        }
        (!warnings.is_empty()).then(|| warnings.join(" "))
    }

    pub fn adopt(&mut self, dir: &Path, directory: &Directory, history: &History) {
        self.proofs.adopt(dir, directory, history.local);
        if directory.active(history.local) {
            self.proofs.retry(&directory.roster, |id| {
                let saved = stored(indexed(history, &self.records, &id)?)?;
                Ok(saved.open(self.genesis, &self.archive)?.0)
            });
        }
    }

    fn replay(dir: &Path, directory: &Directory, history: &History) -> io::Result<Self> {
        let mut chat = Self {
            channel: General::open(&directory.roster).map_err(invalid)?,
            local: history.local,
            channel_displays: history::ChannelDisplays::default(),
            feed: Feed::default(),
            reactions: None,
            discord: None,
            sent: BTreeSet::new(),
            records: BTreeMap::new(),
            proofs: share::Proofs::new(dir),
            own: BTreeSet::new(),
            archive: Key::load(dir)?,
            epochs: Epochs::default(),
            genesis: directory.genesis(),
            checkpoint: dir.join(STREAM),
            position: None,
            recovery: Recovery::Clean,
        };
        // Authenticate the local audience slot on first verification,
        // including when the journal populates the cache before any link.
        chat.adopt(dir, directory, history);
        let mut replay = |index, bytes: &[u8]| -> io::Result<()> {
            match bytes {
                [POST | ARCHIVED, ..] => {
                    let saved = stored(bytes)?;
                    let id = saved.id;
                    let (object, inner) = saved.open(chat.genesis, &chat.archive)?;
                    let post = chat
                        .channel
                        .restore(&inner, saved.received)
                        .map_err(invalid)?;
                    if post.id() != id {
                        return Err(invalid("wrong archived event"));
                    }
                    let binding = object.verify(post.device(), post.signing_key())?;
                    let evidence = chat.proofs.restore(
                        &directory.roster,
                        binding,
                        &object,
                        post.sequence(),
                    )?;
                    let location = Location { index, evidence };
                    if post.fresh() {
                        if local_author(directory, history.local, &post.device()) {
                            chat.own.insert(id);
                            chat.position = chat.position.max(Some((post.sequence(), id)));
                        }
                        post.install();
                        chat.records.insert(id, location);
                        chat.feed.publish(id);
                    } else if saved.archive.is_some()
                        && indexed(history, &chat.records, &id)?.first() == Some(&POST)
                    {
                        chat.records.insert(id, location);
                    }
                }
                [RECEIPT, bytes @ ..] => {
                    let id: Id = bytes.try_into().map_err(invalid)?;
                    chat.sent.insert(id);
                }
                _ => {}
            }
            Ok(())
        };
        let mut damaged = BTreeSet::new();
        for (index, bytes) in history.extensions.iter().enumerate() {
            if let Err(error) = replay(index, bytes) {
                if error.kind() != io::ErrorKind::InvalidData {
                    return Err(error);
                }
                // Keep the original bytes through compaction. Only verified
                // copies enter the index, so a later copy can fill the gap.
                eprintln!("Could not verify saved General record {index}: {error}");
                if matches!(bytes.as_slice(), [POST | ARCHIVED, ..]) {
                    damaged.insert(stored(bytes).ok().map(|s| s.id));
                } else if chat.recovery == Recovery::Clean {
                    chat.recovery = Recovery::Partial;
                }
            }
        }
        // The damaged copy is never evidence. Only a separate, fully
        // verified copy can satisfy its event ID on replay.
        damaged.retain(|id| id.is_none_or(|id| !chat.records.contains_key(&id)));
        if let Some(id) = damaged.pop_first() {
            chat.recovery = Recovery::Damaged(id.filter(|_| damaged.is_empty()));
        }
        Ok(chat)
    }

    // General retains full encrypted objects. Save the latest one before
    // journal append so a crash can recover even an unsent original.
    fn recover_writer(
        &mut self,
        directory: &Directory,
        history: &mut History,
        key: &SigningKey,
    ) -> io::Result<()> {
        let saved = match fs::read(&self.checkpoint) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        // Even a valid checkpoint above the last verified position may
        // come from a backup preceding a second damaged send. Neither
        // that checkpoint nor an unused-key marker proves freshness.
        // Require a verified replacement for *every* damaged post.
        if let Recovery::Damaged(hole) = self.recovery
            && (hole.is_none()
                || saved
                    .as_deref()
                    .and_then(|bytes| stored(bytes).ok())
                    .map(|s| s.id)
                    != hole)
        {
            self.position = None;
            return Ok(());
        }
        if let Some(record) = &saved {
            if record == key.verifying_key().as_bytes() {
                self.position.get_or_insert((0, [0; 32]));
            } else if let Ok(saved) = stored(record)
                && let Ok((object, inner)) = saved.open(self.genesis, &self.archive)
                && let Ok(post) = self.channel.restore(&inner, saved.received)
                && post.id() == saved.id
                && let Ok(binding) = object.verify(post.device(), post.signing_key())
                && local_author(directory, history.local, &post.device())
            {
                let id = saved.id;
                let evidence =
                    self.proofs
                        .restore(&directory.roster, binding, &object, post.sequence())?;
                if post.fresh() {
                    let index = history.append_extension(record.clone())?;
                    if let Recovery::Damaged(_) = self.recovery {
                        self.recovery = Recovery::Clean;
                    }
                    self.position = self.position.max(Some((post.sequence(), id)));
                    self.own.insert(id);
                    post.install();
                    self.records.insert(id, Location { index, evidence });
                    self.feed.publish(id);
                } else if object.archived() {
                    let old = stored(indexed(history, &self.records, &id)?)?;
                    if old.archive.is_none() {
                        let upgraded = self::record(&object, old.received, &self.archive)?;
                        self.records.insert(
                            id,
                            Location {
                                index: history.append_extension(upgraded)?,
                                evidence,
                            },
                        );
                    }
                }
            }
        }
        // A skipped post could be our own latest send. Neither a surviving
        // prefix nor an older copy from a peer can replace the checkpoint.
        if matches!(self.recovery, Recovery::Damaged(_)) {
            self.position = None;
        } else if let Some((1.., id)) = self.position {
            let latest = indexed(history, &self.records, &id)?;
            if saved.as_deref() != Some(latest) {
                save(&self.checkpoint, latest)?;
            }
        }
        Ok(())
    }

    pub fn submit(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        message: Envelope,
    ) -> Result<()> {
        if message.reply.is_some() {
            if message.chat != lalia_core::GENERAL_CHAT {
                return Err("Replies are only available in General.".into());
            }
            if !directory.roster.general_replies() {
                return Err("Replies are not enabled in this network.".into());
            }
        }
        self.submit_body(history, directory, key, message, None)
    }

    pub(super) fn can_reply(&self, directory: &Directory) -> bool {
        self.position.is_some() && directory.roster.general_replies()
    }

    pub(super) fn can_offer(&self, directory: &Directory) -> bool {
        self.position.is_some() && directory.roster.general_files()
    }

    pub(super) fn file_target(&self, directory: &Directory, chat: &str) -> bool {
        chat == lalia_core::GENERAL_CHAT
            || history::channel::native_scope(chat)
                .is_some_and(|scope| self.check_channel_delivery(directory, &scope).is_ok())
    }

    pub(super) fn can_watch(&self, directory: &Directory) -> bool {
        self.can_offer(directory) && directory.roster.general_watch()
    }

    pub(super) fn submit_body(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        mut message: Envelope,
        file: Option<history::channel::FileObject>,
    ) -> Result<()> {
        if self.position.is_none() {
            return Err(super::PAUSED.into());
        }
        if let Some(scope) = history::channel::native_scope(&message.chat) {
            self.check_channel_delivery(directory, &scope)?;
        }
        let grant = directory
            .local_grant(history.local)
            .ok_or("No permission to post")?;
        let received = now();
        message.ts = Some(received);
        let body = match file {
            Some(blob) if directory.roster.general_files() => {
                self.channel
                    .compose_file(&directory.roster, &grant, key, &message, blob)
            }
            Some(_) => return Err("Files are not enabled in this network.".into()),
            None => self
                .channel
                .compose(&directory.roster, &grant, key, &message),
        };
        let inner = Zeroizing::new(body.map_err(|_| {
            if message.chat == lalia_core::GENERAL_CHAT {
                "Cannot send to General. Check your message or start a new draft."
            } else {
                "Cannot send to this channel. Check the channel and your message."
            }
        })?);
        self.commit_local(history, directory, key, &inner, received)
    }

    fn commit_local(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        inner: &[u8],
        received: i64,
    ) -> Result<()> {
        match self.accept(history, directory, inner, Origin::Local(key), received)? {
            (Ack::Accepted { .. }, changed) => {
                // An exact local retry (including create_channel) has no
                // new feed position. Revisit deferred sends on live links.
                if !changed {
                    self.feed.refresh();
                }
                Ok(())
            }
            (Ack::Deferred { reason } | Ack::Rejected { reason }, _) => Err(reason.into()),
        }
    }

    pub(super) fn file_allowed(&self, directory: &Directory, event: &Id) -> bool {
        directory.roster.general_files()
            && self.channel.offers(&directory.roster, event)
            && self.evidence(directory, event).is_some()
    }

    fn archived(&self, id: &Id) -> bool {
        match self.records.get(id).map(|loc| loc.evidence) {
            Some(Evidence::Grant(id)) => self.proofs.contains(&id),
            Some(Evidence::ExactView(_)) => true,
            _ => false,
        }
    }

    pub fn wants(&self, id: &Id, archived: bool) -> bool {
        // A different deposit cannot replace a conflicting signed one.
        !self.channel.contains(id)
            || (archived
                && self.can_receive_epochs()
                && !self.archived(id)
                && !matches!(
                    self.records.get(id).map(|loc| loc.evidence),
                    Some(Evidence::Quarantined)
                ))
    }

    /// After a lost receipt or archive restore both sides can already
    /// have the post. Ask for the body back once: an inventory ID alone
    /// is not delivery evidence. Keep withheld deposits on the ordinary
    /// repair path; only a verified copy can settle a pending send.
    pub(super) fn awaiting_echo(&self, directory: &Directory, id: &Id) -> bool {
        self.unsent(id) && self.evidence(directory, id).is_some()
    }

    fn evidence(&self, directory: &Directory, id: &Id) -> Option<Evidence> {
        let evidence = self.records.get(id)?.evidence;
        match evidence {
            Evidence::Quarantined => return None,
            Evidence::ExactView(tip) if tip != directory.roster.tip() => return None,
            Evidence::Bare | Evidence::ExactView(_) => {}
            Evidence::Grant(grant)
                if !self.proofs.included_in(
                    &grant,
                    self.channel.sequence(id)?,
                    &directory.roster,
                ) =>
            {
                return None;
            }
            Evidence::Grant(_) => {}
        }
        Some(evidence)
    }

    pub fn page(
        &self,
        directory: &Directory,
        after: u64,
        mut through: u64,
    ) -> Vec<(u64, Id, bool)> {
        loop {
            let page = self.feed.page(after, through);
            let Some(&(last, _)) = page.last() else {
                return vec![];
            };
            let offered: Vec<_> = page
                .into_iter()
                .filter(|(_, id)| self.channel.offers(&directory.roster, id))
                .filter_map(|(n, id)| {
                    let evidence = self.evidence(directory, &id)?;
                    Some((n, id, !matches!(evidence, Evidence::Bare)))
                })
                .collect();
            if !offered.is_empty() {
                return offered;
            }
            through = last - 1;
        }
    }

    pub fn can_receive_epochs(&self) -> bool {
        self.proofs.recipient().is_some()
    }

    pub(super) fn missing_keys(&self) -> usize {
        self.proofs.missing_keys()
    }

    fn gaps<'a>(
        &'a self,
        rows: &'a [history::channel::Row],
        mut witnesses: impl Iterator<Item = Id> + 'a,
        mut repairs: impl Iterator<Item = Id> + 'a,
        mut creations: impl Iterator<Item = Id> + 'a,
    ) -> impl Iterator<Item = Id> + 'a {
        // A reply to an old post normally observes a much newer head.
        // Request its parent directly, without waiting for the intervening
        // stream or repeatedly spending the lookup page on the same ID.
        let mut parents = rows.iter().rev().filter_map(|row| {
            let parent = row.message.as_ref()?.1.reply.as_ref()?;
            let mut id = [0; 32];
            hex::decode_to_slice(parent, &mut id).ok()?;
            (!self.channel.contains(&id)).then_some(id)
        });
        let mut positions = rows
            .iter()
            .rev()
            .filter(|row| row.slot.state == history::SlotState::Missing)
            .map(|row| row.slot.key.event());
        // Give each source a turn even when another has pages of misses.
        // The feed coalesces IDs across all sources, including a creation
        // that is also an immediate predecessor.
        std::iter::from_fn(move || {
            let round = [
                witnesses.next(),
                repairs.next(),
                parents.next(),
                positions.next(),
                creations.next(),
            ];
            round.iter().any(Option::is_some).then_some(round)
        })
        .flatten()
        .flatten()
    }

    pub(super) fn seek(&self, directory: &Directory, time: i64, rows: &[history::channel::Row]) {
        let native = self.native_channels(directory).unwrap_or_default();
        self.seek_with_channels(directory, time, rows, &native);
    }

    pub(super) fn seek_with_channels(
        &self,
        directory: &Directory,
        time: i64,
        rows: &[history::channel::Row],
        native: &NativeChannels,
    ) {
        let repairs = self
            .can_receive_epochs()
            .then_some(&self.proofs.missing)
            .into_iter()
            .flat_map(|missing| missing.values().copied());
        let witnesses = self
            .channel
            .history()
            .missing_witnesses_at(&directory.roster, time);
        self.feed
            .seek_chat(self.gaps(rows, witnesses, repairs, native.missing_at(time)));
    }

    pub fn read(
        &mut self,
        history: &History,
        directory: &Directory,
        connection: &Connection,
        id: Id,
        keys: ChatKeys,
    ) -> io::Result<Option<ChatPacket>> {
        if !self.channel.offers(&directory.roster, &id) {
            return Ok(None);
        }
        let key = Key::link(connection, self.genesis, history.local, Direction::Send)?;
        self.release(history, directory, connection.remote_id(), id, &key, keys)
    }

    fn release(
        &mut self,
        history: &History,
        directory: &Directory,
        endpoint: iroh::EndpointId,
        id: Id,
        link: &Key,
        keys: impl Into<ChatKeys>,
    ) -> io::Result<Option<ChatPacket>> {
        let Some(reader) = directory
            .local_grant(endpoint)
            .filter(|grant| directory.roster.permits_general(grant))
        else {
            return Ok(None);
        };
        let Some(evidence) = self.evidence(directory, &id) else {
            return Ok(None);
        };
        let manifest = if let Evidence::Grant(grant) = evidence {
            match self.proofs.bytes(&grant) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    eprintln!(
                        "Could not read General epoch {}: {error}",
                        hex::encode(grant)
                    );
                    // The post being sent may exist only here. Prefer a
                    // post from this epoch another peer already accepted.
                    let uses_grant = |event: &Id| {
                        self.records.get(event).is_some_and(
                            |location| matches!(location.evidence, Evidence::Grant(g) if g == grant),
                        )
                    };
                    let lookup = if self.unsent(&id) {
                        self.sent.iter().copied().find(uses_grant).unwrap_or(id)
                    } else {
                        id
                    };
                    self.proofs.missing.insert(grant, lookup);
                    if let Some((_, latest)) = self.position
                        && uses_grant(&latest)
                    {
                        self.epochs = Epochs::default();
                    }
                    // A live peer may already have offered this post and
                    // cached our receipt for the grant. Fetch it directly.
                    self.seek(directory, now(), &self.channel.rows().unwrap_or_default());
                    return Ok(None);
                }
            }
        } else {
            None
        };
        let saved = stored(indexed(history, &self.records, &id)?)?;
        let (object, _) = saved.open(self.genesis, &self.archive)?;
        // Only a verified, intact grant can qualify for compatibility
        // delivery. Decide per post: older grants on this same link can
        // still use HPKE even after the roster acquires a new control.
        let keys = keys.into();
        let hpke = match manifest.as_deref() {
            Some(bytes) if !keys.chat_slots => keys.chat_hpke && !share::uses_slots(bytes)?,
            _ => keys.chat_hpke,
        };
        let recipient = directory
            .roster
            .history_key(&reader.account)
            .filter(|_| hpke);
        let (packet, archive) = object.send(link, recipient)?;
        let epoch = manifest.filter(|_| archive.is_some());
        Ok(Some(ChatPacket {
            packet,
            archive,
            epoch,
        }))
    }

    pub fn receive(
        &mut self,
        history: &mut History,
        directory: &Directory,
        connection: &Connection,
        id: Id,
        packet: &ChatPacket,
    ) -> io::Result<(Ack, bool)> {
        let key = Key::link(connection, self.genesis, history.local, Direction::Receive)?;
        let Ok((object, inner)) = Sealed::receive(
            self.genesis,
            id,
            &key,
            self.proofs.recipient(),
            &packet.packet,
            packet.archive.as_deref(),
        ) else {
            return Ok(rejected());
        };
        self.accept(
            history,
            directory,
            &inner,
            Origin::Remote(object, packet.epoch.clone()),
            now(),
        )
    }

    fn accept(
        &mut self,
        history: &mut History,
        directory: &Directory,
        inner: &[u8],
        origin: Origin<'_>,
        received: i64,
    ) -> io::Result<(Ack, bool)> {
        let post = match self.channel.stage(&directory.roster, inner, received) {
            Ok(post) => post,
            Err(history::Error::Unauthorized) => {
                return Ok((
                    Ack::Deferred {
                        reason: "Waiting for membership evidence.".into(),
                    },
                    false,
                ));
            }
            Err(_) => return Ok(rejected()),
        };
        let id = post.id();
        // A history store can replay our own bytes without a single other
        // member ever receiving them. Only member echoes settle sends.
        let member_echo = matches!(origin, Origin::Remote(..));
        let incoming = match &origin {
            Origin::Remote(object, proof) => Some((object, proof.as_ref())),
            #[cfg(test)]
            Origin::History(object, proof) => Some((object, Some(proof))),
            Origin::Local(_) | Origin::Note(..) => None,
        };
        let mut evidence = Evidence::Bare;
        let mut repaired = false;
        if let Some((object, proof)) = incoming {
            let Ok(binding) = object.verify(post.device(), post.signing_key()) else {
                return Ok(rejected());
            };
            if object.event() != id || (binding.is_none() && proof.is_some()) {
                return Ok(rejected());
            }
            if let Some(binding) = binding {
                evidence = Evidence::from(binding);
                let new = binding.grant.filter(|id| !self.proofs.contains(id));
                if (new.is_some() && proof.is_none())
                    || self
                        .proofs
                        .check(
                            &directory.roster,
                            &binding,
                            object.epoch_key()?,
                            Some(post.sequence()),
                            proof.cloned(),
                        )
                        .is_err()
                {
                    return Ok((
                        Ack::Deferred {
                            reason: "Waiting for sender epoch evidence.".into(),
                        },
                        false,
                    ));
                }
                if let (Some(id), Some(bytes)) = (new, proof) {
                    repaired = match self.proofs.persist(&id, bytes, &directory.roster) {
                        Ok(repaired) => repaired,
                        Err(error) if self.proofs.missing.contains_key(&id) => {
                            eprintln!(
                                "Could not repair General epoch {}: {error}",
                                hex::encode(id)
                            );
                            return Ok((
                                Ack::Deferred {
                                    reason: "Could not save the sender epoch.".into(),
                                },
                                false,
                            ));
                        }
                        Err(error) => return Err(error),
                    };
                }
            }
        }
        let fresh = post.fresh();
        let sequence = post.sequence();
        if fresh {
            let note = match &origin {
                Origin::Note(_, draft, excluded) => Some((*draft, *excluded)),
                _ => None,
            };
            let object = match origin {
                Origin::Remote(object, _) => object,
                #[cfg(test)]
                Origin::History(object, _) => object,
                Origin::Local(signer) | Origin::Note(signer, ..) => {
                    let (object, grant) = self.epochs.seal_with(
                        Object::seal(self.genesis, id, inner)?,
                        directory.roster.tip(),
                        post.device(),
                        signer,
                        post.sequence(),
                        |key, handle| {
                            self.proofs
                                .issue(
                                    &directory.roster,
                                    signer,
                                    post.device(),
                                    post.sequence(),
                                    key,
                                    handle,
                                )
                                .map(Some)
                        },
                    )?;
                    evidence = Evidence::Grant(
                        grant.ok_or_else(|| invalid("missing local sender grant"))?,
                    );
                    object
                }
            };
            let record = record(&object, received, &self.archive)?;
            if let Some((draft, excluded)) = note {
                note::remember(
                    history,
                    &self.checkpoint,
                    &self.archive,
                    self.genesis,
                    &self.own,
                    draft,
                    Some((id, excluded)),
                )?;
            }
            if local_author(directory, history.local, &post.device()) {
                let next = (post.sequence(), id);
                if !matches!(self.recovery, Recovery::Damaged(_))
                    && self.position.is_none_or(|old| next > old)
                {
                    save(&self.checkpoint, &record)?;
                    self.position = Some(next);
                }
                self.own.insert(id);
            }
            let index = history.append_extension(record)?;
            post.install();
            self.records.insert(id, Location { index, evidence });
            self.feed.publish(id);
        } else if let Some((object, _)) = incoming
            && object.archived()
            && matches!(
                self.records.get(&id).map(|loc| loc.evidence),
                Some(Evidence::Bare)
            )
        {
            // Only upgrade bare packets. A missing detached file cannot
            // authorize replacing the original signed deposit.
            let old = stored(indexed(history, &self.records, &id)?)?;
            let upgraded = record(object, old.received, &self.archive)?;
            self.records.insert(
                id,
                Location {
                    index: history.append_extension(upgraded)?,
                    evidence,
                },
            );
        } else {
            history.log.writer()?.checkpoint()?;
        }
        let restricted = if let Evidence::Grant(grant) = evidence {
            self.proofs.observe(&grant, sequence, &directory.roster)
        } else {
            false
        };
        // A single repaired file can unblock many earlier positions that
        // were withheld from live inventories.
        if restricted || repaired {
            self.feed.refresh();
        }
        let delivered = member_echo && self.acknowledge(history, id)?;
        Ok((Ack::ACCEPTED, fresh || delivered || restricted || repaired))
    }

    pub(super) fn unsent(&self, id: &Id) -> bool {
        self.own.contains(id) && !self.sent.contains(id)
    }

    pub fn acknowledge(&mut self, history: &mut History, id: Id) -> io::Result<bool> {
        if !self.unsent(&id) {
            return Ok(false);
        }
        let mut record = vec![RECEIPT];
        record.extend(id);
        history.append_extension(record)?;
        self.sent.insert(id);
        Ok(true)
    }
}

fn rejected() -> (Ack, bool) {
    (
        Ack::Rejected {
            reason: "Could not verify this encrypted message.".into(),
        },
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::super::{GENERAL_CHAT, Journal, configure_fixture as configure, existing_identity};
    use super::*;

    #[cfg(target_os = "linux")]
    impl super::super::Session<'_> {
        // A signed offer from an older writer, either an exact-tip deposit
        // or a bare packet. Deliver it through the ordinary receiving path.
        pub(in crate::network) fn legacy_file(
            &mut self,
            message: Envelope,
            file: history::channel::FileObject,
            deposit: bool,
        ) {
            let chat = self.general.as_mut().unwrap();
            let grant = self.directory.local_grant(self.local).unwrap();
            let roster = &self.directory.roster;
            let inner = chat
                .channel
                .compose_file(roster, &grant, &self.key, &message, file)
                .unwrap();
            let id = chat.channel.stage(roster, &inner, 1).unwrap().id();
            let object = Object::seal(chat.genesis, id, &inner).unwrap();
            let sealed = if deposit {
                Epochs::default()
                    .seal_with(object, roster.tip(), grant.device, &self.key, 1, |_, _| {
                        Ok(None)
                    })
                    .unwrap()
                    .0
            } else {
                let link = Key::fresh().unwrap();
                Sealed::open(chat.genesis, id, &link, &object.wrap(&link).unwrap(), None)
                    .unwrap()
                    .0
            };
            let result = chat
                .accept(
                    &mut self.history,
                    &self.directory,
                    &inner,
                    Origin::Remote(sealed, None),
                    1,
                )
                .unwrap();
            assert!(matches!(result, (Ack::Accepted { .. }, true)));
        }
    }

    pub(super) fn message(id: &str) -> Envelope {
        Envelope {
            id: id.into(),
            chat: GENERAL_CHAT.into(),
            text: id.into(),
            ts: None,
            reply: None,
            extensions: Default::default(),
        }
    }

    pub(super) fn reopen(path: &Path, directory: &Directory, key: &SigningKey) -> (History, Chat) {
        let local = existing_identity(path).unwrap().public();
        let lock = crate::network::ProfileLock::acquire(path).unwrap();
        let journal = directory.journal(lock, local, key).unwrap();
        let mut history = History::open(directory, journal, local).unwrap();
        let chat = Chat::open(path, directory, &mut history, key).unwrap();
        (history, chat)
    }

    fn receive_copy(chat: &mut Chat, history: &mut History, directory: &Directory, bytes: &[u8]) {
        let (object, inner) = stored(bytes)
            .unwrap()
            .open(chat.genesis, &chat.archive)
            .unwrap();
        let (ack, changed) = chat
            .accept(
                history,
                directory,
                &inner,
                Origin::Remote(object, None),
                now(),
            )
            .unwrap();
        assert!(matches!(ack, Ack::Accepted { .. }) && changed);
    }

    #[test]
    fn old_reply_parents_are_requested_directly_and_only_while_absent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("parent"))
            .unwrap();
        let parent = *chat.feed.ids().next_back().unwrap();
        chat.submit(&mut history, &directory, &key, message("intervening"))
            .unwrap();
        let intervening = *chat.feed.ids().next_back().unwrap();
        let mut recovered = General::open(&directory.roster).unwrap();
        for id in ["one", "two"] {
            let reply = Envelope {
                reply: Some(hex::encode(parent)),
                ..message(id)
            };
            chat.submit(&mut history, &directory, &key, reply).unwrap();
            let event = chat.feed.ids().next_back().unwrap();
            let wire = chat
                .channel
                .history()
                .packet(event)
                .unwrap()
                .bytes()
                .unwrap();
            recovered
                .stage(&directory.roster, &wire, 1)
                .unwrap()
                .install();
        }
        let original = chat
            .channel
            .history()
            .packet(&parent)
            .unwrap()
            .bytes()
            .unwrap();
        chat.channel = recovered;
        let mut rows = chat.channel.rows().unwrap();
        let empty = std::iter::empty;
        assert_eq!(
            chat.gaps(&rows, empty(), empty(), empty()).next(),
            Some(parent)
        );
        // Far more than a lookup page of distinct, unresolvable quotes
        // must not crowd the real missing predecessor out of that page.
        for n in 0..128u8 {
            let mut row = chat.channel.rows().unwrap().pop().unwrap();
            row.message.as_mut().unwrap().1.reply = Some(hex::encode([n; 32]));
            rows.push(row);
        }
        let witnesses = (0..128).map(|n| [n; 32]);
        let repairs = (128..=255).map(|n| [n; 32]);
        assert_eq!(
            chat.gaps(&rows, witnesses, repairs, empty())
                .take(4)
                .collect::<Vec<_>>(),
            [[0; 32], [128; 32], [127; 32], intervening]
        );
        chat.channel
            .stage(&directory.roster, &original, 2)
            .unwrap()
            .install();
        assert!(
            !chat
                .gaps(&chat.channel.rows().unwrap(), empty(), empty(), empty())
                .any(|id| id == parent)
        );
    }

    #[tokio::test]
    async fn seek_requests_an_old_parent_after_a_full_page_of_misses() {
        use lalia::{network_sync::Action, transport};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let reader = crate::tests::local(path).await;
        let (directory, key) = Directory::load(path, reader.id()).unwrap();
        let (_history, mut chat) = reopen(path, &directory, &key);
        let roster = &directory.roster;
        let grant = directory.local_grant(reader.id()).unwrap();
        let mut writer = General::open(roster).unwrap();
        let mut sign = |id: &str, parent: Option<Id>| {
            let post = Envelope {
                ts: Some(1),
                reply: parent.map(hex::encode),
                ..message(id)
            };
            let wire = writer.compose(roster, &grant, &key, &post).unwrap();
            let staged = writer.stage(roster, &wire, 1).unwrap();
            let event = staged.id();
            staged.install();
            (event, wire)
        };
        let parents: Vec<_> = (0..66).map(|n| sign(&format!("p{n}"), None).0).collect();
        // Only the replies reach this reader. Their missing predecessor
        // is not the old parent we expect it to request directly.
        let (previous, _) = sign("intervening", None);
        // Two missing grants distinguish taking turns from draining the
        // repair source before starting on parents and positions.
        let mut grants = [[1; 32], [2; 32]].into_iter();
        for (n, &parent) in parents[..65].iter().enumerate() {
            let (reply, wire) = sign(&format!("r{n}"), Some(parent));
            chat.channel.stage(roster, &wire, 1).unwrap().install();
            if let Some(grant) = grants.next() {
                chat.proofs.missing.insert(grant, reply);
            }
        }
        let (_, newest) = sign("new", Some(parents[65]));
        chat.seek(&directory, 1, &chat.channel.rows().unwrap());

        let holder = crate::tests::local(tempfile::tempdir().unwrap().path()).await;
        let (out, incoming) = tokio::join!(reader.connect(holder.addr(), transport::ALPN), async {
            holder.accept().await.unwrap().await.unwrap()
        });
        let safe = Feed::default();
        let empty = Feed::default();
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        tokio::spawn(safe.session_full_with_hpke(
            &chat.feed,
            out.unwrap(),
            tx.clone(),
            chat.can_receive_epochs(),
        ));
        tokio::spawn(safe.session_full(&empty, incoming, tx));
        let mut missing = BTreeSet::from_iter(parents[..65].iter().copied().chain([previous]));
        let repairs = BTreeSet::from_iter(chat.proofs.missing.values().copied());
        missing.extend(&repairs);
        let total = missing.len();
        while !missing.is_empty() {
            match rx.recv().await.unwrap().action {
                Action::Controls { answer, .. } => answer.send(vec![]).unwrap(),
                Action::ChatRead(id, true, answer) => {
                    assert!(missing.remove(&id), "repeated or overtaking lookup");
                    let requested = total - missing.len();
                    if requested == 3 {
                        // The first round covers a repair, a parent and
                        // the missing position, in any order.
                        assert_eq!(missing.intersection(&repairs).count(), 1);
                        assert!(!missing.contains(&previous));
                    }
                    if requested == 5 {
                        // Only parents and the second repair remain in round two.
                        assert!(missing.is_disjoint(&repairs));
                    }
                    if requested == 64 {
                        assert!(missing.contains(&parents[0]));
                        // While lookup 64 is in flight, add a newer reply.
                        // A truncated window would ask for it next instead
                        // of reaching the remaining older parents.
                        chat.channel.stage(roster, &newest, 1).unwrap().install();
                        chat.seek(&directory, 1, &chat.channel.rows().unwrap());
                    }
                    answer.send(None).unwrap();
                }
                _ => panic!("expected isolated parent lookups"),
            }
        }
    }

    #[test]
    fn a_short_receipt_does_not_confirm_delivery_or_hide_the_unsent_post() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("first"))
            .unwrap();
        let first = stored(&history.extensions[0]).unwrap().id;
        let mut receipt = vec![RECEIPT];
        receipt.extend(&first[..31]);
        history.append_extension(receipt).unwrap();
        drop(history);
        fs::remove_file(path.join(STREAM)).unwrap();

        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert!(chat.recovery_warning().is_some());
        assert!(chat.channel.contains(&first));
        assert!(!chat.sent.contains(&first));
        chat.submit(&mut history, &directory, &key, message("second"))
            .unwrap();
    }

    #[test]
    fn damage_between_posts_preserves_delivery_state_and_allows_a_verified_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let [first, missing, last] = ["first", "middle", "last"].map(|id| {
            chat.submit(&mut history, &directory, &key, message(id))
                .unwrap();
            stored(history.extensions.last().unwrap()).unwrap().id
        });
        assert!(chat.acknowledge(&mut history, first).unwrap());
        let original = history.extensions[1].clone();
        *history.extensions[1].last_mut().unwrap() ^= 1;
        let damaged = history.extensions[1].clone();
        history.compact().unwrap();
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert!(chat.recovery_warning().is_some());
        assert!(Chat::review(path, &directory, &history).is_err());
        assert_eq!(chat.sent, BTreeSet::from([first]));
        assert_eq!(chat.feed.ids().copied().collect::<Vec<_>>(), [first, last]);
        assert!(chat.wants(&missing, true));
        assert!(!chat.channel.contains(&missing));
        assert!(chat.channel.contains(&last));
        receive_copy(&mut chat, &mut history, &directory, &original);
        history.compact().unwrap();
        drop(history);

        let (history, chat) = reopen(path, &directory, &key);
        assert_eq!(history.extensions[1], damaged);
        assert!(chat.recovery_warning().is_none());
        Chat::review(path, &directory, &history).unwrap();
        assert_eq!(chat.sent, BTreeSet::from([first, missing]));
        assert!(!chat.wants(&missing, true));
        let texts: Vec<_> = chat
            .channel
            .rows()
            .unwrap()
            .into_iter()
            .map(|row| row.message.unwrap().1.text)
            .collect();
        assert_eq!(texts, ["first", "middle", "last"]);
    }

    #[test]
    fn damage_after_a_restored_checkpoint_cannot_reuse_the_next_number() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert!(chat.can_offer(&directory));
        assert!(chat.can_watch(&directory));
        chat.submit(&mut history, &directory, &key, message("first"))
            .unwrap();
        let checkpoint = path.join(STREAM);
        let prefix = fs::read(&checkpoint).unwrap();
        chat.submit(&mut history, &directory, &key, message("second"))
            .unwrap();
        fs::write(&checkpoint, &prefix).unwrap();
        *history.extensions[1].last_mut().unwrap() ^= 1;
        history.compact().unwrap();
        drop(history);
        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert!(!chat.can_offer(&directory));
        assert!(!chat.can_watch(&directory));
        assert!(
            chat.submit(&mut history, &directory, &key, message("third"))
                .is_err()
        );
        assert_eq!(fs::read(checkpoint).unwrap(), prefix);
    }

    #[test]
    fn neither_a_marker_nor_an_intermediate_checkpoint_can_hide_another_damaged_send() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let checkpoint = path.join(STREAM);
        let marker = fs::read(&checkpoint).unwrap();
        for id in ["one", "two", "three", "four"] {
            chat.submit(&mut history, &directory, &key, message(id))
                .unwrap();
        }
        let originals = history.extensions.clone();
        for (from, restored) in [(2, &originals[2]), (0, &originals[0]), (0, &marker)] {
            history.extensions.clone_from(&originals);
            for damaged in &mut history.extensions[from..] {
                *damaged.last_mut().unwrap() ^= 1;
            }
            fs::write(&checkpoint, restored).unwrap();
            history.compact().unwrap();
            drop(history);
            let (mut reopened, mut chat) = reopen(path, &directory, &key);
            assert_eq!(
                chat.submit(&mut reopened, &directory, &key, message("next"))
                    .unwrap_err()
                    .to_string(),
                super::super::PAUSED
            );
            assert_eq!(reopened.extensions.len(), 4);
            assert_eq!(&fs::read(&checkpoint).unwrap(), restored);
            history = reopened;
        }
        history.extensions.clone_from(&originals);
        history.extensions[3].truncate(9);
        fs::write(&checkpoint, &originals[3]).unwrap();
        history.compact().unwrap();
        drop(history);
        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert_eq!(
            chat.submit(&mut history, &directory, &key, message("next"))
                .unwrap_err()
                .to_string(),
            super::super::PAUSED
        );
        assert_eq!(history.extensions.len(), 4);
    }

    #[test]
    fn only_the_checkpoint_can_resume_a_writer_with_a_damaged_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        for id in ["first", "second", "unsent"] {
            chat.submit(&mut history, &directory, &key, message(id))
                .unwrap();
        }
        let checkpoint = path.join(STREAM);
        let latest = fs::read(&checkpoint).unwrap();
        let unsent = stored(&latest).unwrap().id;
        fs::remove_file(&checkpoint).unwrap();
        *history.extensions[2].last_mut().unwrap() ^= 1;
        let older = history.extensions.remove(1);
        history.compact().unwrap();
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert_eq!(chat.channel.rows().unwrap().len(), 1);
        receive_copy(&mut chat, &mut history, &directory, &older);
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert!(chat.recovery_warning().unwrap().contains("paused"));
        assert_eq!(
            chat.submit(&mut history, &directory, &key, message("next"))
                .unwrap_err()
                .to_string(),
            super::super::PAUSED
        );
        assert!(!checkpoint.exists());
        drop(history);

        fs::write(&checkpoint, &latest).unwrap();
        let (history, chat) = reopen(path, &directory, &key);
        assert!(chat.channel.contains(&unsent));
        assert!(!chat.sent.contains(&unsent));
        let repaired = history.extensions;
        drop(history.log);
        let (mut history, mut chat) = reopen(path, &directory, &key);
        assert_eq!(history.extensions, repaired);
        assert!(!chat.sent.contains(&unsent));
        chat.submit(&mut history, &directory, &key, message("next"))
            .unwrap();
        let next = stored(history.extensions.last().unwrap()).unwrap().id;
        assert_eq!(
            chat.channel.history().held_predecessor(&next),
            Some((unsent, 3))
        );
    }

    #[test]
    fn only_a_verified_incompatible_epoch_uses_the_individual_post_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (mut directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("before"))
            .unwrap();
        let before = chat.position.unwrap().1;
        let root = fs::read(path.join("network.root")).unwrap();
        directory.roster = directory
            .roster
            .rotate_root(
                directory.local_grant(local).unwrap().account,
                &SigningKey::from_bytes(&root.try_into().unwrap()),
                &SigningKey::from_bytes(&[7; 32]),
            )
            .unwrap();
        chat.submit(&mut history, &directory, &key, message("after"))
            .unwrap();
        let after = chat.position.unwrap().1;
        let legacy = ChatKeys {
            chat_hpke: true,
            chat_slots: false,
        };
        let link = Key::fresh().unwrap();
        for (id, keys, archived) in [
            (after, legacy, false),
            (before, legacy, true),
            (after, ChatKeys::from(true), true),
            (
                after,
                ChatKeys {
                    chat_hpke: false,
                    chat_slots: true,
                },
                false,
            ),
        ] {
            let packet = chat
                .release(&history, &directory, local, id, &link, keys)
                .unwrap()
                .unwrap();
            assert_eq!(packet.epoch.is_some(), archived);
            assert_eq!(packet.archive.is_some(), archived);
            let (copy, _) = Sealed::receive(
                chat.genesis,
                id,
                &link,
                chat.proofs.recipient(),
                &packet.packet,
                packet.archive.as_deref(),
            )
            .unwrap();
            assert_eq!(copy.archived(), archived);
        }

        let Evidence::Grant(grant) = chat.records[&after].evidence else {
            panic!()
        };
        let file = path.join("network.epochs").join(hex::encode(grant));
        fs::write(file, b"damaged").unwrap();
        for reader in [
            &mut chat,
            &mut Chat::replay(path, &directory, &history).unwrap(),
        ] {
            assert!(
                reader
                    .release(&history, &directory, local, after, &link, legacy)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn a_running_writer_stops_using_the_removed_readers_epoch() {
        use lalia_core::roster::{Account, Device};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (mut directory, key) = Directory::load(path, local).unwrap();
        let network = directory.roster.network();
        let reader = lalia::hpke::Secret::generate().unwrap();
        let guest = Account::certify_recipients(
            network,
            &SigningKey::from_bytes(&[1; 32]),
            &[Device {
                incarnation: [2; 32],
                endpoint: &SigningKey::from_bytes(&[3; 32]),
                signing_key: &SigningKey::from_bytes(&[4; 32]),
            }],
            None,
            &[lalia::hpke::Secret::generate().unwrap().public()],
            reader.public(),
        )
        .unwrap();
        let revision = guest.verify(network).unwrap();
        directory.roster = directory.roster.invite(&key, guest).unwrap();
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let mut history = History::open(&directory, journal, local).unwrap();
        let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        let post = |chat: &mut Chat, history: &mut History, directory: &Directory, id: &str| {
            chat.submit(
                history,
                directory,
                &key,
                Envelope {
                    id: id.into(),
                    chat: GENERAL_CHAT.into(),
                    text: id.into(),
                    ts: None,
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap();
            let bytes = history.extensions.last().unwrap();
            stored(bytes)
                .unwrap()
                .open(chat.genesis, &chat.archive)
                .unwrap()
                .0
        };
        let before = post(&mut chat, &mut history, &directory, "before");
        let link = Key::fresh().unwrap();
        let contact = iroh::EndpointId::from_bytes(
            SigningKey::from_bytes(&[3; 32]).verifying_key().as_bytes(),
        )
        .unwrap();
        let ChatPacket {
            packet,
            archive: envelope,
            ..
        } = chat
            .release(&history, &directory, contact, before.event(), &link, true)
            .unwrap()
            .unwrap();
        let bare = chat
            .release(&history, &directory, contact, before.event(), &link, false)
            .unwrap()
            .unwrap();
        assert!(bare.archive.is_none() && bare.epoch.is_none());
        assert!(Object::open(chat.genesis, before.event(), &link, &bare.packet).is_ok());
        let (copy, _) = Sealed::receive(
            chat.genesis,
            before.event(),
            &link,
            Some(&reader),
            &packet,
            envelope.as_deref(),
        )
        .unwrap();
        fn epoch(post: &Sealed) -> &Id {
            post.history_record(&[]).unwrap().0
        }
        let old = epoch(&copy);
        let signer = key.verifying_key().to_bytes();
        let verify = |secret, post: &Sealed| {
            let bytes = post.deposit_bytes().unwrap();
            Sealed::recover_bound(directory.genesis(), signer, secret, &bytes)
        };
        let same = post(&mut chat, &mut history, &directory, "same");
        assert!(verify(old, &same).is_ok());
        let old_epoch = std::mem::take(&mut chat.epochs);
        let active = post(&mut chat, &mut history, &directory, "active");
        let active_key = epoch(&active);
        let root = fs::read(path.join("network.root")).unwrap();
        let root = SigningKey::from_bytes(&root.try_into().unwrap());
        let mut changed = directory.clone();
        changed.roster = directory.roster.remove(&root, revision, &[]).unwrap();
        chat.channel.recheck(&changed.roster).unwrap();
        let next = post(&mut chat, &mut history, &changed, "after");
        // An otherwise active endpoint and an old link cannot authorize
        // an epoch whose removal decision the releasing view lacks.
        assert!(
            chat.release(&history, &directory, contact, next.event(), &link, true)
                .unwrap()
                .is_none()
        );
        for event in [before.event(), next.event()] {
            assert!(
                chat.release(&history, &changed, contact, event, &link, true)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(verify(old, &next).is_err());
        assert!(verify(active_key, &next).is_err());
        assert!(verify(epoch(&next), &next).is_ok());

        // Simulate a restored writer that kept the old grant and advanced
        // its signing position past a post made under the removal.
        chat.epochs = old_epoch;
        let stale = post(&mut chat, &mut history, &directory, "stale");
        assert!(verify(old, &stale).is_ok());
        for reader in [
            &mut chat,
            &mut Chat::replay(path, &changed, &history).unwrap(),
        ] {
            assert!(reader.channel.contains(&stale.event()));
            assert!(
                reader
                    .recovery_warning()
                    .unwrap()
                    .contains("older membership")
            );
            let offered = reader.page(&changed, 0, u64::MAX);
            assert_eq!(offered.len(), 4);
            assert!(!offered.iter().any(|(_, id, _)| *id == stale.event()));
            for hpke in [false, true] {
                assert!(
                    reader
                        .release(&history, &changed, local, stale.event(), &link, hpke)
                        .unwrap()
                        .is_none()
                );
                assert!(
                    reader
                        .release(&history, &changed, local, same.event(), &link, hpke)
                        .unwrap()
                        .is_some()
                );
            }
        }
        assert_eq!(
            chat.export(&history, &path.join("share"), Some((&changed, &key)))
                .unwrap(),
            (4, 1)
        );
        assert_eq!(
            chat.export(&history, &path.join("backup"), None).unwrap(),
            (5, 0)
        );

        // Restoring an older directory loses the removal frontier. Its
        // arrival alone must recheck the saved grant, even though the
        // recipient generation hasn't changed and no peer resends a post.
        let mut restored = Chat::replay(path, &directory, &history).unwrap();
        assert!(restored.wants(&next.event(), true));
        assert!(
            restored
                .recovery_warning()
                .unwrap()
                .contains("sender grants")
        );
        assert!(restored.page(&directory, 0, u64::MAX).is_empty());
        restored.adopt(path, &changed, &history);
        assert!(!restored.wants(&next.event(), true));
        assert!(
            restored
                .proofs
                .regressed
                .contains(&changed.local_grant(local).unwrap().device)
        );
        assert_eq!(restored.page(&changed, 0, u64::MAX).len(), 4);
        assert!(restored.evidence(&changed, &stale.event()).is_none());

        // Lose either the evidence of removal or the grant reused after
        // removal. Repairing from a non-stale post must reproduce the same
        // verdict, including the warning about the last use of that grant.
        for event in [next.event(), before.event()] {
            let Evidence::Grant(grant) = chat.records[&event].evidence else {
                panic!()
            };
            let file = path.join("network.epochs").join(hex::encode(grant));
            let proof = fs::read(&file).unwrap();
            fs::remove_file(file).unwrap();
            let mut restored = Chat::replay(path, &changed, &history).unwrap();
            assert!(restored.channel.contains(&stale.event()));
            assert!(restored.wants(&event, true));
            assert!(
                restored
                    .recovery_warning()
                    .unwrap()
                    .contains("sender grants")
            );
            for hpke in [false, true] {
                assert!(
                    restored
                        .release(&history, &changed, local, stale.event(), &link, hpke)
                        .unwrap()
                        .is_none()
                );
            }
            if event == next.event() {
                assert!(restored.page(&changed, 0, u64::MAX).is_empty());
                assert_eq!(
                    restored
                        .export(&history, &path.join("partial"), Some((&changed, &key)))
                        .unwrap(),
                    (0, 5)
                );
            }
            let saved = stored(indexed(&history, &restored.records, &event).unwrap()).unwrap();
            let (object, inner) = saved.open(restored.genesis, &restored.archive).unwrap();
            let result = restored
                .accept(
                    &mut history,
                    &changed,
                    &inner,
                    Origin::Remote(object, Some(proof.into())),
                    now(),
                )
                .unwrap();
            assert!(matches!(result, (Ack::Accepted { .. }, true)));
            assert!(
                restored
                    .recovery_warning()
                    .unwrap()
                    .contains("older membership")
            );
            assert!(restored.evidence(&changed, &stale.event()).is_none());
            assert_eq!(restored.page(&changed, 0, u64::MAX).len(), 4);
        }

        // Losing the evidence file at runtime must not erase the fact
        // that the writer had already seen the removal at this position.
        let Evidence::Grant(grant) = chat.records[&next.event()].evidence else {
            panic!()
        };
        fs::remove_file(path.join("network.epochs").join(hex::encode(grant))).unwrap();
        for event in [next.event(), stale.event()] {
            assert!(
                chat.release(&history, &changed, local, event, &link, true)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(chat.wants(&next.event(), true));
        assert!(!chat.wants(&stale.event(), true));
        assert_eq!(chat.page(&changed, 0, u64::MAX).len(), 3);
    }

    pub(super) fn pair_device(
        path: &Path,
        directory: &mut Directory,
        account: Id,
    ) -> iroh::EndpointId {
        use lalia_core::roster::{Device, DeviceRequest};

        let root = fs::read(path.join("network.root")).unwrap();
        let root = SigningKey::from_bytes(root.as_slice().try_into().unwrap());
        let request = DeviceRequest::new(
            directory.roster.pin(),
            account,
            &Device {
                incarnation: [3; 32],
                endpoint: &SigningKey::from_bytes(&[4; 32]),
                signing_key: &SigningKey::from_bytes(&[5; 32]),
            },
            lalia::hpke::Secret::generate().unwrap().public(),
        )
        .unwrap();
        let target = iroh::EndpointId::from_bytes(&request.endpoint()).unwrap();
        directory.roster = directory
            .roster
            .pair_device(&root, account, request)
            .unwrap();
        target
    }

    #[test]
    fn adopting_a_cut_recovers_the_new_key_and_checks_each_grant_at_its_own_tip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (mut directory, key) = Directory::load(path, local).unwrap();
        let account = directory.local_grant(local).unwrap().account;
        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("before"))
            .unwrap();
        let first = chat.proofs.recipient().unwrap().public();
        let target = pair_device(path, &mut directory, account);
        directory
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        drop(history);
        configure(path, &["revoke-device".into(), target.to_string().into()]).unwrap();
        let (directory, key) = Directory::load(path, local).unwrap();
        let current = directory.roster.history_key(&account).unwrap();
        assert_ne!(current, first);
        let file = path.join("network.history-keys").join(hex::encode(current));
        let saved = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let history = History::open(&directory, journal, local).unwrap();
        chat.adopt(path, &directory, &history);
        assert_eq!(chat.proofs.recipient().unwrap().public(), current);
        assert_eq!(fs::read(file).unwrap(), saved);
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("after"))
            .unwrap();
        let second = stored(history.extensions.last().unwrap()).unwrap().id;
        let replay = || Chat::replay(path, &directory, &history).unwrap();
        assert_eq!(replay().page(&directory, 0, u64::MAX).len(), 2);
        fs::write(path.join("network.history-key"), saved).unwrap();
        let chat = replay();
        assert!(chat.can_receive_epochs());
        assert_eq!(chat.channel.rows().unwrap().len(), 2);
        let offered = chat.page(&directory, 0, u64::MAX);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].1, second);
    }

    #[test]
    fn missing_account_key_preserves_local_general_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let mut history = History::open(&directory, journal, local).unwrap();
        let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        assert!(chat.can_receive_epochs());
        chat.submit(
            &mut history,
            &directory,
            &key,
            Envelope {
                id: "first".into(),
                chat: GENERAL_CHAT.into(),
                text: "saved".into(),
                ts: None,
                reply: None,
                extensions: Default::default(),
            },
        )
        .unwrap();
        drop(chat);
        let file = path.join("network.history-key");
        fs::remove_file(&file).unwrap();
        let chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        assert!(!chat.can_receive_epochs());
        assert_eq!(chat.channel.rows().unwrap().len(), 1);
        fs::write(&file, [0; 32]).unwrap();
        let chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        assert!(!chat.can_receive_epochs());
        assert_eq!(chat.channel.rows().unwrap().len(), 1);
        assert!(chat.page(&directory, 0, u64::MAX).is_empty());
        let warning = chat.recovery_warning().unwrap();
        assert!(warning.contains("recovery code"));
        assert!(warning.contains("sender grants"));
    }

    #[test]
    fn a_valid_envelope_for_the_wrong_inner_id_never_reaches_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let mut history = History::open(&directory, journal, local).unwrap();
        let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        let grant = directory.local_grant(local).unwrap();
        let inner = chat
            .channel
            .compose(
                &directory.roster,
                &grant,
                &key,
                &Envelope {
                    id: "first".into(),
                    chat: GENERAL_CHAT.into(),
                    text: "signed content".into(),
                    ts: Some(42),
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap();
        let (sealed, _) = Epochs::default()
            .seal_with(
                Object::seal(chat.genesis, [0; 32], &inner).unwrap(),
                directory.roster.tip(),
                grant.device,
                &key,
                1,
                |_, _| Ok(None),
            )
            .unwrap();
        sealed.verify(grant.device, grant.signing_key).unwrap();
        let result = chat
            .accept(
                &mut history,
                &directory,
                &inner,
                Origin::Remote(sealed, None),
                99,
            )
            .unwrap();
        assert!(matches!(result, (Ack::Rejected { .. }, false)));
        assert!(history.extensions.is_empty());
        assert!(chat.channel.rows().unwrap().is_empty());
        let id = chat
            .channel
            .stage(&directory.roster, &inner, 99)
            .unwrap()
            .id();
        let (correct, _) = Epochs::default()
            .seal_with(
                Object::seal(chat.genesis, id, &inner).unwrap(),
                directory.roster.tip(),
                grant.device,
                &key,
                1,
                |_, _| Ok(None),
            )
            .unwrap();
        let (ack, changed) = chat
            .accept(
                &mut history,
                &directory,
                &inner,
                Origin::Remote(correct, None),
                99,
            )
            .unwrap();
        assert!(matches!(ack, Ack::Accepted { .. }) && changed);
        assert_eq!(chat.channel.rows().unwrap().len(), 1);
        // A legacy deposit has a signed control commitment but no
        // frontier. Even a currently authorized reader must not receive
        // its key or text under an unproven, different view.
        assert_eq!(chat.page(&directory, 0, u64::MAX).len(), 1);
        assert!(chat.file_allowed(&directory, &id));
        let mut changed = directory.clone();
        let guest = lalia_core::roster::Account::certify(
            directory.roster.network(),
            &SigningKey::from_bytes(&[3; 32]),
            &[lalia_core::roster::Device {
                incarnation: [4; 32],
                signing_key: &SigningKey::from_bytes(&[5; 32]),
                endpoint: &SigningKey::from_bytes(&[6; 32]),
            }],
        )
        .unwrap();
        changed.roster = directory.roster.invite(&key, guest).unwrap();
        assert!(chat.page(&changed, 0, u64::MAX).is_empty());
        let link = Key::fresh().unwrap();
        for hpke in [false, true] {
            assert!(
                chat.release(&history, &changed, local, id, &link, hpke)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn cold_evidence_checks_the_inner_event_and_the_deposit_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        chat.submit(&mut history, &directory, &key, message("original"))
            .unwrap();
        let saved = stored(history.extensions.last().unwrap()).unwrap();
        let original = saved
            .verify(chat.genesis, &chat.archive, &chat.channel)
            .unwrap();
        let event = original.post().event;
        let device = original.post().grant.device;
        assert_eq!(original.post().sequence, 1);
        let grant = original.binding().unwrap().grant.unwrap();
        let wrap = |id, signer: &SigningKey, wire: &[u8]| {
            let object = Object::seal(chat.genesis, id, wire).unwrap();
            let (sealed, _) = Epochs::default()
                .seal_with(object, directory.roster.tip(), device, signer, 1, |_, _| {
                    Ok(None)
                })
                .unwrap();
            record(&sealed, saved.received, &chat.archive).unwrap()
        };
        let mut damaged = Zeroizing::new(original.inner().to_vec());
        *damaged.last_mut().unwrap() ^= 1;
        for bytes in [
            wrap([0; 32], &key, original.inner()),
            wrap(event, &SigningKey::from_bytes(&[91; 32]), original.inner()),
            wrap(event, &key, &damaged),
        ] {
            let copy = stored(&bytes).unwrap();
            assert!(copy.open(chat.genesis, &chat.archive).is_ok());
            assert!(
                copy.verify(chat.genesis, &chat.archive, &chat.channel)
                    .is_err()
            );
        }
        // A valid replacement deposit for the same signed event cannot
        // borrow the original's epoch proof at export.
        let (new_epoch, _) = Epochs::default()
            .seal_with(
                Object::seal(chat.genesis, event, original.inner()).unwrap(),
                directory.roster.tip(),
                device,
                &key,
                1,
                |_, _| Ok(Some(grant)),
            )
            .unwrap();
        let replacement = record(&new_epoch, saved.received, &chat.archive).unwrap();
        assert!(
            stored(&replacement)
                .unwrap()
                .verify(chat.genesis, &chat.archive, &chat.channel)
                .is_ok()
        );
        *history.extensions.last_mut().unwrap() = replacement;
        let dest = path.join("export");
        assert_eq!(
            chat.export(&history, &dest, None).unwrap_err().to_string(),
            invalid("wrong archived sender binding").to_string()
        );
        assert!(!dest.join("general.index").exists());
    }

    #[test]
    fn conflicting_signed_deposits_keep_their_text_but_cannot_borrow_a_grant() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let [first, second] = ["first", "second"].map(|id| {
            chat.submit(&mut history, &directory, &key, message(id))
                .unwrap();
            stored(history.extensions.last().unwrap()).unwrap().id
        });
        let Evidence::Grant(grant) = chat.records[&first].evidence else {
            panic!()
        };
        let proof = chat.proofs.bytes(&grant).unwrap();
        // A valid signature and inner message, but a different epoch key
        // bound to the same detached file. Also replay it as the checkpoint.
        let saved = stored(&history.extensions[1]).unwrap();
        let (_, inner) = saved.open(chat.genesis, &chat.archive).unwrap();
        let (conflict, _) = Epochs::default()
            .seal_with(
                Object::seal(chat.genesis, second, &inner).unwrap(),
                directory.roster.tip(),
                directory.local_grant(local).unwrap().device,
                &key,
                2,
                |_, _| Ok(Some(grant)),
            )
            .unwrap();
        history.extensions[1] = record(&conflict, saved.received, &chat.archive).unwrap();
        fs::write(path.join(STREAM), &history.extensions[1]).unwrap();
        let link = Key::fresh().unwrap();
        for (index, missing) in [false, false, true].into_iter().enumerate() {
            if index > 0 {
                history.extensions.swap(0, 1);
            }
            if missing {
                fs::remove_file(path.join("network.epochs").join(hex::encode(grant))).unwrap();
            }
            let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
            if missing {
                assert!(chat.page(&directory, 0, u64::MAX).is_empty());
                let saved = stored(&history.extensions[0]).unwrap();
                let (object, inner) = saved.open(chat.genesis, &chat.archive).unwrap();
                assert!(matches!(
                    chat.accept(
                        &mut history,
                        &directory,
                        &inner,
                        Origin::Remote(object, Some(proof.clone())),
                        now()
                    )
                    .unwrap(),
                    (Ack::Accepted { .. }, true)
                ));
            }
            assert_eq!(chat.position, Some((2, second)));
            assert_eq!(chat.channel.rows().unwrap().len(), 2);
            assert!(!chat.wants(&second, true));
            assert!(chat.recovery_warning().unwrap().contains("sender grants"));
            let offers = chat.page(&directory, 0, u64::MAX);
            assert_eq!(offers.len(), 1);
            assert_eq!(offers[0].1, first);
            for hpke in [true, false] {
                assert!(
                    chat.release(&history, &directory, local, second, &link, hpke)
                        .unwrap()
                        .is_none()
                );
            }
            assert_eq!(
                chat.export(
                    &history,
                    &path.join(format!("share-{index}")),
                    Some((&directory, &key))
                )
                .unwrap(),
                (1, 1)
            );
        }
    }

    #[test]
    fn a_live_manifest_failure_withholds_only_its_epoch_until_durable_repair() {
        check_grant_repair(false);
    }

    #[test]
    fn repairing_a_lost_grant_releases_the_whole_epoch_without_reappending_posts() {
        check_grant_repair(true);
    }

    fn check_grant_repair(restart: bool) {
        for corrupt in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
            let local = existing_identity(path).unwrap().public();
            let (directory, key) = Directory::load(path, local).unwrap();
            let (mut history, mut chat) = reopen(path, &directory, &key);
            let [first, second] = ["first", "second"].map(|id| {
                chat.submit(&mut history, &directory, &key, message(id))
                    .unwrap();
                stored(history.extensions.last().unwrap()).unwrap().id
            });
            let Evidence::Grant(grant) = chat.records[&first].evidence else {
                panic!()
            };
            let file = path.join("network.epochs").join(hex::encode(grant));
            let proof = fs::read(&file).unwrap();
            let link = Key::fresh().unwrap();
            // Populate the serving cache before damaging the live file.
            assert!(
                chat.release(&history, &directory, local, first, &link, true)
                    .unwrap()
                    .is_some()
            );
            if corrupt {
                let mut broken = proof.clone();
                broken[0] ^= 1;
                let replacement = path.join("broken");
                fs::write(&replacement, broken).unwrap();
                #[cfg(unix)]
                fs::File::open(&replacement)
                    .unwrap()
                    .set_modified(file.metadata().unwrap().modified().unwrap())
                    .unwrap();
                fs::rename(replacement, &file).unwrap();
            } else {
                fs::remove_file(&file).unwrap();
            }
            if restart {
                chat = Chat::open(path, &directory, &mut history, &key).unwrap();
                assert!(chat.wants(&first, true));
            }
            assert_eq!(chat.channel.rows().unwrap().len(), 2);
            assert!(
                chat.release(&history, &directory, local, first, &link, true)
                    .unwrap()
                    .is_none()
            );
            assert!(
                chat.release(&history, &directory, local, second, &link, false)
                    .unwrap()
                    .is_none()
            );
            assert!(chat.wants(&second, true));
            assert!(!chat.wants(&second, false));
            assert!(chat.page(&directory, 0, u64::MAX).is_empty());
            assert!(
                chat.recovery_warning()
                    .unwrap()
                    .contains("cannot be delivered")
            );

            chat.submit(&mut history, &directory, &key, message("next"))
                .unwrap();
            let next = stored(history.extensions.last().unwrap()).unwrap().id;
            assert_eq!(chat.page(&directory, 0, u64::MAX), [(3, next, true)]);
            assert!(chat.file_allowed(&directory, &next));
            assert!(
                chat.release(&history, &directory, local, next, &link, true)
                    .unwrap()
                    .is_some()
            );

            let repair = |chat: &mut Chat, history: &mut History, bytes: Option<&[u8]>| {
                let saved = stored(indexed(history, &chat.records, &second).unwrap()).unwrap();
                let (object, inner) = saved.open(chat.genesis, &chat.archive).unwrap();
                chat.accept(
                    history,
                    &directory,
                    &inner,
                    Origin::Remote(object, bytes.map(Arc::from)),
                    now(),
                )
                .unwrap()
            };
            for bytes in [None, Some(b"broken".as_slice())] {
                assert!(matches!(
                    repair(&mut chat, &mut history, bytes),
                    (Ack::Deferred { .. }, false)
                ));
            }
            if !corrupt {
                fs::create_dir(&file).unwrap();
                assert!(matches!(
                    repair(&mut chat, &mut history, Some(&proof)),
                    (Ack::Deferred { .. }, false)
                ));
                fs::remove_dir(&file).unwrap();
            }
            assert!(chat.wants(&first, true));
            assert!(matches!(
                repair(&mut chat, &mut history, Some(&proof)),
                (Ack::Accepted { .. }, true)
            ));
            assert_eq!(fs::read(&file).unwrap(), proof);
            assert!(chat.file_allowed(&directory, &next));
            assert!(!chat.wants(&first, true));
            let packet = chat
                .release(&history, &directory, local, first, &link, true)
                .unwrap()
                .unwrap();
            assert_eq!(packet.epoch.as_deref(), Some(proof.as_slice()));
            for copy in [&chat, &Chat::replay(path, &directory, &history).unwrap()] {
                assert!(copy.recovery_warning().is_none());
                let offered = copy.page(&directory, 0, u64::MAX);
                assert_eq!(offered.len(), 3);
                assert!(offered.iter().all(|(_, _, archived)| *archived));
            }
            assert_eq!(
                history
                    .extensions
                    .iter()
                    .filter(|row| row[0] == ARCHIVED)
                    .count(),
                3
            );
        }
    }

    #[test]
    fn a_later_envelope_repairs_a_legacy_copy_without_duplicating_or_redating_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let mut history = History::open(&directory, journal, local).unwrap();
        let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        for id in ["first", "second"] {
            chat.submit(
                &mut history,
                &directory,
                &key,
                Envelope {
                    id: id.into(),
                    chat: GENERAL_CHAT.into(),
                    text: id.into(),
                    ts: None,
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap();
        }
        let id = *chat.feed.ids().next().unwrap();
        let index = chat.records[&id].index;
        let Evidence::Grant(grant) = chat.records[&id].evidence else {
            panic!()
        };
        let epoch = Some(chat.proofs.bytes(&grant).unwrap());
        let saved = stored(&history.extensions[index]).unwrap();
        let (object, inner) = saved.open(chat.genesis, &chat.archive).unwrap();
        let mut legacy = vec![POST];
        legacy.extend(42i64.to_be_bytes());
        legacy.extend(id);
        legacy.extend(saved.packet);
        history.extensions[index] = legacy;
        history
            .log
            .writer()
            .unwrap()
            .replace(&history.extensions)
            .unwrap();
        let mut chat = Chat::open(path, &directory, &mut history, &key).unwrap();
        assert!(!chat.wants(&id, false));
        assert!(chat.wants(&id, true));
        assert_eq!(
            chat.export(&history, &path.join("partial"), None).unwrap(),
            (1, 1)
        );
        let (ack, _) = chat
            .accept(
                &mut history,
                &directory,
                &inner,
                Origin::Remote(object, epoch),
                99,
            )
            .unwrap();
        assert!(matches!(ack, Ack::Accepted { .. }));
        drop(history);
        let journal = Journal::open(path, local, directory.roster.controls()).unwrap();
        let history = History::open(&directory, journal, local).unwrap();
        let chat = Chat::replay(path, &directory, &history).unwrap();
        assert!(chat.archived(&id));
        assert_eq!(chat.feed.ids().count(), 2);
        assert_eq!(
            stored(indexed(&history, &chat.records, &id).unwrap())
                .unwrap()
                .received,
            42
        );
        assert_eq!(
            chat.export(&history, &path.join("complete"), None).unwrap(),
            (2, 0)
        );
    }
}
