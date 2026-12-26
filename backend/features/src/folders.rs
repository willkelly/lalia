//! Shared folders (`doc/design/folders.md` 2.2). An item is one share: who
//! made it, on which device, and its newest list.
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, Reduction, ReductionPlan, WriteWho, checked_stamp, default_item_key,
};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::folders::{FolderList, FolderState, FoldersPayload, Read, read};
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;

pub struct FoldersFeature;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoldersCommand {
    Share {
        name: String,
    },
    List {
        share: MessageRef,
        hash: BlobHash,
        size: u64,
        files: u64,
        bytes: u64,
    },
    Stop {
        share: MessageRef,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoldersRefuse {
    Missing,
    Stopped,
    NotYours,
    Encoding,
}

impl std::fmt::Display for FoldersRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "This folder is not on this device.",
            Self::Stopped => "This folder is no longer shared.",
            Self::NotYours => "Only the person who shares a folder can change that.",
            Self::Encoding => "This folder could not be saved.",
        })
    }
}

fn key(share: MessageRef) -> Vec<u8> {
    default_item_key(share.device, share.event_id)
}

impl FeatureDef for FoldersFeature {
    type State = FolderState;
    type Decoded = Option<FoldersPayload>;
    type Command = FoldersCommand;
    type Refuse = FoldersRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Folders;
    const VIEW_VERSION: u32 = 0xb2885289;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = Some(ReductionPlan {
        roles: &[
            Reduction::Identity,
            Reduction::First(WriteWho::Creator),
            Reduction::LastPerGroup,
            // What a later version changed. One of each person is enough.
            Reduction::LastPerGroup,
        ],
        role: |decoded| match decoded {
            Some(FoldersPayload::Share { .. }) => 0,
            Some(FoldersPayload::Stop { .. }) => 1,
            Some(FoldersPayload::List { .. }) => 2,
            None => 3,
        },
        // Per device: another device of the same person must not hide the
        // lists of the one that has the folder.
        group: |decoded| {
            if let Some(FoldersPayload::List { device, .. }) = decoded {
                device.as_bytes()
            } else {
                &[]
            }
        },
    });

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let signed_time_ms = None;
        let decoded = match read(payload) {
            Ok(Read::Known(value)) => value,
            // It changes nothing, but its share says that something is missing.
            Ok(Read::Newer { stamp_ms, share }) => {
                let on = share.map(key);
                let stamp = stamp_ms.and_then(checked_stamp).unwrap_or(0);
                return (ItemAim::Newer { on, signed_time_ms }, stamp, None);
            }
            Err(_) => return (ItemAim::Damaged { signed_time_ms }, 0, None),
        };
        let aim = match &decoded {
            FoldersPayload::Share { .. } => ItemAim::Create,
            FoldersPayload::List { share, .. } | FoldersPayload::Stop { share, .. } => {
                ItemAim::On(key(*share))
            }
        };
        (aim, decoded.stamp_ms(), Some(decoded))
    }

    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        let entry = create?;
        let Some(FoldersPayload::Share { stamp_ms, name }) = &entry.decoded else {
            return None;
        };
        Some(FolderState {
            author: entry.author,
            device: entry.device,
            name: name.clone(),
            list: None,
            stopped: false,
            stamp_ms: *stamp_ms,
            newer: false,
        })
    }

    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        match &entry.decoded {
            Some(FoldersPayload::List {
                stamp_ms,
                share: _,
                hash,
                size,
                files,
                bytes,
                device,
            }) => {
                // Of each person and device only the last list is kept. So one
                // that another device of this person signed for this one ends
                // the list instead of being passed over.
                if !state.stopped && entry.author == state.author && *device == state.device {
                    state.list = (entry.device == state.device).then_some(FolderList {
                        hash: *hash,
                        size: *size,
                        files: *files,
                        bytes: *bytes,
                        stamp_ms: *stamp_ms,
                    });
                }
            }
            Some(FoldersPayload::Stop { .. }) => {
                state.stopped = true;
                state.name.clear();
                state.list = None;
            }
            None => state.newer = true,
            Some(FoldersPayload::Share { .. }) => {}
        }
    }

    fn show(state: &Self::State, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: if state.stopped {
                ItemStatus::Deleted
            } else {
                ItemStatus::Shown
            },
            stamp: state.stamp_ms,
            time: state.stamp_ms,
            after: None,
            unread: 0,
            count: None,
            changed: 0,
            data: encode(state).unwrap_or_default(),
            text: None,
        }
    }

    fn command_op(cmd: &Self::Command) -> &'static str {
        match cmd {
            FoldersCommand::Share { .. } => "share",
            FoldersCommand::List { .. } => "list",
            FoldersCommand::Stop { .. } => "stop",
        }
    }

    fn command_target(cmd: &Self::Command) -> CommandTarget {
        match cmd {
            FoldersCommand::Share { .. } => CommandTarget::New {
                draft_scope: Vec::new(),
            },
            FoldersCommand::List { share, .. } | FoldersCommand::Stop { share } => {
                CommandTarget::Existing(key(*share))
            }
        }
    }

    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        match cmd {
            FoldersCommand::Share { name } => encode(name),
            FoldersCommand::List {
                share: _,
                hash,
                size,
                files,
                bytes,
            } => encode(&(hash, size, files, bytes)),
            FoldersCommand::Stop { share: _ } => Ok(Vec::new()),
        }
        .map_err(|_| FoldersRefuse::Encoding)
    }

    fn decide(
        now: Option<&Self::State>,
        _: Option<&Self::State>,
        context: &CommandContext<'_>,
        cmd: &Self::Command,
    ) -> DecideResult<Self::Refuse> {
        let stamp_ms = context.stamp_ms;
        let payload = match cmd {
            FoldersCommand::Share { name } => FoldersPayload::Share {
                stamp_ms,
                name: name.clone(),
            },
            FoldersCommand::List {
                share,
                hash,
                size,
                files,
                bytes,
            } => {
                let Some(state) = now else {
                    return DecideResult::Refuse(FoldersRefuse::Missing);
                };
                if state.stopped {
                    return DecideResult::Refuse(FoldersRefuse::Stopped);
                }
                if state.device != context.actor.device {
                    return DecideResult::Refuse(FoldersRefuse::NotYours);
                }
                FoldersPayload::List {
                    stamp_ms,
                    share: *share,
                    hash: *hash,
                    size: *size,
                    files: *files,
                    bytes: *bytes,
                    device: state.device,
                }
            }
            FoldersCommand::Stop { share } => {
                let Some(state) = now else {
                    return DecideResult::Refuse(FoldersRefuse::Missing);
                };
                if state.author != context.actor.author {
                    return DecideResult::Refuse(FoldersRefuse::NotYours);
                }
                FoldersPayload::Stop {
                    stamp_ms,
                    share: *share,
                }
            }
        };
        match encode(&payload) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(_) => DecideResult::Refuse(FoldersRefuse::Encoding),
        }
    }
}
