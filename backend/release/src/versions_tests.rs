use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::{Failed, File, Versions};

/// A download in a folder of its own, in which version 7 runs.
pub(crate) struct Place(TempDir);

impl Place {
    pub(crate) fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(place.at("versions")).unwrap();
        place.version(7);
        place
    }

    pub(crate) fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    pub(crate) fn version(&self, number: u64) {
        fs::create_dir(self.at(&format!("versions/{number}"))).unwrap();
        fs::write(self.at(&format!("versions/{number}/start.sh")), "start").unwrap();
    }

    pub(crate) fn mark(&self, name: &str) {
        fs::write(self.at(&format!("versions/{name}")), "").unwrap();
    }

    pub(crate) fn versions(&self) -> Versions {
        Versions::of(&self.at("versions/7/lalia-app")).unwrap()
    }

    pub(crate) fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.at("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// The archive of a version, as tool/desktop-pack.py makes one.
pub(crate) fn archive(number: u64) -> Vec<u8> {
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

pub(crate) fn file(content: &[u8]) -> File {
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

#[test]
fn only_complete_checked_updates_survive_a_restart() {
    use crate::signature_tests::{PLAIN, keys, signing};
    use crate::update::Offer;
    let place = Place::new();
    let versions = place.versions();
    let built = crate::Built {
        keys: keys(),
        number: 7,
        version: "0.0.7".into(),
        commit: [0; 20],
    };
    let bytes = archive(8);
    let system = "linux-x64";
    let mut manifest = crate::Manifest::read(include_bytes!("../vectors/release.txt")).unwrap();
    manifest.number = 8;
    manifest.files.insert(system.into(), file(&bytes));
    let signed = signing(PLAIN).object(&manifest.write().unwrap());
    let choice = crate::Choice::default();
    let offer = Offer::check(&built, &choice, None, system, signed.into_bytes()).unwrap();
    let waiting = || versions.waiting(&built, &choice, system).unwrap();
    for n in [6, 7] {
        assert!(
            versions
                .load(n, offer.file(), &bytes[..], |_| panic!("older"))
                .is_err()
        );
    }
    assert!(versions.choose(8).is_err());
    // Cancel at each entry and just before the final rename.
    for cut in 0..8 {
        let steps = std::cell::Cell::new(0);
        let load = versions.load_offer(
            &offer,
            &bytes[..],
            |_| {},
            || {
                steps.set(steps.get() + 1);
                steps.get() <= cut
            },
        );
        assert!(load.is_err());
        assert_eq!(place.names(), ["7"]);
        assert_eq!(waiting(), None);
    }
    versions
        .load_offer(&offer, &bytes[..], |_| {}, || true)
        .unwrap();
    assert_eq!(place.names(), ["7", "8"]);
    assert_eq!(waiting().as_ref(), Some(&offer));
    versions.choose(8).unwrap();
    assert_eq!(place.names(), ["7", "8", "8.chosen"]);
    fs::rename(place.at("versions/8.chosen"), place.at("versions/8.failed")).unwrap();
    assert_eq!(waiting(), None);
    assert!(versions.choose(8).is_err());
    fs::remove_file(place.at("versions/8.failed")).unwrap();
    fs::write(place.at("versions/8/.release"), "broken").unwrap();
    assert_eq!(waiting(), None);
    let repair = || versions.load_offer(&offer, &bytes[..], |_| {}, || true);
    let other = Versions::of(&place.at("versions/8/lalia-app")).unwrap();
    let running = other.tidy().unwrap();
    assert!(matches!(repair(), Err(Failed::Busy)));
    drop(running);
    place.mark("8.chosen");
    assert!(matches!(repair(), Err(Failed::Busy)));
    fs::remove_file(place.at("versions/8.chosen")).unwrap();
    repair().unwrap();
    assert_eq!(waiting().as_ref(), Some(&offer));
    fs::remove_file(place.at("versions/8/.release")).unwrap();
    repair().unwrap();
    assert_eq!(waiting().as_ref(), Some(&offer));
    fs::remove_file(place.at("versions/8/.release")).unwrap();
    place.mark("8.opened");
    versions
        .load_offer(&offer, Broken(&[]), |_| panic!("opened"), || true)
        .unwrap();
    assert!(!place.at("versions/8/.release").exists());
}

#[test]
fn the_archive_cannot_replace_a_file_or_write_through_a_link() {
    for kind in [
        tar::EntryType::Regular,
        tar::EntryType::Symlink,
        tar::EntryType::Link,
        tar::EntryType::Char,
        tar::EntryType::Block,
        tar::EntryType::Fifo,
    ] {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            vec![],
            flate2::Compression::fast(),
        ));
        for (path, entry) in [
            ("start.sh", tar::EntryType::Regular),
            ("a", tar::EntryType::Regular),
            (if kind.is_file() { "a" } else { "unique" }, kind),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            header.set_mode(0o755);
            header.set_entry_type(entry);
            if entry.is_symlink() || entry.is_hard_link() {
                header.set_link_name("../../7/start.sh").unwrap();
            }
            tar.append_data(&mut header, format!("lalia/versions/8/{path}"), io::empty())
                .unwrap();
        }
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let place = Place::new();
        assert!(
            place
                .versions()
                .load(8, &file(&bytes), &bytes[..], |_| {})
                .is_err()
        );
        assert_eq!(place.names(), ["7"]);
        assert_eq!(fs::read(place.at("versions/7/start.sh")).unwrap(), b"start");
    }
    for name in [
        "con", "COM2.txt", "Lpt¹", "foo:bar", "prn .txt", "a.", "b ", "a\\b",
    ] {
        assert!(!crate::versions::windows_name(name), "{name}");
    }
    assert!(crate::versions::windows_name("console.exe"));
}

#[test]
fn only_a_bundle_can_link_to_its_own_files() {
    let place = Place::new();
    let program = "Lalia.app/Contents/MacOS/Lalia";
    let framework = "Lalia.app/Contents/Frameworks/FlutterMacOS.framework";
    let unpack = |name: &str, bundle, extra: &[(&str, &str)]| {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            tempfile::tempfile().unwrap(),
            flate2::Compression::fast(),
        ));
        for (path, target) in [
            (
                format!("{framework}/Resources"),
                "Versions/Current/Resources",
            ),
            (
                format!("{framework}/FlutterMacOS"),
                "Versions/Current/FlutterMacOS",
            ),
            (format!("{framework}/Versions/Current"), "A"),
            ("Lalia.app/Contents/MacOS/data".into(), "../Resources"),
        ]
        .into_iter()
        .chain(extra.iter().map(|(p, t)| (p.to_string(), *t)))
        {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o777);
            header.set_size(0);
            header.set_entry_type(tar::EntryType::Symlink);
            tar.append_link(&mut header, format!("lalia/versions/8/{path}"), target)
                .unwrap();
        }
        for path in [
            program.into(),
            format!("{framework}/Versions/A/FlutterMacOS"),
            format!("{framework}/Versions/A/Resources/asset"),
            "Lalia.app/Contents/Resources/data".into(),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o755);
            header.set_size(3);
            tar.append_data(&mut header, format!("lalia/versions/8/{path}"), &b"app"[..])
                .unwrap();
        }
        let mut file = tar.into_inner().unwrap().finish().unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        let app = place.at(name);
        fs::create_dir(&app).unwrap();
        crate::versions::unpack(file, 8, &app, &|| true, program, bundle)
    };
    fs::write(place.at("outside"), "untouched").unwrap();
    unpack("mac", true, &[]).unwrap();
    assert_eq!(
        fs::read(place.at(&format!("mac/{framework}/Resources/asset"))).unwrap(),
        b"app"
    );
    assert_eq!(
        fs::read_link(place.at(&format!("mac/{framework}/Versions/Current"))).unwrap(),
        PathBuf::from("A")
    );
    assert!(unpack("linux", false, &[]).is_err());
    assert!(unpack("parent", true, &[("out", "../outside")]).is_err());
    assert!(unpack("absolute", true, &[("out", "/")]).is_err());
    assert!(
        unpack(
            "chain",
            true,
            &[("a", "Lalia.app/.."), ("b", "a/../outside")]
        )
        .is_err()
    );
    assert!(unpack("duplicate", true, &[(program, "Lalia")]).is_err());
    assert!(unpack("ancestor", true, &[("Lalia.app", "..")]).is_err());
    assert_eq!(fs::read(place.at("outside")).unwrap(), b"untouched");
}
