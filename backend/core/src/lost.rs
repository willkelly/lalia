//! A file beside the database that says it was lost. Its first line names the
//! folder with what was left. Later versions may add lines, so any others are
//! skipped. It is there from before the first file moves into that folder
//! until a database has opened again.
use anyhow::{Context, Result};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const MARK: &str = "lost-database";
const UNNAMED: &str = "backup-undated";

impl crate::Writer {
    fn home(&self) -> Result<&Path> {
        self.path().parent().context("missing database folder")
    }

    /// The name of the folder, if the database was lost.
    pub fn lost(&self) -> Result<Option<String>> {
        let bytes = match fs::read(self.home()?.join(MARK)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let text = String::from_utf8(bytes).unwrap_or_default();
        let name = text.split_once('\n').map_or("", |(name, _)| name);
        // Only a plain name, so never a folder outside. The database is lost
        // even if the name is, so what is left gets a fixed folder.
        let plain = name.starts_with("backup-") && !name.contains(['/', '\\', '\0']);
        Ok(Some(if plain { name } else { UNNAMED }.to_owned()))
    }

    /// All of the file or none of it, also after a power cut.
    pub fn mark_lost(&self, folder: &str) -> Result<()> {
        let home = self.home()?;
        let unfinished = home.join(format!("{MARK}-unfinished"));
        let mut file = File::create(&unfinished)?;
        file.write_all(format!("{folder}\n").as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(unfinished, home.join(MARK))?;
        flush(home)
    }

    /// Where the file is, for whoever removes it when the store owns the
    /// writer.
    pub fn mark_path(&self) -> Result<PathBuf> {
        Ok(self.home()?.join(MARK))
    }
}

/// Save what was created, renamed or removed in this folder.
pub fn flush(folder: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(folder)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}
