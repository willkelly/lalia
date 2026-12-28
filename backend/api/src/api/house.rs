//! An ordinary member with a dedicated profile (doc/design/house.md).
use super::*;
use config::Config;
use lalia_node::service_client::{AskError, SAYS_REMOVED, ServiceClient};
use std::io::Write;
use tokio::signal::unix::{Signal, SignalKind, signal};

mod config;
mod media;
mod offline;
mod report_timer;

pub use offline::{list_house, save_house};

#[cfg(feature = "test-support")]
mod observe;
#[cfg(not(feature = "test-support"))]
mod observe {
    pub(super) fn before_close(_: &mut impl std::io::Write) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod shares;

const REMOVED: &str = "House: removed from the network.";
const REFUSED: &str = "House: the service reports removal.";

fn tell(out: &mut impl Write, line: &str) -> Result<(), String> {
    writeln!(out, "House: {line}")
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())
}

fn ordinary(rt: &SessionRuntime, directory: &Directory) -> Result<(), String> {
    let roster = directory.roster();
    if !roster.is_device_active(directory.local) || !roster.is_member_active(rt.member_id) {
        return Err(REMOVED.into());
    }
    if roster.device_owner(directory.local) != Some(rt.member_id) || roster.is_admin(rt.member_id) {
        return Err("House needs an ordinary member.".into());
    }
    Ok(())
}

fn inspect(dir: &str, path: &str) -> Result<(Config, Profile, PathBuf), String> {
    let config = Config::read(path)?;
    config.check_mounts()?;
    const ACCESS: &str = "House: check read and write access to the data folder.";
    std::fs::read_dir(dir).map_err(|_| ACCESS)?;
    // Test the same creation and deletion rights that saving the keys needs.
    tempfile::NamedTempFile::new_in(dir)
        .and_then(|file| file.close())
        .map_err(|_| ACCESS)?;
    let home = PathBuf::from(dir).join("house");
    match home.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {
            std::fs::read_dir(&home).map_err(|_| ACCESS)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err(ACCESS.into()),
    }
    let profile = Profile::inspect_house(home.clone()).map_err(|error| {
        if matches!(error, ApiError::Unreadable(_)) {
            ACCESS.into()
        } else {
            error.to_string()
        }
    })?;
    if profile.is_lost() {
        return Err("House: lost database; remove this member and prepare a fresh profile.".into());
    }
    Ok((config, profile, home))
}

struct Stop {
    term: Signal,
    interrupt: Signal,
}

impl Stop {
    async fn listen() -> std::io::Result<Self> {
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn received(&mut self) {
        tokio::select! {
            _ = self.term.recv() => (),
            _ = self.interrupt.recv() => (),
        }
    }
}

/// Restarting can recover from a failed node. It cannot repair a mount,
/// change the config or restore membership.
enum End {
    Wait(String),
    Fault(String),
}

impl From<String> for End {
    fn from(reason: String) -> Self {
        Self::Fault(reason)
    }
}

#[frb(ignore)]
pub fn run_house(dir: &str, path: &str, out: &mut impl Write) -> Result<(), String> {
    let mut stop = runtime()
        .block_on(Stop::listen())
        .map_err(|e| e.to_string())?;
    match run(dir, path, out, &mut stop) {
        Ok(()) => (),
        Err(End::Fault(reason)) => return Err(reason),
        Err(End::Wait(reason)) => {
            // Release the writer and all sockets before announcing the stop.
            writeln!(out, "{reason}")
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            runtime().block_on(stop.received());
        }
    }
    tell(out, "stopped cleanly")
}

fn run(dir: &str, path: &str, out: &mut impl Write, stop: &mut Stop) -> Result<(), End> {
    let (config, mut profile, home) = inspect(dir, path).map_err(End::Wait)?;
    let check = |e: ApiError| End::Wait(e.to_string());
    let prepared = profile.is_prepared();
    let joined = profile.joined_house();
    let line = profile
        .house_line(config.network, config.signer)
        .map_err(check)?;
    let approve = || {
        End::Wait(format!(
            "House: waiting for approval. Give this line to founder.mjs --house, then restart:\n{line}"
        ))
    };
    if !prepared {
        return Err(approve());
    }
    let roster = if joined {
        None
    } else {
        let request = profile.asks(config.network).map_err(check)?;
        let answer = runtime().block_on(async {
            tokio::select! {
                _ = stop.received() => None,
                reply = config.service.post("read", &request) => Some(reply),
            }
        });
        let Some(answer) = answer else { return Ok(()) };
        let reply = answer.map_err(|_| {
            End::Wait(format!(
                "House: no answer about approval. Restart to check again. The request is unchanged:\n{line}"
            ))
        })?;
        match reply.refused.as_deref() {
            Some("device_removed" | "person_removed") => return Err(End::Wait(REFUSED.into())),
            Some("device_unknown") => return Err(approve()),
            Some(_) => return Err(End::Wait("House: the service refused admission.".into())),
            None => {}
        }
        Some(
            reply
                .roster
                .ok_or_else(|| End::Wait("House: no roster.".into()))?,
        )
    };
    let keep = profile.house_limit(config.keep);
    let id = profile
        .start_house(roster, config.reach, keep.is_some())
        .map_err(|error| match error {
            profile::OpenError::Port(_) => {
                End::Fault("House: cannot bind the configured UDP port.".into())
            }
            profile::OpenError::Profile(error) => check(error),
        })?
        .session_id;
    let result = runtime().block_on(async {
        let rt = get_session(id)?;
        let node = &rt.node;
        let mut ended = node.watch_ended();
        let reason = || node.ended().map(|e| e.to_string());
        if let Some(why) = reason() {
            return Err(End::Fault(why));
        }
        tokio::select! {
            biased;
            _ = ended.changed() => Err(End::Fault(reason().unwrap_or_else(|| "House: node closed.".into()))),
            _ = stop.received() => Ok(()),
            // A read in serve can itself be what ended the node.
            result = serve(&rt, config.service, joined, home, config.mounts, keep, out) => {
                if let Some(why) = reason() {
                    return Err(End::Fault(why));
                }
                result
            },
        }
    });
    if matches!(&result, Err(End::Wait(why)) if why == REMOVED) {
        observe::before_close(out)?;
    }
    close_session(id)?;
    result
}

async fn serve(
    rt: &SessionRuntime,
    service: ServiceClient,
    reopened: bool,
    home: PathBuf,
    mounts: Vec<config::Mount>,
    keep: Option<u64>,
    out: &mut impl Write,
) -> Result<(), End> {
    let node = &rt.node;
    ordinary(rt, &node.directory().map_err(|e| e.to_string())?).map_err(End::Wait)?;
    if reopened {
        match node.ask_service(&service, Ask::Read).await {
            Ok(None) => {}
            Ok(Some(word)) if matches!(word.as_str(), "device_removed" | "person_removed") => {
                return Err(End::Wait(REFUSED.into()));
            }
            Err(AskError::Here(e)) => return Err(End::Fault(ApiError::from(e).to_string())),
            Ok(Some(_)) | Err(AskError::Unanswered(_)) => {
                tell(
                    out,
                    "no roster from the service; using the saved roster and peers",
                )?;
            }
        }
    }
    let mut progress = node.watch_progress().map_err(|e| e.to_string())?;
    let (send, mut news) = tokio::sync::watch::channel(News::Roster);
    let service = node
        .clone()
        .watch_service(Some(service), move |event| {
            send.send_replace(event);
        })
        .map_err(|e| e.to_string())?;
    let mut service = Box::pin(service);
    ordinary(rt, &node.directory().map_err(|e| e.to_string())?).map_err(End::Wait)?;
    tell(out, if reopened { "reopened" } else { "joined" })?;
    if let Some(limit) = keep {
        let disk = node
            .house_inventory()
            .await
            .map_err(|e| format!("House: cannot check stored files: {e}"))?;
        tell(
            out,
            &format!(
                "on disk: complete files: {} ({} bytes), partial files: {} ({} bytes), folder lists: {} ({} bytes), damaged: {}",
                disk.complete.files,
                disk.complete.bytes,
                disk.partial.files,
                disk.partial.bytes,
                disk.lists.files,
                disk.lists.bytes,
                disk.damaged
            ),
        )?;
        tell(out, &format!("channel file limit: {limit} bytes"))?;
    }
    let chat = lalia_node::service::general(rt.network_id);
    let mut media = media::Media::start(node, chat, home, mounts, out)
        .await
        .map_err(End::Wait)?;
    let mut files = node.watch_files();
    let mut channels = media::Channels::default();
    let limit = keep.unwrap_or_default();
    let (start, mut ready) = tokio::sync::oneshot::channel();
    let mut starting = keep.is_some();
    let mut downloads = Box::pin(node.keep_house(limit, || {
        start.send(()).expect("same loop receives readiness");
    }));
    let mut paused = false;
    let mut last = None;
    let mut check_channels = true;
    let mut check_files = true;
    loop {
        if check_channels {
            progress.borrow_and_update();
            news.borrow_and_update();
            let (directory, online, caught, total) =
                node.channel_progress().map_err(|e| e.to_string())?;
            ordinary(rt, &directory).map_err(End::Wait)?;
            if node.written_elsewhere().map_err(|e| e.to_string())? {
                return Err(End::Wait("House: another writer used this profile.".into()));
            }
            // A live post can briefly make the channel fall behind. Only
            // start counting afresh on disconnection or a roster change.
            let version = directory.roster().version();
            if last.is_none_or(|(v, n)| version != v || caught > n || !online && caught < n) {
                tell(
                    out,
                    &format!("active; channels caught up with a peer: {caught}/{total}"),
                )?;
                last = Some((version, caught));
            }
        }
        if check_files {
            files.borrow_and_update();
            media.advance(node, out).await?;
            if limit > 0 && !starting {
                let problem = node.house_pause();
                let transition = problem.is_some() != paused;
                if transition {
                    tell(out, problem.as_deref().unwrap_or("space available again"))?;
                    paused = problem.is_some();
                }
                channels.report(node, out, transition).await?;
            }
        }
        check_files = false;
        check_channels = false;
        let next = media
            .next_report()
            .into_iter()
            .chain(channels.next_report())
            .min();
        tokio::select! {
            _ = report_timer::due(next) => {
                if channels.next_report().is_some() {
                    channels.report(node, out, false).await?;
                }
                let own = node.own_folders().map_err(|e| e.to_string())?;
                media.report(node, &own, out).await?;
            }
            result = &mut downloads, if keep.is_some() => return result.map_err(|e| End::Fault(format!("House: cannot keep channel files: {e}"))),
            result = &mut ready, if starting => {
                result.map_err(|e| e.to_string())?;
                starting = false;
                channels.report(node, out, true).await?;
            }
            _ = &mut service => {
                return Err(match &*news.borrow() {
                    News::End(why) if why == SAYS_REMOVED => End::Wait(REFUSED.into()),
                    News::End(why) => End::Fault(why.clone()),
                    News::Roster => End::Fault("House: service watch ended.".into()),
                });
            }
            changed = news.changed() => {
                changed.map_err(|e| e.to_string())?;
                check_channels = true;
            }
            changed = progress.changed() => {
                changed.map_err(|e| e.to_string())?;
                check_channels = true;
            }
            changed = files.changed() => {
                changed.map_err(|e| e.to_string())?;
                check_files = true;
            }
        }
    }
}
