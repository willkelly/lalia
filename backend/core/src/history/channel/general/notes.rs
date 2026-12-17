//! One signed boundary for General's shared edit budget. The link names
//! exactly the history the signer saw, never a receiver's arrival prefix.
use super::*;
use sha2::{Digest as _, Sha256};

const MAX_EDITS: usize = 16_384;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CHANGE: usize = 2 * crate::notes::MAX_TEXT;

impl NotePrefix {
    pub const OPERATIONS: usize = 512 * 1024;
}

#[derive(Clone, PartialEq, Eq)]
pub struct NoteBoundary {
    previous: Option<Id>,
    pub digest: Id,
    tips: Vec<u8>,
}

impl NoteBoundary {
    pub fn successor(run: Id, document: &str) -> Result<String, Error> {
        let hash = signed::hash("noteNext", &Array(vec![bytes(run), Text(document.into())]))?;
        Ok(format!("note-{}", HEXLOWER.encode(&hash[..16])))
    }
}

struct Link {
    event: Id,
    through: usize,
    boundary: NoteBoundary,
}

/// An authenticated claim, not yet proof of coverage.
pub struct NoteProposal<'a> {
    runs: &'a NoteRuns,
    run: &'a Run,
    link: &'a Link,
    order: Id,
}

impl NoteProposal<'_> {
    pub fn claimed_digest(&self) -> Id {
        self.link.boundary.digest
    }

    /// Reuse a coverage decision only for this signed event and the
    /// same ordered inputs in its run, under the same roster.
    pub fn coverage_key(&self) -> (Id, Id) {
        (self.link.event, self.order)
    }

    pub fn prefix(self) -> Result<Option<NotePrefix>, Error> {
        let boundary = &self.link.boundary;
        let Some(ids) = self.runs.covered(self.run, self.link)? else {
            return Ok(None);
        };
        let prefix = self.runs.prefix(boundary.previous, ids.into_iter())?;
        Ok((prefix.boundary.as_ref() == Some(boundary)).then_some(prefix))
    }
}

#[derive(Default)]
struct Run {
    edits: Vec<Id>,
    links: Vec<Link>,
}

struct Input {
    body: std::sync::Arc<[u8]>,
    created: i64,
    author: (Id, Id),
}

/// Own just the verified Notes inputs. A driver can hand them to a
/// worker without copying message bodies or sharing the live channel.
pub struct NoteRuns {
    inputs: BTreeMap<Id, Input>,
    pub order: Vec<Id>,
    pub through: usize,
    runs: BTreeMap<Option<Id>, Run>,
}

impl General {
    pub fn compose_continuation(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        boundary: &NoteBoundary,
    ) -> Result<Vec<u8>, Error> {
        if !self
            .channel
            .supports_kind(BodyKind::NoteRun, &grant.device, Some(roster))
        {
            return Err(Error::Unauthorized);
        }
        self.compose_post(
            roster,
            grant,
            key,
            post,
            Content::ContinueNotes(boundary.previous, boundary.digest, boundary.tips.clone()),
        )
    }

    /// Compare all verified IDs before decoding. An unrelated post can
    /// reveal a contradiction; invalidate the cache on roster change too.
    pub fn note_runs(&self, cached: Option<&[Id]>) -> Result<Option<NoteRuns>, Error> {
        let channel = &self.channel;
        let mut order = Vec::new();
        for (head, state) in channel.signing_slots()? {
            if state == SlotState::Event
                && matches!(
                    channel.packets[&head.event].kind,
                    BodyKind::Note | BodyKind::NoteRun
                )
            {
                order.push(head.event);
            }
        }
        if cached == Some(&order) {
            return Ok(None);
        }
        let mut runs = BTreeMap::<_, Run>::new();
        let mut inputs = BTreeMap::new();
        let mut through = 0;
        for (index, &event) in order.iter().enumerate() {
            let packet = &channel.packets[&event];
            let input = Input {
                body: channel
                    .history
                    .bodies
                    .get(&event)
                    .ok_or(Error::Malformed)?
                    .clone(),
                created: packet.created_ms,
                author: *channel
                    .note_authors
                    .get(&packet.grant.device)
                    .ok_or(Error::Malformed)?,
            };
            if packet.kind == BodyKind::Note {
                inputs.insert(event, input);
                runs.entry(None).or_default().edits.push(event);
                continue;
            }
            match input.message()?.content {
                Content::Note(run, _) => {
                    inputs.insert(event, input);
                    runs.entry(run).or_default().edits.push(event);
                }
                Content::ContinueNotes(previous, digest, tips) => {
                    through = index + 1;
                    let run = runs.entry(previous).or_default();
                    run.links.push(Link {
                        event,
                        through: run.edits.len(),
                        boundary: NoteBoundary {
                            previous,
                            digest,
                            tips,
                        },
                    });
                }
                _ => return Err(Error::Malformed),
            }
        }
        Ok(Some(NoteRuns {
            inputs,
            order,
            through,
            runs,
        }))
    }
}

impl Input {
    fn message(&self) -> Result<Message, Error> {
        message(Profile::General, &self.body, self.created)?.ok_or(Error::Malformed)
    }
}

impl NoteRuns {
    pub fn current(&self, run: Option<Id>) -> Result<NotePrefix, Error> {
        self.prefix(
            run,
            self.runs
                .get(&run)
                .into_iter()
                .flat_map(|r| r.edits.iter().copied()),
        )
    }

    /// Only changes in this run before the signed boundary can contribute.
    /// A returning writer's older-depth concurrent changes can interleave
    /// anywhere in channel order without changing the signed selection.
    pub fn proposals(&self, previous: Option<Id>) -> impl Iterator<Item = NoteProposal<'_>> + '_ {
        self.runs.get(&previous).into_iter().flat_map(move |run| {
            // Local cache identity only. Hash each edit once even when
            // many signers propose different selections of the same run.
            let mut hash = Sha256::new();
            let mut start = 0;
            run.links.iter().map(move |link| {
                for id in &run.edits[start..link.through] {
                    hash.update(id);
                }
                start = link.through;
                NoteProposal {
                    runs: self,
                    run,
                    link,
                    order: hash.clone().finalize().into(),
                }
            })
        })
    }

    fn covered(&self, run: &Run, link: &Link) -> Result<Option<Vec<Id>>, Error> {
        let boundary = &link.boundary;
        let mut tips = BTreeMap::new();
        for &id in boundary.tips.as_chunks::<32>().0 {
            let Some(input) = self.inputs.get(&id) else {
                return Ok(None);
            };
            if tips.insert(input.author.0, id).is_some() {
                return Ok(None);
            }
        }
        let mut ids = Vec::new();
        for &event in &run.edits[..link.through] {
            let (endpoint, _) = self.inputs[&event].author;
            if let Some(&last) = tips.get(&endpoint) {
                if ids.len() == MAX_EDITS {
                    return Ok(None);
                }
                ids.push(event);
                if last == event {
                    tips.remove(&endpoint);
                    if tips.is_empty() {
                        break;
                    }
                }
            }
        }
        // Even a maximum change at every position cannot exhaust the
        // operation budget below this count. The independent bytes,
        // endpoints and events limits must all have headroom too.
        if ids.len() < MAX_EDITS.min(MAX_NOTE_TIPS)
            && ids.len() * MAX_CHANGE <= NotePrefix::OPERATIONS - MAX_CHANGE
            && ids.len() * crate::MAX_ENVELOPE <= MAX_BYTES - crate::MAX_ENVELOPE
        {
            return Ok(None);
        }
        if !tips.is_empty() || digest(boundary.previous, &ids)? != boundary.digest {
            return Ok(None);
        }
        Ok(Some(ids))
    }

    fn prefix(
        &self,
        previous: Option<Id>,
        events: impl Iterator<Item = Id>,
    ) -> Result<NotePrefix, Error> {
        let mut remaining = MAX_BYTES;
        let mut edits = Vec::new();
        let mut ids = Vec::new();
        let mut tips = BTreeMap::new();
        for event in events {
            let input = &self.inputs[&event];
            let len = input.body.len();
            if edits.len() == MAX_EDITS || len > remaining || tips.len() == MAX_NOTE_TIPS {
                break;
            }
            remaining -= len;
            let (endpoint, account) = input.author;
            tips.insert(endpoint, event);
            ids.push(event);
            let Message {
                post,
                content: Content::Note(_, change),
            } = input.message()?
            else {
                return Err(Error::Malformed);
            };
            edits.push(NoteEdit {
                event,
                endpoint,
                account,
                document: post.text,
                client_id: post.id,
                edit: Edit::from_change(HEXLOWER.encode(&endpoint), change),
            });
        }
        let full = edits.len() == MAX_EDITS
            || remaining < crate::MAX_ENVELOPE
            || tips.len() == MAX_NOTE_TIPS;
        let boundary = if tips.is_empty() {
            None
        } else {
            let mut tips = tips.into_values().collect::<Vec<_>>();
            tips.sort_unstable();
            Some(NoteBoundary {
                previous,
                digest: digest(previous, &ids)?,
                tips: tips.concat(),
            })
        };
        Ok(NotePrefix {
            full,
            events_left: MAX_EDITS - edits.len(),
            bytes_left: remaining,
            edits,
            boundary,
        })
    }
}

fn digest(previous: Option<Id>, ids: &[Id]) -> Result<Id, Error> {
    Ok(signed::hash(
        "noteRun",
        &Array(vec![previous.map_or(Null, bytes), Bytes(ids.concat())]),
    )?)
}
