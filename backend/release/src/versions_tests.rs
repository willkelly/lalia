use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::{Failed, File, Versions};

/// A download in a folder of its own, in which version 7 runs.
struct Place(TempDir);

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(place.at("versions")).unwrap();
        place.version(7);
        place
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn version(&self, number: u64) {
        fs::create_dir(self.at(&format!("versions/{number}"))).unwrap();
        fs::write(self.at(&format!("versions/{number}/start.sh")), "start").unwrap();
    }

    fn mark(&self, name: &str) {
        fs::write(self.at(&format!("versions/{name}")), "").unwrap();
    }

    fn versions(&self) -> Versions {
        Versions::of(&self.at("versions/7/lalia-app")).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.at("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// The archive of a version, as tool/desktop-pack.py makes one.
fn archive(number: u64) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        vec![],
        flate2::Compression::fast(),
    ));
    let mut add = |path: String, mode, content: Option<&[u8]>| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(content.map_or(0, |c| c.len() as u64));
        header.set_entry_type(match content {
            Some(_) => tar::EntryType::Regular,
            None => tar::EntryType::Directory,
        });
        tar.append_data(&mut header, path, content.unwrap_or_default())
            .unwrap();
    };
    add("lalia/lalia".into(), 0o755, Some(b"another starter"));
    let version = format!("lalia/versions/{number}");
    add(format!("{version}.chosen"), 0o644, Some(b""));
    add(version.clone(), 0o755, None);
    add(format!("{version}/lalia-app"), 0o755, Some(&[1; 100_000]));
    add(format!("{version}/lib"), 0o755, None);
    add(format!("{version}/lib/lib.so"), 0o644, Some(b"library"));
    add(format!("{version}/start.sh"), 0o644, Some(b"new start"));
    tar.into_inner().unwrap().finish().unwrap()
}

fn file(content: &[u8]) -> File {
    File {
        size: content.len() as u64,
        sha256: Sha256::digest(content).into(),
    }
}

/// Gives `0` and then fails, as a connection that breaks.
struct Broken<'a>(&'a [u8]);

impl Read for Broken<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self.0.read(out)? {
            0 => Err(io::ErrorKind::ConnectionReset.into()),
            count => Ok(count),
        }
    }
}

#[test]
fn a_loaded_version_lies_beside_the_running_one_and_waits_to_be_chosen() {
    let place = Place::new();
    fs::write(place.at("lalia"), "the starter").unwrap();
    let new = archive(8);
    let mut seen = vec![];
    let versions = place.versions();
    versions
        .load(8, &file(&new), &new[..], |n| seen.push(n))
        .unwrap();
    assert_eq!(seen.last(), Some(&(new.len() as u64)));
    assert_eq!(place.names(), ["7", "8"]);
    assert_eq!(fs::read(place.at("lalia")).unwrap(), b"the starter");
    let app = fs::metadata(place.at("versions/8/lalia-app")).unwrap();
    assert_eq!(
        (app.len(), app.permissions().mode() & 0o777),
        (100_000, 0o755)
    );
    assert_eq!(
        fs::read(place.at("versions/8/lib/lib.so")).unwrap(),
        b"library"
    );
    assert!(versions.is_ready(8));

    // Loading it again reads nothing.
    versions
        .load(8, &file(&new), Broken(&[]), |_| panic!("nothing is read"))
        .unwrap();
    assert_eq!(place.names(), ["7", "8"]);
}

#[test]
fn a_version_that_was_unpacked_half_way_is_replaced() {
    let place = Place::new();
    let new = archive(8);
    fs::create_dir_all(place.at("versions/8/lib")).unwrap();
    fs::write(place.at("versions/8/lib/old.so"), "half").unwrap();
    let versions = place.versions();
    versions.load(8, &file(&new), &new[..], |_| {}).unwrap();
    assert!(versions.is_ready(8));
    assert!(!place.at("versions/8/lib/old.so").exists());
    assert_eq!(place.names(), ["7", "8"]);
}

#[test]
fn whatever_goes_wrong_leaves_nothing_and_the_next_try_works() {
    let new = archive(8);
    let right = file(&new);
    let other = [&new[..], b"more"].concat();
    let mut changed = new.clone();
    changed[40] ^= 1;
    let place = Place::new();
    let versions = place.versions();
    for content in [&new[..new.len() - 1], &changed, &other, b""] {
        let done = versions.load(8, &right, content, |_| {});
        assert!(matches!(done, Err(Failed::Damaged)), "{done:?}");
        assert_eq!(place.names(), ["7"]);
    }
    let done = versions.load(8, &right, Broken(&new[..500]), |_| {});
    assert!(matches!(done, Err(Failed::Source(_))), "{done:?}");
    assert_eq!(place.names(), ["7"]);
    // Rightly signed, but it holds another version than it says.
    let wrong = archive(9);
    let done = versions.load(8, &file(&wrong), &wrong[..], |_| {});
    assert!(matches!(done, Err(Failed::Disk(_))), "{done:?}");
    assert_eq!(place.names(), ["7"]);
    // An app that was killed left a part, at any point.
    fs::create_dir_all(place.at("versions/8.part/app/lib")).unwrap();
    fs::write(place.at("versions/8.part/archive"), "half").unwrap();
    versions.load(8, &right, &new[..], |_| {}).unwrap();
    assert_eq!(place.names(), ["7", "8"]);
}

#[test]
fn a_source_without_an_end_fills_no_disk() {
    let place = Place::new();
    let mut most = 0;
    let wanted = File {
        size: 1_000_000,
        sha256: [0; 32],
    };
    let done = place
        .versions()
        .load(8, &wanted, io::repeat(0), |here| most = here);
    assert!(matches!(done, Err(Failed::Damaged)), "{done:?}");
    assert_eq!(most, 1_000_001);
}

#[test]
fn two_copies_do_not_load_the_same_version_at_once() {
    let place = Place::new();
    let new = archive(8);
    let (versions, again) = (place.versions(), place.versions());
    let mut asked = false;
    versions
        .load(8, &file(&new), &new[..], |_| {
            let other = again.load(8, &file(&new), &new[..], |_| {});
            assert!(matches!(other, Err(Failed::Busy)), "{other:?}");
            asked = true;
        })
        .unwrap();
    assert!(asked);
}

#[test]
fn only_an_opened_version_removes_the_older_ones_that_nobody_runs() {
    let place = Place::new();
    for older in [5, 6] {
        place.version(older);
        place.mark(&format!("{older}.opened"));
    }
    place.version(8);
    fs::create_dir(place.at("versions/8.part")).unwrap();
    fs::create_dir(place.at("versions/mine")).unwrap();
    place.mark("7.chosen");
    drop(place.versions().tidy().unwrap());
    let all = [
        "5", "5.opened", "6", "6.opened", "7", "7.chosen", "8", "mine",
    ];
    assert_eq!(place.names(), all, "7 has not opened yet");

    place.mark("7.opened");
    let five = Versions::of(&place.at("versions/5/lalia-app")).unwrap();
    let runs = five.tidy().unwrap();
    let own = place.versions().tidy().unwrap();
    let left = ["5", "5.opened", "7", "7.chosen", "7.opened", "8", "mine"];
    assert_eq!(place.names(), left, "5 still runs");
    drop((runs, own));
    drop(place.versions().tidy().unwrap());
    assert_eq!(place.names(), ["7", "7.chosen", "7.opened", "8", "mine"]);
}

#[test]
fn only_a_program_in_a_download_with_a_starter_has_versions() {
    let place = Place::new();
    assert_eq!(place.versions().starter(), place.at("lalia"));
    assert!(Versions::of(&place.at("versions/9/lalia-app")).is_none());
    assert!(Versions::of(&place.at("versions/lalia-app")).is_none());
    fs::rename(place.at("versions/7"), place.at("versions/07")).unwrap();
    assert!(Versions::of(&place.at("versions/07/lalia-app")).is_none());
    fs::rename(place.at("versions"), place.at("bundle")).unwrap();
    fs::rename(place.at("bundle/07"), place.at("bundle/7")).unwrap();
    assert!(Versions::of(&place.at("bundle/7/lalia-app")).is_none());
}

#[test]
fn a_way_back_is_closed_only_when_the_mark_is_there() {
    let place = Place::new();
    let versions = place.versions();
    for _ in 0..2 {
        versions.mark_opened().unwrap();
        assert_eq!(place.names(), ["7", "7.opened"]);
    }
    fs::remove_file(place.at("versions/7.opened")).unwrap();
    // Not even root can write through this one.
    std::os::unix::fs::symlink(
        place.at("versions/7/start.sh/x"),
        place.at("versions/7.opened"),
    )
    .unwrap();
    assert!(versions.mark_opened().is_err());
    // A test does not lie in a download.
    crate::no_way_back().unwrap();
}
