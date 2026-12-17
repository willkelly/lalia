//! The first ordinary network channel. Reuse the signed causal index, not
//! Safe mode's transport, expiry, replay cache or authorization cutoffs.
//! Only the encrypted driver gets the signed inner bytes.
use super::*;
use crate::calendar::network::{Agenda, Record};
#[cfg(feature = "chat")]
use crate::document::Edit;

pub(super) mod channels;
#[cfg(feature = "chat")]
mod notes;
#[cfg(feature = "chat")]
pub use notes::{NoteBoundary, NoteRuns};
mod position;
pub use position::{GeneralPosition, PositionError};
pub(super) mod reactions;
mod witness;
pub use witness::{GeneralWitness, WitnessStep};
#[cfg(test)]
mod tests;

pub struct General {
    channel: Channel,
}

pub type DiscordCarriers = Vec<(Id, Vec<u8>)>;

/// Historical evidence from one complete local packet, even on a retry.
/// Neither a current signing slot nor authority to display or forward.
pub struct GeneralEvidence {
    pub event: Id,
    pub grant: PostGrant,
    pub sequence: u64,
    pub depth: u64,
    pub previous: Option<Id>,
    /// Includes the predecessor. Distinct signed heads can name the same ID.
    pub claims: Vec<Id>,
    pub record: Vec<u8>,
    pub kind: BodyKind,
    pub discord: Option<zeroize::Zeroizing<Vec<u8>>>,
}

/// A signed change in channel order, not a document revision. Only the
/// document can check the embedded actor and resolve its dependencies.
#[cfg(feature = "chat")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteEdit {
    pub event: Id,
    pub endpoint: Id,
    pub account: Id,
    pub document: String,
    pub client_id: String,
    pub edit: Edit,
}

#[cfg(feature = "chat")]
pub struct NotePrefix {
    pub edits: Vec<NoteEdit>,
    pub events_left: usize,
    pub bytes_left: usize,
    pub full: bool,
    pub boundary: Option<NoteBoundary>,
}

/// Verified but not yet visible. Check the outer ID and commit the sealed
/// object before installing.
pub struct Post<'a> {
    admission: Admission<'a>,
}

impl Post<'_> {
    /// The exact signed statement, without the detached body.
    pub fn record(&self) -> &[u8] {
        &self.admission.record
    }

    pub fn id(&self) -> Id {
        self.admission.id()
    }

    pub fn device(&self) -> Id {
        self.admission.device()
    }

    /// Pin a detached deposit to the certified signer of this exact event.
    pub fn signing_key(&self) -> Id {
        self.admission.packet.grant.signing_key
    }

    pub fn sequence(&self) -> u64 {
        self.admission.sequence()
    }

    pub fn fresh(&self) -> bool {
        self.admission.fresh()
    }

    pub fn install(self) {
        self.admission.install();
    }
}

impl General {
    /// Read-only signed history for offline removal review and witnessing.
    pub fn history(&self) -> &Channel {
        &self.channel
    }

    /// Full replay oracle for checkpoint audits. These positions include
    /// unsupported events and are not authorization to serve any content.
    pub fn audit_positions(
        &mut self,
        roster: &Roster,
    ) -> Result<crate::history::Projection, Error> {
        self.recheck(roster)?;
        self.channel.history.project().map_err(Error::Cut)
    }

    /// Feature check only, using the same verified body classification
    /// as replay. The caller separately evaluates position and permission.
    pub fn supports_kind(
        &self,
        roster: &Roster,
        kind: BodyKind,
        device: &Id,
    ) -> Result<bool, Error> {
        self.check_scope(roster)?;
        Ok(self.channel.supports_kind(kind, device, Some(roster)))
    }

    pub fn open(roster: &Roster) -> Result<Self, Error> {
        let conversation = roster.general_conversation().ok_or(Error::Unauthorized)?;
        let mut channel = Channel::new(roster.network(), conversation, vec![])?;
        channel.profile = Profile::General;
        let mut room = Self { channel };
        room.set_grants(roster);
        Ok(room)
    }

    fn set_grants(&mut self, roster: &Roster) {
        let channel = &mut self.channel;
        channel.files_enabled = roster.general_files();
        channel.calendar_enabled = roster.general_calendar();
        channel.reactions_enabled = roster.general_reactions();
        channel.replies_enabled = roster.general_replies();
        channel.channels_enabled = roster.general_channels();
        channel.history.grants = roster.historical_grants();
        channel.note_authors.clear();
        if roster.general_notes() {
            for grant in &channel.history.grants {
                if let Some(endpoint) = roster.endpoint(&grant.device)
                    && let Some(account) = roster.stable_account(&grant.account)
                {
                    channel
                        .note_authors
                        .insert(grant.device, (endpoint, account));
                }
            }
        }
    }

    fn check_scope(&self, roster: &Roster) -> Result<(), Error> {
        if roster.network() != self.channel.history.network
            || roster.general_conversation() != Some(self.channel.history.conversation)
        {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    pub fn recheck(&mut self, roster: &Roster) -> Result<(), Error> {
        self.check_scope(roster)?;
        // Keep the sealed copies for a concurrent cut or a missing link.
        // Withheld headers can prove contradictions, but cannot enter the
        // visible history, writer observations or a new removal approval.
        self.set_grants(roster);
        let runs = runs::Runs::trace(&self.channel, roster);
        for (id, packet) in &self.channel.packets {
            let supported = self.channel.supports(packet, Some(roster));
            let history = &mut self.channel.history;
            let header = history.headers.get_mut(id).unwrap();
            header.witness_only =
                !runs.permits(roster, &packet.grant, id, header.head.sequence, true);
            // A verified body can arrive before its independent grant.
            // The packet's kind includes the original header requirements.
            if supported {
                history.opaque.remove(id);
            } else {
                history.opaque.insert(*id);
            }
        }
        self.channel.runs = OnceLock::from((roster.tip(), runs));
        self.channel.relayable.take();
        Ok(())
    }

    fn post_scope(&self, roster: &Roster, post: &Envelope) -> Result<Option<Id>, Error> {
        let scope = native_scope(&post.chat);
        // A locally retained creation from a disputed device is not
        // a live destination, even for an exact retry.
        if let Some(id) = scope
            && !self.offers_channel(roster, &id)
        {
            return Err(Error::Unauthorized);
        }
        Ok(scope)
    }

    pub fn compose(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
    ) -> Result<Vec<u8>, Error> {
        let content = if let Some(scope) = self.post_scope(roster, post)? {
            Content::ChannelText(scope)
        } else if let Some(parent) = &post.reply {
            if !self.channel.replies_enabled || !roster.general_replies() {
                return Err(Error::Unauthorized);
            }
            let mut target = [0; 32];
            if parent.len() != 64 || HEXLOWER.decode_mut(parent.as_bytes(), &mut target).is_err() {
                return Err(Error::Malformed);
            }
            Content::Reply(target)
        } else {
            Content::Text
        };
        self.compose_post(roster, grant, key, post, content)
    }

    /// Sign `post.text` as a filename with the ciphertext digest, plaintext
    /// size and key. Seal the returned inner bytes before storage or transport.
    pub fn compose_file(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        file: FileObject,
    ) -> Result<Vec<u8>, Error> {
        if !(self.channel.files_enabled && roster.general_files()) {
            return Err(Error::Unauthorized);
        }
        let scope = self.post_scope(roster, post)?;
        self.compose_post(roster, grant, key, post, Content::File(scope, file))
    }

    /// The run and raw Automerge change belong to the signed extension.
    /// Only the device certificate identifies the author.
    #[cfg(feature = "chat")]
    pub fn compose_note(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        edit: &Edit,
        run: Option<Id>,
    ) -> Result<Vec<u8>, Error> {
        let (endpoint, _) = self
            .channel
            .note_authors
            .get(&grant.device)
            .ok_or(Error::Unauthorized)?;
        if !roster.general_notes() || edit.author != HEXLOWER.encode(endpoint) {
            return Err(Error::Unauthorized);
        }
        let change = edit.change_bytes().ok_or(Error::Malformed)?;
        if change.len() > crate::MAX_ENVELOPE / 2 {
            return Err(Error::Record(signed::Error::Limit));
        }
        self.compose_post(
            roster,
            grant,
            key,
            post,
            Content::Note(run, change.to_vec()),
        )
    }

    pub fn compose_calendar(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        operation: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        if !(self.channel.calendar_enabled && roster.general_calendar()) {
            return Err(Error::Unauthorized);
        }
        self.compose_post(roster, grant, key, post, Content::Calendar(operation))
    }

    /// Rebuild from verified visible records. Resolve organizer and guest
    /// authority from the signed admission, never an endpoint in the body.
    pub fn calendar(&self, roster: &Roster) -> Result<Agenda, Error> {
        if !roster.general_calendar()
            || roster.general_conversation() != Some(self.channel.history.conversation)
        {
            return Err(Error::Unauthorized);
        }
        let mut records = Vec::new();
        for (head, state) in self.channel.signing_slots()? {
            let event = head.event;
            let packet = self.channel.packets.get(&event).ok_or(Error::Malformed)?;
            if state != SlotState::Event || packet.kind != BodyKind::Calendar {
                continue;
            }
            let Some(Message {
                content: Content::Calendar(body),
                ..
            }) = message(
                Profile::General,
                self.channel.history.body(&event).ok_or(Error::Malformed)?,
                packet.created_ms,
            )?
            else {
                return Err(Error::Malformed);
            };
            let account = roster
                .stable_account(&packet.grant.account)
                .ok_or(Error::Unauthorized)?;
            records.push(Record {
                event,
                account,
                body,
            });
        }
        Ok(Agenda::project(records))
    }

    /// Transport the driver's compressed bytes under ordinary General posting
    /// rights. The channel signature grants no authority to mirror content.
    pub fn compose_discord_carrier(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        self.check_scope(roster)?;
        self.compose_post(roster, grant, key, post, Content::DiscordMirror(payload))
    }

    /// Untrusted payloads in channel order. The driver must decompress and
    /// verify each page and its separate scoped founder grant against the roster.
    pub fn discord_carriers(&self, roster: &Roster) -> Result<DiscordCarriers, Error> {
        self.discord_changes(roster, &BTreeSet::new())
            .map(|(_, pages)| pages)
    }

    /// Decode only new pages unless a previously visible carrier disappeared.
    /// The caller must discard its cache when the roster changes or when
    /// `reset` is true, before applying the returned pages.
    pub fn discord_changes(
        &self,
        roster: &Roster,
        cached: &BTreeSet<Id>,
    ) -> Result<(bool, DiscordCarriers), Error> {
        let visible = self.discord_positions(roster)?;
        let reset = visible.iter().filter(|id| cached.contains(*id)).count() != cached.len();
        let mut carriers = Vec::new();
        for event in visible {
            if !reset && cached.contains(&event) {
                continue;
            }
            let Some(Message {
                content: Content::DiscordMirror(payload),
                ..
            }) = message(
                Profile::General,
                self.channel.history.body(&event).ok_or(Error::Malformed)?,
                self.channel.packets[&event].created_ms,
            )?
            else {
                return Err(Error::Malformed);
            };
            carriers.push((event, payload));
        }
        Ok((reset, carriers))
    }

    /// Full replay and audit only. Recheck the roster first. Late
    /// contradictions can remove a position without changing the roster.
    pub fn discord_positions(&self, roster: &Roster) -> Result<Vec<Id>, Error> {
        self.check_scope(roster)?;
        let mut visible = Vec::new();
        for (head, state) in self.channel.signing_slots()? {
            let event = head.event;
            let packet = self.channel.packets.get(&event).ok_or(Error::Malformed)?;
            if state == SlotState::Event
                && packet.kind == BodyKind::DiscordMirror
                && self
                    .channel
                    .permits_event(roster, &packet.grant, &event, head.sequence, false)
            {
                visible.push(event);
            }
        }
        Ok(visible)
    }

    /// Verify the offered inner packet without installing it, consulting
    /// an existing body, or using the live position as a historical grant.
    pub fn inspect(&self, bytes: &[u8]) -> Result<GeneralEvidence, Error> {
        if bytes.len() > Wire::MAX_BYTES {
            return Err(Error::Record(signed::Error::Limit));
        }
        let Array(parts) = signed::decode(bytes)? else {
            return Err(Error::Malformed);
        };
        let checked = self
            .channel
            .inspect_packet(&parts, |_, _, _| true, false)?
            .ok_or(Error::Unauthorized)?;
        let kind = checked.kind();
        let discord = match checked.message.map(|m| m.content) {
            Some(Content::DiscordMirror(payload)) => Some(zeroize::Zeroizing::new(payload)),
            _ => None,
        };
        Ok(GeneralEvidence {
            event: checked.header.head.event,
            grant: checked.grant.clone(),
            sequence: checked.header.head.sequence,
            depth: checked.header.head.depth,
            previous: checked.header.previous,
            claims: checked
                .header
                .delta
                .into_iter()
                .map(|head| head.event)
                .collect(),
            record: checked.record.to_vec(),
            kind,
            discord,
        })
    }

    fn compose_post(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        content: Content,
    ) -> Result<Vec<u8>, Error> {
        if !roster.permits_general(grant) {
            return Err(Error::Unauthorized);
        }
        self.channel
            .compose_checked(grant, key, post, content, None)?
            .bytes()
            .map_err(|_| Error::Malformed)
    }

    pub fn stage<'a>(
        &'a mut self,
        roster: &'a Roster,
        bytes: &[u8],
        received: i64,
    ) -> Result<Post<'a>, Error> {
        let wire = Wire::wrap(bytes).ok_or(Error::Record(signed::Error::Limit))?;
        if roster.general_conversation() != Some(self.channel.history.conversation) {
            return Err(Error::Unauthorized);
        }
        let admission = self
            .channel
            .stage_roster(roster, &wire, received, false)?
            .ok_or(Error::Unauthorized)?;
        Ok(Post { admission })
    }

    /// Local replay only. The archive key authenticates the sealed packet,
    /// but never substitutes for the original author's signature. Once
    /// replay finishes, active readers must recheck the entire archive.
    pub fn restore(&mut self, bytes: &[u8], received: i64) -> Result<Post<'_>, Error> {
        let wire = Wire::wrap(bytes).ok_or(Error::Record(signed::Error::Limit))?;
        let admission = self.channel.stage(wire, received, |_, _, _| true)?;
        Ok(Post { admission })
    }

    pub fn contains(&self, id: &Id) -> bool {
        self.channel.has_body(id)
    }

    /// Files on General itself, excluding public channel posts.
    pub fn file(&self, id: &Id) -> Option<FileObject> {
        self.file_in(id, None)
    }

    fn visible(&self, id: &Id, kind: BodyKind) -> Option<(&Packet, u64)> {
        let history = &self.channel.history;
        let packet = self.channel.packets.get(id)?;
        let header = history.headers.get(id)?;
        if packet.kind != kind || header.witness_only || history.opaque.contains(id) {
            return None;
        }
        history.body(id)?;
        self.channel.relay(id)?;
        Some((packet, header.head.depth))
    }

    pub fn offers_channel(&self, roster: &Roster, scope: &Id) -> bool {
        self.check_channels(roster).is_ok()
            && self.visible(scope, BodyKind::ChannelCreate).is_some()
            && self.offers(roster, scope)
    }

    /// Resolve the signed key only at a visible position in this exact timeline.
    /// The caller separately checks current delivery authority for both events.
    pub fn file_in(&self, id: &Id, scope: Option<Id>) -> Option<FileObject> {
        let history = &self.channel.history;
        let kind = if scope.is_some() {
            BodyKind::ChannelFile
        } else {
            BodyKind::File
        };
        let (packet, depth) = self.visible(id, kind)?;
        if let Some(target) = &scope
            && self.visible(target, BodyKind::ChannelCreate)?.1 >= depth
        {
            return None;
        }
        match message(Profile::General, history.body(id)?, packet.created_ms)
            .ok()??
            .content
        {
            Content::File(target, file) if target == scope => Some(file),
            _ => None,
        }
    }

    /// Use the same verified positions as writer continuation. A missing
    /// document dependency does not invalidate a channel position.
    #[cfg(all(test, feature = "chat"))]
    fn note_edits(&self) -> Result<Vec<NoteEdit>, Error> {
        Ok(self.note_runs(None)?.unwrap().current(None)?.edits)
    }

    /// Read a projected row's ciphertext digest and plaintext size. Use `file`
    /// for authenticated lookup by event ID; an envelope is not evidence.
    pub fn attachment(post: &Envelope) -> Option<Blob> {
        if (post.chat != crate::GENERAL_CHAT && native_scope(&post.chat).is_none())
            || post.extensions.len() != 1
        {
            return None;
        }
        let blob: Blob =
            serde_json::from_value(post.extensions.get(PROJECTED_FILE)?.clone()).ok()?;
        (files::valid_filename(&post.text) && blob.size <= files::MAX_BYTES).then_some(blob)
    }

    /// The position signed by the author, independent of the epoch's range.
    pub fn sequence(&self, id: &Id) -> Option<u64> {
        self.channel
            .history
            .headers
            .get(id)
            .map(|h| h.head.sequence)
    }

    pub fn offers(&self, roster: &Roster, id: &Id) -> bool {
        roster.general_conversation() == Some(self.channel.history.conversation)
            && self.channel.packets.get(id).is_some_and(|p| {
                self.channel.permits_event(
                    roster,
                    &p.grant,
                    id,
                    self.channel.history.headers[id].head.sequence,
                    false,
                )
            })
            && self.channel.relay(id).is_some()
    }

    pub fn rows(&self) -> Result<Vec<Row>, Error> {
        self.channel.rows()
    }

    pub fn record_display(&mut self, id: Id) -> Result<(), super::super::DisplayError> {
        self.channel.record_display(id)
    }

    pub fn restore_bookmark(
        &mut self,
        mark: super::super::Bookmark,
    ) -> Result<(), super::super::DisplayError> {
        self.channel.restore_bookmark(mark)
    }

    pub fn displayed(
        &mut self,
        id: Id,
        key: &SigningKey,
    ) -> Result<Vec<u8>, super::super::DisplayError> {
        self.channel.displayed(id, key)
    }

    pub fn restore_display(
        &mut self,
        key: &SigningKey,
        bytes: &[u8],
    ) -> Result<(), super::super::DisplayError> {
        self.channel.restore_display(key, bytes)
    }
}
