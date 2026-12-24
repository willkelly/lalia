//! The mark of a folder in which Lalia saves files by itself
//! (`doc/design/files.md` 6). It lies there from before the first of them, so
//! whoever comes upon the folder knows it, however it was reached and also
//! after it was moved.
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};

pub const MARK: &str = ".lalia-own";
const WHY: &str = "Lalia saves files from private chats in this folder. While this file is here, \
                   Lalia never shares the folder or anything in it.\n";

/// Mark a folder that is there. Its real path is the answer.
pub fn mark(folder: &Path) -> Result<PathBuf> {
    let marked = std::fs::canonicalize(folder).and_then(|real| {
        let new = File::options()
            .write(true)
            .create_new(true)
            .open(real.join(MARK));
        match new.and_then(|mut file| file.write_all(WHY.as_bytes())) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e),
            _ => Ok(real),
        }
    });
    marked.map_err(|e| {
        let why = format!("Lalia cannot mark its folder as private: {e}");
        Error::new(e.kind(), why)
    })
}
