//! Search in messages. Only its beginning needs the state of the node; the
//! reading has a connection of its own (`doc/design/search.md`).
mod mentions;

use lalia_core::search::{End, Hit, Pace, Place, Search, Words};
use lalia_proto::ids::AudienceId;
pub use mentions::{Badge, Mentions};

use super::app::Directory;
use super::*;

/// One answer: hits, newest first, and why it ends there.
pub struct Found {
    pub hits: Vec<Hit>,
    pub end: End,
    /// The names of the time when it began.
    pub directory: Directory,
}

impl Node {
    /// A question for these chats, as far as this device lists them, or for all.
    pub fn new_search(
        &self,
        words: Words,
        place: Place,
        chats: &[AudienceId],
    ) -> Result<Search, Ended> {
        let state = self.state.lock()?;
        let listed = state.store.listed_chats().iter().copied();
        let asked = |a: &AudienceId| chats.is_empty() || chats.contains(a);
        Ok(Search::new(words, place, listed.filter(asked)))
    }

    /// Go on with it. This reads for a while, so it is not for an async task.
    pub fn search<F: FeatureDef>(
        &self,
        search: &mut Search,
        pace: Pace,
        go_on: impl FnMut() -> bool,
    ) -> Result<Found, Ended> {
        let (source, directory) = {
            let state = self.state.lock()?;
            (state.store.search_source(state.network), state.directory())
        };
        let (hits, end) = match source.and_then(|source| source.open()) {
            Ok(mut reader) => {
                let answer = reader.answer::<F>(search, pace, go_on);
                if reader.is_unreadable() {
                    // First the file is let go of, because the end lets it move.
                    drop(reader);
                    self.state.lock()?.store.distrust();
                    return Err(Ended::Unreadable);
                }
                answer
            }
            Err(error) => (Vec::new(), End::Failed(error)),
        };
        Ok(Found {
            hits,
            end,
            directory,
        })
    }
}
