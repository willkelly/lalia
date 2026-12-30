//! Shared lists. This example opts into cleanup in pane.json.
#[cfg(target_arch = "wasm32")]
mod abi;

use lalia_pane::{Change, Control, Drawing, Effect, Entry, Leaf, Reduction, Selection, View};
use minicbor::Decoder;

const FORMAT: u32 = 3;
const CREATE: u32 = 0;
const ADD: u32 = 1;
const SET: u32 = 2;
const REMOVE: u32 = 3;
const EDIT: u32 = 4;
const RENAME: u32 = 5;
const INDEX: Selection = Selection::Kind(CREATE);

fn text(data: &[u8]) -> Option<&str> {
    let mut d = Decoder::new(data);
    let value = d.str().ok()?;
    (d.position() == data.len()).then_some(value)
}

fn title(data: &[u8]) -> Option<&str> {
    // A field can submit any single line that fits the record. A blank
    // name must still leave a reachable list that can be renamed.
    let name = text(data)?;
    if name.contains(['\n', '\r']) {
        return None;
    }
    Some(if name.trim().is_empty() {
        "Untitled list"
    } else {
        name
    })
}

// Index zero is the original. The host orders the rest by signed time
// with device and event as tie breakers, even for backdated edits.
pub fn reduce(format: u32, entries: &[Change<'_>]) -> Reduction {
    if format != FORMAT {
        return Reduction::default();
    }
    let mut keep = vec![(0, true, None)];
    let mut free = Vec::new();
    let changes = entries.iter().enumerate().skip(1);
    if entries[0].kind == CREATE && title(entries[0].data).is_some() {
        for (i, entry) in changes {
            if entry.kind == RENAME && title(entry.data).is_some() {
                free.push(i);
            }
        }
        if let Some(winner) = free.pop() {
            keep.push((winner, true, None));
        }
        return Reduction { keep, free };
    }
    if entries[0].kind != ADD || text(entries[0].data).is_none() {
        return Reduction::default();
    }
    let (mut edit, mut set, mut remove) = (None, None, None);
    for (i, entry) in changes {
        match (entry.kind, entry.data) {
            (REMOVE, [0xf6]) => remove = Some(i),
            (SET, [0xf4 | 0xf5]) => set = Some(i),
            (EDIT, data) if text(data).is_some() => edit = Some(i),
            _ => {}
        }
    }
    if let Some(i) = remove {
        // All Removes must survive on disk until the original is erased.
        keep = vec![(0, false, None), (i, false, None)];
        free.push(0);
        for (i, change) in entries.iter().enumerate().skip(1) {
            if matches!(change.kind, SET | EDIT) {
                free.push(i);
            }
        }
    } else {
        // Erasing a winner could reveal any older Set or Edit.
        let mut winners = [edit, set];
        winners.sort_unstable();
        keep.extend(winners.into_iter().flatten().map(|i| (i, true, None)));
    }
    Reduction { keep, free }
}

// The host assigns up to 65,536 distinct handles per run. Reserve four
// keys per handle so moving a row or opening another list keeps drafts apart.
fn keys(id: u32) -> u32 {
    id.checked_mul(4).expect("ID outside the pane")
}

fn list_title<'a>(group: &[Entry<'a>]) -> Option<&'a str> {
    let create = &group[0];
    if create.format != FORMAT || create.change.kind != CREATE || create.target != 0 {
        return None;
    }
    let mut name = title(create.change.data)?;
    for entry in &group[1..] {
        if entry.target == create.id
            && entry.change.kind == RENAME
            && let Some(new) = title(entry.change.data)
        {
            name = new;
        }
    }
    Some(name)
}

pub fn draw(view: &View<'_>) -> Drawing {
    let Some(selection) = view.selection else {
        return Drawing {
            effect: Some(Effect::Initial(INDEX)),
            ..Drawing::default()
        };
    };
    // The host pages whole groups (at most 48 plus the pin, 255 records
    // total). The pin counts toward 16 KiB of data, but the first unpinned
    // group may exceed it. More and First are native; Page switches selections.
    let mut groups = view.entries.chunk_by(|_, next| next.target != 0);
    let Selection::Linked(pin) = selection else {
        let mut rows = vec![vec![Leaf::Field(
            Control::new(1, "New list", CREATE, 0),
            vec![],
        )]];
        for group in groups {
            if let Some(name) = list_title(group) {
                let id = group[0].id;
                rows.push(vec![
                    Leaf::Text(name.into()),
                    Leaf::Author(id),
                    Leaf::Time(id),
                    Leaf::Page(keys(id), "Open".into(), true, vec![], Selection::Linked(id)),
                ]);
            }
        }
        return Drawing::rows(rows);
    };

    let key = keys(pin);
    let back = vec![Leaf::Page(key + 3, "Lists".into(), true, vec![], INDEX)];
    let Some(name) = groups
        .next()
        .filter(|g| g[0].id == pin)
        .and_then(list_title)
    else {
        return Drawing::rows(vec![back]);
    };
    let mut rows = vec![
        vec![Leaf::Text(name.into())],
        vec![Leaf::Field(
            Control::new(key + 1, "Rename", RENAME, pin),
            vec![],
        )],
        vec![Leaf::Field(
            Control::new(key + 2, "Add item", ADD, 0),
            vec![pin],
        )],
    ];
    for group in groups {
        let add = &group[0];
        if add.format != FORMAT || add.target != 0 {
            continue;
        }
        let (ADD, Some(mut label)) = (add.change.kind, text(add.change.data)) else {
            continue;
        };
        let mut name_id = add.id;
        let mut checked = false;
        let mut missing = add.links.contains(&None);
        for entry in &group[1..] {
            if entry.target != add.id {
                continue;
            }
            missing |= entry.links.contains(&None);
            match (entry.change.kind, entry.change.data) {
                (SET, [0xf4]) => checked = false,
                (SET, [0xf5]) => checked = true,
                (EDIT, data) => {
                    if let Some(s) = text(data) {
                        label = s;
                        name_id = entry.id;
                    }
                }
                _ => {}
            }
        }
        let key = keys(add.id);
        // A blank name needs a placeholder. Tie its Remove button to the
        // exact name entry so even a rename to "Empty item" expires a press.
        let (label, remove) = if label.trim().is_empty() {
            ("Empty item", keys(name_id) + 3)
        } else {
            (label, key + 2)
        };
        // The body envelope and text header leave at most 1,016 bytes
        // for the label, so even "Remove " fits without truncation.
        let mut row = vec![
            Leaf::Checkbox(Control::new(key, label, SET, add.id), checked),
            Leaf::Field(
                Control::new(key + 1, format!("Edit {label}"), EDIT, add.id),
                vec![],
            ),
            Leaf::Button(
                Control::new(remove, format!("Remove {label}"), REMOVE, add.id),
                vec![0xf6],
                vec![],
            ),
        ];
        if missing {
            row.push(Leaf::Text("Missing".into()));
        }
        rows.push(row);
    }
    rows.push(back);
    Drawing::rows(rows)
}

#[cfg(test)]
mod tests;
