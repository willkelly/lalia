//! The signing command with real keys of `ssh-keygen`, made here, and an app that is only a library.
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::{fs, str};

use lalia_release::{Keys, open};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

struct Desk(TempDir);

impl Desk {
    fn new() -> Self {
        let desk = Self(tempfile::tempdir().unwrap());
        fs::create_dir(desk.at("tmp")).unwrap();
        let answer = "#!/bin/sh\necho 'a passphrase'\n";
        fs::write(desk.at("answer"), answer).unwrap();
        fs::set_permissions(desk.at("answer"), fs::Permissions::from_mode(0o700)).unwrap();
        desk.key("owner", "a passphrase");
        desk
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn key(&self, name: &str, passphrase: &str) {
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-C", "test", "-N", passphrase, "-f"])
            .arg(self.at(name))
            .status();
        assert!(made.unwrap().success());
    }

    fn keys(&self, generation: u64) -> String {
        let line = fs::read_to_string(self.at("owner.pub")).unwrap();
        format!("keys {generation}\n{line}")
    }

    fn build(&self, about: &str, generation: u64) -> String {
        let keys = self.keys(generation);
        format!("lalia release build {about}\n{keys}end of release build\n")
    }

    /// An archive like that of the app, whose library holds `text`.
    fn app(&self, text: &str) {
        // A text without a release has none.
        let number = text.split(' ').nth(3).unwrap_or("0");
        drop(fs::remove_dir_all(self.at("lalia")));
        self.app_at(&format!("lalia/versions/{number}/lib"), text);
    }

    fn app_at(&self, folder: &str, text: &str) {
        let folder = self.at(folder);
        fs::create_dir_all(&folder).unwrap();
        // The program that reads the text also holds its first words alone.
        let library = [
            b"\x7fELF\xff lalia release build \0",
            text.as_bytes(),
            b"\0\xff",
        ]
        .concat();
        fs::write(folder.join("liblalia_api.so"), library).unwrap();
        let packed = Command::new("tar")
            .args(["-czf", "app.tar.gz", "lalia"])
            .current_dir(self.0.path())
            .status();
        assert!(packed.unwrap().success());
        let sum = hex::encode(Sha256::digest(fs::read(self.at("app.tar.gz")).unwrap()));
        fs::write(self.at("checked.txt"), format!("{sum} {COMMIT}\n")).unwrap();
    }

    fn sign(&self, key: &str, last: &str, out: &str) -> Output {
        self.command(key, last, out).output().unwrap()
    }

    /// At a desktop terminal, with no graphical passphrase helper.
    fn sign_at_terminal(&self) -> String {
        let terminal = r#"
import os, pty, sys

line = b""
def answer(fd):
    global line
    text = os.read(fd, 1024)
    line = (line + text).split(b"\n")[-1]
    if b"Enter passphrase" in line and line.endswith(b": "):
        os.write(fd, b"a passphrase\n")
    return text

sys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[1:], answer)))
"#;
        let sign = self.command("owner", "first", "out");
        let done = Command::new("python3")
            .args(["-I", "-c", terminal])
            .arg(sign.get_program())
            .args(sign.get_args())
            .current_dir(self.0.path())
            .env("TMPDIR", self.at("tmp"))
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_ASKPASS_REQUIRE")
            .env("DISPLAY", ":invalid")
            .output()
            .unwrap();
        let said = String::from_utf8(done.stdout).unwrap();
        assert!(
            done.status.success() && said.contains("Enter passphrase"),
            "{said}{}",
            String::from_utf8_lossy(&done.stderr)
        );
        assert!(fs::read_dir(self.at("tmp")).unwrap().next().is_none());
        said
    }

    fn command(&self, key: &str, last: &str, out: &str) -> Command {
        let mut command = self.signer(key, last);
        command.args([
            "app.tar.gz",
            "--without=windows-x64",
            "--without=macos-universal",
            out,
        ]);
        command
    }

    fn signer(&self, key: &str, last: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sign-release"));
        command
            .args([key, last])
            .current_dir(self.0.path())
            .env("SSH_ASKPASS", self.at("answer"))
            .env("SSH_ASKPASS_REQUIRE", "force");
        command
    }

    fn refuses(&self, key: &str, last: &str, why: &str) {
        let done = self.sign(key, last, "refused");
        let said = str::from_utf8(&done.stderr).unwrap();
        assert!(!done.status.success(), "{said}");
        assert!(said.contains(&format!("NOT SIGNED: {why}")), "{said}");
        assert!(!self.at("refused").exists());
    }
}

#[test]
fn one_release_for_all_the_processors() {
    let desk = Desk::new();
    let text = desk.build(&format!("7 0.3.0 {COMMIT}"), 1);
    desk.app(&text);
    let pack = |system: &str, library: &str, bytes: &[u8], commit: &str| {
        let folder = desk.at(system);
        fs::create_dir_all(&folder).unwrap();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            Default::default(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len().try_into().unwrap());
        tar.append_data(&mut header, format!("lalia/versions/7/{library}"), bytes)
            .unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let hash = hex::encode(Sha256::digest(&archive));
        fs::write(folder.join("app.tar.gz"), archive).unwrap();
        fs::write(folder.join("checked.txt"), format!("{hash} {commit}\n")).unwrap();
    };
    let mac = |second: &str| {
        let size = u32::try_from(text.len()).unwrap();
        let words = [
            0xcafe_babe,
            2,
            0x0100_0007,
            3,
            48,
            size,
            0,
            0x0100_000c,
            0,
            48 + size,
            u32::try_from(second.len()).unwrap(),
            0,
        ];
        let mut bytes: Vec<_> = words.into_iter().flat_map(u32::to_be_bytes).collect();
        bytes.extend(text.as_bytes());
        bytes.extend(second.as_bytes());
        pack(
            "mac",
            "Lalia.app/Contents/Frameworks/liblalia_api.dylib",
            &bytes,
            COMMIT,
        );
    };
    let run = |paths: &[&str]| {
        desk.signer("owner", "first")
            .args(paths)
            .arg("out")
            .output()
            .unwrap()
    };
    let all = ["app.tar.gz", "win/app.tar.gz", "mac/app.tar.gz"];
    let refuses = |paths: &[&str], reason: &str| {
        let done = run(paths);
        let message = str::from_utf8(&done.stderr).unwrap();
        assert!(
            !done.status.success() && message.contains(reason),
            "{message}"
        );
        assert!(!desk.at("out").exists());
    };
    pack("win", "lalia_api.dll", text.as_bytes(), COMMIT);
    refuses(&all[..2], "missing macos-universal");
    refuses(&[all[0], all[0]], "repeated system");
    refuses(&[all[0], "--without=linux-x64"], "repeated system");
    mac(&text.replace("0.3.0", "0.3.1"));
    refuses(&all, "apps disagree");
    mac(&text);
    for (other, commit) in [
        (text.replace("keys 1", "keys 2"), COMMIT.to_string()),
        (text.replace(COMMIT, &"a".repeat(40)), "a".repeat(40)),
    ] {
        pack("win", "lalia_api.dll", other.as_bytes(), &commit);
        refuses(&all, "apps disagree");
    }
    pack("win", "lalia_api.dll", text.as_bytes(), COMMIT);
    fs::remove_file(desk.at("mac/checked.txt")).unwrap();
    refuses(&all, "private pack checked for macos-universal");
    mac(&text);
    let done = run(&all);
    assert!(
        done.status.success(),
        "{}",
        str::from_utf8(&done.stderr).unwrap()
    );
    let object = fs::read(desk.at("out/release.txt")).unwrap();
    let release = open(&object, &Keys::read(&desk.keys(1)).unwrap()).unwrap();
    assert_eq!(release.files.len(), 3);
    for (system, path) in [
        ("linux-x64", all[0]),
        ("windows-x64", all[1]),
        ("macos-universal", all[2]),
    ] {
        let platform = system.split('-').next().unwrap();
        let bytes = fs::read(desk.at(&format!("out/lalia-{platform}-0.3.0.tar.gz"))).unwrap();
        assert_eq!(bytes, fs::read(desk.at(path)).unwrap());
        assert_eq!(release.files[system].sha256[..], Sha256::digest(&bytes)[..]);
    }
}

#[test]
fn a_finished_app_becomes_a_release_that_apps_open() {
    let desk = Desk::new();
    desk.app(&desk.build(&format!("7 0.3.0 {COMMIT}"), 1));
    let said = desk.sign_at_terminal();

    let object = fs::read(desk.at("out/release.txt")).unwrap();
    let release = open(&object, &Keys::read(&desk.keys(1)).unwrap()).unwrap();
    assert_eq!((release.keys, release.number), (1, 7));
    let listed = Command::new("ssh-keygen")
        .arg("-lf")
        .arg(desk.at("owner.pub"))
        .output();
    let listed = String::from_utf8(listed.unwrap().stdout).unwrap();
    let fingerprint = listed.split(' ').nth(1).unwrap();
    assert!(
        said.contains(&format!("ssh-ed25519 {fingerprint} test")),
        "{said}"
    );
    assert!(said.contains("this skips the comparison"), "{said}");
    let mode = fs::metadata(desk.at("out")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert_eq!(release.version, "0.3.0");
    assert_eq!(hex::encode(release.commit), COMMIT);
    let file = &release.files["linux-x64"];
    let uploaded = fs::read(desk.at("out/lalia-linux-0.3.0.tar.gz")).unwrap();
    assert_eq!(uploaded, fs::read(desk.at("app.tar.gz")).unwrap());
    assert_eq!(file.sha256[..], Sha256::digest(&uploaded)[..]);
    assert_eq!(file.size, uploaded.len() as u64);

    fs::write(desk.at("keys.txt"), desk.keys(1)).unwrap();
    let verify = |bytes: &[u8]| {
        fs::write(desk.at("input"), bytes).unwrap();
        Command::new(env!("CARGO_BIN_EXE_verify-release"))
            .arg(desk.at("keys.txt"))
            .stdin(fs::File::open(desk.at("input")).unwrap())
            .output()
            .unwrap()
    };
    let checked = verify(&object);
    assert!(checked.status.success());
    assert_eq!(
        checked.stdout,
        format!("0.3.0\n{} {}\n", file.size, hex::encode(file.sha256)).as_bytes()
    );
    let mut changed = object.clone();
    changed[0] ^= 1;
    let refused = verify(&changed);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());

    // The next one must be higher.
    desk.refuses(
        "owner",
        "out/release.txt",
        "the last release has the number 7",
    );
    desk.app(&desk.build(&format!("6 0.3.1 {COMMIT}"), 1));
    desk.refuses(
        "owner",
        "out/release.txt",
        "the last release has the number 7",
    );
    desk.app(&desk.build(&format!("8 0.3.1 {COMMIT}"), 2));
    desk.refuses(
        "owner",
        "out/release.txt",
        "a new generation of keys needs a bridge",
    );
    desk.app(&desk.build(&format!("8 0.3.1 {COMMIT}"), 1));
    let done = desk.sign("owner", "out/release.txt", "next");
    assert!(done.status.success());
    let said = str::from_utf8(&done.stderr).unwrap();
    assert!(!said.contains("this skips the comparison"), "{said}");

    // Another key must not slip in under the same generation.
    desk.key("guest", "a passphrase");
    let guest = fs::read_to_string(desk.at("guest.pub")).unwrap();
    let more = desk.build(&format!("9 0.3.2 {COMMIT}"), 1);
    desk.app(&more.replace("end of", &format!("{guest}end of")));
    desk.refuses("owner", "out/release.txt", "the list of keys changed");

    // What is there already is not written over.
    let before = fs::read(desk.at("out/release.txt")).unwrap();
    assert!(!desk.sign("owner", "first", "out").status.success());
    assert_eq!(fs::read(desk.at("out/release.txt")).unwrap(), before);
}

#[test]
fn the_folder_of_the_version_has_its_number() {
    let desk = Desk::new();
    let app = desk.build(&format!("7 0.3.0 {COMMIT}"), 1);
    desk.app_at("lalia/versions/8/lib", &app);
    desk.refuses("owner", "first", "release 7 lies at lalia/versions/8/lib");
    desk.app_at("lalia/versions/7/lib", &app);
    desk.refuses("owner", "first", "the archive does not hold exactly one");
}

#[test]
fn a_last_release_that_does_not_open_is_no_answer() {
    let desk = Desk::new();
    desk.app(&desk.build(&format!("7 0.3.0 {COMMIT}"), 1));
    assert!(desk.sign("owner", "first", "out").status.success());
    let text = fs::read_to_string(desk.at("out/release.txt")).unwrap();
    fs::write(desk.at("last"), text.replace("number 7", "number 5")).unwrap();
    desk.refuses("owner", "last", "the last release does not open");
}

#[test]
fn a_wrong_key_signs_nothing() {
    let desk = Desk::new();
    desk.app(&desk.build(&format!("7 0.3.0 {COMMIT}"), 1));
    desk.key("bare", "");
    desk.refuses("bare", "first", "the file of the key has no passphrase");
    desk.refuses("bare.pub", "first", "KEY is not the private file of a key");
    desk.key("other", "a passphrase");
    desk.refuses(
        "other",
        "first",
        "the app would refuse this signature: UnknownKey",
    );
}

struct Agent(std::process::Child);

impl Drop for Agent {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

/// An agent that holds the key would sign without the passphrase.
#[test]
fn an_agent_does_not_replace_the_passphrase() {
    let desk = Desk::new();
    desk.app(&desk.build(&format!("7 0.3.0 {COMMIT}"), 1));
    let socket = desk.at("agent");
    let mut agent = Command::new("ssh-agent");
    agent
        .arg("-D")
        .arg("-a")
        .arg(&socket)
        .stdout(Stdio::piped());
    let mut agent = Agent(agent.spawn().unwrap());
    // It names its socket as soon as that is there.
    let mut line = String::new();
    BufReader::new(agent.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let added = Command::new("ssh-add")
        .arg(desk.at("owner"))
        .env("SSH_AUTH_SOCK", &socket)
        .env("SSH_ASKPASS", desk.at("answer"))
        .env("SSH_ASKPASS_REQUIRE", "force")
        .status();
    assert!(added.unwrap().success());
    let done = desk
        .command("owner", "first", "out")
        .env("TMPDIR", desk.at("tmp"))
        .env("SSH_ASKPASS", "false")
        .env("SSH_AUTH_SOCK", &socket)
        .output()
        .unwrap();
    assert!(!done.status.success());
    assert!(!desk.at("out").exists());
    assert!(fs::read_dir(desk.at("tmp")).unwrap().next().is_none());
}

#[test]
fn an_app_must_say_exactly_one_release() {
    let desk = Desk::new();
    let build = |about: &str| desk.build(about, 1);
    let one = build(&format!("7 0.3.0 {COMMIT}"));
    let texts = [
        String::new(),
        format!("{one}{one}"),
        format!("{one}{}", build(&format!("8 0.3.0 {COMMIT}"))),
        build("7 0.3.0"),
        build(&format!("07 0.3.0 {COMMIT}")),
        build(&format!("7 0.3.0 {COMMIT} more")),
        format!("lalia release build 7 0.3.0 {COMMIT}\nkeys 1\nend of release build\n"),
    ];
    for text in texts {
        desk.app(&text);
        desk.refuses("owner", "first", "the app does not say which release it is");
    }
}

#[test]
fn only_the_checked_archive_is_signed() {
    let desk = Desk::new();
    let why = "this is not the archive that the private pack checked";
    desk.app(&desk.build(&format!("7 0.3.0 {COMMIT}"), 1));
    let checked = fs::read_to_string(desk.at("checked.txt")).unwrap();

    // Another build of the same commit, as GitHub makes one, and the same archive for another commit.
    desk.app(&desk.build(&format!("8 0.3.0 {COMMIT}"), 1));
    let other = fs::read_to_string(desk.at("checked.txt")).unwrap();
    for wrong in [&checked, &other.replace("0123", "3210"), ""] {
        fs::write(desk.at("checked.txt"), wrong).unwrap();
        desk.refuses("owner", "first", why);
    }
    fs::remove_file(desk.at("checked.txt")).unwrap();
    desk.refuses("owner", "first", why);
    fs::write(desk.at("checked.txt"), other).unwrap();
    assert!(desk.sign("owner", "first", "out").status.success());
}
