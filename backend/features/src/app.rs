//! One opaque operation per item. No operation can change another item.
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, checked_stamp,
};
use lalia_proto::app::{Read, Root, read};
use lalia_proto::chat::AuthorId;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;
use minicbor::{Decode, Encode, bytes::ByteVec};
use std::convert::Infallible;

pub struct AppFeature;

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
    type Command = Infallible;
    type Refuse = Infallible;
    const LABEL: FeatureLabel = FeatureLabel::App;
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
            body: (op.body.len() <= 1024).then(|| op.body.to_vec().into()),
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

    fn command_op(cmd: &Infallible) -> &'static str {
        match *cmd {}
    }

    fn command_target(cmd: &Infallible) -> CommandTarget {
        match *cmd {}
    }

    fn command_fingerprint(cmd: &Infallible) -> Result<Vec<u8>, Infallible> {
        match *cmd {}
    }

    fn decide(
        _: Option<&AppItem>,
        _: Option<&AppItem>,
        _: &CommandContext<'_>,
        cmd: &Infallible,
    ) -> DecideResult<Infallible> {
        match *cmd {}
    }
}
