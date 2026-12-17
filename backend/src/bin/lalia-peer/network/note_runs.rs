//! Roll the shared prefix in one ordinary durable General post. No draft
//! or receipt is ever retargeted, including on a competing continuation.
use super::*;

pub(super) struct Accepted {
    run: Id,
    pub(super) slots: Vec<String>,
    pub(super) started: BTreeMap<Id, usize>,
}

impl Notes {
    pub(super) fn paused(&self) -> &'static str {
        if self.unavailable {
            "Notes unavailable"
        } else {
            "Continuing notes…"
        }
    }

    pub(super) fn launch(
        &mut self,
        runs: NoteRuns,
        project: impl FnOnce(Notes, NoteRuns) -> io::Result<Notes> + Send + 'static,
    ) {
        let notes = std::mem::take(self);
        // If the worker fails, remember exactly which inputs failed and
        // retire every previously visible base. Rebuild receipts from zero.
        self.order.clone_from(&runs.order);
        self.projected = notes.projected;
        self.retired.clone_from(&notes.retired);
        for (id, note) in notes.documents.iter().chain(&notes.archived) {
            self.retired
                .insert(id.clone(), note.offset + note.document.revision() + 1);
        }
        self.worker = Some(tokio::task::spawn_blocking(move || project(notes, runs)));
    }

    fn exhausted(full: bool, remaining: usize) -> bool {
        full || remaining < 2 * notes::MAX_TEXT
    }

    pub(super) fn current<'a>(
        &mut self,
        runs: NoteRuns,
        arrival: impl Iterator<Item = &'a Id>,
    ) -> io::Result<()> {
        let prefix = runs.current(self.run).map_err(invalid)?;
        self.apply_prefix(prefix, arrival);
        self.order = runs.order;
        self.through = runs.through;
        Ok(())
    }

    fn apply_prefix<'a>(&mut self, prefix: NotePrefix, arrival: impl Iterator<Item = &'a Id>) {
        self.events_left = prefix.events_left;
        self.bytes_left = prefix.bytes_left;
        self.project(prefix.edits, MAX_OPERATIONS, arrival);
        self.full |= prefix.full;
        self.boundary = if Self::exhausted(self.full, self.operations_left) {
            prefix.boundary
        } else {
            None
        };
    }

    pub(super) fn offer(&self, chat: &Chat) -> Option<&NoteBoundary> {
        chat.position?;
        self.boundary.as_ref()
    }

    fn advance(&mut self, run: Id) -> io::Result<()> {
        self.boundary = None;
        self.accepted.push(Accepted {
            run,
            slots: self.slots.clone(),
            started: self.started.clone(),
        });
        for id in self.slots.drain(..) {
            let successor = NoteBoundary::successor(run, &id).map_err(invalid)?;
            let mut old = self.documents.remove(&id).unwrap();
            old.past = Some((old.document.text().into(), successor));
            // Old editors need their text, evidence and receipt positions,
            // not a second live Automerge history.
            old.offset += old.document.revision();
            old.previous = None;
            old.document = Document::default();
            old.seed = Document::default();
            old.positions.clear();
            old.waiting = Waiting::default();
            self.archived.insert(id, old);
        }
        self.seed()
    }

    // Never reuse a revision that was visible, including a read-only
    // predecessor's. Retain only Markdown for older, unchanged runs.
    fn rewind(&mut self, keep: usize) -> io::Result<()> {
        if keep == self.accepted.len() {
            return Ok(());
        }
        self.boundary = None;
        for (id, note) in std::mem::take(&mut self.documents) {
            self.retired
                .insert(id, note.offset + note.document.revision() + 1);
        }
        for link in self.accepted.drain(keep..) {
            for id in link.slots {
                let old = self.archived.remove(&id).unwrap();
                self.retired.insert(id, old.offset + 1);
            }
        }
        self.seed()
    }

    fn seed(&mut self) -> io::Result<()> {
        self.seeds.clear();
        self.run = self.accepted.last().map(|link| link.run);
        if let Some(link) = self.accepted.last() {
            for id in &link.slots {
                let (text, next) = self.archived[id].past.as_ref().unwrap();
                self.seeds.push((
                    next.clone(),
                    Document::successor(id, text).map_err(invalid)?,
                ));
            }
        }
        Ok(())
    }

    pub(super) fn replay(&mut self, runs: &NoteRuns, arrival: &[Id]) -> io::Result<()> {
        let mut previous = None;
        let mut keep = 0;
        'next: loop {
            for candidate in runs.proposals(previous) {
                let digest = candidate.claimed_digest();
                // Only a verified, insufficient prefix rejects a digest.
                // Bad tips can never poison another signer's proposal.
                if self.rejected.contains(&digest) {
                    continue;
                }
                let (event, order) = candidate.coverage_key();
                let retained = self
                    .accepted
                    .get(keep)
                    .is_some_and(|link| link.run == digest);
                if let Some(&(cached, valid)) = self.coverage.get(&event)
                    && cached == order
                {
                    if !valid {
                        continue;
                    }
                    if retained {
                        previous = Some(digest);
                        keep += 1;
                        continue 'next;
                    }
                }
                let prefix = candidate.prefix().map_err(invalid)?;
                self.coverage.insert(event, (order, prefix.is_some()));
                let Some(prefix) = prefix else {
                    continue;
                };
                if retained {
                    previous = Some(digest);
                    keep += 1;
                    continue 'next;
                }
                if self.run != previous || self.boundary.as_ref().is_none_or(|b| b.digest != digest)
                {
                    // An invalid proposal must not integrate a single
                    // Automerge change or perturb live revision numbers.
                    if !prefix.full {
                        let mut remaining = MAX_OPERATIONS;
                        for (id, edits) in self.groups(prefix.edits.clone(), keep).groups {
                            let mut probe = Note::default();
                            if let Some(note) = self.documents.get(&id) {
                                probe.positions.clone_from(&note.positions);
                            }
                            probe.select(&edits, remaining);
                            if probe.full {
                                remaining = 0;
                                break;
                            }
                            remaining -= probe.operations;
                        }
                        if !Self::exhausted(false, remaining) {
                            self.rejected.insert(digest);
                            continue;
                        }
                    }
                    self.rewind(keep)?;
                    self.apply_prefix(prefix, arrival.iter());
                }
                if self.boundary.as_ref().is_none_or(|b| b.digest != digest) {
                    self.rejected.insert(digest);
                    continue;
                }
                self.advance(digest)?;
                previous = self.run;
                keep += 1;
                continue 'next;
            }
            return self.rewind(keep);
        }
    }

    pub(in crate::network) async fn next(&mut self) {
        let Some(worker) = &mut self.worker else {
            return std::future::pending().await;
        };
        // Keep the handle across cancelled select! arms. Consume it on
        // either completion path, including a panic inside spawn_blocking.
        match worker.await {
            Ok(Ok(notes)) => *self = notes,
            Ok(Err(_)) | Err(_) => {
                self.worker = None;
                self.unavailable = true;
                eprintln!("Notes unavailable: reconstruction failed.");
            }
        }
    }

    pub(in crate::network) fn continue_notes(
        &mut self,
        chat: &mut Chat,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        command: &Value,
    ) -> Result<()> {
        if !self.refresh(chat, history, directory)? {
            return Err("Notes changed. Check the current notes before continuing.".into());
        }
        let grant = directory
            .local_grant(history.local)
            .ok_or("no permission to edit document")?;
        let link = self
            .offer(chat)
            .filter(|link| {
                command["chat"] == GENERAL_CHAT && command["prefix"] == hex::encode(link.digest)
            })
            .ok_or("Notes changed. Check the current notes before continuing.")?;
        let received = now();
        let message = Envelope {
            id: format!("continue-{}", hex::encode(link.digest)),
            chat: GENERAL_CHAT.into(),
            text: DEFAULT.into(),
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            chat.channel
                .compose_continuation(&directory.roster, &grant, key, &message, link)
                .map_err(invalid)?,
        );
        chat.commit_local(history, directory, key, &inner, received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::general::tests::{message, reopen};
    use crate::{existing_identity, network::configure_fixture};
    use lalia_core::history::channel::General;

    fn project(notes: &mut Notes, room: &General) {
        let runs = room.note_runs(None).unwrap().unwrap();
        let order = runs.order.clone();
        notes.replay(&runs, &order).unwrap();
        notes.current(runs, order.iter()).unwrap();
    }

    #[tokio::test]
    async fn failed_projection_is_local_to_notes_until_the_verified_input_changes() {
        use crate::network::paused::session;
        use lalia_core::SAFE_CHAT;
        for panic in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
            let local = existing_identity(path).unwrap().public();
            let (directory, _) = Directory::load(path, local).unwrap();
            let mut peer = session(path, Arc::new(directory)).unwrap();
            let edit =
                json!({"op":"edit","chat":GENERAL_CHAT,"id":DEFAULT,"base":0,"text":"saved"});
            peer.apply(edit.clone()).unwrap();
            let initial = peer.snapshot(None, None).unwrap();
            let rev = initial["docs"][0]["revision"].as_u64().unwrap();
            let runs = peer
                .general
                .as_ref()
                .unwrap()
                .channel
                .note_runs(None)
                .unwrap()
                .unwrap();
            peer.notes.launch(runs, move |_, _| {
                assert!(!panic, "injected projection panic");
                Err(invalid("injected projection error"))
            });
            peer.notes.next().await;
            assert!(peer.notes.worker.is_none());
            assert_eq!(
                peer.apply(edit).unwrap_err().to_string(),
                "Notes unavailable"
            );
            for (chat, text) in [(SAFE_CHAT, "help"), (GENERAL_CHAT, "hello")] {
                peer.apply(json!({"op":"submit","chat":chat,"id":text,"text":text}))
                    .unwrap();
                let view = peer.snapshot(None, None).unwrap();
                assert_eq!(view["notes_unavailable"], true);
                assert_eq!(view["docs"], json!([]));
                assert!(
                    view["rows"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|row| { row["chat"] == chat && row["text"] == text })
                );
                assert!(peer.notes.worker.is_none());
            }
            // A newly committed edit changes the verified order. Use a
            // separate projection so the failed one sees it only on refresh.
            Notes::default()
                .edit(
                    peer.general.as_mut().unwrap(),
                    &mut peer.history,
                    &peer.directory,
                    &peer.key,
                    Draft {
                        id: DEFAULT.into(),
                        base: rev,
                        text: "updated".into(),
                        token: None,
                    },
                )
                .unwrap();
            let view = peer.snapshot(None, None).unwrap();
            assert!(view.get("notes_unavailable").is_none());
            assert_eq!(view["docs"][0]["text"], "updated");
            assert!(view["docs"][0]["revision"].as_u64().unwrap() > rev + 1);
        }
    }

    fn post(id: &str) -> Envelope {
        Envelope {
            text: DEFAULT.into(),
            ts: Some(1),
            ..message(id)
        }
    }

    fn filled(path: &Path) -> (General, Notes, Arc<Directory>, SigningKey, iroh::EndpointId) {
        let (directory, other) = crate::network::direct::paired_profiles(path).unwrap();
        let path = path.join("reader");
        let local = existing_identity(&path).unwrap().public();
        let roster = &directory.roster;
        let (_, founder) = Directory::load(&path, local).unwrap();
        let a = directory.local_grant(local).unwrap();
        let mut room = General::open(roster).unwrap();
        let mut notes = Notes::default();
        let author = hex::encode(local.as_bytes());
        let mut doc = Document::default();
        let insert = doc
            .splice(&author, 0, 0, &"x".repeat(notes::MAX_TEXT))
            .unwrap()
            .unwrap();
        let clear = doc
            .splice(&author, 0, notes::MAX_TEXT, "")
            .unwrap()
            .unwrap();
        for i in 0..31 {
            let mut msg = post(&format!("fill-{i}"));
            if i >= 2 {
                msg.text = format!("note-{:032x}", i / 2);
            }
            let edit = if i % 2 == 0 { &insert } else { &clear };
            let inner = room
                .compose_note(roster, &a, &founder, &msg, edit, None)
                .unwrap();
            room.stage(roster, &inner, 1).unwrap().install();
            if i == 15 {
                let prefix = room
                    .note_runs(None)
                    .unwrap()
                    .unwrap()
                    .current(None)
                    .unwrap();
                let early = room
                    .compose_continuation(
                        roster,
                        &a,
                        &founder,
                        &post("early"),
                        &prefix.boundary.unwrap(),
                    )
                    .unwrap();
                room.stage(roster, &early, 1).unwrap().install();
                project(&mut notes, &room);
                assert!(notes.run.is_none());
                assert_eq!(notes.operations_left, MAX_OPERATIONS / 2);
            }
        }
        project(&mut notes, &room);
        (room, notes, directory, founder, other)
    }

    #[test]
    fn the_first_exhausted_prefix_wins_even_if_its_proposal_arrives_last() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut room, mut notes, directory, founder, other) = filled(tmp.path());
        let local = existing_identity(&tmp.path().join("reader"))
            .unwrap()
            .public();
        let roster = &directory.roster;
        let a = directory.local_grant(local).unwrap();
        let b = directory.local_grant(other).unwrap();
        let guest = SigningKey::from_bytes(&[42; 32]);
        let first = notes.boundary.clone().unwrap();
        // Neither an early, well-formed proposal nor a false digest may
        // advance the run, including across repeated inventory changes.
        for i in 0..64u8 {
            let mut bad = first.clone();
            bad.digest = [i; 32];
            let inner = room
                .compose_continuation(roster, &a, &founder, &post(&format!("invalid-{i}")), &bad)
                .unwrap();
            room.stage(roster, &inner, 1).unwrap().install();
            if i % 8 == 7 {
                project(&mut notes, &room);
                assert!(notes.run.is_none());
                assert_eq!(notes.boundary.as_ref().unwrap().digest, first.digest);
            }
        }
        let delayed = room
            .compose_continuation(roster, &b, &guest, &post("first"), &first)
            .unwrap();
        // One more authorized edit gives a different, also exhausted,
        // prefix. Its continuation is one level deeper in signed order.
        let change = notes.documents[DEFAULT]
            .document
            .clone()
            .edit(&hex::encode(local.as_bytes()), 2, "later")
            .unwrap()
            .unwrap();
        let edit = room
            .compose_note(roster, &a, &founder, &post("extra"), &change, None)
            .unwrap();
        room.stage(roster, &edit, 2).unwrap().install();
        project(&mut notes, &room);
        let second = notes.boundary.clone().unwrap();
        assert_ne!(first.digest, second.digest);
        let later = room
            .compose_continuation(roster, &a, &founder, &post("second"), &second)
            .unwrap();
        room.stage(roster, &later, 3).unwrap().install();
        project(&mut notes, &room);
        assert_eq!(notes.run, Some(second.digest));
        assert_eq!(notes.archived[DEFAULT].past.as_ref().unwrap().0, "later");
        room.stage(roster, &delayed, 4).unwrap().install();
        project(&mut notes, &room);
        assert_eq!(notes.run, Some(first.digest));
        assert!(notes.archived[DEFAULT].past.as_ref().unwrap().0.is_empty());
        let mut cold = Notes::default();
        project(&mut cold, &room);
        assert_eq!(cold.run, notes.run);
        assert_eq!(cold.slots, notes.slots);
    }

    #[test]
    fn only_a_witnessed_continuation_survives_removal_and_old_bases_stay_retired() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut room, mut notes, directory, founder, other) = filled(tmp.path());
        let path = tmp.path().join("reader");
        let local = existing_identity(&path).unwrap().public();
        let roster = &directory.roster;
        let guest = SigningKey::from_bytes(&[42; 32]);
        let a = directory.local_grant(local).unwrap();
        let b = directory.local_grant(other).unwrap();
        let link = notes.boundary.clone().unwrap();
        let proposal = room
            .compose_continuation(roster, &b, &guest, &post("guest"), &link)
            .unwrap();
        let competing = room
            .compose_continuation(roster, &a, &founder, &post("owner"), &link)
            .unwrap();
        room.stage(roster, &proposal, 2).unwrap().install();
        project(&mut notes, &room);
        let run = notes.run.unwrap();
        let archived = notes.archived[DEFAULT].offset;
        let (heads, _) = roster
            .removal_heads(b.account, &[room.history()], None)
            .unwrap();
        let root = SigningKey::from_bytes(
            &std::fs::read(path.join("network.root"))
                .unwrap()
                .try_into()
                .unwrap(),
        );
        let witnessed = roster.remove(&root, b.account, &heads).unwrap();
        room.recheck(&witnessed).unwrap();
        project(&mut notes, &room);
        assert_eq!(notes.run, Some(run));
        assert_eq!(notes.archived[DEFAULT].offset, archived);
        let withdrawn = roster.remove(&root, b.account, &[]).unwrap();
        room.recheck(&withdrawn).unwrap();
        project(&mut notes, &room);
        assert!(notes.archived.is_empty() && notes.run.is_none());
        assert!(notes.documents[DEFAULT].offset > archived);

        // A second signer can propose the same boundary independently.
        // Even a valid new-run change cannot claim its predecessor's ID.
        room.recheck(roster).unwrap();
        room.stage(roster, &competing, 3).unwrap().install();
        let insert = Document::default()
            .edit(&hex::encode(local.as_bytes()), 0, "wrong")
            .unwrap()
            .unwrap();
        let wrong = room
            .compose_note(roster, &a, &founder, &post("wrong"), &insert, Some(run))
            .unwrap();
        room.stage(roster, &wrong, 4).unwrap().install();
        project(&mut notes, &room);
        assert_eq!(notes.run, Some(run));
        assert!(notes.omitted && !notes.documents.contains_key(DEFAULT));
        assert!(notes.archived[DEFAULT].offset > archived);
        assert_eq!(notes.operations_left, MAX_OPERATIONS);
    }

    #[tokio::test]
    async fn a_committed_link_recovers_before_projection_and_excludes_late_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let mut notes = Notes::default();
        notes
            .edit(
                &mut chat,
                &mut history,
                &directory,
                &key,
                Draft {
                    id: DEFAULT.into(),
                    base: 0,
                    text: "original".into(),
                    token: None,
                },
            )
            .unwrap();
        notes.refresh(&chat, &history, &directory).unwrap();
        let grant = directory.local_grant(local).unwrap();
        let post = |id: String, text: String| Envelope {
            id,
            chat: GENERAL_CHAT.into(),
            text,
            ts: Some(now()),
            reply: None,
            extensions: Default::default(),
        };
        // Reuse the same two changes on independent documents. Each has
        // its own actor sequence and contributes to the real shared limit.
        let mut doc = Document::default();
        let author = hex::encode(local.as_bytes());
        let insert = doc
            .splice(&author, 0, 0, &"a".repeat(notes::MAX_TEXT))
            .unwrap()
            .unwrap();
        let clear = doc
            .splice(&author, 0, notes::MAX_TEXT, "")
            .unwrap()
            .unwrap();
        for i in 0..31 {
            let message = post(format!("fill-{i}"), format!("note-{:032x}", i / 2));
            let edit = if i % 2 == 0 { &insert } else { &clear };
            let inner = chat
                .channel
                .compose_note(&directory.roster, &grant, &key, &message, edit, None)
                .unwrap();
            chat.commit_local(&mut history, &directory, &key, &inner, now())
                .unwrap();
        }
        notes.refresh(&chat, &history, &directory).unwrap();
        let run = notes.offer(&chat).unwrap().digest;
        let inner = chat
            .channel
            .compose_continuation(
                &directory.roster,
                &grant,
                &key,
                &post("move".into(), DEFAULT.into()),
                notes.offer(&chat).unwrap(),
            )
            .unwrap();
        chat.commit_local(&mut history, &directory, &key, &inner, now())
            .unwrap();
        // Simulate a restart after commit but before projecting the link.
        drop((notes, history, chat));
        let (mut history, mut chat) = reopen(path, &directory, &key);
        let mut notes = Notes::default();
        assert!(!notes.refresh(&chat, &history, &directory).unwrap());
        // A late position arrives while the worker owns the old inputs.
        // It must not change the text covered by the signed predecessor.
        let mut original = Document::default();
        original.edit(&author, 0, "original").unwrap();
        let late = original.edit(&author, 1, "late").unwrap().unwrap();
        let inner = chat
            .channel
            .compose_note(
                &directory.roster,
                &grant,
                &key,
                &post("late".into(), DEFAULT.into()),
                &late,
                None,
            )
            .unwrap();
        chat.commit_local(&mut history, &directory, &key, &inner, now())
            .unwrap();
        let mut view = json!({});
        notes.next().await;
        notes
            .decorate(&mut view, &chat, &history, &directory, true)
            .unwrap();
        assert!(view["note_budget"]["continue"].is_null());
        assert_eq!(view["docs"][0]["text"], "original");
        let successor = NoteBoundary::successor(run, DEFAULT).unwrap();
        assert_eq!(view["docs"][0]["successor"], successor);
        assert_eq!(notes.documents[&successor].document.text(), "original");
        assert_eq!(notes.documents[&successor].document.revision(), 1);
        assert_eq!(view["docs"][0]["editable"], false);
        assert_eq!(view["note_budget"]["operations"], MAX_OPERATIONS);
        assert!(
            notes
                .edit(
                    &mut chat,
                    &mut history,
                    &directory,
                    &key,
                    Draft {
                        id: DEFAULT.into(),
                        base: 1,
                        text: "wrong".into(),
                        token: None,
                    }
                )
                .is_err()
        );
    }
}
