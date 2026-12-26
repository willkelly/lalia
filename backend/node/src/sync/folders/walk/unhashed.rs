//! A name and both timestamps can be reused. So can a file number once
//! the last handle closes. Keep an attributes-only handle while playing;
//! each read must still open the file for data in its own right.
use std::fs::File;
use std::io::{Error, Result};
use std::path::Path;
use std::sync::Arc;

use super::{Place, is_marked_hidden, is_plain_folder, is_private, located, shared_file};

#[derive(Clone)]
pub(in crate::sync) struct Original {
    file: Arc<File>,
    id: Place,
}

impl Original {
    pub(in crate::sync) fn check(
        root: &Path,
        path: &Path,
        file: &File,
        original: Option<Self>,
    ) -> Result<Self> {
        let id = Place::opened(file)?;
        super::wait_if_silent(path);
        #[cfg(windows)]
        let named = super::open_for_attributes(path)?;
        #[cfg(all(test, unix))]
        let named = File::open(path)?;
        let changed = || Error::other("the shared file changed");
        if !root.is_absolute()
            || path == root
            || !shared_file(root, path, &named.metadata()?)?
            || path.file_name().is_none_or(is_private)
            || Place::opened(&named)? != id
        {
            return Err(changed());
        }
        for folder in path.ancestors().skip(1) {
            let (meta, place) = located(folder)?;
            if !is_plain_folder(&meta)
                || folder
                    .file_name()
                    .is_some_and(|name| is_private(name) || is_marked_hidden(&meta))
                || place.disk != id.disk
            {
                return Err(changed());
            }
            if folder == root {
                break;
            }
        }
        if let Some(first) = original {
            if first.id != id || Place::opened(&first.file)? != id {
                return Err(changed());
            }
            return Ok(first);
        }
        Ok(Self {
            file: Arc::new(named),
            id,
        })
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
