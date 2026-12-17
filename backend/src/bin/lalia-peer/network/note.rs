//! The journal owns the edits. This projection can be discarded and
//! rebuilt whenever a removal changes the set of authorized changes.
use super::{
    Ack, BTreeMap, BTreeSet, Chat, Directory, Envelope, History, Id, Key, Origin, Result,
    SigningKey, Zeroizing, invalid, io, now,
};
#[cfg(target_os = "linux")]
use crate::network::{Journal, Store};
use lalia::network_log::{
    MAX_NOTE_COPY, NOTE_COPY as COPY,
    tag::{LOCAL_DOCUMENT_EDIT, LOCAL_EDIT},
};
use lalia_core::{
    GENERAL_CHAT,
    document::{Document, Waiting},
    history::channel::{NoteBoundary, NoteEdit, NotePrefix, NoteRuns},
    notes,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const DEFAULT: &str = "notes";
const MAX_DOCUMENTS: usize = 32;
const MAX_STARTED: usize = MAX_DOCUMENTS / 2;
const MAX_OPERATIONS: usize = NotePrefix::OPERATIONS;
const MAX_ALTERNATIVES: usize = 8;
#[path = "note_runs.rs"]
mod runs;

#[derive(Clone, Copy)]
struct Position {
    actor: (Id, u64),
    sequence: u64,
    hash: Id,
    operations: usize,
}

impl Position {
    fn read(change: &NoteEdit) -> Option<Self> {
        let (branch, sequence, hash, operations) = change
            .edit
            .network_position(&hex::encode(change.endpoint))?;
        Some(Self {
            actor: (change.endpoint, branch),
            sequence,
            hash,
            operations,
        })
    }
}

fn copy_path(checkpoint: &Path, document: &str) -> PathBuf {
    if document == DEFAULT {
        checkpoint.with_file_name(COPY)
    } else {
        checkpoint.with_file_name(format!("{COPY}.{}", blake3::hash(document.as_bytes())))
    }
}

// Keep a candidate, the latest commit and at most one excluded edit. In particular
// do not journal a full copy of the document on every keystroke. The AEAD
// binds the event ID; a crash before the post commits leaves an inert copy.
fn read_copy(history: &History, checkpoint: &Path, document: &str) -> io::Result<Option<Vec<u8>>> {
    #[cfg(target_os = "linux")]
    if let Journal::Open(Store::Sqlite(db), _) = &history.log {
        return db.note_copy(document);
    }
    let path = copy_path(checkpoint, document);
    match super::archive::read(&path, MAX_NOTE_COPY) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

pub(super) type LocalCopy = (Id, Arc<str>);

#[derive(serde::Deserialize)]
struct Copies(
    (Id, String),
    Option<(Id, String)>,
    #[serde(default)] Option<(Id, String)>,
);

fn committed_copies(
    bytes: &[u8],
    archive: &Key,
    genesis: Id,
    own: &BTreeSet<Id>,
    document: &str,
) -> io::Result<[Option<LocalCopy>; 2]> {
    let data = archive.open_note_copy(genesis, bytes)?;
    let Copies(candidate, previous, excluded) = if document == DEFAULT {
        serde_json::from_slice(&data).map_err(invalid)?
    } else {
        let (bound, copies): (String, Copies) = serde_json::from_slice(&data).map_err(invalid)?;
        if bound != document {
            return Err(invalid("wrong document recovery copy"));
        }
        copies
    };
    let latest = std::iter::once(candidate)
        .chain(previous)
        .find(|(id, _)| own.contains(id));
    Ok([latest, excluded.filter(|(id, _)| own.contains(id))]
        .map(|copy| copy.map(|(event, text)| (event, text.into()))))
}

fn seal_copy(
    archive: &Key,
    genesis: Id,
    document: &str,
    event: Id,
    text: &str,
    previous: Option<&LocalCopy>,
    excluded: Option<&LocalCopy>,
) -> io::Result<Vec<u8>> {
    fn entry((id, text): &LocalCopy) -> (Id, &str) {
        (*id, text)
    }
    let mut copies = vec![Some((event, text)), previous.map(entry)];
    if let Some(copy) = excluded {
        copies.push(Some(entry(copy)));
    }
    let data = Zeroizing::new(if document == DEFAULT {
        serde_json::to_vec(&copies)?
    } else {
        serde_json::to_vec(&(document, copies))?
    });
    let sealed = archive.seal_note_copy(genesis, &data)?;
    if sealed.len() > MAX_NOTE_COPY {
        return Err(invalid("note recovery copy too large"));
    }
    Ok(sealed)
}

// An ordinary edit can produce the exact same Markdown as a creation.
// Bind the command kind inside the private receipt, not in the public edit.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(in crate::network) enum Token {
    Edit(String),
    Create { create: String },
}

impl Token {
    fn value(&self) -> &str {
        match self {
            Self::Edit(value) | Self::Create { create: value } => value,
        }
    }
}

pub(in crate::network) struct Draft {
    pub id: String,
    pub base: u64,
    pub text: String,
    pub token: Option<Token>,
}

/// Save before the signing checkpoint. A crash between these writes leaves
/// a harmless orphan: only a verified local change can activate a token.
/// A no-op edit needs no signed event, so the token is itself the commit.
pub(super) fn remember(
    history: &mut History,
    checkpoint: &Path,
    archive: &Key,
    genesis: Id,
    own: &BTreeSet<Id>,
    draft: &Draft,
    change: Option<(Id, Option<&LocalCopy>)>,
) -> io::Result<()> {
    let event = change.map(|(id, _)| id);
    let document = draft.id.as_str();
    let token = &draft.token;
    let (tag, data) = if document == DEFAULT {
        (LOCAL_EDIT, serde_json::to_vec(&(event, token))?)
    } else {
        (
            LOCAL_DOCUMENT_EDIT,
            serde_json::to_vec(&(document, event, token))?,
        )
    };
    let data = Zeroizing::new(data);
    let mut record = vec![tag];
    record.extend(archive.seal_edit_token(genesis, &data)?);
    let Some((id, excluded)) = change else {
        history.append_extension(record)?;
        return Ok(());
    };
    // Storage errors fence the writer. An unusable private payload inside
    // intact storage cannot prevent the next verified edit replacing it.
    let previous = read_copy(history, checkpoint, document)?.and_then(|bytes| {
        let [latest, _] =
            committed_copies(&bytes, archive, genesis, own, document).unwrap_or_default();
        latest
    });
    let sealed = seal_copy(
        archive,
        genesis,
        document,
        id,
        &draft.text,
        previous.as_ref(),
        excluded,
    )?;
    let writer = history.log.writer()?;
    #[cfg(target_os = "linux")]
    if let Store::Sqlite(db) = writer {
        db.append_note(&record, document, &sealed)?;
        history.extensions.push(record);
        return Ok(());
    }
    super::save(&copy_path(checkpoint, document), &sealed)?;
    writer.append(&record)?;
    history.extensions.push(record);
    Ok(())
}

#[derive(Default)]
struct Note {
    document: Document,
    seed: Document,
    past: Option<(String, String)>,
    // These revisions are local, just like Document's splice bases.
    applied: BTreeMap<Id, u64>,
    seen: BTreeSet<Id>,
    positions: BTreeMap<Id, Option<Position>>,
    operations: usize,
    disputed: BTreeSet<Id>,
    alternatives: Vec<Value>,
    omitted: usize,
    incomplete: bool,
    full: bool,
    waiting: Waiting,
    previous: Option<u64>,
    offset: u64,
    last: Option<String>,
    recovery: Option<LocalCopy>,
    isolated: bool,
}

impl Note {
    fn writable(&self, chat: &Chat) -> bool {
        chat.position.is_some() && self.past.is_none() && !self.full
    }

    // Detect equivocation *before* feeding changes into Automerge, where
    // the first sequence accepted would otherwise depend on the courier.
    // A stale draft uses its own actor branch. A replay of identical bytes
    // in another signed event is not a fork.
    fn select<'a>(
        &mut self,
        edits: &'a [NoteEdit],
        budget: usize,
    ) -> (BTreeSet<Id>, Vec<&'a NoteEdit>) {
        let mut hashes = BTreeMap::new();
        let mut cuts = BTreeMap::new();
        let mut positions = BTreeMap::new();
        self.incomplete = false;
        self.full = false;
        for e in edits {
            let position = self
                .positions
                .remove(&e.event)
                .unwrap_or_else(|| Position::read(e));
            positions.insert(e.event, position);
            let Some(p) = position else {
                self.incomplete = true;
                continue;
            };
            if let Some(other) = hashes.insert((p.actor, p.sequence), p.hash)
                && other != p.hash
            {
                let cut = cuts.entry(p.actor).or_insert(p.sequence);
                *cut = (*cut).min(p.sequence);
            }
        }
        self.positions = positions;
        self.disputed = cuts.keys().map(|&(endpoint, _)| endpoint).collect();
        let mut distinct = BTreeSet::new();
        let mut forks = Vec::new();
        for e in edits {
            if let Some(p) = self.positions[&e.event]
                && cuts.get(&p.actor) == Some(&p.sequence)
                && distinct.insert(p.hash)
                && forks.len() < MAX_ALTERNATIVES
            {
                forks.push(e);
            }
        }
        self.omitted = distinct.len() - forks.len();
        self.operations = 0;
        let mut selected = BTreeSet::new();
        // Charge the verified channel prefix, never the arrival order.
        for e in edits {
            let Some(p) = self.positions[&e.event] else {
                continue;
            };
            if cuts.get(&p.actor).is_some_and(|&cut| p.sequence >= cut)
                || hashes.remove(&(p.actor, p.sequence)).is_none()
            {
                continue;
            }
            if p.operations > budget - self.operations {
                self.full = true;
                break;
            }
            self.operations += p.operations;
            selected.insert(e.event);
        }
        self.full |= self.operations == budget;
        (selected, forks)
    }

    fn project<'a>(
        &mut self,
        edits: Vec<NoteEdit>,
        budget: usize,
        arrival: impl Iterator<Item = &'a Id>,
    ) {
        let (visible, forks) = self.select(&edits, budget);
        if visible != self.seen {
            self.merge(&edits, visible, arrival);
        }
        // Recheck even if the selected prefix is unchanged: two new
        // conflicting versions can arrive together during recovery.
        self.alternatives = forks
            .into_iter()
            .map(|e| {
                let endpoint = hex::encode(e.endpoint);
                let text = self
                    .document
                    .network_preview(&endpoint, &e.edit)
                    .filter(|s| s.len() <= lalia_core::MAX_ENVELOPE);
                json!({"event_id":hex::encode(e.event), "endpoint":endpoint, "text":text})
            })
            .collect();
    }

    fn merge<'a>(
        &mut self,
        edits: &[NoteEdit],
        visible: BTreeSet<Id>,
        arrival: impl Iterator<Item = &'a Id>,
    ) {
        if !self.seen.is_subset(&visible) {
            // Never let a queued command edit a different base by number.
            self.offset += self.document.revision() + 1;
            self.document = self.seed.clone();
            self.previous = None;
            self.applied.clear();
            self.waiting = Waiting::default();
            self.seen.clear();
        }
        // Arrival order gives stable local revision numbers across restart.
        // A rewrap must not change that order. Automerge supplies the common
        // text even when different devices integrate in different orders.
        let changes: BTreeMap<_, _> = edits
            .iter()
            .filter(|e| visible.contains(&e.event) && !self.applied.contains_key(&e.event))
            .map(|e| (e.event, e))
            .collect();
        for &id in arrival.filter(|id| changes.contains_key(*id) && !self.seen.contains(*id)) {
            let mut ready = std::collections::VecDeque::from([id]);
            while let Some(event) = ready.pop_front() {
                let Some(e) = changes.get(&event) else {
                    continue;
                };
                if let Some(released) = self.waiting.integrate(
                    &mut self.document,
                    event,
                    &hex::encode(e.endpoint),
                    &e.edit,
                ) {
                    self.applied
                        .insert(event, self.offset + self.document.revision());
                    ready.extend(released);
                }
            }
        }
        self.seen = visible;
    }
}

#[derive(Default)]
struct LocalEdits {
    // Journal order, so a withdrawal can expose an earlier receipt.
    receipts: Vec<(Option<Id>, Option<Token>)>,
    copy_at: Option<Id>,
    copy: Option<LocalCopy>,
    excluded: Option<LocalCopy>,
    damaged: bool,
}

impl LocalEdits {
    fn refresh(
        &mut self,
        chat: &Chat,
        history: &History,
        id: &str,
        note: Option<&mut Note>,
        reload: bool,
    ) -> io::Result<()> {
        let latest = self
            .receipts
            .iter()
            .rev()
            .find_map(|(event, _)| event.filter(|e| chat.own.contains(e)));
        if reload || self.copy_at != latest {
            let copy = match read_copy(history, &chat.checkpoint, id)? {
                Some(bytes) => committed_copies(&bytes, &chat.archive, chat.genesis, &chat.own, id),
                None => Ok([None, None]),
            };
            self.damaged = copy.is_err();
            [self.copy, self.excluded] = copy.unwrap_or_default();
            self.copy_at = latest;
        }
        if let Some(note) = note {
            self.project(note, &chat.own);
        }
        Ok(())
    }

    fn project(&self, note: &mut Note, own: &BTreeSet<Id>) {
        note.recovery = self
            .copy
            .iter()
            .chain(&self.excluded)
            .find(|(event, _)| own.contains(event) && !note.applied.contains_key(event))
            .cloned();
        // A later successful change must not put us back on an
        // occupied sequence, even if the old event left the prefix.
        note.isolated = self.receipts.iter().any(|(event, _)| {
            event.is_some_and(|id| own.contains(&id) && !note.applied.contains_key(&id))
        });
        note.last = self
            .receipts
            .iter()
            .rev()
            .find(|(event, _)| {
                event.is_none_or(|e| own.contains(&e) && note.applied.contains_key(&e))
            })
            .and_then(|(_, token)| token.as_ref().map(|t| t.value().to_owned()));
    }
}

struct Groups {
    groups: Vec<(String, Vec<NoteEdit>)>,
    started: BTreeMap<Id, usize>,
    omitted: bool,
}

#[derive(Default)]
pub(in crate::network) struct Notes {
    documents: BTreeMap<String, Note>,
    archived: BTreeMap<String, Note>,
    slots: Vec<String>,
    seeds: Vec<(String, Document)>,
    run: Option<Id>,
    boundary: Option<NoteBoundary>,
    accepted: Vec<runs::Accepted>,
    rejected: BTreeSet<Id>,
    // Link event -> (ordered run input hash, exact coverage verified).
    coverage: BTreeMap<Id, (Id, bool)>,
    worker: Option<tokio::task::JoinHandle<io::Result<Notes>>>,
    unavailable: bool,
    projected: Option<Id>,
    // A queued command may outlive the projection that supplied its base.
    retired: BTreeMap<String, u64>,
    local: BTreeMap<String, LocalEdits>,
    started: BTreeMap<Id, usize>,
    lost_receipt: bool,
    order: Vec<Id>,
    through: usize,
    checkpoint: Option<(Id, usize, usize)>,
    events_left: usize,
    bytes_left: usize,
    operations_left: usize,
    omitted: bool,
    full: bool,
}

impl Notes {
    fn receipt(
        chat: &Chat,
        tag: u8,
        bytes: &[u8],
    ) -> io::Result<(String, Option<Id>, Option<Token>)> {
        let data = chat.archive.open_edit_token(chat.genesis, bytes)?;
        if tag == LOCAL_EDIT {
            let (event, token): (_, Option<String>) =
                serde_json::from_slice(&data).map_err(invalid)?;
            return Ok((DEFAULT.into(), event, token.map(Token::Edit)));
        }
        let (document, event, token): (String, Option<Id>, Option<Token>) =
            serde_json::from_slice(&data).map_err(invalid)?;
        if document == DEFAULT || (event.is_none() && matches!(token, Some(Token::Create { .. }))) {
            return Err(invalid("wrong document receipt"));
        }
        Ok((document, event, token))
    }

    fn index(&mut self, chat: &Chat, history: &History, start: usize) -> io::Result<(bool, bool)> {
        if start == 0 {
            self.lost_receipt = false;
            self.local.clear();
        }
        let mut changed = false;
        let mut lost = false;
        for record in &history.extensions[start..] {
            let [tag @ (LOCAL_EDIT | LOCAL_DOCUMENT_EDIT), bytes @ ..] = record.as_slice() else {
                continue;
            };
            let Ok((document, event, token)) = Self::receipt(chat, *tag, bytes) else {
                lost = true;
                continue;
            };
            let receipts = &mut self.local.entry(document).or_default().receipts;
            if event.is_none() && matches!(receipts.last(), Some((None, _))) {
                receipts.pop();
            }
            receipts.push((event, token));
            changed = true;
        }
        if lost {
            self.lost_receipt = true;
            #[cfg(target_os = "linux")]
            if let Journal::Open(Store::Sqlite(db), _) = &history.log {
                for id in db.note_documents()? {
                    self.local.entry(id).or_default();
                }
            }
        }
        Ok((changed, lost))
    }

    fn refresh(
        &mut self,
        chat: &Chat,
        history: &History,
        directory: &Directory,
    ) -> io::Result<bool> {
        if self.worker.is_some() {
            return Ok(false);
        }
        let checkpoint = (
            directory.roster.tip(),
            chat.records.len(),
            history.extensions.len(),
        );
        if self.checkpoint == Some(checkpoint) {
            return Ok(!self.unavailable);
        }
        let (tip, count, start) = self.checkpoint.unwrap_or_default();
        let new_records = self.checkpoint.is_none() || tip != checkpoint.0 || count != checkpoint.1;
        if new_records {
            let same_roster = self.projected == Some(checkpoint.0);
            if let Some(runs) = chat
                .channel
                .note_runs(same_roster.then_some(&self.order))
                .map_err(invalid)?
            {
                // A late position can displace a link or supply a missing
                // tip. Appends after the last proposal cannot do either.
                let replay = (runs.through > 0 || self.through > 0)
                    && (!same_roster || self.order[..self.through] != runs.order[..runs.through]);
                self.projected = Some(checkpoint.0);
                self.unavailable = false;
                if !same_roster {
                    self.rejected.clear();
                    self.coverage.clear();
                }
                if replay {
                    let arrival = chat.feed.ids().copied().collect::<Vec<_>>();
                    self.launch(runs, move |mut notes, runs| {
                        notes.replay(&runs, &arrival)?;
                        notes.current(runs, arrival.iter())?;
                        Ok(notes)
                    });
                    // The worker owns no authority. Retain the old receipt
                    // checkpoint so completion rechecks roster and order
                    // before exposing a document or indexing new receipts.
                    return Ok(false);
                }
                self.current(runs, chat.feed.ids())?;
            } else if self.unavailable {
                // Same failed input. An unrelated chat message must not
                // resubmit it, nor advance the local receipt cursor.
                return Ok(false);
            }
        }
        let (changed, lost) = self.index(chat, history, start)?;
        if new_records || changed || lost {
            for (id, local) in &mut self.local {
                local.refresh(
                    chat,
                    history,
                    id,
                    self.documents
                        .get_mut(id)
                        .or_else(|| self.archived.get_mut(id)),
                    lost,
                )?;
            }
        }
        self.checkpoint = Some(checkpoint);
        Ok(true)
    }

    fn groups(&self, edits: Vec<NoteEdit>, keep: usize) -> Groups {
        // Preflight competing proposals against their own predecessor.
        // They cannot withdraw the visible run just by being proposed.
        let prior = &self.accepted[..keep];
        let mut started = BTreeMap::new();
        let mut omitted = false;
        let mut groups: Vec<_> = if let Some(link) = prior.last() {
            started.clone_from(&link.started);
            link.slots
                .iter()
                .map(|id| {
                    let (_, next) = self.archived[id].past.as_ref().unwrap();
                    (next.clone(), Vec::new())
                })
                .collect()
        } else {
            vec![(DEFAULT.to_owned(), Vec::new())]
        };
        let mut indexes: BTreeMap<_, _> = groups
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (id.clone(), Some(i)))
            .collect();
        for edit in edits {
            // Only the first verified appearance can claim a slot. A
            // subsequent edit by someone else cannot admit an omitted ID.
            let index = indexes.entry(edit.document.clone()).or_insert_with(|| {
                let charged = started.entry(edit.account).or_default();
                if (self.archived.contains_key(&edit.document)
                    && prior.iter().any(|link| link.slots.contains(&edit.document)))
                    || groups.len() == MAX_DOCUMENTS
                    || *charged == MAX_STARTED
                {
                    omitted = true;
                    return None;
                }
                *charged += 1;
                let index = groups.len();
                groups.push((edit.document.clone(), Vec::new()));
                Some(index)
            });
            let Some(index) = *index else { continue };
            groups[index].1.push(edit);
        }
        Groups {
            groups,
            started,
            omitted,
        }
    }

    // Partition both orders before any actor, dependency or fork checks.
    // Signed order governs the shared budget; arrival governs local revisions.
    fn project<'a>(
        &mut self,
        edits: Vec<NoteEdit>,
        budget: usize,
        arrivals: impl Iterator<Item = &'a Id>,
    ) {
        self.operations_left = budget;
        self.full = false;
        let Groups {
            groups,
            started,
            omitted,
        } = self.groups(edits, self.accepted.len());
        self.started = started;
        self.omitted = omitted;
        let events: BTreeMap<_, _> = groups
            .iter()
            .enumerate()
            .flat_map(|(i, (_, edits))| edits.iter().map(move |e| (e.event, i)))
            .collect();
        let mut arrival = vec![Vec::new(); groups.len()];
        for id in arrivals {
            if let Some(&index) = events.get(id) {
                arrival[index].push(id);
            }
        }
        let mut previous = std::mem::take(&mut self.documents);
        self.slots.clear();
        for ((id, edits), order) in groups.into_iter().zip(arrival) {
            let mut note = previous.remove(&id).unwrap_or_else(|| {
                let seed = self
                    .seeds
                    .get(self.slots.len())
                    .map(|(_, doc)| doc.clone())
                    .unwrap_or_default();
                Note {
                    offset: self.retired.remove(&id).unwrap_or_default(),
                    document: seed.clone(),
                    seed,
                    ..Note::default()
                }
            });
            self.slots.push(id.clone());
            note.project(edits, self.operations_left, order.into_iter());
            self.operations_left -= note.operations;
            self.full |= note.full;
            self.documents.insert(id, note);
        }
        for (id, note) in previous {
            self.retired
                .insert(id, note.offset + note.document.revision() + 1);
        }
    }

    fn remaining(&self, chat: &Chat, directory: &Directory) -> usize {
        directory
            .local_grant(chat.local)
            .and_then(|grant| directory.roster.stable_account(&grant.account))
            .map_or(0, |account| {
                MAX_STARTED - self.started.get(&account).copied().unwrap_or_default()
            })
    }

    fn can_create(&self, chat: &Chat, directory: &Directory) -> bool {
        !self.full
            && chat.position.is_some()
            && self.documents.len() < MAX_DOCUMENTS
            && self.remaining(chat, directory) > 0
    }

    pub(in crate::network) fn create(
        &mut self,
        chat: &mut Chat,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        command: &Value,
    ) -> Result<String> {
        if !self.refresh(chat, history, directory)? {
            return Err(self.paused().into());
        }
        if command["chat"] != GENERAL_CHAT {
            return Err("no permission to edit document".into());
        }
        let title = command["title"]
            .as_str()
            .filter(|t| lalia_core::labels::valid_label(t))
            .ok_or("invalid note title")?;
        let token = command["edit_token"]
            .as_str()
            .ok_or("invalid local edit token")?;
        let text = format!("# {title}\n\n");
        let mut matches = self.local.iter().flat_map(|(id, local)| {
            local.receipts.iter().filter_map(move |(event, t)| {
                let t = t.as_ref()?;
                (t.value() == token).then_some((id, local, event, t))
            })
        });
        if let Some((id, local, bound, kind)) = matches.next() {
            // Compare the private text we wrote, not the current heading:
            // another editor may already have changed it.
            if matches!(kind, Token::Create { .. })
                && matches.next().is_none()
                && let Some(note) = self.documents.get(id)
                && note.last.as_deref() == Some(token)
                && let Some((event, copy)) = &local.copy
                && bound.as_ref() == Some(event)
                && note.applied.contains_key(event)
                && copy.as_ref() == text
            {
                return Ok(id.clone());
            }
            return Err("invalid local edit token".into());
        }
        if !self.can_create(chat, directory) {
            return Err("no permission to edit document".into());
        }
        let id = format!("note-{}", hex::encode(rand::random::<[u8; 16]>()));
        if self.documents.contains_key(&id) || self.retired.contains_key(&id) {
            return Err("duplicate document".into());
        }
        let draft = Draft {
            id: id.clone(),
            base: 0,
            text,
            token: Some(Token::Create {
                create: token.into(),
            }),
        };
        Note::default().write(
            chat,
            history,
            directory,
            key,
            draft,
            (self.run, self.operations_left),
        )?;
        Ok(id)
    }

    pub(in crate::network) fn edit(
        &mut self,
        chat: &mut Chat,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        draft: Draft,
    ) -> Result<()> {
        // The first command after restart need not be a snapshot.
        if !self.refresh(chat, history, directory)? {
            return Err(self.paused().into());
        }
        if self.full {
            return Err("no permission to edit document".into());
        }
        self.documents
            .get(&draft.id)
            .ok_or("unknown document")?
            .write(
                chat,
                history,
                directory,
                key,
                draft,
                (self.run, self.operations_left),
            )
    }

    pub(in crate::network) fn decorate(
        &mut self,
        snapshot: &mut Value,
        chat: &Chat,
        history: &History,
        directory: &Directory,
        editable: bool,
    ) -> io::Result<()> {
        if !self.refresh(chat, history, directory)? {
            let status = if self.unavailable {
                "notes_unavailable"
            } else {
                "notes_continuing"
            };
            snapshot[status] = true.into();
            snapshot["docs"] = json!([]);
            return Ok(());
        }
        snapshot["can_create_note"] = (editable && self.can_create(chat, directory)).into();
        snapshot["note_budget"] = json!({
            "account_documents": self.remaining(chat, directory),
            "documents": MAX_DOCUMENTS - self.documents.len(), "omitted": self.omitted,
            "events": self.events_left, "bytes": self.bytes_left,
            "operations": self.operations_left, "full": self.full,
        });
        if editable && let Some(boundary) = self.offer(chat) {
            snapshot["note_budget"]["continue"] = hex::encode(boundary.digest).into();
        }
        if (self.lost_receipt || self.local.values().any(|n| n.damaged))
            && snapshot["network_warning"].is_null()
        {
            snapshot["network_warning"] =
                "Some local note recovery data could not be verified. Showing verified edits."
                    .into();
        }
        let mut editors = BTreeMap::new();
        for endpoint in directory.authors().into_values() {
            if let Some(grant) = directory.local_grant(endpoint)
                && let Some(account) = directory.roster.stable_account(&grant.account)
            {
                if endpoint == history.local {
                    editors.insert(account, "You".to_owned());
                } else {
                    let id = endpoint.to_string();
                    let name = &snapshot["network_names"][&id];
                    editors.entry(account).or_insert_with(|| {
                        name["local_label"]
                            .as_str()
                            .or_else(|| name["self_name"].as_str())
                            .unwrap_or(&id[..8])
                            .to_owned()
                    });
                }
            }
        }
        let editors = editors.into_values().collect::<Vec<_>>();
        let mut docs = Vec::new();
        for (id, note) in &mut self.documents {
            docs.push(note.view(id, chat, editable && !self.full, &editors)?);
        }
        for (id, note) in &mut self.archived {
            docs.push(note.view(id, chat, false, &editors)?);
        }
        // A private recovery copy is not an additional shared slot. Keep
        // it out of the editor lookup, token confirmation and peer feed.
        for (id, local) in &self.local {
            if !self.documents.contains_key(id)
                && !self.archived.contains_key(id)
                && let Some((_, text)) = &local.copy
            {
                let mut retired = Note {
                    offset: self.retired.get(id).copied().unwrap_or_default(),
                    recovery: local.copy.clone(),
                    ..Note::default()
                };
                let mut copy = retired.view(id, chat, false, &[])?;
                copy["title"] = notes::title(text, "Notes").into();
                copy["recovery_only"] = true.into();
                docs.push(copy);
            }
        }
        docs.sort_by_key(|doc| doc["id"] != DEFAULT);
        snapshot["docs"] = Value::Array(docs);
        Ok(())
    }
}

impl Note {
    fn write(
        &self,
        chat: &mut Chat,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        draft: Draft,
        (run, operations_left): (Option<Id>, usize),
    ) -> Result<()> {
        let grant = directory
            .local_grant(history.local)
            .ok_or("no permission to edit document")?;
        let base = draft
            .base
            .checked_sub(self.offset)
            .ok_or("unavailable document revision")?;
        let endpoint = *history.local.as_bytes();
        let author = hex::encode(endpoint);
        let token = draft.token.as_ref();
        notes::check_edit(
            &self.document,
            &draft.text,
            token.map(Token::value),
            self.last.as_deref(),
            self.writable(chat),
        )?;
        // Never resume a disputed actor or reuse a pending sequence.
        // This also covers received edits with no local receipt.
        let separate = base != self.document.revision()
            || self.isolated
            || self.recovery.is_some()
            || self.positions.iter().any(|(event, position)| {
                position.is_some_and(|p| p.actor.0 == endpoint) && !self.applied.contains_key(event)
            });
        let branch = if separate {
            rand::random_range(1..=u64::MAX)
        } else {
            0
        };
        let Some(edit) = self
            .document
            .clone()
            .edit_on(&author, base, &draft.text, branch)?
        else {
            return Ok(remember(
                history,
                &chat.checkpoint,
                &chat.archive,
                chat.genesis,
                &chat.own,
                &draft,
                None,
            )?);
        };
        let (branch, sequence, operations) = self
            .document
            .validate_network_edit(&author, &edit)
            .ok_or("note edit too large")?;
        if operations > operations_left {
            return Err("note edit too large".into());
        }
        // A missing dependency can leave a local actor position occupied
        // even though the projected document has not advanced to it.
        let actor = (endpoint, branch);
        if self
            .positions
            .values()
            .flatten()
            .any(|p| p.actor == actor && p.sequence == sequence)
        {
            return Err("unavailable document revision".into());
        }
        let received = now();
        let message = Envelope {
            id: format!("note-{}", hex::encode(rand::random::<Id>())),
            chat: GENERAL_CHAT.into(),
            text: draft.id.clone(),
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            chat.channel
                .compose_note(&directory.roster, &grant, key, &message, &edit, run)
                .map_err(|_| "note edit too large")?,
        );
        match chat.accept(
            history,
            directory,
            &inner,
            Origin::Note(key, &draft, self.recovery.as_ref()),
            received,
        )? {
            (Ack::Accepted { .. }, true) => Ok(()),
            (Ack::Accepted { .. }, false) => Err("invalid local edit token".into()),
            (Ack::Deferred { reason } | Ack::Rejected { reason }, _) => Err(reason.into()),
        }
    }

    fn view(
        &mut self,
        id: &str,
        chat: &Chat,
        editable: bool,
        editors: &[String],
    ) -> io::Result<Value> {
        let revision = self.document.revision() + self.offset;
        let from = self.previous.replace(revision).unwrap_or(revision);
        let splices = self
            .document
            .splices_since(from - self.offset)
            .map_err(invalid)?;
        let mut shared = 0;
        let mut pending = false;
        for (id, &rev) in &self.applied {
            if chat.own.contains(id) {
                if chat.sent.contains(id) {
                    shared = shared.max(rev);
                } else {
                    pending = true;
                }
            }
        }
        let text = self
            .past
            .as_ref()
            .map_or_else(|| self.document.text(), |(text, _)| text.as_str());
        let mut doc = json!({
            "chat": GENERAL_CHAT, "id": id, "title": notes::title(text, "Notes"),
            "text": text, "revision": revision, "from": from, "splices": splices,
            "saved": true, "pending": pending, "shared": shared, "retained": 0,
            "editors": editors, "selections": [],
            "edit_tokens": true, "editable": editable && self.writable(chat),
        });
        if !self.disputed.is_empty() {
            doc["disputed"] = true.into();
            doc["alternatives"] = json!(self.alternatives);
            if self.omitted > 0 {
                doc["alternatives_omitted"] = self.omitted.into();
            }
        }
        if let Some((_, successor)) = &self.past {
            doc["successor"] = successor.clone().into();
        }
        if self.incomplete || self.full || self.applied.len() != self.seen.len() {
            doc["incomplete"] = true.into();
        }
        if let Some((_, copy)) = &self.recovery {
            doc["recovery_text"] = json!(copy.as_ref());
            doc["incomplete"] = true.into();
        }
        if let Some(token) = &self.last {
            doc["last_edit"] = json!(token);
        }
        Ok(doc)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::reopen;
    use super::*;
    use crate::{existing_identity, network::configure_fixture as configure};
    use hegel::{TestCase, generators as gs};

    fn change(doc: &mut Document, author: u8, event: u8, text: &str) -> NoteEdit {
        let endpoint = [author; 32];
        NoteEdit {
            event: [event; 32],
            endpoint,
            account: endpoint,
            document: DEFAULT.into(),
            client_id: event.to_string(),
            edit: doc
                .edit(&hex::encode(endpoint), doc.revision(), text)
                .unwrap()
                .unwrap(),
        }
    }

    #[hegel::test]
    fn one_authors_independent_sequences_survive_interleaved_delivery(tc: TestCase) {
        let named = format!("note-{}", "1".repeat(32));
        let mut left = Document::default();
        let mut right = Document::default();
        let mut changes = [
            change(&mut left, 1, 1, "L"),
            change(&mut left, 1, 2, "L!"),
            change(&mut right, 1, 3, "R"),
            change(&mut right, 1, 4, "R!"),
        ];
        for edit in &mut changes[2..] {
            edit.document.clone_from(&named);
        }
        let mut notes = Notes::default();
        let mut order = Vec::new();
        let mut remaining = vec![0, 1, 2, 3];
        while !remaining.is_empty() {
            let i = tc.draw(gs::integers::<usize>().max_value(remaining.len() - 1));
            order.push(changes[remaining.remove(i)].event);
            let visible = changes
                .iter()
                .filter(|e| order.contains(&e.event))
                .cloned()
                .collect();
            notes.project(visible, MAX_OPERATIONS, order.iter());
            for (id, first, initial, final_text) in
                [(DEFAULT, 1, "L", "L!"), (&named, 3, "R", "R!")]
            {
                let expected = if !order.contains(&[first; 32]) {
                    ""
                } else if order.contains(&[first + 1; 32]) {
                    final_text
                } else {
                    initial
                };
                let doc = notes.documents.get(id);
                assert_eq!(doc.map_or("", |n| n.document.text()), expected);
                assert!(doc.is_none_or(|n| n.disputed.is_empty()));
            }
        }
        // Rebuilding at the exact boundary reserves the original document
        // even if every named edit came first in channel and arrival order.
        changes.rotate_left(2);
        notes.project(changes.to_vec(), 3, order.iter());
        assert!(notes.full);
        assert_eq!(notes.documents[DEFAULT].document.text(), "L!");
        assert_eq!(notes.documents[&named].document.text(), "R");
    }

    #[test]
    fn only_dependencies_signed_for_this_document_release_its_waiting_edits() {
        let mut source = Document::default();
        let first = change(&mut source, 1, 1, "base");
        let mut second = change(&mut source, 2, 2, "base!");
        let id = format!("note-{}", "a".repeat(32));
        second.document.clone_from(&id);
        let mut notes = Notes::default();
        let mut edits = vec![first.clone(), second];
        notes.project(
            edits.clone(),
            MAX_OPERATIONS,
            edits.iter().map(|e| &e.event),
        );
        assert_eq!(notes.documents[DEFAULT].document.text(), "base");
        assert_eq!(notes.documents[&id].document.text(), "");
        assert!(notes.documents[&id].applied.is_empty());
        let own = BTreeSet::from([[2; 32]]);
        let local = LocalEdits {
            receipts: vec![(Some([2; 32]), Some(Token::Edit("mine".into())))],
            copy: Some(([2; 32], "base!".into())),
            ..LocalEdits::default()
        };
        let waiting = notes.documents.get_mut(&id).unwrap();
        local.project(waiting, &own);
        assert!(waiting.last.is_none() && waiting.isolated);
        assert_eq!(waiting.recovery, local.copy);
        edits.push(NoteEdit {
            event: [3; 32],
            document: id.clone(),
            ..first
        });
        notes.project(
            edits.clone(),
            MAX_OPERATIONS,
            edits.iter().map(|e| &e.event),
        );
        let merged = notes.documents.get_mut(&id).unwrap();
        local.project(merged, &own);
        assert_eq!(merged.document.text(), "base!");
        assert_eq!(merged.last.as_deref(), Some("mine"));
        assert!(merged.recovery.is_none() && !merged.isolated);
    }

    #[test]
    fn siblings_share_creation_slots_but_not_actor_positions() {
        let mut edits = (1..=18)
            .map(|i| {
                let mut edit = change(&mut Document::default(), i, i, "x");
                if i <= 17 {
                    edit.account = [1; 32];
                }
                edit.document = format!("note-{i:032x}");
                edit
            })
            .collect::<Vec<_>>();
        let omitted = edits[16].document.clone();
        let mut later = change(&mut Document::default(), 18, 19, "y");
        later.document.clone_from(&omitted);
        edits.push(later);
        let mut notes = Notes::default();
        notes.project(
            edits.clone(),
            MAX_OPERATIONS,
            edits.iter().rev().map(|e| &e.event),
        );
        assert!(notes.omitted && !notes.documents.contains_key(&omitted));
        assert_eq!(notes.documents.len(), 18);
        for edit in edits.iter().take(18).filter(|e| e.document != omitted) {
            assert_eq!(notes.documents[&edit.document].document.text(), "x");
        }
    }

    #[test]
    fn the_last_slot_follows_signed_order_without_reusing_a_displaced_base() {
        let mut edits = (1..=32)
            .map(|i| {
                let mut edit = change(&mut Document::default(), i, i, "first");
                edit.document = format!("note-{i:032x}");
                edit
            })
            .collect::<Vec<_>>();
        let last = edits[31].document.clone();
        let rival = edits[30].document.clone();
        let mut notes = Notes::default();
        let project = |notes: &mut Notes, edits: &[NoteEdit]| {
            notes.project(
                edits.to_vec(),
                MAX_OPERATIONS,
                edits.iter().rev().map(|e| &e.event),
            );
        };
        let mut initial = edits.clone();
        initial.remove(30);
        project(&mut notes, &initial);
        let base = notes.documents[&last].document.revision();
        assert_eq!(base, 1);
        project(&mut notes, &edits);
        assert!(notes.omitted && !notes.documents.contains_key(&last));
        assert!(notes.documents.contains_key(&rival));
        let mut other = change(&mut Document::default(), 33, 33, "different");
        other.document.clone_from(&last);
        edits.truncate(30);
        edits.push(other);
        project(&mut notes, &edits);
        let returned = &notes.documents[&last];
        assert_eq!(returned.document.text(), "different");
        assert!(base < returned.offset);
        assert!(!notes.omitted);
    }

    #[test]
    fn a_fork_withdraws_only_the_conflicting_suffix_and_its_dependents() {
        let mut source = Document::default();
        let first = change(&mut source, 1, 1, "base");
        let mut fork = source.clone();
        let second = change(&mut source, 1, 2, "base left");
        let third = change(&mut source, 1, 3, "base left!");
        let dependent = change(&mut source, 2, 4, "base left! more");
        let other = change(&mut fork, 1, 5, "base right");
        let mut replay = second.clone();
        replay.event = [6; 32];
        let mut wrong = third.clone();
        wrong.event = [7; 32];
        wrong.endpoint = [9; 32];
        let mut events = vec![first, second, third, dependent, replay, wrong];
        let mut note = Note::default();
        let project = |note: &mut Note, changes: &[NoteEdit]| {
            note.project(
                changes.to_vec(),
                MAX_OPERATIONS,
                changes.iter().rev().map(|e| &e.event),
            );
        };
        project(&mut note, &events);
        assert_eq!(note.document.text(), "base left! more");
        assert!(note.incomplete && note.disputed.is_empty());
        assert_eq!(note.document.revision(), 4);
        events.push(other);
        project(&mut note, &events);
        assert_eq!(note.document.text(), "base");
        assert_eq!(note.disputed, BTreeSet::from([[1; 32]]));
        assert_eq!(note.alternatives.len(), 2);
        assert_eq!(note.alternatives[0]["text"], "base left");
        assert_eq!(note.alternatives[1]["text"], "base right");
        let mut forward = Note::default();
        forward.project(
            events.clone(),
            MAX_OPERATIONS,
            events.iter().map(|e| &e.event),
        );
        assert_eq!(forward.alternatives, note.alternatives);
        assert_eq!(forward.document.text(), note.document.text());
        assert_eq!(note.applied.len(), 1);
        assert!(note.offset > 4);
        // A later witnessed cut excludes the fork and the malformed edit.
        project(&mut note, &events[..5]);
        assert!(note.disputed.is_empty() && !note.incomplete);
        assert!(note.alternatives.is_empty());
        assert_eq!(note.document.text(), "base left! more");
        assert_eq!(note.document.revision(), 4);
    }

    fn draft(token: &str, base: u64) -> Draft {
        Draft {
            id: DEFAULT.into(),
            token: Some(Token::Edit(token.into())),
            base,
            text: "The shared note".into(),
        }
    }

    #[test]
    fn a_crash_before_the_next_checkpoint_preserves_the_last_private_copy() {
        let key = Key::fresh().unwrap();
        let genesis = [42; 32];
        let mut own = BTreeSet::new();
        let first = [1; 32];
        let second = [2; 32];
        let draft = "private change\nnot a public post";
        let mut bytes = seal_copy(&key, genesis, DEFAULT, first, draft, None, None).unwrap();
        assert_eq!(
            committed_copies(&bytes, &key, genesis, &own, DEFAULT).unwrap(),
            [None, None]
        );
        own.insert(first);
        for event in [[3; 32], second] {
            let [previous, _] = committed_copies(&bytes, &key, genesis, &own, DEFAULT).unwrap();
            bytes = seal_copy(
                &key,
                genesis,
                DEFAULT,
                event,
                "next",
                previous.as_ref(),
                None,
            )
            .unwrap();
            assert_eq!(
                committed_copies(&bytes, &key, genesis, &own, DEFAULT).unwrap(),
                [Some((first, draft.into())), None]
            );
        }
        assert!(!bytes.windows(draft.len()).any(|w| w == draft.as_bytes()));
        assert!(committed_copies(&bytes, &key, [0; 32], &own, DEFAULT).is_err());
        assert!(key.open_edit_token(genesis, &bytes).is_err());
        own.insert(second);
        assert_eq!(
            committed_copies(&bytes, &key, genesis, &own, DEFAULT).unwrap(),
            [Some((second, "next".into())), None]
        );
        // A further interrupted save must preserve both the active
        // shared edit and the older text held for private recovery.
        let shared = (second, "next".into());
        let held = (first, draft.into());
        let interrupted = seal_copy(
            &key,
            genesis,
            DEFAULT,
            [4; 32],
            "unfinished",
            Some(&shared),
            Some(&held),
        )
        .unwrap();
        assert_eq!(
            committed_copies(&interrupted, &key, genesis, &own, DEFAULT).unwrap(),
            [Some(shared), Some(held)]
        );
        let a = format!("note-{}", "1".repeat(32));
        let b = format!("note-{}", "2".repeat(32));
        let named = seal_copy(&key, genesis, &a, first, draft, None, None).unwrap();
        assert!(committed_copies(&named, &key, genesis, &own, &b).is_err());
        assert!(committed_copies(&named, &key, genesis, &own, DEFAULT).is_err());
        assert!(committed_copies(&bytes, &key, genesis, &own, &b).is_err());
        assert_eq!(
            committed_copies(&named, &key, genesis, &own, &a).unwrap(),
            [Some((first, draft.into())), None]
        );
    }

    #[test]
    fn tokens_follow_recovered_events_but_not_abandoned_checkpoints() {
        recovered_tokens(false);
        #[cfg(target_os = "linux")]
        recovered_tokens(true);
    }

    fn recovered_tokens(sqlite: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = &dir.path().join("member");
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        if sqlite {
            configure(path, &["use-sqlite".into()]).unwrap();
        }
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let mut note = Notes::default();
        note.edit(
            &mut chat,
            &mut history,
            &directory,
            &key,
            draft("private_token", 0),
        )
        .unwrap();
        // Simulate the checkpoint reaching disk but not its journal entry.
        history.extensions.pop().unwrap();
        assert_eq!(history.extensions.len(), 1);
        assert!(
            !history.extensions[0]
                .windows(b"private_token".len())
                .any(|w| w == b"private_token")
        );
        history.compact().unwrap();
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        let mut note = Notes::default();
        // A first command without an intervening snapshot sees the restored token.
        let result = note.edit(
            &mut chat,
            &mut history,
            &directory,
            &key,
            draft("private_token", 0),
        );
        assert_eq!(result.unwrap_err().to_string(), "invalid local edit token");
        assert_eq!(note.documents[DEFAULT].document.text(), "The shared note");
        note.edit(&mut chat, &mut history, &directory, &key, draft("no_op", 1))
            .unwrap();
        let mut abandoned = draft("abandoned", 1);
        abandoned.text = "not committed".into();
        for event in [[8; 32], [9; 32]] {
            remember(
                &mut history,
                &chat.checkpoint,
                &chat.archive,
                chat.genesis,
                &chat.own,
                &abandoned,
                Some((event, None)),
            )
            .unwrap();
        }
        assert_eq!(path.join(COPY).exists(), !sqlite);
        drop(history);

        let (mut history, mut chat) = reopen(path, &directory, &key);
        let mut note = Notes::default();
        note.refresh(&chat, &history, &directory).unwrap();
        assert_eq!(note.documents[DEFAULT].last.as_deref(), Some("no_op"));
        assert_eq!(
            note.local[DEFAULT].copy.as_ref().unwrap().1.as_ref(),
            "The shared note"
        );
        assert_eq!(note.documents[DEFAULT].document.revision(), 1);
        let damaged_at = history.extensions.len();
        let mut damaged = history.extensions.last().unwrap().clone();
        *damaged.last_mut().unwrap() ^= 1;
        history.append_extension(damaged).unwrap();
        let mut view = json!({});
        note.decorate(&mut view, &chat, &history, &directory, true)
            .unwrap();
        assert_eq!(view["docs"][0]["editable"], true);
        assert_eq!(view["docs"][0]["last_edit"], "no_op");
        assert!(view["network_warning"].is_string());
        let mut next = draft("retry", 1);
        next.text = "After damage".into();
        note.edit(&mut chat, &mut history, &directory, &key, next)
            .unwrap();
        drop(history);
        let (mut history, chat) = reopen(path, &directory, &key);
        let mut note = Notes::default();
        note.refresh(&chat, &history, &directory).unwrap();
        assert_eq!(note.documents[DEFAULT].last.as_deref(), Some("retry"));
        assert_eq!(note.documents[DEFAULT].document.text(), "After damage");
        // Simulate rebuilding from independently verified input. Do
        // not rewrite the actual damaged journal or invent a receipt.
        assert!(note.lost_receipt);
        history.extensions.remove(damaged_at);
        note.checkpoint = None;
        let mut view = json!({});
        note.decorate(&mut view, &chat, &history, &directory, true)
            .unwrap();
        assert!(view["network_warning"].is_null());
        assert_eq!(view["docs"][0]["last_edit"], "retry");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unusable_private_payload_is_replaced_from_verified_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = &dir.path().join("member");
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        configure(path, &["use-sqlite".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let open = || reopen(path, &directory, &key);
        let (mut history, mut chat) = open();
        Notes::default()
            .edit(&mut chat, &mut history, &directory, &key, draft("first", 0))
            .unwrap();
        let Store::Sqlite(db) = history.log.writer().unwrap() else {
            unreachable!()
        };
        db.append_note(&[LOCAL_EDIT, 1], DEFAULT, b"unverified")
            .unwrap();
        drop(history);
        let (mut history, mut chat) = open();
        let mut notes = Notes::default();
        let mut view = json!({});
        notes
            .decorate(&mut view, &chat, &history, &directory, true)
            .unwrap();
        let doc = &view["docs"][0];
        assert_eq!(doc["text"], "The shared note");
        assert!(doc["recovery_text"].is_null());
        assert_eq!(doc["editable"], true);
        assert!(view["network_warning"].is_string());
        let mut next = draft("second", 1);
        next.text = "Another edit".into();
        notes
            .edit(&mut chat, &mut history, &directory, &key, next)
            .unwrap();
        drop(history);
        let (history, chat) = open();
        let mut notes = Notes::default();
        notes.refresh(&chat, &history, &directory).unwrap();
        assert_eq!(notes.documents[DEFAULT].last.as_deref(), Some("second"));
        assert_eq!(
            notes.local[DEFAULT].copy.as_ref().unwrap().1.as_ref(),
            "Another edit"
        );
    }
}
