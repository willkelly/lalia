//! How each feature fills its part of a row. Outside `api`, where the bridge
//! would take every type for one of the app's.
use std::collections::BTreeSet;

use lalia_node::origin::Origin;
use lalia_node::sync::app::{Directory, Window};
use lalia_node::sync::files::FileState;
use lalia_node::{
    AlertLevel, ChatAuthorId as AuthorId, ChatFeature, ChatItemData, DeviceId, EventId, FeatureDef,
    FeatureLabel, FileRow, ItemRowView, ItemStatus, MemberId, NetworkId, NotShown, NoteAct,
    NoteItemData, NotesFeature, PersonalFeature, PersonalPayload, PlaceData, Setting, WindowCursor,
    WindowRow, chat_item_key, decode_chat_item_key,
};

use crate::api::{
    AlertLevelDto, BodyDto, ChannelSignDto, ChatBodyDto, FeatureDto, FileDto, FileKeyDto,
    FileRefDto, FileStateDto, ItemRowDto, NoteActDto, NoteBodyDto, NotePieceDto, OutsideDto,
    PlaceDataDto, PollBodyDto, PollVoteDto, ReactionViewDto, RowStatusDto, SettingBodyDto,
    StretchDto, mirrored,
};

pub(crate) trait View: FeatureDef {
    /// The body of one item, or why it cannot be shown. `open` says that the
    /// window is of this item alone.
    fn body(
        key: &[u8],
        item: ItemRowView,
        window: &Window,
        network: NetworkId,
        me: MemberId,
        open: bool,
    ) -> Result<BodyDto, &'static str>;
}

impl View for ChatFeature {
    fn body(
        key: &[u8],
        item: ItemRowView,
        window: &Window,
        network: NetworkId,
        me: MemberId,
        _: bool,
    ) -> Result<BodyDto, &'static str> {
        let id = |key: &[u8]| {
            decode_chat_item_key(key).ok_or("bad message key")?;
            Ok::<_, &str>(hex::encode(key))
        };
        id(key)?;
        let data: ChatItemData =
            lalia_node::decode_cbor(&item.data).map_err(|_| "bad message data")?;
        let names = &window.directory;
        let facts = window.facts(me, &data, &item);
        let other = item.status == ItemStatus::Shown && data.author != AuthorId::Member(me);
        let reaction = |(emoji, by): (String, Vec<AuthorId>)| ReactionViewDto {
            emoji,
            authors: by.iter().map(|&a| author_name(names, a)).collect(),
            member_endpoints: by.iter().map(|&a| member_endpoint(names, me, a)).collect(),
        };
        let text = item.text.unwrap_or_default();
        let vote = |(by, vote): (AuthorId, u32)| PollVoteDto {
            author: author_name(names, by),
            member_endpoint: member_endpoint(names, me, by),
            mine: by == AuthorId::Member(me),
            choices: (0..u32::BITS).filter(|n| vote >> n & 1 == 1).collect(),
        };
        let poll = data.poll.map(|poll| PollBodyDto {
            choices: poll.choices,
            most: poll.most,
            votes: poll.votes.into_iter().map(vote).collect(),
            closed: poll.closed,
            seen: poll.seen,
            newer: poll.newer,
        });
        Ok(BodyDto {
            chat: Some(ChatBodyDto {
                command_package: data.label.package().map(<[u8]>::to_vec),
                can_erase: false,
                channels: channel_signs(network, &text),
                text,
                posted_ms: item.time,
                edited: data.edited,
                newer: data.newer,
                text_newer: data.text_newer,
                reply_to: item.after.as_deref().map(id).transpose()?,
                names_me: other && facts.names_me,
                mentioned_member_ids: None,
                mention_version: None,
                answers_me: other && facts.answers_me,
                reactions: data.reactions.into_iter().map(reaction).collect(),
                files: (data.files.iter())
                    .map(|f| FileRefDto::new(f.blob_hash, f.size, &f.name, f.width.zip(f.height)))
                    .collect(),
                poll,
                outside: data.origin.as_deref().map(outside),
            }),
            ..BodyDto::default()
        })
    }
}

fn outside(origin: &Origin) -> OutsideDto {
    let fixed = origin.shown();
    let copies: BTreeSet<_> = (origin.now.copies.iter().flatten()).map(|c| c.id).collect();
    let files = fixed.files.iter().flatten();
    let files = files.filter(|file| !copies.contains(&file.id)).count();
    OutsideDto {
        writer_id: fixed.writer.map(|id| id.to_string()),
        name: fixed.name,
        program: fixed.program.is_some(),
        event: fixed.kind,
        words: fixed.notice,
        stickers: (fixed.stickers.into_iter().flatten())
            .map(|s| s.name)
            .collect(),
        files: u32::try_from(files).unwrap_or(u32::MAX),
        title: origin.now.title.clone(),
    }
}

/// Mirrored text keeps Discord's `<#id>`, because the id outlasts a name.
fn channel_signs(network: NetworkId, text: &str) -> Vec<ChannelSignDto> {
    let ids = text.split("<#").skip(1).filter_map(|rest| {
        let (id, _) = rest.split_once('>')?;
        id.parse::<u64>().ok().filter(|n| n.to_string() == id)
    });
    ids.collect::<BTreeSet<_>>()
        .into_iter()
        .map(|id| ChannelSignDto {
            sign: format!("<#{id}>"),
            chat_id_hex: hex::encode(mirrored(network, id).as_bytes()),
        })
        .collect()
}

impl View for NotesFeature {
    fn body(
        _: &[u8],
        item: ItemRowView,
        window: &Window,
        _: NetworkId,
        _: MemberId,
        open: bool,
    ) -> Result<BodyDto, &'static str> {
        let names = &window.directory;
        const BAD: &str = "bad note data";
        let data: NoteItemData = lalia_node::decode_cbor(&item.data).map_err(|_| BAD)?;
        let all = item.text.unwrap_or_default();
        let mut rest = all.chars();
        let mut next = |len: u64| {
            let len = usize::try_from(len).ok()?;
            let text: String = rest.by_ref().take(len).collect();
            (text.chars().count() == len).then_some(text)
        };
        let act = |act: NoteAct| NoteActDto {
            author: author_name(names, act.author),
            sent_ms: act.sent_ms,
        };
        let text = next(data.len).ok_or(BAD)?;
        let pieces = data.pieces.iter().map(|piece| {
            Some(NotePieceDto {
                author: author_name(names, piece.author),
                text: next(piece.len)?,
            })
        });
        let sum: u64 = data.origins.iter().map(|s| u64::from(s.len)).sum();
        if sum != data.len {
            return Err(BAD);
        }
        let origins = data.origins.iter().filter(|_| open).map(|s| StretchDto {
            entry: hex::encode(chat_item_key(s.entry)),
            first: s.first,
            len: s.len,
        });
        Ok(BodyDto {
            note: Some(NoteBodyDto {
                title: data.title,
                text,
                pieces: pieces.collect::<Option<_>>().ok_or(BAD)?,
                begun: data.begun.map(act),
                changed: data.changed.map(act),
                deleted: data.deleted.map(act),
                newer: data.newer,
                origins: origins.collect(),
            }),
            ..BodyDto::default()
        })
    }
}

impl View for PersonalFeature {
    fn body(
        _: &[u8],
        item: ItemRowView,
        _: &Window,
        _: NetworkId,
        _: MemberId,
        _: bool,
    ) -> Result<BodyDto, &'static str> {
        let PersonalPayload { setting, .. } =
            lalia_node::decode_cbor(&item.data).map_err(|_| "bad setting data")?;
        let mut body = SettingBodyDto {
            chat_id_hex: None,
            discord_me: None,
            alert: None,
            dimmed: None,
            read: None,
        };
        let chat = match setting {
            Setting::Alert(chat, level) => {
                body.alert = level.map(Into::into);
                Some(chat)
            }
            Setting::Mute(chat, on) => {
                body.alert = on.then_some(AlertLevelDto::Nothing);
                Some(chat)
            }
            Setting::Dim(chat, on) => {
                body.dimmed = Some(on);
                Some(chat)
            }
            Setting::Read(chat, _, count) => {
                body.read = Some(count);
                Some(chat)
            }
            Setting::DiscordMe(writer) => {
                body.discord_me = writer.map(|id| id.to_string());
                None
            }
            Setting::Unknown(_) => return Err("unknown setting"),
        };
        body.chat_id_hex = chat.map(|id| hex::encode(id.as_bytes()));
        Ok(BodyDto {
            setting: Some(body),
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
fn not_shown(
    status: RowStatusDto,
    nr: i64,
    entry: Option<(DeviceId, EventId)>,
    place: i64,
    at: String,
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
        status,
        place,
        at,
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
pub(crate) fn item_row<F: View>(
    row: WindowRow,
    at: &WindowCursor,
    read: &Window,
    network: NetworkId,
    me: MemberId,
    open: bool,
) -> ItemRowDto {
    let at = hex::encode(at.to_bytes());
    let (key, place, view, author, entry, client_id, delivered, can_erase, recipients, mentioned) =
        match row {
            WindowRow::NotShown {
                nr,
                entry,
                place,
                why,
                reason,
                item_key: _,
            } => {
                let (status, reason) = match why {
                    NotShown::Damaged => (RowStatusDto::Damaged, reason),
                    NotShown::Newer => (RowStatusDto::Unsupported, reason),
                    NotShown::Failed => (RowStatusDto::Damaged, CANNOT_SHOW.to_owned()),
                };
                return not_shown(status, nr, entry, place, at, reason);
            }
            WindowRow::Item {
                item_key,
                place,
                view,
                author,
                entry,
                client_id,
                delivered,
                can_erase,
                recipients,
                mentioned,
            } => (
                item_key, place, view, author, entry, client_id, delivered, can_erase, recipients,
                mentioned,
            ),
        };
    let (changed, unread) = (view.changed, view.unread);
    let damaged = |reason: &str| {
        not_shown(
            RowStatusDto::Damaged,
            changed,
            entry,
            place,
            at.clone(),
            reason,
        )
    };
    let status = match view.status {
        ItemStatus::Shown => RowStatusDto::Shown,
        ItemStatus::Deleted => RowStatusDto::Deleted,
        ItemStatus::Damaged | ItemStatus::Newer => return damaged("damaged item"),
        ItemStatus::Failed => return damaged(CANNOT_SHOW),
    };
    let (Some(author), Some((device, _))) = (author, entry) else {
        return damaged("missing entry");
    };
    let names = &read.directory;
    let show = || F::body(&key, view, read, network, me, open);
    let mut body = match lalia_node::guarded(F::LABEL, &key, show) {
        Ok(Ok(body)) => body,
        Ok(Err(reason)) => return damaged(reason),
        Err(lalia_node::Failed) => return damaged(CANNOT_SHOW),
    };
    let mine = author == AuthorId::Member(me);
    if let Some(chat) = &mut body.chat {
        chat.can_erase = mine && can_erase;
        chat.mentioned_member_ids =
            mentioned.map(|ids| ids.iter().map(|id| hex::encode(id.as_bytes())).collect());
    }
    if let (Some(chat), Some((version, names))) = (&mut body.chat, recipients) {
        chat.mention_version = (!mine && names && !chat.names_me && unread > 0).then_some(version);
        chat.names_me = !mine && names;
    }
    ItemRowDto {
        id: hex::encode(key),
        status,
        place,
        at,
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

/// The word for it, and the reason that goes with some.
pub(crate) fn file_state(state: &FileState) -> (FileStateDto, Option<String>) {
    use FileState as S;
    use FileStateDto as Dto;
    let word = match state {
        S::StoreFault(why) => return (Dto::StoreFault, Some(why.clone())),
        S::CannotSave(why) => return (Dto::CannotSave, Some(why.clone())),
        S::NotThere(folder) => {
            return (Dto::NotThere, Some(folder.to_string_lossy().into_owned()));
        }
        S::NoRoom(why) => return (Dto::NoRoom, Some(why.to_string())),
        S::Draft => Dto::Draft,
        S::Fetching { waits: true, .. } => Dto::WaitingForDisk,
        S::Fetching { .. } => Dto::Fetching,
        S::Waiting => Dto::Waiting,
        S::NobodyHasIt => Dto::NobodyHasIt,
        S::NobodyOnline => Dto::NobodyOnline,
        S::NobodyLeft => Dto::NobodyLeft,
        S::Mismatch => Dto::Mismatch,
        S::Here => Dto::Here,
        S::OnlyHere => Dto::OnlyHere,
        S::Moved => Dto::Moved,
        S::DiskAway => Dto::DiskAway,
        S::Saving => Dto::Saving,
        S::Saved(_) => Dto::Saved,
        S::NoAccess => Dto::NoAccess,
        S::Unreadable => Dto::Unreadable,
        S::MakingRoom => Dto::MakingRoom,
    };
    (word, None)
}

pub(crate) fn file(row: FileRow, state: FileState, names: &Directory) -> FileDto {
    let (word, reason) = file_state(&state);
    let (mut done, mut from, mut saved_path) = (0, None, None);
    if let FileState::Fetching {
        from: device,
        done: bytes,
        ..
    } = state
    {
        (done, from) = (bytes, Some(names.device_name(device)));
    } else if let FileState::Saved(path) = state {
        saved_path = Some(path.to_string_lossy().into_owned());
    }
    FileDto {
        key: FileKeyDto {
            chat_id_hex: hex::encode(row.key.chat.as_bytes()),
            feature: match row.key.feature {
                FeatureLabel::Personal => FeatureDto::Personal,
                FeatureLabel::Notes => FeatureDto::Notes,
                FeatureLabel::Folders => FeatureDto::Folders,
                // The others show no files.
                FeatureLabel::Chat
                | FeatureLabel::App
                | FeatureLabel::Calendar
                | FeatureLabel::Bridge
                | FeatureLabel::Page
                | FeatureLabel::Unknown(_) => FeatureDto::Chat,
            },
            item: hex::encode(row.key.item),
            part: row.key.part,
        },
        file: FileRefDto::of(&row.file),
        state: word,
        done,
        from,
        reason,
        saved_path,
        place_data: row.place.map(|place| match place {
            PlaceData::Removed => PlaceDataDto::Removed,
            PlaceData::Kept => PlaceDataDto::Kept,
            PlaceData::Unknown => PlaceDataDto::Unknown,
        }),
        original_known: row.original_known,
    }
}

impl From<AlertLevel> for AlertLevelDto {
    fn from(level: AlertLevel) -> Self {
        match level {
            AlertLevel::Nothing => Self::Nothing,
            AlertLevel::Mentions => Self::Mentions,
            AlertLevel::Everything => Self::Everything,
        }
    }
}

impl From<AlertLevelDto> for AlertLevel {
    fn from(level: AlertLevelDto) -> Self {
        match level {
            AlertLevelDto::Nothing => Self::Nothing,
            AlertLevelDto::Mentions => Self::Mentions,
            AlertLevelDto::Everything => Self::Everything,
        }
    }
}
