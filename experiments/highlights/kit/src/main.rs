//! Linux author tools. Only the pinned worker executes package bytes.
mod calendar;
#[path = "../../../../backend/api/src/api/packages/dialog/runner/dated.rs"]
mod dated;
mod directory;
mod exercise;

use anyhow::{Context, Result, bail, ensure};
use lalia_highlight_desktop::{Installed, Running};
use lalia_release::package::{self, Interface};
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pane {
    name: String,
    interface: String,
    pane: String,
    format: u32,
    #[serde(default)]
    clean_list: bool,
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
    fn interface(&self) -> Interface {
        Interface::Named {
            clean_list: self.clean_list,
        }
    }

    fn check(&self) -> Result<()> {
        let pane = self;
        ensure!(package::valid_name(&pane.name), "invalid package name");
        ensure!(
            pane.interface == "lalia:panes/named" && pane.pane == "home" && pane.format == 1,
            "expected a named format 1 pane called home"
        );
        let kinds = &pane.operations;
        if pane.clean_list {
            let mut schema: Vec<_> = kinds
                .iter()
                .map(|op| (op.kind, op.value, op.target))
                .collect();
            schema.sort_by_key(|op| op.0);
            ensure!(
                schema
                    == [
                        (1, Value::Text, None),
                        (2, Value::Check, Some(1)),
                        (3, Value::Empty, Some(1)),
                        (4, Value::Text, Some(1)),
                    ],
                "clean_list requires Add, Set, Remove and Edit with their list meanings"
            );
        }
        ensure!(
            (1..=64).contains(&kinds.len()),
            "declare 1 to 64 operations"
        );
        for (i, op) in kinds.iter().enumerate() {
            ensure!(
                op.kind != 0
                    && op.kind != u32::MAX
                    && !kinds[..i].iter().any(|k| k.kind == op.kind),
                "reserved or duplicate kind {}",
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
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Project {
    List(Pane),
    Directory(directory::Manifest),
    Calendar(calendar::Manifest),
}

impl Project {
    fn read() -> Result<Self> {
        let project: Self = serde_json::from_slice(&read(Path::new("pane.json"), 65536)?)?;
        match &project {
            Self::List(pane) => pane.check()?,
            Self::Calendar(pane) => pane.check()?,
            Self::Directory(pane) => {
                pane.request()?;
            }
        }
        Ok(project)
    }

    fn name(&self) -> &str {
        match self {
            Self::List(pane) => &pane.name,
            Self::Directory(pane) => &pane.name,
            Self::Calendar(pane) => &pane.name,
        }
    }

    fn interface(&self) -> Result<Interface> {
        match self {
            Self::List(pane) => Ok(pane.interface()),
            Self::Directory(pane) => Ok(Interface::Directory(pane.request()?)),
            Self::Calendar(pane) => Ok(Interface::Dated { save: pane.save }),
        }
    }
}

enum Example {
    List,
    Directory,
    Calendar,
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
        "guest/src/dated.rs",
        "guest/src/directory.rs",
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
        Example::Directory => example!("directory", "\"directory\""),
        Example::Calendar => example!("calendar", "\"dates\""),
        Example::List => {
            copy!("model.json", "src/lib.rs", "src/tests.rs");
            include_str!("../template/pane.json").replace("\"picnic\"", &format!("\"{name}\""))
        }
    };
    fs::write(project.join("pane.json"), manifest)?;
    fs::write(project.join(".gitignore"), "/target/\n/*.lalia\n")?;
    println!("Created {name}. In that directory: lalia-kit build --key ../publisher");
    Ok(())
}

fn component(project: &Project) -> Result<Vec<u8>> {
    let build = tempfile::tempdir()?;
    let status = Command::new("cargo")
        .args([
            "rustc",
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
    let (name, source) = match project {
        Project::List(_) => ("reducing", include_str!("../../reducing.wit")),
        Project::Directory(_) | Project::Calendar(_) => {
            ("drawing", include_str!("../../drawing.wit"))
        }
    };
    let package = wit.push_str(format!("{name}.wit"), source)?;
    let world = wit.select_world(&[package], Some(name))?;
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
    let mut guest = image.reducing(bytes).map_err(anyhow::Error::msg)?;
    let result = run(&mut guest);
    guest.shutdown().context("stopping worker")?;
    result
}

fn verify<'a>(bytes: &'a [u8], project: &Project) -> Result<package::Package<'a>> {
    let package = project
        .interface()?
        .open(bytes)
        .map_err(|why| anyhow::anyhow!("invalid package: {why:?}"))?;
    ensure!(
        package.name == project.name(),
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
    let project = Project::read()?;
    let key = key.canonicalize().context("publisher key")?;
    ensure!(
        !key.starts_with(std::env::current_dir()?),
        "keep the signing key outside the project"
    );
    let bytes = component(&project)?;
    match &project {
        Project::List(pane) => worker(&bytes, |guest| exercise::empty(guest, pane))?,
        Project::Directory(_) => directory::check(&bytes, None)?,
        Project::Calendar(_) => {
            calendar::check(&bytes, false)?;
        }
    }
    let mut public = key.as_os_str().to_owned();
    public.push(".pub");
    let line = String::from_utf8(read(Path::new(&public), 8192)?)?;
    let fields: Vec<_> = line.split_whitespace().take(2).collect();
    let header = project
        .interface()?
        .header(&fields.join(" "), project.name(), &bytes)
        .map_err(|why| anyhow::anyhow!("invalid publisher or component: {why:?}"))?;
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
    out.persist(format!("{}.lalia", project.name()))?;
    File::open(".")?.sync_all()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, name] if cmd == "new" => new(name, Example::List),
        [cmd, name, flag] if cmd == "new" && flag == "--directory" => new(name, Example::Directory),
        [cmd, name, flag] if cmd == "new" && flag == "--calendar" => new(name, Example::Calendar),
        [cmd, flag, key] if cmd == "build" && flag == "--key" => build(Path::new(key)),
        [cmd, path] if cmd == "test" => {
            let project = Project::read()?;
            let file = read(Path::new(path), package::MAX_LEN)?;
            let package = verify(&file, &project)?;
            match project {
                Project::List(pane) => exercise::test(package, &pane, Path::new(path)),
                Project::Calendar(pane) => {
                    let rules = calendar::check(package.component, true)?;
                    if pane.save {
                        exercise::peers::test_calendar(&package, &rules)?;
                    }
                    Ok(())
                }
                Project::Directory(pane) => {
                    directory::check(package.component, Some(pane.request()?))
                }
            }
        }
        [cmd, path, case] if cmd == "replay" => {
            let pane = Project::read()?;
            ensure!(
                matches!(pane, Project::List(_)),
                "only shared panes reduce histories"
            );
            let file = read(Path::new(path), package::MAX_LEN)?;
            let package = verify(&file, &pane)?;
            exercise::replay(&package, Path::new(case))
        }
        _ => bail!(
            "lalia-kit new NAME [--directory|--calendar] | build --key PATH | test FILE.lalia | replay FILE.lalia CASE.json"
        ),
    }
}
