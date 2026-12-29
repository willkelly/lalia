//! A shared calendar. Change the fields and ordering here. Lalia handles
//! month navigation, editing, permissions and the signed event history.
#[cfg(target_arch = "wasm32")]
mod abi;
#[cfg(test)]
mod tests;

use lalia_pane::dated::{Field, Month};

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

pub fn arrange(month: &Month<'_>) -> Vec<usize> {
    let mut order: Vec<_> = (0..month.events.len()).collect();
    order.sort_by_key(|&i| {
        let event = &month.events[i];
        let day = event.local_start;
        // Within one day show all-day events first. For repeated hours,
        // the saved instant orders the two occurrences unambiguously.
        (day.year, day.month, day.day, !event.all_day, event.start)
    });
    order
}

#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
pub extern "C" fn draw(ptr: *const u8, len: usize) -> *const [usize; 2] {
    abi::call(ptr, len, |data| {
        lalia_pane::dated::draw(data, &FIELDS, arrange)
    })
}
