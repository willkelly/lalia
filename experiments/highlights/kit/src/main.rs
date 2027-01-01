//! Linux author tools. Only the pinned worker executes package bytes.
mod calendar;
mod command;
#[path = "../../../../backend/api/src/api/packages/dialog/runner/command.rs"]
mod command_wire;
#[path = "../../../../backend/api/src/api/extensions/drawing/dated.rs"]
mod dated;
mod directory;
mod exercise;
#[path = "../../../../backend/api/src/api/extensions/drawing/wire.rs"]
mod wire;

// Give the installed command reader its usual path to the shared drawing reader.
mod api {
    pub(crate) mod extensions {
        pub(crate) mod drawing {
            pub(crate) use crate::wire;
        }
    }
}

use anyhow::{Context, Result, bail, ensure};
use lalia_highlight_desktop::{Installed, Running};
use lalia_release::package::{self, Request};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Value {
    Text,
    Check,
    Empty,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    kind: u32,
    value: Value,
    target: Option<u32>,
    /// Test model only. Includes the original itself.
    retained: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pane {
    name: String,
    declarations: String,
    rights: String,
    #[serde(default)]
    operations: Vec<Operation>,
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "expected a file: {}",
        path.display()
    );
    let mut bytes = Vec::new();
    file.take(u64::try_from(limit)? + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "{} is too large", path.display());
    Ok(bytes)
}

impl Pane {
    fn request(&self) -> Result<Request> {
        Ok(Request::parse(&self.declarations, &self.rights)?)
    }

    fn read() -> Result<Self> {
        let pane: Self = serde_json::from_slice(&read(Path::new("pane.json"), 65536)?)?;
        ensure!(package::valid_name(&pane.name), "invalid package name");
        let request = pane.request()?;
        let kinds = &pane.operations;
        if request.answer {
            command::validate(&request)?;
            ensure!(kinds.is_empty(), "commands have no record operations");
            return Ok(pane);
        }
        ensure!(
            request.pane.as_deref() == Some("home"),
            "expected pane:home"
        );
        if !kinds.is_empty() {
            ensure!(
                request.rights.read_own && request.formats.len() == 1,
                "example operations need one readable format"
            );
        }
        ensure!(kinds.len() <= 64, "too many example operations");
        for (i, op) in kinds.iter().enumerate() {
            ensure!(
                op.retained
                    .is_none_or(|n| op.target.is_none() && (1..255).contains(&n)),
                "retained must be 1–254 on an original kind"
            );
            ensure!(
                request.formats.values().any(|set| set.contains(&op.kind))
                    && !kinds[..i].iter().any(|k| k.kind == op.kind),
                "undeclared or duplicate kind {}",
                op.kind
            );
            if let Some(target) = op.target {
                ensure!(
                    kinds.iter().any(|k| k.kind == target && k.target.is_none()),
                    "kind {} must point to an original",
                    op.kind
                );
            }
        }
        Ok(pane)
    }

    fn example(&self) -> Result<Example> {
        let r = self.request()?.rights;
        if r.argument {
            Ok(Example::Command)
        } else if r.local_date {
            Ok(Example::Calendar)
        } else if r.people || r.channels {
            Ok(Example::Directory)
        } else {
            ensure!(
                !self.operations.is_empty(),
                "supply operations for model tests"
            );
            Ok(Example::Records)
        }
    }
}

enum Example {
    Records,
    Directory,
    Calendar,
    Command,
}

fn new(name: &str, example: Example) -> Result<()> {
    ensure!(
        package::valid_name(name),
        "use 1–32 lowercase letters, digits or hyphens, starting with a letter"
    );
    let project = Path::new(name);
    fs::create_dir(project)?;
    macro_rules! copy {
        ($($path:literal),+) => {$({
            let path = project.join($path);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, include_bytes!(concat!("../template/", $path)))?;
        })+};
    }
    copy!(
        "Cargo.toml",
        "Cargo.lock",
        "guest/Cargo.toml",
        "guest/src/lib.rs",
        "guest/src/wire.rs",
        "guest/tests/wire.rs",
        "src/abi.rs"
    );
    macro_rules! example {
        ($folder:literal, $original:literal) => {{
            fs::write(
                project.join("src/lib.rs"),
                include_bytes!(concat!("../", $folder, "/lib.rs")),
            )?;
            fs::write(
                project.join("src/tests.rs"),
                include_bytes!(concat!("../", $folder, "/tests.rs")),
            )?;
            include_str!(concat!("../", $folder, "/pane.json"))
                .replace($original, &format!("\"{name}\""))
        }};
    }
    let manifest = match example {
        Example::Command => {
            fs::write(
                project.join("src/dice.rs"),
                include_bytes!("../dice/dice.rs"),
            )?;
            fs::write(
                project.join("cases.json"),
                include_bytes!("../dice/cases.json"),
            )?;
            example!("dice", "\"dice\"")
        }
        Example::Directory => example!("directory", "\"directory\""),
        Example::Calendar => {
            fs::write(
                project.join("src/value.rs"),
                include_bytes!("../../../../backend/proto/src/wire/value.rs"),
            )?;
            example!("calendar", "\"dates\"")
        }
        Example::Records => {
            copy!("model.json", "src/lib.rs", "src/tests.rs");
            include_str!("../template/pane.json").replace("\"picnic\"", &format!("\"{name}\""))
        }
    };
    fs::write(project.join("pane.json"), manifest)?;
    fs::write(project.join(".gitignore"), "/target/\n/*.lalia\n")?;
    println!("Created {name}. In that directory: lalia-kit build --key ../publisher");
    Ok(())
}

fn component() -> Result<Vec<u8>> {
    let build = tempfile::tempdir()?;
    let status = Command::new("cargo")
        .args([
            "rustc",
            "--offline",
            "--locked",
            "--release",
            "--lib",
            "--target",
            "wasm32-unknown-unknown",
            "--target-dir",
        ])
        .arg(build.path())
        .args(["--", "-C", "link-arg=--max-memory=8388608"])
        .status()?;
    ensure!(status.success(), "guest build failed: {status}");
    let mut module = read(
        &build
            .path()
            .join("wasm32-unknown-unknown/release/pane.wasm"),
        1 << 20,
    )?;
    let mut wit = wit_parser::Resolve::default();
    let package = wit.push_str("reducing.wit", include_str!("../../reducing.wit"))?;
    let world = wit.select_world(&[package], Some("reducing"))?;
    embed_component_metadata(&mut module, &wit, world, StringEncoding::UTF8, false)?;
    let bytes = ComponentEncoder::default()
        .module(&module)?
        .validate(true)
        .encode()?;
    ensure!(bytes.len() <= 1 << 20, "component exceeds 1 MiB");
    Ok(bytes)
}

fn worker<T>(bytes: &[u8], run: impl FnOnce(&mut Running) -> Result<T>) -> Result<T> {
    let image = Installed::prepare().map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    let mut guest = image.start(bytes).map_err(anyhow::Error::msg)?;
    let result = run(&mut guest);
    guest.shutdown().context("stopping worker")?;
    result
}

fn verify<'a>(bytes: &'a [u8], project: &Pane) -> Result<package::Package<'a>> {
    let package = package::inspect(bytes)?;
    ensure!(
        package.name == project.name && package.request == project.request()?,
        "file is for a different project"
    );
    println!(
        "{}: {} bytes, publisher {}, SHA-256 {}",
        package.name,
        bytes.len(),
        package.publisher,
        hex::encode(package.pin)
    );
    Ok(package)
}

fn build(key: &Path) -> Result<()> {
    let project = Pane::read()?;
    let key = key.canonicalize().context("publisher key")?;
    ensure!(
        !key.starts_with(std::env::current_dir()?),
        "keep the signing key outside the project"
    );
    let bytes = component()?;
    match project.example()? {
        Example::Command => worker(&bytes, command::probe)?,
        Example::Records => worker(&bytes, |guest| exercise::empty(guest, &project))?,
        Example::Directory => directory::check(&bytes, None)?,
        Example::Calendar => {
            calendar::check(&bytes, false)?;
        }
    }
    let mut public = key.as_os_str().to_owned();
    public.push(".pub");
    let line = String::from_utf8(read(Path::new(&public), 8192)?)?;
    let fields: Vec<_> = line.split_whitespace().take(2).collect();
    let header = package::signed_header(
        &fields.join(" "),
        &project.name,
        &project.declarations,
        &project.rights,
        &bytes,
    )?;
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("header");
    fs::write(&path, &header)?;
    let status = Command::new("ssh-keygen")
        .args(["-Y", "sign", "-n", "lalia-extension", "-f"])
        .arg(key)
        .arg(&path)
        .status()?;
    ensure!(status.success(), "signing failed: {status}");
    let mut file = header.into_bytes();
    file.extend(read(&path.with_extension("sig"), 8192)?);
    file.extend(bytes);
    verify(&file, &project)?;
    let mut out = tempfile::NamedTempFile::new_in(".")?;
    out.write_all(&file)?;
    out.as_file().sync_all()?;
    out.persist(format!("{}.lalia", project.name))?;
    File::open(".")?.sync_all()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, name] if cmd == "new" => new(name, Example::Records),
        [cmd, name, flag] if cmd == "new" && flag == "--directory" => new(name, Example::Directory),
        [cmd, name, flag] if cmd == "new" && flag == "--calendar" => new(name, Example::Calendar),
        [cmd, name, flag] if cmd == "new" && flag == "--dice" => new(name, Example::Command),
        [cmd, flag, key] if cmd == "build" && flag == "--key" => build(Path::new(key)),
        [cmd, path] if cmd == "test" => {
            let project = Pane::read()?;
            let file = read(Path::new(path), package::MAX_LEN)?;
            let package = verify(&file, &project)?;
            match project.example()? {
                Example::Command => command::test(&package),
                Example::Records => exercise::test(package, &project, Path::new(path)),
                Example::Calendar => {
                    let rules = calendar::check(package.component, true)?;
                    if package.request.rights.save {
                        exercise::peers::test_calendar(&package, &rules)?;
                    }
                    Ok(())
                }
                Example::Directory => {
                    directory::check(package.component, Some(package.request.rights))
                }
            }
        }
        [cmd, path, case] if cmd == "replay" => {
            let pane = Pane::read()?;
            ensure!(
                matches!(pane.example()?, Example::Records),
                "only shared panes reduce histories"
            );
            let file = read(Path::new(path), package::MAX_LEN)?;
            let package = verify(&file, &pane)?;
            exercise::replay(&package, Path::new(case))
        }
        _ => bail!(
            "lalia-kit new NAME [--directory|--calendar|--dice] | build --key PATH | test FILE.lalia | replay FILE.lalia CASE.json"
        ),
    }
}
