//! Text in a separate file. Convert once, before looking for separators.
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{CoderResult, Encoding, UTF_8};

use super::Format;
use crate::film::matroska::Line;

pub(crate) const FILE: usize = 10_000_000;
const CUE: usize = 64 << 10;
pub(super) const COUNT: usize = 100_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Unreadable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Text {
    Lines(Vec<Line>),
    /// ASS and SSA keep their own times and styles, without attachments.
    Script(String),
}

fn mostly_utf8(bytes: &[u8]) -> bool {
    let mut good = 0;
    let mut bad = 0;
    for part in bytes.utf8_chunks() {
        good += part.valid().chars().filter(|c| !c.is_ascii()).count();
        bad += usize::from(!part.invalid().is_empty());
    }
    good > bad
}

pub(super) fn decode(bytes: &[u8]) -> Result<String, Error> {
    if bytes.len() > FILE {
        return Err(Error::TooLarge);
    }
    let (encoding, skip) = if let Some(marked) = Encoding::for_bom(bytes) {
        marked
    } else if let Ok(text) = str::from_utf8(bytes) {
        return Ok(text.to_owned());
    } else if mostly_utf8(bytes) {
        (UTF_8, 0)
    } else {
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
        detector.feed(bytes, true);
        (detector.guess(None, Utf8Detection::Deny), 0)
    };
    let mut input = &bytes[skip..];
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut result = String::with_capacity(input.len());
    let mut buffer = [0; 8192];
    loop {
        let (status, read, written, _) = decoder.decode_to_utf8(input, &mut buffer, true);
        if result.len() + written > FILE {
            return Err(Error::TooLarge);
        }
        result.push_str(str::from_utf8(&buffer[..written]).map_err(|_| Error::Unreadable)?);
        match status {
            CoderResult::InputEmpty => return Ok(result),
            CoderResult::OutputFull => input = &input[read..],
        }
    }
}

fn number(s: &str) -> Option<u64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

pub(super) fn time(s: &str) -> Option<u64> {
    let (whole, fraction) = s.split_once([',', '.'])?;
    let (rest, seconds) = whole.rsplit_once(':')?;
    let (hours, minutes) = rest.split_once(':').unwrap_or(("0", rest));
    let minutes = number(minutes)?;
    let seconds = number(seconds)?;
    if minutes >= 60 || seconds >= 60 || !(1..=3).contains(&fraction.len()) {
        return None;
    }
    let ms = number(fraction)? * [0, 100, 10, 1][fraction.len()];
    number(hours)?
        .checked_mul(3_600_000)?
        .checked_add(minutes * 60_000 + seconds * 1000 + ms)?
        .checked_mul(1_000_000)
}

fn cue_times(line: &str) -> Option<(u64, u64)> {
    let (start, rest) = line.split_once("-->")?;
    let start = time(start.trim())?;
    let end = time(rest.split_ascii_whitespace().next()?)?;
    (end > start).then(|| (start, end - start))
}

// WebVTT allows CR, LF and CRLF. Retain the endings for byte accounting
// in whole scripts, which go to the renderer unchanged.
fn rows(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let end = text.find(['\r', '\n']).map_or(text.len(), |i| {
            i + if text[i..].starts_with("\r\n") { 2 } else { 1 }
        });
        let (line, rest) = text.split_at(end);
        text = rest;
        Some(line)
    })
}

fn content(text: &str) -> impl Iterator<Item = &str> {
    rows(text).map(|line| line.trim_end_matches(['\r', '\n']))
}

fn push<'a>(
    cues: &mut Vec<Line>,
    (start_ns, duration): (u64, u64),
    lines: impl Iterator<Item = &'a str>,
) -> Result<(), Error> {
    let mut bytes = Vec::new();
    for line in lines {
        if !bytes.is_empty() {
            bytes.push(b'\n');
        }
        if bytes.len() + line.len() > CUE {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(line.as_bytes());
    }
    if !bytes.is_empty() {
        if cues.len() == COUNT {
            return Err(Error::TooLarge);
        }
        cues.push(Line {
            start_ns,
            duration_ns: Some(duration),
            bytes,
        });
    }
    Ok(())
}

fn srt(text: &str, cues: &mut Vec<Line>) -> Result<(), Error> {
    // The next time line ends the cue. A final line of digits before
    // it belongs to the next cue, but elsewhere digits are ordinary text.
    let mut timing = None;
    let mut start = 0;
    let mut end = 0;
    let mut before_number = None;
    let mut pos = 0;
    for raw in rows(text) {
        let line = raw.trim();
        let here = pos;
        pos += raw.len();
        if line.contains("-->") {
            if let Some(times) = timing {
                let body = &text[start..before_number.unwrap_or(end)];
                push(cues, times, content(body))?;
            }
            timing = cue_times(line);
            start = pos;
            end = pos;
            before_number = None;
        } else if !line.is_empty() {
            if start == end {
                start = here;
                end = here;
            }
            before_number = line.bytes().all(|b| b.is_ascii_digit()).then_some(end);
            end = pos;
        }
    }
    if let Some(times) = timing {
        push(cues, times, content(&text[start..end]))?;
    }
    Ok(())
}

fn webvtt(text: &str, cues: &mut Vec<Line>) -> Result<(), Error> {
    let mut lines = content(text);
    while let Some(first) = lines.next() {
        if first.trim().is_empty() {
            continue;
        }
        let mut block = lines.by_ref().take_while(|line| !line.trim().is_empty());
        if matches!(
            first.split_ascii_whitespace().next(),
            Some("WEBVTT" | "NOTE" | "REGION" | "STYLE")
        ) {
            block.for_each(drop);
            continue;
        }
        // An optional sequence number or cue identifier precedes the time.
        let timing = if first.contains("-->") {
            cue_times(first)
        } else {
            block.next().and_then(cue_times)
        };
        if let Some(times) = timing {
            push(cues, times, block)?;
        } else {
            block.for_each(drop);
        }
    }
    Ok(())
}

fn script(text: &str) -> Result<Text, Error> {
    let mut kept = String::new();
    let mut attachment = false;
    let mut events = false;
    let mut count = 0;
    let mut header = 0;
    for raw in rows(text) {
        let line = raw.trim_start_matches('\u{feff}').trim_ascii();
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !name.is_empty()
            && !name.contains(['[', ']'])
        {
            attachment =
                name.eq_ignore_ascii_case("Fonts") || name.eq_ignore_ascii_case("Graphics");
            events = name.eq_ignore_ascii_case("Events");
        }
        if attachment || (events && line.starts_with("Comment:")) {
            continue;
        }
        if events
            && line
                .get(..9)
                .is_some_and(|s| s.eq_ignore_ascii_case("Dialogue:"))
        {
            count += 1;
            if count > COUNT || raw.trim_end_matches(['\r', '\n']).len() > CUE {
                return Err(Error::TooLarge);
            }
        } else {
            header += raw.len();
            if header > 1 << 20 {
                return Err(Error::TooLarge);
            }
        }
        kept.push_str(raw);
    }
    if count == 0 {
        return Err(Error::Unreadable);
    }
    Ok(Text::Script(kept))
}

/// Only a path explicitly returned by the file dialog. Limit the read even
/// when the file changes after it was picked.
pub fn read_local(path: &std::path::Path) -> Result<(Format, Text), Error> {
    use std::io::Read;
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(Error::Unreadable)?;
    let format = match extension.to_ascii_lowercase().as_str() {
        "srt" => Format::Srt,
        "vtt" => Format::WebVtt,
        "ass" => Format::Ass,
        "ssa" => Format::Ssa,
        _ => return Err(Error::Unreadable),
    };
    if !path.is_absolute() || !path.is_file() {
        return Err(Error::Unreadable);
    }
    let file = std::fs::File::open(path).map_err(|_| Error::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Unreadable)?;
    Ok((format, read_text(format, &bytes)?))
}

pub fn read_text(format: Format, bytes: &[u8]) -> Result<Text, Error> {
    let text = decode(bytes)?;
    if text.contains('\0') {
        return Err(Error::Unreadable);
    }
    let mut cues = Vec::new();
    match format {
        Format::Srt => srt(&text, &mut cues)?,
        Format::WebVtt => webvtt(&text, &mut cues)?,
        Format::Ass | Format::Ssa => return script(&text),
        Format::VobSub { .. } => return Err(Error::Unreadable),
    }
    if cues.is_empty() {
        return Err(Error::Unreadable);
    }
    cues.sort_by_key(|cue| cue.start_ns);
    Ok(Text::Lines(cues))
}
