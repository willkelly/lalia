//! One opaque operation per item. No operation can change another item.
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, checked_stamp, default_item_key,
};
use lalia_proto::app::{Cause, Operation, Read, Root, dated, read};
use lalia_proto::chat::AuthorId;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use minicbor::{Decode, Encode, bytes::ByteVec};

pub struct AppFeature;

const BODY_LIMIT: usize = 1024;

/// A native action. Only the package gives the child kinds their meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppCommand {
    pub package: Vec<u8>,
    pub format: u32,
    pub cause: Cause,
    pub action: AppAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    Start,
    NamedStart(String),
    Dated {
        root: Option<Root>,
        body: Vec<u8>,
    },
    RemoveDated(Root),
    Erase(Vec<Root>),
    Apply {
        root: Root,
        kind: u32,
        target: Option<Box<Root>>,
        value: AppValue,
    },
}

impl AppAction {
    /// Reserved only by a package using the named interface.
    pub const RENAME: u32 = u32::MAX;

    pub fn starts(&self) -> bool {
        matches!(
            self,
            Self::Start | Self::NamedStart(_) | Self::Dated { root: None, .. }
        )
    }

    pub fn valid_title(name: &str) -> bool {
        name.len() <= 256
            && !name.trim().is_empty()
            && !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    }

    pub fn rename(root: Root, name: String) -> Option<Self> {
        Self::valid_title(&name).then_some(Self::Apply {
            root,
            kind: Self::RENAME,
            target: None,
            value: AppValue::Text(name),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppValue {
    None,
    Checked(bool),
    Text(String),
}

impl AppValue {
    /// Format 1 shares the same reference rule between display and
    /// cleanup. A longer tuple must never be taken for a target.
    pub fn read(bytes: &[u8]) -> Option<(Option<Root>, Self)> {
        use minicbor::{Decoder, data::Type};
        let mut d = Decoder::new(bytes);
        let target = if d.datatype().ok()? == Type::Array {
            if d.array().ok()? != Some(2) || d.probe().array().ok()? != Some(4) {
                return None;
            }
            Some(d.decode().ok()?)
        } else {
            None
        };
        let kind = d.datatype().ok()?;
        let value = if kind == Type::Null {
            d.null().ok()?;
            Self::None
        } else if kind == Type::Bool {
            Self::Checked(d.bool().ok()?)
        } else if kind == Type::String {
            Self::Text(d.str().ok()?.to_owned())
        } else {
            return None;
        };
        (d.position() == bytes.len()).then_some((target, value))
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
            Self::Readers => "Check who can see this list before starting it.",
            Self::Limited => "Too many saves. Try again in a minute.",
            Self::Full => "This extension needs more space here.",
            Self::TooLarge => "This change is over 1,024 bytes once encoded.",
            Self::Invalid => "This change could not be encoded.",
            Self::Unavailable => "This action is no longer available.",
        })
    }
}

impl AppCommand {
    /// Check the final encoding before accepting text. A reference, the
    /// array around it and the text header all share the same byte budget.
    pub fn body(&self) -> Result<Vec<u8>, AppRefuse> {
        if let AppAction::Dated { body, .. } = &self.action {
            if body.len() > dated::BODY_LIMIT {
                return Err(AppRefuse::TooLarge);
            }
            if self.format != dated::FORMAT || dated::bounds(body).is_none() {
                return Err(AppRefuse::Invalid);
            }
            return Ok(body.clone());
        }
        if matches!(self.action, AppAction::RemoveDated(_)) {
            return (self.format == dated::FORMAT)
                .then(Vec::new)
                .ok_or(AppRefuse::Invalid);
        }
        if let AppAction::NamedStart(name) = &self.action {
            if !AppAction::valid_title(name) {
                return Err(AppRefuse::Invalid);
            }
            return encode(name).map_err(|_| AppRefuse::Invalid);
        }
        if let AppAction::Erase(ids) = &self.action {
            return lalia_proto::sync_gate::Erase::new(ids.iter().map(|r| (r.device, r.event)))
                .map(|_| Vec::new())
                .ok_or(AppRefuse::Invalid);
        }
        let AppAction::Apply { target, value, .. } = &self.action else {
            return Ok(Vec::new());
        };
        fn with_target<T: Encode<()>>(
            target: Option<&Root>,
            value: T,
        ) -> Result<Vec<u8>, AppRefuse> {
            match target {
                Some(id) => encode(&(id, value)),
                None => encode(&value),
            }
            .map_err(|_| AppRefuse::Invalid)
        }
        let target = target.as_deref();
        let bytes = match value {
            AppValue::None => with_target(target, None::<bool>),
            AppValue::Checked(v) => with_target(target, *v),
            AppValue::Text(t) if t.len() > BODY_LIMIT => return Err(AppRefuse::TooLarge),
            AppValue::Text(t) => with_target(target, t.as_str()),
        }?;
        if bytes.len() > BODY_LIMIT {
            return Err(AppRefuse::TooLarge);
        }
        Ok(bytes)
    }

    fn payload(&self, stamp_ms: i64) -> Result<Vec<u8>, AppRefuse> {
        let (root, kind) = match self.action {
            AppAction::Start | AppAction::NamedStart(_) => (None, 0),
            AppAction::Dated { root, .. } => (
                root,
                if root.is_some() {
                    dated::EDIT
                } else {
                    dated::CREATE
                },
            ),
            AppAction::RemoveDated(root) => (Some(root), dated::REMOVE),
            AppAction::Erase(ref ids) => (Some(*ids.first().ok_or(AppRefuse::Invalid)?), 0),
            AppAction::Apply { root, kind, .. } => (Some(root), kind),
        };
        if self.package.len() > 64 {
            return Err(AppRefuse::Invalid);
        }
        let body = self.body()?;
        let op = Operation {
            stamp_ms,
            package: &self.package,
            format: if matches!(self.action, AppAction::Erase(_)) {
                0
            } else {
                self.format
            },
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
            body: (op.body.len() <= BODY_LIMIT).then(|| op.body.to_vec().into()),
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
        match cmd.action {
            AppAction::Start
            | AppAction::NamedStart(_)
            | AppAction::Dated { root: None, .. }
            | AppAction::Erase(_) => CommandTarget::New {
                draft_scope: vec![],
            },
            AppAction::Apply { root, .. }
            | AppAction::Dated {
                root: Some(root), ..
            }
            | AppAction::RemoveDated(root) => {
                CommandTarget::NewOn(default_item_key(root.device, root.event))
            }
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
            AppAction::Start | AppAction::NamedStart(_) | AppAction::Erase(_) => vec![],
            AppAction::Dated { root, .. } => root.iter().copied().collect(),
            AppAction::RemoveDated(root) => vec![*root],
            AppAction::Apply { root, target, .. } => std::iter::once(*root)
                .chain(target.as_deref().copied())
                .collect(),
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
        // An earlier operation's cause and kind confer no authority.
        let belongs = |bytes: &[u8], parent| {
            matches!(read(bytes), Read::Known(op)
                if op.root == parent && op.package == cmd.package
                    && op.format == cmd.format && op.body.len() <= BODY_LIMIT)
        };
        match (&cmd.action, now, context.originals.as_slice()) {
            (
                AppAction::Start
                | AppAction::NamedStart(_)
                | AppAction::Dated { root: None, .. }
                | AppAction::Erase(_),
                None,
                [],
            ) => {}
            // The stamped calendar checks the displayed winner for an
            // Edit. A readable Edit may supersede a damaged Create, and
            // Remove needs only the identity of that exact Create.
            (
                AppAction::Dated { root: Some(_), .. } | AppAction::RemoveDated(_),
                Some(_),
                [first],
            ) if matches!(read(first), Read::Known(op)
                    if op.root.is_none() && op.kind == dated::CREATE
                        && op.package == cmd.package && op.format == dated::FORMAT) => {}
            (AppAction::Apply { root, target, .. }, Some(_), [first, rest @ ..])
                if belongs(first, None)
                    && match (target, rest) {
                        (None, []) => true,
                        (Some(_), [line]) => belongs(line, Some(*root)),
                        _ => false,
                    } => {}
            _ => return DecideResult::Refuse(AppRefuse::Unavailable),
        }
        match cmd.payload(context.stamp_ms) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(why) => DecideResult::Refuse(why),
        }
    }
}
