use lalia_api::api::packages::{Library, Review, read_file};
use lalia_release::package::{Package, header, open};
use std::io::Write;
use std::path::Path;
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "\
highlights header PUBLIC_KEY NAME COMPONENT HEADER
ssh-keygen -Y sign -n lalia-extension -f PRIVATE_KEY HEADER
highlights pack HEADER HEADER.sig COMPONENT BUNDLE
highlights inspect BUNDLE
highlights install DIR BUNDLE PIN
highlights update DIR BUNDLE OLD_PIN PIN
highlights list DIR
highlights remove DIR NAME PIN

Disposable directories only. Set LALIA_HIGHLIGHT_WORKER to the absolute
path of the trusted trial worker. Only the supplied friends.wat can run.";

fn create(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

fn show(package: Package<'_>) {
    println!("name {}", package.name);
    println!("publisher {}", package.publisher);
    println!("component bytes {}", package.component.len());
    println!(
        "shown-text mark: read new eligible text and mention/reply facts; suggest a local mark"
    );
    println!("bundle sha256 {}", hex::encode(package.pin));
}

fn pin(text: &str) -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(text, &mut bytes)?;
    Ok(bytes)
}

pub fn run(args: &[String]) -> Result<()> {
    let Some((command, args)) = args.split_first() else {
        return Err(HELP.into());
    };
    match (command.as_str(), args) {
        ("header", [public, name, component, out]) => {
            let key = read_file(public.as_ref(), 8192)?;
            let line = std::str::from_utf8(&key)?.trim_end();
            let mut parts = line.splitn(3, ' ');
            let publisher = format!(
                "{} {}",
                parts.next().ok_or(HELP)?,
                parts.next().ok_or(HELP)?
            );
            let body = read_file(component.as_ref(), 1 << 20)?;
            let text =
                header(&publisher, name, &body).map_err(|e| format!("invalid header: {e:?}"))?;
            create(out.as_ref(), text.as_bytes())?;
        }
        ("pack", [text, sig, component, out]) => {
            let mut bytes = read_file(text.as_ref(), 8192)?;
            bytes.extend(read_file(sig.as_ref(), 8192 - bytes.len())?);
            bytes.extend(read_file(component.as_ref(), 1 << 20)?);
            let package = open(&bytes).map_err(|e| format!("invalid package: {e:?}"))?;
            create(out.as_ref(), &bytes)?;
            show(package);
        }
        ("inspect", [path]) => show(Review::read(path.as_ref())?.details()),
        ("install", [dir, path, digest]) | ("update", [dir, path, _, digest]) => {
            let old = if command == "update" {
                Some(pin(&args[2])?)
            } else {
                None
            };
            let review = Review::read(path.as_ref())?;
            let worker = std::env::var_os("LALIA_HIGHLIGHT_WORKER").ok_or(HELP)?;
            if !Path::new(&worker).is_absolute() {
                return Err(HELP.into());
            }
            Library::open(dir.as_ref())?.install(review, pin(digest)?, old, worker.as_ref())?;
            println!("installed, off");
        }
        ("list", [dir]) => {
            for item in Library::open(dir.as_ref())?.list()? {
                show(item?.details());
            }
        }
        ("remove", [dir, name, digest]) => {
            Library::open(dir.as_ref())?.remove(name, pin(digest)?)?
        }
        ("--help", []) => println!("{HELP}"),
        _ => return Err(HELP.into()),
    }
    Ok(())
}
