//! Signs a finished app as a release, see `doc/design/releases.md`.
//!
//!     sign-release KEY LAST ARCHIVE ARCHIVE ARCHIVE OUT
//!
//! KEY is the file of the release key, LAST the newest release in the bucket or the word `first`,
//! ARCHIVE a private update tar.gz beside its `checked.txt`, OUT a new folder.
//! Replace any missing archive with --without=SYSTEM. Nothing is sent anywhere.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::{env, fs};

use lalia_release::{Built, File, Manifest, open};
use sha2::{Digest, Sha256};

const SYSTEMS: [(&str, &str); 3] = [
    ("linux-x64", "lib/liblalia_api.so"),
    ("windows-x64", "lalia_api.dll"),
    (
        "macos-universal",
        "Lalia.app/Contents/Frameworks/liblalia_api.dylib",
    ),
];
const PRIVATE: &[u8] = b"-----BEGIN OPENSSH PRIVATE KEY-----";

fn main() {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let done = match &args[..] {
        [key, last, archives @ .., out] => sign(key, last, archives, out),
        _ => Err("usage: sign-release KEY LAST|first ARCHIVE ARCHIVE ARCHIVE OUT".to_owned()),
    };
    if let Err(why) = done {
        eprintln!("NOT SIGNED: {why}");
        std::process::exit(1);
    }
}

fn agree(a: &Built, b: &Built) -> Result<(), String> {
    if a.number != b.number
        || a.version != b.version
        || a.commit != b.commit
        || a.keys.generation != b.keys.generation
        || !a.keys.lines().eq(b.keys.lines())
    {
        return Err("the apps disagree about the number, version, commit or keys".into());
    }
    Ok(())
}

// lipo writes a fat_header and two fat_arch records in network byte order.
// Read one build per processor, never two copies from the same slice.
fn mac(library: &[u8]) -> Option<[&[u8]; 2]> {
    let word = |i| Some(u32::from_be_bytes(library.get(i..i + 4)?.try_into().ok()?));
    if word(0)? != 0xcafe_babe || word(4)? != 2 {
        return None;
    }
    let mut cpus = [word(8)?, word(28)?];
    cpus.sort();
    if cpus != [0x0100_0007, 0x0100_000c] {
        return None;
    }
    let range = |i| {
        let start = usize::try_from(word(i)?).ok()?;
        let size = usize::try_from(word(i + 4)?).ok()?;
        Some(start..start.checked_add(size)?)
    };
    let [a, b] = [range(16)?, range(36)?];
    if a.start.min(b.start) < 48 || (a.start < b.end && b.start < a.end) {
        return None;
    }
    Some([library.get(a)?, library.get(b)?])
}

fn inspect(app: &[u8]) -> Result<(&'static str, Built), String> {
    const ONE: &str = "the archive does not hold exactly one version of the app";
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(app));
    let mut found = None;
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let place = entry.path().map_err(|e| e.to_string())?.into_owned();
        let Some((system, path)) = SYSTEMS
            .into_iter()
            .find(|(_, path)| place.file_name() == Path::new(path).file_name())
        else {
            continue;
        };
        if found.is_some() || !entry.header().entry_type().is_file() {
            return Err(ONE.into());
        }
        let mut library = Vec::new();
        entry.read_to_end(&mut library).map_err(|e| e.to_string())?;
        let find = |bytes: &[u8]| {
            Built::find(bytes)
                .ok_or("the app does not say which release it is; it is a build without updates")
        };
        let built = if system == "macos-universal" {
            let [a, b] = mac(&library).ok_or("expected Apple and Intel libraries")?;
            let first = find(a)?;
            agree(&first, &find(b)?)?;
            first
        } else {
            find(&library)?
        };
        found = Some((system, path, place, built));
    }
    let (system, path, place, built) = found.ok_or(ONE)?;
    if place != Path::new(&format!("lalia/versions/{}/{path}", built.number)) {
        return Err(format!(
            "release {} lies at {}",
            built.number,
            place.display()
        ));
    }
    Ok((system, built))
}

fn sign(
    key: &OsString,
    last: &OsString,
    archives: &[OsString],
    out: &OsString,
) -> Result<(), String> {
    let mut left = SYSTEMS.map(|(name, _)| name).to_vec();
    let mut files = BTreeMap::new();
    let mut apps = Vec::new();
    let mut common = None;
    for archive in archives {
        let system = if let Some(name) = archive.to_str().and_then(|s| s.strip_prefix("--without="))
        {
            eprintln!("Leaving out {name}");
            name
        } else {
            let app = read(archive)?;
            let (system, built) = inspect(&app)?;
            let sha256: [u8; 32] = Sha256::digest(&app).into();
            let checked = Path::new(archive).with_file_name("checked.txt");
            let wanted = format!("{} {}\n", hex::encode(sha256), hex::encode(built.commit));
            if fs::read(checked).ok() != Some(wanted.into_bytes()) {
                return Err(format!(
                    "this is not the archive that the private pack checked for {system}"
                ));
            }
            if let Some(first) = &common {
                agree(first, &built)?;
            } else {
                common = Some(built);
            }
            let size = u64::try_from(app.len()).map_err(|why| why.to_string())?;
            files.insert(system.to_owned(), File { size, sha256 });
            apps.push((system, app));
            system
        };
        let Some(index) = left.iter().position(|&name| name == system) else {
            return Err(format!("unknown or repeated system: {system}"));
        };
        left.remove(index);
    }
    if !left.is_empty() {
        return Err(format!(
            "missing {}; name each omission with --without=SYSTEM",
            left.join(", ")
        ));
    }
    let built = common.ok_or("no apps to sign")?;
    if built.keys.lines().any(|s| s.contains("LALIA-UPDATE-TRIAL"))
        && !built.version.contains("trial")
    {
        return Err("trial keys need a trial version".into());
    }

    if last != "first" {
        let last = open(&read(last)?, &built.keys).map_err(|why| {
            format!("the last release does not open with the keys of this app: {why:?}")
        })?;
        if last.keys != built.keys.generation {
            return Err("a new generation of keys needs a bridge, which is not built yet".into());
        }
        if last.list != built.keys.sha256() {
            return Err("the list of keys changed, and that needs a new generation".into());
        }
        if built.number <= last.number {
            return Err(format!("the last release has the number {}", last.number));
        }
    }

    // For any other file ssh-keygen looks for the private one beside it, which nobody has checked.
    if !read(key)?.starts_with(PRIVATE) {
        return Err("KEY is not the private file of a key".into());
    }
    // A file without a passphrase would leave a stolen YubiKey as the only hurdle.
    let bare = ssh_keygen()
        .args(["-y", "-P", "", "-f"])
        .arg(key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|why| format!("ssh-keygen: {why}"))?;
    if bare.success() {
        return Err("the file of the key has no passphrase; `ssh-keygen -p` sets one".into());
    }

    let release = Manifest {
        keys: built.keys.generation,
        list: built.keys.sha256(),
        number: built.number,
        version: built.version,
        commit: built.commit,
        files,
    };
    let text = release.write().map_err(|why| why.to_string())?;
    eprintln!("This gets signed:\n\n{text}\nFrom then on apps believe these keys and no others:\n");
    built.keys.lines().for_each(|line| eprintln!("{line}"));
    if last == "first" {
        eprintln!("\n`first`: this skips the comparison with the last release and its keys.");
        eprintln!("Go on only if there has never been a release.");
    }
    eprintln!("\nThe passphrase, and then a touch if it is a YubiKey.");
    let signature = signature(key, &text)?;

    // The last word has the same check as in the app.
    let object = [text.as_bytes(), &signature].concat();
    match open(&object, &built.keys) {
        Ok(opened) if opened == release => {}
        Ok(_) => return Err("another release was signed".into()),
        Err(why) => return Err(format!("the app would refuse this signature: {why:?}")),
    }
    let out = Path::new(out);
    let write = |name: &str, data: &[u8]| {
        fs::write(out.join(name), data).map_err(|why| format!("{name}: {why}"))
    };
    // The app holds the private fonts.
    private_folder(out)?;
    for (system, app) in apps {
        let name = system.split('-').next().unwrap();
        write(&format!("lalia-{name}-{}.tar.gz", release.version), &app)?;
    }
    write("release.txt", &object)?;
    eprintln!("Signed: release {} in {}", release.number, out.display());
    Ok(())
}

/// Without an agent, which would sign with a key whose file nobody has looked at.
fn ssh_keygen() -> Command {
    let mut command = Command::new("ssh-keygen");
    command.env_remove("SSH_AUTH_SOCK");
    command
}

fn read(path: impl AsRef<Path>) -> Result<Vec<u8>, String> {
    let path = path.as_ref();
    fs::read(path).map_err(|why| format!("{}: {why}", path.display()))
}

fn private_folder(path: &Path) -> Result<(), String> {
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder
        .create(path)
        .map_err(|why| format!("{}: {why}", path.display()))
}

/// Leave stdin at the terminal. With a pipe ssh-keygen can ask a graphical
/// helper for the passphrase even when the person is at the terminal.
fn signature(key: &OsString, text: &str) -> Result<Vec<u8>, String> {
    let folder = env::temp_dir().join(format!("lalia-sign-{}", std::process::id()));
    private_folder(&folder)?;
    let sign = || {
        let file = folder.join("manifest");
        fs::write(&file, text).map_err(|why| format!("{}: {why}", file.display()))?;
        let done = ssh_keygen()
            .args(["-Y", "sign", "-n", "lalia-release", "-f"])
            .arg(key)
            .arg(&file)
            .status()
            .map_err(|why| format!("ssh-keygen: {why}"))?;
        if !done.success() {
            return Err("ssh-keygen failed".into());
        }
        read(file.with_extension("sig"))
    };
    let result = sign();
    fs::remove_dir_all(&folder).map_err(|why| format!("{}: {why}", folder.display()))?;
    result
}
