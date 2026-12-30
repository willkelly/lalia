//! One opaque operation per item. No operation can change another item.
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, checked_stamp, default_item_key,
};
use lalia_proto::app::{Body, Cause, Operation, Read, Root, read};
use lalia_proto::chat::AuthorId;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use minicbor::{Decode, Encode, bytes::ByteVec};

pub struct AppFeature;

/// Only the package gives record kinds and data their meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppCommand {
    pub package: Vec<u8>,
    pub format: u32,
    pub cause: Cause,
    pub action: AppAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    Record {
        root: Option<Root>,
        kind: u32,
        data: Vec<u8>,
        links: Vec<Root>,
    },
    Erase(Vec<Root>),
}

impl AppAction {
    pub fn starts(&self) -> bool {
        matches!(self, Self::Record { root: None, .. })
    }

    fn root(&self) -> Option<Root> {
        match self {
            Self::Erase(_) => None,
            Self::Record { root, .. } => *root,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRefuse {
    Readers,
    Limited,
    Full,
    TooLarge,
    Invalid,
    Unavailable,
}

impl std::fmt::Display for AppRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Readers => "Check who can see this record before saving it.",
            Self::Limited => "Too many saves. Try again in a minute.",
            Self::Full => "This extension needs more space here.",
            Self::TooLarge => "This change is over 1,024 bytes once encoded.",
            Self::Invalid => "This change could not be encoded.",
            Self::Unavailable => "This action is no longer available.",
        })
    }
}

impl AppCommand {
    /// Data, links and their enclosing headers share one byte budget.
    pub fn body(&self) -> Result<Vec<u8>, AppRefuse> {
        match &self.action {
            AppAction::Record { data, links, .. } => {
                Body::encode(data, links).ok_or(AppRefuse::TooLarge)
            }
            AppAction::Erase(ids) => {
                lalia_proto::sync_gate::Erase::new(ids.iter().map(|r| (r.device, r.event)))
                    .map(|_| Vec::new())
                    .ok_or(AppRefuse::Invalid)
            }
        }
    }

    fn payload(&self, stamp_ms: i64) -> Result<Vec<u8>, AppRefuse> {
        let (format, kind, root) = match &self.action {
            AppAction::Record { root, kind, .. } => (self.format, *kind, *root),
            AppAction::Erase(ids) => (0, 0, Some(*ids.first().ok_or(AppRefuse::Invalid)?)),
        };
        if self.package.len() > 64 {
            return Err(AppRefuse::Invalid);
        }
        let body = self.body()?;
        let op = Operation {
            stamp_ms,
            package: &self.package,
            format,
            kind,
            body: &body,
            root,
            cause: Some(self.cause),
        };
        let bytes = encode(&op).map_err(|_| AppRefuse::Invalid)?;
        if read(&bytes) != Read::Known(op) {
            return Err(AppRefuse::Invalid);
        }
        Ok(bytes)
    }
}

/// The author's identity comes from admission. Oversized bodies stay in
/// their original entries; a missing body is never an empty operation.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct AppItem {
    #[n(0)]
    pub author: AuthorId,
    #[n(1)]
    pub stamp_ms: i64,
    #[n(2)]
    pub package: ByteVec,
    #[n(3)]
    pub format: u32,
    #[n(4)]
    pub kind: u32,
    #[n(5)]
    pub root: Option<Root>,
    #[n(6)]
    pub size: u64,
    #[n(7)]
    pub body: Option<ByteVec>,
}

impl FeatureDef for AppFeature {
    type State = AppItem;
    type Decoded = ();
    type Command = AppCommand;
    type Refuse = AppRefuse;
    const LABEL: FeatureLabel = FeatureLabel::App;
    const COUNTS_CREATES: bool = false;
    const NEEDS_GRANT: bool = true;
    const VIEW_VERSION: u32 = 0x3c6d8b27;

    fn aim(payload: &[u8]) -> (ItemAim, i64, ()) {
        match read(payload) {
            Read::Known(op) => (ItemAim::Create, op.stamp_ms, ()),
            Read::Newer(stamp) => (
                ItemAim::Newer {
                    on: None,
                    signed_time_ms: None,
                },
                stamp.and_then(checked_stamp).unwrap_or(0),
                (),
            ),
            Read::Damaged(signed_time_ms) => (
                ItemAim::Damaged { signed_time_ms },
                signed_time_ms.unwrap_or(0),
                (),
            ),
        }
    }

    fn start(create: Option<&ItemEntry<'_>>) -> Option<AppItem> {
        let entry = create?;
        let Read::Known(op) = read(entry.payload) else {
            return None;
        };
        Some(AppItem {
            author: entry.author,
            stamp_ms: op.stamp_ms,
            package: op.package.to_vec().into(),
            format: op.format,
            kind: op.kind,
            root: op.root,
            size: u64::try_from(op.body.len()).ok()?,
            body: (op.body.len() <= Body::LIMIT).then(|| op.body.to_vec().into()),
        })
    }

    fn add(_: &mut AppItem, _: &ItemEntry<'_>) {}

    fn show(item: &AppItem, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::Shown,
            stamp: item.stamp_ms,
            time: item.stamp_ms,
            after: None,
            unread: 0,
            count: None,
            changed: 0,
            data: encode(item).unwrap_or_default(),
            text: None,
        }
    }

    fn command_op(_: &AppCommand) -> &'static str {
        "app"
    }

    fn command_target(cmd: &AppCommand) -> CommandTarget {
        match cmd.action.root() {
            None => CommandTarget::New {
                draft_scope: vec![],
            },
            Some(root) => CommandTarget::NewOn(default_item_key(root.device, root.event)),
        }
    }

    fn command_fingerprint(cmd: &AppCommand) -> Result<Vec<u8>, AppRefuse> {
        // The exact fields that will be signed, independent of the clock.
        let payload = cmd.payload(0)?;
        if let AppAction::Erase(ids) = &cmd.action {
            // The encrypted operation names only the first target. Bind
            // the receipt to every requested hash and its channel.
            return encode(&(payload, ids)).map_err(|_| AppRefuse::Invalid);
        }
        Ok(payload)
    }

    fn command_originals(cmd: &AppCommand) -> Vec<Root> {
        match &cmd.action {
            AppAction::Record { root, links, .. } => root.iter().chain(links).copied().collect(),
            AppAction::Erase(_) => vec![],
        }
    }

    fn decide(
        now: Option<&AppItem>,
        base: Option<&AppItem>,
        context: &CommandContext<'_>,
        cmd: &AppCommand,
    ) -> DecideResult<AppRefuse> {
        if context.count.is_some() || base.is_some() || cmd.cause != Cause::Click {
            return DecideResult::Refuse(AppRefuse::Unavailable);
        }
        // The transaction has resolved every exact hash in this channel.
        // Only the grouping original needs the same format. A link may
        // point to another format of this publisher and package.
        let root = cmd.action.root();
        let mut originals = context.originals.iter();
        if root.is_some() != now.is_some() {
            return DecideResult::Refuse(AppRefuse::Unavailable);
        }
        if root.is_some()
            && !matches!(originals.next().map(|b| read(b)), Some(Read::Known(op))
            if op.root.is_none() && op.package == cmd.package && op.format == cmd.format)
        {
            return DecideResult::Refuse(AppRefuse::Unavailable);
        }
        let valid = match &cmd.action {
            AppAction::Record { links, .. } => {
                links.len() == originals.len() && !root.is_some_and(|r| links.contains(&r))
                    && originals.all(|bytes| matches!(read(bytes), Read::Known(op)
                        if op.root.is_none() && op.package == cmd.package && Body::read(op.body).is_some()))
            }
            AppAction::Erase(_) => originals.len() == 0,
        };
        if !valid {
            return DecideResult::Refuse(AppRefuse::Unavailable);
        }
        match cmd.payload(context.stamp_ms) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(why) => DecideResult::Refuse(why),
        }
    }
}
