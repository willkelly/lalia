//! A headless peer for trials with two programs (tool/two-computer-trial.py).
//! Tab-separated commands on stdin, JSON lines on stdout: one answer for
//! each command and one line for each frame of the app's update stream.
//! Closing stdin ends it, so losing the driver never leaves a process.
use lalia_api::api::files::*;
use lalia_api::api::folders::*;
use lalia_api::api::*;
use lalia_node::{
    ChatCommand, FeatureLabel, FoldersCommand, NoteCommand, PersonalCommand, builtin_features,
    service,
};
use lalia_proto::trust::Control;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::BufRead;
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "trial_peer/live.rs"]
mod live;
#[path = "trial_peer/records.rs"]
mod records;

type Result<T> = std::result::Result<T, String>;

/// The build that is handed out is kept and stands for its version for ever. What
/// it cannot be told to write is never tried with a later version.
enum Kind {
    /// The command below that writes it. The driver must use it.
    Written(&'static str),
    /// What it is, and why no command writes it.
    Not(&'static str, &'static str),
}
use Kind::{Not, Written};

/// Lists for each way to change something what `run` can do. A new one, or a
/// new field of a post, does not compile until it stands here.
macro_rules! kinds {
    ($($name:ident: $of:ty { $($pattern:pat => $kind:expr,)+ })+) => {$(
        const $name: &[Kind] = &[$($kind),+];
        const _: fn(&$of) = |change| match change { $($pattern => (),)+ };
    )+};
}

const UNUSED: &str = "no command of the app writes it";
const LISTS: &str = "Lalia writes it by itself after share-folder";
const ONE_DEVICE: &str = "only for a member's other devices, and each has one here";
const SERVICE: &str = "goes through the service; signer_props.rs tries the rosters";
const BRIDGE: &str = "goes through the service; service_props.rs tries the rosters";

kinds! {
    CHAT: ChatCommand {
        ChatCommand::Post { attachments: Some(_), .. } => Written("post-files"),
        ChatCommand::Post { link_preview: Some(_), .. }
        | ChatCommand::Edit { link_preview: Some(_), .. } => Not("link previews", UNUSED),
        ChatCommand::Post { requested_ms: Some(_), .. } => Not("posts with an old time", UNUSED),
        ChatCommand::Mirror { .. } | ChatCommand::Edit { origin: Some(_), .. } =>
            Not("messages from outside", "only a bridge writes them"),
        ChatCommand::Post { poll: Some(_), .. } => Written("poll"),
        ChatCommand::Post {
            label: lalia_node::PostLabel::NONE,
            text: _,
            reply_to: _,
            requested_ms: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: _,
            poll: None,
        } => Written("post"),
        ChatCommand::Post { .. } => Written("command-answer"),
        // The base is only asked before the edit is written.
        ChatCommand::Edit {
            target: _, text: _, link_preview: None, origin: None, base: _, mentioned_member_ids: _,
        } => Written("edit"),
        ChatCommand::Delete { .. } => Written("delete"),
        ChatCommand::React { target: _, emoji: _, desired: _ } => Written("react"),
        ChatCommand::Vote { target: _, choices: _ } => Written("vote"),
        ChatCommand::Close { target: _, closed: _ } => Written("close-poll"),
    }
    PERSONAL: PersonalCommand {
        PersonalCommand::SetAlert(..) => Not("alerts of a chat", ONE_DEVICE),
        PersonalCommand::SetDim(..) => Not("dimmed chats", ONE_DEVICE),
        PersonalCommand::MarkRead(..) => Not("read marks", ONE_DEVICE),
        PersonalCommand::SetDiscordMe(_) => Not("private Discord writer", ONE_DEVICE),
    }
    NOTES: NoteCommand {
        NoteCommand::New { text: _ } => Written("note"),
        NoteCommand::Edit { note: _, entries: _, at: _, out: _, text: _ } => Written("edit-note"),
        NoteCommand::Delete { note: _ } => Written("delete-note"),
        NoteCommand::Restore { note: _ } => Written("restore-note"),
    }
    FOLDERS: FoldersCommand {
        FoldersCommand::Share { .. } => Written("share-folder"),
        FoldersCommand::List { .. } => Not("the list of a shared folder", LISTS),
        FoldersCommand::Stop { .. } => Written("stop-folder"),
    }
    NETWORK: service::Change {
        service::Change::Create { .. } => Written("create-channel"),
        service::Change::Rename { .. } => Written("rename-channel"),
        service::Change::Archive { .. } => Written("archive-channel"),
        service::Change::Remove { .. } => Not("removing a member", SERVICE),
        service::Change::LetIn { .. } => Not("letting a member in again", SERVICE),
        service::Change::SetAdmin { .. } => Not("making an admin", SERVICE),
        service::Change::RemoveDevice { .. } => Not("removing a device", SERVICE),
        service::Change::Approve { .. } => Not("approving a device", SERVICE),
        service::Change::LetBridgeIn { .. } => Not("letting a bridge in", BRIDGE),
        service::Change::Mirror { .. } => Not("a bridge's channels", BRIDGE),
        service::Change::LetHouseIn { .. } => Not("letting House in", BRIDGE),
    }
    MEMBERSHIP: Control {
        Control::Attestation => Written("dm"),
        Control::Left(_) => Written("leave"),
        Control::Seal(_) | Control::Wrap(_) => Not("keys", "every post brings its own"),
    }
}

fn feature(label: FeatureLabel) -> Option<&'static [Kind]> {
    match label {
        FeatureLabel::Chat => Some(CHAT),
        FeatureLabel::Personal => Some(PERSONAL),
        FeatureLabel::Notes => Some(NOTES),
        FeatureLabel::Folders => Some(FOLDERS),
        FeatureLabel::App => Some(&[Not("shared App operation", UNUSED)]),
        FeatureLabel::Calendar
        | FeatureLabel::Bridge
        | FeatureLabel::Page
        | FeatureLabel::Unknown(_) => None,
    }
}

/// The commands that write something, and what none of them writes.
fn kinds() -> Result<String> {
    let mut all: Vec<_> = NETWORK.iter().chain(MEMBERSHIP).collect();
    for ops in builtin_features() {
        let missing = || format!("no kinds are listed for {:?}", ops.label);
        all.extend(feature(ops.label).ok_or_else(missing)?);
    }
    let written = all.iter().filter_map(|kind| match kind {
        Written(command) => Some(text(command)),
        Not(..) => None,
    });
    let not = all.iter().filter_map(|kind| match kind {
        Written(_) => None,
        Not(what, why) => Some(text(&format!("{what}: {why}"))),
    });
    Ok(format!(
        "{{\"written\":{},\"not\":{}}}",
        list(written),
        list(not)
    ))
}

fn now_ms() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_millis()).unwrap()
}

fn text(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => write!(out, "\\u{:04x}", u32::from(c)).unwrap(),
            c => out.push(c),
        }
    }
    out + "\""
}

fn opt<T: ToString>(value: Option<T>) -> String {
    value.map_or("null".to_owned(), |v| v.to_string())
}

fn list(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

/// Absent at a row without one, as in a version that knows no polls.
fn poll(poll: &PollBodyDto) -> String {
    let numbers = |n: &[u32]| list(n.iter().map(u32::to_string));
    format!(
        ",\"poll\":{{\"choices\":{},\"most\":{},\"closed\":{},\"seen\":{},\"newer\":{},\"votes\":{}}}",
        list(poll.choices.iter().map(|c| text(c))),
        poll.most,
        poll.closed,
        opt(poll.seen.as_deref().map(numbers)),
        poll.newer,
        list(poll.votes.iter().map(|v| format!(
            "[{},{}]",
            text(&v.member_endpoint),
            numbers(&v.choices)
        ))),
    )
}

/// Absent at a row without one, as polls are. The same on every device: how far
/// this one has them stands in the frame and in the answer to `files`.
fn named(files: &[FileRefDto]) -> String {
    let files = files.iter().zip(0..).map(|(file, part)| {
        let kind = match (file.width, file.height) {
            (Some(width), Some(height)) => format!("picture {width}x{height}"),
            _ => "file".to_owned(),
        };
        format!(
            "{{\"part\":{part},\"name\":{},\"size\":{},\"kind\":{}}}",
            text(&file.name),
            file.size,
            text(&kind),
        )
    });
    format!(",\"files\":{}", list(files))
}

/// A file that is kept, wanted or not sent yet. Any other is not here.
fn file(f: &FileDto) -> String {
    format!(
        "{{\"chat\":{},\"item\":{},\"part\":{},\"name\":{},\"state\":{},\"done\":{},\
         \"size\":{},\"from\":{},\"reason\":{},\"saved\":{}}}",
        text(&f.key.chat_id_hex),
        text(&f.key.item),
        f.key.part,
        text(&f.file.name),
        text(&format!("{:?}", f.state)),
        f.done,
        f.file.size,
        opt(f.from.as_deref().map(text)),
        opt(f.reason.as_deref().map(text)),
        opt(f.saved_path.as_deref().map(text)),
    )
}

/// What the driver waits for: the look at a chosen folder, and of each shared
/// one how many files came here by following it.
fn folders(f: &FoldersDto) -> String {
    let chosen = f.chosen.as_ref().map(|c| {
        let reason = c.reason.as_deref().unwrap_or_default();
        text(&format!("{:?} {reason}", c.state))
    });
    let shared = list(f.shared.iter().map(|s| {
        let saved: u32 = s.follows.iter().map(|follow| follow.saved).sum();
        format!("[{},{saved}]", text(&s.share))
    }));
    format!("{{\"chosen\":{},\"shared\":{shared}}}", opt(chosen))
}

/// A damaged row has only its place.
fn row(r: &ItemRowDto) -> String {
    let damaged = ChatBodyDto {
        command_package: None,
        can_erase: false,
        newer: false,
        text_newer: false,
        files: Vec::new(),
        text: String::new(),
        channels: Vec::new(),
        posted_ms: r.place,
        edited: false,
        reply_to: None,
        names_me: false,
        mention_version: None,
        mentioned_member_ids: None,
        answers_me: false,
        reactions: Vec::new(),
        outside: None,
        poll: None,
    };
    let body = r.body.chat.as_ref().unwrap_or(&damaged);
    let reactions = list(body.reactions.iter().map(|x| {
        format!(
            "[{},{},{}]",
            text(&x.emoji),
            list(x.authors.iter().map(|a| text(a))),
            list(x.member_endpoints.iter().map(|a| text(a))),
        )
    }));
    format!(
        "{{\"id\":{},\"device\":{},\"author\":{},\"mine\":{},\"client\":{},\
         \"delivered\":{},\"text\":{},\"posted\":{},\"clamped\":{},\"arrival\":{},\
         \"withdrawn\":{},\"edited\":{},\"package\":{},\"names_me\":{},\"reply\":{},\"reactions\":{reactions}{}{}}}",
        text(&r.id),
        text(&r.author_device_hex),
        text(&r.author),
        r.mine,
        opt(r.client_id.as_deref().map(text)),
        opt(r.delivered),
        text(&body.text),
        body.posted_ms,
        r.place,
        r.unread,
        r.status == RowStatusDto::Deleted,
        body.edited,
        opt(body
            .command_package
            .as_ref()
            .map(|bytes| text(&hex::encode(bytes)))),
        body.names_me,
        opt(body.reply_to.as_deref().map(text)),
        body.poll.as_ref().map(poll).unwrap_or_default(),
        if body.files.is_empty() {
            String::new()
        } else {
            named(&body.files)
        },
    )
}

/// The id is the one that the commands take.
fn note(r: &ItemRowDto) -> Result<String> {
    let body = r.body.note.as_ref().ok_or("a note without a body")?;
    Ok(format!(
        "{{\"id\":{},\"text\":{},\"changed\":{},\"withdrawn\":{},\"mine\":{},\"delivered\":{},\
         \"begun\":{},\"newer\":{},\"pieces\":{}}}",
        text(&r.id),
        text(&body.text),
        r.changed,
        r.status == RowStatusDto::Deleted,
        r.mine,
        opt(r.delivered),
        body.begun.is_some(),
        body.newer,
        list(body.pieces.iter().map(|p| text(&p.text))),
    ))
}

fn error(s: &StatusDto) -> Option<String> {
    let state = (s.state != StateDto::Ready).then_some(s.state)?;
    Some(format!(
        "{state:?} {}/{} {}",
        s.done,
        s.total,
        s.text.as_deref().unwrap_or_default()
    ))
}

/// Rows are printed when they first appear and whenever they change.
fn frame(f: &SessionFrameDto, seen: &mut HashMap<(String, String), String>) -> String {
    let c = &f.channels;
    let chats = list(c.channels.iter().map(|c| {
        format!(
            "{{\"id\":{},\"name\":{},\"kind\":{},\"archived\":{},\"unread\":{},\
             \"preparing\":{},\"unconfirmed\":{},\"unconfirmed_at_leave\":{},\"newer\":{}}}",
            text(&c.id_hex),
            text(&c.name),
            text(&c.kind),
            c.archived,
            opt(c.unread_count),
            opt(error(&c.status).as_deref().map(text)),
            c.unconfirmed,
            opt(c.unconfirmed_at_leave),
            c.needs_newer,
        )
    }));
    let people = list(c.network_names.iter().map(|d| {
        format!(
            "[{},{},{},{},{},{}]",
            text(&d.device_hex),
            text(&d.member_id_hex),
            opt(d.display_name.as_deref().map(text)),
            d.active,
            d.member_active,
            d.founder,
        )
    }));
    let windows = list(f.windows.iter().map(|w| {
        let changed = list(rows(w).iter().filter_map(|r| {
            let now = row(r);
            let key = (w.chat_id_hex.clone(), r.id.clone());
            let before = seen.insert(key, now.clone());
            (before.as_ref() != Some(&now)).then_some(now)
        }));
        format!(
            "{{\"chat\":{},\"size\":{},\"error\":{},\"changed\":{changed}}}",
            text(&w.chat_id_hex),
            rows(w).len(),
            opt(error(&w.status).as_deref().map(text)),
        )
    }));
    let pairs = |d: &[AudienceDeviceDto]| {
        list(d.iter().map(|d| {
            list(
                [&d.audience_id_hex, &d.device_hex]
                    .map(|s| text(s))
                    .into_iter(),
            )
        }))
    };
    format!(
        "{{\"t\":{},\"rev\":{},\"show\":{},\"online\":{},\"routes\":{},\"problem\":{},\
         \"waiting\":{},\"pending\":{},\"chats\":{chats},\"people\":{people},\"windows\":{windows},\
         \"rings\":{},\"alerts\":{}{}{}}}",
        now_ms(),
        f.state_rev,
        f.show_number,
        c.online,
        list(
            c.routes
                .iter()
                .map(|r| list([&r.device_hex, &r.path].map(|s| text(s)).into_iter()))
        ),
        opt(c.last_error.as_deref().map(text)),
        pairs(&c.waiting),
        pairs(&c.pending_readers),
        f.alerts.rings,
        list(
            f.alerts
                .chats
                .iter()
                .map(|a| format!("[{},{}]", text(&a.item), a.count))
        ),
        // Absent if they are as in the frame before.
        f.files.as_ref().map_or_else(String::new, |files| {
            format!(",\"files\":{}", list(files.iter().map(file)))
        }),
        f.folders.as_ref().map_or_else(String::new, |shared| {
            format!(",\"folders\":{}", folders(shared))
        }),
    )
}

fn err(e: impl ToString) -> String {
    e.to_string()
}

/// As in the app.
fn local_only() -> bool {
    std::env::var("LALIA_V2_LOCAL_ONLY").is_ok_and(|v| v == "1")
}

fn flag(s: &str) -> Result<bool> {
    s.parse().map_err(err)
}

#[derive(Default)]
struct Peer {
    session: u64,
    records: records::Trial,
    shows: u64,
    call: Option<live::Call>,
}

impl Peer {
    /// Reads frames as the app does.
    fn opened(&mut self, s: SessionOpenDto) -> Result<String> {
        self.session = s.session_id;
        if local_only() {
            self.records = records::Trial::open(&s);
        }
        let mut frames = App::open(self.session);
        std::thread::spawn(move || {
            let mut seen = HashMap::new();
            while let Some(f) = frames.next() {
                println!("{}", frame(&f, &mut seen));
            }
        });
        Ok(identity(&s))
    }

    fn committed(answer: std::result::Result<AnswerDto, ApiError>) -> Result<String> {
        let AnswerDto {
            state_rev,
            item,
            entry: _,
            nr: _,
            refusal,
            reason,
        } = answer.map_err(err)?;
        if refusal.is_some() {
            return Err(reason);
        }
        let id = opt(item.as_deref().map(text));
        Ok(format!("{{\"id\":{id},\"rev\":{state_rev}}}"))
    }

    /// Only the founder's own device signs. No service is asked here.
    fn changed(ask: std::result::Result<ChannelAskDto, ApiError>) -> Result<String> {
        Self::committed(ask.map(|ask| ask.answer))
    }

    fn post(
        &self,
        chat: &str,
        client: &str,
        body: &str,
        reply: &str,
        files: Vec<LookedFileDto>,
    ) -> Result<String> {
        let reply = (!reply.is_empty()).then(|| reply.to_owned());
        let (chat, client) = (chat.to_owned(), client.to_owned());
        let body = body.to_owned();
        Self::committed(do_send_post(
            self.session,
            chat,
            client,
            body.clone(),
            body,
            reply,
            files,
        ))
    }

    /// As in the app: each file waits first, then all go with the message. A
    /// picture whose place data cannot be removed is refused.
    fn post_files(&self, post: [&str; 4], paths: &[&str]) -> Result<String> {
        let [chat, client, body, reply] = post;
        let mut waiting = Vec::new();
        let added =
            paths.iter().try_for_each(|path| {
                let added = choose_file(self.session, chat.to_owned(), (*path).to_owned(), false);
                waiting.push(added.map_err(err)?.ok_or_else(|| {
                    format!("{path}: its place and camera data cannot be removed")
                })?);
                Ok(())
            });
        let files = waiting.clone();
        let sent = added
            .and_then(|()| looked(self.session, files).map_err(err))
            .and_then(|files| self.post(chat, client, body, reply, files));
        // A sent one waits no more. One of a refused or repeated message would.
        for draft in waiting {
            do_remove_draft_file(self.session, draft.number).map_err(err)?;
        }
        sent
    }

    /// The answer comes at once. How far it is, and under which name it was
    /// saved, comes with the frames and with `files`.
    fn want(&self, chat: &str, item: &str, part: &str, to: Option<&str>) -> Result<String> {
        let key = FileKeyDto {
            chat_id_hex: chat.to_owned(),
            feature: FeatureDto::Chat,
            item: item.to_owned(),
            part: part.parse().map_err(err)?,
        };
        let to = to.map(|folder| SaveToDto {
            folder: folder.to_owned(),
            is_own: false,
        });
        match wait(do_want_file(self.session, key, to)).map_err(err)? {
            true => Ok("null".to_owned()),
            false => Err("the message is not here or has no such file".to_owned()),
        }
    }

    fn window(&self, chat: &str, feature: FeatureDto) -> Result<WindowDto> {
        let request = WindowRequestDto {
            chat_id_hex: chat.to_owned(),
            feature,
            item: None,
            limit: u32::MAX,
            at: None,
        };
        let window = read_window(self.session, &request)?;
        error(&window.status).map_or(Ok(window), Err)
    }

    fn dump(&self, chat: &str) -> Result<String> {
        let window = self.window(chat, FeatureDto::Chat)?;
        Ok(list(rows(&window).iter().map(row)))
    }

    fn dump_notes(&self, chat: &str) -> Result<String> {
        let window = self.window(chat, FeatureDto::Notes)?;
        let notes = rows(&window).iter().map(note).collect::<Result<Vec<_>>>()?;
        Ok(list(notes.into_iter()))
    }

    fn run(&mut self, command: &[&str]) -> Result<String> {
        let id = self.session;
        let own = |s: &&str| (*s).to_owned();
        match command {
            ["ping"] => Ok("null".to_owned()),
            ["records", args @ ..] if local_only() => self.records.run(id, args),
            ["kinds"] => kinds(),
            ["live", args @ ..] => live::run(id, &mut self.call, args),
            ["create", dir, name] => {
                self.opened(create_profile(own(dir), own(name), local_only()).map_err(err)?)
            }
            ["open", dir] => self.opened(open_local_session(own(dir), local_only()).map_err(err)?),
            // Contacts no relay, for checks that stay on one machine.
            ["open-local", dir] => self.opened(open_local_session(own(dir), true).map_err(err)?),
            ["join", dir, join] => {
                self.opened(open_joined_session(own(dir), value(join)?, local_only()).map_err(err)?)
            }
            ["prepare", dir, name, join] => {
                let request = prepare_join(own(dir), own(name), None, value(join)?).map_err(err)?;
                Ok(format!(
                    "{{\"member\":{},\"request\":{}}}",
                    text(&request.member_id_hex),
                    packed(&request)?
                ))
            }
            ["admit", request] => packed(&admit_member_device(id, value(request)?).map_err(err)?),
            ["export"] => packed(&export_join(id).map_err(err)?),
            ["show", windows @ ..] => {
                let windows = windows.as_chunks::<2>().0.iter().map(|w| {
                    let limit = w[1].parse().map_err(err)?;
                    Ok(WindowRequestDto {
                        chat_id_hex: own(&w[0]),
                        feature: FeatureDto::Chat,
                        item: None,
                        limit,
                        at: None,
                    })
                });
                self.shows += 1;
                show_windows(id, self.shows, windows.collect::<Result<_>>()?, vec![])?;
                Ok(self.shows.to_string())
            }
            ["post", chat, client, body, reply] => self.post(chat, client, body, reply, vec![]),
            ["command-answer", chat, client, body, ""] => {
                Self::committed(App::command_answer(id, chat, client, body))
            }
            ["post-files", chat, client, body, reply, paths @ ..] if !paths.is_empty() => {
                self.post_files([chat, client, body, reply], paths)
            }
            ["get", chat, item, part] => self.want(chat, item, part, None),
            // Into a folder, under the file's name, or with a number after it.
            ["save", chat, item, part, folder] => self.want(chat, item, part, Some(folder)),
            // As the app does after each opening. Loaded files go there.
            ["start-folders", downloads] => do_start_folders(id, own(downloads))
                .map(|()| "null".to_owned())
                .map_err(err),
            // It can be shared once the frames say `Reviewed`.
            ["choose-folder", chat, folder] => {
                match do_choose_folder(id, own(chat), own(folder)).map_err(err)? {
                    true => Ok("null".to_owned()),
                    false => Err("another folder is being chosen".to_owned()),
                }
            }
            ["share-folder", op] => Self::committed(do_share_folder(id, own(op))),
            ["stop-folder", share, op] => Self::committed(do_stop_folder(id, own(share), own(op))),
            ["follow-folder", share] => {
                wait(do_follow_folder(id, own(share), String::new(), false))
                    .map(|()| "null".to_owned())
                    .map_err(err)
            }
            ["files", chat] => Ok(list(read_files(id, chat)?.iter().map(file))),
            ["bulk", chat, prefix, count] => {
                let mut last = None;
                for i in 0..count.parse::<u32>().map_err(err)? {
                    let name = format!("{prefix}-{i}");
                    last = Some(self.post(chat, &name, &name, "", vec![])?);
                }
                Ok(opt(last))
            }
            ["poll", chat, client, question, several, choices @ ..] => {
                let [chat, client, question] = [chat, client, question].map(own);
                let choices = choices.iter().map(own).collect();
                let several = flag(several)?;
                Self::committed(do_send_poll(
                    id,
                    chat,
                    client,
                    question.clone(),
                    question,
                    choices,
                    several,
                ))
            }
            // No choices take the vote back.
            ["vote", chat, op, target, choices @ ..] => {
                let choices = choices.iter().map(|n| n.parse().map_err(err));
                let choices = choices.collect::<Result<_>>()?;
                Self::committed(do_vote(id, own(chat), own(op), own(target), choices))
            }
            ["close-poll", chat, op, target, closed] => {
                let [chat, op, target] = [chat, op, target].map(own);
                Self::committed(do_close_poll(id, chat, op, target, flag(closed)?))
            }
            ["edit", chat, op, target, body] => Self::committed(do_edit_post(
                id,
                own(chat),
                own(op),
                own(target),
                own(body),
                own(body),
                None,
            )),
            [kind @ ("delete" | "erase"), chat, op, target] => Self::committed(do_withdraw_post(
                id,
                own(chat),
                own(op),
                own(target),
                *kind == "erase",
            )),
            ["react", chat, op, target, emoji, present] => {
                let [chat, op, target, emoji] = [chat, op, target, emoji].map(own);
                let present = flag(present)?;
                Self::committed(do_set_reaction(id, chat, op, target, emoji, present))
            }
            ["note", chat, op, body] => {
                Self::committed(do_new_note(id, own(chat), own(op), own(body)))
            }
            // `base` is `changed` of the note in which the place was counted.
            ["edit-note", chat, op, note, base, at, out, body] => {
                let [chat, op, note, body] = [chat, op, note, body].map(own);
                let base = base.parse().map_err(err)?;
                let [at, out] = [at, out].map(|n| n.parse().map_err(err));
                Self::committed(do_edit_note(
                    id,
                    chat,
                    op,
                    note,
                    base,
                    vec![],
                    at?,
                    out?,
                    body,
                ))
            }
            [kind @ ("delete-note" | "restore-note"), chat, op, note] => {
                let [chat, op, note] = [chat, op, note].map(own);
                Self::committed(do_set_note_deleted(
                    id,
                    chat,
                    op,
                    note,
                    *kind == "delete-note",
                ))
            }
            ["dm", members @ ..] => do_create_dm(id, members.iter().map(own).collect())
                .map(|d| text(&d.dm_id_hex))
                .map_err(err),
            ["create-channel", op, name] => {
                Self::changed(do_create_channel(id, own(op), own(name)))
            }
            ["rename-channel", chat, from, to] => {
                Self::changed(do_rename_channel(id, own(chat), own(from), own(to)))
            }
            ["archive-channel", chat, archived] => {
                Self::changed(do_archive_channel(id, own(chat), flag(archived)?))
            }
            ["leave", chat] => do_leave_dm(id, own(chat))
                .map(|d| d.unconfirmed_at_leave.to_string())
                .map_err(err),
            ["dump", chat] => self.dump(chat),
            ["dump-notes", chat] => self.dump_notes(chat),
            ["close"] => close_session(id).map(|()| "null".to_owned()),
            _ => Err("unknown command".to_owned()),
        }
    }
}

fn identity(s: &SessionOpenDto) -> String {
    format!(
        "{{\"member\":{},\"device\":{},\"chat\":{}}}",
        text(&s.member_id_hex),
        text(&s.device_id_hex),
        text(&s.default_chat_id_hex),
    )
}

fn value<T: for<'a> minicbor::Decode<'a, ()>>(hex: &str) -> Result<T> {
    minicbor::decode(&hex::decode(hex).map_err(err)?).map_err(err)
}

fn packed(value: &impl minicbor::Encode<()>) -> Result<String> {
    Ok(text(&hex::encode(minicbor::to_vec(value).map_err(err)?)))
}

fn main() {
    println!("{{\"pid\":{}}}", std::process::id());
    let mut peer = Peer::default();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("read command");
        let start = now_ms();
        let answer = match peer.run(&line.split('\t').collect::<Vec<_>>()) {
            Ok(value) => format!("\"ok\":{value}"),
            Err(error) => format!("\"error\":{}", text(&error)),
        };
        println!("{{\"start\":{start},\"t\":{},{answer}}}", now_ms());
    }
    if peer.session != 0 {
        close_session(peer.session).expect("close session");
    }
}
