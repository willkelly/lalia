//! Connected people and unread channels first, then by display name.
#[cfg(target_arch = "wasm32")]
mod abi;
#[cfg(test)]
mod tests;

use lalia_pane::directory::{Access, Page, Source};

pub fn arrange(page: &Page<'_>) -> Vec<usize> {
    let mut order: Vec<_> = (0..page.entries.len()).collect();
    order.sort_by_cached_key(|&i| {
        let row = page.entries[i];
        let priority = match row.source {
            Source::Person {
                online: Access::Known(true),
            } => 0,
            Source::Person { .. } => 1,
            Source::Channel { archived: true, .. } => 4,
            Source::Channel {
                unread: Access::Known(1..),
                ..
            } => 2,
            Source::Channel { .. } => 3,
        };
        (priority, row.name.to_lowercase())
    });
    order
}

#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
pub extern "C" fn draw(ptr: *const u8, len: usize) -> *const [usize; 2] {
    abi::call(ptr, len, |data| lalia_pane::directory::draw(data, arrange))
}
