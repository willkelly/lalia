//! One shared plain-text note. A revision indexes the *local* integration
//! order; only Automerge changes and cursors cross replicas.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use automerge::legacy::{Key, ObjectId, OpId, OpType};
use automerge::transaction::{Transactable, Transaction};
use automerge::{
    ActorId, Automerge, Change, ChangeHash, Cursor, MoveCursor, ObjId, ObjType, PatchAction,
    PatchLog, ROOT, ReadDoc, ScalarValue, TextEncoding,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use unicode_segmentation::UnicodeSegmentation;

mod chunk;
mod waiting;
pub use waiting::Waiting;

/// Defer the handoff until the sender has delivered its predecessors.
pub const MISSING_DEPS: &str = "missing document dependencies";
const INVALID: &str = "invalid document change";
pub(crate) const BASE: &str = "unavailable document revision";
const RANGE: &str = "invalid UTF-16 splice range";
pub(crate) const OFFSET: &str = "invalid UTF-16 selection offset";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Position(#[serde(with = "binary")] Vec<u8>);

impl Position {
    fn cursor(&self) -> Option<(Cursor, bool)> {
        // Automerge 0.12 accepts u64 counters but narrows them to u32
        // with unwrap during lookup, and assumes the op belongs to this
        // Text. Accept only our v1 end or text cursors. Actors
        // have an eight-byte branch prefix and a nonempty endpoint ID;
        // in particular the one-byte root actor can never be a target.
        match self.0.as_slice() {
            [1, 2] => {}
            [1, 3, len @ 9..=127, payload @ .., 1 | 2] => {
                let counter = payload.get(usize::from(*len)..)?;
                // Unsigned LEB128: only four bits remain in byte five.
                if counter.len() > 4 && !matches!(counter, [_, _, _, _, 0..=15]) {
                    return None;
                }
            }
            _ => return None,
        }
        // For a right edge we want the boundary *after* this character.
        // Resolve tombstones at the gap left by deletion, not at the start
        // of an earlier character (which is what Automerge Before returns).
        let mut bytes = self.0.clone();
        let right = bytes.last() == Some(&1);
        if right {
            *bytes.last_mut()? = 2;
        }
        let cursor = Cursor::try_from(bytes.as_slice()).ok()?;
        (cursor.to_bytes() == bytes).then_some((cursor, right))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Splice {
    pub at: usize,
    pub delete: usize,
    pub insert: String,
}

/// Exactly one Automerge change. Check the actor even when replaying the
/// stored log; the enclosing author field alone is not proof of authorship.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub(crate) author: String,
    #[serde(with = "binary")]
    change: Vec<u8>,
    #[serde(flatten)]
    extensions: super::Extensions,
}

impl Edit {
    /// Signed channel bodies carry just the change. The caller supplies
    /// the authenticated endpoint; `apply` checks the embedded actor.
    pub(crate) fn from_change(author: String, change: Vec<u8>) -> Self {
        Self {
            author,
            change,
            extensions: Default::default(),
        }
    }

    pub(crate) fn change_bytes(&self) -> Option<&[u8]> {
        self.extensions.is_empty().then_some(&self.change)
    }

    /// Branch, actor sequence, change hash and operation count, independent
    /// of which dependencies have arrived. `author` is the signed endpoint.
    pub fn network_position(&self, author: &str) -> Option<(u64, u64, [u8; 32], usize)> {
        let checked = self.network_change(author)?;
        let change = checked.change;
        Some((checked.branch, change.seq(), change.hash().0, change.len()))
    }

    fn network_change(&self, author: &str) -> Option<Checked> {
        if self.author != author || self.change_bytes()?.len() > crate::MAX_ENVELOPE / 2 {
            return None;
        }
        // Replacing a full ASCII draft may delete and insert MAX_TEXT
        // scalars. A frontier of 256 heads already costs 8 KiB on the wire.
        self.checked(2 * crate::notes::MAX_TEXT, 256)
    }

    fn checked(&self, max_ops: usize, max_deps: usize) -> Option<Checked> {
        let branch = chunk::check(&self.change, &self.author, max_ops, max_deps)?;
        let change = Change::try_from(self.change.as_slice()).ok()?;
        if change.is_empty()
            || change.len() > max_ops
            // Keep headroom for subsequent local edits in Automerge's u32 IDs.
            || i32::try_from(change.max_op()).is_err()
            || !change.deps().is_sorted_by(|a, b| a < b)
        {
            return None;
        }
        let expanded = change.decode();
        let text = ObjectId::Id(OpId::new(1, &ActorId::from(ROOT_ACTOR)));
        let mut references = HashSet::new();
        let mut deleted = HashSet::new();
        let start = change.start_op().get();
        for (i, op) in expanded.operations.iter().enumerate() {
            let Key::Seq(key) = &op.key else { return None };
            if op.obj != text {
                return None;
            }
            match &op.action {
                OpType::Put(ScalarValue::Str(s))
                    if op.insert && op.pred.is_empty() && s.chars().count() == 1 => {}
                OpType::Delete
                    if !op.insert
                        && op.pred.len() == 1
                        && op.pred.get(0) == key.as_opid()
                        && deleted.insert(key.as_opid()?) => {}
                _ => return None,
            }
            if let Some(id) = key.as_opid() {
                if id.counter() < start {
                    if id.counter() <= 1
                        || id.actor().to_bytes() == ROOT_ACTOR
                        || (change.seq() == 1 && id.actor() == change.actor_id())
                    {
                        return None;
                    }
                    references.insert(id.clone());
                } else {
                    // Within this change only earlier insertions exist.
                    let index = usize::try_from(id.counter() - start).ok()?;
                    if id.actor() != change.actor_id()
                        || index >= i
                        || !expanded.operations[index].insert
                    {
                        return None;
                    }
                }
            }
        }
        // try_from doesn't check the checksum. Require the exact canonical
        // encoding too: in particular no unreferenced entries in the actor
        // table (Automerge assumes all those actors exist during import).
        if Change::from(expanded).raw_bytes() != self.change {
            return None;
        }
        Some(Checked {
            branch,
            change,
            references,
        })
    }
}

struct Checked {
    branch: u64,
    change: Change,
    references: HashSet<OpId>,
}

mod binary {
    use data_encoding::BASE64;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        BASE64
            .decode(String::deserialize(d)?.as_bytes())
            .map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    edit: Edit,
    heads: Vec<ChangeHash>,
}

#[derive(Clone, Debug)]
struct Note {
    doc: Automerge,
    object: ObjId,
    initial: [ChangeHash; 1],
    revisions: Vec<Arc<Revision>>,
    text: String,
}

// All replicas need the *same* text object, including when two people
// independently edit the empty document. Its creation isn't a user edit.
const ROOT_ACTOR: &[u8] = &[0];
static EMPTY: LazyLock<Document> = LazyLock::new(|| {
    let mut doc = Automerge::new_with_encoding(TextEncoding::Utf16CodeUnit)
        .with_actor(ActorId::from(ROOT_ACTOR));
    let mut tx = doc.transaction();
    let object = tx.put_object(ROOT, "text", ObjType::Text).unwrap();
    let initial = [tx.commit().0.unwrap()];
    Document(Arc::new(Note {
        doc,
        object,
        initial,
        revisions: Vec::new(),
        text: String::new(),
    }))
});

/// Cheap to clone when stepping unrelated parts of the state machine.
#[derive(Clone, Debug)]
pub struct Document(Arc<Note>);

impl Default for Document {
    fn default() -> Self {
        EMPTY.clone()
    }
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.revisions == other.0.revisions
    }
}

impl Eq for Document {}

// Automerge's unrestricted Myers search takes quadratic time on unrelated
// drafts. For long spans, first check if the edit distance is small enough
// to run it. Keep just the furthest x reached on each diagonal x - y.
fn small_diff(old: &[&str], new: &[&str]) -> bool {
    const LIMIT: usize = 64;
    if old.len() + new.len() <= 512 {
        return true;
    }
    if old.len().abs_diff(new.len()) > LIMIT {
        return false;
    }
    let mut frontier = [0; 2 * LIMIT + 3];
    let center = LIMIT + 1;
    for edits in 0..=LIMIT {
        let left = center - edits;
        let right = center + edits;
        for k in (left..=right).step_by(2) {
            let mut x = if k == left || (k != right && frontier[k - 1] < frontier[k + 1]) {
                frontier[k + 1]
            } else {
                frontier[k - 1] + 1
            };
            let mut y = x + center - k;
            while x < old.len() && y < new.len() && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            if x == old.len() && y == new.len() {
                return true;
            }
            frontier[k] = x;
        }
    }
    false
}

fn edges(a: &[&str], b: &[&str]) -> (usize, usize) {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (start, suffix)
}

// Blank lines, fences and repeated indentation are poor anchors. Match
// windows unique in both drafts, then take a longest increasing subsequence
// of their new positions so moving one paragraph cannot displace the rest.
fn anchors(a: &[&str], b: &[&str], run: usize) -> Vec<(usize, usize)> {
    if a.len().min(b.len()) < run {
        return vec![];
    }
    let mut positions = HashMap::new();
    for (j, window) in b.windows(run).enumerate() {
        positions
            .entry(window)
            .and_modify(|p| *p = None)
            .or_insert(Some(j));
    }
    let mut pairs = vec![None; b.len()];
    for (i, window) in a.windows(run).enumerate() {
        if let Some(&Some(j)) = positions.get(window)
            && pairs[j].replace(i).is_some()
        {
            pairs[j] = None;
            positions.remove(window);
        }
    }
    // Walk in new order. tails[n] is the last pair of the chain of
    // length n+1 ending earliest in the old text. Keep its predecessor
    // even when a later window replaces that tail.
    let mut tails: Vec<(usize, usize)> = vec![];
    let mut previous = vec![None; b.len()];
    for (j, i) in pairs.into_iter().enumerate() {
        let Some(i) = i else { continue };
        let n = tails.partition_point(|&(x, _)| x < i);
        if n > 0 {
            previous[j] = Some(tails[n - 1]);
        }
        if n == tails.len() {
            tails.push((i, j));
        } else {
            tails[n] = (i, j);
        }
    }
    let mut next = tails.last().copied();
    let mut matches = vec![];
    while let Some((i, j)) = next {
        matches.push((i, j));
        next = previous[j];
    }
    matches.reverse();
    matches
}

fn width(parts: &[&str]) -> usize {
    parts.iter().map(|s| s.encode_utf16().count()).sum()
}

const GRAPHEME_RUN: usize = 32;

// Within a gap between unique anchors, prefer substitutions to shifting
// every identical checklist row. Only keep two cost rows and a byte of
// traceback for each cell in a fixed-width band around the diagonal.
fn align(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    const BAND: usize = 32;
    const WIDTH: usize = 2 * BAND + 3;
    if a.len().abs_diff(b.len()) > BAND {
        // A large paste can shift a whole repeated block outside the band.
        // Match equal-ranked occurrences in order, skipping unrelated text.
        let mut positions = HashMap::<_, Vec<_>>::new();
        for (j, token) in b.iter().enumerate().rev() {
            positions.entry(token).or_default().push(j);
        }
        let mut start = 0;
        return a
            .iter()
            .enumerate()
            .filter_map(|(i, token)| {
                let indices = positions.get_mut(token)?;
                while let Some(j) = indices.pop() {
                    if j >= start {
                        start = j + 1;
                        return Some((i, j));
                    }
                }
                None
            })
            .collect();
    }
    #[derive(Clone, Copy)]
    enum Step {
        Diagonal,
        Delete,
        Insert,
    }
    const INF: usize = usize::MAX / 2;
    let mut trace = vec![[Step::Diagonal; WIDTH]; a.len()];
    let mut next = [INF; WIDTH];
    for i in (0..=a.len()).rev() {
        let mut costs = [INF; WIDTH];
        for j in (i.saturating_sub(BAND)..=b.len().min(i + BAND)).rev() {
            let k = j + BAND + 1 - i;
            if i == a.len() || j == b.len() {
                costs[k] = a.len() - i + (b.len() - j);
                continue;
            }
            let diagonal = next[k] + usize::from(a[i] != b[j]);
            let delete = next[k - 1] + 1;
            let insert = costs[k + 1] + 1;
            costs[k] = diagonal.min(delete).min(insert);
            if costs[k] != diagonal {
                trace[i][k] = if delete <= insert {
                    Step::Delete
                } else {
                    Step::Insert
                };
            }
        }
        next = costs;
    }
    let (mut i, mut j) = (0, 0);
    let mut matches = vec![];
    while i < a.len() && j < b.len() {
        let k = j + BAND + 1 - i;
        match trace[i][k] {
            Step::Diagonal => {
                if a[i] == b[j] {
                    matches.push((i, j));
                }
                i += 1;
                j += 1;
            }
            Step::Delete => i += 1,
            Step::Insert => j += 1,
        }
    }
    matches
}

fn gaps(a: &[&str], b: &[&str], run: usize, mut replace: impl FnMut(usize, &[&str], &[&str])) {
    let (start, suffix) = edges(a, b);
    let mut at = width(&a[..start]);
    let a = &a[start..a.len() - suffix];
    let b = &b[start..b.len() - suffix];
    let (mut x, mut y) = (0, 0);
    for (i, j) in anchors(a, b, run).into_iter().chain([(a.len(), b.len())]) {
        if i < x || j < y {
            continue; // Overlapping windows in an unchanged run.
        }
        let (from, to) = (&a[x..i], &b[y..j]);
        // Equal edges inherit the alignment of the surrounding anchors,
        // including separators that could not be anchors on their own.
        let (head, tail) = edges(from, to);
        let offset = at + width(&from[..head]);
        let from = &from[head..from.len() - tail];
        let to = &to[head..to.len() - tail];
        if (run == 1 || from.len() + to.len() <= 512) && from.len().min(to.len()) > 1 {
            let mut offset = offset;
            let (mut left, mut right) = (0, 0);
            for (p, q) in align(from, to).into_iter().chain([(from.len(), to.len())]) {
                if p != left || q != right {
                    replace(offset, &from[left..p], &to[right..q]);
                }
                if p < from.len() {
                    offset += width(&from[left..=p]);
                    left = p + 1;
                    right = q + 1;
                }
            }
        } else if !from.is_empty() || !to.is_empty() {
            replace(offset, from, to);
        }
        if i == a.len() {
            break;
        }
        at += width(&a[x..i + run]);
        x = i + run;
        y = j + run;
    }
}

fn replacements(old: &str, new: &str) -> Option<Vec<Splice>> {
    let a: Vec<_> = old.graphemes(true).collect();
    let b: Vec<_> = new.graphemes(true).collect();
    let (start, suffix) = edges(&a, &b);
    if small_diff(&a[start..a.len() - suffix], &b[start..b.len() - suffix]) {
        return None;
    }
    let a: Vec<_> = old.split_inclusive('\n').collect();
    let b: Vec<_> = new.split_inclusive('\n').collect();
    let mut splices = vec![];
    // Keep whole lines, then look inside changed runs. Small gaps can
    // preserve even single graphemes; larger rewrites need long anchors.
    gaps(&a, &b, 1, |offset, from, to| {
        let from = from.concat();
        let to = to.concat();
        let removed: Vec<_> = from.graphemes(true).collect();
        let added: Vec<_> = to.graphemes(true).collect();
        gaps(&removed, &added, GRAPHEME_RUN, |at, delete, insert| {
            splices.push(Splice {
                at: offset + at,
                delete: width(delete),
                insert: insert.concat(),
            });
        });
    });
    Some(splices)
}

// Store the ordered changes once. Regenerate derived text and historical
// frontiers, rather than trusting a second, possibly inconsistent copy.
impl Serialize for Document {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.revisions.iter().map(|r| &r.edit))
    }
}

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let edits = Vec::<Edit>::deserialize(d)?;
        let mut note = (*EMPTY.0).clone();
        for edit in edits {
            if !note.import(edit).map_err(de::Error::custom)? {
                return Err(de::Error::custom("duplicate stored document change"));
            }
        }
        note.text = note.doc.text(&note.object).map_err(de::Error::custom)?;
        Ok(Self(Arc::new(note)))
    }
}

impl Document {
    /// Like EMPTY, this transaction is part of the required noteRun
    /// feature. Never derive it from a diff or a local actor.
    pub fn successor(id: &str, text: &str) -> Result<Self, &'static str> {
        let mut doc = Self::default();
        doc.splice(&format!("seed:{id}"), 0, 0, text)?;
        Ok(doc)
    }

    pub fn revision(&self) -> u64 {
        self.0.revisions.len().try_into().unwrap()
    }

    pub fn text(&self) -> &str {
        &self.0.text
    }

    pub(crate) fn selection(
        &self,
        base: u64,
        anchor: Option<usize>,
        head: Option<usize>,
    ) -> Result<Option<[Position; 2]>, &'static str> {
        let note = &self.0;
        let heads = note.heads(base)?;
        let (anchor, head) = match (anchor, head) {
            (None, None) => return Ok(None),
            (Some(a), Some(h)) => (a, h),
            _ => return Err(OFFSET),
        };
        let len = note.doc.length_at(&note.object, heads);
        let position = |at, other| {
            if at > len {
                return Err(OFFSET);
            }
            let cursor = if at == len {
                Cursor::End
            } else {
                note.doc
                    .get_cursor(&note.object, at, Some(heads))
                    .map_err(|_| OFFSET)?
            };
            // A low surrogate can look up the same element as the high
            // surrogate. Require the exact boundary at the draft's base.
            if note
                .doc
                .get_cursor_position(&note.object, &cursor, Some(heads))
                .ok()
                != Some(at)
            {
                return Err(OFFSET);
            }
            let cursor = if at > 0 && (at > other || at == len) {
                note.doc
                    .get_cursor_moving(&note.object, at - 1, Some(heads), MoveCursor::Before)
                    .map_err(|_| OFFSET)?
            } else {
                cursor
            };
            Ok(Position(cursor.to_bytes()))
        };
        Ok(Some([position(anchor, head)?, position(head, anchor)?]))
    }

    pub(crate) fn offsets(&self, [anchor, head]: &[Position; 2]) -> Option<[usize; 2]> {
        let offset = |pos: &Position| {
            let note = &self.0;
            let (cursor, right) = pos.cursor()?;
            let at = note
                .doc
                .get_cursor_position(&note.object, &cursor, None)
                .ok()?;
            if right && note.doc.get_cursor(&note.object, at, None).ok().as_ref() == Some(&cursor) {
                let unit = note.text.encode_utf16().nth(at)?;
                Some(
                    at + if (0xd800..=0xdbff).contains(&unit) {
                        2
                    } else {
                        1
                    },
                )
            } else {
                Some(at)
            }
        };
        Some([offset(anchor)?, offset(head)?])
    }

    pub fn edit_at(&self, revision: u64) -> Option<&Edit> {
        let index = usize::try_from(revision.checked_sub(1)?).ok()?;
        Some(&self.0.revisions.get(index)?.edit)
    }

    pub fn author(&self, revision: u64) -> Option<&str> {
        Some(&self.edit_at(revision)?.author)
    }

    /// Diff the draft against precisely the changes its author saw. Unchanged
    /// runs retain their identities even across large, distant edits.
    pub fn edit(
        &mut self,
        author: &str,
        base: u64,
        text: &str,
    ) -> Result<Option<Edit>, &'static str> {
        let branch = if base == self.revision() {
            0
        } else {
            self.revision()
        };
        self.edit_on(author, base, text, branch)
    }

    /// A network writer may know of additional occupied positions outside
    /// this projection. A nonzero branch is a one-use actor at `base`.
    pub fn edit_on(
        &mut self,
        author: &str,
        base: u64,
        text: &str,
        branch: u64,
    ) -> Result<Option<Edit>, &'static str> {
        if branch == 0 && base != self.revision() {
            return Err(BASE);
        }
        let historical;
        let old = if base == self.revision() {
            self.text()
        } else {
            historical = self
                .0
                .doc
                .text_at(&self.0.object, self.0.heads(base)?)
                .map_err(|_| BASE)?;
            &historical
        };
        if let Some(splices) = replacements(old, text) {
            return self.change(author, base, branch, |tx, obj| {
                // The offsets are all relative to the historical base.
                for splice in splices.into_iter().rev() {
                    let delete = isize::try_from(splice.delete).map_err(|_| RANGE)?;
                    tx.splice_text(obj, splice.at, delete, &splice.insert)
                        .map_err(|_| INVALID)?;
                }
                Ok(())
            });
        }
        self.change(author, base, branch, |tx, obj| {
            tx.update_text(obj, text).map_err(|_| INVALID)
        })
    }

    /// Apply a simulated editor's exact range in the current text. Diffing
    /// the resulting text instead could delete a different repeated letter.
    pub fn splice(
        &mut self,
        author: &str,
        at: usize,
        delete: usize,
        insert: &str,
    ) -> Result<Option<Edit>, &'static str> {
        let end = at.checked_add(delete).ok_or(RANGE)?;
        let mut offset = 0;
        let mut started = at == 0;
        for c in self.text().chars() {
            if offset >= end {
                break;
            }
            offset += c.len_utf16();
            started |= offset == at;
        }
        if !started || offset != end {
            return Err(RANGE);
        }
        let count = isize::try_from(delete).map_err(|_| RANGE)?;
        self.change(author, self.revision(), 0, |tx, obj| {
            tx.splice_text(obj, at, count, insert).map_err(|_| INVALID)
        })
    }

    fn change(
        &mut self,
        author: &str,
        base: u64,
        branch: u64,
        update: impl FnOnce(&mut Transaction<'_>, &ObjId) -> Result<(), &'static str>,
    ) -> Result<Option<Edit>, &'static str> {
        if super::blank(author) {
            return Err("empty document author");
        }
        let heads = self.0.heads(base)?;
        // Actor sequences must be linear. A stale draft can be concurrent
        // even with *this author's* later edits. Give it a distinct branch,
        // keeping the endpoint ID unambiguous after the fixed-width prefix.
        let actor = [branch.to_be_bytes().as_slice(), author.as_bytes()].concat();
        let mut next = (*self.0).clone();
        next.doc.set_actor(ActorId::from(actor));
        let mut tx = if branch == 0 {
            next.doc.transaction()
        } else {
            next.doc
                .transaction_at(PatchLog::inactive(), heads)
                .map_err(|_| BASE)?
        };
        update(&mut tx, &next.object)?;
        let Some(hash) = tx.commit().0 else {
            return Ok(None);
        };
        let change = next.doc.get_change_by_hash(&hash).ok_or(INVALID)?;
        let edit = Edit::from_change(author.to_owned(), change.raw_bytes().to_vec());
        next.record(edit.clone());
        self.publish(next)?;
        Ok(Some(edit))
    }

    /// `author` is the authenticated endpoint, never a name from the frame.
    /// Replays return false. Errors (including missing dependencies) leave
    /// no queued changes that could take effect without a revision later.
    pub fn apply(&mut self, author: &str, edit: Edit) -> Result<bool, &'static str> {
        if author != edit.author {
            return Err("wrong document author");
        }
        let mut next = (*self.0).clone();
        if !next.import(edit)? {
            return Ok(false);
        }
        self.publish(next)?;
        Ok(true)
    }

    fn publish(&mut self, mut next: Note) -> Result<(), &'static str> {
        next.text = next.doc.text(&next.object).map_err(|_| INVALID)?;
        self.0 = Arc::new(next);
        Ok(())
    }

    /// Sequential UTF-16 patches from the last snapshot, not the draft base.
    pub fn splices_since(&self, base: u64) -> Result<Vec<Splice>, &'static str> {
        let before = self.0.heads(base)?;
        let after = self.0.heads(self.revision())?;
        if before == after {
            return Ok(Vec::new());
        }
        self.0
            .doc
            .diff(before, after)
            .into_iter()
            .map(|patch| match patch.action {
                PatchAction::SpliceText { index, value, .. } => Ok(Splice {
                    at: index,
                    delete: 0,
                    insert: value.make_string(),
                }),
                PatchAction::DeleteSeq { index, length } => Ok(Splice {
                    at: index,
                    delete: length,
                    insert: String::new(),
                }),
                _ => Err(INVALID),
            })
            .collect()
    }
}

impl Note {
    fn heads(&self, revision: u64) -> Result<&[ChangeHash], &'static str> {
        if revision == 0 {
            return Ok(&self.initial);
        }
        let index = usize::try_from(revision - 1).map_err(|_| BASE)?;
        Ok(&self.revisions.get(index).ok_or(BASE)?.heads)
    }

    fn record(&mut self, edit: Edit) {
        self.revisions.push(Arc::new(Revision {
            edit,
            heads: self.doc.get_heads(),
        }));
    }

    fn import(&mut self, edit: Edit) -> Result<bool, &'static str> {
        // Paired frames have their own envelope allowance. Apply the same
        // structural checks to those and to previously stored changes.
        let checked = edit
            .checked(4 * crate::notes::MAX_TEXT, crate::MAX_ENVELOPE / 32)
            .ok_or(INVALID)?;
        self.import_checked(edit, checked)
    }

    fn import_checked(&mut self, edit: Edit, checked: Checked) -> Result<bool, &'static str> {
        let Checked {
            change,
            mut references,
            ..
        } = checked;
        let hash = change.hash();
        if let Some(existing) = self.doc.get_change_by_hash(&hash) {
            if existing.raw_bytes() != edit.change
                || !self.revisions.iter().any(|rev| rev.edit == edit)
            {
                return Err(INVALID);
            }
            return Ok(false);
        }
        let mut previous = change.seq() == 1;
        for hash in change.deps() {
            let dep = self.doc.get_change_meta_by_hash(hash).ok_or(MISSING_DEPS)?;
            if dep.max_op >= change.start_op().get() {
                return Err(INVALID);
            }
            previous |= dep.actor.as_ref() == change.actor_id() && dep.seq + 1 == change.seq();
        }
        if !previous {
            return Err(INVALID);
        }
        // Check targets against exactly the author's base. Concurrent edits
        // may already have deleted them in the local view.
        if !references.is_empty() {
            for item in self.doc.list_range_at(&self.object, .., change.deps()) {
                if let ObjId::Id(counter, actor, _) = item.id() {
                    references.remove(&OpId(counter, actor));
                }
                if references.is_empty() {
                    break;
                }
            }
            if !references.is_empty() {
                return Err(INVALID);
            }
        }
        self.doc.apply_changes([change]).map_err(|_| INVALID)?;
        let integrated = self.doc.get_change_by_hash(&hash).ok_or(INVALID)?;
        if integrated.raw_bytes() != edit.change {
            return Err(INVALID);
        }
        self.record(edit);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::collections::BTreeSet;

    // Changing any head needs a different required extension. In particular,
    // a concurrent merge may be larger than a single admissible edit.
    #[test]
    fn note_run_seed_heads() {
        use crate::notes::MAX_TEXT;
        for (id, text, expected) in [
            (
                "notes",
                String::new(),
                "ae2d83ba49ba3da829ff7fae54ab7e399f6a1d7a62591d4431e11a3e2f483019",
            ),
            (
                "notes",
                "# Score\n\n🎵 café\n".into(),
                "c537744f8eac03804b561427b50fc3de8f4839855fb24988e7429528b79421ad",
            ),
            (
                "note-0123456789abcdef0123456789abcdef",
                "x".repeat(MAX_TEXT),
                "2da7c991b609e892e684e33fe40c4f9ba5b5a1624a9bbeee9667d914c728b604",
            ),
            (
                "notes",
                "🐋".repeat(MAX_TEXT / 2),
                "2568c5358b7376c054397b4410a1e6d1c9a3f2711d4ccc6ce36fad6ddb2e7782",
            ),
        ] {
            let doc = Document::successor(id, &text).unwrap();
            assert_eq!(doc.text(), text);
            let [head] = doc.0.heads(doc.revision()).unwrap() else {
                panic!()
            };
            assert_eq!(data_encoding::HEXLOWER.encode(&head.0), expected);
        }
    }

    fn restored(doc: &Document) -> Document {
        serde_json::from_slice(&serde_json::to_vec(doc).unwrap()).unwrap()
    }

    fn check_splices(doc: &Document, base: u64, before: &str) {
        let mut units: Vec<_> = before.encode_utf16().collect();
        for Splice { at, delete, insert } in doc.splices_since(base).unwrap() {
            let end = at + delete;
            assert!(String::from_utf16(&units[..at]).is_ok());
            assert!(String::from_utf16(&units[end..]).is_ok());
            units.splice(at..end, insert.encode_utf16());
        }
        assert_eq!(String::from_utf16(&units).unwrap(), doc.text());
    }

    #[test]
    fn a_shifted_draft_preserves_a_concurrently_deleted_line() {
        let old: String = (1..=600).map(|i| format!("Line {i}\r\n")).collect();
        let draft = old
            .replace("Line 3\r\n", &format!("{}\r\nLine 3\r\n", "x".repeat(40)))
            .replace("Line 590", &format!("Line 590{}", "y".repeat(30)));
        let mut doc = Document::default();
        doc.edit("a", 0, &old).unwrap();
        let before = old.replace("Line 300\r\n", "");
        doc.edit("b", 1, &before).unwrap();
        doc.edit("a", 1, &draft).unwrap();
        assert_eq!(doc.text(), draft.replace("Line 300\r\n", ""));
        check_splices(&doc, 2, &before);
    }

    #[hegel::test]
    fn paragraph_separators_do_not_displace_concurrent_deletions(tc: TestCase) {
        let separator = tc.draw(gs::sampled_from(&[
            "\n", "---\n", "```\n", "\r\n", "}\n", "\n\n",
        ]));
        let count = tc.draw(gs::integers::<usize>().min_value(35).max_value(55));
        let position = tc.draw(gs::integers::<usize>().min_value(1).max_value(10));
        let remove = tc.draw(gs::integers::<usize>().min_value(12).max_value(count - 5));
        let other = tc.draw(
            gs::integers::<usize>()
                .min_value(remove + 2)
                .max_value(count - 2),
        );
        let remote = tc.draw(gs::sampled_from(&["", "remote edit\r", "🐳\n"]));
        let paragraphs: Vec<_> = (0..count)
            .map(|i| format!("Section {i} — text\n{separator}"))
            .collect();
        let old = paragraphs.concat();
        let mut draft = paragraphs.clone();
        draft[other] = format!("updated {other}\n{separator}");
        draft[count - 1] = "fixed typo\n".into();
        draft.insert(position, format!("{}\n{separator}", "new text ".repeat(10)));
        let mut doc = Document::default();
        doc.edit("a", 0, &old).unwrap();
        let at = paragraphs[..remove].concat().encode_utf16().count();
        doc.splice("b", at, paragraphs[remove].encode_utf16().count(), remote)
            .unwrap();
        let before = doc.text().to_owned();
        doc.edit("a", 1, &draft.concat()).unwrap();
        draft[remove + 1] = remote.to_owned();
        assert_eq!(doc.text(), draft.concat());
        check_splices(&doc, 2, &before);
    }

    #[hegel::test]
    fn scattered_checklist_edits_keep_a_peers_change_in_place(tc: TestCase) {
        let count = tc.draw(gs::sampled_from(&[80, 511, 512, 513, 600]));
        let row = tc.draw(gs::integers::<usize>().min_value(2).max_value(count - 3));
        let positions =
            tc.draw(gs::vecs(gs::integers::<usize>().max_value(count - 1)).max_size(16));
        let line = "- [ ] \n";
        let old = line.repeat(count);
        let mut draft = vec![line.to_owned(); count];
        for i in positions.into_iter().chain([0, count - 1]) {
            if i != row {
                draft[i] = format!("- [ ] {}\n", "a".repeat(40));
            }
        }
        let mut doc = Document::default();
        doc.edit("a", 0, &old).unwrap();
        let (delete, insert) = tc.draw(gs::sampled_from(&[
            (7, ""),
            (0, "added 🐳\n"),
            (7, "- [x] \n"),
        ]));
        doc.splice("b", row * line.len(), delete, insert).unwrap();
        doc.edit("a", 1, &draft.concat()).unwrap();
        draft[row].replace_range(..delete, insert);
        assert_eq!(doc.text(), draft.concat());
    }

    #[test]
    fn a_distant_paste_preserves_short_graphemes_and_shifted_repeated_blocks() {
        let block = "a\n".repeat(1000);
        let old = format!("A👩‍💻B\n{block}");
        for shift in [31, 32, 33, 100] {
            let mut doc = Document::default();
            doc.edit("a", 0, &old).unwrap();
            doc.splice("b", 1, 5, "").unwrap();
            doc.splice("b", 3 + 500 * 2, 2, "").unwrap();
            let before = doc.text().to_owned();
            let prefix = "b\n".repeat(shift);
            let draft = format!("X👩‍💻Y\n{prefix}{block}c\n");
            doc.edit("a", 1, &draft).unwrap();
            assert_eq!(doc.text(), format!("XY\n{prefix}{}c\n", "a\n".repeat(999)));
            check_splices(&doc, 3, &before);
        }
    }

    #[test]
    fn dense_changes_preserve_interleaved_untouched_rows() {
        for count in [511, 512, 513, 600] {
            let old: String = (0..count).map(|n| format!("a{n}\nb{n}\n")).collect();
            let new = old.replace('a', "x");
            let changes = replacements(&old, &new).unwrap();
            assert_eq!(changes.len(), count);
            for splice in changes {
                assert_eq!(&old[splice.at..splice.at + splice.delete], "a");
                assert_eq!(splice.insert, "x");
            }
        }
    }

    #[hegel::test]
    fn distant_draft_edits_preserve_concurrent_deletions(tc: TestCase) {
        // Straddle both small-diff cutoffs, and include much larger pastes.
        let added = tc.draw(gs::sampled_from(&[63, 64, 65, 128, 513]));
        let first = tc.draw(gs::integers::<usize>().min_value(1).max_value(added - 1));
        let side = tc.draw(gs::sampled_from(&[111, 112, 113, 300]));
        let unit = tc.draw(gs::sampled_from(&["a", "🐋", "e\u{301}", "a\r\n"]));
        let prefix = tc.draw(gs::sampled_from(&["", "🐳\r\n"]));
        let suffix = tc.draw(gs::sampled_from(&["", "\r\n🦀"]));
        let left = unit.repeat(side);
        let right = "b".repeat(side);
        let removed = tc.draw(gs::sampled_from(&["🌊", "\r\n", "👩‍💻"]));
        let old = format!("{prefix}{left}{removed}{right}{suffix}");
        let draft = |middle: &str| {
            let x = "x".repeat(first);
            let y = "漢".repeat(added - first);
            format!("{prefix}{x}{left}{middle}{right}{y}{suffix}")
        };
        let mut doc = Document::default();
        doc.edit("a", 0, &old).unwrap();
        let mut concurrent = doc.clone();
        doc.edit("a", 1, &draft(removed)).unwrap();
        assert_eq!(doc.text(), draft(removed));
        check_splices(&doc, 1, &old);

        let at = prefix.encode_utf16().count() + left.encode_utf16().count();
        concurrent
            .splice("b", at, removed.encode_utf16().count(), "")
            .unwrap();
        let before = concurrent.text().to_owned();
        concurrent.edit("a", 1, &draft(removed)).unwrap();
        assert_eq!(concurrent.text(), draft(""));
        check_splices(&concurrent, 2, &before);
    }

    #[test]
    fn a_large_stale_draft_does_not_resurrect_an_unchanged_line() {
        let mut doc = Document::default();
        let line = |n| format!("Line {n}: {}🐋\n", "a".repeat(38));
        let old: String = (1..=60).map(line).collect();
        let draft = old
            .replace(&line(5), "five\nextra\n")
            .replace(&line(55), "last\n");
        doc.edit("a", 0, &old).unwrap();
        doc.edit("b", 1, &old.replace(&line(30), "")).unwrap();
        let before = doc.text().to_owned();
        doc.edit("a", 1, &draft).unwrap();
        assert_eq!(doc.text(), draft.replace(&line(30), ""));
        check_splices(&doc, 2, &before);
        assert_eq!(restored(&doc).text(), doc.text());
    }

    #[test]
    fn large_replacements_preserve_historical_edges_and_sparse_edits_keep_the_middle() {
        let mut doc = Document::default();
        let old = format!("🐋{}end", "a".repeat(1024));
        let draft = format!("🐋{}end", "b".repeat(1024));
        doc.edit("a", 0, &old).unwrap();
        doc.splice("b", 0, 0, "before").unwrap();
        let before = doc.text().to_owned();
        doc.edit("a", 1, &draft).unwrap();
        assert_eq!(doc.text(), format!("before{draft}"));
        check_splices(&doc, 2, &before);
        let before = doc.text().to_owned();
        doc.splice("b", 400, 1, "other").unwrap();
        let sparse = format!("X{before}Y");
        doc.edit("a", 3, &sparse).unwrap();
        assert_eq!(
            doc.text(),
            format!("Xbefore🐋{}other{}endY", "b".repeat(392), "b".repeat(631))
        );
    }

    #[test]
    fn disjoint_draft_changes_preserve_concurrent_edits_after_restart() {
        let mut doc = Document::default();
        doc.edit("a", 0, "A🐋middleB").unwrap();
        doc.splice("b", 3, 6, "other").unwrap();
        let mut copy = restored(&doc);
        let draft = "X🐋middleY";
        assert_eq!(copy.edit("a", 1, draft), doc.edit("a", 1, draft));
        assert_eq!(copy.text(), "X🐋otherY");
        check_splices(&copy, 2, "A🐋otherB");
        assert_eq!(copy.edit("a", 1, "A🐋middleB"), Ok(None));
        assert_eq!(copy.revision(), 3);
        assert_eq!(copy.author(2), Some("b"));
        assert_eq!(copy.author(3), Some("a"));
        assert_eq!(restored(&copy), doc);
    }

    #[test]
    fn invalid_ranges_and_bases_are_atomic() {
        let mut doc = Document::default();
        doc.edit("a", 0, "a🌊b").unwrap();
        let before = doc.clone();
        for (at, delete) in [(2, 0), (2, 1), (1, 1), (4, 1), (5, 0), (1, usize::MAX)] {
            assert!(doc.splice("b", at, delete, "x").is_err());
        }
        assert!(doc.edit("a", u64::MAX, "").is_err());
        assert!(doc.edit("", 1, "different").is_err());
        assert_eq!(doc, before);
        doc.splice("b", 1, 2, "🐳").unwrap();
        assert_eq!(doc.text(), "a🐳b");
    }

    #[test]
    fn cursor_targets_must_be_text_ops_with_representable_counters() {
        let mut doc = Document::default();
        doc.edit("a", 0, "😀bc").unwrap();
        let [anchor, head] = doc.selection(1, Some(2), Some(3)).unwrap().unwrap();
        let mut oversized = anchor.0.clone();
        oversized.truncate(oversized.len() - 2);
        oversized.extend([0x80, 0x80, 0x80, 0x80, 0x10, 2]);
        for bytes in [oversized, vec![1, 3, 1, 0, 1, 2]] {
            assert!(doc.offsets(&[Position(bytes), head.clone()]).is_none());
        }
        doc.splice("b", 2, 1, "").unwrap();
        assert_eq!(doc.offsets(&[anchor, head]), Some([2, 2]));
    }

    #[test]
    fn equal_letters_have_distinct_identities_and_concurrent_deletes_count() {
        let mut a = Document::default();
        a.edit("a", 0, "aa").unwrap();
        let mut b = a.clone();
        let mut c = a.clone();
        let first = a.splice("a", 0, 1, "").unwrap().unwrap();
        let last = b.splice("b", 1, 1, "").unwrap().unwrap();
        let same = c.splice("c", 0, 1, "").unwrap().unwrap();
        assert!(a.apply("c", same).unwrap());
        assert_eq!(a.revision(), 3);
        assert_eq!(a.text(), "a");
        assert!(a.splices_since(2).unwrap().is_empty());
        a.apply("b", last).unwrap();
        b.apply("a", first).unwrap();
        assert_eq!(a.text(), "");
        assert_eq!(b.text(), "");
    }

    #[test]
    fn network_position_binds_the_actor_and_distinguishes_stale_drafts() {
        let mut doc = Document::default();
        let first = doc.edit("ba", 0, "🐋b").unwrap().unwrap();
        let second = doc.splice("ba", 2, 1, "cd").unwrap().unwrap();
        let stale = doc.edit("ba", 0, "x").unwrap().unwrap();
        for (edit, branch, seq, ops) in [(&first, 0, 1, 2), (&second, 0, 2, 3), (&stale, 2, 1, 1)] {
            let hash = Change::try_from(edit.change.as_slice()).unwrap().hash();
            assert_eq!(
                edit.network_position("ba"),
                Some((branch, seq, hash.0, ops))
            );
            assert_eq!(edit.network_position("a"), None);
            let forged = Edit::from_change("a".into(), edit.change.clone());
            assert_eq!(forged.network_position("a"), None);
        }
        let mut remote = Document::default();
        let mut waiting = Waiting::default();
        for edit in [&stale, &first, &second] {
            waiting.integrate(&mut remote, [0; 32], "ba", edit).unwrap();
        }
        assert_eq!(remote.text(), doc.text());
    }

    #[test]
    fn compressed_and_corrupt_chunks_never_reach_a_document() {
        let mut raw = Document::default()
            .edit("a", 0, &"a".repeat(1024))
            .unwrap()
            .unwrap();
        let mut change = Change::try_from(raw.change.as_slice()).unwrap();
        let compressed = Edit::from_change("a".into(), change.bytes().into_owned());
        assert_ne!(compressed.change, raw.change);
        raw.change[4] ^= 1; // checksum only
        for edit in [compressed, raw] {
            let mut doc = Document::default();
            assert_eq!(edit.network_position("a"), None);
            assert_eq!(
                Waiting::default().integrate(&mut doc, [0; 32], "a", &edit),
                None
            );
            assert_eq!(doc.apply("a", edit), Err(INVALID));
            assert_eq!(doc.revision(), 0);
        }
    }

    #[test]
    fn wire_bytes_and_expanded_operations_have_independent_limits() {
        let mut doc = Document::default();
        let n = crate::notes::MAX_TEXT;
        let inserted = doc.splice("a", 0, 0, &"🐋".repeat(n / 2)).unwrap().unwrap();
        assert!(inserted.change.len() > crate::MAX_ENVELOPE / 2);
        assert_eq!(inserted.network_position("a"), None);
        let mut doc = Document::default();
        doc.splice("a", 0, 0, &"a".repeat(2 * n + 1)).unwrap();
        let deleted = doc.splice("a", 0, 2 * n + 1, "").unwrap().unwrap();
        assert!(deleted.change.len() < 256);
        assert_eq!(deleted.network_position("a"), None);
        doc.splice("a", 0, 0, &"a".repeat(n)).unwrap();
        let replace = doc.splice("a", 0, n, &"b".repeat(n)).unwrap().unwrap();
        assert_eq!(replace.network_position("a").unwrap().3, 2 * n);
    }

    #[test]
    fn a_concurrent_arrival_cannot_supply_an_undeclared_text_target() {
        let mut base = Document::default();
        let initial = base.0.initial;
        base.edit("a", 0, "x").unwrap();
        let append = base.clone().splice("b", 1, 0, "y").unwrap().unwrap();
        let mut change = Change::try_from(append.change.as_slice()).unwrap().decode();
        change.deps = initial.to_vec();
        let edit = Edit::from_change("b".into(), Change::from(change).raw_bytes().to_vec());
        assert!(edit.network_position("b").is_some());
        for mut target in [Document::default(), base] {
            let before = target.clone();
            assert_eq!(
                Waiting::default().integrate(&mut target, [0; 32], "b", &edit),
                None
            );
            assert_eq!(target, before);
        }
    }

    #[test]
    fn inflated_dependency_frontiers_and_non_scalar_puts_are_not_note_edits() {
        let first = Document::default().edit("a", 0, "x").unwrap().unwrap();
        let raw = Change::try_from(first.change.as_slice()).unwrap();
        let mut wide = raw.decode();
        wide.deps = (0..=256u16)
            .map(|i| {
                let mut hash = [0; 32];
                hash[..2].copy_from_slice(&i.to_be_bytes());
                ChangeHash(hash)
            })
            .collect();
        let mut invalid = raw.decode();
        invalid.operations[0].action = OpType::Put(ScalarValue::Str("two".into()));
        for change in [wide, invalid] {
            let edit = Edit::from_change("a".into(), Change::from(change).raw_bytes().to_vec());
            assert_eq!(edit.network_position("a"), None);
        }
    }

    #[test]
    fn author_is_bound_to_each_change_even_on_replay_and_restore() {
        let mut doc = Document::default();
        let first = doc.edit("a", 0, "one").unwrap().unwrap();
        let second = doc.edit("a", 1, "ones").unwrap().unwrap();
        let mut other = Document::default();
        assert_eq!(other.apply("a", second.clone()), Err(MISSING_DEPS));
        assert!(other.apply("b", first.clone()).is_err());
        assert!(other.apply("a", first.clone()).unwrap());
        assert_eq!(other.text(), "one");
        let mut forged = first.clone();
        forged.author = "b".into();
        assert!(other.apply("b", forged.clone()).is_err());
        assert!(serde_json::from_value::<Document>(serde_json::json!([forged])).is_err());
        assert!(serde_json::from_value::<Document>(serde_json::json!([first, first])).is_err());
        let mut corrupt = second.clone();
        *corrupt.change.last_mut().unwrap() ^= 1;
        assert!(other.apply("a", corrupt).is_err());
        assert!(other.apply("a", second).unwrap());
        assert_eq!(restored(&other), doc);
    }

    #[hegel::test]
    fn unicode_drafts_and_patches_round_trip(tc: TestCase) {
        let mut doc = Document::default();
        let alphabet = ['a', 'b', '\n', '漢', '😀', '🐳', '\u{301}', '\u{200d}'];
        for _ in 0..5 {
            let text: String = tc
                .draw(gs::vecs(gs::sampled_from(&alphabet)).max_size(15))
                .into_iter()
                .collect();
            let old = doc.clone();
            doc.edit("editor", old.revision(), &text).unwrap();
            assert_eq!(doc.text(), text);
            check_splices(&doc, old.revision(), old.text());
        }
        assert_eq!(restored(&doc).text(), doc.text());
    }

    #[hegel::test]
    fn stale_drafts_and_partial_delivery_converge(tc: TestCase) {
        let mut docs = [Document::default(), Document::default()];
        let mut past = [vec![String::new()], vec![String::new()]];
        let mut sent: Vec<(&str, Edit)> = Vec::new();
        let mut live = BTreeSet::new();
        let steps = tc.draw(gs::integers::<u32>().min_value(5).max_value(16));
        for step in 0..steps {
            let i = usize::from(tc.draw(gs::booleans()));
            let doc = &mut docs[i];
            if !sent.is_empty() && tc.draw(gs::booleans()) {
                let (author, edit) = tc.draw(gs::sampled_from(&sent));
                match doc.apply(author, edit) {
                    Ok(true) => past[i].push(doc.text().to_owned()),
                    Ok(false) | Err(MISSING_DEPS) => {}
                    Err(e) => panic!("{e}"),
                }
            }
            // Use unique markers: each survives exactly once unless deleted
            // by someone who saw it, regardless of merge order.
            let base = tc.draw(gs::integers::<usize>().max_value(past[i].len() - 1));
            let mut text: Vec<_> = past[i][base].chars().collect();
            let start = tc.draw(gs::integers::<usize>().max_value(text.len()));
            let end = tc.draw(
                gs::integers::<usize>()
                    .min_value(start)
                    .max_value(text.len()),
            );
            let block = if step % 2 == 0 { 0x1f600 } else { 0x41 };
            let marker = char::from_u32(block + step).unwrap();
            live.insert(marker);
            for removed in text.splice(start..end, [marker]) {
                live.remove(&removed);
            }
            let draft: String = text.into_iter().collect();
            let author = ["a", "b"][i];
            let rev = u64::try_from(base).unwrap();
            let edit = doc.edit(author, rev, &draft).unwrap().unwrap();
            check_splices(doc, rev, &past[i][base]);
            past[i].push(doc.text().to_owned());
            sent.push((author, edit));
        }
        for doc in &mut docs {
            *doc = restored(doc);
            for (author, edit) in &sent {
                doc.apply(author, edit.clone()).unwrap();
                assert!(!doc.apply(author, edit.clone()).unwrap());
            }
            assert_eq!(doc.revision(), u64::from(steps));
            let mut actual: Vec<_> = doc.text().chars().collect();
            actual.sort_unstable();
            assert!(actual.iter().eq(&live));
        }
        assert_eq!(docs[0].text(), docs[1].text());
    }
}
