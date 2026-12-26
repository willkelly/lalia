//! Signs a finished app as a release, see `doc/design/releases.md`.
//!
//!     sign-release KEY LAST ARCHIVE OUT
//!
//! KEY is the file of the release key, LAST the newest release in the bucket or the word `first`,
//! ARCHIVE the Linux app from `tool/private-linux.py` beside its `checked.txt`, and OUT a new folder. It gets the archive
//! under its hash and `release.txt`, which are uploaded in this order. All that is signed is read
//! out of the app itself. Nothing is sent anywhere.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::{env, fs, thread};

use lalia_release::{Built, File, Manifest, open};
use sha2::{Digest, Sha256};

const SYSTEM: &str = "linux-x64";
const PRIVATE: &[u8] = b"-----BEGIN OPENSSH PRIVATE KEY-----";

fn main() {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let done = match &args[..] {
        [key, last, archive, out] => sign(key, last, archive, out),
        _ => Err("usage: sign-release KEY LAST|first ARCHIVE OUT".to_owned()),
    };
    if let Err(why) = done {
        eprintln!("NOT SIGNED: {why}");
        std::process::exit(1);
    }
}

fn sign(key: &OsString, last: &OsString, archive: &OsString, out: &OsString) -> Result<(), String> {
    let app = read(archive)?;
    let names = piped(Command::new("tar").arg("-tz"), &app)?;
    let names = String::from_utf8(names).map_err(|why| why.to_string())?;
    let mut libraries = names
        .lines()
        .filter(|name| name.ends_with("/liblalia_api.so"));
    let (Some(place), None) = (libraries.next(), libraries.next()) else {
        return Err("the archive does not hold exactly one version of the app".into());
    };
    let library = piped(Command::new("tar").args(["-xzO", place]), &app)?;
    let built = Built::find(&library)
        .ok_or("the app does not say which release it is; it is a build without updates")?;
    // The starter goes by the name of the folder.
    if place != format!("lalia/versions/{}/lib/liblalia_api.so", built.number) {
        return Err(format!("release {} lies at {place}", built.number));
    }
    let sha256: [u8; 32] = Sha256::digest(&app).into();
    // Against a mistake with the file, not against somebody on this computer.
    let checked = Path::new(archive).with_file_name("checked.txt");
    let wanted = format!("{} {}\n", hex::encode(sha256), hex::encode(built.commit));
    if fs::read(checked).ok() != Some(wanted.into_bytes()) {
        return Err("this is not the archive that tool/private-linux.py checked; pass the one in its folder OUT".into());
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

    let size = u64::try_from(app.len()).map_err(|why| why.to_string())?;
    let release = Manifest {
        keys: built.keys.generation,
        list: built.keys.sha256(),
        number: built.number,
        version: built.version,
        commit: built.commit,
        files: BTreeMap::from([(SYSTEM.to_owned(), File { size, sha256 })]),
    };
    let text = release.write().map_err(|why| why.to_string())?;
    eprintln!("This gets signed:\n\n{text}\nFrom then on apps believe these keys and no others:\n");
    built.keys.lines().for_each(|line| eprintln!("{line}"));
    if last == "first" {
        eprintln!("\n`first`: this skips the comparison with the last release and its keys.");
        eprintln!("Go on only if there has never been a release.");
    }
    eprintln!("\nThe passphrase, and then a touch if it is a YubiKey.");
    let signature = piped(
        ssh_keygen()
            .args(["-Y", "sign", "-n", "lalia-release", "-f"])
            .arg(key),
        text.as_bytes(),
    )?;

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
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder
        .create(out)
        .map_err(|why| format!("{}: {why}", out.display()))?;
    write(&hex::encode(sha256), &app)?;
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

fn read(path: &OsString) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|why| format!("{}: {why}", path.display()))
}

/// What the command writes when it gets `input`. Its questions and errors go to the terminal.
fn piped(command: &mut Command, input: &[u8]) -> Result<Vec<u8>, String> {
    let name = command.get_program().display().to_string();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|why| format!("{name}: {why}"))?;
    let mut stdin = child.stdin.take().expect("it was just asked for");
    let done = thread::scope(|scope| {
        // A command that ends early closes the pipe; then its exit code says why.
        scope.spawn(move || drop(stdin.write_all(input)));
        child.wait_with_output()
    });
    let done = done.map_err(|why| format!("{name}: {why}"))?;
    if done.status.success() {
        Ok(done.stdout)
    } else {
        Err(format!("{name} failed"))
    }
}
