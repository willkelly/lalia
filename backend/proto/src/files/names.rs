//! Names of files that others send. A name is only text: it is cleaned
//! before it is shown and before it touches a disk, the same way on every
//! system.

/// Leaves room for a number and `.part` within the 255 bytes of a name.
pub const MAX_NAME_BYTES: usize = 200;
/// A longer ending is not one.
const MAX_ENDING_BYTES: usize = 32;

/// These can hide the real ending or turn the direction of the text.
pub(super) fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Windows gives these names to devices, whatever the ending.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = |port: &str| {
        stem.strip_prefix(port).is_some_and(|n| {
            matches!(
                n,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// The name without its ending, and the ending with its dot.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 && name.len() - at <= MAX_ENDING_BYTES => name.split_at(at),
        Some(_) | None => (name, ""),
    }
}

fn joined(name: &str, suffix: &str) -> String {
    let (stem, ending) = split(name);
    let end = stem.floor_char_boundary(MAX_NAME_BYTES - suffix.len() - ending.len());
    let stem = &stem[..end];
    // Cutting can leave a short ending where there was none before.
    let (stem, ending) = if ending.is_empty() {
        split(stem.trim_end_matches(['.', ' ']))
    } else {
        (stem, ending)
    };
    format!("{}{suffix}{ending}", stem.trim_end_matches(['.', ' ']))
}

/// A plain file name that every system can store, with the same ending.
pub fn clean_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|&c| !invisible(c))
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    let name = name.trim().trim_end_matches(['.', ' ']);
    let name = match name.strip_prefix('.') {
        // Not hidden, and never "." or "..".
        Some(rest) => joined(&format!("_{rest}"), ""),
        None if name.is_empty() => "file".to_owned(),
        None => joined(name, ""),
    };
    if is_device(&name) {
        joined(&format!("_{name}"), "")
    } else {
        name
    }
}

/// The `n`th choice for a clean name whose earlier ones are taken: `a (2).txt`.
pub fn numbered_name(name: &str, n: u32) -> String {
    if n < 2 {
        return name.to_owned();
    }
    joined(name, &format!(" ({n})"))
}
