//! A shared list. The host handles the list name and the picker.
#[cfg(target_arch = "wasm32")]
mod abi;

#[cfg(target_arch = "wasm32")]
mod exports {
    #[unsafe(no_mangle)]
    pub extern "C" fn reduce(ptr: *const u8, len: usize) -> *const [usize; 2] {
        super::abi::call(ptr, len, |data| lalia_pane::reduce(data, super::reduce))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn draw(ptr: *const u8, len: usize) -> *const [usize; 2] {
        super::abi::call(ptr, len, |data| lalia_pane::draw(data, super::draw))
    }
}

use lalia_pane::{Change, Control, Kept, Leaf, Rows, Value, View};

const ADD: u32 = 1;
const SET: u32 = 2;
const REMOVE: u32 = 3;
const EDIT: u32 = 4;

// Index zero is the original. The host orders the rest by signed time
// with device and event as tie breakers, even for backdated edits.
pub fn reduce(_: &str, entries: &[Change<'_>]) -> Kept {
    if !matches!(
        entries[0],
        Change {
            kind: ADD,
            value: Value::Text(_),
            ..
        }
    ) {
        return vec![];
    }
    let (mut edit, mut set) = (None, None);
    for (index, entry) in entries.iter().enumerate().skip(1).rev() {
        match (entry.kind, entry.value) {
            (REMOVE, Value::Empty) => return vec![(0, false), (index, false)],
            (EDIT, Value::Text(_)) if edit.is_none() => edit = Some(index),
            (SET, Value::Check(_)) if set.is_none() => set = Some(index),
            _ => {}
        }
    }
    let mut kept = vec![(0, true)];
    kept.extend(edit.into_iter().chain(set).map(|i| (i, true)));
    kept.sort_unstable();
    kept
}

// Keep the complete item on the checkbox. The longest Adds leave too
// little room for a verb; edits always have space because the signed
// reference shares their 1,024-byte body. Never split a UTF-8 character.
fn action(verb: &str, text: &str) -> String {
    let mut label = format!("{verb} {text}");
    if label.len() > 1024 {
        label.truncate(label.floor_char_boundary(1024 - '…'.len_utf8()));
        label.push('…');
    }
    label
}

pub fn draw(view: &View<'_>) -> Rows {
    let mut rows = vec![vec![Leaf::Field(Control::new(1, "Add item", ADD, 0))]];
    // The worker gets each drawn Add followed by its retained changes.
    let mut entries = view.entries.iter().peekable();
    while let Some(add) = entries.next() {
        let Value::Text(mut text) = add.change.value else {
            continue;
        };
        if add.target != 0 || add.change.kind != ADD {
            continue;
        }
        let mut name_id = add.id;
        let mut checked = false;
        while let Some(entry) = entries.next_if(|e| e.target == add.id) {
            match (entry.change.kind, entry.change.value) {
                (SET, Value::Check(b)) => checked = b,
                (EDIT, Value::Text(s)) => {
                    text = s;
                    name_id = entry.id;
                }
                _ => {}
            }
        }
        // The reducing host supplies at most 65,536 distinct IDs per run.
        let keys = |id: u32| id.checked_mul(4).expect("item ID outside the pane");
        let key = keys(add.id);
        // A blank name needs a placeholder. Tie its Remove button to the
        // exact name entry so even a rename to "Empty item" expires a press.
        let (label, remove) = if text.trim().is_empty() {
            ("Empty item", keys(name_id) + 3)
        } else {
            (text, key + 2)
        };
        rows.push(vec![
            Leaf::Checkbox(Control::new(key, label, SET, add.id), checked),
            Leaf::Field(Control::new(key + 1, action("Edit", label), EDIT, add.id)),
            Leaf::Button(Control::new(
                remove,
                action("Remove", label),
                REMOVE,
                add.id,
            )),
        ]);
    }
    rows
}

#[cfg(test)]
mod tests;
