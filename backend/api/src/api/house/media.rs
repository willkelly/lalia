//! Use the ordinary folder watches, stability checks and gradual lists.
//! Start each initial read once the preceding reads have finished or stopped.
use super::*;
use lalia_node::sync::files::Transfers;
use lalia_node::sync::folders::{ChosenBy, FirstLook, Look, OwnFolder, Reading};
use std::path::Path;
use tokio::time::{Duration, Instant};

pub(super) const INTERVAL: Duration = Duration::from_secs(600);

fn amount(bytes: u64) -> String {
    for (unit, scale) in [
        ("TB", 1_000_000_000_000),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
    ] {
        if bytes >= scale {
            return format!("{:.2} {unit}", bytes as f64 / scale as f64);
        }
    }
    format!("{bytes} bytes")
}

/// Only work since the last report contributes to the speed. A restart
/// begins at zero even if most files are already ready.
#[frb(ignore)]
#[derive(Default)]
pub(super) struct Meter {
    since: Option<Instant>,
    bytes: u64,
}

impl Meter {
    pub(super) fn due(&mut self, now: Instant, active: bool) -> bool {
        if active {
            now.duration_since(*self.since.get_or_insert(now)) >= INTERVAL
        } else {
            self.since.is_some()
        }
    }

    pub(super) fn report(
        &mut self,
        now: Instant,
        active: bool,
        read: u64,
        left: Option<u64>,
    ) -> String {
        let elapsed = now.duration_since(self.since.unwrap_or(now)).as_millis();
        let bytes = read.saturating_sub(self.bytes);
        self.bytes = read;
        self.since = active.then_some(now);
        let rate = (u128::from(bytes) * 1000).checked_div(elapsed);
        let speed = rate.map_or_else(
            || "unknown speed".to_owned(),
            |r| format!("{:.2} MB/s", r as f64 / 1_000_000.0),
        );
        let end = match (left, rate) {
            (Some(0), _) => "finished".to_owned(),
            (Some(n), Some(r)) if r > 0 => {
                let seconds = u128::from(n).div_ceil(r);
                match seconds {
                    0..60 => format!("about {seconds} s left"),
                    60..3600 => format!("about {} min left", seconds.div_ceil(60)),
                    _ => format!("about {} h left", seconds.div_ceil(3600)),
                }
            }
            _ => "finish unknown".to_owned(),
        };
        format!("{speed}; {end}")
    }
}

#[frb(ignore)]
#[derive(Default)]
pub(super) struct Channels {
    queue: u64,
    stalled: bool,
    meter: Meter,
}

impl Channels {
    pub(super) fn next_report(&self) -> Option<Instant> {
        self.meter.since.map(|at| at + INTERVAL)
    }

    /// No work on an ordinary file wake. A stalled queue gets one line
    /// and loses its deadline until a transfer or the queue changes.
    pub(super) fn due(&mut self, now: Instant, transfer: Transfers, force: bool) -> bool {
        let changed = self.queue != transfer.queue_change;
        self.queue = transfer.queue_change;
        if changed || self.meter.bytes != transfer.downloaded {
            self.stalled = false;
        }
        let active = transfer.pending && !self.stalled;
        let elapsed = self.meter.due(now, active);
        if elapsed && active && self.meter.bytes == transfer.downloaded {
            self.stalled = true;
        }
        force || elapsed || changed && !transfer.pending
    }

    pub(super) fn rate(&mut self, now: Instant, transfer: Transfers, left: Option<u64>) -> String {
        self.meter.report(
            now,
            transfer.pending && !self.stalled,
            transfer.downloaded,
            left,
        )
    }

    pub(super) async fn report(
        &mut self,
        node: &Node,
        out: &mut impl Write,
        force: bool,
    ) -> Result<(), String> {
        let now = Instant::now();
        let transfer = node.house_transfers();
        if !self.due(now, transfer, force) {
            return Ok(());
        }
        let p = node.house_progress().await.map_err(|e| e.to_string())?;
        let left = p.remaining.saturating_sub(transfer.partial);
        let estimate = (p.waiting == 0 || left > 0).then_some(left);
        let rate = self.rate(now, transfer, estimate);
        tell(
            out,
            &format!(
                "channel files kept: {} ({}); waiting: {} ({}); damaged, no source: {} ({}); skipped: {} bridge ({}), {} on mounts ({}), {} over limit, {} withdrawn, {} conflicting sizes",
                p.files,
                amount(p.bytes),
                p.waiting,
                amount(left),
                p.damaged.files,
                amount(p.damaged.bytes),
                p.bridge.files,
                amount(p.bridge.bytes),
                p.mounts.files,
                amount(p.mounts.bytes),
                p.full.files,
                p.withdrawn.files,
                p.conflicts.files,
            ),
        )?;
        if !force {
            tell(out, &format!("channel files: {rate}"))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Pending,
    Started,
    Skipped,
}

pub(super) struct Media {
    chat: AudienceId,
    shares: Vec<Share>,
}

struct Share {
    mount: config::Mount,
    stage: Stage,
    last: String,
    published: Option<BlobHash>,
    meter: Meter,
}

fn status(folder: &OwnFolder) -> String {
    let mut line: String = match folder.look {
        Look::Looking { .. } => "looking".into(),
        Look::Reading { .. } => "reading".into(),
        Look::Quiet => "ready".into(),
        Look::Away => "mount missing or empty".into(),
    };
    if folder.problem.is_some() {
        line = "cannot update the list; check the mount and folder limits".into();
    }
    if folder.silent {
        line.push_str("; watch failed");
    }
    if folder.unread != 0 {
        line.push_str(&format!("; {} unreadable", folder.unread));
    }
    line
}

impl Media {
    pub(super) async fn start(
        node: &Arc<Node>,
        chat: AudienceId,
        home: PathBuf,
        mounts: Vec<config::Mount>,
        out: &mut impl Write,
    ) -> Result<Self, String> {
        let downloads = home
            .join("downloads")
            .into_os_string()
            .into_string()
            .map_err(|_| "House: invalid profile path.")?;
        node.prepare_folders(downloads, ChosenBy::Operator)
            .await
            .map_err(|e| e.to_string())?;
        let own = node.own_folders().map_err(|e| e.to_string())?;
        for folder in own {
            let root = Path::new(&folder.share.root);
            if folder.share.chat != chat || !mounts.iter().any(|m| m.root == root) {
                let name = root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("folder");
                tell(
                    out,
                    &format!(
                        "{}: no longer in the settings; not read again, but people can still get its files. \
                     Remove its folder from the installation text too to end that.",
                        clean_name(name)
                    ),
                )?;
            }
        }
        let shares = mounts
            .into_iter()
            .map(|mount| Share {
                mount,
                stage: Stage::Pending,
                last: String::new(),
                published: None,
                meter: Meter::default(),
            })
            .collect();
        Ok(Self { chat, shares })
    }

    pub(super) fn next_report(&self) -> Option<Instant> {
        self.shares
            .iter()
            .filter_map(|s| s.meter.since)
            .min()
            .map(|at| at + INTERVAL)
    }

    pub(super) async fn report(
        &mut self,
        node: &Node,
        own: &[OwnFolder],
        out: &mut impl Write,
    ) -> Result<(), String> {
        for share in &mut self.shares {
            if share.stage != Stage::Started {
                continue;
            }
            let config::Mount { root, name } = &share.mount;
            let Some(folder) = own
                .iter()
                .find(|f| f.share.chat == self.chat && Path::new(&f.share.root) == root)
            else {
                share.meter = Meter::default();
                continue;
            };
            let active = matches!(folder.look, Look::Reading { .. } | Look::Looking { .. });
            let now = Instant::now();
            if !share.meter.due(now, active) {
                continue;
            }
            let Reading {
                files,
                ready,
                bytes,
                ready_bytes,
                read_bytes,
            } = node
                .folder_reading(&folder.share)
                .await
                .map_err(|e| e.to_string())?;
            let known = folder.problem.is_none()
                && !matches!(folder.look, Look::Looking { .. } | Look::Away);
            let left = known.then(|| bytes.saturating_sub(ready_bytes));
            let rate = share.meter.report(now, active, read_bytes, left);
            let counts = if known {
                format!(
                    "{ready}/{files} files, {} of {}",
                    amount(ready_bytes),
                    amount(bytes)
                )
            } else {
                format!("{} read; total unknown", amount(read_bytes))
            };
            tell(out, &format!("{name}: {counts}; {rate}"))?;
        }
        Ok(())
    }

    pub(super) async fn advance(
        &mut self,
        node: &Arc<Node>,
        out: &mut impl Write,
    ) -> Result<(), String> {
        let own = node.own_folders().map_err(|e| e.to_string())?;
        self.report(node, &own, out).await?;
        let mut ready = true;
        for share in &mut self.shares {
            if share.stage == Stage::Skipped {
                continue;
            }
            let config::Mount { root, name } = &share.mount;
            let saved = own
                .iter()
                .find(|f| f.share.chat == self.chat && Path::new(&f.share.root) == root);
            if share.stage == Stage::Started {
                let Some(folder) = saved else {
                    tell(out, &format!("{name}: missing saved share."))?;
                    share.stage = Stage::Skipped;
                    continue;
                };
                if let Some(list) = folder.published
                    && share.published != Some(list.hash)
                {
                    let seconds = list.elapsed.as_secs_f64();
                    let rate = if seconds > 0.0 {
                        list.read_bytes as f64 / seconds / 1_000_000.0
                    } else {
                        0.0
                    };
                    tell(
                        out,
                        &format!(
                            "{name}: published {}/{} files, {}/{} bytes, mean {rate:.2} MB/s",
                            list.ready, list.files, list.ready_bytes, list.bytes
                        ),
                    )?;
                    share.published = Some(list.hash);
                }
                let line = status(folder);
                if line != share.last {
                    tell(out, &format!("{name}: {line}"))?;
                    share.last = line;
                }
                ready &= matches!(folder.look, Look::Quiet | Look::Away);
                continue;
            }
            if !ready {
                break;
            }
            if let Some(folder) = saved {
                node.look_again((self.chat, folder.share.share.clone()));
            } else {
                match node.first_look() {
                    None => {
                        if !node.choose_folder(self.chat, root.clone()) {
                            return Err("House: another folder is being chosen.".into());
                        }
                        return tell(out, &format!("{name}: checking"));
                    }
                    Some(FirstLook::Looking { .. }) => return Ok(()),
                    Some(FirstLook::Refused(why)) => {
                        tell(out, &format!("{name}: {why}"))?;
                        share.stage = Stage::Skipped;
                        node.cancel_choice().await.map_err(|e| e.to_string())?;
                        continue;
                    }
                    Some(FirstLook::Reviewed(review)) => {
                        tell(
                            out,
                            &format!(
                                "{name}: {} files; {} unreadable; {} disks skipped; libraries or apps skipped: {}",
                                review.files,
                                review.unread,
                                review.left_out.disks,
                                review.left_out.libraries
                            ),
                        )?;
                    }
                }
                let answer = node
                    .share_folder(name.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                if !matches!(answer, CommandOutcome::Done { .. }) {
                    tell(out, &format!("{name}: cannot share in General."))?;
                    share.stage = Stage::Skipped;
                    node.cancel_choice().await.map_err(|e| e.to_string())?;
                    continue;
                }
            }
            share.stage = Stage::Started;
            share.meter.due(Instant::now(), true);
            break;
        }
        Ok(())
    }
}
