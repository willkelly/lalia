//! The marks of the folders in which Lalia saves files by itself
//! (`doc/design/files.md` 6). A mark lies there from before the first of them,
//! so whoever comes upon the folder knows it, however it was reached and also
//! after it was moved.
//!
//! What comes out of a shared folder has another mark than what comes out of a
//! chat: it was open to everybody already, so the person may share it on
//! (`doc/design/folders.md` 11.6).
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};

use lalia_proto::files::{clean_name, numbered_name};

use crate::sync::files::in_place::disk_of;

pub const MARK: &str = ".lalia-own";
const WHY: &str = "Lalia saves files from private chats in this folder. While this file is here, \
                   Lalia never shares the folder or anything in it.\n";

pub const LOADED: &str = ".lalia-loaded";
const LOADED_WHY: &str = "Lalia saves files from a shared folder here. While this file is here, \
                          Lalia shares this folder only if you choose the folder itself.\n";

/// Where the disk of a folder begins. None if the folder is not there. Links
/// are followed first: one may lead to a disk that is away.
pub fn disk_of_folder(folder: &Path) -> Result<Option<PathBuf>> {
    let real = match std::fs::canonicalize(folder) {
        Ok(real) if real.is_dir() => real,
        Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Err(e);
        }
        Ok(_) | Err(_) => return Ok(None),
    };
    // The disk of what lies in it.
    Ok(disk_of(&real.join(MARK)))
}

/// Whether a folder that the person chose is there, on the disk where it was
/// then. The place where a disk is mounted is a folder without it too. Lalia
/// never makes such a folder. `disk` is None if nothing was there.
pub fn is_there(folder: &Path, disk: Option<&str>) -> Result<bool> {
    let now = disk_of_folder(folder)?;
    Ok(now.is_some_and(|now| disk.is_none_or(|disk| now == Path::new(disk))))
}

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

/// Whether this folder is there and only holds what came out of a share.
pub fn is_loaded(folder: &Path) -> bool {
    is_plain_folder(folder) && std::fs::symlink_metadata(folder.join(LOADED)).is_ok()
}

fn is_plain_folder(folder: &Path) -> bool {
    std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
}

/// Make a new folder for what comes out of `share`, in the folder where Lalia
/// saves files. One that was made just before an end of Lalia is taken again.
pub fn make_loaded(downloads: &Path, name: &str, share: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(downloads)?;
    let downloads = mark(downloads)?;
    let why = format!("{LOADED_WHY}{share}\n");
    for n in 1..u32::MAX {
        let folder = downloads.join(numbered_name(name, n));
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let mut file = File::create_new(folder.join(LOADED))?;
                file.write_all(why.as_bytes())?;
                file.sync_all()?;
                return Ok(folder);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let ours = is_plain_folder(&folder)
                    && std::fs::read(folder.join(LOADED)).is_ok_and(|text| text == why.as_bytes())
                    && std::fs::read_dir(&folder)?.count() == 1;
                if ours {
                    return Ok(folder);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::other("no free name"))
}

/// The folder for a file with this path in a share, made one by one. A link is
/// never followed: like a file, it only takes its name.
pub fn enter(folder: &Path, path: &str) -> Result<PathBuf> {
    let mut at = folder.to_owned();
    let Some((above, _)) = path.rsplit_once('/') else {
        return Ok(at);
    };
    'pieces: for piece in above.split('/') {
        let name = clean_name(piece);
        for n in 1..u32::MAX {
            let next = at.join(numbered_name(&name, n));
            match std::fs::create_dir(&next) {
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
                Err(_) if !is_plain_folder(&next) => {}
                Ok(()) | Err(_) => {
                    at = next;
                    continue 'pieces;
                }
            }
        }
        return Err(Error::other("no free name"));
    }
    Ok(at)
}
