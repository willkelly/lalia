//! Subtitle files offered beside a film. Names here are labels in a list;
//! only the caller knows how to get the bytes at a particular position.
use std::collections::{HashMap, HashSet};

use crate::sync::folders::view::{Kind, kind_of, name_order};

mod dvd;
pub use dvd::{Dvd, Picture};
pub(crate) use dvd::{Index, SUB};
mod text;
pub(crate) use text::FILE;
pub use text::{Error, Text, read_local, read_text};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Folder,
    Chat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Srt,
    WebVtt,
    Ass,
    Ssa,
    VobSub { sub: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Choice<'a> {
    /// Position in the original list. For a DVD pair this names the index.
    pub file: usize,
    pub format: Format,
    /// Part of the name that can describe the language and kind.
    pub label: &'a str,
}

fn parts(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn relative<'a>(parent: &str, path: &'a str) -> Option<&'a str> {
    if parent.is_empty() {
        return Some(path);
    }
    path.strip_prefix(parent)?.strip_prefix('/')
}

const SEPARATORS: [char; 4] = [' ', '.', '-', '_'];

fn longest<'a>(films: &HashSet<String>, name: &'a str) -> Option<&'a str> {
    // Try the complete stem, then successively shorter words. The number
    // of lookups depends only on this name, even in a folder of 20,000 films.
    let lower = name.to_ascii_lowercase();
    std::iter::once(name.len())
        .chain(name.rmatch_indices(SEPARATORS).map(|(i, _)| i))
        .find(|&end| films.contains(&lower[..end]))
        .map(|end| &name[..end])
}

/// In a share, pass the original slash-separated paths. In a chat,
/// pass attachment names in newest-first order, without any folder.
pub fn beside<'a>(film: &str, place: Place, names: &[&'a str]) -> Vec<Choice<'a>> {
    let (parent, leaf) = parts(film);
    let Some((title, _)) = leaf.rsplit_once('.') else {
        return Vec::new();
    };
    if title.is_empty() || (place == Place::Chat && !parent.is_empty()) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut films = HashSet::from([title.to_ascii_lowercase()]);
    let mut alone = place == Place::Folder;
    let mut pairs = HashMap::new();
    let mut files = Vec::new();
    for (file, &path) in names.iter().enumerate() {
        let Some(local) = relative(parent, path) else {
            continue;
        };
        if place == Place::Chat && (local.contains('/') || !seen.insert(local)) {
            continue;
        }
        let (folder, name) = parts(local);
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        if folder.is_empty() && kind_of(name) == Kind::Film {
            films.insert(stem.to_ascii_lowercase());
            alone &= name == leaf;
            continue;
        }
        let depth = if folder.is_empty() {
            0
        } else {
            let (sub, child) = folder.split_once('/').unwrap_or((folder, ""));
            if !["Subs", "Sub", "Subtitles"]
                .iter()
                .any(|s| sub.eq_ignore_ascii_case(s))
            {
                continue;
            }
            if child.is_empty() {
                1
            } else if child.eq_ignore_ascii_case(title) {
                2
            } else {
                continue;
            }
        };
        if ext.eq_ignore_ascii_case("sub") {
            // Never guess between two possible partners.
            pairs
                .entry((folder, stem.to_ascii_lowercase()))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(file));
        } else {
            files.push((depth, folder, stem, ext, file));
        }
    }
    let mut choices = Vec::new();
    for (depth, folder, stem, ext, file) in files {
        let format = match ext.to_ascii_lowercase().as_str() {
            "srt" => Format::Srt,
            "vtt" => Format::WebVtt,
            "ass" => Format::Ass,
            "ssa" => Format::Ssa,
            "idx" => {
                let Some(&Some(sub)) = pairs.get(&(folder, stem.to_ascii_lowercase())) else {
                    continue;
                };
                Format::VobSub { sub }
            }
            _ => continue,
        };
        let (extra, label) = match longest(&films, stem) {
            Some(winner) if winner.eq_ignore_ascii_case(title) => {
                (false, stem[winner.len()..].trim_start_matches(SEPARATORS))
            }
            None if alone || depth == 2 => (true, stem),
            _ => continue,
        };
        let order = (
            extra,
            depth,
            name_order(parts(names[file]).1),
            names[file],
            file,
        );
        choices.push((
            order,
            Choice {
                file,
                format,
                label,
            },
        ));
    }
    choices.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    choices
        .into_iter()
        .take(50)
        .map(|(_, choice)| choice)
        .collect()
}
