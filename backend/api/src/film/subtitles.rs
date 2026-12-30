//! A lookup borrows neither the socket nor the task watching the film.
use std::ffi::c_void;

use lalia_node::film::matroska::{Line, Track};

use super::Films;
use crate::api::subtitles::{Content, content};

/// See film.h. The Arc keeps the selection alive through the last callback
/// without holding a session lock while the player decodes the file.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_subtitle_file(
    session: u64,
    opening: u32,
    revision: u32,
    state: *mut c_void,
    on_script: extern "C" fn(*mut c_void, u8, *const u8, usize) -> bool,
    on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
) -> bool {
    use lalia_node::film::subtitles::{Format, Text};
    let file = content(session, opening, revision);
    let Some(Content::Text(format, text)) = file.as_deref() else {
        return false;
    };
    let format = match format {
        Format::Srt => 1,
        Format::WebVtt => 2,
        Format::Ass => 3,
        Format::Ssa => 4,
        Format::VobSub { .. } => return false,
    };
    match text {
        Text::Script(script) => on_script(state, format, script.as_ptr(), script.len()),
        Text::Lines(lines) => {
            if !on_script(state, format, std::ptr::null(), 0) {
                return false;
            }
            for line in lines {
                let Some(duration) = line.duration_ns else {
                    return false;
                };
                on_line(
                    state,
                    line.start_ns,
                    duration,
                    line.bytes.as_ptr(),
                    line.bytes.len(),
                );
            }
            true
        }
    }
}

/// See film.h. The program stream stays in Rust, even on a jump.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_subtitle_dvd(
    session: u64,
    opening: u32,
    revision: u32,
    stream: u8,
    place_ns: u64,
    state: *mut c_void,
    picture: extern "C" fn(*mut c_void, u64, u64, *const u8, usize, *const u8, usize),
) -> bool {
    let file = content(session, opening, revision);
    let Some(Content::Pictures(dvd)) = file.as_deref() else {
        return false;
    };
    let Some(p) = dvd.at(stream, place_ns) else {
        return false;
    };
    picture(
        state,
        p.start_ns,
        p.next_ns,
        p.header.as_ptr(),
        p.header.len(),
        p.packet.as_ptr(),
        p.packet.len(),
    );
    true
}

pub(crate) enum Subtitles {
    Tracks(Vec<Track>),
    Lines(Vec<Line>),
}

impl Films {
    pub(crate) async fn subtitles(
        &self,
        id: u32,
        track: u64,
        place_ns: u64,
        through_ns: u64,
    ) -> Option<Subtitles> {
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
                    index.lines_before(track, place_ns, through_ns).await.map(Subtitles::Lines)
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
pub extern "C" fn lalia_film_subtitles_through(
    session: u64,
    film: u32,
    track: u64,
    place_ns: u64,
    through_ns: u64,
    state: *mut c_void,
    on_track: extern "C" fn(*mut c_void, u64, u64, bool, bool, bool, bool),
    on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
) -> bool {
    match crate::api::files::film_subtitles(session, film, track, place_ns, through_ns) {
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
