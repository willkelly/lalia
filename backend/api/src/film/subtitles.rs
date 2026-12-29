//! A lookup borrows neither the socket nor the task watching the film.
use std::ffi::c_void;

use lalia_node::film::matroska::{Line, Track};

use super::Films;

pub(crate) enum Subtitles {
    Tracks(Vec<Track>),
    Lines(Vec<Line>),
}

impl Films {
    pub(crate) async fn subtitles(&self, id: u32, track: u64, place_ns: u64) -> Option<Subtitles> {
        let mut open = self.table().ready.get(&id)?.index.as_ref()?.subscribe();
        let index = open.borrow().clone();
        // Removing the film or closing the session drops the only sender.
        // FilmIndex also watches the end of the player's stream itself.
        tokio::select! {
            biased;
            _ = open.changed() => None,
            answer = async {
                if track == 0 {
                    index.tracks().await.map(Subtitles::Tracks)
                } else {
                    index.lines_before(track, place_ns).await.map(Subtitles::Lines)
                }
            } => {
                open.has_changed().ok()?;
                answer
            }
        }
    }
}

/// See film.h. Called on the subtitle thread only. The caller owns
/// `state`; Rust owns the bytes until the synchronous callback returns.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_film_subtitles(
    session: u64,
    film: u32,
    track: u64,
    place_ns: u64,
    state: *mut c_void,
    on_track: extern "C" fn(*mut c_void, u64, u64, bool, bool, bool, bool),
    on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
) -> bool {
    match crate::api::files::film_subtitles(session, film, track, place_ns) {
        None => return false,
        Some(Subtitles::Tracks(tracks)) => {
            for t in tracks {
                on_track(
                    state,
                    t.number,
                    t.uid,
                    t.forced,
                    t.hearing_impaired,
                    t.commentary,
                    t.webvtt,
                );
            }
        }
        Some(Subtitles::Lines(lines)) => {
            for line in lines {
                on_line(
                    state,
                    line.start_ns,
                    line.duration_ns.unwrap_or(u64::MAX),
                    line.bytes.as_ptr(),
                    line.bytes.len(),
                );
            }
        }
    }
    true
}
