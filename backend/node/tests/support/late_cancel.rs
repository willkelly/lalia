//! What the person can do between a copy getting its name and Cancel.
//! Shared by the peer history and the native Windows file check.
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    Cancelled,
    /// Another file of the same size and time.
    Replaced,
    /// More of it, with the same time.
    Appended,
    /// As much as before, but at another time.
    Rewritten,
    Ended,
}

use Then::*;
pub const CASES: [Then; 5] = [Cancelled, Replaced, Appended, Rewritten, Ended];

impl Then {
    pub fn change(self, copy: &Path, base: &Path) -> Vec<u8> {
        let left = match self {
            Cancelled | Ended => return vec![0],
            Replaced | Rewritten => vec![9],
            Appended => vec![0, 9],
        };
        let meta = fs::metadata(copy).unwrap();
        let mine = base.join("mine");
        let at = if self == Replaced { &mine } else { copy };
        fs::write(at, &left).unwrap();
        let later = Duration::from_secs(u64::from(self == Rewritten));
        let file = fs::File::options().write(true).open(at).unwrap();
        let time = meta.modified().unwrap() + later;
        file.set_modified(time).unwrap();
        drop(file);
        if self == Replaced {
            // Move the old file aside first: Windows can refuse a rename
            // over an open file, even one open only for its attributes.
            #[cfg(windows)]
            fs::rename(copy, base.join("moved")).unwrap();
            fs::rename(at, copy).unwrap();
        }
        left
    }
}
