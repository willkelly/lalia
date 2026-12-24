//! A headless peer for the two-computer trial (tool/two-computer-trial.py).
//! Tab-separated commands on stdin, JSON lines on stdout: one answer for
//! each command and one line for each frame of the app's update stream.
//! Closing stdin ends it, so losing the driver never leaves a process.
use lalia_api::api::*;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::BufRead;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, String>;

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

/// A damaged row has only its place.
fn row(r: &ItemRowDto) -> String {
    let damaged = ChatBodyDto {
        newer: false,
        files: Vec::new(),
        text: String::new(),
        posted_ms: r.place,
        edited: false,
        reply_to: None,
        reactions: Vec::new(),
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
         \"withdrawn\":{},\"edited\":{},\"reply\":{},\"reactions\":{reactions}}}",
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
        opt(body.reply_to.as_deref().map(text)),
    )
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
            "{{\"id\":{},\"name\":{},\"kind\":{},\"unread\":{},\"preparing\":{},\
             \"unconfirmed\":{},\"unconfirmed_at_leave\":{}}}",
            text(&c.id_hex),
            text(&c.name),
            text(&c.kind),
            opt(c.unread_count),
            opt(error(&c.status).as_deref().map(text)),
            c.unconfirmed,
            opt(c.unconfirmed_at_leave),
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
         \"waiting\":{},\"pending\":{},\"chats\":{chats},\"windows\":{windows}}}",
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
    shows: u64,
}

impl Peer {
    /// Reads frames as the app does.
    fn opened(&mut self, s: SessionOpenDto) -> Result<String> {
        self.session = s.session_id;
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
            refusal,
            reason,
        } = answer.map_err(err)?;
        if refusal.is_some() {
            return Err(reason);
        }
        let id = opt(item.as_deref().map(text));
        Ok(format!("{{\"id\":{id},\"rev\":{state_rev}}}"))
    }

    fn post(&self, chat: &str, client: &str, body: &str, reply: &str) -> Result<String> {
        let reply = (!reply.is_empty()).then(|| reply.to_owned());
        let (chat, client) = (chat.to_owned(), client.to_owned());
        let body = body.to_owned();
        Self::committed(do_send_post(
            self.session,
            chat,
            client,
            body,
            reply,
            Vec::new(),
        ))
    }

    fn dump(&self, chat: &str) -> Result<String> {
        let request = WindowRequestDto {
            chat_id_hex: chat.to_owned(),
            feature: FeatureDto::Chat,
            item: None,
            limit: u32::MAX,
        };
        let window = read_window(self.session, &request)?;
        error(&window.status).map_or_else(|| Ok(list(rows(&window).iter().map(row))), Err)
    }

    fn run(&mut self, command: &[&str]) -> Result<String> {
        let id = self.session;
        let own = |s: &&str| (*s).to_owned();
        match command {
            ["ping"] => Ok("null".to_owned()),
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
                    })
                });
                self.shows += 1;
                show_windows(id, self.shows, windows.collect::<Result<_>>()?, vec![])?;
                Ok(self.shows.to_string())
            }
            ["post", chat, client, body, reply] => self.post(chat, client, body, reply),
            ["bulk", chat, prefix, count] => {
                let mut last = None;
                for i in 0..count.parse::<u32>().map_err(err)? {
                    let name = format!("{prefix}-{i}");
                    last = Some(self.post(chat, &name, &name, "")?);
                }
                Ok(opt(last))
            }
            ["edit", chat, op, target, body] => {
                Self::committed(do_edit_post(id, own(chat), own(op), own(target), own(body)))
            }
            ["delete", chat, op, target] => {
                Self::committed(do_withdraw_post(id, own(chat), own(op), own(target)))
            }
            ["react", chat, op, target, emoji, present] => {
                let [chat, op, target, emoji] = [chat, op, target, emoji].map(own);
                let present = flag(present)?;
                Self::committed(do_set_reaction(id, chat, op, target, emoji, present))
            }
            ["dm", members @ ..] => do_create_dm(id, members.iter().map(own).collect())
                .map(|d| text(&d.dm_id_hex))
                .map_err(err),
            ["leave", chat] => do_leave_dm(id, own(chat))
                .map(|d| d.unconfirmed_at_leave.to_string())
                .map_err(err),
            ["dump", chat] => self.dump(chat),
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
