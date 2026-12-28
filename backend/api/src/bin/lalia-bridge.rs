//! Step 2 of doc/design/bridge.md. The Python side reads Discord and this
//! program writes Lalia. Nothing about a message is ever printed, except as
//! the answer to `show`.
use lalia_api::api::*;
use lalia_node::origin::Origin;
use lalia_node::{decode_cbor, encode_cbor};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "lalia-bridge/pack.rs"]
mod pack;

const USAGE: &str = "\
usage: lalia-bridge found   DIR NAME
       lalia-bridge prepare DIR
       lalia-bridge join    DIR LINE
       lalia-bridge devices DIR
       lalia-bridge run     DIR
       lalia-bridge house   run DIR CONFIG  (Linux)
       lalia-bridge house   list DIR CONFIG  (Linux, stopped)
       lalia-bridge house   save DIR CONFIG HASH FOLDER  (Linux, stopped)

house keeps one ordinary member in DIR/house. Give the printed line to
founder.mjs --house, then restart. Stop with SIGTERM or SIGINT.

found makes a throw-away network in DIR for the person NAME, with the profiles
service, person and bridge. For a real one, prepare makes the keys of the bridge
and prints a line for founder.mjs, and join takes the line that this prints.
devices prints a line CODE NAME for each active device of a person. run opens the
bridge, reads one line for each change, and answers each with ok:

  room                            how many bytes a channel's name may have
  channels COUNT                  so many lines CHANNEL NAME NOW|- follow: make the
                                  channel, or rename it from its name NOW. A line
                                  for each that is not so now stands before the ok:
                                  name CHANNEL NAME, another name that it has
                                  full CHANNEL, no room for it or a longer name
                                  taken CHANNEL, a channel of people has its ID
                                  odd CHANNEL, Lalia takes no such name
                                  Or for all: later, and the word of the service
                                  or unreachable. Then nothing is known
  called CHANNEL                  its name, if it is made
  back                            waits until another device gave back what the
                                  bridge wrote, if its store was lost
  store                           store NAME MARK: a new store has another name, and
                                  an older copy of this one a lower mark
  mark NUMBER                     save this mark, after all that was written before
  first CHANNEL                   when its oldest message was sent that counts as
                                  unread, in ms. Nothing if there is none
  kept CHANNEL                    a line for each message of the bridge that is
                                  shown there: here MESSAGE THREAD|- [line], with
                                  the word line if it shows only one in its place
  put  CHANNEL MESSAGE TEXT ORIGIN REPLY_TO|- old|new
                                  line and MESSAGE stand before the ok if there is
                                  only the line that Lalia cannot show the message
  gone CHANNEL MESSAGE
  page COUNT                      so many lines with put follow: old messages of one
                                  channel, the oldest first. One answer for all
  files CHANNEL MESSAGE ID PATH [ID PATH]...
                                  saved files of the message, by Discord's ID, for
                                  one edit. Of several with one ID the first whole
                                  one counts. Its ok says only that they are looked
                                  at now, and other lines are answered meanwhile.
                                  Then come a line per ID, here ID, or no ID and
                                  the reason, and the line given. Only the line
                                  wait before it: a file cannot be read now, and
                                  nothing is done
  show CHANNEL                    a line per row stands before the ok
  names                           a line per channel stands before the ok

Two lines come without a question, between two answers: roster, if a newer one
is here, and start with a word as after later, if the service gave none at the
start.
NAME, TEXT and PATH are UTF-8 in hex, and - if empty. ORIGIN is the map of
doc/design/bridge-origin.md in hex. Any other answer is the
reason why it stopped. Repeat the unanswered line after a restart.";

fn number<T: std::str::FromStr>(field: &str) -> Result<T, String> {
    field.parse().map_err(|_| "bad number".to_owned())
}

fn optional<T: std::str::FromStr>(field: &str) -> Result<Option<T>, String> {
    (field != "-").then(|| number(field)).transpose()
}

fn text(field: &str) -> Result<String, String> {
    if field == "-" {
        return Ok(String::new());
    }
    let bytes = hex::decode(field).map_err(|_| "bad text")?;
    String::from_utf8(bytes).map_err(|_| "bad text".to_owned())
}

/// Both sides are of one version, so a part that is not known is an error.
fn origin(field: &str) -> Result<Origin, String> {
    let bytes = hex::decode(field).map_err(|_| "bad origin")?;
    let origin = decode_cbor(&bytes).map_err(|_| "bad origin")?;
    match encode_cbor(&origin) {
        Ok(known) if known == bytes => Ok(origin),
        _ => Err("bad origin".into()),
    }
}

/// What a line with put or gone says. None for any other line.
fn message(line: &str) -> Result<Option<Mirrored>, String> {
    Ok(Some(match *line.split(' ').collect::<Vec<_>>() {
        [
            "put",
            channel,
            message,
            body,
            kept,
            reply_to,
            age @ ("old" | "new"),
        ] => Mirrored {
            channel: number(channel)?,
            message: number(message)?,
            state: MirroredState::There {
                text: text(body)?,
                origin: Box::new(origin(kept)?),
                reply_to: optional(reply_to)?,
                quiet: age == "old",
            },
        },
        ["gone", channel, message] => Mirrored {
            channel: number(channel)?,
            message: number(message)?,
            state: MirroredState::Gone,
        },
        _ => return Ok(None),
    }))
}

fn now_ms() -> Result<i64, String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_err(|e| e.to_string())?.as_millis();
    i64::try_from(now).map_err(|e| e.to_string())
}

/// `more` gives the lines that belong to a page.
fn answer(
    mirror: &Mirror,
    line: &str,
    mut more: impl FnMut() -> Result<String, String>,
    out: &mut impl Write,
) -> Result<(), String> {
    if let Some(message) = message(line)? {
        if mirror.write(&message, now_ms()?)? {
            writeln!(out, "line {}", message.message).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    match *line.split(' ').collect::<Vec<_>>() {
        ["page", count] => {
            let all = (0..number::<usize>(count)?)
                .map(|_| message(&more()?)?.ok_or_else(|| "no message".to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            for message in mirror.write_page(&all, now_ms()?)? {
                writeln!(out, "line {message}").map_err(|e| e.to_string())?;
            }
        }
        ["room"] => {
            return writeln!(out, "room {}", Mirror::NAME_BYTES).map_err(|e| e.to_string());
        }
        ["called", channel] => {
            if let Some(name) = mirror.called(number(channel)?)? {
                writeln!(out, "name {}", hex::encode(name)).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["store"] => {
            let (name, mark) = mirror.store()?;
            let name = hex::encode(name);
            return writeln!(out, "store {name} {mark}").map_err(|e| e.to_string());
        }
        ["mark", mark] => return mirror.mark(number(mark)?),
        ["first", channel] => {
            if let Some(ms) = mirror.first_counted(number(channel)?)? {
                writeln!(out, "first {ms}").map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["kept", channel] => {
            for (message, thread, line) in mirror.kept(number(channel)?)? {
                let thread = thread.map_or_else(|| "-".into(), |thread| thread.to_string());
                let line = if line { " line" } else { "" };
                writeln!(out, "here {message} {thread}{line}").map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["names"] => {
            for name in mirror.names()? {
                writeln!(out, "name {}", hex::encode(name)).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["show", channel] => {
            for row in mirror.rows(number(channel)?)? {
                let (edited, deleted) = (u8::from(row.edited), u8::from(row.deleted));
                let text = hex::encode(row.text);
                let reply = match row.reply {
                    MirroredReply::None => "-".into(),
                    MirroredReply::Unavailable => "?".into(),
                    MirroredReply::To(ms) => ms.to_string(),
                };
                let kept = match &row.origin {
                    Some(origin) => {
                        let mut shown = Origin::clone(origin);
                        shown.fixed = origin.shown();
                        shown.now.fixed = None;
                        hex::encode(encode_cbor(&shown).map_err(|e| e.to_string())?)
                    }
                    None => "a0".into(),
                };
                writeln!(
                    out,
                    "row {} {edited} {deleted} {reply} {text} {kept}",
                    row.time_ms
                )
                .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        _ => return Err("unknown line".into()),
    }
    Ok(())
}

fn wished(line: &str) -> Result<Wished, String> {
    let [channel, name, now] = *line.split(' ').collect::<Vec<_>>() else {
        return Err("no channel".into());
    };
    let now = text(now)?;
    Ok(Wished {
        channel: number(channel)?,
        name: text(name)?,
        now: (!now.is_empty()).then_some(now),
    })
}

fn left(answered: Answered) -> String {
    match answered {
        Answered::Later(why) => format!("later {why}\n"),
        Answered::Asked(left) => {
            let lines = left.into_iter().map(|(channel, left)| match left {
                Left::Named(name) => format!("name {channel} {}\n", hex::encode(name)),
                Left::Full => format!("full {channel}\n"),
                Left::Taken => format!("taken {channel}\n"),
                Left::Name => format!("odd {channel}\n"),
            });
            lines.collect()
        }
    }
}

/// Saved files of one message, by Discord's ID.
struct Files {
    channel: u64,
    message: u64,
    saved: Vec<(u64, PathBuf)>,
}

fn files(line: &str) -> Result<Option<Files>, String> {
    let ["files", channel, message, ref files @ ..] = *line.split(' ').collect::<Vec<_>>() else {
        return Ok(None);
    };
    let (pairs, []) = files.as_chunks::<2>() else {
        return Err("half a file".into());
    };
    let saved = pairs
        .iter()
        .map(|[id, path]| Ok((number(id)?, text(path)?.into())));
    Ok(Some(Files {
        channel: number(channel)?,
        message: number(message)?,
        saved: saved.collect::<Result<_, String>>()?,
    }))
}

/// The lines before `given`.
fn told(mirror: &Mirror, files: &Files, looked: Option<LookedAt>) -> Result<String, String> {
    let Some(looked) = looked else {
        return Ok("wait\n".into());
    };
    let told = mirror.name_files(files.channel, files.message, looked)?;
    let lines = told.into_iter().map(|(id, why)| match why {
        None => format!("here {id}\n"),
        Some(why) => format!("no {id} {why}\n"),
    });
    Ok(lines.collect())
}

fn lines(
    input: impl BufRead + Send + 'static,
) -> tokio::sync::mpsc::UnboundedReceiver<std::io::Result<String>> {
    let (send, lines) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut input = input.lines();
        input.try_for_each(|line| send.send(line))
    });
    lines
}

pub fn serve(
    mirror: &Mirror,
    input: impl BufRead + Send + 'static,
    out: &mut impl Write,
) -> Result<(), String> {
    let mut lines = lines(input);
    if let Some(word) = mirror.unasked() {
        writeln!(out, "start {word}").map_err(|e| e.to_string())?;
    }
    // A queue of its own: a page takes the lines that follow it.
    let (looked_at, mut looked) = tokio::sync::mpsc::unbounded_channel();
    let (tell, mut news) = tokio::sync::mpsc::unbounded_channel();
    // Nobody listens any more once this has ended.
    mirror.spawn(mirror.watch(move |new| drop(tell.send(new)))?);
    loop {
        let next = mirror.wait(async {
            tokio::select! {
                // Discord can be quiet for days, and nobody asks anything then.
                why = mirror.removed() => Err(why),
                Some(new) = news.recv() => match new {
                    News::End(why) => Err(why),
                    News::Roster => Ok(Err(None)),
                },
                line = lines.recv() => Ok(Ok(line)),
                // This loop keeps a sender, so there is always a next one.
                Some(answer) = looked.recv() => Ok(Err(Some(answer))),
            }
        });
        let line = match next? {
            Ok(None) => return Ok(()),
            Ok(Some(line)) => line.map_err(|e| e.to_string())?,
            Err(None) => {
                writeln!(out, "roster")
                    .and_then(|()| out.flush())
                    .map_err(|e| e.to_string())?;
                continue;
            }
            Err(Some((files, looked))) => {
                let told = told(mirror, &files, looked)?;
                writeln!(out, "{told}given")
                    .and_then(|()| out.flush())
                    .map_err(|e| e.to_string())?;
                continue;
            }
        };
        if line == "back" {
            // The other side asks nothing before the answer. So what comes is
            // its end, and nobody must be left here with the store.
            if !mirror.back(lines.recv())? {
                return Ok(());
            }
        } else if let Some(count) = line.strip_prefix("channels ") {
            let wishes = (0..number::<usize>(count)?).map(|_| match lines.blocking_recv() {
                Some(line) => wished(&line.map_err(|e| e.to_string())?),
                None => Err("half a list".into()),
            });
            let wishes = wishes.collect::<Result<Vec<_>, _>>()?;
            // As above: only the end can come before the answer.
            let Some(answered) = mirror.channels(&wishes, lines.recv())? else {
                return Ok(());
            };
            write!(out, "{}", left(answered)).map_err(|e| e.to_string())?;
        } else if let Some(mut files) = files(&line)? {
            let saved = std::mem::take(&mut files.saved);
            let looks = mirror.look_at_files(files.channel, files.message, saved)?;
            let looked_at = looked_at.clone();
            mirror.spawn(async move {
                // Nobody listens any more once the store is being closed.
                looked_at.send((files, looks.await)).ok();
            });
        } else {
            let more = || match lines.blocking_recv() {
                Some(line) => line.map_err(|e| e.to_string()),
                None => Err("half a page".into()),
            };
            answer(mirror, &line, more, out)?;
        }
        writeln!(out, "ok")
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    match *args {
        ["pack-pipe", operation @ ("seal" | "open")] => {
            pack::run(operation == "seal").map_err(|()| "Cannot transfer the bridge.".to_owned())
        }
        ["found", dir, name] => found_trial(dir, name).map_err(Into::into),
        ["prepare", dir] => {
            println!("{}", prepare_bridge(dir)?);
            Ok(())
        }
        ["join", dir, line] => {
            join_bridge(dir, line, &sign_in_service()?, false)?;
            println!("The bridge is in this network.");
            Ok(())
        }
        ["devices", dir] => {
            let mirror = Mirror::open(dir)?;
            let devices = mirror.devices();
            mirror.close()?;
            for (name, code) in devices? {
                println!("{code} {name}");
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        ["house", "run", dir, config] => run_house(dir, config, &mut std::io::stdout().lock()),
        #[cfg(target_os = "linux")]
        ["house", "list", dir, config] => list_house(dir, config, &mut std::io::stdout().lock()),
        #[cfg(target_os = "linux")]
        ["house", "save", dir, config, hash, folder] => {
            let name = save_house(dir, config, hash, folder)?;
            println!("House: saved {name:?}.");
            Ok(())
        }
        ["run", dir] => {
            let mirror = Mirror::open(dir)?;
            let input = std::io::BufReader::new(std::io::stdin());
            let served = serve(&mirror, input, &mut std::io::stdout().lock());
            mirror.close()?;
            served
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::FAILURE
        }
    }
}
