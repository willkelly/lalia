//! A name and both timestamps can be reused. So can a file number once
//! the last handle closes. On Windows keep an attributes-only handle while
//! walking a folder or playing an unhashed file. Reopen for each data read.
use std::fs::File;
use std::io::{Error, Result};
use std::path::Path;
#[cfg(windows)]
use std::sync::Arc;

use super::{
    LOADED, MARK, Place, cloud_only, is_marked, is_marked_hidden, is_private, is_unfinished,
    located,
};

#[cfg(unix)]
pub(in crate::sync) type Original = Place;

#[cfg(windows)]
#[derive(Clone)]
pub(in crate::sync) struct Original {
    pub(super) file: Arc<File>,
    pub(super) id: Place,
}

fn changed() -> Error {
    Error::other("the shared file changed")
}

impl Original {
    pub(super) fn place(&self) -> Place {
        #[cfg(unix)]
        {
            *self
        }
        #[cfg(windows)]
        {
            self.id
        }
    }

    /// Keep both handles through the comparison. A second lookup alone
    /// cannot detect a junction that was removed after opening the file.
    pub(in crate::sync) fn named(path: &Path, file: &File) -> Result<Self> {
        let (meta, named, link) = located(path)?;
        #[cfg(unix)]
        let id = Place::opened(file)?;
        #[cfg(windows)]
        let id = {
            let (opened, id, redirected) = super::windows::inspect(path, file)?;
            if redirected || cloud_only(&opened) || !opened.is_file() {
                return Err(changed());
            }
            id
        };
        if link || cloud_only(&meta) || !meta.is_file() || named.place() != id {
            return Err(changed());
        }
        Ok(named)
    }

    #[cfg(windows)]
    pub(super) fn check_name(&self, path: &Path) -> Result<()> {
        let named = Self::named(path, &self.file)?;
        if named.id != self.id || is_marked_hidden(&self.file.metadata()?) {
            return Err(changed());
        }
        Ok(())
    }

    pub(in crate::sync) fn check(
        root: &Path,
        path: &Path,
        file: &File,
        original: Option<Self>,
    ) -> Result<Self> {
        if !root.is_absolute()
            || path == root
            || !path.starts_with(root)
            || path
                .file_name()
                .is_none_or(|n| is_private(n) || is_unfinished(n))
        {
            return Err(changed());
        }
        #[cfg(unix)]
        if super::real_path(path)? != path {
            return Err(changed());
        }
        let named = Self::named(path, file)?;
        let id = named.place();
        if is_marked_hidden(&file.metadata()?) {
            return Err(changed());
        }
        for folder in path.ancestors().skip(1) {
            let (meta, place, link) = located(folder)?;
            let of_disks = cfg!(target_os = "macos") && folder == Path::new("/Volumes");
            if !meta.is_dir()
                || link
                || cloud_only(&meta)
                || place.place().disk != id.disk
                || folder.file_name().is_some_and(|name| {
                    is_private(name)
                        || is_marked_hidden(&meta) && !of_disks
                        || folder != root && is_unfinished(name)
                })
                || is_marked(folder, MARK)?
                || folder != root && is_marked(folder, LOADED)?
            {
                return Err(changed());
            }
            if folder == root {
                break;
            }
        }
        if let Some(first) = original {
            if first.place() != id {
                return Err(changed());
            }
            #[cfg(windows)]
            first.check_name(path)?;
            return Ok(first);
        }
        Ok(named)
    }
}

#[cfg(test)]
mod tests {
    use super::super::check_file_id;
    use super::*;
    use std::fs;

    #[test]
    fn both_the_volume_and_the_full_file_number_must_be_known() {
        let mut nr = [0; 16];
        assert!(check_file_id(1, 1, nr).is_err());
        nr[15] = 1;
        assert!(check_file_id(0, 1, nr).is_err(), "the system call failed");
        assert!(check_file_id(1, 0, nr).is_err());
        check_file_id(1, 1, nr).unwrap();
        #[cfg(windows)]
        {
            let first = Place { disk: 1, nr };
            assert_ne!(first, Place { disk: 2, nr });
            nr[15] = 2;
            assert_ne!(first, Place { disk: 1, nr });
        }
    }

    #[test]
    fn the_name_must_match_the_open_handle_even_on_the_first_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("Films");
        fs::create_dir(&root).unwrap();
        let path = root.join("film");
        fs::write(&path, b"a").unwrap();
        let opened = File::open(&path).unwrap();
        assert!(Original::check(&path, &path, &opened, None).is_err());
        let first = Original::check(&root, &path, &opened, None).unwrap();
        fs::rename(&path, root.join("old")).unwrap();
        assert!(Original::check(&root, &path, &opened, None).is_err());
        fs::write(&path, b"a").unwrap();
        assert!(Original::check(&root, &path, &opened, None).is_err());
        let next = File::open(&path).unwrap();
        assert!(Original::check(&root, &path, &next, Some(first)).is_err());
        assert!(Original::check(&root, &path, &next, None).is_ok());
    }
}
