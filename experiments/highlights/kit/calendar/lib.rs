//! A shared calendar. Change the fields and ordering here. Lalia handles
//! month navigation, editing, permissions and the signed event history.
#[cfg(target_arch = "wasm32")]
mod abi;
#[cfg(test)]
mod tests;

use lalia_pane::{Change, Drawing, Field, Key, Leaf, Reduction, View};
use minicbor::Decoder;

mod value;

const FORMAT: u32 = 2;
const CREATE: u32 = 0;
const EDIT: u32 = 1;
const REMOVE: u32 = 2;

pub const FIELDS: [Field; 2] = [
    Field {
        label: "Title",
        multiline: false,
        required: true,
    },
    Field {
        label: "Description",
        multiline: true,
        required: false,
    },
];

pub struct Event<'a> {
    pub all_day: bool,
    /// Civil days since 1970-01-01, or Unix milliseconds for timed events.
    pub start: i64,
    pub end: i64,
    pub fields: [&'a str; FIELDS.len()],
}

// Match dated::Entry, including text fields and extensions from newer
// editors. The native editor preserves the original bytes when saving.
pub fn event(data: &[u8]) -> Option<Event<'_>> {
    let mut d = Decoder::new(data);
    let extra = d.array().ok()??.checked_sub(4)?;
    let all_day = d.bool().ok()?;
    let (start, end) = (d.i64().ok()?, d.i64().ok()?);
    let unit = if all_day { 1 } else { 86_400_000 };
    if start < -719_162 * unit || start >= end || end >= 2_932_897 * unit {
        return None;
    }
    let mut fields = [""; FIELDS.len()];
    for i in 0..usize::try_from(d.array().ok()??).ok()? {
        let value = d.str().ok()?;
        if let Some(field) = fields.get_mut(i) {
            *field = value;
        }
    }
    for _ in 0..extra {
        value::value(&mut d)?;
    }
    (d.position() == data.len()).then_some(Event {
        all_day,
        start,
        end,
        fields,
    })
}

pub fn reduce(format: u32, entries: &[Change<'_>]) -> Reduction {
    let mut result = Reduction::default();
    if format != FORMAT || entries[0].kind != CREATE {
        return result;
    }
    if let Some(i) = entries
        .iter()
        .rposition(|entry| entry.kind == REMOVE && entry.data.is_empty())
    {
        result.keep = vec![(0, false, None), (i, false, None)];
        return result;
    }
    // A valid edit wins even when the original's clock was ahead. Only
    // the winning interval participates in the host's later range filter.
    for (i, entry) in entries.iter().enumerate().rev() {
        if i != 0 && entry.kind != EDIT {
            continue;
        }
        let Some(event) = event(entry.data) else {
            continue;
        };
        if i != 0 {
            result.keep.push((0, true, None));
        }
        let key = Key::Interval(event.start, event.end);
        result.keep.push((i, true, Some(key)));
        break;
    }
    result
}

pub fn draw(view: &View<'_>) -> Drawing {
    let mut order = Vec::new();
    for entry in &view.entries {
        let Some((day, _)) = entry.local else {
            continue;
        };
        let event = event(entry.change.data).expect("invalid event");
        // All-day events first. During a repeated hour use the saved instant.
        let key = (day.year, day.month, day.day, !event.all_day, event.start);
        order.push((key, entry.id));
    }
    order.sort_by_key(|&(key, _)| key);
    let mut rows = vec![vec![Leaf::Form(&FIELDS)]];
    for group in order.chunks(8) {
        rows.push(group.iter().map(|&(_, id)| Leaf::Date(id)).collect());
    }
    Drawing::rows(rows)
}
