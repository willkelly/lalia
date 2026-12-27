//! Use the ordinary folder watches, stability checks and gradual lists.
//! Start each initial read once the preceding reads have finished or stopped.
use super::*;
use lalia_node::sync::folders::{ChosenBy, FirstLook, Look, OwnFolder};
use std::path::Path;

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
            })
            .collect();
        Ok(Self { chat, shares })
    }

    pub(super) async fn advance(
        &mut self,
        node: &Arc<Node>,
        out: &mut impl Write,
    ) -> Result<(), String> {
        let own = node.own_folders().map_err(|e| e.to_string())?;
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
            break;
        }
        Ok(())
    }
}
