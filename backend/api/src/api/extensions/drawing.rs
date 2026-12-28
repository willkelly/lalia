//! Translate signed operations to drawing.wit and current controls back to clicks.
use super::super::extension_window::{
    ExtensionActionDto as Action, ExtensionDrawingDto as Drawing,
    ExtensionDrawingErrorDto as Error, ExtensionLeafDto as Leaf, ExtensionRoleDto as Role,
    ExtensionViewDto as View,
};
use lalia_node::EntryHash;
use lalia_node::sync::app_reader::{Operation, Root};
use lalia_node::sync::app_writer::{AppAction, AppValue as Value};
use minicbor::{Decoder, Encoder, data::Type};
use std::collections::BTreeMap;

#[cfg(any(feature = "installed-extensions", feature = "highlight-trial"))]
pub(crate) mod reduction;

const TEXT: usize = 1024;
// One of the reader's 256 places belongs to the Start.
const CHILDREN: usize = 255;

struct Change {
    original: Root,
    id: u32,
    kind: u32,
    target: u32,
    value: Value,
}

// Format 1. A target, if present, is the exact first element of a pair.
// Do not allow a longer tuple to silently become a reference to this entry.
fn body(bytes: &[u8]) -> Result<(Option<Root>, Value), Error> {
    let mut d = Decoder::new(bytes);
    let target = if d.datatype()? == Type::Array {
        if array(&mut d)? != 2 || array(&mut d.probe())? != 4 {
            return Err(Error::Invalid);
        }
        Some(d.decode()?)
    } else {
        None
    };
    let kind = d.datatype()?;
    let value = if kind == Type::Null {
        d.null()?;
        Value::None
    } else if kind == Type::Bool {
        Value::Checked(d.bool()?)
    } else {
        Value::Text(d.str()?.to_owned())
    };
    if d.position() != bytes.len() {
        return Err(Error::Invalid);
    }
    Ok((target, value))
}

#[derive(Default)]
pub(crate) struct Preview {
    exposure: u64,
    revision: u64,
    view: Option<View>,
    // A repair can bring back the same original. Keep its number, never
    // its text or permission to act on a row absent from this drawing.
    numbers: BTreeMap<EntryHash, u32>,
    log: Vec<Change>,
    full: bool,
    reducing: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub bytes: Vec<u8>,
    pub ids: Vec<u32>,
}

impl Preview {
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
        self.full = false;
        self.reducing = false;
    }

    #[cfg(feature = "installed-extensions")]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Children arrive in signed order. Always take the first ready one,
    /// even if its target had a later timestamp. Never resolve a target
    /// through the run's number table: it might be from a previous read.
    pub fn load(&mut self, children: Vec<Operation>) -> Result<usize, Error> {
        self.clear();
        self.full = children.len() >= CHILDREN;
        if children.len() > CHILDREN {
            return Err(Error::TooMuch);
        }
        let mut missing = children.len();
        let mut waiting = Vec::with_capacity(missing);
        for op in children {
            if let Some(bytes) = op.item.body.as_deref()
                && let Ok((target, value)) = body(bytes)
            {
                waiting.push((op.id, op.item.kind, target, value));
            }
        }
        let mut ready = BTreeMap::new();
        while let Some((index, target)) = waiting.iter().enumerate().find_map(|(i, op)| {
            let target = match op.2 {
                None => 0,
                Some(want) => {
                    let &(found, id) = ready.get(&want.hash)?;
                    if found != want {
                        return None;
                    }
                    id
                }
            };
            Some((i, target))
        }) {
            let (original, kind, _, value) = waiting.remove(index);
            missing -= 1;
            let id = self.number(original.hash)?;
            ready.insert(original.hash, (original, id));
            self.log.push(Change {
                original,
                id,
                kind,
                target,
                value,
            });
        }
        Ok(missing)
    }

    fn number(&mut self, hash: EntryHash) -> Result<u32, Error> {
        if let Some(id) = self.numbers.get(&hash) {
            return Ok(*id);
        }
        // Never recycle an ID when an original stops being shown.
        let id = u32::try_from(self.numbers.len() + 1)
            .ok()
            .filter(|&n| n <= 0x7fff_ffff)
            .ok_or(Error::TooMuch)?;
        self.numbers.insert(hash, id);
        Ok(id)
    }

    #[cfg(feature = "installed-extensions")]
    pub fn visible(&self) -> bool {
        self.view.is_some()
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
        if action.list.is_some()
            || !old.enabled.contains_key(&key)
            || old.enabled.get(&key) != now.enabled.get(&key)
            || old.leaf(key) != now.leaf(key)
        {
            return false;
        }
        action.revision = self.revision;
        self.accepts(action)
    }

    pub fn activate(&mut self, root: Root, tree: &Tree, action: Action) -> Option<AppAction> {
        if !self.accepts(&action) || self.full || action.list.is_some() {
            return None;
        }
        let &(role, kind, target) = tree.enabled.get(&action.control)?;
        let target = match target {
            0 => None,
            id => {
                let op = self.log.iter().find(|op| op.id == id)?;
                if self.reducing && op.target != 0 {
                    return None;
                }
                Some(Box::new(op.original))
            }
        };
        let value = match (role, action.text, action.checked) {
            (Role::Button, None, None) => Value::None,
            (Role::Checkbox, None, Some(v)) => Value::Checked(v),
            (Role::Field, Some(text), None)
                if text.len() <= TEXT && !text.contains(['\n', '\r']) =>
            {
                Value::Text(text)
            }
            _ => return None,
        };
        self.revision += 1;
        Some(AppAction::Apply {
            root,
            kind,
            target,
            value,
        })
    }

    pub fn request(&self) -> Option<Request> {
        let view = self.view?;
        // At most 255 * (1024 + 19) bytes plus the fixed header, well
        // inside 512 KiB. Omitted changes leave holes in the ID space.
        let mut e = Encoder::new(Vec::new());
        e.array(7).unwrap();
        e.str("home").unwrap();
        e.u32(view.width).unwrap();
        e.u32(view.height).unwrap();
        e.u32(view.scale).unwrap();
        e.bool(view.dark).unwrap();
        e.encode([0_u8, 1, 2, 3]).unwrap();
        e.array(u64::try_from(self.log.len()).unwrap()).unwrap();
        for op in &self.log {
            e.array(4).unwrap();
            e.u32(op.id).unwrap();
            e.u32(op.kind).unwrap();
            e.u32(op.target).unwrap();
            encode_value(&mut e, &op.value);
        }
        Some(Request {
            bytes: e.into_writer(),
            ids: self.log.iter().map(|op| op.id).collect(),
        })
    }

    pub fn display(&self, result: &Result<Tree, Error>) -> Drawing {
        Drawing {
            exposure: self.exposure,
            revision: self.revision,
            list: None,
            rows: result
                .as_ref()
                .map(|tree| tree.rows.clone())
                .unwrap_or_default(),
            error: result
                .as_ref()
                .err()
                .copied()
                .or_else(|| self.full.then_some(Error::TooMuch)),
        }
    }
}

fn encode_value(e: &mut Encoder<Vec<u8>>, value: &Value) {
    match value {
        Value::None => e.null(),
        Value::Checked(v) => e.bool(*v),
        Value::Text(t) => e.str(t),
    }
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    const FIELD: &[u8] = b"\x86\x03\x01\x63Add\xf5\x07\x00";

    // The host discards the action of a disabled control. Any valid
    // action there must give the same drawing and dispatch table.
    fn encode(tree: &Tree, disabled: (u32, u32)) -> Vec<u8> {
        let mut e = Encoder::new(Vec::new());
        e.array(tree.rows.len().try_into().unwrap()).unwrap();
        for row in &tree.rows {
            e.array(row.len().try_into().unwrap()).unwrap();
            for leaf in row {
                let Leaf {
                    role,
                    key,
                    label,
                    enabled,
                    checked,
                } = leaf;
                let (kind, target) = tree.enabled.get(key).map_or(disabled, |&(r, k, t)| {
                    assert_eq!(r, *role);
                    (k, t)
                });
                match role {
                    Role::Text => e.encode((0, label)),
                    Role::Button => e.encode((1, key, label, enabled, kind, target)),
                    Role::Checkbox => e.encode((2, key, label, enabled, kind, target, checked)),
                    Role::Field => e.encode((3, key, label, enabled, kind, target)),
                }
                .unwrap();
            }
        }
        e.into_writer()
    }

    fn check_reply(bytes: &[u8], count: usize) -> Option<Tree> {
        let ids: Vec<_> = (1..=u32::try_from(count).unwrap()).collect();
        let reply = Tree::read(bytes, &ids);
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
        assert_eq!(
            d.array().unwrap(),
            Some(tree.rows.len().try_into().unwrap())
        );
        for row in &tree.rows {
            assert!((1..=8).contains(&row.len()));
            assert_eq!(d.array().unwrap(), Some(row.len().try_into().unwrap()));
            total += row.len();
            for leaf in row {
                d.skip().unwrap();
                assert!(leaf.label.len() <= 1024);
                if leaf.role != Role::Text {
                    assert!(leaf.key != 0 && keys.insert(leaf.key) && !leaf.label.is_empty());
                }
                assert_eq!(leaf.enabled, tree.enabled.contains_key(&leaf.key));
            }
        }
        assert_eq!(d.position(), bytes.len());
        assert!(total <= 256);
        let again = Tree::read(&encode(&tree, (0, 0)), &ids).unwrap();
        assert_eq!(again.rows, tree.rows);
        assert_eq!(again.enabled, tree.enabled);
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
                let role =
                    [Role::Text, Role::Button, Role::Checkbox, Role::Field][usize::from(bits % 4)];
                let enabled = role != Role::Text && bits & 4 != 0;
                if enabled {
                    let target = usize::from(bits) % (count + 1);
                    expected
                        .enabled
                        .insert(key, (role, !key, target.try_into().unwrap()));
                }
                row.push(Leaf {
                    role,
                    key: if role == Role::Text { 0 } else { key },
                    label: format!("🍵 {bits}"),
                    enabled,
                    checked: role == Role::Checkbox && bits & 8 != 0,
                });
            }
            expected.rows.push(row);
        }
        let mut bytes = encode(&expected, (42, count.try_into().unwrap()));
        let shown = check_reply(&bytes, count).unwrap();
        assert_eq!(shown.rows, expected.rows);
        assert_eq!(shown.enabled, expected.enabled);
        assert!(check_reply(&bytes[..pick(bytes.len() - 1)], count).is_none());
        for _ in 0..=pick(3) {
            let i = pick(bytes.len() - 1);
            bytes[i] ^= tc.draw(gs::integers::<u8>().min_value(1));
            check_reply(&bytes, count);
        }

        // A definite 64-row array, one text leaf per row. Vary the last
        // label so even the oversized example is structurally complete.
        let mut edge = vec![0x98, 64];
        for i in 0..64 {
            let n = if i == 63 { 1015 + pick(2) } else { 1018 };
            edge.extend([0x81, 0x82, 0, 0x79]);
            edge.extend(u16::try_from(n).unwrap().to_be_bytes());
            edge.resize(edge.len() + n, b'x');
        }
        assert_eq!(check_reply(&edge, count).is_some(), edge.len() <= 65536);
    }

    #[test]
    fn reject_the_whole_drawing() {
        let one = [b"\x81\x81".as_slice(), FIELD].concat();
        let two = [b"\x81\x82".as_slice(), FIELD].concat();
        let read = |bytes: &[u8]| Tree::read(bytes, &[]).err();
        assert_eq!(read(&one), None);
        for i in 0..one.len() {
            assert_eq!(read(&one[..i]), Some(Error::Invalid));
        }
        assert_eq!(
            read(&[two.as_slice(), &[0x81, 9]].concat()),
            Some(Error::Newer)
        );
        assert_eq!(
            read(&[two.as_slice(), FIELD].concat()),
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
        ] {
            let mut bad = one.clone();
            bad[i] = byte;
            assert_eq!(read(&bad), Some(Error::Invalid), "bad leaf {i}");
        }
        assert_eq!(read(&[one.as_slice(), &[0]].concat()), Some(Error::Invalid));
        let row = [vec![0x88], [0x82, 0, 0x60].repeat(8)].concat();
        for n in [32, 33] {
            let data = [vec![0x98, n], row.repeat(usize::from(n))].concat();
            assert_eq!(read(&data), (n > 32).then_some(Error::TooMuch), "total");
        }
        assert_eq!(read(&[0x98, 65]), Some(Error::TooMuch));
        for n in [1024_u16, 1025] {
            let mut data = vec![0x81, 0x81, 0x82, 0, 0x79];
            data.extend(n.to_be_bytes());
            data.resize(data.len() + usize::from(n), b'a');
            assert_eq!(read(&data).is_none(), n == 1024, "text bound");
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
        Operation {
            id: original(n),
            item: lalia_node::AppItem {
                author: lalia_node::ChatAuthorId::Member([1; 32].into()),
                stamp_ms: i64::from(n),
                package: vec![1; 33].into(),
                format: 1,
                kind,
                root: Some(original(0)),
                size: bytes.len().try_into().unwrap(),
                body: Some(bytes.into()),
            },
        }
    }

    #[test]
    fn only_one_current_focused_submit_can_request_a_write() {
        let mut pane = Preview::default();
        let view = View {
            width: 20,
            height: 12,
            scale: 1000,
            dark: false,
            focused: true,
        };
        let root = original(0);
        let tree = Tree::read(&[b"\x81\x81".as_slice(), FIELD].concat(), &[]).unwrap();
        let submit = |exposure, revision| Action {
            action_id: "submit".into(),
            exposure,
            revision,
            control: 1,
            list: None,
            text: Some("A".into()),
            checked: None,
        };
        assert!(pane.expose(1, Some(view)));
        let empty = pane.request().unwrap();
        assert_eq!(
            empty.bytes,
            b"\x87\x64home\x14\x0c\x19\x03\xe8\xf4\x84\x00\x01\x02\x03\x80"
        );
        assert!(pane.expose(2, None));
        assert!(!pane.expose(1, Some(view)));
        assert!(pane.request().is_none(), "hidden");
        assert!(pane.activate(root, &tree, submit(1, 1)).is_none());
        assert!(pane.expose(
            3,
            Some(View {
                focused: false,
                ..view
            })
        ));
        assert!(
            pane.activate(root, &tree, submit(3, 3)).is_none(),
            "blurred"
        );
        assert!(pane.expose(4, Some(view)));
        assert_eq!(pane.request().unwrap().bytes, empty.bytes);
        assert!(
            pane.activate(root, &tree, submit(3, 4)).is_none(),
            "stale exposure"
        );
        assert_eq!(
            pane.activate(root, &tree, submit(4, 4)),
            Some(AppAction::Apply {
                root,
                kind: 7,
                target: None,
                value: Value::Text("A".into()),
            })
        );
        assert!(
            pane.activate(root, &tree, submit(4, 4)).is_none(),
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
        assert_eq!(&sent.bytes[17..], b"\x81\x84\x01\x07\x00\x61A");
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
                .encode((3, 1, "Add", true, 1, 0))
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
                e.encode((1, 3, "Remove", true, 3, 1)).unwrap();
            }
            Tree::read(&e.into_writer(), &[1, 2]).unwrap()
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
                list: None,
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
                    pane.activate(original(0), &now, action),
                    Some(AppAction::Apply {
                        root: original(0),
                        kind: control,
                        target: (control != 1).then(|| Box::new(original(1))),
                        value: match control {
                            1 => Value::Text("Milk".into()),
                            2 => Value::Checked(!checked),
                            _ => Value::None,
                        },
                    })
                );
            }
            assert!(pane.activate(original(0), &now, press()).is_none());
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
                list: None,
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
            let mut e = Encoder::new(Vec::new());
            e.encode((target, false)).unwrap();
            entry(n, 2, e.into_writer())
        };
        // 1 depends on 4, 2 on 1. With all five entries, 4 releases 1
        // ahead of 5. With a different winner even 2 has to wait.
        let history = |target| vec![set(1, target), set(2, original(1)), add(3), add(4), add(5)];
        let order = |pane: &Preview| pane.log.iter().map(|op| op.id).collect::<Vec<_>>();
        assert_eq!(pane.load(vec![add(4)]), Ok(0));
        assert_eq!(pane.load(history(original(4))), Ok(0));
        assert_eq!(order(&pane), [2, 1, 3, 4, 5]);
        assert_eq!(pane.log[2].target, 1);
        assert_eq!(pane.log[3].target, 3);
        let mut wrong = original(4);
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => wrong.audience = [1; 32].into(),
            1 => wrong.device = [2; 32].into(),
            2 => wrong.event = original(5).event,
            _ => wrong.hash = original(5).hash,
        }
        assert_eq!(pane.load(history(wrong)), Ok(2), "wrong original");
        let ids = order(&pane);
        assert_eq!(ids, [2, 1, 5]);
        let mut button = b"\x81\x81\x86\x01\x01\x61X\xf5\x03\x03".to_vec();
        assert_eq!(
            Tree::read(&button, &ids).err(),
            Some(Error::Invalid),
            "absent id"
        );
        *button.last_mut().unwrap() = 5;
        assert!(Tree::read(&button, &ids).is_ok());
        assert_eq!(pane.load(history(original(4))), Ok(0));
        assert_eq!(order(&pane), [2, 1, 3, 4, 5]);
        for data in [vec![], vec![0xf4, 0], vec![0x82, 0x83], vec![0x82, 0x85]] {
            let mut entries = history(original(4));
            entries[3] = entry(4, 1, data);
            assert_eq!(pane.load(entries), Ok(3), "unreadable target");
            assert_eq!(order(&pane), [2, 5]);
        }
        let mut entries = history(original(4));
        entries[3].item.size = tc.draw(gs::integers::<u64>().min_value(1025));
        entries[3].item.body = None;
        assert_eq!(pane.load(entries), Ok(3), "oversized target");
        assert_eq!(order(&pane), [2, 5]);
    }
}

#[derive(Default)]
pub(crate) struct Tree {
    rows: Vec<Vec<Leaf>>,
    enabled: BTreeMap<u32, (Role, u32, u32)>,
}

impl From<minicbor::decode::Error> for Error {
    fn from(_: minicbor::decode::Error) -> Self {
        Self::Invalid
    }
}

fn array(d: &mut Decoder<'_>) -> Result<u64, Error> {
    d.array()?.ok_or(Error::Invalid)
}

impl Tree {
    fn leaf(&self, key: u32) -> Option<&Leaf> {
        self.rows.iter().flatten().find(|leaf| leaf.key == key)
    }

    pub fn read(bytes: &[u8], ids: &[u32]) -> Result<Self, Error> {
        if bytes.len() > 64 << 10 {
            return Err(Error::TooMuch);
        }
        let mut d = Decoder::new(bytes);
        let rows = array(&mut d)?;
        if rows > 64 {
            return Err(Error::TooMuch);
        }
        let mut tree = Self::default();
        let mut keys = std::collections::BTreeSet::new();
        let mut total = 0;
        for _ in 0..rows {
            let n = array(&mut d)?;
            if !(1..=8).contains(&n) {
                return Err(Error::Invalid);
            }
            if total + n > 256 {
                return Err(Error::TooMuch);
            }
            total += n;
            let mut row = Vec::new();
            for _ in 0..n {
                let arity = array(&mut d)?;
                let role = match d.u32()? {
                    0 if arity == 2 => Role::Text,
                    1 if arity == 6 => Role::Button,
                    2 if arity == 7 => Role::Checkbox,
                    3 if arity == 6 => Role::Field,
                    0..=3 => return Err(Error::Invalid),
                    _ => return Err(Error::Newer),
                };
                let control = role != Role::Text;
                let key = if control { d.u32()? } else { 0 };
                let label = d.str()?;
                if label.len() > TEXT
                    || control && (label.is_empty() || key == 0 || !keys.insert(key))
                {
                    return Err(Error::Invalid);
                }
                let enabled = control && d.bool()?;
                if control {
                    let kind = d.u32()?;
                    let target = d.u32()?;
                    if target != 0 && !ids.contains(&target) {
                        return Err(Error::Invalid);
                    }
                    if enabled {
                        tree.enabled.insert(key, (role, kind, target));
                    }
                }
                let checked = role == Role::Checkbox && d.bool()?;
                row.push(Leaf {
                    role,
                    key,
                    label: label.to_owned(),
                    enabled,
                    checked,
                });
            }
            tree.rows.push(row);
        }
        if d.position() != bytes.len() {
            return Err(Error::Invalid);
        }
        Ok(tree)
    }
}
