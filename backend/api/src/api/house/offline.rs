//! Local commands only. Inspecting the config does not start the client.
use super::*;
use lalia_node::sync::profile::{CopyState, Member, Writer};
use std::path::Path;

fn stopped(dir: &str, path: &str) -> Result<(Member, Writer, Vec<PathBuf>), String> {
    let home = Path::new(dir).join("house");
    if !home.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("House: missing profile.".into());
    }
    let config = Config::read(path)?;
    let profile = Profile::inspect_house(home).map_err(|e| e.to_string())?;
    let (member, writer) = profile
        .stopped_house(config.network, config.signer)
        .map_err(|e| e.to_string())?;
    Ok((
        member,
        writer,
        config.mounts.into_iter().map(|m| m.root).collect(),
    ))
}

fn date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map_or_else(|| format!("{ms} ms since epoch"), |d| d.to_rfc3339())
}

#[frb(ignore)]
pub fn list_house(dir: &str, path: &str, out: &mut impl Write) -> Result<(), String> {
    let (member, writer, _) = stopped(dir, path)?;
    member
        .list_house(&writer, |row| {
            let status = if row.withdrawn { "withdrawn" } else { "live" };
            let copy = match row.copy {
                CopyState::Kept(ms) => format!("kept {}", date(ms)),
                CopyState::Damaged(ms) => format!("damaged; kept {}", date(ms)),
                CopyState::Bridge => "external: bridge".into(),
                CopyState::Mount(path) => format!("external: {path:?}"),
                CopyState::Missing => "no copy".into(),
            };
            writeln!(
                out,
                "{}\t{}\t{:?}\t{:?}\t{}\t{status}\t{copy}",
                hex::encode(row.hash.as_bytes()),
                row.size,
                row.name,
                row.channel,
                hex::encode(row.chat.as_bytes())
            )
        })
        .map_err(|e| format!("House: {e}"))?;
    out.flush().map_err(|e| e.to_string())
}

#[frb(ignore)]
pub fn save_house(dir: &str, path: &str, hash: &str, folder: &str) -> Result<String, String> {
    let hash = BlobHash::from_bytes(parse_hex32("hash", hash)?);
    let (member, writer, mounts) = stopped(dir, path)?;
    runtime()
        .block_on(member.save_house(&writer, hash, Path::new(folder), &mounts))
        .map_err(|e| format!("House: {e:#}"))
}
