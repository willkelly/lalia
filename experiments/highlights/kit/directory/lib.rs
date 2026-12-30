//! Connected people and unread channels first, then by display name.
#[cfg(target_arch = "wasm32")]
mod abi;
#[cfg(test)]
mod tests;

use lalia_pane::{Access, Change, Drawing, Reduction, Source, View};

// This package declares no record format.
pub fn reduce(_: u32, _: &[Change<'_>]) -> Reduction {
    Reduction::default()
}

pub fn draw(view: &View<'_>) -> Drawing {
    let mut rows = view.directory.clone();
    rows.sort_by_cached_key(|row| {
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
    Drawing::rows(rows.into_iter().map(|row| vec![row.leaf()]).collect())
}
