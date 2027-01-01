//! For cloudflare/publish.mjs. Only checked names, sizes and hashes leave
//! this program. The signed object itself is published byte for byte.
use lalia_release::{Keys, open};
use std::io::{self, Read};

fn main() -> Result<(), String> {
    let path = std::env::args_os().nth(1).ok_or("expected a key list")?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let keys = Keys::read(&text).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    io::stdin()
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let release = open(&bytes, &keys).map_err(|why| format!("invalid release: {why:?}"))?;
    if release.keys != keys.generation || release.list != keys.sha256() {
        return Err("the release was made for a different key list".into());
    }
    println!("{}", release.version);
    for file in release.files.values() {
        println!("{} {}", file.size, hex::encode(file.sha256));
    }
    Ok(())
}
