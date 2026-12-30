//! Bind a validated tree to the exact records this view offered.
use super::super::extension_window::{
    ExtensionActionDto as Action, ExtensionDrawingDto as Drawing,
    ExtensionDrawingErrorDto as Error, ExtensionLeafDto as Leaf, ExtensionRoleDto as Role,
    ExtensionViewDto as View,
};
use lalia_node::sync::app_reader::{Operation, Root, Selection};
use lalia_node::sync::app_writer::AppAction;
use lalia_node::{ChatAuthorId, EntryHash};
use std::collections::BTreeMap;
use wire::PANE as SUPPORTED;

#[cfg(any(feature = "installed-extensions", feature = "highlight-trial"))]
mod cleanup;
#[cfg(feature = "installed-extensions")]
pub(in crate::api) use cleanup::uncertain_notice;
#[cfg(any(feature = "installed-extensions", feature = "highlight-trial"))]
pub(crate) mod dated;
pub(crate) mod reduction;
pub(crate) mod wire;

const TEXT: usize = 1024;
// Bound both a single reduction and the records in one drawing.
const CHILDREN: usize = 255;
// Separate 8 MiB per table, allowing 128 bytes per entry including slack.
const RUN_IDS: usize = (8 << 20) / 128;

/// Keep only equality, scoped to one grant. Resolve the viewer from the
/// current directory, never the author of an already accepted record.
#[derive(Clone, Default)]
pub(crate) struct Authors {
    numbers: std::sync::Arc<std::sync::Mutex<BTreeMap<ChatAuthorId, u32>>>,
    viewer: Option<ChatAuthorId>,
}

impl Authors {
    #[cfg(feature = "installed-extensions")]
    pub(crate) fn viewing(&mut self, directory: &lalia_node::sync::app::Directory) {
        self.viewer = Some(
            directory
                .roster()
                .device_owner(directory.local)
                .map_or(ChatAuthorId::Device(directory.local), ChatAuthorId::Member),
        );
    }

    pub(crate) fn identify(&self, author: ChatAuthorId) -> Result<(u32, bool), Error> {
        let mut numbers = self.numbers.lock().unwrap();
        if numbers.len() >= RUN_IDS && !numbers.contains_key(&author) {
            return Err(Error::TooMuch);
        }
        let next = u32::try_from(numbers.len() + 1).map_err(|_| Error::TooMuch)?;
        let number = *numbers.entry(author).or_insert(next);
        Ok((number, Some(author) == self.viewer))
    }
}

struct Change {
    original: Root,
    id: u32,
    kind: u32,
    target: u32,
    data: Vec<u8>,
    format: u32,
    caption: (ChatAuthorId, i64),
    author: (u32, bool),
    links: Vec<Option<u32>>,
}

#[derive(Default)]
pub(crate) struct Preview {
    pub(crate) exposure: u64,
    revision: u64,
    pub(crate) view: Option<View>,
    // A repair can bring back the same original. Keep its number, never
    // its text or permission to act on a row absent from this drawing.
    numbers: BTreeMap<EntryHash, u32>,
    log: Vec<Change>,
    state: Vec<u8>,
    pub(crate) selection: Option<Selection>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub bytes: Vec<u8>,
    pub ids: Vec<u32>,
    pub captions: BTreeMap<u32, (String, i64)>,
}

impl Preview {
    /// A displaced worker leaves drafts keyed by control on the same grant.
    /// Reissue the same numbers for the same records, even if they move.
    /// The new instance has no exposure, offered records or live actions.
    pub(crate) fn resume(&mut self) -> Self {
        Self {
            numbers: std::mem::take(&mut self.numbers),
            selection: self.selection,
            ..Self::default()
        }
    }

    pub fn expose(&mut self, exposure: u64, view: Option<View>) -> bool {
        if exposure <= self.exposure
            || view.is_some_and(|v| v.width == 0 || v.height == 0 || v.scale == 0)
        {
            return false;
        }
        self.exposure = exposure;
        self.view = view;
        self.revision += 1;
        true
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.log.clear();
    }

    pub fn reset_state(&mut self) {
        self.state.clear();
    }

    pub fn painted(&mut self, next: Vec<u8>) {
        self.state = next;
    }

    #[cfg(feature = "installed-extensions")]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn number(&mut self, hash: EntryHash) -> Result<u32, Error> {
        if let Some(id) = self.numbers.get(&hash) {
            return Ok(*id);
        }
        // Never recycle an ID when an original stops being shown.
        let id = u32::try_from(self.numbers.len() + 1)
            .ok()
            .filter(|_| self.numbers.len() < RUN_IDS)
            .ok_or(Error::TooMuch)?;
        self.numbers.insert(hash, id);
        Ok(id)
    }

    #[cfg(feature = "installed-extensions")]
    pub fn visible(&self) -> bool {
        self.view.is_some()
    }

    #[cfg(feature = "installed-extensions")]
    pub fn missing_links(&self) -> bool {
        self.log.iter().any(|op| op.links.contains(&None))
    }

    pub fn accepts(&self, action: &Action) -> bool {
        self.exposure == action.exposure
            && self.revision == action.revision
            && self.view.is_some_and(|v| v.focused)
    }

    // Only a guest control may survive a redraw in the same exposure.
    // The operation and target matter even when the label is identical.
    // Target numbers are never recycled and fields all use the same rule.
    pub fn recheck(&self, action: &mut Action, old: &Tree, now: &Tree) -> bool {
        let key = action.control;
        if action.records.is_some()
            || !old.enabled.contains_key(&key)
            || old.enabled.get(&key) != now.enabled.get(&key)
            || old.pages.get(&key) != now.pages.get(&key)
            || old.saves.get(&key) != now.saves.get(&key)
            || old.leaf(key) != now.leaf(key)
        {
            return false;
        }
        action.revision = self.revision;
        self.accepts(action)
    }

    pub fn page(&mut self, tree: &Tree, action: &Action) -> bool {
        let Some((next, choice)) = tree.pages.get(&action.control) else {
            return false;
        };
        if !self.accepts(action)
            || action.records.is_some()
            || action.checked.is_some()
            || action.text.is_some()
        {
            return false;
        }
        self.selection = Some(match *choice {
            wire::Selection::All => Selection::All,
            wire::Selection::Kind(kind) => Selection::Kind(kind),
            wire::Selection::Linked(id) => {
                let Some(root) = self.original(id) else {
                    return false;
                };
                Selection::Linked(root)
            }
        });
        self.state.clone_from(next);
        self.revision += 1;
        true
    }

    fn original(&self, id: u32) -> Option<Root> {
        self.log
            .iter()
            .find(|op| op.id == id && op.target == 0)
            .map(|op| op.original)
    }

    pub fn activate(&mut self, tree: &Tree, action: Action) -> Option<AppAction> {
        if !self.accepts(&action) || action.records.is_some() {
            return None;
        }
        let &(role, kind, target) = tree.enabled.get(&action.control)?;
        let target = match target {
            0 => None,
            id => Some(self.original(id)?),
        };
        let save = tree.saves.get(&action.control);
        let data = match (role, action.text, action.checked) {
            (Role::Button, None, None) => save?.0.clone(),
            (Role::Checkbox, None, Some(v)) => minicbor::to_vec(v).ok()?,
            (Role::Field, Some(text), None)
                if text.len() <= TEXT && !text.contains(['\n', '\r']) =>
            {
                minicbor::to_vec(text).ok()?
            }
            _ => return None,
        };
        let links = save
            .into_iter()
            .flat_map(|(_, handles)| handles)
            .map(|id| self.original(*id))
            .collect::<Option<_>>()?;
        self.revision += 1;
        Some(AppAction::Record {
            root: target,
            kind,
            data,
            links,
        })
    }

    pub fn pane(&self, caption: impl Fn(ChatAuthorId) -> String) -> Option<Request> {
        let view = self.view?;
        // At most 255 * (1024 + 80) bytes plus the fixed header, well
        // inside 512 KiB. Omitted changes leave holes in the ID space.
        let mut e = wire::begin(
            "home",
            (view.width, view.height, view.scale, view.dark),
            SUPPORTED,
        );
        e.array(u64::try_from(self.log.len()).unwrap()).unwrap();
        for op in &self.log {
            wire::record(
                &mut e,
                op.format,
                op.id,
                (op.kind, op.target),
                &op.data,
                op.author,
                &op.links,
            );
        }
        let choice = match self.selection.unwrap_or(Selection::All) {
            Selection::All => wire::Selection::All,
            Selection::Kind(kind) => wire::Selection::Kind(kind),
            Selection::Linked(root) => wire::Selection::Linked(*self.numbers.get(&root.hash)?),
        };
        wire::pane_end(&mut e, &self.state, choice);
        Some(Request {
            bytes: wire::finish(e).ok()?,
            ids: self
                .log
                .iter()
                .filter(|op| op.target == 0)
                .map(|op| op.id)
                .collect(),
            captions: self
                .log
                .iter()
                .map(|op| (op.id, (caption(op.caption.0), op.caption.1)))
                .collect(),
        })
    }

    pub fn display(&self, result: &Result<Tree, Error>) -> Drawing {
        Drawing {
            exposure: self.exposure,
            revision: self.revision,
            records: None,
            directory: None,
            calendar: None,
            rows: result
                .as_ref()
                .map(|tree| tree.rows.clone())
                .unwrap_or_default(),
            error: result.as_ref().err().copied(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::extension_window::ExtensionRecordsActionDto;
    use super::*;
    use hegel::{TestCase, generators as gs};
    use minicbor::{Decoder, Encoder, bytes::ByteVec};
    use wire::Selection;

    impl Default for reduction::Fold {
        fn default() -> Self {
            Self::new(Authors::default(), (0..=255).collect(), false, false)
        }
    }

    impl Preview {
        pub(super) fn request(&self) -> Option<Request> {
            self.pane(|_| String::new())
        }

        pub(super) fn reduced(&mut self, fold: &reduction::Fold) -> Result<usize, Error> {
            Ok(self.window(fold, None)?.ok_or(Error::Invalid)?.missing)
        }

        fn load(&mut self, changes: Vec<Operation>) -> Result<usize, Error> {
            let mut fold = reduction::Fold::default();
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(fold.extend(changes, vec![], |_, n| {
                    std::future::ready(Ok(wire::Reduction {
                        keep: (0..n).map(|i| (i, true, None)).collect(),
                        free: vec![],
                    }))
                }))?;
            self.reduced(&fold)
        }
    }

    const FIELD: &[u8] = b"\x87\x03\x01\x63Add\xf5\x07\x00\x80";

    #[test]
    fn initial_selection_allows_only_all_or_a_declared_kind() {
        let ask = |reply: &[u8]| {
            wire::initial(&[0, 7].into(), |probe| {
                assert!(probe.ends_with(b"\x80\x00\x40\x80\xf6"));
                Ok(reply.to_vec())
            })
        };
        let effect = |value: &[u8]| [b"\x83\x80\x40\x82\x02".as_slice(), value].concat();
        assert_eq!(ask(b"\x83\x80\x40\xf6").unwrap(), Selection::All);
        assert_eq!(ask(&effect(b"\xf6")).unwrap(), Selection::All);
        for kind in [0, 7] {
            let reply = effect(&[kind]);
            assert_eq!(ask(&reply).unwrap(), Selection::Kind(kind.into()));
            assert_eq!(bind(&reply, &[]).err(), Some(Error::Invalid));
        }
        for bad in [
            b"\x01".as_slice(), // Undeclared kind.
            b"\x81\x07",        // No handles exist yet.
            b"\x80",
            b"\x20",
            b"\xf6\x00",
        ] {
            assert!(ask(&effect(bad)).is_err(), "{bad:?}");
        }
        assert!(ask(b"\x83\x80\x41\x00\x82\x02\x07").is_err());
        assert!(ask(b"\x83\x80\x40\x83\x01\x01\x01").is_err());
        assert_eq!(
            ask(&column(&[b"\x81\x81".as_slice(), FIELD].concat())).unwrap(),
            Selection::All
        );
        assert!(ask(&column(b"\x81\x81\x87\x03\x01\x61X\xf4\x07\x00\x81\x01")).is_err());
        assert!(ask(&column(b"\x81\x81\x86\x0b\x01\x61X\xf4\x40\x01")).is_err());
        assert!(ask(&column(b"\x81\x81\x82\x08\x01")).is_err());
        assert!(ask(&column(b"\x80")).is_err(), "empty column");
        assert!(ask(&column(b"\x81\x81\x82\x0d\xf5")).is_err());
    }

    fn column(rows: &[u8]) -> Vec<u8> {
        [b"\x83\x81".as_slice(), rows, b"\x40\xf6"].concat()
    }

    fn bind(bytes: &[u8], ids: &[u32]) -> Result<Tree, Error> {
        Tree::bind(bytes, ids, &BTreeMap::new(), |_| true)
    }

    // Disabled controls retain only the indication that they create a record.
    fn encode(tree: &Tree, disabled: (u32, u32)) -> Vec<u8> {
        let mut e = Encoder::new(Vec::new());
        e.array(3).unwrap();
        let columns = || tree.rows.chunk_by(|a, b| a[0].column == b[0].column);
        e.array(columns().count().try_into().unwrap()).unwrap();
        for rows in columns() {
            e.array(rows.len().try_into().unwrap()).unwrap();
            for row in rows {
                e.array(row.len().try_into().unwrap()).unwrap();
                for leaf in row {
                    encode_leaf(&mut e, tree, leaf, disabled);
                }
            }
        }
        e.bytes(&tree.state).unwrap().null().unwrap();
        e.into_writer()
    }

    fn encode_leaf(e: &mut Encoder<Vec<u8>>, tree: &Tree, leaf: &Leaf, disabled: (u32, u32)) {
        let Leaf {
            role,
            key,
            label,
            enabled,
            checked,
            ..
        } = leaf;
        let fallback = if leaf.creates == Some(true) {
            (disabled.0, 0)
        } else {
            disabled
        };
        let (kind, target) = tree.enabled.get(key).map_or(fallback, |&(r, k, t)| {
            assert_eq!(r, *role);
            (k, t)
        });
        let (data, links) = tree.saves.get(key).cloned().unwrap_or_default();
        match role {
            Role::Text => e.encode((0, label)),
            Role::Button => e.encode((
                1,
                key,
                label,
                enabled,
                kind,
                target,
                ByteVec::from(data),
                links,
            )),
            Role::Checkbox => e.encode((2, key, label, enabled, kind, target, checked)),
            Role::Field => e.encode((3, key, label, enabled, kind, target, links)),
            Role::Cell => e.encode((10, label, leaf.tone.unwrap(), leaf.spoken.as_ref().unwrap())),
            Role::Page => {
                let (state, selection) = tree.pages.get(key).cloned().unwrap_or_default();
                e.array(6).unwrap().u8(11).unwrap().u32(*key).unwrap();
                e.str(label).unwrap().bool(*enabled).unwrap();
                e.bytes(&state).unwrap();
                match selection {
                    Selection::All => e.null(),
                    Selection::Kind(kind) => e.u32(kind),
                    Selection::Linked(handle) => e.encode([handle]),
                }
            }
            Role::Time => panic!("no captions offered"),
        }
        .unwrap();
    }

    #[test]
    fn malformed_or_unsupported_leaves_reject_every_column() {
        for (leaf, error) in [
            (b"\x81\x09".as_slice(), Error::Invalid),
            (b"\x82\x08\x02", Error::Invalid), // No such caption.
            (b"\x82\x09\x02", Error::Invalid),
            (b"\x84\x0a\x61X\x04\x61Y", Error::Invalid),
            (b"\x84\x0a\x60\x03\x61Y", Error::Invalid),
            (b"\x84\x0a\x61X\x03\x61 ", Error::Invalid),
            (b"\x86\x01\x02\x61X\xf5\x01\x00", Error::Invalid),
            (b"\x86\x03\x02\x61X\xf5\x01\x00", Error::Invalid),
            (b"\x88\x01\x02\x61X\xf5\x01\x00\xf6\x80", Error::Invalid),
            (b"\x85\x0b\x02\x61X\xf5\x40", Error::Invalid),
            (b"\x86\x0b\x02\x61X\xf5\x60\xf6", Error::Invalid), // Text state.
            (b"\x86\x0b\x01\x61X\xf5\x40\xf6", Error::Invalid), // Reuses FIELD's key.
            (b"\x86\x0b\x02\x61X\xf5\x40\x81\x01", Error::Invalid), // Absent handle.
            (b"\x86\x0b\x02\x61X\xf5\x40\x82\x02\x02", Error::Invalid),
            (b"\x88\x0c\x02\x61X\xf5\x01\x00\x40\x80", Error::Newer),
            (b"\x82\x0d\xf4", Error::Newer),
            (b"\x81\x19\x01\x00", Error::Newer),
        ] {
            let bytes = [
                b"\x83\x82\x81\x81".as_slice(),
                FIELD,
                b"\x81\x81",
                leaf,
                b"\x40\xf6",
            ]
            .concat();
            let result = bind(&bytes, &[2]);
            let shown = Preview::default().display(&result);
            assert_eq!(shown.error, Some(error), "{leaf:?}");
            assert!(shown.rows.is_empty());
        }
    }

    fn check_reply(bytes: &[u8], count: usize) -> Option<Tree> {
        let ids: Vec<_> = (1..=u32::try_from(count).unwrap()).collect();
        let reply = bind(bytes, &ids);
        let drawing = Preview::default().display(&reply);
        let Ok(tree) = reply else {
            assert!(drawing.rows.is_empty() && drawing.error.is_some());
            return None;
        };
        assert_eq!(drawing.rows, tree.rows);
        assert_eq!(drawing.error, None);
        assert!(bytes.len() <= 65536 && tree.rows.len() <= 64);
        let mut keys = std::collections::BTreeSet::new();
        let mut total = 0;
        let mut d = Decoder::new(bytes);
        assert_eq!(d.array().unwrap(), Some(3));
        let columns = d.array().unwrap().unwrap();
        assert!(columns <= 8);
        let mut rows = tree.rows.iter();
        for column in 0..columns {
            let height = d.array().unwrap().unwrap();
            assert!((1..=64).contains(&height));
            for _ in 0..height {
                let row = rows.next().unwrap();
                assert!((1..=8).contains(&row.len()));
                assert_eq!(d.array().unwrap(), Some(row.len().try_into().unwrap()));
                total += row.len();
                for leaf in row {
                    d.skip().unwrap();
                    assert_eq!(u64::from(leaf.column.unwrap_or(0)), column);
                    assert!(leaf.label.len() <= 1024);
                    if !matches!(leaf.role, Role::Text | Role::Cell) {
                        assert!(leaf.key != 0 && keys.insert(leaf.key) && !leaf.label.is_empty());
                    }
                    assert_eq!(leaf.enabled, tree.enabled.contains_key(&leaf.key));
                }
            }
        }
        assert_eq!(rows.next(), None);
        assert_eq!(d.bytes().unwrap(), tree.state.as_slice());
        d.null().unwrap();
        assert_eq!(d.position(), bytes.len());
        assert!(total <= 256);
        let disabled = (0, ids.first().copied().unwrap_or(0));
        let again = bind(&encode(&tree, disabled), &ids).unwrap();
        assert_eq!(again.rows, tree.rows);
        assert_eq!(again.enabled, tree.enabled);
        assert_eq!(again.pages, tree.pages);
        assert_eq!(again.saves, tree.saves);
        assert_eq!(again.state, tree.state);
        Some(tree)
    }

    #[hegel::test(test_cases = 100)]
    fn every_accepted_reply_round_trips_as_a_whole(tc: TestCase) {
        let pick = |max| tc.draw(gs::integers::<usize>().max_value(max));
        let count = pick(255);
        check_reply(&tc.draw(gs::binary().max_size(512)), count);
        let mut expected = Tree::default();
        let mut key = tc.draw(gs::integers::<u32>().max_value(u32::MAX - 256));
        let width = 1 + pick(7);
        let height = 1 + pick(63.min(256 / width - 1));
        let seed = tc.draw(gs::binary().min_size(8).max_size(32));
        let mut choices = seed.iter().copied().cycle();
        for _ in 0..height {
            let mut row = Vec::new();
            for _ in 0..width {
                key += 1;
                let bits = choices.next().unwrap();
                let role = [
                    Role::Text,
                    Role::Button,
                    Role::Checkbox,
                    Role::Field,
                    Role::Page,
                ][usize::from(bits % 5)];
                let enabled = role != Role::Text && bits & 4 != 0;
                let target = u32::try_from(usize::from(bits) % (count + 1)).unwrap();
                if enabled && role == Role::Page {
                    let selection = match bits & 24 {
                        0 => Selection::All,
                        8 if target != 0 => Selection::Linked(target),
                        _ => Selection::Kind(key),
                    };
                    expected.enabled.insert(key, (role, 0, 0));
                    expected.pages.insert(key, (vec![bits], selection));
                } else if enabled {
                    expected.enabled.insert(key, (role, !key, target));
                    if matches!(role, Role::Button | Role::Field) {
                        let data = if role == Role::Button {
                            vec![bits]
                        } else {
                            vec![]
                        };
                        let links = if count != 0 && target != 1 {
                            vec![1]
                        } else {
                            vec![]
                        };
                        expected.saves.insert(key, (data, links));
                    }
                }
                row.push(Leaf {
                    role,
                    key: if role == Role::Text { 0 } else { key },
                    label: format!("🍵 {bits}"),
                    enabled,
                    checked: role == Role::Checkbox && bits & 8 != 0,
                    column: None,
                    tone: None,
                    spoken: None,
                    stamp_ms: None,
                    creates: (!matches!(role, Role::Text | Role::Page) && target == 0)
                        .then_some(true),
                });
            }
            expected.rows.push(row);
        }
        let mut bytes = encode(&expected, (42, count.try_into().unwrap()));
        let shown = check_reply(&bytes, count).unwrap();
        assert_eq!(shown.rows, expected.rows);
        assert_eq!(shown.enabled, expected.enabled);
        assert_eq!(shown.pages, expected.pages);
        assert_eq!(shown.saves, expected.saves);
        assert!(check_reply(&bytes[..pick(bytes.len() - 1)], count).is_none());
        for _ in 0..=pick(3) {
            let i = pick(bytes.len() - 1);
            bytes[i] ^= tc.draw(gs::integers::<u8>().min_value(1));
            check_reply(&bytes, count);
        }

        // A definite 64-row array, one text leaf per row. Vary the last
        // label so even the oversized example is structurally complete.
        let mut edge = vec![0x83, 0x81, 0x98, 64];
        for i in 0..64 {
            let n = if i == 63 { 1011 + pick(2) } else { 1018 };
            edge.extend([0x81, 0x82, 0, 0x79]);
            edge.extend(u16::try_from(n).unwrap().to_be_bytes());
            edge.resize(edge.len() + n, b'x');
        }
        edge.extend([0x40, 0xf6]);
        assert_eq!(check_reply(&edge, count).is_some(), edge.len() <= 65536);
    }

    #[test]
    fn reject_the_whole_drawing() {
        let one = column(&[b"\x81\x81".as_slice(), FIELD].concat());
        let two = [b"\x81\x82".as_slice(), FIELD].concat();
        let read = |bytes: &[u8]| bind(bytes, &[]).err();
        assert_eq!(read(&one), None);
        for i in 0..one.len() {
            assert_eq!(read(&one[..i]), Some(Error::Invalid));
        }
        assert_eq!(
            read(&column(&[two.as_slice(), &[0x81, 13]].concat())),
            Some(Error::Newer)
        );
        assert_eq!(
            read(&column(&[two.as_slice(), FIELD].concat())),
            Some(Error::Invalid),
            "duplicate"
        );
        for (i, byte) in [
            (0, 0x9f),
            (1, 0x80),
            (1, 0x89),
            (2, 0x85),
            (4, 0),
            (6, 255),
            (9, 0),
            (11, 1),
            (12, 0xf6),
        ] {
            let mut bad = one.clone();
            bad[i + 2] = byte;
            assert_eq!(read(&bad), Some(Error::Invalid), "bad leaf {i}");
        }
        assert_eq!(read(&[one.as_slice(), &[0]].concat()), Some(Error::Invalid));
        let row = [vec![0x88], [0x82, 0, 0x60].repeat(8)].concat();
        for n in [32, 33] {
            let data = [vec![0x98, n], row.repeat(usize::from(n))].concat();
            assert_eq!(
                read(&column(&data)),
                (n > 32).then_some(Error::TooMuch),
                "total"
            );
        }
        assert_eq!(read(&column(&[0x98, 65])), Some(Error::TooMuch));
        for n in [1024_u16, 1025] {
            let mut data = vec![0x81, 0x81, 0x82, 0, 0x79];
            data.extend(n.to_be_bytes());
            data.resize(data.len() + usize::from(n), b'a');
            assert_eq!(read(&column(&data)).is_none(), n == 1024, "text bound");
        }
    }

    pub(super) fn original(n: u8) -> Root {
        Root {
            audience: [0; 32].into(),
            device: [1; 32].into(),
            event: [n; 16].into(),
            hash: [n; 32].into(),
        }
    }

    pub(super) fn entry(n: u8, kind: u32, bytes: Vec<u8>) -> Operation {
        entry_with_links(n, kind, &bytes, &[])
    }

    pub(super) fn entry_with_links(n: u8, kind: u32, bytes: &[u8], links: &[Root]) -> Operation {
        let body = lalia_node::sync::app_reader::Body::encode(bytes, links).unwrap();
        Operation {
            links: links.iter().copied().map(Some).collect(),
            id: original(n),
            item: lalia_node::AppItem {
                author: lalia_node::ChatAuthorId::Member([1; 32].into()),
                stamp_ms: i64::from(n),
                package: vec![1; 33].into(),
                format: 1,
                kind,
                root: None,
                size: body.len().try_into().unwrap(),
                body: Some(body.into()),
            },
        }
    }

    pub(super) const VIEW: View = View {
        width: 20,
        height: 12,
        scale: 1000,
        dark: false,
        focused: true,
    };

    pub(super) fn press(control: u32, revision: u64) -> Action {
        Action {
            action_id: "click".into(),
            exposure: 1,
            revision,
            control,
            records: None,
            text: None,
            checked: None,
        }
    }

    #[test]
    fn native_captions_cells_and_page_state_do_not_request_a_write() {
        let mut pane = Preview::default();
        pane.expose(1, Some(VIEW));
        let add = entry(7, 1, b"\x61A".to_vec());
        let mut edit = entry(9, 2, vec![0xf5]);
        edit.item.root = Some(add.id);
        let author = ChatAuthorId::Device(edit.id.device);
        edit.item.author = author;
        assert_eq!(pane.load(vec![add, edit]), Ok(0));
        let request = pane
            .pane(|id| if id == author { "Jo" } else { "Sam" }.into())
            .unwrap();
        assert_eq!(request.ids, [1]);
        let bytes = b"\x83\x82\x81\x82\x82\x08\x02\x82\x09\x01\
                      \x81\x82\x84\x0a\x61X\x03\x64done\x86\x0b\x07\x64Next\xf5\x42\xff\x01\x81\x01\
                      \x41\x00\xf6";
        let tree = Tree::bind(bytes, &request.ids, &request.captions, |_| true).unwrap();
        let [captions, controls] = tree.rows.as_slice() else {
            panic!("expected one row in each column")
        };
        assert_eq!(captions[0].label, "Jo"); // A change may be credited but never targeted.
        assert_eq!(captions[0].column, None);
        assert_eq!(captions[1].role, Role::Time);
        assert_eq!(captions[1].stamp_ms, Some(7));
        let cell = &controls[0];
        assert_eq!(cell.role, Role::Cell);
        assert_eq!(cell.label, "X");
        assert_eq!(cell.tone, Some(3));
        assert_eq!(cell.spoken.as_deref(), Some("done"));
        assert_eq!(cell.column, Some(1));
        assert_eq!(controls[1].column, Some(1));
        assert_eq!(controls[1].role, Role::Page);
        #[cfg(feature = "installed-extensions")]
        assert_eq!(tree.action_kind(7, false), None);
        pane.painted(tree.state.clone());
        let sent = |pane: &Preview| pane.request().unwrap().bytes;
        assert!(sent(&pane).ends_with(b"\x00\x41\x00\x81\x82\x04\xf6\xf6"));
        let revision = pane.revision;
        let mut native = press(7, revision);
        native.records = Some(ExtensionRecordsActionDto::More);
        assert!(!pane.page(&tree, &native));
        assert!(!pane.recheck(&mut native, &tree, &tree));
        assert!(pane.activate(&tree, press(7, revision)).is_none());
        assert!(pane.page(&tree, &press(7, revision)));
        assert!(!pane.page(&tree, &press(7, revision)));
        assert!(sent(&pane).ends_with(b"\x00\x42\xff\x01\x81\x82\x04\x81\x01\xf6"));
        let bytes = column(b"\x81\x81\x86\x0b\x07\x64Next\xf5\x42\xff\x01\x01");
        let by_kind = Tree::bind(&bytes, &[1], &request.captions, |kind| kind == 1).unwrap();
        assert_eq!(
            Tree::bind(&bytes, &[1], &request.captions, |kind| kind == 0).err(),
            Some(Error::Invalid)
        );
        assert!(!pane.recheck(&mut press(7, revision), &tree, &by_kind));
        assert!(pane.page(&by_kind, &press(7, pane.revision)));
        assert!(sent(&pane).ends_with(b"\x00\x42\xff\x01\x81\x82\x04\x01\xf6"));
        pane.reset_state();
        assert!(sent(&pane).ends_with(b"\x00\x40\x81\x82\x04\x01\xf6"));
        pane.clear();
        assert!(!pane.page(&tree, &press(7, pane.revision)), "stale handle");
        assert!(sent(&pane).ends_with(b"\x00\x40\x81\x82\x04\x01\xf6"));
    }

    #[test]
    fn field_submissions_resolve_the_target_and_links_in_the_current_view() {
        let mut pane = Preview::default();
        pane.expose(1, Some(VIEW));
        let add = entry(7, 1, vec![]);
        let mut edit = entry(8, 2, vec![]);
        edit.item.root = Some(add.id);
        let link = entry(9, 1, vec![]);
        let other = entry(10, 1, vec![]);
        let ops = vec![add.clone(), edit, link.clone(), other.clone()];
        assert_eq!(pane.load(ops), Ok(0));
        let ids = pane.request().unwrap().ids;
        assert_eq!(ids, [1, 3, 4]);
        let field = |target: u32, links: &[u32]| {
            let rows = minicbor::to_vec([[(3, 5, "Edit", true, 7, target, links)]]).unwrap();
            bind(&column(&rows), &ids)
        };
        for handle in [2, 5] {
            assert_eq!(field(handle, &[3]).err(), Some(Error::Invalid));
            assert_eq!(field(1, &[handle]).err(), Some(Error::Invalid));
        }
        assert_eq!(field(1, &[1]).err(), Some(Error::Invalid));
        assert_eq!(field(1, &[0]).err(), Some(Error::Invalid));
        let tree = field(1, &[4, 3]).unwrap();
        let submit = |revision| Action {
            text: Some("Tea".into()),
            ..press(5, revision)
        };
        let revision = pane.revision;
        for changed in [field(3, &[4]), field(1, &[3, 4])] {
            assert!(!pane.recheck(&mut submit(revision), &tree, &changed.unwrap()));
        }
        let mut native = submit(revision);
        native.records = Some(ExtensionRecordsActionDto::CreateAnyway);
        assert!(pane.activate(&tree, native).is_none());
        assert_eq!(
            pane.activate(&tree, submit(revision)),
            Some(AppAction::Record {
                root: Some(add.id),
                kind: 7,
                data: b"\x63Tea".to_vec(),
                links: vec![other.id, link.id],
            })
        );
        pane.load(vec![add]).unwrap();
        assert!(
            pane.activate(&tree, submit(pane.revision)).is_none(),
            "stale links"
        );
        pane.load(vec![link, other]).unwrap();
        assert!(
            pane.activate(&tree, submit(pane.revision)).is_none(),
            "stale target"
        );
    }

    #[test]
    fn only_one_current_focused_submit_can_request_a_write() {
        let mut pane = Preview::default();
        let view = VIEW;
        let tree = bind(&column(&[b"\x81\x81".as_slice(), FIELD].concat()), &[]).unwrap();
        let submit = |exposure, revision| Action {
            action_id: "submit".into(),
            exposure,
            revision,
            control: 1,
            records: None,
            text: Some("A".into()),
            checked: None,
        };
        assert!(pane.expose(1, Some(view)));
        let empty = pane.request().unwrap();
        assert_eq!(
            empty.bytes,
            b"\x8b\x64home\x14\x0c\x19\x03\xe8\xf4\x88\x00\x01\x02\x03\x08\x09\x0a\x0b\
              \x80\x00\x40\x81\x82\x04\xf6\xf6"
        );
        assert!(pane.expose(2, None));
        assert!(!pane.expose(1, Some(view)));
        assert!(pane.request().is_none(), "hidden");
        assert!(pane.activate(&tree, submit(1, 1)).is_none());
        assert!(pane.expose(
            3,
            Some(View {
                focused: false,
                ..view
            })
        ));
        assert!(pane.activate(&tree, submit(3, 3)).is_none(), "blurred");
        assert!(pane.expose(4, Some(view)));
        assert_eq!(pane.request().unwrap().bytes, empty.bytes);
        assert!(
            pane.activate(&tree, submit(3, 4)).is_none(),
            "stale exposure"
        );
        assert_eq!(
            pane.activate(&tree, submit(4, 4)),
            Some(AppAction::Record {
                root: None,
                kind: 7,
                data: b"\x61A".to_vec(),
                links: vec![],
            })
        );
        assert!(
            pane.activate(&tree, submit(4, 4)).is_none(),
            "duplicate submit"
        );
        assert_eq!(
            pane.request().unwrap().bytes,
            empty.bytes,
            "no optimistic write"
        );
        pane.load(vec![entry(1, 7, b"\x61A".to_vec())]).unwrap();
        let sent = pane.request().unwrap();
        assert_eq!(sent.ids, [1]);
        assert_eq!(
            &sent.bytes[21..],
            b"\x81\x88\x01\x07\x00\x42\x61A\x01\xf4\x80\x01\x00\x40\x81\x82\x04\xf6\xf6"
        );
        let shown = pane.display(&Ok(tree));
        assert_eq!(shown.rows[0][0].role, Role::Field);
    }

    #[hegel::test]
    fn a_press_depends_only_on_its_own_leaf_and_dispatch(tc: TestCase) {
        let checked = tc.draw(gs::booleans());
        let mut pane = Preview::default();
        let view = View {
            width: 320,
            height: 240,
            scale: 1000,
            dark: false,
            focused: true,
        };
        assert!(pane.expose(1, Some(view)));
        let log = || {
            vec![
                entry(1, 1, b"\x63Tea".to_vec()),
                entry(2, 1, b"\x63Jam".to_vec()),
            ]
        };
        let draw = |label: &str, tick: bool, earlier: bool, gone: bool| {
            let mut e = Encoder::new(Vec::new());
            e.array(1 + u64::from(earlier) + u64::from(!gone)).unwrap();
            e.array(1)
                .unwrap()
                .encode((3, 1, "Add", true, 1, 0, Vec::<u32>::new()))
                .unwrap();
            if earlier {
                e.array(1)
                    .unwrap()
                    .encode((2, 4, "Jam", true, 2, 2, false))
                    .unwrap();
            }
            if !gone {
                e.array(2)
                    .unwrap()
                    .encode((2, 2, label, true, 2, 1, tick))
                    .unwrap();
                let data = ByteVec::from(vec![0xf6]);
                e.encode((1, 3, "Remove", true, 3, 1, data, Vec::<u32>::new()))
                    .unwrap();
            }
            bind(&column(&e.into_writer()), &[1, 2]).unwrap()
        };
        let old = draw("Tea", checked, false, false);
        for control in 1..=3 {
            // Credit, unrelated insertion, tick, removal, rename, no change.
            let change = tc.draw(gs::integers::<u8>().max_value(5));
            pane.load(log()).unwrap();
            let revision = pane.revision;
            let press = || Action {
                action_id: "one".into(),
                exposure: 1,
                revision,
                control,
                records: None,
                text: (control == 1).then(|| "Milk".into()),
                checked: (control == 2).then_some(!checked),
            };
            if change != 5 {
                pane.load(log()).unwrap();
            }
            let now = draw(
                if change == 4 { "Coffee" } else { "Tea" },
                checked ^ (change == 2),
                change == 1,
                change == 3,
            );
            let expected = match control {
                1 => true,
                2 => !matches!(change, 2..=4),
                _ => change != 3,
            };
            let mut action = press();
            let accepted = pane.accepts(&action) || pane.recheck(&mut action, &old, &now);
            assert_eq!(accepted, expected, "change {change}, key {control}");
            if accepted {
                assert_eq!(
                    pane.activate(&now, action),
                    Some(AppAction::Record {
                        root: (control != 1).then(|| original(1)),
                        kind: control,
                        data: match control {
                            1 => b"\x64Milk".to_vec(),
                            2 => vec![if checked { 0xf4 } else { 0xf5 }],
                            _ => vec![0xf6],
                        },
                        links: vec![],
                    })
                );
            }
            assert!(pane.activate(&now, press()).is_none());
        }
        for dispatch in [None, Some((Role::Button, 3, 2)), Some((Role::Button, 7, 1))] {
            let mut now = draw("Tea", checked, false, false);
            now.enabled.remove(&3);
            if let Some(op) = dispatch {
                now.enabled.insert(3, op);
            }
            let mut action = Action {
                action_id: "different".into(),
                exposure: 1,
                revision: 1,
                control: 3,
                records: None,
                text: None,
                checked: None,
            };
            assert!(!pane.recheck(&mut action, &old, &now));
        }
    }

    #[hegel::test]
    fn a_target_must_be_ready_and_exact_in_this_read(tc: TestCase) {
        let mut pane = Preview::default();
        let add = |n| entry(n, 1, b"\x61A".to_vec());
        let set = |n, target: Root| {
            let mut op = entry(n, 2, vec![0xf4]);
            op.item.root = Some(target);
            op
        };
        // Only 4 can release 1. A change on 1 is never a direct change.
        let history = |target| vec![set(1, target), set(2, original(1)), add(3), add(4), add(5)];
        let order = |pane: &Preview| pane.log.iter().map(|op| op.id).collect::<Vec<_>>();
        assert_eq!(pane.load(vec![add(4)]), Ok(0));
        assert_eq!(pane.load(history(original(4))), Ok(1));
        assert_eq!(order(&pane), [2, 1, 3, 4]);
        assert_eq!(pane.log[2].target, 1);
        let mut wrong = original(4);
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => wrong.audience = [1; 32].into(),
            1 => wrong.device = [2; 32].into(),
            2 => wrong.event = original(5).event,
            _ => wrong.hash = original(5).hash,
        }
        assert_eq!(pane.load(history(wrong)), Ok(2), "wrong original");
        let ids = order(&pane);
        assert_eq!(ids, [2, 1, 4]);
        let button = |id| {
            column(&[
                0x81, 0x81, 0x88, 1, 1, 0x61, b'X', 0xf5, 3, id, 0x41, 0xf6, 0x80,
            ])
        };
        assert_eq!(
            bind(&button(3), &ids).err(),
            Some(Error::Invalid),
            "absent id"
        );
        assert!(bind(&button(4), &ids).is_ok());
        assert_eq!(pane.load(history(original(4))), Ok(1));
        assert_eq!(order(&pane), [2, 1, 3, 4]);
        for data in [vec![], vec![0xf4, 0], vec![0x82, 0x83], vec![0x82, 0x85]] {
            let mut entries = history(original(4));
            entries[3] = entry(4, 1, data.clone());
            assert_eq!(pane.load(entries.clone()), Ok(1), "opaque data");
            assert_eq!(pane.log[1].data, data);
            entries[3].item.size = data.len().try_into().unwrap();
            entries[3].item.body = Some(data.into());
            assert_eq!(pane.load(entries), Ok(3), "unreadable target");
            assert_eq!(order(&pane), [2, 4]);
        }
        let mut entries = history(original(4));
        entries[3].item.size = tc.draw(gs::integers::<u64>().min_value(1025));
        entries[3].item.body = None;
        assert_eq!(pane.load(entries), Ok(3), "oversized target");
        assert_eq!(order(&pane), [2, 4]);
    }
}

#[derive(Default)]
pub(crate) struct Tree {
    rows: Vec<Vec<Leaf>>,
    enabled: BTreeMap<u32, (Role, u32, u32)>,
    pub(crate) state: Vec<u8>,
    pages: BTreeMap<u32, (Vec<u8>, wire::Selection)>,
    saves: BTreeMap<u32, (Vec<u8>, Vec<u32>)>,
}

#[cfg(feature = "installed-extensions")]
impl Tree {
    pub(crate) fn action_kind(&self, key: u32, confirmed: bool) -> Option<u32> {
        self.enabled
            .get(&key)
            .filter(|(role, _, target)| *role != Role::Page && (!confirmed || *target == 0))
            .map(|&(_, kind, _)| kind)
    }
}

impl From<wire::Error> for Error {
    fn from(error: wire::Error) -> Self {
        match error {
            wire::Error::Invalid => Self::Invalid,
            wire::Error::TooMuch => Self::TooMuch,
            wire::Error::Newer => Self::Newer,
        }
    }
}

impl Tree {
    fn leaf(&self, key: u32) -> Option<&Leaf> {
        self.rows.iter().flatten().find(|leaf| leaf.key == key)
    }

    pub fn bind(
        bytes: &[u8],
        ids: &[u32],
        captions: &BTreeMap<u32, (String, i64)>,
        declared: impl Fn(u32) -> bool,
    ) -> Result<Self, Error> {
        let reply = wire::tree(bytes, SUPPORTED)?;
        if reply.effect.is_some() {
            return Err(Error::Invalid);
        }
        let mut tree = Self {
            state: reply.state.to_vec(),
            ..Self::default()
        };
        for (index, rows) in reply.columns.into_iter().enumerate() {
            let column = u8::try_from(index).map_err(|_| Error::TooMuch)?;
            for source in rows {
                let mut row = Vec::new();
                for item in source {
                    let mut leaf = Leaf {
                        role: Role::Text,
                        key: 0,
                        label: String::new(),
                        enabled: false,
                        checked: false,
                        column: (column != 0).then_some(column),
                        tone: None,
                        spoken: None,
                        stamp_ms: None,
                        creates: None,
                    };
                    use wire::Leaf as L;
                    let (role, key, label, enabled, kind, target) = match item {
                        L::Text(text) => (Role::Text, 0, text, false, 0, 0),
                        L::Author(id) => (
                            Role::Text,
                            0,
                            captions.get(&id).ok_or(Error::Invalid)?.0.as_str(),
                            false,
                            0,
                            0,
                        ),
                        L::Time(id) => {
                            leaf.stamp_ms = Some(captions.get(&id).ok_or(Error::Invalid)?.1);
                            (Role::Time, 0, "", false, 0, 0)
                        }
                        L::Cell(symbol, tone, spoken) => {
                            leaf.tone = Some(tone);
                            leaf.spoken = Some(spoken.to_owned());
                            (Role::Cell, 0, symbol, false, 0, 0)
                        }
                        L::Control {
                            role,
                            key,
                            label,
                            enabled,
                            kind,
                            target,
                            checked,
                            data,
                            links,
                        } => {
                            if !declared(kind) || links.iter().any(|id| !ids.contains(id)) {
                                return Err(Error::Invalid);
                            }
                            if enabled && role != 2 {
                                tree.saves.insert(key, (data.to_vec(), links));
                            }
                            leaf.checked = checked;
                            let role = match role {
                                1 => Role::Button,
                                2 => Role::Checkbox,
                                3 => Role::Field,
                                _ => return Err(Error::Invalid),
                            };
                            (role, key, label, enabled, kind, target)
                        }
                        L::Page(key, label, enabled, state, choice) => {
                            if !choice.allowed(&declared, |id| ids.contains(&id)) {
                                return Err(Error::Invalid);
                            }
                            if enabled {
                                tree.pages.insert(key, (state.to_vec(), choice));
                            }
                            (Role::Page, key, label, enabled, 0, 0)
                        }
                        L::Mark | L::Destination(..) | L::Form(_) | L::Date(_) => {
                            return Err(Error::Invalid);
                        }
                    };
                    if target != 0 && !ids.contains(&target) {
                        return Err(Error::Invalid);
                    }
                    if enabled {
                        tree.enabled.insert(key, (role, kind, target));
                    }
                    leaf.role = role;
                    leaf.key = key;
                    leaf.label = label.to_owned();
                    leaf.enabled = enabled;
                    leaf.creates = (key != 0 && role != Role::Page && target == 0).then_some(true);
                    row.push(leaf);
                }
                tree.rows.push(row);
            }
        }
        Ok(tree)
    }
}
