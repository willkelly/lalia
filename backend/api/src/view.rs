//! How each feature fills its part of a row. Outside `api`, where the bridge
//! would take every type for one of the app's.
use lalia_node::sync::app::{Directory, Window};
use lalia_node::{
    ChatAuthorId as AuthorId, ChatFeature, ChatItemData, DeviceId, EventId, FeatureDef,
    ItemRowView, ItemStatus, MemberId, NotShown, PersonalFeature, PersonalPayload, Setting,
    WindowRow, decode_chat_item_key,
};

use crate::api::{
    AlertLevelDto, BodyDto, ChatBodyDto, FileRefDto, ItemRowDto, ReactionViewDto, RowStatusDto,
    SettingBodyDto,
};

pub(crate) trait View: FeatureDef {
    /// The body of one item, or why it cannot be shown.
    fn body(
        key: &[u8],
        item: ItemRowView,
        names: &Directory,
        me: MemberId,
    ) -> Result<BodyDto, &'static str>;
}

impl View for ChatFeature {
    fn body(
        key: &[u8],
        item: ItemRowView,
        names: &Directory,
        me: MemberId,
    ) -> Result<BodyDto, &'static str> {
        let id = |key: &[u8]| {
            decode_chat_item_key(key).ok_or("bad message key")?;
            Ok::<_, &str>(hex::encode(key))
        };
        id(key)?;
        let data: ChatItemData =
            lalia_node::decode_cbor(&item.data).map_err(|_| "bad message data")?;
        let reaction = |(emoji, by): (String, Vec<AuthorId>)| ReactionViewDto {
            emoji,
            authors: by.iter().map(|&a| author_name(names, a)).collect(),
            member_endpoints: by.iter().map(|&a| member_endpoint(names, me, a)).collect(),
        };
        Ok(BodyDto {
            chat: Some(ChatBodyDto {
                text: item.text.unwrap_or_default(),
                posted_ms: item.time,
                edited: data.edited,
                newer: data.newer,
                reply_to: item.after.as_deref().map(id).transpose()?,
                reactions: data.reactions.into_iter().map(reaction).collect(),
                files: (data.files.iter())
                    .map(|f| FileRefDto::new(f.blob_hash, f.size, &f.name, f.width.zip(f.height)))
                    .collect(),
            }),
            ..BodyDto::default()
        })
    }
}

impl View for PersonalFeature {
    fn body(
        _: &[u8],
        item: ItemRowView,
        _: &Directory,
        _: MemberId,
    ) -> Result<BodyDto, &'static str> {
        let PersonalPayload { setting, .. } =
            lalia_node::decode_cbor(&item.data).map_err(|_| "bad setting data")?;
        let (chat, alert, dimmed, read) = match setting {
            Setting::Alert(chat, level) => (chat, level.map(Into::into), None, None),
            Setting::Mute(chat, on) => (chat, on.then_some(AlertLevelDto::Nothing), None, None),
            Setting::Dim(chat, on) => (chat, None, Some(on), None),
            Setting::Read(chat, _, count) => (chat, None, None, Some(count)),
            Setting::Unknown(_) => return Err("unknown setting"),
        };
        Ok(BodyDto {
            setting: Some(SettingBodyDto {
                chat_id_hex: hex::encode(chat.as_bytes()),
                alert,
                dimmed,
                read,
            }),
            ..BodyDto::default()
        })
    }
}

fn author_name(names: &Directory, author: AuthorId) -> String {
    match author {
        AuthorId::Member(m) => names
            .member_name(m)
            .map(str::to_owned)
            .unwrap_or_else(|| hex::encode(&m.as_bytes()[..4])),
        AuthorId::Device(d) => format!("bridge-{}", hex::encode(&d.as_bytes()[..4])),
    }
}

/// It names no item. Another copy of the entry has another number, so that is
/// only for an identity that is unreadable.
fn damaged(
    nr: i64,
    entry: Option<(DeviceId, EventId)>,
    place: i64,
    reason: impl Into<String>,
) -> ItemRowDto {
    ItemRowDto {
        id: match entry {
            Some((device, event)) => {
                let [device, event] = [&device.as_bytes()[..], event.as_bytes()].map(hex::encode);
                format!("entry:{device}{event}")
            }
            None => format!("nr:{nr}"),
        },
        status: RowStatusDto::Damaged,
        place,
        changed: nr,
        unread: 0,
        author: String::new(),
        author_device_hex: String::new(),
        mine: false,
        delivered: None,
        client_id: None,
        reason: Some(reason.into()),
        body: BodyDto::default(),
    }
}

fn member_endpoint(names: &Directory, me: MemberId, author: AuthorId) -> String {
    match author {
        AuthorId::Member(m) if m == me => "local".to_owned(),
        AuthorId::Member(m) => names
            .devices()
            .filter(|(_, mid, _)| *mid == m)
            .min_by_key(|(_, _, active)| !*active)
            .map(|(dev, _, _)| hex::encode(dev.as_bytes()))
            .unwrap_or_else(|| hex::encode(m.as_bytes())),
        AuthorId::Device(d) => hex::encode(d.as_bytes()),
    }
}

/// The feature panicked. More is not known about the row.
const CANNOT_SHOW: &str = "Something here cannot be shown on this device";

/// The head is the same for every feature.
pub(crate) fn item_row<F: View>(row: WindowRow, read: &Window, me: MemberId) -> ItemRowDto {
    let (key, place, view, author, entry, client_id, delivered) = match row {
        WindowRow::NotShown {
            nr,
            entry,
            place,
            why,
            reason,
            item_key: _,
        } => {
            let reason = match why {
                NotShown::Damaged => reason,
                NotShown::Failed => CANNOT_SHOW.to_owned(),
            };
            return damaged(nr, entry, place, reason);
        }
        WindowRow::Item {
            item_key,
            place,
            view,
            author,
            entry,
            client_id,
            delivered,
        } => (item_key, place, view, author, entry, client_id, delivered),
    };
    let (changed, unread) = (view.changed, view.unread);
    let damaged = |reason: &str| damaged(changed, entry, place, reason);
    let status = match view.status {
        ItemStatus::Shown => RowStatusDto::Shown,
        ItemStatus::Deleted => RowStatusDto::Deleted,
        ItemStatus::Damaged => return damaged("damaged item"),
        ItemStatus::Failed => return damaged(CANNOT_SHOW),
    };
    let (Some(author), Some((device, _))) = (author, entry) else {
        return damaged("missing entry");
    };
    let names = &read.directory;
    let body = match lalia_node::guarded(F::LABEL, &key, || F::body(&key, view, names, me)) {
        Ok(Ok(body)) => body,
        Ok(Err(reason)) => return damaged(reason),
        Err(lalia_node::Failed) => return damaged(CANNOT_SHOW),
    };
    let mine = author == AuthorId::Member(me);
    ItemRowDto {
        id: hex::encode(key),
        status,
        place,
        changed,
        unread,
        author: author_name(names, author),
        author_device_hex: hex::encode(device.as_bytes()),
        mine,
        // Holding a sibling's entry already proves a second copy.
        delivered: mine.then_some(device != names.local || delivered),
        client_id,
        reason: None,
        body,
    }
}
