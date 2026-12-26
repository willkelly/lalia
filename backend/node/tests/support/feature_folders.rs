//! Shared folders in the common histories. The model reads the entries, never
//! the registered feature.
use super::chat::plain;
use super::*;
use lalia_node::{FolderList, FolderState, FoldersCommand, FoldersFeature, FoldersRefuse};
use lalia_proto::folders::FoldersPayload;
use lalia_proto::ids::BlobHash;
use lalia_proto::wire::decode;

use FoldersPayload::{List, Share, Stop};

#[derive(Clone)]
pub struct Request {
    pub chat: AudienceId,
    pub payload: FoldersPayload,
    pub base: Option<saved::Base>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub stopped: bool,
    pub state: FolderState,
}

struct Folder {
    state: FolderState,
    /// The latest time of what only the creator may write, and of the lists of
    /// each person for each device. Ignored ones count.
    chain: i64,
    listed: BTreeMap<(AuthorId, DeviceId), i64>,
}

impl Folder {
    fn row(&self) -> Row {
        Row {
            stopped: self.state.stopped,
            state: self.state.clone(),
        }
    }
}

fn item(id: MessageRef) -> Vec<u8> {
    personal::key((FeatureLabel::Folders, id))
}

/// What only a later version can write: the share that it changes, and when.
/// Without a share it has a row of its own.
fn later(value: &[u8]) -> Option<(Option<MessageRef>, i64)> {
    let Ok(payload) = decode::<FoldersPayload>(value) else {
        let (at, share) = plain::unknown_body(value);
        return Some((share, at.unwrap_or(0)));
    };
    let half = value.ends_with(plain::MUST_KNOW);
    half.then(|| (target(&payload), payload.stamp_ms()))
}

fn target(payload: &FoldersPayload) -> Option<MessageRef> {
    match payload {
        Share { .. } => None,
        List { share, .. } | Stop { share, .. } => Some(*share),
    }
}

fn stamped(payload: &FoldersPayload, stamp: i64) -> FoldersPayload {
    let mut payload = payload.clone();
    match &mut payload {
        Share { stamp_ms, .. } | List { stamp_ms, .. } | Stop { stamp_ms, .. } => *stamp_ms = stamp,
    }
    payload
}

fn folders(tape: &Inputs) -> BTreeMap<Id, Folder> {
    folders_in(tape, Order::Signed)
}

fn folders_in(tape: &Inputs, order: Order) -> BTreeMap<Id, Folder> {
    let all = || of_feature(tape, FeatureLabel::Folders);
    let mut entries: Vec<_> = all()
        .filter(|(_, _, bytes)| later(bytes).is_none())
        .map(|((chat, id), _, bytes)| {
            let payload: FoldersPayload = decode(bytes).unwrap();
            (payload.stamp_ms(), id, chat, payload)
        })
        .collect();
    entries.sort_by_key(|(stamp, id, ..)| (*stamp, order.rank(*id)));
    let mut folders = BTreeMap::new();
    for (stamp, id, chat, payload) in &entries {
        if let Share { name, .. } = payload {
            let state = FolderState {
                author: fixture_author(id.device),
                device: id.device,
                name: name.clone(),
                list: None,
                stopped: false,
                stamp_ms: *stamp,
                newer: false,
            };
            let folder = Folder {
                state,
                chain: *stamp,
                listed: BTreeMap::new(),
            };
            folders.insert((*chat, *id), folder);
        }
    }
    // The lists first: nothing brings a stopped folder back.
    for (stamp, id, chat, payload) in &entries {
        let List {
            share,
            hash,
            size,
            files,
            bytes,
            device,
            ..
        } = payload
        else {
            continue;
        };
        let Some(folder) = folders.get_mut(&(*chat, *share)) else {
            continue;
        };
        let author = fixture_author(id.device);
        folder.listed.insert((author, *device), *stamp);
        let of_the_folder = author == folder.state.author && *device == share.device;
        if of_the_folder {
            folder.state.list = (id.device == share.device).then_some(FolderList {
                hash: *hash,
                size: *size,
                files: *files,
                bytes: *bytes,
                stamp_ms: *stamp,
            });
        }
    }
    for (stamp, id, chat, payload) in &entries {
        if let Stop { share, .. } = payload
            && let Some(folder) = folders.get_mut(&(*chat, *share))
            && fixture_author(id.device) == folder.state.author
        {
            folder.chain = folder.chain.max(*stamp);
            folder.state.stopped = true;
            folder.state.name.clear();
            folder.state.list = None;
        }
    }
    for ((chat, _), _, bytes) in all() {
        if let Some((Some(share), _)) = later(bytes)
            && let Some(folder) = folders.get_mut(&(chat, share))
        {
            folder.state.newer = true;
        }
    }
    folders
}

impl EncodeRequest for FoldersFeature {
    type Request = Request;
    fn action(req: &Request) -> Action {
        let operation = match req.payload {
            Share { .. } => "share",
            List { .. } => "list",
            Stop { .. } => "stop",
        };
        (req.chat, operation.into(), "exchange".into())
    }
    fn request(req: &Request) -> CommandRequest<FoldersCommand> {
        let command = match req.payload.clone() {
            Share { name, .. } => FoldersCommand::Share { name },
            List {
                share,
                hash,
                size,
                files,
                bytes,
                ..
            } => FoldersCommand::List {
                share,
                hash,
                size,
                files,
                bytes,
            },
            Stop { share, .. } => FoldersCommand::Stop { share },
        };
        with_base(
            CommandRequest {
                chat: req.chat,
                action_id: "exchange".into(),
                explicit_event_id: None,
                command,
                base_nr: None,
                base_fingerprint: None,
            },
            &req.base,
        )
    }
    fn base_mut(req: &mut Request) -> &mut Option<saved::Base> {
        &mut req.base
    }
    fn refusal(reason: FoldersRefuse) -> saved::Refusal {
        match reason {
            FoldersRefuse::Stopped => saved::Refusal::Deleted,
            FoldersRefuse::NotYours => saved::Refusal::NotCreator,
            FoldersRefuse::Missing | FoldersRefuse::Encoding => {
                panic!("unexpected feature refusal {reason:?}")
            }
        }
    }
}

names!(COMMANDS, name_command, FoldersCommand, {
    FoldersCommand::Share { .. } => "share",
    FoldersCommand::List { .. } => "list",
    FoldersCommand::Stop { .. } => "stop",
});
impl Exchange for FoldersFeature {
    const NEVER: &'static [(&'static str, &'static str)] = &[
        ("fold:slot", "a folder has no Slot"),
        (
            "tie:order",
            "only the sharing device lists; a stop always wins",
        ),
    ];
    const COMMANDS: &'static [&'static str] = COMMANDS;
    const RULES: &'static [CommandRule] = {
        use Reference::Change;
        &[
            rule("share", Reference::New, &["name"]),
            rule(
                "list",
                Change(Writers::Device, Deleted::Refuse),
                &["hash", "size", "files", "bytes", "share"],
            ),
            rule("stop", Change(Writers::Author, Deleted::Allow), &["share"]),
        ]
    };
    fn command(command: &FoldersCommand) -> &'static str {
        name_command(command)
    }
    /// Only the person who shares a folder can change it.
    fn has_item_for([one, other]: [AuthorId; 2]) -> bool {
        one == other
    }
    fn choose(
        mut pick: Pick,
        chat: AudienceId,
        _: &[AudienceId],
        seen: &Inputs,
        by: Writer,
    ) -> Request {
        let writer = by.id.unwrap().device;
        let kind = pick.next(8);
        // Mostly what the writer may do, but also what is refused.
        let any = pick.next(4) == 0;
        let pool = folders(seen)
            .into_iter()
            .filter(|((c, id), folder)| {
                *c == chat
                    && (any
                        || match kind {
                            2..=5 => id.device == writer && !folder.state.stopped,
                            _ => folder.state.author == by.author,
                        })
            })
            .map(|((_, id), _)| id)
            .collect();
        let share = pick.target(pool, writer);
        let n = u8::try_from(pick.next(200)).unwrap();
        let payload = match (kind, share) {
            (2..=5, Some(share)) => List {
                stamp_ms: 0,
                share,
                hash: BlobHash::from_bytes([n; 32]),
                size: n.into(),
                files: (n / 2).into(),
                bytes: u64::from(n) * 1_000,
                device: writer,
            },
            (6 | 7, Some(share)) => Stop { stamp_ms: 0, share },
            _ => Share {
                stamp_ms: 0,
                name: format!("folder {n}"),
            },
        };
        Request {
            chat,
            payload,
            base: None,
        }
    }
    fn again(fact: &Fact<Payload>, changed: bool) -> Request {
        let mut payload = decode(&fact.value).unwrap();
        match &mut payload {
            Share { name, .. } if changed => name.push_str(" again"),
            List { files, .. } if changed => *files += 1,
            Share { .. } | List { .. } | Stop { .. } => {}
        }
        Request {
            chat: fact.id.0,
            payload,
            base: None,
        }
    }
    fn others(req: &Request) -> Vec<(&'static str, Request, bool)> {
        let with = |part, change: fn(&mut FoldersPayload)| {
            let mut other = req.clone();
            change(&mut other.payload);
            (part, other, false)
        };
        let target = || {
            with("share", |p| match p {
                List { share, .. } | Stop { share, .. } => change_target(share),
                Share { .. } => unreachable!(),
            })
        };
        // The time and the device are not the person's words.
        match req.payload {
            Share { .. } => vec![with("name", |p| {
                if let Share { name, .. } = p {
                    name.push_str(" other");
                }
            })],
            List { .. } => vec![
                with("hash", |p| {
                    if let List { hash, .. } = p {
                        *hash = BlobHash::from_bytes([201; 32]);
                    }
                }),
                with("size", |p| {
                    if let List { size, .. } = p {
                        *size += 1;
                    }
                }),
                with("files", |p| {
                    if let List { files, .. } = p {
                        *files += 1;
                    }
                }),
                with("bytes", |p| {
                    if let List { bytes, .. } = p {
                        *bytes += 1;
                    }
                }),
                target(),
            ],
            Stop { .. } => vec![target()],
        }
    }
    fn propose_by(tape: &Inputs, req: &Request, by: Writer) -> Proposal {
        use saved::{Rule, Target};
        let id = by.id.unwrap();
        let folders = folders(tape);
        let key = |share| Key(req.chat, Self::LABEL, item(share));
        let share = target(&req.payload);
        let folder = share.and_then(|share| folders.get(&(req.chat, share)));
        let target = match (share, folder) {
            (None, _) => Target::New,
            (Some(_), None) => Target::Missing,
            (Some(share), Some(folder)) => Target::Item {
                creator: match req.payload {
                    List { .. } => share.device == id.device,
                    Share { .. } | Stop { .. } => folder.state.author == by.author,
                },
                deleted: folder.state.stopped,
            },
        };
        let rule = match req.payload {
            Share { .. } => {
                let here = folders.iter().filter(|((chat, _), _)| *chat == req.chat);
                let places = here.map(|(_, folder)| folder.state.stamp_ms);
                Rule::Follow(saved::top(by.now, places))
            }
            List { .. } => {
                let mine = (by.author, id.device);
                Rule::Beat(folder.and_then(|f| f.listed.get(&mine).copied()))
            }
            Stop { .. } => Rule::Beat(folder.map(|f| f.chain)),
        };
        let next = saved::stamp(by.now, rule);
        let stamp = next.unwrap_or(saved::MAX_STAMP);
        Proposal {
            key: share.map_or_else(|| Key(req.chat, Self::LABEL, Vec::new()), key),
            base: req.base,
            original: req.base.as_ref().and_then(|(n, _)| {
                tape.base(&key(share?), *n)?;
                let before = self::folders(&tape.prefix(*n));
                let row = before.get(&(req.chat, share?))?.row();
                let time = row.state.stamp_ms;
                Some(Self::view_fingerprint(&lalia_node::ItemRowView {
                    status: if row.stopped {
                        ItemStatus::Deleted
                    } else {
                        ItemStatus::Shown
                    },
                    stamp: time,
                    time,
                    after: None,
                    unread: 0,
                    count: None,
                    changed: 0,
                    data: encode(&row.state).unwrap(),
                    text: None,
                }))
            }),
            target,
            creator_only: share.is_some(),
            allow_deleted: matches!(req.payload, Stop { .. }),
            content: encode(&stamped(&req.payload, 0)).unwrap(),
            write: Fact {
                id: (req.chat, id),
                item: Some(key(share.unwrap_or(id))),
                value: encode(&stamped(&req.payload, stamp)).unwrap(),
            },
            stamp,
            write_error: next.is_none().then_some(saved::Refusal::StampOverflow),
        }
    }
}

impl Reader for FoldersFeature {
    type Row = Row;
    fn wire_stamp(_: MessageRef, payload: &[u8]) -> Option<i64> {
        let known = || decode::<FoldersPayload>(payload).unwrap().stamp_ms();
        Some(later(payload).map_or_else(known, |(_, at)| at))
    }
    fn row(r: &sql::Item, _: &[(Id, Key, Membership)]) -> Row {
        let state: FolderState = decode(&r.data).unwrap();
        assert_eq!(r.unread, 0);
        assert!(r.text.is_none() && r.parent.is_none());
        assert_eq!([r.place, r.stamp, r.time], [state.stamp_ms; 3]);
        Row {
            stopped: r.status == ItemStatus::Deleted,
            state,
        }
    }
    fn project_in(tape: &Inputs, _: Option<AuthorId>, order: Order) -> Projection<Row> {
        let mut rows = Items::new();
        for ((chat, id), folder) in folders_in(tape, order) {
            let key = Key(chat, Self::LABEL, item(id));
            rows.entry(chat).or_default().push((key, folder.row()));
        }
        for list in rows.values_mut() {
            list.sort_by_key(|(k, row)| (row.state.stamp_ms, k.clone()));
        }
        Projection {
            rows,
            unread: BTreeMap::new(),
        }
    }
    fn changes(fact: &Fact<Payload>) -> bool {
        match later(&fact.value) {
            Some((share, _)) => share.is_some(),
            None => target(&decode(&fact.value).unwrap()).is_some(),
        }
    }
    fn own_row(payload: &[u8]) -> Option<(NotShown, i64)> {
        let (share, at) = later(payload)?;
        share.is_none().then_some((NotShown::Newer, at))
    }
    fn later(payload: &[u8]) -> bool {
        later(payload).is_some()
    }
    fn creators_only(fact: &Fact<Payload>) -> bool {
        later(&fact.value).is_none() && matches!(decode(&fact.value), Ok(Stop { .. }))
    }
}
