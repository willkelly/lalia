//! Shared folders (`doc/design/folders.md`). The frames bring what there is and
//! the answers to the open views; everything else is a call. A share and the key
//! of a file are opaque to the app: it hands back what it got.
use std::sync::Arc;

use lalia_node::sync::files::FileState;
use lalia_node::sync::folders::view::{
    Answer, Asked, Change, Kind, Order, Place, Question, kind_of,
};
use lalia_node::sync::folders::walk::Wide;
use lalia_node::sync::folders::{
    FirstLook, ListState, Look, OwnFolder, Pick, PickState, ShareKey, Waited, is_saved,
};
use lalia_node::{
    FolderUse, FoldersRefuse, decode_chat_item_key, folder_film, is_below, unread_film,
};

use super::*;
use crate::view::{file, file_state};

/// All that the sidebar and the dialogs need, also while no view is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldersDto {
    /// False until this device knows which folders there are. Until then a
    /// folder that is missing here may still exist.
    pub known: bool,
    pub can: FoldersCanDto,
    /// The own ones first, then by person and name.
    pub shared: Vec<SharedFolderDto>,
    /// What "What's new" would show, over all folders.
    pub new_files: u32,
    pub chosen: Option<ChosenFolderDto>,
    /// Got as soon as their owners have read them.
    pub asked: Vec<FolderSpotDto>,
    /// The person waits for these at the screen.
    pub waited: Vec<FolderSpotDto>,
}

/// A file of a shared folder by its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSpotDto {
    pub share: String,
    pub path: String,
}

/// What this build can do on this computer. Without it there is no button.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FoldersCanDto {
    pub share: bool,
    pub load: bool,
    pub follow: bool,
    pub watch: bool,
}

/// How it stands with the list of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderListDto {
    /// The one who shares has sent none yet.
    None,
    /// It is not here. `list_file` says why.
    NotHere,
    Here,
    /// An older one is here, and the newest is not.
    Older,
    Unreadable,
}

/// A folder that somebody shares now. A stopped one is gone from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolderDto {
    pub share: String,
    pub name: String,
    /// The person, and the device that has the folder.
    pub member_id_hex: String,
    pub device_hex: String,
    /// Shared by this person, maybe on another device.
    pub mine: bool,
    /// None until the first list is there.
    pub files: Option<u64>,
    pub bytes: u64,
    pub changed_ms: i64,
    pub list: FolderListDto,
    /// While the newest list is not here: how it stands with it.
    pub list_file: Option<FileStateDto>,
    pub list_reason: Option<String>,
    /// Files that are new or changed since the list that was last seen. Its
    /// first list counts as one.
    pub new_files: u32,
    /// Changed by a later version of Lalia in a way that this one cannot show.
    pub newer: bool,
    /// If it lies on this computer.
    pub own: Option<OwnFolderDto>,
    pub follows: Vec<FollowDto>,
}

/// What only this computer knows of a folder that it shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnFolderDto {
    /// Nobody else is told.
    pub place: String,
    pub looked_ms: i64,
    pub look: LookDto,
    /// So far, while Lalia looks.
    pub found: u64,
    /// Files that others cannot get yet, because they are still to be read.
    pub unread: u64,
    /// Still being written, and not offered.
    pub written: Vec<String>,
    /// Why the others may see something old.
    pub problem: Option<String>,
    /// This computer does not tell Lalia about changes here.
    pub silent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookDto {
    Looking,
    Reading,
    Quiet,
    Away,
}

/// New files of this folder come here by themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowDto {
    /// The followed folder inside the shared one. Empty: all of it.
    pub path: String,
    pub only_later: bool,
    /// Where its files are saved.
    pub target: String,
    /// The target is not there, so nothing comes.
    pub target_gone: bool,
    pub saved: u32,
    /// Still to come.
    pub open: u32,
}

/// Names a view for as long as it is open. The app chooses the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderViewAskDto {
    pub key: String,
    pub question: FolderQuestionDto,
    /// So many files at most. The numbers count all of them.
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderQuestionDto {
    pub place: FolderPlaceDto,
    /// Only this share, and only what is below this path. A search looks into
    /// every folder below; without words and filters `files` has what lies
    /// directly here, and `folders` the rest.
    pub share: Option<String>,
    pub path: String,
    pub words: String,
    pub kind: Option<FileKindDto>,
    pub not_here: bool,
    pub order: FolderOrderDto,
    pub descending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderPlaceDto {
    /// What is new since the lists were last seen. Always flat, with the folders
    /// that are new themselves in `folders`.
    WhatsNew,
    All,
    /// What this computer got out of shared folders.
    Here,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKindDto {
    Film,
    Music,
    Picture,
    Document,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderOrderDto {
    Name,
    Size,
    Date,
}

/// An open view that has been answered at least once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderViewDto {
    pub key: String,
    /// Absent if it is as in the last frame.
    pub answer: Option<FolderAnswerDto>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderAnswerDto {
    /// The question that this answers.
    pub question: FolderQuestionDto,
    /// The folder of the question is no longer shared.
    pub gone: bool,
    /// All that fits, also what is not in `rows`.
    pub files: u32,
    pub bytes: u64,
    /// So many of them can be ticked, also those that are not ready yet.
    pub can_get: u32,
    /// So many of each kind, as if no kind was chosen.
    pub kinds: Vec<KindCountDto>,
    pub folders: Vec<FolderInsideDto>,
    /// In the asked order. In What's new first by share, as in `FoldersDto`.
    pub rows: Vec<FolderFileDto>,
    /// Folders that belong to the question and could not be searched, or only
    /// in an older list.
    pub missing: Vec<MissingListDto>,
    /// The lists that this answer was made from.
    pub lists: Vec<ListSeenDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindCountDto {
    pub kind: FileKindDto,
    pub files: u32,
}

/// A folder right below the place of the question, or a whole share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderInsideDto {
    pub share: String,
    /// Empty for a whole share.
    pub path: String,
    pub files: u32,
    pub bytes: u64,
    /// Of its newest file.
    pub date_ms: Option<i64>,
    /// So many of its files are on this computer, are new, or can be ticked.
    pub here: u32,
    pub new_files: u32,
    pub can_get: u32,
    /// Only in What's new: the folder itself is new, so no file of it is.
    pub first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingListDto {
    pub share: String,
    pub list: FolderListDto,
    pub list_file: Option<FileStateDto>,
    pub list_reason: Option<String>,
}

/// Goes back with `do_mark_folders_seen`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSeenDto {
    pub share: String,
    pub hash_hex: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeDto {
    Added,
    Changed,
    /// No longer in the folder.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderFileDto {
    pub share: String,
    /// From the shared folder down, with `/`.
    pub path: String,
    pub kind: FileKindDto,
    pub size: u64,
    /// None while its owner has not read it yet.
    pub hash_hex: Option<String>,
    pub date_ms: Option<i64>,
    /// It has a part that this version does not know.
    pub newer: bool,
    /// Since the list that was last seen.
    pub change: Option<FileChangeDto>,
    /// It lies in a folder of this computer that is shared.
    pub own: bool,
    /// This computer has another version of it.
    pub older_here: bool,
    /// How it stands with it here, if somebody asked for it.
    pub file: Option<FileDto>,
}

/// A chosen file, with what was seen of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderPickDto {
    pub share: String,
    pub path: String,
    pub size: u64,
    /// None if it was not ready. Such a file never counts as changed.
    pub hash_hex: Option<String>,
}

/// What became of a chosen file meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderPickStateDto {
    Good,
    /// Its owner has not read it yet. It can be got with a later list.
    NotReady,
    /// It is on this computer or on its way.
    Taken,
    Changed,
    /// Or its folder is no longer shared.
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChosenStateDto {
    Looking,
    /// It waits for the person.
    Reviewed,
    /// As `reason` says.
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WideDto {
    Home,
    Disk,
}

/// The folder that the person has chosen and not shared yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenFolderDto {
    pub state: ChosenStateDto,
    pub name: String,
    pub files: u64,
    pub bytes: u64,
    pub left_out: LeftOutDto,
    /// More than the person may mean.
    pub wide: Option<WideDto>,
    pub reason: Option<String>,
    /// What to say before the person shares it, in whole sentences.
    pub warnings: Vec<String>,
}

/// How many files and folders are not shared, by the reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOutDto {
    pub own: u32,
    pub hidden: u32,
    pub libraries: u32,
    pub links: u32,
    pub disks: u32,
    pub names: u32,
    pub special: u32,
    /// Another program is still loading them.
    pub unfinished: u32,
    pub unread: u64,
}

pub(super) type Shares = Result<Option<Vec<SharedFolderDto>>, String>;

pub(super) fn view(
    node: &Node,
    shares: Shares,
    previous: Option<&FoldersDto>,
) -> Result<FoldersDto, Ended> {
    let shared = match shares {
        Ok(shared) => shared,
        Err(error) => {
            if let Some(ended) = node.ended() {
                return Err(ended);
            }
            tracing::error!(error, "read the shared folders");
            // A failed read cannot tell us that a share has gone away.
            if let Some(previous) = previous {
                return Ok(previous.clone());
            }
            None
        }
    };
    let [asked, waited] = node.files_asked_for();
    let spots = |files: BTreeSet<(ShareKey, String)>| {
        let spot = |(key, path)| FolderSpotDto {
            share: share_text(&key),
            path,
        };
        files.into_iter().map(spot).collect()
    };
    Ok(FoldersDto {
        known: shared.is_some(),
        can: FoldersCanDto {
            // Only where the walk checks identity and location on open handles.
            share: cfg!(any(target_os = "linux", target_os = "macos", windows)),
            load: true,
            follow: true,
            // Where the player is.
            watch: cfg!(any(unix, all(windows, feature = "windows-films"))),
        },
        new_files: (shared.iter().flatten()).fold(0, |sum, f| sum.saturating_add(f.new_files)),
        shared: shared.unwrap_or_default(),
        chosen: node.first_look().map(chosen),
        asked: spots(asked),
        waited: spots(waited),
    })
}

/// Every folder that is shared now. None until that is known.
pub(super) fn shared(node: &Node) -> Shares {
    let Some(shares) = node.shares_in_order().map_err(|e| format!("{e:#}"))? else {
        return Ok(None);
    };
    let own = node.own_folders().map_err(|e| format!("{e:#}"))?;
    let mut own: BTreeMap<_, _> = own.into_iter().map(own_folder).collect();
    let mut follows = follows(node)?;
    let shared = shares.into_iter().map(|share| {
        let new_files = number(share.listed().new_files());
        let (state, list) = (&share.known.state, share.known.state.list);
        let (list_file, list_reason) = why(share.why.as_ref());
        SharedFolderDto {
            share: share_text(&share.key),
            name: clean_name(&state.name),
            member_id_hex: hex::encode(share.known.member.as_bytes()),
            device_hex: hex::encode(state.device.as_bytes()),
            mine: share.mine,
            files: list.map(|list| list.files),
            bytes: list.map_or(0, |list| list.bytes),
            changed_ms: list.map_or(state.stamp_ms, |list| list.stamp_ms),
            list: share.known.list.into(),
            list_file,
            list_reason,
            new_files,
            newer: state.newer,
            own: own.remove(&share.key),
            follows: follows.remove(&share.key).unwrap_or_default(),
        }
    });
    Ok(Some(shared.collect()))
}

fn follows(node: &Node) -> Result<BTreeMap<ShareKey, Vec<FollowDto>>, String> {
    let all = node.follows().map_err(|e| format!("{e:#}"))?;
    let uses = if all.is_empty() {
        BTreeMap::new()
    } else {
        node.folder_uses()
    };
    let mut follows: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (follow, target, problem) in all {
        let key = (follow.chat, follow.share);
        let inside = uses.iter().filter(|((share, path), (row, _))| {
            *share == key
                && is_below(path, &follow.path)
                && FolderUse::of(&row.key).is_some_and(|of| of.followed)
        });
        let (saved, open): (Vec<_>, Vec<_>) = inside.partition(|(_, (row, _))| is_saved(row));
        follows.entry(key).or_default().push(FollowDto {
            path: follow.path,
            only_later: follow.only_later,
            target,
            target_gone: problem.is_some(),
            saved: number(saved.len()),
            open: number(open.len()),
        });
    }
    Ok(follows)
}

/// What the open views show. An answer is absent if `before` has it.
pub(super) fn answers(
    now: &Answers,
    before: Option<&Answers>,
    names: &Directory,
) -> Vec<FolderViewDto> {
    let views = now.iter().map(|(key, now)| {
        let same = before
            .and_then(|before| before.get(key))
            .is_some_and(|before| Arc::ptr_eq(before, now));
        FolderViewDto {
            key: key.clone(),
            answer: (!same).then(|| answer_dto(now, names)),
        }
    });
    views.collect()
}

pub(super) fn same(a: &Answers, b: &Answers) -> bool {
    a.len() == b.len() && (a.iter().zip(b)).all(|((k, a), (l, b))| k == l && Arc::ptr_eq(a, b))
}

pub(super) type Answers = BTreeMap<String, Arc<Answer>>;

fn answer_dto(now: &Answer, names: &Directory) -> FolderAnswerDto {
    let kinds = now.kinds.iter().map(|(kind, files)| KindCountDto {
        kind: (*kind).into(),
        files: number(*files),
    });
    let folders = now.folders.iter().map(|inside| FolderInsideDto {
        share: share_text(&inside.share),
        path: inside.path.clone(),
        files: number(inside.files),
        bytes: inside.bytes,
        date_ms: inside.date_ms,
        here: number(inside.here),
        new_files: number(inside.new_files),
        can_get: number(inside.can_get),
        first: inside.first,
    });
    let rows = now.rows.iter().map(|row| FolderFileDto {
        share: share_text(&row.share),
        path: row.file.path.clone(),
        kind: kind_of(&row.file.path).into(),
        size: row.file.size,
        hash_hex: row.file.hash.map(|hash| hex::encode(hash.as_bytes())),
        date_ms: row.file.date_ms,
        newer: row.newer,
        change: row.change.map(|change| match change {
            Change::Added => FileChangeDto::Added,
            Change::Changed => FileChangeDto::Changed,
            Change::Gone => FileChangeDto::Gone,
        }),
        own: row.own,
        older_here: row.older_here,
        file: (row.used.clone()).map(|(used, state)| file(used, state, names)),
    });
    let missing = now.missing.iter().map(|(share, list, state)| {
        let (list_file, list_reason) = why(state.as_ref());
        MissingListDto {
            share: share_text(share),
            list: (*list).into(),
            list_file,
            list_reason,
        }
    });
    let lists = now.lists.iter().map(|(share, hash)| ListSeenDto {
        share: share_text(share),
        hash_hex: hex::encode(hash.as_bytes()),
    });
    FolderAnswerDto {
        question: (&now.question).into(),
        gone: now.gone,
        files: number(now.files),
        bytes: now.bytes,
        can_get: number(now.can_get),
        kinds: kinds.collect(),
        folders: folders.collect(),
        rows: rows.collect(),
        missing: missing.collect(),
        lists: lists.collect(),
    }
}

fn number(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn why(state: Option<&FileState>) -> (Option<FileStateDto>, Option<String>) {
    let (word, reason) = state.map(file_state).unzip();
    (word, reason.flatten())
}

impl From<ListState> for FolderListDto {
    fn from(list: ListState) -> Self {
        match list {
            ListState::None => Self::None,
            ListState::NotHere => Self::NotHere,
            ListState::Here => Self::Here,
            ListState::Older => Self::Older,
            ListState::Unreadable => Self::Unreadable,
        }
    }
}

/// Both ways, so that a word that is missing on one side does not compile.
macro_rules! same_words {
    ($here:ty, $there:ty: $($word:ident),+) => {
        impl From<$here> for $there {
            fn from(word: $here) -> Self {
                match word { $(<$here>::$word => Self::$word),+ }
            }
        }
        impl From<$there> for $here {
            fn from(word: $there) -> Self {
                match word { $(<$there>::$word => Self::$word),+ }
            }
        }
    };
}
same_words!(FolderPlaceDto, Place: WhatsNew, All, Here);
same_words!(FileKindDto, Kind: Film, Music, Picture, Document, Other);
same_words!(FolderOrderDto, Order: Name, Size, Date);
same_words!(FolderPickStateDto, PickState: Good, NotReady, Taken, Changed, Gone);

impl From<&Question> for FolderQuestionDto {
    fn from(asked: &Question) -> Self {
        Self {
            place: asked.place.into(),
            share: asked.share.as_ref().map(share_text),
            path: asked.path.clone(),
            words: asked.words.clone(),
            kind: asked.kind.map(Into::into),
            not_here: asked.not_here,
            order: asked.order.into(),
            descending: asked.descending,
        }
    }
}

impl TryFrom<FolderQuestionDto> for Question {
    type Error = String;
    fn try_from(asked: FolderQuestionDto) -> Result<Self, String> {
        Ok(Self {
            place: asked.place.into(),
            share: asked.share.as_deref().map(share_key).transpose()?,
            path: asked.path,
            words: asked.words,
            kind: asked.kind.map(Into::into),
            not_here: asked.not_here,
            order: asked.order.into(),
            descending: asked.descending,
        })
    }
}

fn pick(picked: FolderPickDto) -> Result<Pick, String> {
    let hash = picked.hash_hex.as_deref().map(blob_hash).transpose()?;
    Ok(Pick {
        key: share_key(&picked.share)?,
        path: picked.path,
        size: picked.size,
        hash,
    })
}

fn blob_hash(hash: &str) -> Result<BlobHash, String> {
    Ok(BlobHash::from_bytes(parse_hex32("hash", hash)?))
}

fn own_folder(own: OwnFolder) -> (ShareKey, OwnFolderDto) {
    let (look, found, left) = match own.look {
        Look::Looking { files } => (LookDto::Looking, files as u64, 0),
        Look::Reading { left } => (LookDto::Reading, 0, left),
        Look::Quiet => (LookDto::Quiet, 0, 0),
        Look::Away => (LookDto::Away, 0, 0),
    };
    let folder = OwnFolderDto {
        place: own.share.root,
        looked_ms: own.share.looked_ms,
        look,
        found,
        unread: (left + own.unread) as u64,
        written: own.written,
        problem: own.problem,
        silent: own.silent,
    };
    ((own.share.chat, own.share.share), folder)
}

fn chosen(look: FirstLook) -> ChosenFolderDto {
    let empty = ChosenFolderDto {
        state: ChosenStateDto::Looking,
        name: String::new(),
        files: 0,
        bytes: 0,
        left_out: LeftOutDto::default(),
        wide: None,
        reason: None,
        warnings: Vec::new(),
    };
    match look {
        FirstLook::Looking { files } => ChosenFolderDto {
            files: files as u64,
            ..empty
        },
        FirstLook::Refused(reason) => ChosenFolderDto {
            state: ChosenStateDto::Refused,
            reason: Some(reason),
            ..empty
        },
        FirstLook::Reviewed(review) => ChosenFolderDto {
            state: ChosenStateDto::Reviewed,
            warnings: review.warnings,
            name: review.name,
            files: review.files,
            bytes: review.bytes,
            left_out: LeftOutDto {
                own: review.left_out.own,
                hidden: review.left_out.hidden,
                libraries: review.left_out.libraries,
                links: review.left_out.links,
                disks: review.left_out.disks,
                names: review.left_out.names,
                special: review.left_out.special,
                unfinished: review.left_out.unfinished,
                unread: review.unread,
            },
            wide: review.wide.map(|wide| match wide {
                Wide::Home => WideDto::Home,
                Wide::Disk => WideDto::Disk,
            }),
            ..empty
        },
    }
}

fn share_text((chat, share): &ShareKey) -> String {
    hex::encode([chat.as_bytes(), &share[..]].concat())
}

/// The chat and the item of a share, as one word.
fn share_key(share: &str) -> Result<ShareKey, String> {
    let both = hex::decode(share).map_err(|_| "bad share")?;
    let (chat, item) = both.split_first_chunk().ok_or("bad share")?;
    decode_chat_item_key(item).ok_or("bad share")?;
    Ok((AudienceId::from_bytes(*chat), item.to_vec()))
}

/// The name of a film in a shared folder, for every call that takes a file or
/// the film of a room. Without a hash it is one that only the device where the
/// file lies can play, straight from there, and it has no room.
#[frb(sync)]
pub fn folder_film_key(
    share: String,
    path: String,
    hash_hex: Option<String>,
) -> Result<FileKeyDto, String> {
    let (chat, item) = share_key(&share)?;
    let key = match hash_hex {
        Some(hash) => folder_film(chat, &item, blob_hash(&hash)?),
        None => unread_film(chat, &item, &path),
    };
    Ok(FileKeyDto {
        chat_id_hex: hex::encode(chat.as_bytes()),
        feature: FeatureDto::Folders,
        item: hex::encode(key.item),
        part: key.part,
    })
}

/// All views that are open now, instead of those before. The frames bring
/// their answers, and new ones when something changes.
pub fn do_show_folder_views(session_id: u64, views: Vec<FolderViewAskDto>) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let asked = views.into_iter().map(|view| {
        let asked = Asked {
            question: view.question.try_into()?,
            limit: usize::try_from(view.limit).unwrap_or(usize::MAX),
        };
        Ok((view.key, asked))
    });
    let asked = asked.collect::<Result<_, String>>()?;
    rt.node.show_folder_views(asked);
    Ok(())
}

/// Every file that fits the question and is not here, also those that no page
/// has shown and those that are not ready yet.
pub fn do_pick_folder_files(
    session_id: u64,
    question: FolderQuestionDto,
) -> Result<Vec<FolderPickDto>, ApiError> {
    let rt = get_session(session_id)?;
    let picks = rt.node.pick_folder_files(&question.try_into()?);
    let picks = picks.map_err(|e| format!("{e:#}"))?.into_iter();
    let picks = picks.map(|pick| FolderPickDto {
        share: share_text(&pick.key),
        path: pick.path,
        size: pick.size,
        hash_hex: pick.hash.map(|hash| hex::encode(hash.as_bytes())),
    });
    Ok(picks.collect())
}

/// How it stands with the chosen files, in their order.
pub fn do_check_folder_picks(
    session_id: u64,
    picks: Vec<FolderPickDto>,
) -> Result<Vec<FolderPickStateDto>, ApiError> {
    let rt = get_session(session_id)?;
    let picks = picks.into_iter().map(pick).collect::<Result<Vec<_>, _>>()?;
    let states = rt.node.check_folder_picks(&picks);
    let states = states.map_err(|e| format!("{e:#}"))?;
    Ok(states.into_iter().map(Into::into).collect())
}

/// Get these files, those of one folder together. Of a file that is here in
/// another version, the new one comes beside it. What is not `Good` in the
/// answer is not fetched.
pub async fn do_get_folder_files(
    session_id: u64,
    picks: Vec<FolderPickDto>,
) -> Result<Vec<FolderPickStateDto>, ApiError> {
    let rt = get_session(session_id)?;
    let picks = picks.into_iter().map(pick).collect::<Result<_, _>>()?;
    let states = rt.node.get_folder_files(picks).await;
    let states = states.map_err(|e| format!("{e:#}"))?;
    Ok(states.into_iter().map(Into::into).collect())
}

/// Follow a folder, or one inside it.
pub async fn do_follow_folder(
    session_id: u64,
    share: String,
    path: String,
    only_later: bool,
) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let followed = rt.node.follow_folder(share_key(&share)?, path, only_later);
    Ok(followed.await.map_err(|e| format!("{e:#}"))?)
}

/// Saved files stay.
pub fn do_stop_follow(session_id: u64, share: String, path: String) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let stopped = runtime().block_on(rt.node.stop_follow(share_key(&share)?, path));
    Ok(stopped.map_err(|e| format!("{e:#}"))?)
}

/// The person has seen these lists. One that came since stays new.
pub fn do_mark_folders_seen(session_id: u64, lists: Vec<ListSeenDto>) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let seen = lists.into_iter().map(|seen| {
        let hash = blob_hash(&seen.hash_hex)?;
        Ok((share_key(&seen.share)?, hash))
    });
    let seen = seen.collect::<Result<_, String>>()?;
    let marked = runtime().block_on(rt.node.mark_folders_seen(seen));
    Ok(marked.map_err(|e| format!("{e:#}"))?)
}

/// So much can be saved in the usual folder. None if its disk does not say.
pub async fn do_folder_room(session_id: u64) -> Result<Option<u64>, ApiError> {
    let rt = get_session(session_id)?;
    Ok(rt.node.folder_room().await)
}

/// Lalia saves files in `downloads`. Its own folders are looked through once
/// that is known, and no folder can be shared before.
pub fn do_start_folders(session_id: u64, downloads: String) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let started = runtime().block_on(rt.node.start_folders(downloads));
    Ok(started.map_err(|e| e.to_string())?)
}

/// Look through a folder. The frames tell what comes of it. False if another
/// one waits for an answer of the person.
pub fn do_choose_folder(
    session_id: u64,
    chat_id_hex: String,
    path: String,
) -> Result<bool, ApiError> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    Ok(rt.node.choose_folder(chat, path.into()))
}

pub fn do_cancel_choice(session_id: u64) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let cancelled = runtime().block_on(rt.node.cancel_choice());
    Ok(cancelled.map_err(|e| e.to_string())?)
}

/// Share the folder that was looked through.
pub fn do_share_folder(session_id: u64, action_id: String) -> Result<AnswerDto, ApiError> {
    let rt = get_session(session_id)?;
    let shared = runtime().block_on(rt.node.share_folder(action_id));
    Ok(answer(&rt, shared.map_err(|e| e.to_string())?))
}

pub fn do_stop_folder(
    session_id: u64,
    share: String,
    action_id: String,
) -> Result<AnswerDto, ApiError> {
    let rt = get_session(session_id)?;
    let (chat, share) = share_key(&share)?;
    let stopped = runtime().block_on(rt.node.stop_folder(chat, share, action_id));
    Ok(answer(&rt, stopped.map_err(|e| e.to_string())?))
}

fn answer(rt: &SessionRuntime, outcome: CommandOutcome<FoldersRefuse>) -> AnswerDto {
    match outcome {
        CommandOutcome::Done {
            device,
            event_id,
            nr,
            ..
        } => {
            let entry = MessageRef { device, event_id };
            AnswerDto {
                state_rev: *rt.node.watch_state().borrow(),
                item: Some(hex::encode(chat_item_key(entry))),
                entry: Some(message_id(entry)),
                nr: Some(nr),
                refusal: None,
                reason: String::new(),
            }
        }
        CommandOutcome::Refused(refusal) => refused(rt, refusal),
    }
}

/// Look through an own folder again, from the front.
pub fn do_look_again(session_id: u64, share: String) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    rt.node.look_again(share_key(&share)?);
    Ok(())
}

/// Wait for a file that its owner has not read yet, since a click on Play or
/// "Watch together". Ends with the hash, and with null if there is no such file
/// any more or `do_cancel_wait` was called.
pub async fn do_wait_for_file(
    session_id: u64,
    file: FolderSpotDto,
) -> Result<Option<String>, ApiError> {
    let rt = get_session(session_id)?;
    let waited = rt.node.wait_for_file(share_key(&file.share)?, file.path);
    Ok(match waited.await.map_err(|e| e.to_string())? {
        Waited::Ready(hash) => Some(hex::encode(hash.as_bytes())),
        Waited::Unreadable => return Err(ApiError::Other("This file could not be read.".into())),
        Waited::Gone | Waited::Cancelled => None,
    })
}

#[frb(sync)]
pub fn do_cancel_wait(session_id: u64, file: FolderSpotDto) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    rt.node.cancel_wait(share_key(&file.share)?, file.path);
    Ok(())
}

/// Get a file as soon as its owner has read it, or no more. A restart keeps it.
pub async fn do_get_when_ready(
    session_id: u64,
    file: FolderSpotDto,
    on: bool,
) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let asked = rt
        .node
        .get_when_ready(share_key(&file.share)?, file.path, on);
    Ok(asked.await.map_err(|e| e.to_string())?)
}

/// Whether everybody could see a file that is saved in this folder.
/// The disk of the folder may never answer.
pub async fn is_in_shared_folder(session_id: u64, folder: String) -> Result<bool, ApiError> {
    let rt = get_session(session_id)?;
    let inside = rt.node.is_in_shared_folder(folder.into()).await;
    Ok(inside.map_err(|e| e.to_string())?)
}
