//! Acknowledge inputs and release effects only after their durable commit.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    num::NonZeroUsize,
    ops::Range,
    path::Path,
};

use crate::{
    Ack, Envelope, Frame, Input, Peer, Row, Send, State,
    store::{PENDING_LIMIT, Store},
};
use lalia_core::{MAX_ENVELOPE, SAFE_CHAT, safe::Wire, signed::Digest};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

fn valid_file_id(id: &str) -> bool {
    id.len() <= 1024 && !id.contains(char::is_control)
}

fn attachment_id(id: &str) -> String {
    format!("file-{}", blake3::hash(id.as_bytes()))
}

// Chat -> authenticated sender -> file ID -> stable position in State::rows.
type AttachmentPosts = BTreeMap<String, BTreeMap<String, BTreeMap<String, usize>>>;

// Hold authenticated but opaque or conflicting statements. The sender
// retains responsibility for delivery until a live exchange confirms it.
type PendingText = BTreeMap<Digest, Wire>;

fn pending_wire(entry: &RawValue) -> Option<Wire> {
    let raw = entry.get();
    // Derived struct deserialization also accepts positional arrays.
    if raw.len() > MAX_ENVELOPE || !raw.starts_with('{') {
        return None;
    }
    serde_json::from_str(raw).ok()
}

#[derive(Default)]
pub struct Driver {
    state: State,
    store: Option<Store>,
    rev: u64,
    writes: u64,
    peer: Option<Peer>,
    // Keep an empty channel accessible to drafts after the route changes.
    show_safe_chat: bool,
    pending_text: Option<PendingText>,
    simulated_endpoint: Option<&'static str>,
    limit: Option<NonZeroUsize>,
    changed: BTreeSet<usize>,
    attachments: AttachmentPosts,
    note_revisions: BTreeMap<String, u64>,
    notice: Option<String>,
    storage_error: Option<String>,
}

struct Page {
    chat: String,
    range: Range<usize>,
}

enum CommandError {
    InvalidPage,
    UnknownCursor,
    AlreadyPaired,
    Message(String),
}

impl CommandError {
    fn details(&self) -> (&str, Option<&'static str>) {
        match self {
            Self::InvalidPage => (
                "expected a positive limit and, for a page, a chat and exactly one of before, through or after",
                Some("invalid_page"),
            ),
            Self::UnknownCursor => ("unknown history cursor", Some("unknown_cursor")),
            Self::AlreadyPaired => ("already_paired", Some("already_paired")),
            Self::Message(message) => (message, lalia_core::notes::error_kind(message)),
        }
    }
}

impl From<&str> for CommandError {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}

// Ignoring unrelated fields lets us correlate an error even if a JSON
// string contains an unpaired UTF-16 surrogate and cannot become a String.
#[derive(Deserialize)]
struct Correlation {
    seq: u64,
}

impl Driver {
    pub(crate) fn start_simulated_chat(&self, directory: &Peer, endpoint: &'static str) -> Self {
        Self {
            state: State::simulated(directory),
            simulated_endpoint: Some(endpoint),
            rev: self.rev,
            ..Self::default()
        }
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        Self::load(path, None)
    }

    pub fn paired(path: &Path, peer: Peer) -> io::Result<Self> {
        Self::load(path, Some(peer))
    }

    fn load(path: &Path, peer: Option<Peer>) -> io::Result<Self> {
        let (store, saved) = Store::open(path, peer.as_ref())?;
        let state = match &peer {
            Some(peer) => peer.restore(saved),
            None => saved.step(Input::Restarted).map(|(state, _)| state),
        }
        .map_err(io::Error::other)?;
        let mut driver = Self {
            pending_text: Some(PendingText::new()),
            store: Some(store),
            peer,
            ..Self::default()
        };
        driver.install(state);
        if driver
            .peer
            .as_ref()
            .is_some_and(|peer| peer.allows(SAFE_CHAT))
        {
            driver.pending_text = driver.reopen_pending();
            driver.show_safe_chat |= driver.pending_text.as_ref().is_some_and(|p| !p.is_empty());
        }
        Ok(driver)
    }

    fn reopen_pending(&mut self) -> Option<PendingText> {
        let peer = self.peer.as_ref()?;
        let mut pending = PendingText::new();
        let Some(bytes) = self.store.as_ref()?.pending_text().ok()? else {
            return Some(pending);
        };
        // Parse each object independently, without collapsing duplicate keys.
        // A bad entry freezes the file but needn't hide valid neighbors.
        let entries: Vec<&RawValue> = serde_json::from_slice(&bytes).ok()?;
        if entries.len() > PENDING_LIMIT {
            return None;
        }
        if entries.is_empty() {
            return Some(pending);
        }
        let mut candidate = self.state.clone();
        let mut damaged = false;
        let mut retire = false;
        for entry in entries {
            let Some(wire) = pending_wire(entry) else {
                damaged = true;
                continue;
            };
            match peer.reopen_safe(&mut candidate, &wire) {
                Ok(None) => retire = true,
                Ok(Some(id)) => {
                    damaged |= pending.insert(id, wire).is_some();
                }
                Err(_) => damaged = true,
            }
        }
        // Commit once, before replacing the inbox. A crash between these
        // steps leaves verified replays, which need no second chat write.
        if retire {
            self.commit(candidate).ok()?;
            if !damaged {
                self.store
                    .as_mut()?
                    .save_pending_text(pending.values())
                    .ok()?;
            }
        }
        (!damaged).then_some(pending)
    }

    pub fn online(&self) -> bool {
        self.state.online()
    }

    pub fn safe_posts(&self) -> impl Iterator<Item = &Row> {
        self.state
            .rows()
            .iter()
            .filter(|row| row.chat() == SAFE_CHAT)
    }

    /// Only successful durable changes count, not snapshots or replays.
    pub fn writes(&self) -> u64 {
        self.writes
    }

    // Only paired endpoints repair collisions. A valid file ID contains no
    // NUL, so a fallback cannot hash the primary input of another offer.
    fn attachment_ids(&self, file: &str) -> impl Iterator<Item = String> {
        let slots = if self.peer.is_some() { 8 } else { 0 };
        std::iter::once(attachment_id(file)).chain((1..=slots).map(move |slot| {
            let mut hash = blake3::Hasher::new();
            hash.update(&[0, slot]).update(file.as_bytes());
            format!("file-{}", hash.finalize())
        }))
    }

    /// Reconcile two independent durable stores. A crash after committing an
    /// offer but before submitting its post is repaired on open. Never restamp
    /// an existing row, even on a repeated offer or after a lost response.
    pub fn post_attachments<'a>(
        &mut self,
        offers: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
        timestamp: i64,
    ) -> Result<Vec<Send>, String> {
        let peer = self.peer.as_ref().ok_or("no paired endpoint")?;
        let mut occupied = None;
        let mut candidate = None;
        let mut sends = vec![];
        for (chat, file, filename) in offers {
            if !valid_file_id(file) || self.attachment_post(chat, peer.local_id(), file).is_some() {
                continue;
            }
            // Only repair missing posts. Never infer a link from an occupied
            // ID alone, or give a rejected post another identity.
            let existing = occupied.get_or_insert_with(|| {
                self.state
                    .rows()
                    .iter()
                    .map(|row| (row.chat(), row.message().id.as_str()))
                    .collect::<BTreeSet<_>>()
            });
            let Some(id) = self
                .attachment_ids(file)
                .find(|id| !existing.contains(&(chat, id.as_str())))
            else {
                continue;
            };
            let input = Input::Submit {
                message: Envelope {
                    chat: chat.into(),
                    id,
                    text: filename.into(),
                    reply: None,
                    ts: Some(timestamp),
                    extensions: BTreeMap::from([(Envelope::FILE_ID.into(), json!(file))]),
                },
            };
            if peer.check(&input).is_err() {
                continue;
            }
            let Ok((next, effects)) = candidate.as_ref().unwrap_or(&self.state).step(input) else {
                continue;
            };
            candidate = Some(next);
            sends.extend(effects);
        }
        if let Some(next) = candidate {
            self.commit(next)?;
        }
        Ok(sends)
    }

    /// Insert a fixture through the same transaction and history index as
    /// other messages. Only the simulator can choose its author.
    pub(crate) fn simulate_attachment(
        &mut self,
        chat: &str,
        author: &str,
        file: &str,
        filename: &str,
        ts: i64,
    ) -> Result<(), String> {
        if self.peer.is_some() {
            return Err("paired endpoint".into());
        }
        let mut message = Envelope {
            chat: chat.into(),
            id: attachment_id(file),
            text: filename.into(),
            reply: None,
            ts: Some(ts),
            extensions: BTreeMap::from([(Envelope::FILE_ID.into(), json!(file))]),
        };
        self.apply(
            if author == self.simulated_endpoint.unwrap_or(lalia_core::LOCAL) {
                Input::Submit { message }
            } else {
                message.id = format!("{author}:{}", message.id);
                Input::Incoming {
                    author: author.into(),
                    message,
                }
            },
        )?;
        Ok(())
    }

    fn attachment_key<'a>(&'a self, row: &'a Row) -> Option<(&'a str, &'a str)> {
        let id = row.message().extensions.get(Envelope::FILE_ID)?.as_str()?;
        // The sender comes from authenticated routing, never an extension.
        let sender = if row.author() == lalia_core::LOCAL {
            self.peer
                .as_ref()
                .map(Peer::local_id)
                .or(self.simulated_endpoint)
                .unwrap_or(lalia_core::LOCAL)
        } else {
            row.author()
        };
        Some((sender, id))
    }

    // Neither the envelope nor its author changes after a row is appended.
    fn index_attachments(&mut self, first: usize) {
        for (i, row) in self.state.rows().iter().enumerate().skip(first) {
            let Some((sender, id)) = self.attachment_key(row) else {
                continue;
            };
            let post = row.message().id.as_str();
            let wire_id = if row.author() == lalia_core::LOCAL {
                Some(post)
            } else {
                post.strip_prefix(sender).and_then(|s| s.strip_prefix(':'))
            };
            if valid_file_id(id)
                && wire_id
                    .is_some_and(|wire| self.attachment_ids(id).any(|candidate| wire == candidate))
            {
                let (sender, id) = (sender.to_owned(), id.to_owned());
                self.attachments
                    .entry(row.chat().to_owned())
                    .or_default()
                    .entry(sender)
                    .or_default()
                    .entry(id)
                    .or_insert(i);
            }
        }
    }

    pub(crate) fn attachment_post(&self, chat: &str, sender: &str, id: &str) -> Option<&Row> {
        let i = self.attachments.get(chat)?.get(sender)?.get(id)?;
        Some(&self.state.rows()[*i])
    }

    /// Join cards against the whole history, not just the current page.
    /// A remote post and its offer can arrive independently, in either order.
    pub fn link_attachments(&self, snapshot: &mut Value) {
        let Some(cards) = snapshot["files"].as_array_mut().filter(|c| !c.is_empty()) else {
            return;
        };
        let mut missing = false;
        for card in cards {
            let key = (
                card["chat"].as_str(),
                card["sender"].as_str(),
                card["id"].as_str(),
            );
            if let (Some(chat), Some(sender), Some(id)) = key
                && let Some(row) = self.attachment_post(chat, sender, id)
            {
                card["post_id"] = json!(row.message().id);
                card["ts"] = json!(row.message().ts);
                if row.rejection().is_some() {
                    card["post_rejected"] = json!(true);
                }
            } else if card["outgoing"] == true {
                missing = true;
            }
        }
        if missing && !self.state.text_only() && snapshot["file_error"].is_null() {
            snapshot["file_error"] = json!("file_post_failed");
        }
    }

    fn row_view(&self, row: &Row) -> Value {
        let mut view = row.view();
        if let Some((sender, id)) = self.attachment_key(row)
            && let Some(post) = self.attachment_post(row.chat(), sender, id)
            && post.message().id == row.message().id
        {
            view["file"] = json!({"sender":sender,"id":id});
        }
        view
    }

    pub fn apply(&mut self, mut input: Input) -> Result<Vec<Send>, String> {
        if let Some(peer) = &self.peer {
            peer.filter(&mut input);
        }
        let ephemeral = matches!(input, Input::Disconnected) || input.is_selection();
        let notice = self
            .state
            .reaction_error(&input)
            .map(|reason| format!("Reaction refused: {reason}"))
            .or_else(|| {
                self.state
                    .note_error(&input)
                    .map(|reason| format!("Note edit refused: {reason}"))
            });
        let (candidate, sends) = self.state.step(input)?;
        if ephemeral {
            // A restart already maps every interrupted send to queued.
            // Dropping the route must work even when the disk is full.
            self.install(candidate);
        } else {
            self.commit(candidate)?;
        }
        if notice.is_some() {
            self.notice = notice;
        }
        Ok(sends)
    }

    pub fn receive(&mut self, message: Envelope) -> Result<Ack, String> {
        self.receive_frame(Frame::Post(message))
    }

    pub fn receive_frame(&mut self, frame: Frame) -> Result<Ack, String> {
        self.receive_update(frame).map(|(ack, _)| ack)
    }

    pub fn receive_safe(&mut self, wire: Wire) -> Result<(Ack, bool), String> {
        let peer = self.peer.as_ref().ok_or("no paired endpoint")?;
        let result = peer.receive_safe(&self.state, wire.clone());
        if let Err(ack @ Ack::Deferred { .. }) = &result
            && self.online()
            && peer.allows(SAFE_CHAT)
            && let Some(id) = peer.pending_safe_id(&wire)
            && let Some(pending) = &mut self.pending_text
            && !pending.contains_key(&id)
            && pending.len() < PENDING_LIMIT
            && let Some(store) = &mut self.store
        {
            if store
                .save_pending_text(pending.values().chain([&wire]))
                .is_ok()
            {
                pending.insert(id, wire);
                self.show_safe_chat = true;
            } else {
                // Disable further replacements until reopen. This is still
                // a deferral, not a chat save failure that closes the route.
                self.pending_text = None;
            }
            return Ok((ack.clone(), true));
        }
        self.commit_received(Ack::ACCEPTED, result)
    }

    pub fn pending_parent(&self, frame: &Frame) -> Option<lalia_core::PendingParent<'_>> {
        self.state.pending_parent(frame)
    }

    /// A changed remote selection needs a snapshot but is not a write
    /// (in particular, it is not evidence of storage recovery).
    pub fn receive_update(&mut self, frame: Frame) -> Result<(Ack, bool), String> {
        let peer = self.peer.as_ref().ok_or("no paired endpoint")?;
        let (ack, result) = match frame {
            Frame::Selection { selection } => {
                return Ok(match self.state.receive_selection(selection) {
                    Ok(changed) => (Ack::ACCEPTED, changed),
                    Err(response) => (response, false),
                });
            }
            Frame::Post(message) => (
                peer.acknowledgment(&message.chat),
                peer.receive(&self.state, message),
            ),
            Frame::Reaction { reaction } => {
                (Ack::ACCEPTED, peer.receive_reaction(&self.state, reaction))
            }
            Frame::Preview { preview } => {
                (Ack::ACCEPTED, peer.receive_preview(&self.state, preview))
            }
            Frame::Note { note } => (
                peer.acknowledgment(&note.chat),
                self.state.receive_note(note),
            ),
        };
        self.commit_received(ack, result)
    }

    fn commit_received(
        &mut self,
        ack: Ack,
        result: Result<State, Ack>,
    ) -> Result<(Ack, bool), String> {
        match result {
            Ok(candidate) => {
                let before = self.writes;
                self.commit(candidate)?;
                Ok((ack, before != self.writes))
            }
            Err(response) => Ok((response, false)),
        }
    }

    fn commit(&mut self, candidate: State) -> Result<(), String> {
        if let Some(store) = &mut self.store {
            match store.save(&self.state, &candidate) {
                Ok(true) => {
                    self.writes += 1;
                    self.storage_error = None;
                }
                Ok(false) => {}
                Err(error) => {
                    let error = error.to_string();
                    self.storage_error = Some(error.clone());
                    return Err(error);
                }
            }
        }
        self.install(candidate);
        Ok(())
    }

    fn install(&mut self, candidate: State) {
        let first = self.state.rows().len();
        self.show_safe_chat |= candidate.text_only()
            || candidate.rows()[first..]
                .iter()
                .any(|row| row.chat() == SAFE_CHAT);
        if self.limit.is_some() {
            for (i, (old, new)) in self.state.rows().iter().zip(candidate.rows()).enumerate() {
                if old != new {
                    self.changed.insert(i);
                }
            }
            self.changed.extend(first..candidate.rows().len());
        }
        self.state = candidate;
        self.index_attachments(first);
    }

    pub fn snapshot(&mut self, seq: Option<u64>, error: Option<String>) -> Value {
        let error = match (seq, error) {
            (None, None) => self.notice.take(),
            (_, error) => error,
        };
        self.render(seq, error.map(CommandError::Message), None)
    }

    fn history(&mut self, command: &Value) -> Result<Option<Page>, CommandError> {
        use CommandError::{InvalidPage, UnknownCursor};

        let limit = command
            .get("limit")
            .map(NonZeroUsize::deserialize)
            .transpose()
            .map_err(|_| InvalidPage)?;
        let before = command.get("before");
        let through = command.get("through");
        let after = command.get("after");
        let id = match (before, through, after) {
            (None, None, None) if command.get("chat").is_none() => {
                self.limit = limit;
                return Ok(None);
            }
            (Some(id), None, None) | (None, Some(id), None) | (None, None, Some(id)) => {
                id.as_str().ok_or(InvalidPage)?
            }
            _ => return Err(InvalidPage),
        };
        let limit = limit.ok_or(InvalidPage)?.get();
        let chat = command["chat"].as_str().ok_or(InvalidPage)?;
        let index = self
            .state
            .rows()
            .iter()
            .filter(|row| row.chat() == chat)
            .position(|row| row.message().id == id)
            .ok_or(UnknownCursor)?;
        let range = if after.is_some() {
            let start = index + 1;
            start..start.saturating_add(limit)
        } else {
            let end = index + usize::from(through.is_some());
            end.saturating_sub(limit)..end
        };
        Ok(Some(Page {
            chat: chat.into(),
            range,
        }))
    }

    pub(crate) fn next_rev(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }

    fn render(
        &mut self,
        seq: Option<u64>,
        error: Option<CommandError>,
        page: Option<Page>,
    ) -> Value {
        let rev = self.next_rev();
        let rows = self.state.rows();
        let chats: Vec<_> = self
            .state
            .chats()
            .iter()
            .filter(|chat| self.show_safe_chat || chat.id != SAFE_CHAT)
            .collect();
        let mut response = json!({
            "rev": rev, "seq": seq, "error": null,
            "online": self.online(), "simulated": self.peer.is_none(),
            "chats": chats,
            "docs": self.state.note_views(&mut self.note_revisions),
        });
        if let Some(error) = error {
            let (message, kind) = error.details();
            response["error"] = json!(message);
            if let Some(kind) = kind {
                response["error_kind"] = json!(kind);
            }
        }
        if self.peer.is_some() {
            response["reactions"] = json!(true);
            match &self.pending_text {
                None => response["safe_pending_error"] = json!(true),
                Some(pending) if !pending.is_empty() => {
                    response["safe_pending"] = json!(pending.len())
                }
                _ => {}
            }
        }
        if let Some(error) = &self.storage_error {
            response["storage_error"] = json!(error);
        }
        if let Some(store) = &self.store
            && store.quarantined() > 0
        {
            response["safe_quarantined"] = json!(store.quarantined());
        }
        if page.is_some() || self.limit.is_some() {
            let mut totals: BTreeMap<&str, usize> =
                chats.iter().map(|c| (c.id.as_str(), 0)).collect();
            let mut indices = BTreeMap::new();
            for row in rows {
                let count = totals.entry(row.chat()).or_default();
                indices.insert((row.chat(), &row.message().id), (*count, row));
                *count += 1;
            }
            let mut ranges = BTreeMap::new();
            let mut windows = BTreeMap::new();
            for (chat, total) in totals {
                let range = match (&page, self.limit) {
                    (Some(page), _) if page.chat == chat => page.range.clone(),
                    (None, Some(limit)) => total.saturating_sub(limit.get())..total,
                    _ => continue,
                };
                windows.insert(chat, json!({"start":range.start,"total":total}));
                ranges.insert(chat, range);
            }
            let mut visible = vec![];
            let mut extra = vec![];
            for (i, row) in rows.iter().enumerate() {
                let (index, _) = indices[&(row.chat(), &row.message().id)];
                let output = if ranges
                    .get(row.chat())
                    .is_some_and(|range| range.contains(&index))
                {
                    &mut visible
                } else if self.changed.contains(&i) || row.unfinished() {
                    &mut extra
                } else {
                    continue;
                };
                let mut view = self.row_view(row);
                view["index"] = json!(index);
                if let Some(target) = &row.message().reply {
                    // Paired and simulated histories require the parent
                    // to precede the reply in this chat, even on restore.
                    // The index covers the full history, not just this page.
                    let (_, parent) = indices[&(row.chat(), target)];
                    view["quoted"] = json!({"author":parent.author(),"text":parent.message().text});
                }
                output.push(view);
            }
            response["windows"] = json!(windows);
            response["rows"] = Value::Array(visible);
            response["extra"] = Value::Array(extra);
        } else {
            response["rows"] = Value::Array(rows.iter().map(|row| self.row_view(row)).collect());
        }
        self.changed.clear();
        response
    }

    pub fn line(&mut self, bytes: &[u8]) -> (Value, Vec<Send>) {
        self.line_with_signer(bytes, |_| Ok(()))
    }

    /// Sign a local safe post before checking its encoded size or committing
    /// it. The private device key stays in the peer process.
    pub fn line_with_signer(
        &mut self,
        bytes: &[u8],
        sign: impl FnOnce(&mut Envelope) -> Result<(), &'static str>,
    ) -> (Value, Vec<Send>) {
        let mut seq = None;
        let mut page = None;
        let result = serde_json::from_slice::<Value>(bytes)
            .map_err(|e| {
                seq = serde_json::from_slice::<Correlation>(bytes)
                    .ok()
                    .map(|c| c.seq);
                CommandError::Message(e.to_string())
            })
            .and_then(|command| {
                if !command["seq"].is_null() {
                    seq = Some(command["seq"].as_u64().ok_or("invalid seq")?);
                }
                if command["op"] == "snapshot" {
                    page = self.history(&command)?;
                    return Ok(vec![]);
                }
                if (self.peer.is_some() || self.simulated_endpoint.is_some())
                    && matches!(
                        command["op"].as_str(),
                        Some("invite_inspect" | "invite_accept")
                    )
                {
                    return Err(CommandError::AlreadyPaired);
                }
                let mut input = serde_json::from_value(command)
                    .map_err(|e| CommandError::Message(e.to_string()))?;
                if let Some(peer) = &self.peer {
                    if let Input::Submit { message } = &mut input
                        && message.chat == SAFE_CHAT
                    {
                        sign(message)?;
                    }
                    peer.check(&input)?;
                    if let Input::Submit { message } = &input
                        && message.id.strip_prefix("file-").is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        return Err("reserved attachment post ID".into());
                    }
                }
                self.apply(input).map_err(CommandError::Message)
            });
        // Even without a seq this is a command response, never a notice.
        match result {
            Ok(sends) => (self.render(seq, None, page), sends),
            Err(error) => (self.render(seq, Some(error), None), vec![]),
        }
    }
}
