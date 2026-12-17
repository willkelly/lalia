//! Per-conversation notes. Only this state machine decides who may edit,
//! which changes await handoff, and what a receipt actually establishes.

use crate::document::{Document, Edit, MISSING_DEPS, Position, Splice};
use crate::{Ack, Frame, Kind, LOCAL, MAX_ENVELOPE, Receipt, SAFE_CHAT, Send, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const ID: &str = "notes";
const SIM_EDITOR: &str = "mira";
pub const MAX_TEXT: usize = 16 * 1024;
const UNKNOWN: &str = "unknown document";
const PERMISSION: &str = "no permission to edit document";
const TOO_LARGE: &str = "note edit too large";
const TOKEN: &str = "invalid local edit token";

fn valid_token(token: &str) -> bool {
    (1..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Check the request before preparing a change on the chosen actor.
pub fn check_edit(
    document: &Document,
    text: &str,
    token: Option<&str>,
    last: Option<&str>,
    editable: bool,
) -> Result<(), &'static str> {
    // A retry against an old base could otherwise insert the same text twice.
    if token.is_some_and(|t| !valid_token(t) || Some(t) == last) {
        return Err(TOKEN);
    }
    if !editable {
        return Err(PERMISSION);
    }
    if text.len() > MAX_TEXT && text.len() >= document.text().len() {
        return Err(TOO_LARGE);
    }
    Ok(())
}

pub fn error_kind(error: &str) -> Option<&'static str> {
    match error {
        UNKNOWN => Some("unknown_document"),
        PERMISSION => Some("permission"),
        TOO_LARGE => Some("size"),
        TOKEN => Some("edit_token"),
        crate::document::BASE => Some("base"),
        crate::document::OFFSET => Some("offset"),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub chat: String,
    id: String,
    edit: Edit,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    chat: String,
    id: String,
    #[serde(deserialize_with = "Option::deserialize")]
    cursors: Option<[Position; 2]>,
    #[serde(flatten)]
    extensions: crate::Extensions,
}

// Separate from Note: even presence on a previously empty note must
// never create a journal entry or leak into a subsequent full save.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Selections {
    remote: BTreeMap<String, [Position; 2]>,
    local: BTreeMap<String, Outgoing>,
    serial: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Outgoing {
    base: u64,
    latest: Option<[Position; 2]>,
    sent: Option<[Position; 2]>,
    uncertain: bool,
    outstanding: Option<u64>,
}

impl Selections {
    pub(super) fn clear(&mut self) {
        self.remote.clear();
        self.local.retain(|_, local| {
            local.sent = None;
            local.uncertain = false;
            local.outstanding = None;
            local.latest.is_some()
        });
        // Keep the serial so a late response from the old route cannot
        // release a new selection, even for identical cursor bytes.
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Note {
    document: Document,
    // Local recovery evidence only; never part of the replicated Edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_edit: Option<String>,
    pending: BTreeSet<u64>,
    shared: u64,
    retained: u64,
    read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
    #[serde(flatten)]
    extensions: crate::Extensions,
}

/// A mutation integrates at most one change. Store only the change and
/// the handoff delta, even if many earlier edits are waiting offline.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteUpdate {
    chat: String,
    base: u64,
    edit: Option<Edit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_edit: Option<String>,
    queued: bool,
    settled: Option<u64>,
    shared: u64,
    retained: u64,
    read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
}

pub fn title<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| line.strip_prefix("# "))
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(fallback)
}

impl Note {
    fn awaiting(&self, revision: u64, change: &Change) -> bool {
        self.pending.first() == Some(&revision)
            && self.document.edit_at(revision) == Some(&change.edit)
    }

    fn send(&self, chat: &str, effects: &mut Vec<Send>) {
        // Changes can depend on one another. Wait for the previous one
        // to be durably accepted before releasing the next.
        if let Some(&revision) = self.pending.first() {
            effects.push(Send {
                frame: Frame::Note {
                    note: Change {
                        chat: chat.to_owned(),
                        id: ID.into(),
                        edit: self.document.edit_at(revision).unwrap().clone(),
                    },
                },
                attempt: revision,
                connection: 0,
            });
        }
    }

    fn check_size(&self, before: usize) -> Result<(), &'static str> {
        let after = self.document.text().len();
        if after > MAX_TEXT && after >= before {
            return Err(TOO_LARGE);
        }
        Ok(())
    }
}

impl State {
    fn local_editor(&self) -> &str {
        self.paired.as_ref().map_or(LOCAL, |p| &p.local)
    }

    fn remote_editor(&self) -> &str {
        self.paired.as_ref().map_or(SIM_EDITOR, |p| &p.remote)
    }

    pub(super) fn validate_notes(&self) -> Result<(), &'static str> {
        for (chat, note) in &self.notes {
            let local = self.local_editor();
            let remote = self.remote_editor();
            let doc = &note.document;
            if self.kind(chat).is_none()
                || note.last_edit.as_deref().is_some_and(|t| !valid_token(t))
                || (self.paired.is_some() && note.read_only)
                || (note.refused.is_some() && (self.paired.is_none() || note.pending.is_empty()))
                || (1..=doc.revision()).any(|i| {
                    let author = doc.author(i);
                    author != Some(local) && author != Some(remote)
                })
                || note.pending.iter().any(|&i| doc.author(i) != Some(local))
                || [note.shared, note.retained]
                    .into_iter()
                    .any(|i| i != 0 && (doc.author(i) != Some(local) || note.pending.contains(&i)))
            {
                return Err("invalid stored note or receipt");
            }
        }
        Ok(())
    }

    pub fn notes_equal(&self, other: &Self) -> bool {
        self.notes == other.notes
    }

    pub fn note_updates(&self, old: &Self) -> Vec<NoteUpdate> {
        let empty = Note::default();
        self.notes
            .iter()
            .filter_map(|(chat, n)| {
                let previous = old.notes.get(chat).unwrap_or(&empty);
                if n == previous {
                    return None;
                }
                let base = previous.document.revision();
                let revision = n.document.revision();
                Some(NoteUpdate {
                    chat: chat.clone(),
                    base,
                    edit: (revision > base).then(|| n.document.edit_at(revision).unwrap().clone()),
                    last_edit: n.last_edit.clone(),
                    queued: revision > base && n.pending.contains(&revision),
                    settled: previous.pending.difference(&n.pending).next().copied(),
                    shared: n.shared,
                    retained: n.retained,
                    read_only: n.read_only,
                    refused: n.refused.clone(),
                })
            })
            .collect()
    }

    pub fn restore_note(&mut self, update: NoteUpdate) -> Result<(), &'static str> {
        let n = self.notes.entry(update.chat).or_default();
        if n.document.revision() != update.base
            || n.shared > update.shared
            || n.retained > update.retained
            || (update.queued && update.edit.is_none())
            || update.last_edit.as_deref().is_some_and(|t| !valid_token(t))
        {
            return Err("invalid document journal order");
        }
        if let Some(edit) = update.edit {
            let author = edit.author.clone();
            if !n.document.apply(&author, edit)? {
                return Err("duplicate stored note edit");
            }
            if update.queued {
                n.pending.insert(n.document.revision());
            }
        }
        if let Some(rev) = update.settled
            && !n.pending.remove(&rev)
        {
            return Err("invalid stored note acknowledgment");
        }
        n.shared = update.shared;
        n.retained = update.retained;
        n.read_only = update.read_only;
        n.refused = update.refused;
        n.last_edit = update.last_edit;
        Ok(())
    }

    fn check_note(&self, chat: &str, id: &str) -> Result<(), &'static str> {
        if chat == SAFE_CHAT || id != ID || self.kind(chat).is_none() {
            return Err(UNKNOWN);
        }
        Ok(())
    }

    pub(super) fn select_note(
        &mut self,
        chat: &str,
        id: &str,
        base: u64,
        anchor: Option<usize>,
        head: Option<usize>,
        effects: &mut Vec<Send>,
    ) -> Result<(), &'static str> {
        self.check_note(chat, id)?;
        let empty = Note::default();
        let note = self.notes.get(chat).unwrap_or(&empty);
        if note.read_only {
            return Err(PERMISSION);
        }
        let latest = note.document.selection(base, anchor, head)?;
        if self.paired.is_some() {
            let local = self.selections.local.entry(chat.into()).or_default();
            local.latest = latest;
            local.base = base;
            if self.full() {
                self.send_selection(chat, effects);
            }
        }
        Ok(())
    }

    pub(super) fn resume_selections(&mut self, effects: &mut Vec<Send>) {
        for chat in self.selections.local.keys().cloned().collect::<Vec<_>>() {
            self.send_selection(&chat, effects);
        }
    }

    fn send_selection(&mut self, chat: &str, effects: &mut Vec<Send>) {
        let Some(local) = self.selections.local.get_mut(chat) else {
            return;
        };
        // A cursor may name an insertion in a pending edit. Wait only
        // for edits through its base. Blur has no such dependency.
        if local.outstanding.is_some()
            || (!local.uncertain && local.latest == local.sent)
            || (local.latest.is_some()
                && self
                    .notes
                    .get(chat)
                    .and_then(|n| n.pending.first())
                    .is_some_and(|&rev| rev <= local.base))
        {
            return;
        }
        self.selections.serial += 1;
        local.outstanding = Some(self.selections.serial);
        effects.push(Send {
            frame: Frame::Selection {
                selection: Selection {
                    chat: chat.into(),
                    id: ID.into(),
                    cursors: local.latest.clone(),
                    extensions: Default::default(),
                },
            },
            attempt: self.selections.serial,
            connection: self.connection,
        });
    }

    pub(super) fn finish_selection(
        &mut self,
        selection: Selection,
        attempt: u64,
        accepted: bool,
        effects: &mut Vec<Send>,
    ) {
        if let Some(local) = self.selections.local.get_mut(&selection.chat)
            && local.outstanding == Some(attempt)
        {
            local.outstanding = None;
            let changed = local.latest != selection.cursors;
            local.uncertain = !accepted;
            if accepted {
                local.sent = selection.cursors;
            }
            // Release coalesced changes immediately. A failed handoff is
            // retryable on new input, not a reason to spin on the same link.
            if changed {
                self.send_selection(&selection.chat, effects);
            }
        }
    }

    /// Called only for the active authenticated connection. Return whether
    /// the visible offsets changed, retaining new identities even at a tie.
    pub fn receive_selection(&mut self, selection: Selection) -> Result<bool, Ack> {
        self.check_receive(&selection.chat, None)?;
        let Selection {
            chat, id, cursors, ..
        } = selection;
        if self.paired.is_none() || self.check_note(&chat, &id).is_err() {
            return Err(Ack::Rejected {
                reason: UNKNOWN.into(),
            });
        }
        let Some(cursors) = cursors else {
            return Ok(self.selections.remote.remove(&chat).is_some());
        };
        let empty = Note::default();
        let doc = &self.notes.get(&chat).unwrap_or(&empty).document;
        let offsets = doc.offsets(&cursors).ok_or_else(|| Ack::Rejected {
            reason: "invalid selection cursors".into(),
        })?;
        let previous = self.selections.remote.insert(chat, cursors);
        Ok(previous.as_ref().and_then(|old| doc.offsets(old)) != Some(offsets))
    }

    pub(super) fn edit_note(
        &mut self,
        chat: &str,
        id: &str,
        base: u64,
        text: &str,
        edit_token: Option<String>,
        effects: &mut Vec<Send>,
    ) -> Result<(), &'static str> {
        self.check_note(chat, id)?;
        let author = self.local_editor().to_owned();
        let mut n = self.notes.get(chat).cloned().unwrap_or_default();
        check_edit(
            &n.document,
            text,
            edit_token.as_deref(),
            n.last_edit.as_deref(),
            !n.read_only,
        )?;
        let Some(edit) = n.document.edit(&author, base, text)? else {
            if n.last_edit != edit_token {
                n.last_edit = edit_token;
                self.notes.insert(chat.into(), n);
            }
            return Ok(());
        };
        if self.paired.is_some() {
            let frame = Frame::Note {
                note: Change {
                    chat: chat.into(),
                    id: id.into(),
                    edit,
                },
            };
            if serde_json::to_vec(&frame).map_err(|_| TOO_LARGE)?.len() > MAX_ENVELOPE {
                return Err(TOO_LARGE);
            }
        }
        n.last_edit = edit_token;
        n.pending.insert(n.document.revision());
        if self.full() && self.paired.is_some() && n.pending.len() == 1 {
            n.send(chat, effects);
        }
        self.notes.insert(chat.into(), n);
        Ok(())
    }

    pub(super) fn simulate_edit(
        &mut self,
        chat: &str,
        id: &str,
        author: &str,
        splice: Splice,
    ) -> Result<(), &'static str> {
        self.check_note(chat, id)?;
        if self.paired.is_some() || author != SIM_EDITOR {
            return Err(PERMISSION);
        }
        let mut n = self.notes.get(chat).cloned().unwrap_or_default();
        let before = n.document.text().len();
        if splice.insert.len() > MAX_TEXT {
            return Err(TOO_LARGE);
        }
        if n.document
            .splice(author, splice.at, splice.delete, &splice.insert)?
            .is_some()
        {
            n.check_size(before)?;
            self.notes.insert(chat.into(), n);
        }
        Ok(())
    }

    pub(super) fn note_access(
        &mut self,
        chat: &str,
        id: &str,
        editable: bool,
    ) -> Result<(), &'static str> {
        self.check_note(chat, id)?;
        if self.paired.is_some() {
            return Err(PERMISSION);
        }
        if !editable || self.notes.contains_key(chat) {
            self.notes.entry(chat.into()).or_default().read_only = !editable;
        }
        Ok(())
    }

    pub(super) fn note_receipt(
        &mut self,
        chat: &str,
        id: &str,
        revision: u64,
        kind: Receipt,
    ) -> Result<(), &'static str> {
        self.check_note(chat, id)?;
        if self.paired.is_some() {
            return Err(PERMISSION);
        }
        let n = self.notes.get_mut(chat).ok_or("unknown local revision")?;
        if n.document.author(revision) != Some(LOCAL) {
            return Err("unknown local revision");
        }
        match kind {
            Receipt::Peer => n.shared = n.shared.max(revision),
            Receipt::History => n.retained = n.retained.max(revision),
            Receipt::Device => return Err("invalid note receipt"),
        }
        n.pending.remove(&revision);
        Ok(())
    }

    pub fn receive_note(&self, change: Change) -> Result<Self, Ack> {
        self.check_receive(&change.chat, None)?;
        let Some(peer) = &self.paired else {
            return Err(Ack::Rejected {
                reason: PERMISSION.into(),
            });
        };
        if !peer.allows(&change.chat) || change.id != ID {
            return Err(Ack::Rejected {
                reason: UNKNOWN.into(),
            });
        }
        let mut next = self.clone();
        let n = next.notes.entry(change.chat).or_default();
        n.document
            .apply(&peer.remote, change.edit)
            .map_err(|reason| {
                if reason == MISSING_DEPS {
                    Ack::Deferred {
                        reason: reason.into(),
                    }
                } else {
                    Ack::Rejected {
                        reason: reason.into(),
                    }
                }
            })?;
        Ok(next)
    }

    pub(super) fn send_notes(&self, effects: &mut Vec<Send>) {
        if self.paired.is_some() {
            for (chat, n) in &self.notes {
                if chat != SAFE_CHAT {
                    n.send(chat, effects);
                }
            }
        }
    }

    pub(super) fn retry_notes(&mut self, effects: &mut Vec<Send>) {
        for chat in std::mem::take(&mut self.deferred_notes) {
            self.notes[&chat].send(&chat, effects);
        }
    }

    pub fn note_error<'a>(&self, input: &'a crate::Input) -> Option<&'a str> {
        let crate::Input::Handoff {
            send:
                Send {
                    frame: Frame::Note { note },
                    attempt,
                    ..
                },
            response: Some(Ack::Rejected { reason }),
        } = input
        else {
            return None;
        };
        let local = self.notes.get(&note.chat)?;
        (local.awaiting(*attempt, note) && local.refused.as_ref() != Some(reason)).then_some(reason)
    }

    pub(super) fn handoff_note(
        &mut self,
        note: Change,
        revision: u64,
        response: Option<Ack>,
        effects: &mut Vec<Send>,
    ) -> Result<(), &'static str> {
        let full = self.full();
        let n = self.notes.get_mut(&note.chat).ok_or(UNKNOWN)?;
        if !n.awaiting(revision, &note) {
            return Ok(());
        }
        match response {
            Some(Ack::Accepted { history, .. }) => {
                n.refused = None;
                n.shared = revision;
                if history {
                    n.retained = revision;
                }
                n.pending.remove(&revision);
                self.deferred_notes.remove(&note.chat);
                if full {
                    n.send(&note.chat, effects);
                    self.send_selection(&note.chat, effects);
                }
            }
            Some(Ack::Rejected { reason }) => {
                // Newer changes may depend on this edit. Keep the local
                // branch intact, pending until a compatible peer connects.
                n.refused = Some(reason);
                self.deferred_notes.remove(&note.chat);
            }
            _ if full => {
                self.deferred_notes.insert(note.chat);
            }
            _ => {}
        }
        Ok(())
    }

    pub fn note_views(&self, previous: &mut BTreeMap<String, u64>) -> Vec<Value> {
        let empty = Note::default();
        let mut dms = self.chats().iter().filter(|c| c.kind == Kind::Dm);
        let label = dms
            .next()
            .map(|c| c.name.strip_prefix('@').unwrap_or(&c.name))
            .filter(|s| !s.is_empty() && dms.next().is_none());
        let remote = self.remote_editor();
        let (me, other) = if self.paired.is_some() {
            (
                "You",
                label.unwrap_or_else(|| remote.get(..8).unwrap_or(remote)),
            )
        } else {
            (LOCAL, remote)
        };
        self.chats()
            .iter()
            .filter(|chat| chat.id != SAFE_CHAT)
            .map(|chat| {
                let note = self.notes.get(&chat.id).unwrap_or(&empty);
                let rev = note.document.revision();
                let base = previous.insert(chat.id.clone(), rev).unwrap_or(rev);
                let splices = note
                    .document
                    .splices_since(base)
                    .expect("validated plain-text changes");
                let editors = if note.read_only {
                    vec![other]
                } else {
                    vec![me, other]
                };
                let selections: Vec<_> = self
                    .selections
                    .remote
                    .get(&chat.id)
                    .and_then(|cursors| note.document.offsets(cursors))
                    .map(|[anchor, head]| json!({"member":other, "anchor":anchor, "head":head}))
                    .into_iter()
                    .collect();
                let mut view = json!({
                    "chat": chat.id, "id": ID, "title": title(note.document.text(), if self.paired.is_some() { "Notes" } else { "Meetup notes" }),
                    "text": note.document.text(), "revision": rev,
                    "saved": true, "pending": !note.pending.is_empty(),
                    "shared": note.shared, "retained": note.retained,
                    "editable": !note.read_only, "editors": editors, "edit_tokens": true,
                    "selections": selections,
                    "from": base, "splices": splices,
                });
                if let Some(reason) = &note.refused {
                    view["refused"] = json!(reason);
                }
                if let Some(token) = &note.last_edit {
                    view["last_edit"] = json!(token);
                }
                view
            })
            .collect()
    }
}
