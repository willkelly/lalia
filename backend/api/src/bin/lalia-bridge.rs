//! Step 2 of doc/design/bridge.md. The Python side reads Discord and this
//! program writes Lalia. Nothing about a message is ever printed, except as
//! the answer to `show`.
use lalia_api::api::*;
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
usage: lalia-bridge found DIR NAME
       lalia-bridge run   DIR

found makes a throw-away network in DIR for the person NAME, with the profiles
service, person and bridge. run opens service and bridge, reads one line for
each change, and answers each with ok:

  channel CHANNEL NAME            make the channel, or rename it
  put  CHANNEL MESSAGE AUTHOR TEXT REPLY_TO|- EDITED_MS|-
  gone CHANNEL MESSAGE
  show CHANNEL                    a line per row stands before the ok
  names                           a line per channel stands before the ok

If a channel is refused, a line with no and the reason stands before the ok.
NAME, AUTHOR and TEXT are UTF-8 in hex, and - if empty. Any other answer is the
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

fn answer(mirror: &Mirror, line: &str, out: &mut impl Write) -> Result<(), String> {
    let message = match *line.split(' ').collect::<Vec<_>>() {
        ["put", channel, message, author, body, reply_to, edited_ms] => Mirrored {
            channel: number(channel)?,
            message: number(message)?,
            state: MirroredState::There {
                author: text(author)?,
                text: text(body)?,
                reply_to: optional(reply_to)?,
                edited_ms: optional(edited_ms)?,
            },
        },
        ["gone", channel, message] => Mirrored {
            channel: number(channel)?,
            message: number(message)?,
            state: MirroredState::Gone,
        },
        ["channel", channel, name] => {
            if let Err(reason) = mirror.channel(number(channel)?, &text(name)?) {
                writeln!(out, "no {reason}").map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["names"] => {
            for name in mirror.names().map_err(|e| e.to_string())? {
                writeln!(out, "name {}", hex::encode(name)).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        ["show", channel] => {
            for row in mirror.rows(number(channel)?)? {
                let (edited, deleted) = (u8::from(row.edited), u8::from(row.deleted));
                let text = hex::encode(row.text);
                let reply = row.reply_ms.map_or("-".into(), |ms| ms.to_string());
                writeln!(out, "row {} {edited} {deleted} {reply} {text}", row.time_ms)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        _ => return Err("unknown line".into()),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let now_ms = i64::try_from(now.as_millis()).map_err(|e| e.to_string())?;
    mirror.write(&message, now_ms)
}

fn serve(mirror: &Mirror) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        answer(mirror, &line, &mut out)?;
        writeln!(out, "ok")
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run(args: &[&str]) -> Result<(), String> {
    match *args {
        ["found", dir, name] => found_trial(dir, name).map_err(Into::into),
        ["run", dir] => {
            let mirror = Mirror::open(dir)?;
            let served = serve(&mirror);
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
